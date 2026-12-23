//! `Session`: the single owner of the `Engine` (`ARCHITECTURE.md §5.1`).
//!
//! Commands and events are serialized through one queue into one engine task, so the engine needs
//! no locks. Store and network effects run in order on worker tasks: one per account for its
//! servers and keyring, one for everything local (store writes stay in order); timers
//! (`ScheduleTick`) and watches run concurrently. Results come back as events through the same
//! engine task.

use std::collections::HashMap;
use std::sync::Arc;

use app_core::{
    AccountId, AppState, Command, CommandReceipt, CoreError, Ctx, DeviceId, Effect, Engine, Event,
    Origin, ReplayInput, ReplayRecord,
};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};

use crate::audit::{AuditLog, AuditWriter};
use crate::backend::Backend;
use crate::bodies::BodyCache;
use crate::clock::{Clock, SeedSource};
use crate::connection::Connection;
use crate::error::SyncError;
use crate::executor::run_effect;
use crate::link::{RemoteBackend, RemoteLink, RemoteOptions, RemoteSession};
use crate::secrets::SecretStore;

/// Queue depth of the input channel.
const INPUT_CAPACITY: usize = 256;

/// Result of one submitted command: the engine's receipt or its structured rejection.
pub type SubmitResult = Result<CommandReceipt, CoreError>;

enum Input {
    Command {
        cmd: Command,
        origin: Origin,
        /// The `Ctx::id_seed` to dispatch with; `None`: a fresh one.
        seed: Option<u128>,
        /// The paired device that submitted it (`Ctx::device`), on a dail server.
        device: Option<DeviceId>,
        reply: oneshot::Sender<SubmitResult>,
    },
    Event(Event),
    Flush(oneshot::Sender<()>),
    Preview {
        cmd: Command,
        origin: Origin,
        /// The paired device that asked (`Ctx::device`), on a dail server.
        device: Option<DeviceId>,
        reply: oneshot::Sender<PreviewResult>,
    },
}

/// The result of [`SessionClient::preview`]: what the command would do, or the rejection.
pub type PreviewResult = Result<app_core::Preview, CoreError>;

/// The owner of a running session. Dropping it (or calling [`Session::shutdown`]) stops the
/// engine task after in-flight effects complete; [`SessionClient`]s handed out by
/// [`Session::client`] then see [`SyncError::SessionClosed`].
pub struct Session {
    client: SessionClient,
    /// Dropping it tells the engine loop to stop taking inputs.
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
    /// The link to a dail server, for a session opened with [`Session::open_remote`].
    remote: Option<RemoteParts>,
}

/// The remote side of a session: its front ends' way in, and the link task.
struct RemoteParts {
    session: RemoteSession,
    task: Option<JoinHandle<()>>,
}

impl Drop for RemoteParts {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
        self.session.link().close();
    }
}

/// A cheap, cloneable handle that submits to a running session (e.g. for each IPC connection or
/// the MCP server). It does not keep the session alive: once the owner shuts it down, every call
/// fails with [`SyncError::SessionClosed`].
#[derive(Clone)]
pub struct SessionClient {
    backend: Arc<dyn Backend>,
    /// The parsed bodies of the receipts' messages, shared by every client ([`crate::bodies`]).
    bodies: Arc<BodyCache>,
    input: mpsc::Sender<Input>,
    state: watch::Receiver<Arc<AppState>>,
}

impl Session {
    /// Loads the persisted state from `backend` and starts the engine task. Must be called inside
    /// a tokio runtime.
    pub async fn open(
        backend: Arc<dyn Backend>,
        clock: Arc<dyn Clock>,
        seeds: Arc<dyn SeedSource>,
    ) -> Result<Self, SyncError> {
        Self::open_audited(backend, clock, seeds, None).await
    }

    /// Like [`Session::open`], and with `audit` every command and event the engine sees is
    /// appended to that audit log as a redacted replay record.
    pub async fn open_audited(
        backend: Arc<dyn Backend>,
        clock: Arc<dyn Clock>,
        seeds: Arc<dyn SeedSource>,
        audit: Option<AuditLog>,
    ) -> Result<Self, SyncError> {
        let initial = backend.load_state().await?.unwrap_or_default();
        // Publish what the engine starts from (`Engine::new` normalizes the snapshot, e.g.
        // cancels sends that were scheduled before a restart), not the raw snapshot.
        let engine = Engine::new(initial);
        let (input_tx, input_rx) = mpsc::channel(INPUT_CAPACITY);
        let (state_tx, state_rx) = watch::channel(Arc::new(engine.state().clone()));
        let (stop_tx, stop_rx) = oneshot::channel();
        let audit = audit.map(|log| log.start(clock.now_ms()));
        let task = tokio::spawn(
            EngineLoop {
                engine,
                backend: Arc::clone(&backend),
                clock,
                seeds,
                state_tx,
                audit,
            }
            .run(input_rx, stop_rx),
        );
        Ok(Self {
            client: SessionClient {
                backend,
                bodies: Arc::default(),
                input: input_tx,
                state: state_rx,
            },
            stop: stop_tx,
            task,
            remote: None,
        })
    }

    /// Opens a session that can be a device of a dail server (ADR 0017): `inner` runs the
    /// device's own effects behind a [`RemoteBackend`], and a link task connects to the server
    /// whenever `state.link.server` is pinned (a remote profile, or right after pairing), reading
    /// the device token from `secrets`. Front ends reach it through [`Session::connection`]
    /// (`Connection::Remote`); without a pinned link it behaves like [`Session::open_audited`].
    pub async fn open_remote(
        inner: Arc<dyn Backend>,
        secrets: Arc<dyn SecretStore>,
        clock: Arc<dyn Clock>,
        seeds: Arc<dyn SeedSource>,
        audit: Option<AuditLog>,
        options: RemoteOptions,
    ) -> Result<Self, SyncError> {
        let link = RemoteLink::new(options);
        let backend = Arc::new(RemoteBackend::new(Arc::clone(&inner), Arc::clone(&link)));
        let mut session =
            Self::open_audited(backend, Arc::clone(&clock), Arc::clone(&seeds), audit).await?;
        let task = link.spawn(
            session.client(),
            secrets,
            Arc::clone(&clock),
            Arc::clone(&inner),
        );
        session.remote = Some(RemoteParts {
            session: RemoteSession::new(session.client(), link, inner, seeds, clock),
            task,
        });
        Ok(session)
    }

    /// The front ends' way to this session: [`Connection::Remote`] for a session opened with
    /// [`Session::open_remote`] (commands for the server are forwarded), else
    /// [`Connection::Local`].
    pub fn connection(&self) -> Connection {
        match &self.remote {
            Some(remote) => Connection::Remote(remote.session.clone()),
            None => Connection::Local(self.client()),
        }
    }

    /// The remote side, for a session opened with [`Session::open_remote`].
    pub fn remote(&self) -> Option<&RemoteSession> {
        self.remote.as_ref().map(|remote| &remote.session)
    }

    /// A handle that submits to this session without owning it.
    pub fn client(&self) -> SessionClient {
        self.client.clone()
    }

    /// Dispatches a command; see [`SessionClient::submit`].
    pub async fn submit(&self, cmd: Command, origin: Origin) -> Result<SubmitResult, SyncError> {
        self.client.submit(cmd, origin).await
    }

    /// Feeds an external event (e.g. from tests) into the engine.
    pub async fn ingest(&self, event: Event) -> Result<(), SyncError> {
        self.client.ingest(event).await
    }

    /// A dry run; see [`SessionClient::preview`].
    pub async fn preview(&self, cmd: Command, origin: Origin) -> Result<PreviewResult, SyncError> {
        self.client.preview(cmd, origin).await
    }

    /// Waits for in-flight effects; see [`SessionClient::flush`].
    pub async fn flush(&self) -> Result<(), SyncError> {
        self.client.flush().await
    }

    /// See [`SessionClient::open_original`].
    pub async fn open_original(&self, blob: &str) -> Result<Option<std::path::PathBuf>, SyncError> {
        self.client.open_original(blob).await
    }

    /// The current state.
    pub fn state(&self) -> Arc<AppState> {
        self.client.state()
    }

    /// A receiver that is notified on every state change (`StateChanged`).
    pub fn subscribe(&self) -> watch::Receiver<Arc<AppState>> {
        self.client.subscribe()
    }

    /// Tells the engine the front-end is closing (drafts with unsaved changes are saved now),
    /// completes in-flight effects, then stops the engine task. Inputs that clients submit
    /// meanwhile are refused with [`SyncError::SessionClosed`].
    pub async fn shutdown(mut self) -> Result<(), SyncError> {
        // The link first: nothing from the server arrives while the session closes.
        drop(self.remote.take());
        self.client.ingest(Event::Closing {}).await?;
        self.client.flush().await?;
        drop(self.stop);
        drop(self.client);
        self.task.await.map_err(|_| SyncError::SessionClosed)
    }
}

impl std::fmt::Debug for SessionClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionClient")
            .field("backend", &self.backend.name())
            .finish_non_exhaustive()
    }
}

impl SessionClient {
    /// Dispatches a command. The outer error means the session is gone; the inner one is the
    /// engine's rejection. Message bodies requested with `include_body` are read from the store
    /// and added to the receipt after the engine answered, parsed on a blocking thread or taken
    /// from the session's cache of parsed bodies ([`crate::bodies`]).
    pub async fn submit(&self, cmd: Command, origin: Origin) -> Result<SubmitResult, SyncError> {
        self.submit_with(cmd, origin, None, None).await
    }

    /// Like [`SessionClient::submit`], dispatched with `seed` as `Ctx::id_seed`: a device of a
    /// dail server sends the seed it used offline, so the IDs the command creates here are the
    /// ones it already uses (ADR 0017).
    pub async fn submit_seeded(
        &self,
        cmd: Command,
        origin: Origin,
        seed: u128,
    ) -> Result<SubmitResult, SyncError> {
        self.submit_with(cmd, origin, Some(seed), None).await
    }

    /// Like [`SessionClient::submit_seeded`], for a dail server: `device` is the paired device
    /// that submitted the command (`Ctx::device`), so that an account it adds joins its scope
    /// (ADR 0017, Amendment 1).
    pub async fn submit_from_device(
        &self,
        cmd: Command,
        origin: Origin,
        seed: u128,
        device: DeviceId,
    ) -> Result<SubmitResult, SyncError> {
        self.submit_with(cmd, origin, Some(seed), Some(device))
            .await
    }

    /// The parsed bodies of the receipts' messages ([`crate::bodies`]).
    pub(crate) fn bodies(&self) -> &BodyCache {
        &self.bodies
    }

    async fn submit_with(
        &self,
        cmd: Command,
        origin: Origin,
        seed: Option<u128>,
        device: Option<DeviceId>,
    ) -> Result<SubmitResult, SyncError> {
        let bodies = crate::bodies::wants_bodies(&cmd);
        let (reply, response) = oneshot::channel();
        self.input
            .send(Input::Command {
                cmd,
                origin,
                seed,
                device,
                reply,
            })
            .await
            .map_err(|_| SyncError::SessionClosed)?;
        let mut result = response.await.map_err(|_| SyncError::SessionClosed)?;
        if let (Some(rich), Ok(receipt)) = (bodies, &mut result) {
            crate::bodies::attach_bodies(
                self.backend.as_ref(),
                &self.bodies,
                &mut receipt.data,
                rich,
            )
            .await;
        }
        Ok(result)
    }

    /// A dry run (`dry_run: true`): what `cmd` would do, from a copy of the engine
    /// ([`app_core::Engine::preview`]). Nothing changes, no effect runs, nothing is logged.
    pub async fn preview(&self, cmd: Command, origin: Origin) -> Result<PreviewResult, SyncError> {
        self.preview_with(cmd, origin, None).await
    }

    /// Like [`SessionClient::preview`], for a dail server: `device` is the paired device that
    /// asked (`Ctx::device`), so that its account scope applies to the dry run as to a
    /// submission (ADR 0017, Amendment 1).
    pub async fn preview_from_device(
        &self,
        cmd: Command,
        origin: Origin,
        device: DeviceId,
    ) -> Result<PreviewResult, SyncError> {
        self.preview_with(cmd, origin, Some(device)).await
    }

    async fn preview_with(
        &self,
        cmd: Command,
        origin: Origin,
        device: Option<DeviceId>,
    ) -> Result<PreviewResult, SyncError> {
        let (reply, response) = oneshot::channel();
        self.input
            .send(Input::Preview {
                cmd,
                origin,
                device,
                reply,
            })
            .await
            .map_err(|_| SyncError::SessionClosed)?;
        response.await.map_err(|_| SyncError::SessionClosed)
    }

    /// Feeds an external event (e.g. from IPC or tests) into the engine.
    pub async fn ingest(&self, event: Event) -> Result<(), SyncError> {
        self.input
            .send(Input::Event(event))
            .await
            .map_err(|_| SyncError::SessionClosed)
    }

    /// Waits until every store/network effect issued so far (and every effect those caused) has
    /// completed and been ingested. Pending timers are not waited for.
    pub async fn flush(&self) -> Result<(), SyncError> {
        let (reply, done) = oneshot::channel();
        self.input
            .send(Input::Flush(reply))
            .await
            .map_err(|_| SyncError::SessionClosed)?;
        done.await.map_err(|_| SyncError::SessionClosed)
    }

    /// The stored blob `id` (a raw message body), or `None` if the store has none. Reads only;
    /// the engine is not involved.
    pub async fn blob(&self, id: &str) -> Result<Option<Vec<u8>>, SyncError> {
        self.backend.get_blob(id).await
    }

    /// Writes the sanitized "open original" page of a stored message body (`blob`, from the
    /// envelope's `body: fetched`) to a private temporary file and returns its path; `None` if
    /// the store has no such blob. Reads only; the engine is not involved.
    pub async fn open_original(&self, blob: &str) -> Result<Option<std::path::PathBuf>, SyncError> {
        let Some(raw) = self.backend.get_blob(blob).await? else {
            return Ok(None);
        };
        let html = app_io::original::original_html(&raw);
        crate::original::write_page(html).await.map(Some)
    }

    /// The part `Content-ID: <cid>` of a stored message body (`blob`): an inline image the
    /// HTML shows as `cid:…`. `None` if the store has no such blob or the message no such part.
    /// Reads only; the engine is not involved.
    pub async fn inline_part(
        &self,
        blob: &str,
        cid: &str,
    ) -> Result<Option<app_io::mime::InlinePart>, SyncError> {
        let Some(raw) = self.backend.get_blob(blob).await? else {
            return Ok(None);
        };
        Ok(app_io::mime::inline_part(&raw, cid))
    }

    /// Attachment `part` of a stored message body (`blob`) with its safe file name, for a
    /// preview. `None` if the store has no such blob or the message no such attachment. Reads
    /// only; the engine is not involved.
    pub async fn attachment_part(
        &self,
        blob: &str,
        part: usize,
    ) -> Result<Option<(String, app_io::mime::InlinePart)>, SyncError> {
        let Some(raw) = self.backend.get_blob(blob).await? else {
            return Ok(None);
        };
        Ok(app_io::mime::attachment_part(&raw, part))
    }

    /// Writes a private temporary copy of attachment `part` of a stored body (for the system
    /// viewer) and returns its path; `None` if there is no such blob or attachment.
    pub async fn open_attachment(
        &self,
        blob: &str,
        part: usize,
    ) -> Result<Option<std::path::PathBuf>, SyncError> {
        let Some((name, part)) = self.attachment_part(blob, part).await? else {
            return Ok(None);
        };
        crate::original::write_copy(&name, &part.bytes)
            .await
            .map(Some)
    }

    /// The current state.
    pub fn state(&self) -> Arc<AppState> {
        Arc::clone(&self.state.borrow())
    }

    /// A receiver that is notified on every state change (`StateChanged`).
    pub fn subscribe(&self) -> watch::Receiver<Arc<AppState>> {
        self.state.clone()
    }
}

/// The engine loop's fairness bound (FLOW-4): after this many inputs in a row a waiting effect
/// result goes next, and after this many picks of anything else a ready timer does.
const FAIR_TURN: usize = 8;

/// What the engine loop takes next.
enum Next {
    Input(Option<Input>),
    Result(Vec<Event>),
    Timer(Result<Vec<Event>, tokio::task::JoinError>),
    Stop,
}

struct EngineLoop {
    engine: Engine,
    backend: Arc<dyn Backend>,
    clock: Arc<dyn Clock>,
    seeds: Arc<dyn SeedSource>,
    state_tx: watch::Sender<Arc<AppState>>,
    audit: Option<AuditWriter>,
}

impl EngineLoop {
    async fn run(mut self, mut input: mpsc::Receiver<Input>, mut stop: oneshot::Receiver<()>) {
        let (done_tx, mut done_rx) = mpsc::unbounded_channel::<Vec<Event>>();
        let mut lanes = Lanes::new(Arc::clone(&self.backend), Arc::clone(&self.clock), done_tx);
        let mut timers: JoinSet<Vec<Event>> = JoinSet::new();
        let mut in_flight: usize = 0;
        let mut flush_waiters: Vec<oneshot::Sender<()>> = Vec::new();
        let mut input_open = true;
        let mut inputs_in_row: usize = 0;
        let mut picks_since_timer: usize = 0;

        loop {
            if in_flight == 0 {
                for waiter in flush_waiters.drain(..) {
                    let _ = waiter.send(());
                }
                if !input_open {
                    break;
                }
            }
            // FLOW-4: inputs (the user's and agents' commands) before effect results, results
            // before timers; a fairness turn serves a waiting result after `FAIR_TURN` inputs in
            // a row, and a ready timer after `FAIR_TURN` other picks, so neither starves.
            let fair_result = if inputs_in_row >= FAIR_TURN {
                done_rx.try_recv().ok().map(Next::Result)
            } else {
                None
            };
            let fair_timer = if fair_result.is_none() && picks_since_timer >= FAIR_TURN {
                timers.try_join_next().map(Next::Timer)
            } else {
                None
            };
            let next = match fair_result.or(fair_timer) {
                Some(next) => next,
                None => tokio::select! {
                    biased;
                    // The owner is gone or shutting down: refuse further inputs.
                    _ = &mut stop, if input_open => Next::Stop,
                    next = input.recv(), if input_open => Next::Input(next),
                    Some(events) = done_rx.recv() => Next::Result(events),
                    Some(joined) = timers.join_next(), if !timers.is_empty() => Next::Timer(joined),
                    // Input closed and the worker is gone: nothing can make progress any more.
                    else => break,
                },
            };
            match &next {
                Next::Input(_) => inputs_in_row = inputs_in_row.saturating_add(1),
                Next::Result(_) => inputs_in_row = 0,
                Next::Timer(_) | Next::Stop => {}
            }
            picks_since_timer = match &next {
                Next::Timer(_) => 0,
                _ => picks_since_timer.saturating_add(1),
            };
            let effects = match next {
                Next::Input(next) => match next {
                    Some(Input::Command {
                        cmd,
                        origin,
                        seed,
                        device,
                        reply,
                    }) => {
                        let (result, effects) = self.dispatch(cmd, origin, seed, device);
                        let _ = reply.send(result);
                        effects
                    }
                    Some(Input::Event(event)) => self.ingest(event),
                    Some(Input::Preview {
                        cmd,
                        origin,
                        device,
                        reply,
                    }) => {
                        let ctx = Ctx {
                            device,
                            ..self.ctx(origin)
                        };
                        let _ = reply.send(self.engine.preview(cmd, &ctx));
                        Vec::new()
                    }
                    Some(Input::Flush(waiter)) => {
                        flush_waiters.push(waiter);
                        Vec::new()
                    }
                    None => {
                        input_open = false;
                        Vec::new()
                    }
                },
                Next::Result(events) => {
                    in_flight = in_flight.saturating_sub(1);
                    events
                        .into_iter()
                        .flat_map(|event| self.ingest(event))
                        .collect()
                }
                Next::Timer(joined) => match joined {
                    Ok(events) => events
                        .into_iter()
                        .flat_map(|event| self.ingest(event))
                        .collect(),
                    Err(err) => {
                        tracing::warn!(error = %err, "timer task failed");
                        Vec::new()
                    }
                },
                Next::Stop => {
                    input_open = false;
                    input.close();
                    Vec::new()
                }
            };
            for effect in effects {
                match effect {
                    // Timers and watches wait for the world, so they run beside the worker and
                    // `flush` does not wait for them.
                    Effect::ScheduleTick { .. } | Effect::WatchMailbox { .. } => {
                        let backend = Arc::clone(&self.backend);
                        let clock = Arc::clone(&self.clock);
                        timers.spawn(async move {
                            run_effect(backend.as_ref(), clock.as_ref(), effect).await
                        });
                    }
                    effect => {
                        if lanes.send(effect) {
                            in_flight += 1;
                        } else {
                            tracing::error!("effect worker stopped; effect dropped");
                        }
                    }
                }
            }
        }
        timers.abort_all();
        lanes.close().await;
        if let Some(audit) = self.audit.take() {
            audit.finish().await;
        }
    }

    fn ctx(&self, origin: Origin) -> Ctx {
        Ctx {
            now_ms: self.clock.now_ms(),
            id_seed: self.seeds.next_seed(),
            origin,
            device: None,
        }
    }

    fn dispatch(
        &mut self,
        cmd: Command,
        origin: Origin,
        seed: Option<u128>,
        device: Option<DeviceId>,
    ) -> (SubmitResult, Vec<Effect>) {
        let mut ctx = self.ctx(origin);
        if let Some(seed) = seed {
            ctx.id_seed = seed;
        }
        ctx.device = device;
        if let Some(audit) = &self.audit {
            audit.record(&ReplayRecord::new(&ctx, ReplayInput::Command(cmd.clone())));
        }
        match self.engine.dispatch(cmd, &ctx) {
            Ok(outcome) => {
                self.publish();
                (Ok(outcome.receipt), outcome.effects)
            }
            Err(err) => (Err(err), Vec::new()),
        }
    }

    fn ingest(&mut self, event: Event) -> Vec<Effect> {
        let ctx = self.ctx(Origin::Runtime);
        if let Some(audit) = &self.audit {
            audit.record(&ReplayRecord::new(&ctx, ReplayInput::Event(event.clone())));
        }
        let name = event.name();
        match self.engine.ingest(event, &ctx) {
            Ok(outcome) => {
                self.publish();
                outcome.effects
            }
            Err(err) => {
                tracing::warn!(event = name, error = %err, "event rejected");
                Vec::new()
            }
        }
    }

    fn publish(&self) {
        let state = self.engine.state();
        if self.state_tx.borrow().as_ref() != state {
            self.state_tx.send_replace(Arc::new(state.clone()));
        }
    }
}

/// Which worker runs an effect: each account's server and keyring effects in order on its own
/// worker, so that a slow or unreachable server delays only its account; everything local
/// (store writes, files, the index) in order on one more; lookups of other servers (autoconfig)
/// on their own, as they may take seconds; updates of dail on theirs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Lane {
    Local,
    Lookup,
    Update,
    Account(AccountId),
}

fn lane(effect: &Effect) -> Lane {
    match effect {
        Effect::VerifyAccount { account, .. }
        | Effect::StoreSecret { account, .. }
        | Effect::DeleteSecret { account, .. }
        | Effect::ListMailboxes { account, .. }
        | Effect::FetchEnvelopes { account, .. }
        | Effect::ResyncFlags { account, .. }
        | Effect::FetchBody { account, .. }
        | Effect::FetchOlder { account, .. }
        | Effect::RunRemoteOp { account, .. }
        | Effect::SaveDraft { account, .. }
        | Effect::DeleteDraft { account, .. }
        | Effect::ManageFolder { account, .. }
        | Effect::ReadSettingsBlob { account, .. }
        | Effect::WriteSettingsBlob { account, .. }
        | Effect::SearchMailbox { account, .. }
        | Effect::SmtpSend { account, .. }
        | Effect::WatchMailbox { account, .. } => Lane::Account(*account),
        Effect::PersistState { .. }
        | Effect::ScheduleTick { .. }
        | Effect::InspectAttachment { .. }
        | Effect::ReadDraft { .. }
        | Effect::SaveAttachments { .. }
        | Effect::CompactStore { .. }
        | Effect::SearchIndex { .. } => Lane::Local,
        // Other servers (autoconfig, ADR 0006), and the dail server's link and pairing (ADR
        // 0017), in order.
        Effect::DiscoverServers { .. }
        | Effect::ProbeServer { .. }
        | Effect::PairWithServer { .. }
        | Effect::DisconnectServer { .. }
        | Effect::OpenPairing { .. }
        | Effect::RevokeDevice { .. }
        | Effect::SetDeviceAccounts { .. } => Lane::Lookup,
        // Downloads take minutes; they must not hold up the store or the lookups.
        Effect::CheckForUpdates { .. }
        | Effect::DownloadUpdate { .. }
        | Effect::InstallUpdate { .. } => Lane::Update,
    }
}

/// The effect workers, one per [`Lane`], started on first use.
struct Lanes {
    backend: Arc<dyn Backend>,
    clock: Arc<dyn Clock>,
    done: mpsc::UnboundedSender<Vec<Event>>,
    senders: HashMap<Lane, mpsc::UnboundedSender<Effect>>,
    workers: Vec<JoinHandle<()>>,
}

impl Lanes {
    fn new(
        backend: Arc<dyn Backend>,
        clock: Arc<dyn Clock>,
        done: mpsc::UnboundedSender<Vec<Event>>,
    ) -> Self {
        Self {
            backend,
            clock,
            done,
            senders: HashMap::new(),
            workers: Vec::new(),
        }
    }

    /// Queues `effect` on its lane; `false` if that worker is gone.
    fn send(&mut self, effect: Effect) -> bool {
        let key = lane(&effect);
        let sender = self.senders.entry(key).or_insert_with(|| {
            let (tx, rx) = mpsc::unbounded_channel();
            self.workers.push(tokio::spawn(worker(
                Arc::clone(&self.backend),
                Arc::clone(&self.clock),
                rx,
                self.done.clone(),
            )));
            tx
        });
        sender.send(effect).is_ok()
    }

    /// Lets every worker finish what it has, then waits for them.
    async fn close(self) {
        drop(self.senders);
        for worker in self.workers {
            if let Err(err) = worker.await {
                tracing::warn!(error = %err, "effect worker failed");
            }
        }
    }
}

/// Runs one lane's effects one at a time, in order, except that a body fetch the user waits on
/// (`FetchBody { background: false }`, FLOW-1) goes before everything else queued, and a
/// background one (`FetchBody { background: true }`, MISC-29) waits until nothing else is. It
/// takes new effects while one runs, so that a duplicate of the body fetch that runs is dropped
/// (FLOW-2). Every effect it takes reports to `done` exactly once, a dropped one with no events,
/// or the engine loop's `in_flight` count and `flush` go wrong.
async fn worker(
    backend: Arc<dyn Backend>,
    clock: Arc<dyn Clock>,
    mut work: mpsc::UnboundedReceiver<Effect>,
    done: mpsc::UnboundedSender<Vec<Event>>,
) {
    let mut queue = LaneQueue::default();
    let mut open = true;
    loop {
        let mut dropped = 0;
        while let Ok(effect) = work.try_recv() {
            dropped += queue.push(effect);
        }
        if !report_dropped(&done, dropped) {
            break;
        }
        let effect = match queue.pop() {
            Some(effect) => effect,
            None if open => match work.recv().await {
                Some(effect) => {
                    if !report_dropped(&done, queue.push(effect)) {
                        break;
                    }
                    continue;
                }
                None => break,
            },
            None => break,
        };
        let run = run_effect(backend.as_ref(), clock.as_ref(), effect);
        tokio::pin!(run);
        let events = loop {
            tokio::select! {
                events = &mut run => break events,
                next = work.recv(), if open => match next {
                    Some(effect) => {
                        if !report_dropped(&done, queue.push(effect)) {
                            return;
                        }
                    }
                    None => open = false,
                },
            }
        };
        queue.finish();
        if done.send(events).is_err() {
            break;
        }
    }
}

/// Reports `count` dropped effects to `done`, each as an empty result; `false` if the engine
/// loop is gone.
fn report_dropped(done: &mpsc::UnboundedSender<Vec<Event>>, count: usize) -> bool {
    (0..count).all(|_| done.send(Vec::new()).is_ok())
}

/// Which message a `FetchBody` downloads, for the lane's one-fetch-per-message rule (FLOW-2):
/// the engine's message and where it lives on the server. Two fetches of one message from
/// different places (it moved in between) are not duplicates: both run, as before.
#[derive(Clone, PartialEq, Eq)]
struct BodyKey {
    account: AccountId,
    message: app_core::MessageId,
    path: String,
    uid_validity: u32,
    uid: u32,
}

impl BodyKey {
    fn of(effect: &Effect) -> Option<Self> {
        match effect {
            Effect::FetchBody {
                account,
                message,
                path,
                uid_validity,
                uid,
                ..
            } => Some(Self {
                account: *account,
                message: *message,
                path: path.clone(),
                uid_validity: *uid_validity,
                uid: *uid,
            }),
            _ => None,
        }
    }

    /// Whether `effect` fetches this message (without building its key).
    fn fetched_by(&self, effect: &Effect) -> bool {
        matches!(effect, Effect::FetchBody {
            account,
            message,
            path,
            uid_validity,
            uid,
            ..
        } if *account == self.account
            && *message == self.message
            && *path == self.path
            && *uid_validity == self.uid_validity
            && *uid == self.uid)
    }
}

/// A lane's waiting effects in three tiers, each first in, first out: body fetches the user
/// waits on (FLOW-1), then every other effect in the lane's order, then background body fetches
/// (MISC-29). Only `FetchBody` changes place: it is read-only (`BODY.PEEK[]`, UIDVALIDITY
/// checked) and its result merges the same in any order, whereas draft deletes, the op queue and
/// the modseq rule rely on the order of everything else.
///
/// It keeps one `FetchBody` per message, queued or running, in the higher tier (FLOW-2): a
/// foreground fetch replaces a queued background one, and a fetch of a message that is already
/// queued in the foreground or runs is dropped, as its `BodyFetched` answers both.
#[derive(Default)]
struct LaneQueue {
    foreground: std::collections::VecDeque<Effect>,
    ordered: std::collections::VecDeque<Effect>,
    background: std::collections::VecDeque<Effect>,
    /// The body fetch that runs, taken by [`Self::pop`] and ended by [`Self::finish`].
    running: Option<BodyKey>,
}

impl LaneQueue {
    /// Queues `effect`; returns how many effects it dropped (the new one, or a queued background
    /// fetch it replaces), each of which owes the engine loop an empty result.
    fn push(&mut self, effect: Effect) -> usize {
        let Some(key) = BodyKey::of(&effect) else {
            self.ordered.push_back(effect);
            return 0;
        };
        let same = |queued: &Effect| key.fetched_by(queued);
        if self.running.as_ref() == Some(&key) || self.foreground.iter().any(same) {
            return 1;
        }
        if let Effect::FetchBody {
            background: true, ..
        } = effect
        {
            if self.background.iter().any(same) {
                return 1;
            }
            self.background.push_back(effect);
            return 0;
        }
        let before = self.background.len();
        self.background.retain(|queued| !same(queued));
        self.foreground.push_back(effect);
        before - self.background.len()
    }

    /// The next effect to run, recorded as running until [`Self::finish`].
    fn pop(&mut self) -> Option<Effect> {
        let effect = self
            .foreground
            .pop_front()
            .or_else(|| self.ordered.pop_front())
            .or_else(|| self.background.pop_front())?;
        self.running = BodyKey::of(&effect);
        Some(effect)
    }

    /// The effect [`Self::pop`] gave has run.
    fn finish(&mut self) {
        self.running = None;
    }
}

#[cfg(test)]
mod tests {
    use super::LaneQueue;
    use app_core::{AccountId, Effect, Endpoint, ImapLogin, MessageId, SecretRef, Security};

    fn body(uid: u32, background: bool) -> Effect {
        let account = AccountId::from_uuid(uuid::Uuid::from_u128(1));
        Effect::FetchBody {
            account,
            message: MessageId::from_uuid(uuid::Uuid::from_u128(u128::from(uid))),
            path: "INBOX".into(),
            imap: ImapLogin {
                login: "me@example.com".into(),
                server: Endpoint {
                    host: "imap.example.com".into(),
                    port: 993,
                    security: Security::Tls,
                },
                secret: SecretRef::for_account(account),
                trusted: Vec::new(),
            },
            uid_validity: 1,
            uid,
            background,
        }
    }

    fn uid(effect: Option<Effect>) -> Option<u32> {
        match effect {
            Some(Effect::FetchBody { uid, .. }) => Some(uid),
            _ => None,
        }
    }

    #[test]
    fn background_fetches_wait_behind_every_other_effect_in_order() {
        let mut queue = LaneQueue::default();
        for effect in [body(1, true), body(2, false), body(3, true), body(4, false)] {
            assert_eq!(queue.push(effect), 0);
        }
        let order: Vec<_> = std::iter::from_fn(|| uid(queue.pop())).collect();
        assert_eq!(order, vec![2, 4, 1, 3]);
    }

    fn tick(at_ms: i64) -> Effect {
        Effect::ScheduleTick { at_ms }
    }

    #[test]
    fn user_fetches_go_first_and_other_effects_keep_their_order() {
        let mut queue = LaneQueue::default();
        queue.push(tick(10));
        queue.push(body(1, true));
        queue.push(tick(20));
        queue.push(body(2, false));
        queue.push(tick(30));
        queue.push(body(3, false));
        queue.push(body(4, true));
        let order: Vec<_> = std::iter::from_fn(|| queue.pop())
            .map(|effect| match effect {
                Effect::FetchBody {
                    uid, background, ..
                } => format!("{}{uid}", if background { "bg" } else { "fg" }),
                Effect::ScheduleTick { at_ms } => format!("tick{at_ms}"),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(
            order,
            vec!["fg2", "fg3", "tick10", "tick20", "tick30", "bg1", "bg4"]
        );
    }

    fn label(effect: Option<Effect>) -> Option<String> {
        match effect? {
            Effect::FetchBody {
                uid, background, ..
            } => Some(format!("{}{uid}", if background { "bg" } else { "fg" })),
            other => Some(format!("{other:?}")),
        }
    }

    #[test]
    fn a_user_fetch_promotes_the_queued_pre_load_of_its_message() {
        let mut queue = LaneQueue::default();
        assert_eq!(queue.push(body(1, true)), 0);
        assert_eq!(queue.push(tick(10)), 0);
        assert_eq!(queue.push(body(2, true)), 0);
        // The pre-load of UID 2 is dropped (it owes an empty result) and the fetch goes first.
        assert_eq!(queue.push(body(2, false)), 1);
        let order: Vec<_> = std::iter::from_fn(|| label(queue.pop())).collect();
        assert_eq!(order, vec!["fg2", "ScheduleTick { at_ms: 10 }", "bg1"]);
    }

    #[test]
    fn a_lane_keeps_one_fetch_per_message() {
        let mut queue = LaneQueue::default();
        assert_eq!(queue.push(body(1, false)), 0);
        // A second fetch of a message queued in the foreground, in either tier, is dropped.
        assert_eq!(queue.push(body(1, false)), 1);
        assert_eq!(queue.push(body(1, true)), 1);
        assert_eq!(queue.push(body(2, true)), 0);
        assert_eq!(queue.push(body(2, true)), 1);
        assert_eq!(label(queue.pop()).as_deref(), Some("fg1"));
        // UID 1 runs: its `BodyFetched` answers a fetch of it pushed meanwhile.
        assert_eq!(queue.push(body(1, false)), 1);
        assert_eq!(queue.push(body(1, true)), 1);
        queue.finish();
        // Once it has run, a new fetch of it is queued again.
        assert_eq!(queue.push(body(1, false)), 0);
        assert_eq!(label(queue.pop()).as_deref(), Some("fg1"));
        queue.finish();
        assert_eq!(label(queue.pop()).as_deref(), Some("bg2"));
        // The pre-load that runs answers the user's fetch too.
        assert_eq!(queue.push(body(2, false)), 1);
        queue.finish();
        assert_eq!(label(queue.pop()), None);
    }

    #[test]
    fn fetches_of_one_message_from_two_places_are_not_duplicates() {
        let mut queue = LaneQueue::default();
        assert_eq!(queue.push(body(1, true)), 0);
        let moved = match body(1, false) {
            Effect::FetchBody {
                account,
                message,
                imap,
                uid_validity,
                uid,
                background,
                ..
            } => Effect::FetchBody {
                account,
                message,
                path: "Archive".into(),
                imap,
                uid_validity,
                uid,
                background,
            },
            other => other,
        };
        assert_eq!(queue.push(moved), 0);
        let order: Vec<_> = std::iter::from_fn(|| label(queue.pop())).collect();
        assert_eq!(order, vec!["fg1", "bg1"]);
    }
}
