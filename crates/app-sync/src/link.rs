//! A device's link to its dail server (ADR 0017, SRV-5): [`RemoteBackend`], the link task and
//! [`RemoteSession`], the front ends' way to a remote profile (`Connection::Remote`).
//!
//! A remote profile's session runs its own engine in mirror mode over the local store
//! ([`crate::Session::open_remote`]). The engine emits only device-local effects
//! (`Effect::is_device_local`), which [`RemoteBackend`] hands to the local backend. A body the
//! local store does not have is read from the server (`blob`) and kept in the local store (its
//! content address checked), so it opens offline too.
//!
//! The link task dials the server whenever `state.link.server` is pinned (from `[remote]` at
//! start, or right after pairing): `hello` with the device token from the [`SecretStore`], then
//! it **replays** the offline queue (`link.queued`, persisted in the local store) before
//! anything else, so that the server has the device's offline work before its snapshot is
//! taken; then a snapshot (`state` → `remote_synced {snapshot: true}`), `watch` from that
//! revision (each `changed` ingested as `remote_synced`, a `resync` as a snapshot) and a replay
//! of what was queued meanwhile. A replay sends the entries in order, each with its
//! own request ID, seed and origin (an `attach_file` uploads its local file first). A delivered
//! entry leaves the queue (`queued_delivered`); one the server refuses (its engine's
//! rejection, or a request refusal such as an origin the device may not claim) moves to
//! `link.rejected` (`queued_rejected`, with the error and the time) and the replay goes on; a
//! lost connection stops it, and the rest waits for the next connection. Only once the queue
//! is empty does the link report `link_changed {online}`; until then a new command is queued by
//! the engine behind the others. The snapshot after the first replay takes the optimistic
//! changes of refused entries back (and a fresh one after a later replay with refusals). Then
//! the newest bodies are pre-loaded in the background
//! ([`RemoteOptions::preload_bodies`]). When dialing fails or the connection is lost the task
//! reports `link_failed` (offline, with the error) and dials again after a back-off that
//! doubles from [`RemoteOptions::backoff_min`] to [`RemoteOptions::backoff_max`] and starts
//! over once a connection came up. [`RemoteSession::dial_now`] cuts the back-off short, and a
//! dial that runs, when the link is down (the app came to the front, a pull to refresh);
//! [`RemoteSession::network_changed`] dials again even over a live connection (another default
//! network: the old connection may be dead without knowing it). A connection dropped on
//! purpose is dialed again at once, without reporting `link_failed`.
//!
//! [`RemoteSession::submit`] routes each command by its placement (`Command::placement`):
//! - `client` and `client_with_blob`: the local session only;
//! - a query for the server: the server while connected (its receipt, with bodies), else the
//!   mirror. The exception is a query with bodies (`get_thread` / `get_message` with
//!   `include_body`, the reader's) whose every message has its body `fetched` in the mirror and
//!   in the device's own store: the mirror answers it, with the caller's origin, as it does
//!   offline (the device's audit log records it, like any query the mirror answers; a query
//!   changes nothing, so the server's log misses nothing it replays), and nothing is asked of
//!   the server (FLOW-14). A body the state calls `fetched` but the store lacks (not pre-loaded
//!   yet) sends the query to the server, and so does `mcp_allow_send`, an origin only the server
//!   can accept (its `--allow-send`). (A diff ingested between the check and the answer can
//!   still add a message whose body is not fetched yet: its body is `not_fetched`, as in any
//!   answer of the mirror.) Any other query with bodies goes on a connection of its own,
//!   forked in the background from the commands' one on the first such query and kept as long
//!   as that one lasts, so that it never waits for a mutation's round trip (FLOW-11); until the
//!   fork is up, or if it failed, it shares the commands';
//! - any other command for the server: applied locally first (optimistic), with a fresh seed.
//!   If the engine queued it (the link is not online, `OfflinePolicy::Queue`) or refused it
//!   offline (`ERR014`, `OfflinePolicy::Refuse`), that is the answer. Else it is submitted to the
//!   server with the same seed (so both create the same IDs) and a request ID derived from it,
//!   and the server's answer is the one returned. If the server refuses what the mirror
//!   accepted, the mirror is reset to a fresh snapshot, so the optimistic change does not stay;
//!   the caller gets the refusal. `attach_file` (`server_with_upload`) first uploads the file
//!   (`put_file`) and sends the server's path; the mirror keeps the local one. A command that
//!   finds older ones still queued, or whose answer is lost with the connection, is appended
//!   to the queue (`requeued`, same request ID: the server answers a known one from memory) and
//!   sent after them.
//!
//! An origin the device's role may not claim (from `hello`) is refused before anything is
//! applied (`ERR213`). A refusal by the server (`ERR213`, a JSON-RPC error) keeps the link up;
//! only a lost connection drops it and dials again.
//!
//! Without a pinned link (a plain profile, or a pairing in progress) everything runs locally.
//!
//! While accounts are in direct mode (ADR 0017, Amendment 3) the engine also emits their work at the
//! mail servers, and the local backend runs it with the device's own login. The link task goes on
//! dialing. After a `hello` it does everything above for the other accounts, and takes the
//! direct ones back step by step ([`Returns`]); until then their commands and the queries about
//! them stay here.

use std::sync::Arc;
use std::time::Duration;

use std::collections::{HashSet, VecDeque};

use app_core::{
    AccountId, AppState, BodyState, Command, CommandKind, Effect, Event, LinkFailure, LinkStatus,
    MailboxRole, MessageId, OfflinePolicy, Origin, PREFETCH_MAX_BYTES, Placement, QueuedCommand,
    RequestId, ReturnStep, ServerEndpoint, StatusState,
};
use parking_lot::Mutex;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};

use crate::backend::{Backend, BoxFuture};
use crate::clock::{Clock, RandomSeeds, SeedSource};
use crate::error::SyncError;
use crate::remote::{RemoteChange, RemoteClient, RemoteTarget};
use crate::secrets::SecretStore;
use crate::session::{PreviewResult, SessionClient, SubmitResult};

/// Timing of the link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteOptions {
    /// The first pause before dialing again after a failure.
    pub backoff_min: Duration,
    /// The longest pause; the pause doubles after each failure up to this.
    pub backoff_max: Duration,
    /// How long [`RemoteSession::flush`] and [`RemoteSession::wait_settled`] wait for the link.
    pub settle_timeout: Duration,
    /// After each (re)connect, the bodies of this many of the newest messages (INBOX first,
    /// then the other mailboxes, each newest first; none larger than `PREFETCH_MAX_BYTES`) are
    /// pre-loaded into the local store in the background, those already there skipped, so
    /// they open offline. 0 turns pre-loading off; it pauses on a metered network.
    pub preload_bodies: usize,
    /// How many connections of their own the pre-loading uses at once (at least 1). They are
    /// not the commands' connection, so commands never wait for a body.
    pub preload_connections: usize,
    /// How long the first dial of a run may take, however often a nudge starts it over: accounts
    /// wait for its answer before they go direct (ADR 0017, Amendment 3). Longer than connecting
    /// and `hello` allow themselves; it is for what has no limit of its own, such as a keyring
    /// that waits.
    pub first_dial: Duration,
}

impl Default for RemoteOptions {
    fn default() -> Self {
        Self {
            backoff_min: Duration::from_secs(1),
            backoff_max: Duration::from_secs(60),
            settle_timeout: Duration::from_secs(15),
            preload_bodies: 200,
            preload_connections: 2,
            first_dial: Duration::from_secs(30),
        }
    }
}

/// How long the return of an account waits for the last answers of the mail servers, which may be
/// about bodies only (RES-4).
const FINISH_TIMEOUT: Duration = Duration::from_secs(15);

/// Requests from the submit side to the link task.
enum Control {
    /// Take a fresh snapshot (newer than or as new as the mirror) and ingest it, then answer.
    Sync(oneshot::Sender<()>),
    /// Drop the connection and dial again now.
    Reconnect,
}

/// The body queries' connection to the server, so that a body request never waits for a
/// mutation's round trip on the commands' connection (one call at a time).
struct Reader {
    /// The commands' connection it was forked from: a new one gets a new reader.
    of: crate::rpc::RpcIdentity,
    /// `None` while the fork runs or after it failed: the body queries share the commands'
    /// connection.
    connection: Option<RemoteClient>,
}

/// The connection to the server, shared by the link task, the backend and the sessions.
pub struct RemoteLink {
    client: Mutex<Option<RemoteClient>>,
    /// The connection of the reader's body queries, forked from `client` (FLOW-11).
    reader: Mutex<Option<Reader>>,
    control: mpsc::UnboundedSender<Control>,
    receiver: Mutex<Option<mpsc::UnboundedReceiver<Control>>>,
    options: RemoteOptions,
}

impl std::fmt::Debug for RemoteLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteLink")
            .field("online", &self.is_online())
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

impl RemoteLink {
    /// A link that is not connected yet.
    pub fn new(options: RemoteOptions) -> Arc<Self> {
        let (control, receiver) = mpsc::unbounded_channel();
        Arc::new(Self {
            client: Mutex::new(None),
            reader: Mutex::new(None),
            control,
            receiver: Mutex::new(Some(receiver)),
            options,
        })
    }

    /// The connection while online.
    pub fn client(&self) -> Option<RemoteClient> {
        self.client.lock().clone()
    }

    /// Whether commands for the server are forwarded now.
    pub fn is_online(&self) -> bool {
        self.client.lock().is_some()
    }

    fn set_client(&self, client: Option<RemoteClient>) {
        *self.client.lock() = client;
        self.drop_reader();
    }

    /// The connection for the reader's body queries while `commands` is the commands' one.
    /// The first call for a commands' connection forks one from it in the background and
    /// answers `None`, as it does while the fork runs or after it failed: use `commands` then.
    /// The fork is kept while `commands` is the current connection.
    fn reader(self: &Arc<Self>, commands: &RemoteClient) -> Option<RemoteClient> {
        {
            let mut reader = self.reader.lock();
            if let Some(reader) = reader.as_ref()
                && commands.is(&reader.of)
            {
                return reader.connection.clone();
            }
            *reader = Some(Reader {
                of: commands.identity(),
                connection: None,
            });
        }
        let (link, commands) = (Arc::clone(self), commands.clone());
        tokio::spawn(async move {
            let connection = match commands.fork().await {
                Ok(connection) => connection,
                Err(err) => {
                    tracing::debug!(error = %err, "no connection of their own for body queries");
                    return;
                }
            };
            // Kept only for the commands' connection it was forked from.
            if let Some(reader) = link.reader.lock().as_mut()
                && commands.is(&reader.of)
            {
                reader.connection = Some(connection);
            }
        });
        None
    }

    /// Forgets the body queries' connection (lost, or the commands' connection changed).
    fn drop_reader(&self) {
        *self.reader.lock() = None;
    }

    /// Drops the connection (the session is closing).
    pub(crate) fn close(&self) {
        self.set_client(None);
    }

    /// Starts the link task for `session` (once; later calls start nothing).
    /// `clock` dates the refusals of a replay; `store` is the local backend the pre-loaded
    /// bodies go to.
    pub(crate) fn spawn(
        self: &Arc<Self>,
        session: SessionClient,
        secrets: Arc<dyn SecretStore>,
        clock: Arc<dyn Clock>,
        store: Arc<dyn Backend>,
    ) -> Option<JoinHandle<()>> {
        let control = self.receiver.lock().take()?;
        Some(tokio::spawn(run(
            Arc::clone(self),
            control,
            Task {
                session,
                secrets,
                clock,
                store,
            },
        )))
    }

    /// Asks the link task for a fresh snapshot and waits until it is ingested (at most the
    /// settle timeout). Does nothing while offline.
    async fn sync(&self) {
        let (ack, done) = oneshot::channel();
        if self.control.send(Control::Sync(ack)).is_ok() {
            let _ = tokio::time::timeout(self.options.settle_timeout, done).await;
        }
    }

    fn reconnect(&self) {
        self.set_client(None);
        let _ = self.control.send(Control::Reconnect);
    }
}

/// The pinned server of `state`, without the transient offer: what the link dials.
fn pinned(state: &AppState) -> Option<ServerEndpoint> {
    let server = state.link.as_ref()?.server.as_ref()?;
    (server.is_pinned() && server.token.is_some()).then(|| ServerEndpoint {
        offered: None,
        pairing: None,
        ..server.clone()
    })
}

/// How a connected period ended.
enum Ended {
    /// The connection broke: report it and dial again after the back-off.
    Lost(String),
    /// The connection was dropped on purpose (`Control::Reconnect`): dial again at once.
    Redial,
    /// The link was removed or now names another server.
    Unlinked,
    /// The session is gone.
    Gone,
}

/// How a pause before dialing again ended.
enum Pause {
    /// The back-off is over: dial again, and wait longer after the next failure.
    Retry,
    /// Asked to dial now (the network came back, the app came to the front): dial again, and
    /// start the back-off over.
    Nudged,
    Unlinked,
    Gone,
}

/// What the link task works with.
struct Task {
    session: SessionClient,
    secrets: Arc<dyn SecretStore>,
    clock: Arc<dyn Clock>,
    store: Arc<dyn Backend>,
}

async fn run(link: Arc<RemoteLink>, mut control: mpsc::UnboundedReceiver<Control>, task: Task) {
    let Task {
        session, secrets, ..
    } = &task;
    let mut states = session.subscribe();
    let mut backoff = link.options.backoff_min;
    // Since when a dial has been running without any answer in this run.
    let mut first: Option<tokio::time::Instant> = None;
    loop {
        let (server, status) = {
            let state = states.borrow_and_update();
            (pinned(&state), state.link.as_ref().map(|l| l.status))
        };
        let Some(server) = server else {
            first = None;
            // Not linked (a plain profile, or a pairing in progress): wait for a pin.
            tokio::select! {
                changed = states.changed() => if changed.is_err() { return },
                ctl = control.recv() => match ctl {
                    Some(Control::Sync(_) | Control::Reconnect) => {}
                    None => return,
                },
            }
            continue;
        };
        // Once per run, and per link: this process has the device's own credentials at hand.
        let ready = |state: &AppState| state.link.as_ref().is_some_and(|l| l.direct_ready);
        if !ready(&session.state()) {
            let told = session.ingest(Event::DirectAvailable {}).await;
            // In the state before the loop comes back here.
            if told.is_err() || session.flush_store().await.is_err() {
                return;
            }
        }
        if status != Some(LinkStatus::Connecting)
            && session
                .ingest(Event::LinkChanged {
                    status: LinkStatus::Connecting,
                })
                .await
                .is_err()
        {
            return;
        }
        let answered = session.state().link.as_ref().is_some_and(|l| l.dialed);
        let deadline =
            *first.get_or_insert_with(tokio::time::Instant::now) + link.options.first_dial;
        // A dial that hangs on a network that is gone (a VPN that came up meanwhile) gives way
        // to a nudge: dial again at once, on the network there is now.
        let dialed = tokio::select! {
            dialed = dial(&server, secrets) => dialed,
            () = tokio::time::sleep_until(deadline), if !answered => {
                Err(SyncError::Remote(format!("{}:{}: timed out", server.host, server.port)))
            }
            nudged = nudge(&mut control) => {
                if !nudged {
                    return;
                }
                backoff = link.options.backoff_min;
                continue;
            }
        };
        first = None;
        let mut reason = LinkFailure::Unreachable;
        let error = match dialed {
            Ok(client) => {
                let ended = online(&link, &mut control, &task, &mut states, &server, client).await;
                link.set_client(None);
                match ended {
                    Ended::Lost(error) => {
                        backoff = link.options.backoff_min;
                        error
                    }
                    Ended::Redial => {
                        backoff = link.options.backoff_min;
                        continue;
                    }
                    Ended::Unlinked => continue,
                    Ended::Gone => return,
                }
            }
            Err(err) => {
                reason = match err {
                    SyncError::Revoked => LinkFailure::Revoked,
                    SyncError::Incompatible(_) => LinkFailure::Refused,
                    _ => LinkFailure::Unreachable,
                };
                err.to_string()
            }
        };
        tracing::info!(host = %server.host, port = server.port, %error, "dail server link down");
        let still_pinned = pinned(&session.state()).as_ref() == Some(&server);
        if still_pinned
            && session
                .ingest(Event::LinkFailed { error, reason })
                .await
                .is_err()
        {
            return;
        }
        match pause(backoff, &mut control, &mut states, &server).await {
            Pause::Retry => backoff = (backoff * 2).min(link.options.backoff_max),
            Pause::Nudged | Pause::Unlinked => backoff = link.options.backoff_min,
            Pause::Gone => return,
        }
    }
}

/// Waits for a [`Control::Reconnect`] while a dial runs: `true` then, `false` once the session
/// is gone. A sync is answered by the drop: there is nothing to sync with yet.
async fn nudge(control: &mut mpsc::UnboundedReceiver<Control>) -> bool {
    loop {
        match control.recv().await {
            Some(Control::Reconnect) => return true,
            Some(Control::Sync(_)) => {}
            None => return false,
        }
    }
}

/// Reads the device token and connects.
async fn dial(
    server: &ServerEndpoint,
    secrets: &Arc<dyn SecretStore>,
) -> Result<RemoteClient, SyncError> {
    let (Some(fingerprint), Some(token)) = (server.fingerprint.clone(), server.token.clone())
    else {
        return Err(SyncError::Remote("the server is not paired".to_owned()));
    };
    let store = Arc::clone(secrets);
    let token = tokio::task::spawn_blocking(move || store.get(&token))
        .await
        .map_err(|err| SyncError::Keyring(format!("keyring task failed: {err}")))??
        .ok_or_else(|| {
            SyncError::Remote(
                "no device token in the keyring; pair this profile again (`dail remote add`)"
                    .to_owned(),
            )
        })?;
    RemoteClient::connect(RemoteTarget {
        host: server.host.clone(),
        port: server.port,
        fingerprint,
        token,
    })
    .await
}

/// Ingests the snapshot, replays the queue, then ingests the changes of `client` (replaying
/// what gets queued meanwhile) until the connection ends.
async fn online(
    link: &RemoteLink,
    control: &mut mpsc::UnboundedReceiver<Control>,
    task: &Task,
    states: &mut watch::Receiver<Arc<AppState>>,
    server: &ServerEndpoint,
    client: RemoteClient,
) -> Ended {
    let session = &task.session;
    let gone = |_: SyncError| Ended::Gone;
    // Which device this is on the server (`state.link.device`): its entry in the mirrored
    // devices holds its account scope.
    if session
        .ingest(Event::LinkIdentified {
            device: client.hello().device.id,
            role: Some(client.hello().device.role),
        })
        .await
        .is_err()
    {
        return Ended::Gone;
    }
    // Shared before the replay: queries go to the server, and a command submitted meanwhile is
    // queued by the engine (the link is not online yet) behind the others.
    link.set_client(Some(client.clone()));
    // The queue first, so that the server has what the device did offline before the snapshot
    // is taken: the snapshot then never takes it from the mirror (an offline draft, an open
    // composer). It does take back what the server refused.
    if let Err(ended) = replay(task, &client, false).await {
        return ended;
    }
    let (mut revision, snapshot) = match client.state().await {
        Ok(state) => state,
        Err(err) => return Ended::Lost(err.to_string()),
    };
    if let Err(err) = session.ingest(synced(revision, snapshot, true)).await {
        return gone(err);
    }
    let mut changes = match client.watch(Some(revision)).await {
        Ok(changes) => changes,
        Err(err) => return Ended::Lost(err.to_string()),
    };
    // What was queued since, then online once nothing waits.
    match replay(task, &client, true).await {
        Ok(refused) => {
            if refused && let Err(ended) = resync(&client, session, &mut revision).await {
                return ended;
            }
        }
        Err(ended) => return ended,
    }
    tracing::info!(
        host = %server.host,
        port = server.port,
        revision,
        "connected to the dail server"
    );
    let mut returns = Returns::new(&client);
    let mut _preload = Preload(tokio::spawn(preload(
        Arc::clone(&task.store),
        client.clone(),
        session.state(),
        link.options,
    )));
    loop {
        match returns.go_on(task, &client, &mut revision).await {
            Ok(false) => {}
            Ok(true) => {
                // The account's newest bodies, as after a resync.
                _preload = Preload(tokio::spawn(preload_after_flush(
                    Arc::clone(&task.store),
                    client.clone(),
                    session.clone(),
                    link.options,
                )));
            }
            Err(ended) => return ended,
        }
        tokio::select! {
            Some(synced) = returns.syncs.join_next(), if !returns.syncs.is_empty() => {
                returns.synced(synced);
            }
            change = changes.next() => {
                let event = match change {
                    Some(RemoteChange::Changed { revision: next, diff }) => {
                        revision = revision.max(next);
                        returns.see(next, diff.status.as_ref());
                        Event::RemoteSynced { revision: next, diff, snapshot: false }
                    }
                    Some(RemoteChange::Resync { revision: next, state }) => {
                        revision = next;
                        returns.see(next, state.status.as_ref());
                        // A resync may bring another account scope (ADR 0017, Amendment 1):
                        // pre-loading starts again over the accounts the device carries now,
                        // once the engine has the snapshot.
                        _preload = Preload(tokio::spawn(preload_after_flush(
                            Arc::clone(&task.store),
                            client.clone(),
                            session.clone(),
                            link.options,
                        )));
                        Event::RemoteSynced { revision: next, diff: state, snapshot: true }
                    }
                    None => {
                        return Ended::Lost(format!(
                            "lost the connection to {}:{}",
                            server.host, server.port
                        ));
                    }
                };
                if let Err(err) = session.ingest(event).await {
                    return gone(err);
                }
            }
            ctl = control.recv() => match ctl {
                // The task reads no change while it waits for the snapshot, so the snapshot is
                // at least as new as every change it ingested.
                Some(Control::Sync(ack)) => {
                    if let Err(ended) = resync(&client, session, &mut revision).await {
                        return ended;
                    }
                    let _ = ack.send(());
                }
                Some(Control::Reconnect) => return Ended::Redial,
                None => return Ended::Gone,
            },
            changed = states.changed() => {
                if changed.is_err() {
                    return Ended::Gone;
                }
                let (still, waiting) = {
                    let state = states.borrow_and_update();
                    (
                        pinned(&state).as_ref() == Some(server),
                        state.link.as_ref().is_some_and(|link| !link.queued.is_empty()),
                    )
                };
                if !still {
                    tracing::info!(host = %server.host, port = server.port, "dail server link removed");
                    return Ended::Unlinked;
                }
                // Requeued while online (an answer lost, or older commands waiting).
                if waiting {
                    match replay(task, &client, false).await {
                        Ok(true) => {
                            if let Err(ended) = resync(&client, session, &mut revision).await {
                                return ended;
                            }
                        }
                        Ok(false) => {}
                        Err(ended) => return ended,
                    }
                }
            }
        }
    }
}

/// The returns of accounts in direct mode over one connection (ADR 0017, Amendment 3, RES-4). The
/// engine keeps the steps (`link.direct.<account>.returning`); this does what each one needs of
/// the dail server and reports it (`return_ready`, right before the snapshot taken after it).
struct Returns {
    client: RemoteClient,
    /// The accounts the server syncs now, with the revision that says so.
    server: watch::Sender<(u64, HashSet<AccountId>)>,
    /// The server's syncs that are waited for; each gives its account and step when it ended.
    syncs: JoinSet<(AccountId, u32)>,
    /// The steps whose sync was started.
    started: HashSet<(AccountId, u32)>,
    /// The steps whose sync ended.
    ended: HashSet<(AccountId, u32)>,
}

impl Returns {
    fn new(client: &RemoteClient) -> Self {
        Self {
            client: client.clone(),
            // Not known: `server_sync` looks before it waits.
            server: watch::Sender::new((0, HashSet::new())),
            syncs: JoinSet::new(),
            started: HashSet::new(),
            ended: HashSet::new(),
        }
    }

    /// The server's state changed to `revision`.
    fn see(&self, revision: u64, status: Option<&StatusState>) {
        self.server.send_modify(|(at, busy)| {
            *at = revision;
            if let Some(status) = status {
                *busy = syncing(status);
            }
        });
    }

    fn synced(&mut self, sync: Result<(AccountId, u32), tokio::task::JoinError>) {
        match sync {
            Ok(step) => {
                self.ended.insert(step);
            }
            Err(err) => tracing::warn!(error = %err, "waiting for the dail server's sync failed"),
        }
    }

    /// Does what the accounts' steps need now. `Ok(true)`: an account is the server's again.
    async fn go_on(
        &mut self,
        task: &Task,
        client: &RemoteClient,
        revision: &mut u64,
    ) -> Result<bool, Ended> {
        let state = task.session.state();
        let Some(link) = state.link.as_ref() else {
            return Ok(false);
        };
        let mut ready = Vec::new();
        for (account, direct) in &link.direct {
            let Some(now) = direct.returning else {
                continue;
            };
            let step = (*account, now.round);
            let done = match now.step {
                ReturnStep::Finish => false,
                // A sync that fails or takes too long does not hold the device.
                ReturnStep::Server => {
                    if self.started.insert(step) {
                        self.syncs.spawn(server_sync(
                            self.client.clone(),
                            task.session.clone(),
                            self.server.subscribe(),
                            step,
                        ));
                    }
                    now.overdue || self.ended.contains(&step)
                }
                // Sent by the replay of the queue.
                ReturnStep::Drafts => !link
                    .queued
                    .iter()
                    .any(|entry| entry.work.accounts.contains(account)),
            };
            if done {
                ready.push(step);
            }
        }
        if ready.is_empty() {
            return Ok(false);
        }
        let before = link.direct.len();
        // Taken after what the steps waited for. Nothing else ingests a snapshot in between.
        let (next, snapshot) = client
            .state()
            .await
            .map_err(|err| Ended::Lost(err.to_string()))?;
        *revision = next.max(*revision);
        self.see(next, snapshot.status.as_ref());
        for (account, round) in ready.iter().copied() {
            task.session
                .ingest(Event::ReturnReady { account, round })
                .await
                .map_err(|_| Ended::Gone)?;
        }
        task.session
            .ingest(synced(next, snapshot, true))
            .await
            .map_err(|_| Ended::Gone)?;
        // The engine has the snapshot when each account is at another step.
        let mut states = task.session.subscribe();
        let taken = |state: &Arc<AppState>| {
            let step = |account| state.link.as_ref()?.direct.get(account)?.returning;
            ready
                .iter()
                .all(|(account, round)| step(account).is_none_or(|now| now.round != *round))
        };
        let state = states.wait_for(taken).await.map_err(|_| Ended::Gone)?;
        let left = state.link.as_ref().map_or(0, |link| link.direct.len());
        Ok(left < before)
    }
}

/// The accounts that `status` says are being synced.
fn syncing(status: &StatusState) -> HashSet<AccountId> {
    let sync = status.sync.iter().filter(|(_, sync)| sync.is_syncing());
    sync.map(|(account, _)| *account).collect()
}

/// Has the dail server sync the account of `step` and waits until that round has ended, however it
/// did. Over a connection of its own, so that no command waits for it.
async fn server_sync(
    client: RemoteClient,
    session: SessionClient,
    mut server: watch::Receiver<(u64, HashSet<AccountId>)>,
    step: (AccountId, u32),
) -> (AccountId, u32) {
    let account = step.0;
    // What runs at the mail servers without an op (a folder, a deleted draft) ends first.
    if !matches!(
        tokio::time::timeout(FINISH_TIMEOUT, session.flush()).await,
        Ok(Ok(())) | Err(_)
    ) {
        return step;
    }
    let sync = async {
        let client = client.fork().await?;
        loop {
            let id = RequestId::from_uuid(uuid::Uuid::from_u128(RandomSeeds.next_seed()));
            let sync = Command::SyncNow {
                account: Some(account),
            };
            let answer = client
                .submit(&sync, Origin::Batch, id, id.as_uuid().as_u128())
                .await?;
            // The state after the command: the round runs in it, or has ended.
            let (at, state) = client.state().await?;
            let runs = state.status.as_ref().map(syncing);
            if runs.is_some_and(|busy| busy.contains(&account)) {
                let ended = server.wait_for(|(seen, busy)| *seen > at && !busy.contains(&account));
                if ended.await.is_err() {
                    return Ok(());
                }
            }
            let Ok(receipt) = answer else {
                return Ok(());
            };
            // A round that ran already may have looked before this device had finished: once more.
            let ran = receipt.data["already_syncing"]
                .as_array()
                .is_some_and(|accounts| !accounts.is_empty());
            if !ran {
                return Ok(());
            }
        }
    };
    let ended: Result<(), SyncError> = sync.await;
    if let Err(err) = ended {
        tracing::info!(error = %err, "the dail server did not sync a returning account");
    }
    step
}

/// Takes a fresh snapshot (at least as new as `revision`) and ingests it, then waits until
/// the engine has it.
async fn resync(
    client: &RemoteClient,
    session: &SessionClient,
    revision: &mut u64,
) -> Result<(), Ended> {
    match client.state().await {
        Ok((next, snapshot)) if next >= *revision => {
            *revision = next;
            session
                .ingest(synced(next, snapshot, true))
                .await
                .map_err(|_| Ended::Gone)?;
        }
        Ok(_) => {}
        Err(err) => return Err(Ended::Lost(err.to_string())),
    }
    // Answered once the engine has it: inputs are taken in order.
    session.flush_store().await.map_err(|_| Ended::Gone)
}

/// The fate of one queued command on replay.
enum Delivery {
    /// The server ran it.
    Delivered,
    /// The server (or the upload of its file) refused it: code and message.
    Refused(String, String),
    /// The connection broke: it stays queued.
    Lost(String),
}

/// The `ERR…` code a message starts with (ADR 0013).
fn error_code(message: &str) -> String {
    message
        .split_once(':')
        .map(|(code, _)| code)
        .filter(|code| code.starts_with("ERR"))
        .unwrap_or("ERR211")
        .to_owned()
}

/// Sends one queued command with its own request ID, seed and origin.
async fn deliver(client: &RemoteClient, entry: &QueuedCommand) -> Delivery {
    let refused = |err: &SyncError| {
        let message = err.to_string();
        Delivery::Refused(error_code(&message), message)
    };
    if let Err(err) = claimable(client, entry.origin) {
        return refused(&err);
    }
    let command = match &entry.command {
        Command::AttachFile { draft, path, index } => {
            let bytes = match read_upload(path).await {
                Ok(bytes) => bytes,
                Err(err) => return refused(&err),
            };
            match client
                .put_file(app_core::draft::file_name(path), &bytes)
                .await
            {
                Ok(path) => Command::AttachFile {
                    draft: *draft,
                    path,
                    index: *index,
                },
                Err(err @ SyncError::Refused { .. }) => return refused(&err),
                Err(err) => return Delivery::Lost(err.to_string()),
            }
        }
        command => command.clone(),
    };
    match client
        .submit(&command, entry.origin, entry.request_id, entry.seed)
        .await
    {
        Ok(Ok(_)) => Delivery::Delivered,
        Ok(Err(rejected)) => Delivery::Refused(rejected.code().to_owned(), rejected.to_string()),
        Err(err @ SyncError::Refused { .. }) => refused(&err),
        Err(err) => Delivery::Lost(err.to_string()),
    }
}

/// Sends the queue in order until it is empty (what gets queued meanwhile included), each
/// outcome ingested (`queued_delivered`, `queued_rejected`). With `go_online`, reports
/// `link_changed {online}` once nothing waits. `Ok(true)` if the server refused any.
async fn replay(task: &Task, client: &RemoteClient, go_online: bool) -> Result<bool, Ended> {
    let session = &task.session;
    let mut sent: HashSet<RequestId> = HashSet::new();
    let mut refused = false;
    loop {
        // Every input so far is in the state, the outcomes of this replay included.
        session.flush_store().await.map_err(|_| Ended::Gone)?;
        let state = session.state();
        let Some(link) = state.link.as_ref() else {
            return Ok(refused);
        };
        let waiting: Vec<QueuedCommand> = link
            .queued
            .iter()
            .filter(|entry| !sent.contains(&entry.request_id))
            .cloned()
            .collect();
        if waiting.is_empty() {
            if go_online && !link.is_online() {
                session
                    .ingest(Event::LinkChanged {
                        status: LinkStatus::Online,
                    })
                    .await
                    .map_err(|_| Ended::Gone)?;
                // Once more: a command may have been queued just before.
                continue;
            }
            return Ok(refused);
        }
        for entry in waiting {
            // On disk first: from here on the server may have run it (ADR 0017, Amendment 3).
            session
                .ingest(Event::QueuedSent {
                    request_id: entry.request_id,
                })
                .await
                .map_err(|_| Ended::Gone)?;
            session.flush_store().await.map_err(|_| Ended::Gone)?;
            let event = match deliver(client, &entry).await {
                Delivery::Delivered => Event::QueuedDelivered {
                    request_id: entry.request_id,
                },
                Delivery::Refused(code, error) => {
                    tracing::warn!(command = entry.command.name(), %error, "the dail server refused a queued command");
                    refused = true;
                    Event::QueuedRejected {
                        request_id: entry.request_id,
                        code,
                        error,
                        at_ms: task.clock.now_ms(),
                    }
                }
                Delivery::Lost(error) => return Err(Ended::Lost(error)),
            };
            sent.insert(entry.request_id);
            session.ingest(event).await.map_err(|_| Ended::Gone)?;
        }
    }
}

/// Aborts the pre-loading when the connection ends.
struct Preload(JoinHandle<()>);

impl Drop for Preload {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The bodies to pre-load: of the newest `limit` messages with a body on the server, INBOX
/// first, none larger than `PREFETCH_MAX_BYTES`.
fn preload_candidates(state: &AppState, limit: usize) -> Vec<String> {
    let in_inbox = |mailbox| {
        state
            .mailboxes
            .get(mailbox)
            .is_some_and(|m| m.role == Some(MailboxRole::Inbox))
    };
    let mut messages: Vec<(bool, i64, &str)> = state
        .messages
        .values()
        .filter(|m| m.size <= PREFETCH_MAX_BYTES)
        .filter_map(|m| match &m.body {
            BodyState::Fetched { blob } => Some((!in_inbox(&m.mailbox), -m.date_ms, blob.as_str())),
            BodyState::NotFetched | BodyState::Failed { .. } => None,
        })
        .collect();
    messages.sort_unstable();
    let mut seen = HashSet::new();
    messages
        .into_iter()
        .filter(|(_, _, blob)| seen.insert(*blob))
        .take(limit)
        .map(|(_, _, blob)| blob.to_owned())
        .collect()
}

/// [`preload`] over the state `session` has once the inputs submitted so far are applied.
async fn preload_after_flush(
    store: Arc<dyn Backend>,
    client: RemoteClient,
    session: SessionClient,
    options: RemoteOptions,
) {
    if session.flush_store().await.is_ok() {
        preload(store, client, session.state(), options).await;
    }
}

/// Pre-loads the newest bodies of `state` into `store` over connections of their own (see
/// [`RemoteOptions::preload_bodies`]).
async fn preload(
    store: Arc<dyn Backend>,
    client: RemoteClient,
    state: Arc<AppState>,
    options: RemoteOptions,
) {
    if options.preload_bodies == 0 || state.status.metered {
        return;
    }
    let mut waiting = VecDeque::new();
    for blob in preload_candidates(&state, options.preload_bodies) {
        if !matches!(store.get_blob(&blob).await, Ok(Some(_))) {
            waiting.push_back(blob);
        }
    }
    if waiting.is_empty() {
        return;
    }
    let total = waiting.len();
    let waiting = Arc::new(Mutex::new(waiting));
    let mut workers = tokio::task::JoinSet::new();
    for _ in 0..options.preload_connections.clamp(1, total) {
        let (store, client, waiting) = (Arc::clone(&store), client.clone(), Arc::clone(&waiting));
        workers.spawn(async move {
            let connection = match client.fork().await {
                Ok(connection) => connection,
                Err(err) => {
                    tracing::debug!(error = %err, "no connection to pre-load bodies");
                    return;
                }
            };
            loop {
                let Some(blob) = waiting.lock().pop_front() else {
                    return;
                };
                match connection.blob(&blob).await {
                    Ok(Some(bytes)) => {
                        cache_blob(store.as_ref(), &blob, bytes).await;
                    }
                    Ok(None) => {}
                    Err(err) => {
                        tracing::debug!(error = %err, "pre-loading bodies stopped");
                        return;
                    }
                }
            }
        });
    }
    while workers.join_next().await.is_some() {}
    tracing::debug!(bodies = total, "bodies pre-loaded");
}

/// Keeps the server's copy of blob `id` in the local store if it is what its content address
/// says; returns it if so.
async fn cache_blob(store: &dyn Backend, id: &str, bytes: Vec<u8>) -> Option<Vec<u8>> {
    if app_io::blob_id(&bytes) != id {
        tracing::warn!(
            blob = id,
            "the server's body does not match its content address"
        );
        return None;
    }
    if let Err(err) = store.put_blob(bytes.clone()).await {
        tracing::warn!(blob = id, error = %err, "cannot keep the server's body");
    }
    Some(bytes)
}

fn synced(revision: u64, diff: app_core::StateDiff, snapshot: bool) -> Event {
    Event::RemoteSynced {
        revision,
        diff: Box::new(diff),
        snapshot,
    }
}

/// Waits `delay`, or less if asked to dial now, the link changes or the session ends.
async fn pause(
    delay: Duration,
    control: &mut mpsc::UnboundedReceiver<Control>,
    states: &mut watch::Receiver<Arc<AppState>>,
    server: &ServerEndpoint,
) -> Pause {
    let sleep = tokio::time::sleep(delay);
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            () = &mut sleep => return Pause::Retry,
            ctl = control.recv() => match ctl {
                Some(Control::Reconnect) => return Pause::Nudged,
                // Offline: there is nothing to sync with; the waiter is answered by the drop.
                Some(Control::Sync(_)) => {}
                None => return Pause::Gone,
            },
            changed = states.changed() => {
                if changed.is_err() {
                    return Pause::Gone;
                }
                if pinned(&states.borrow_and_update()).as_ref() != Some(server) {
                    return Pause::Unlinked;
                }
            }
        }
    }
}

/// The backend of a remote profile: the device-local effects run on `inner` (the local store,
/// files, updates, pairing), and bodies the local store lacks are read from the server.
pub struct RemoteBackend {
    inner: Arc<dyn Backend>,
    link: Arc<RemoteLink>,
}

impl RemoteBackend {
    /// `inner` for the device's own effects, the server through `link`.
    pub fn new(inner: Arc<dyn Backend>, link: Arc<RemoteLink>) -> Self {
        Self { inner, link }
    }

    /// The server's copy of blob `id`, while connected, kept in the local store.
    async fn server_blob(&self, id: &str) -> Result<Option<Vec<u8>>, SyncError> {
        let Some(client) = self.link.client() else {
            return Ok(None);
        };
        Ok(match client.blob(id).await? {
            Some(bytes) => cache_blob(self.inner.as_ref(), id, bytes).await,
            None => None,
        })
    }
}

impl Backend for RemoteBackend {
    fn name(&self) -> &'static str {
        "remote"
    }

    fn load_state(&self) -> BoxFuture<'_, Result<Option<AppState>, SyncError>> {
        self.inner.load_state()
    }

    fn execute(&self, effect: Effect) -> BoxFuture<'_, Result<Vec<Event>, SyncError>> {
        Box::pin(async move {
            // `save_attachments` (`client_with_blob`): the body comes from the server when the
            // device does not have it.
            if let Effect::SaveAttachments {
                message,
                blob,
                parts,
                dir,
            } = &effect
                && self.inner.get_blob(blob).await?.is_none()
            {
                let raw = self.server_blob(blob).await?;
                let missing = raw.is_none().then(|| Event::BodyMissing {
                    message: *message,
                    blob: blob.clone(),
                });
                let saved = crate::saves::save_attachments(*message, raw, parts, dir).await;
                return Ok(std::iter::once(saved).chain(missing).collect());
            }
            // Only for an account in direct mode. The engine downloads the body, then asks again.
            if let Effect::ReadDraft { message, blob, .. } = &effect
                && self.get_blob(blob).await?.is_none()
            {
                return Ok(vec![Event::BodyMissing {
                    message: *message,
                    blob: blob.clone(),
                }]);
            }
            self.inner.execute(effect).await
        })
    }

    fn runs_beside(&self, effect: &Effect) -> bool {
        self.inner.runs_beside(effect)
    }

    fn execute_beside(&self, effect: Effect) -> BoxFuture<'_, crate::backend::Beside> {
        self.inner.execute_beside(effect)
    }

    fn get_blob<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>, SyncError>> {
        Box::pin(async move {
            match self.inner.get_blob(id).await? {
                Some(bytes) => Ok(Some(bytes)),
                None => self.server_blob(id).await,
            }
        })
    }

    fn put_blob(&self, bytes: Vec<u8>) -> BoxFuture<'_, Result<Option<String>, SyncError>> {
        self.inner.put_blob(bytes)
    }
}

/// A remote profile's session as the front ends reach it (`Connection::Remote`): the local
/// session, with the commands for the server forwarded over the link (see the module doc).
#[derive(Clone)]
pub struct RemoteSession {
    local: SessionClient,
    link: Arc<RemoteLink>,
    /// The device's own store (the local backend behind [`RemoteBackend`]): the bodies it
    /// holds open without the server (FLOW-14).
    store: Arc<dyn Backend>,
    seeds: Arc<dyn SeedSource>,
    clock: Arc<dyn Clock>,
}

impl std::fmt::Debug for RemoteSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteSession")
            .field("local", &self.local)
            .field("link", &self.link)
            .finish_non_exhaustive()
    }
}

/// The request ID of a submission dispatched with `seed`, as the engine derives it for a queued
/// command.
fn request_id(seed: u128) -> RequestId {
    RequestId::from_uuid(uuid::Uuid::from_u128(seed))
}

impl RemoteSession {
    pub(crate) fn new(
        local: SessionClient,
        link: Arc<RemoteLink>,
        store: Arc<dyn Backend>,
        seeds: Arc<dyn SeedSource>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            local,
            link,
            store,
            seeds,
            clock,
        }
    }

    /// The local session (the mirror).
    pub const fn local(&self) -> &SessionClient {
        &self.local
    }

    /// The link to the server.
    pub const fn link(&self) -> &Arc<RemoteLink> {
        &self.link
    }

    /// Dials the server now instead of waiting out the back-off, when the link is down (the
    /// app came to the front, the user pulled to refresh). A dial that is running is given up
    /// for a new one: it may hang on a network that is gone (a VPN that came up meanwhile).
    /// Does nothing while connected, or without a pinned server.
    pub fn dial_now(&self) {
        let down = self.local.state().link.as_ref().is_some_and(|link| {
            matches!(link.status, LinkStatus::Offline | LinkStatus::Connecting)
        });
        if down && self.linked() && !self.link.is_online() {
            self.link.reconnect();
        }
    }

    /// The device's network changed (another default network: a VPN came up, Wi-Fi gave way
    /// to mobile data): dials the server again now, connected or not. A connection made over
    /// the old network may never hear that it is gone (no keep-alive): it would stay *online*
    /// and silent until the app restarts.
    pub fn network_changed(&self) {
        if self.linked() {
            self.link.reconnect();
        }
    }

    /// Whether the profile is linked to a server it can connect to (a pinned server).
    fn linked(&self) -> bool {
        pinned(&self.local.state()).is_some()
    }

    /// Dispatches a command where its placement says (see the module doc). The outer error is
    /// the runtime's (the session is gone, the link broke: `ERR211`, the server refused the
    /// request: `ERR213`); the inner one the engine's rejection, the server's for commands that
    /// run there, or the mirror's (`ERR014` offline).
    pub async fn submit(&self, cmd: Command, origin: Origin) -> Result<SubmitResult, SyncError> {
        let placement = cmd.placement();
        if !placement.on_server() || !self.linked() {
            return self.local.submit(cmd, origin).await;
        }
        let client = self.link.client();
        if cmd.kind() == CommandKind::Query {
            // The server does not know yet what this device did with an account in direct mode.
            let client = client.filter(|_| !touches_direct(&self.local.state(), &cmd));
            return match client {
                Some(client) => {
                    claimable(&client, origin)?;
                    // What the device holds opens without the server (FLOW-14), for an origin
                    // the server accepts whatever its options: it decides the others.
                    if settled_origin(&client, origin) && self.holds_bodies(&cmd).await {
                        return self.local.submit(cmd, origin).await;
                    }
                    let seed = self.seeds.next_seed();
                    // The reader's bodies on a connection of their own (FLOW-11); a lost one
                    // is forgotten and the query asked again on the commands'.
                    if crate::bodies::wants_bodies(&cmd).is_some()
                        && let Some(reader) = self.link.reader(&client)
                    {
                        let answer = reader.submit(&cmd, origin, request_id(seed), seed).await;
                        match &answer {
                            Err(err) if is_lost(err) => self.link.drop_reader(),
                            _ => return answer,
                        }
                    }
                    let answer = client.submit(&cmd, origin, request_id(seed), seed).await;
                    if let Err(err) = &answer
                        && is_lost(err)
                    {
                        self.link.reconnect();
                    }
                    answer
                }
                // Answered from the mirror.
                None => self.local.submit(cmd, origin).await,
            };
        }
        // Refused before anything is applied: the server would refuse it too.
        if let Some(client) = &client {
            claimable(client, origin)?;
            keeps_login(client.hello(), &cmd)?;
        }
        // Uploaded first while connected; queued with the local path otherwise, uploaded on
        // replay.
        let uploaded = match (&cmd, placement, &client) {
            (
                Command::AttachFile { draft, path, index },
                Placement::ServerWithUpload,
                Some(client),
            ) if self.queue_is_empty() && !touches_direct(&self.local.state(), &cmd) => {
                let bytes = read_upload(path).await?;
                let path = match client
                    .put_file(app_core::draft::file_name(path), &bytes)
                    .await
                {
                    Ok(path) => path,
                    Err(err) => {
                        if is_lost(&err) {
                            self.link.reconnect();
                        }
                        return Err(err);
                    }
                };
                Some(Command::AttachFile {
                    draft: *draft,
                    path,
                    index: *index,
                })
            }
            _ => None,
        };
        let seed = self.seeds.next_seed();
        let id = request_id(seed);
        let (optimistic, here) = self.local.submit_placed(cmd.clone(), origin, seed).await?;
        let state = self.local.state();
        let link = state.link.as_ref();
        let queued = link.is_some_and(|link| link.queued.iter().any(|q| q.request_id == id));
        let refused_offline = matches!(optimistic, Err(app_core::CoreError::RefusedOffline { .. }));
        if queued || refused_offline {
            // Queued by the engine, to be replayed in order; or refused while offline.
            return Ok(optimistic);
        }
        // Work on accounts in direct mode, which this device does itself (RES-3); the engine queued
        // what is not.
        if here {
            return Ok(optimistic);
        }
        let queueable = optimistic.is_ok() && cmd.offline_policy() == OfflinePolicy::Queue;
        let waiting = link.is_some_and(|link| !link.queued.is_empty());
        let unsent_file = matches!(cmd, Command::AttachFile { .. }) && uploaded.is_none();
        let client = match client {
            Some(client) if !((waiting || unsent_file) && queueable) => client,
            // Older commands still wait (they go first), the connection is gone since, or the
            // file is not uploaded (its draft was a direct account's a moment ago): the replay
            // does that.
            _ if queueable => {
                self.requeue(id, seed, origin, cmd).await?;
                return Ok(optimistic);
            }
            Some(client) => client,
            // Rejected by the mirror, with nothing to ask instead.
            None if optimistic.is_err() => return Ok(optimistic),
            None => {
                return Err(SyncError::NotOnline {
                    command: cmd.name(),
                    status: status_name(link.map_or(LinkStatus::Offline, |link| link.status)),
                });
            }
        };
        let to_server = uploaded.unwrap_or_else(|| cmd.clone());
        match client.submit(&to_server, origin, id, seed).await {
            Ok(Ok(receipt)) => Ok(Ok(receipt)),
            Ok(Err(refused)) => {
                tracing::warn!(
                    command = to_server.name(),
                    error = %refused,
                    "the dail server refused a command"
                );
                // The mirror applied it: a fresh snapshot takes it back.
                if optimistic.is_ok() {
                    self.link.sync().await;
                }
                Ok(Err(refused))
            }
            // The server refused the request itself: the connection is fine, the mirror is
            // reset like for a rejected command.
            Err(err @ SyncError::Refused { .. }) => {
                tracing::warn!(command = to_server.name(), error = %err, "the dail server refused a request");
                if optimistic.is_ok() {
                    self.link.sync().await;
                }
                Err(err)
            }
            Err(err) => {
                self.link.reconnect();
                // Whether the server ran it is unknown: sent again on reconnect with the same
                // request ID, so that it runs once.
                if queueable {
                    self.requeue(id, seed, origin, cmd).await?;
                    return Ok(optimistic);
                }
                Err(err)
            }
        }
    }

    /// Whether `cmd` asks for bodies (`get_thread` / `get_message` with `include_body`) that
    /// the mirror can answer with alone: every message it returns is in the mirror with its body
    /// `fetched`, and that body is in the device's own store (or its parse in the session's
    /// cache). Nothing is parsed here: the answer's `attach_bodies` parses each body once.
    /// `false` sends the query to the server, which downloads a missing body.
    async fn holds_bodies(&self, cmd: &Command) -> bool {
        let Some(rich) = crate::bodies::wants_bodies(cmd) else {
            return false;
        };
        let blobs = {
            let state = self.local.state();
            let messages: Vec<MessageId> = match cmd {
                // The messages `get_thread` returns: those of the thread the state has.
                Command::GetThread { id, .. } => match state.threads.get(id) {
                    Some(thread) => thread
                        .messages
                        .iter()
                        .copied()
                        .filter(|m| state.messages.contains_key(m))
                        .collect(),
                    None => return false,
                },
                Command::GetMessage { id, .. } => vec![*id],
                _ => return false,
            };
            let mut blobs = Vec::with_capacity(messages.len());
            for id in messages {
                match state.messages.get(&id).map(|m| &m.body) {
                    Some(BodyState::Fetched { blob }) => blobs.push(blob.clone()),
                    _ => return false,
                }
            }
            blobs
        };
        for blob in blobs {
            if !crate::bodies::held(self.store.as_ref(), self.local.bodies(), &blob, rich).await {
                return false;
            }
        }
        true
    }

    /// Whether nothing waits in the offline queue.
    fn queue_is_empty(&self) -> bool {
        self.local
            .state()
            .link
            .as_ref()
            .is_none_or(|link| link.queued.is_empty())
    }

    /// Appends a command the mirror applied to the offline queue (`requeued`), and waits until
    /// the engine has it.
    async fn requeue(
        &self,
        request_id: RequestId,
        seed: u128,
        origin: Origin,
        command: Command,
    ) -> Result<(), SyncError> {
        self.local
            .ingest(Event::Requeued {
                entry: Box::new(QueuedCommand {
                    request_id,
                    seed,
                    origin,
                    command,
                    queued_at_ms: self.clock.now_ms(),
                    work: app_core::QueuedWork::default(),
                }),
            })
            .await?;
        self.local.flush_store().await
    }

    /// A dry run: on the server for its commands while online, else on the mirror.
    pub async fn preview(&self, cmd: Command, origin: Origin) -> Result<PreviewResult, SyncError> {
        if cmd.placement().on_server()
            && self.linked()
            && !touches_direct(&self.local.state(), &cmd)
            && let Some(client) = self.link.client()
        {
            claimable(&client, origin)?;
            let answer = client.preview(&cmd, origin).await;
            if let Err(err) = &answer
                && is_lost(err)
            {
                self.link.reconnect();
            }
            return answer;
        }
        self.local.preview(cmd, origin).await
    }

    /// Waits until the local effects issued so far are done and, while online, the offline
    /// queue is replayed, the server's effects are done too and the mirror has the server's
    /// state after them.
    pub async fn flush(&self) -> Result<(), SyncError> {
        self.local.flush().await?;
        if !self.linked() {
            return Ok(());
        }
        let Some(client) = self.link.client() else {
            return Ok(());
        };
        self.wait_replayed().await;
        if let Err(err) = client.flush().await {
            if is_lost(&err) {
                self.link.reconnect();
            }
            return Err(err);
        }
        self.link.sync().await;
        self.local.flush().await
    }

    /// Waits (at most the settle timeout) until the offline queue is empty or the link is
    /// down.
    async fn wait_replayed(&self) {
        let mut states = self.local.subscribe();
        let wait = async {
            loop {
                let done = {
                    let state = states.borrow_and_update();
                    state.link.as_ref().is_none_or(|link| {
                        link.queued.is_empty() || link.status == LinkStatus::Offline
                    })
                };
                if done || states.changed().await.is_err() {
                    return;
                }
            }
        };
        let _ = tokio::time::timeout(self.link.options.settle_timeout, wait).await;
    }

    /// The mirror's state.
    pub fn state(&self) -> Arc<AppState> {
        self.local.state()
    }

    /// The mirror's state, kept current.
    pub fn subscribe(&self) -> watch::Receiver<Arc<AppState>> {
        self.local.subscribe()
    }

    /// Waits (at most the settle timeout) until a pinned link has connected or failed once, so
    /// that a one-shot run (`dail exec`) does not refuse its first command while the link is
    /// still dialing. Returns the link's status; `None` without a pinned link.
    pub async fn wait_settled(&self) -> Option<LinkStatus> {
        let mut states = self.local.subscribe();
        let wait = async {
            loop {
                let status = {
                    let state = states.borrow_and_update();
                    pinned(&state)?;
                    state.link.as_ref().map(|link| link.status)
                };
                // `online` in the state precedes the shared client by a moment.
                let settled = match status {
                    Some(LinkStatus::Online) => self.link.is_online(),
                    Some(LinkStatus::Offline) => true,
                    _ => false,
                };
                if settled {
                    return status;
                }
                tokio::select! {
                    changed = states.changed() => if changed.is_err() { return status },
                    () = tokio::time::sleep(Duration::from_millis(20)) => {}
                }
            }
        };
        match tokio::time::timeout(self.link.options.settle_timeout, wait).await {
            Ok(status) => status,
            Err(_) => self.local.state().link.as_ref().map(|link| link.status),
        }
    }
}

/// Whether `cmd` is about an account in direct mode, or about every account while there is one.
fn touches_direct(state: &AppState, cmd: &Command) -> bool {
    let Some(link) = state.link.as_ref().filter(|link| !link.direct.is_empty()) else {
        return false;
    };
    let reach = cmd.account_reach(state);
    reach.every || reach.unknown || reach.accounts.iter().any(|a| link.direct.contains_key(a))
}

/// Whether `err` means the connection is gone (not a refusal by a working server).
const fn is_lost(err: &SyncError) -> bool {
    !matches!(err, SyncError::Refused { .. })
}

/// Whether the server accepts `origin` from this device whatever its options: `claimable`
/// leaves `mcp_allow_send` to the server (its `--allow-send`), so a query with that origin is
/// never answered by the mirror while connected (FLOW-14).
fn settled_origin(client: &RemoteClient, origin: Origin) -> bool {
    crate::serve::origin_allowed(client.hello().device.role, origin, false)
}

/// Refuses an origin the device's role may never claim on its server (`hello` names the
/// role), with the message the server would give.
fn claimable(client: &RemoteClient, origin: Origin) -> Result<(), SyncError> {
    let role = client.hello().device.role;
    // `mcp_allow_send` depends on the server's `--allow-send`: the server decides.
    if crate::serve::origin_allowed(role, origin, true) {
        return Ok(());
    }
    let origin = serde_json::to_value(origin)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default();
    Err(SyncError::Refused {
        method: "submit".to_owned(),
        code: crate::serve::ORIGIN_REFUSED,
        message: format!(
            "this device is paired as `{}` and may not submit as `{origin}` (user devices: gui, tui, cli, batch; agent devices: mcp)",
            role.as_str()
        ),
    })
}

/// Refuses an `add_account` or `update_account` with a `login` for a server that is too old to
/// know the field: it would ignore it and log in with the email address (RES-1).
fn keeps_login(hello: &crate::remote::Hello, cmd: &Command) -> Result<(), SyncError> {
    let login = matches!(
        cmd,
        Command::AddAccount { login: Some(_), .. } | Command::UpdateAccount { login: Some(_), .. }
    );
    if !login
        || hello
            .features
            .iter()
            .any(|f| f == crate::serve::ACCOUNT_LOGIN)
    {
        return Ok(());
    }
    Err(SyncError::Refused {
        method: "submit".to_owned(),
        code: crate::rpc::INVALID_PARAMS,
        message: format!(
            "it runs dail {}, which does not know usernames; update dail there first",
            hello.server_version
        ),
    })
}

const fn status_name(status: LinkStatus) -> &'static str {
    match status {
        LinkStatus::Connecting => "connecting",
        LinkStatus::Online => "online",
        LinkStatus::Offline => "offline",
    }
}

/// Reads the file at `path` for `attach_file` (a regular file of at most `MAX_UPLOAD_BYTES`).
async fn read_upload(path: &str) -> Result<Vec<u8>, SyncError> {
    let meta = tokio::fs::metadata(path)
        .await
        .map_err(|err| SyncError::Remote(format!("cannot read {path}: {err}")))?;
    let limit = u64::try_from(crate::serve::MAX_UPLOAD_BYTES).unwrap_or(u64::MAX);
    if !meta.is_file() || meta.len() > limit {
        return Err(SyncError::Remote(format!(
            "{path} is not a regular file of at most {} MiB",
            crate::serve::MAX_UPLOAD_BYTES / (1024 * 1024)
        )));
    }
    tokio::fs::read(path)
        .await
        .map_err(|err| SyncError::Remote(format!("cannot read {path}: {err}")))
}

#[cfg(test)]
mod tests {
    use app_core::{AccountId, DeviceId, DeviceRole, Secret};

    use super::*;

    /// RES-1: a username is not sent to a server that names no features (it would ignore it);
    /// anything else is.
    #[test]
    fn a_username_needs_a_server_that_knows_it() {
        let hello = |features: &[&str]| crate::remote::Hello {
            protocol: 1,
            server_version: "0.1.9".to_owned(),
            instance: "i".to_owned(),
            features: features.iter().map(|f| (*f).to_owned()).collect(),
            device: crate::remote::DeviceInfo {
                id: DeviceId::from_uuid(uuid::Uuid::from_u128(1)),
                name: "Phone".to_owned(),
                role: DeviceRole::User,
                accounts: app_core::AccountScope::All,
            },
        };
        let update = |login: Option<&str>| Command::UpdateAccount {
            id: AccountId::from_uuid(uuid::Uuid::from_u128(2)),
            display_name: Some("Bob".to_owned()),
            imap: None,
            smtp: None,
            login: login.map(Secret::new),
        };
        let new = hello(&[crate::serve::ACCOUNT_LOGIN]);
        keeps_login(&new, &update(Some("u1042"))).unwrap();
        keeps_login(&hello(&[]), &update(None)).unwrap();
        let err = keeps_login(&hello(&[]), &update(Some("u1042"))).unwrap_err();
        assert!(
            err.to_string().contains("runs dail 0.1.9"),
            "says what to do: {err}"
        );
        assert!(!err.to_string().contains("u1042"));
    }
}
