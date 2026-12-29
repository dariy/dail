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
    AccountId, AppState, Command, CommandReceipt, CoreError, Ctx, DeviceId, Effect, EffectClass,
    Engine, Event, MessageId, Origin, ReplayInput, ReplayRecord,
};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;

use crate::audit::{AuditLog, AuditWriter};
use crate::backend::{Backend, BoxFuture};
use crate::bodies::BodyCache;
use crate::clock::{Clock, SeedSource};
use crate::connection::Connection;
use crate::error::SyncError;
use crate::executor::{run_beside, run_effect};
use crate::link::{RemoteBackend, RemoteLink, RemoteOptions, RemoteSession};
use crate::secrets::SecretStore;

/// Queue depth of the input channel.
const INPUT_CAPACITY: usize = 256;

/// Result of one submitted command: the engine's receipt or its structured rejection.
pub type SubmitResult = Result<CommandReceipt, CoreError>;

/// The answer to a command, and whether a device of a dail server does it itself, for accounts in
/// direct mode ([`Engine::runs_here`]).
type Placed = (SubmitResult, bool);

enum Input {
    Command {
        cmd: Command,
        origin: Origin,
        /// The `Ctx::id_seed` to dispatch with; `None`: a fresh one.
        seed: Option<u128>,
        /// The paired device that submitted it (`Ctx::device`), on a dail server.
        device: Option<DeviceId>,
        reply: oneshot::Sender<Placed>,
    },
    Event(Event),
    Flush(oneshot::Sender<()>),
    /// Like `Flush`, for the effects of the local lane only.
    FlushStore(oneshot::Sender<()>),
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
        Ok(self.submit_with(cmd, origin, None, None).await?.0)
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
        Ok(self.submit_placed(cmd, origin, seed).await?.0)
    }

    /// [`SessionClient::submit_seeded`], with whether this device does the command itself instead
    /// of its dail server (direct mode, ADR 0017, Amendment 3).
    pub(crate) async fn submit_placed(
        &self,
        cmd: Command,
        origin: Origin,
        seed: u128,
    ) -> Result<Placed, SyncError> {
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
        let answer = self.submit_with(cmd, origin, Some(seed), Some(device));
        Ok(answer.await?.0)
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
    ) -> Result<Placed, SyncError> {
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
        let (mut result, here) = response.await.map_err(|_| SyncError::SessionClosed)?;
        if let (Some(rich), Ok(receipt)) = (bodies, &mut result) {
            let missing = crate::bodies::attach_bodies(
                self.backend.as_ref(),
                &self.bodies,
                &mut receipt.data,
                rich,
            )
            .await;
            // A mirror calls bodies fetched that only its dail server has; without it they come
            // from the mail server, if the account is in direct mode.
            for (message, blob) in missing {
                self.body_missing(message, blob).await?;
            }
        }
        Ok((result, here))
    }

    /// Reports that the store lacks `blob`, the body of `message`, of an account in direct mode.
    async fn body_missing(&self, message: MessageId, blob: String) -> Result<(), SyncError> {
        let state = self.state();
        let direct = state.link.as_ref().is_some_and(|link| {
            let message = state.messages.get(&message);
            message.is_some_and(|m| link.direct.contains_key(&m.account))
        });
        if direct {
            self.ingest(Event::BodyMissing { message, blob }).await?;
        }
        Ok(())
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

    /// Like [`SessionClient::flush`], but waits only for the local work (the store above all), not
    /// for servers: every input so far is in the state and on disk.
    pub(crate) async fn flush_store(&self) -> Result<(), SyncError> {
        let (reply, done) = oneshot::channel();
        self.input
            .send(Input::FlushStore(reply))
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
    /// Boxed: an input is much larger than the other causes.
    Input(Option<Box<Input>>),
    Result(Vec<Event>),
    /// The result of an effect of the local lane.
    Local(Vec<Event>),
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
        // The local lane's results come apart, for `FlushStore`.
        let (local_tx, mut local_rx) = mpsc::unbounded_channel::<Vec<Event>>();
        let mut lanes = Lanes::new(
            Arc::clone(&self.backend),
            Arc::clone(&self.clock),
            done_tx,
            local_tx,
        );
        let mut timers: JoinSet<Vec<Event>> = JoinSet::new();
        // All of them, and those of the local lane.
        let mut in_flight: usize = 0;
        let mut local_in_flight: usize = 0;
        let mut flush_waiters: Vec<oneshot::Sender<()>> = Vec::new();
        let mut store_waiters: Vec<oneshot::Sender<()>> = Vec::new();
        let mut input_open = true;
        let mut inputs_in_row: usize = 0;
        let mut picks_since_timer: usize = 0;

        loop {
            if local_in_flight == 0 {
                for waiter in store_waiters.drain(..) {
                    let _ = waiter.send(());
                }
            }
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
                let local = local_rx.try_recv().ok().map(Next::Local);
                local.or_else(|| done_rx.try_recv().ok().map(Next::Result))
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
                    next = input.recv(), if input_open => Next::Input(next.map(Box::new)),
                    Some(events) = local_rx.recv() => Next::Local(events),
                    Some(events) = done_rx.recv() => Next::Result(events),
                    Some(joined) = timers.join_next(), if !timers.is_empty() => Next::Timer(joined),
                    // Input closed and the worker is gone: nothing can make progress any more.
                    else => break,
                },
            };
            match &next {
                Next::Input(_) => inputs_in_row = inputs_in_row.saturating_add(1),
                Next::Result(_) | Next::Local(_) => inputs_in_row = 0,
                Next::Timer(_) | Next::Stop => {}
            }
            picks_since_timer = match &next {
                Next::Timer(_) => 0,
                _ => picks_since_timer.saturating_add(1),
            };
            let effects = match next {
                Next::Input(next) => match next.map(|input| *input) {
                    Some(Input::Command {
                        cmd,
                        origin,
                        seed,
                        device,
                        reply,
                    }) => {
                        let (placed, effects) = self.dispatch(cmd, origin, seed, device);
                        let _ = reply.send(placed);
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
                    Some(Input::FlushStore(waiter)) => {
                        store_waiters.push(waiter);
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
                Next::Local(events) => {
                    in_flight = in_flight.saturating_sub(1);
                    local_in_flight = local_in_flight.saturating_sub(1);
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
                        let local = lane(&effect) == Lane::Local;
                        if lanes.send(effect) {
                            in_flight += 1;
                            local_in_flight += usize::from(local);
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
    ) -> (Placed, Vec<Effect>) {
        let mut ctx = self.ctx(origin);
        if let Some(seed) = seed {
            ctx.id_seed = seed;
        }
        ctx.device = device;
        if let Some(audit) = &self.audit {
            audit.record(&ReplayRecord::new(&ctx, ReplayInput::Command(cmd.clone())));
        }
        let here = self.engine.runs_here(&cmd, &ctx);
        match self.engine.dispatch(cmd, &ctx) {
            Ok(outcome) => {
                self.publish();
                ((Ok(outcome.receipt), here), outcome.effects)
            }
            Err(err) => ((Err(err), here), Vec::new()),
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

    /// Publishes the state if the input changed it. The published state shares `messages` and
    /// `threads` with the engine's until the next write (ADR 0019).
    fn publish(&self) {
        let state = self.engine.state();
        if state.changed_since(&self.state_tx.borrow()) {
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
        | Effect::WatchMailbox { account, .. }
        // The lane of the fetches they drop or raise (ADR 0018, FLOW-18).
        | Effect::DropPreloads { account, .. }
        | Effect::PromoteEnvelopes { account, .. }
        // In order, so that forgetting comes after a test that runs (RES-2).
        | Effect::StoreDeviceCredentials { account, .. }
        | Effect::ForgetDeviceCredentials { account, .. }
        | Effect::CloseConnections { account } => Lane::Account(*account),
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
    /// Where the local lane reports.
    local: mpsc::UnboundedSender<Vec<Event>>,
    senders: HashMap<Lane, mpsc::UnboundedSender<Effect>>,
    workers: Vec<JoinHandle<()>>,
}

impl Lanes {
    fn new(
        backend: Arc<dyn Backend>,
        clock: Arc<dyn Clock>,
        done: mpsc::UnboundedSender<Vec<Event>>,
        local: mpsc::UnboundedSender<Vec<Event>>,
    ) -> Self {
        Self {
            backend,
            clock,
            done,
            local,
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
                match key {
                    Lane::Local => self.local.clone(),
                    Lane::Lookup | Lane::Update | Lane::Account(_) => self.done.clone(),
                },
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

/// Runs one lane's effects one at a time, the order chosen by [`LaneQueue`] (ADR 0018): higher
/// classes first among the effects that may run, writes in the lane's order. Beside that, one
/// effect at a time that is interactive and passes runs on the account's connection for the
/// user when the backend has one (FLOW-18, [`Backend::runs_beside`]), so a step that runs on the
/// shared connection never delays an open; if that connection cannot be opened, the effect goes
/// back to the queue for the shared one. It takes new effects while one runs, so that a
/// duplicate of a body fetch that runs is dropped (FLOW-2), a `DropPreloads` removes the
/// pre-loads that still wait and a `PromoteEnvelopes` raises a waiting fetch. Every effect it
/// takes reports to `done` exactly once, a dropped one with no events, or the engine loop's
/// `in_flight` count and `flush` go wrong.
///
/// Ordering with the connection for the user: the engine relies on a shared step's result
/// reporting after every read that ran beside it (the modseq rule, pending flags overlaid on a
/// search, FLOW-9's early fetch before the listing). So a shared result that is ready while an
/// effect runs beside is held, and the next shared effect waits, until that effect has
/// reported; then the held result reports. A beside result is never held. A read declined
/// while a shared step runs or its result is held runs next on the shared connection, before
/// any other effect, and reports before the held result; one declined while the shared
/// connection is free goes back to the queue, first.
async fn worker(
    backend: Arc<dyn Backend>,
    clock: Arc<dyn Clock>,
    mut work: mpsc::UnboundedReceiver<Effect>,
    done: mpsc::UnboundedSender<Vec<Event>>,
) {
    let mut queue = LaneQueue::default();
    let mut open = true;
    let mut shared: Option<BoxFuture<'_, Vec<Event>>> = None;
    let mut beside: Option<BoxFuture<'_, Result<Vec<Event>, Box<Effect>>>> = None;
    // A shared result held until the beside effect that overlapped it has reported.
    let mut held: Option<Vec<Event>> = None;
    // A read the connection for the user declined while a shared step ran or was held: it runs
    // next on the shared connection, before the held result reports. Its body key stays
    // recorded as running beside until it has run.
    let mut declined: Option<Effect> = None;
    // The shared slot runs `declined`.
    let mut declined_running = false;
    loop {
        let mut dropped = 0;
        while let Ok(effect) = work.try_recv() {
            dropped += queue.push(effect);
        }
        if !report_dropped(&done, dropped) {
            return;
        }
        if beside.is_none()
            && declined.is_none()
            && !declined_running
            && let Some(effect) = queue.pop_beside(|effect| backend.runs_beside(effect))
        {
            let opened = opened_body(&effect);
            beside = Some(Box::pin(timed(
                opened,
                run_beside(backend.as_ref(), effect),
            )));
        }
        if shared.is_none() {
            if held.is_some() {
                if let Some(effect) = declined.take() {
                    declined_running = true;
                    let opened = opened_body(&effect);
                    let run = run_effect(backend.as_ref(), clock.as_ref(), effect);
                    shared = Some(Box::pin(timed(opened, run)));
                }
            } else if let Some(effect) = queue.pop() {
                let opened = opened_body(&effect);
                let run = run_effect(backend.as_ref(), clock.as_ref(), effect);
                shared = Some(Box::pin(timed(opened, run)));
            }
        }
        if shared.is_none() && beside.is_none() && held.is_none() && !open {
            return;
        }
        tokio::select! {
            events = running(&mut shared), if shared.is_some() => {
                shared = None;
                if declined_running {
                    // The declined read, then the shared result it overlapped.
                    declined_running = false;
                    queue.finish_beside();
                    if done.send(events).is_err() {
                        return;
                    }
                    if let Some(events) = held.take() {
                        queue.finish();
                        if done.send(events).is_err() {
                            return;
                        }
                    }
                } else if beside.is_some() || declined.is_some() {
                    // Its body key stays running, so a duplicate is still answered by it.
                    held = Some(events);
                } else {
                    queue.finish();
                    if done.send(events).is_err() {
                        return;
                    }
                }
            }
            result = running(&mut beside), if beside.is_some() => {
                beside = None;
                match result {
                    Ok(events) => {
                        queue.finish_beside();
                        if done.send(events).is_err() {
                            return;
                        }
                        if let Some(events) = held.take() {
                            queue.finish();
                            if done.send(events).is_err() {
                                return;
                            }
                        }
                    }
                    // Declined while a shared step runs or is held: it runs before that
                    // step's result reports.
                    Err(effect) if shared.is_some() || held.is_some() => {
                        declined = Some(*effect);
                    }
                    // Declined with the shared connection free: the lane's order.
                    Err(effect) => {
                        queue.finish_beside();
                        if !report_dropped(&done, queue.requeue(*effect)) {
                            return;
                        }
                    }
                }
            }
            next = work.recv(), if open => match next {
                Some(effect) => {
                    if !report_dropped(&done, queue.push(effect)) {
                        return;
                    }
                }
                None => open = false,
            },
        }
    }
}

/// Awaits the effect that runs in `slot` (a `select!` arm guards it with `slot.is_some()`).
async fn running<T>(slot: &mut Option<BoxFuture<'_, T>>) -> T {
    match slot {
        Some(run) => run.await,
        None => std::future::pending().await,
    }
}

/// The message whose body the user waits for, if `effect` fetches one: what `time_to_body`
/// traces (FLOW-21). Debug builds only.
fn opened_body(effect: &Effect) -> Option<app_core::MessageId> {
    match effect {
        Effect::FetchBody {
            message,
            class: EffectClass::Interactive,
            ..
        } if cfg!(debug_assertions) => Some(*message),
        _ => None,
    }
}

/// Logs that a body the user waits for leaves the lane, and how long it waited there since it
/// was asked for (`time_to_body`, FLOW-21).
fn trace_wait(effect: &Effect, asked: Instant) {
    if let Some(message) = opened_body(effect) {
        let waited_ms = asked.elapsed().as_millis();
        tracing::info!(%message, waited_ms, "time_to_body: left the lane");
    }
}

/// Awaits `run`; if it fetches the body `opened`, logs how long it took (`time_to_body`,
/// FLOW-21). A read the connection for the user declined logs twice: it runs twice.
async fn timed<T>(opened: Option<app_core::MessageId>, run: impl Future<Output = T>) -> T {
    let started = Instant::now();
    let result = run.await;
    if let Some(message) = opened {
        let took_ms = started.elapsed().as_millis();
        tracing::info!(%message, took_ms, "time_to_body: fetch ended");
    }
    result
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

/// Picks in a row that may pass over the oldest candidate before it runs whatever its class
/// (ADR 0018), the engine loop's fairness bound ([`FAIR_TURN`], FLOW-4).
const AGEING: usize = FAIR_TURN;

/// One waiting effect of a lane, with what the scheduler needs of it.
struct Queued {
    class: EffectClass,
    passes: bool,
    /// The connection for the user declined it (FLOW-18): it runs on the shared one.
    declined: bool,
    /// When it was queued, or last raised to its class (`time_to_body`).
    asked: Instant,
    effect: Effect,
}

/// A lane's waiting effects, in arrival order, and the scheduler over them (ADR 0018).
///
/// A pick looks at the *candidates*: the oldest effect that does not pass
/// ([`Effect::passes`]) and every effect that passes. It takes the candidate of the highest
/// class ([`Effect::class`]), the oldest among equals. So a higher class goes first, first in,
/// first out holds within a class, and an effect that does not pass never runs before an
/// earlier one that does not pass: draft deletes, the op queue and the modseq rule (§5.2 step
/// 3) rely on that order. The oldest candidate is always the oldest queued effect. After
/// [`AGEING`] picks in a row that passed over it, the next pick takes it, so bulk and
/// maintenance work is never starved.
///
/// It keeps one `FetchBody` per message, queued or running (FLOW-2): a fetch of a queued
/// message keeps the queued entry and its place, raises its class to the higher of the two and
/// is dropped; a fetch of the message that runs is dropped, as its `BodyFetched` answers both.
/// A `DropPreloads` is never queued: it removes the queued fetches of its messages of class
/// `soon` or lower and is dropped itself. A `PromoteEnvelopes` is never queued either: it raises
/// the queued `FetchEnvelopes` of its mailbox to `interactive`, which then passes (FLOW-18), and
/// is dropped itself; a fetch that runs is left alone.
///
/// [`Self::pop_beside`] takes the oldest effect that is interactive and passes for the
/// account's connection for the user (FLOW-18); it runs beside the one [`Self::pop`] gave.
#[derive(Default)]
struct LaneQueue {
    queued: std::collections::VecDeque<Queued>,
    /// The body fetch that runs, taken by [`Self::pop`] and ended by [`Self::finish`].
    running: Option<BodyKey>,
    /// The body fetch that runs on the connection for the user, taken by
    /// [`Self::pop_beside`] and ended by [`Self::finish_beside`].
    beside: Option<BodyKey>,
    /// Picks in a row that did not take the oldest candidate.
    passed_over: usize,
}

impl LaneQueue {
    /// Queues `effect`; returns how many effects it dropped (the new one, a `DropPreloads` and
    /// the fetches it removed), each of which owes the engine loop an empty result.
    fn push(&mut self, effect: Effect) -> usize {
        if let Effect::DropPreloads { account, messages } = &effect {
            let before = self.queued.len();
            self.queued.retain(|queued| match &queued.effect {
                Effect::FetchBody {
                    account: of,
                    message,
                    ..
                } => {
                    !(of == account
                        && messages.contains(message)
                        && queued.class <= EffectClass::Soon)
                }
                _ => true,
            });
            return before - self.queued.len() + 1;
        }
        if let Effect::PromoteEnvelopes { account, mailbox } = &effect {
            for queued in &mut self.queued {
                if matches!(&queued.effect, Effect::FetchEnvelopes {
                    account: of,
                    mailbox: fetched,
                    ..
                } if of == account && fetched == mailbox)
                {
                    queued.effect.raise_class(EffectClass::Interactive);
                    queued.class = queued.effect.class();
                    queued.passes = queued.effect.passes();
                }
            }
            return 1;
        }
        if let Some(key) = BodyKey::of(&effect) {
            if self.running.as_ref() == Some(&key) || self.beside.as_ref() == Some(&key) {
                return 1;
            }
            let class = effect.class();
            if let Some(queued) = self.queued.iter_mut().find(|q| key.fetched_by(&q.effect)) {
                if class > queued.class {
                    queued.asked = Instant::now();
                }
                queued.effect.raise_class(class);
                queued.class = queued.effect.class();
                return 1;
            }
        }
        self.queued.push_back(Queued {
            class: effect.class(),
            passes: effect.passes(),
            declined: false,
            asked: Instant::now(),
            effect,
        });
        0
    }

    /// The next effect to run, recorded as running until [`Self::finish`].
    fn pop(&mut self) -> Option<Effect> {
        let at = if self.passed_over >= AGEING {
            0
        } else {
            let mut best: Option<(usize, EffectClass)> = None;
            let mut ordered_seen = false;
            for (at, queued) in self.queued.iter().enumerate() {
                if !queued.passes {
                    // Only the oldest effect that does not pass is a candidate.
                    if ordered_seen {
                        continue;
                    }
                    ordered_seen = true;
                }
                if best.is_none_or(|(_, class)| queued.class > class) {
                    best = Some((at, queued.class));
                }
            }
            best?.0
        };
        if at == 0 {
            self.passed_over = 0;
        } else {
            self.passed_over += 1;
        }
        let Queued { effect, asked, .. } = self.queued.remove(at)?;
        trace_wait(&effect, asked);
        self.running = BodyKey::of(&effect);
        Some(effect)
    }

    /// The effect [`Self::pop`] gave has run.
    fn finish(&mut self) {
        self.running = None;
    }

    /// The oldest effect that is interactive and passes and that `beside` accepts, for the
    /// account's connection for the user (FLOW-18); recorded as running there until
    /// [`Self::finish_beside`]. Such an effect may run before every other, so taking it
    /// breaks no order, and it does not count as a pick for ageing.
    fn pop_beside(&mut self, beside: impl Fn(&Effect) -> bool) -> Option<Effect> {
        let at = self.queued.iter().position(|queued| {
            queued.class == EffectClass::Interactive
                && queued.passes
                && !queued.declined
                && beside(&queued.effect)
        })?;
        let Queued { effect, asked, .. } = self.queued.remove(at)?;
        trace_wait(&effect, asked);
        self.beside = BodyKey::of(&effect);
        Some(effect)
    }

    /// The effect [`Self::pop_beside`] gave has run, or was declined.
    fn finish_beside(&mut self) {
        self.beside = None;
    }

    /// Queues again, first, an effect the connection for the user declined (FLOW-18), marked
    /// so that [`Self::pop_beside`] leaves it to the shared connection; returns how many
    /// effects it dropped, as [`Self::push`] does.
    fn requeue(&mut self, effect: Effect) -> usize {
        let dropped = self.push(effect);
        if dropped == 0
            && let Some(mut last) = self.queued.pop_back()
        {
            last.declined = true;
            self.queued.push_front(last);
        }
        dropped
    }
}

#[cfg(test)]
mod tests {
    use super::{AGEING, LaneQueue};
    use EffectClass::{Bulk, Interactive, Maintenance, Soon};
    use app_core::{
        AccountId, Effect, EffectClass, Endpoint, ImapLogin, MessageId, SecretRef, Security,
    };

    fn account() -> AccountId {
        AccountId::from_uuid(uuid::Uuid::from_u128(1))
    }

    fn imap() -> ImapLogin {
        ImapLogin {
            login: "me@example.com".into(),
            server: Endpoint {
                host: "imap.example.com".into(),
                port: 993,
                security: Security::Tls,
            },
            secret: SecretRef::for_account(account()),
            trusted: Vec::new(),
        }
    }

    fn message(uid: u32) -> MessageId {
        MessageId::from_uuid(uuid::Uuid::from_u128(u128::from(uid)))
    }

    fn body(uid: u32, class: EffectClass) -> Effect {
        Effect::FetchBody {
            account: account(),
            message: message(uid),
            path: "INBOX".into(),
            imap: imap(),
            uid_validity: 1,
            uid,
            class,
        }
    }

    /// An effect that does not pass, of class `maintenance` (a flag resync of UID `n`).
    fn resync(n: u32) -> Effect {
        Effect::ResyncFlags {
            account: account(),
            mailbox: app_core::MailboxId::from_uuid(uuid::Uuid::from_u128(9)),
            path: "INBOX".into(),
            imap: imap(),
            uid_validity: 1,
            from_uid: n,
            to_uid: n,
            changed_since: None,
        }
    }

    /// An effect that does not pass, of class `soon` (a remote op).
    fn op(n: u128) -> Effect {
        Effect::RunRemoteOp {
            op: app_core::OpId::from_uuid(uuid::Uuid::from_u128(n)),
            account: account(),
            imap: imap(),
            steps: Vec::new(),
        }
    }

    /// An effect that does not pass, of class `bulk` (a backfill step).
    fn older(n: u32) -> Effect {
        Effect::FetchOlder {
            account: account(),
            mailbox: app_core::MailboxId::from_uuid(uuid::Uuid::from_u128(9)),
            path: "INBOX".into(),
            imap: imap(),
            uid_validity: 1,
            before_uid: n,
            limit: 50,
        }
    }

    fn drop_preloads(uids: &[u32]) -> Effect {
        Effect::DropPreloads {
            account: account(),
            messages: uids.iter().copied().map(message).collect(),
        }
    }

    fn label(effect: Option<Effect>) -> Option<String> {
        Some(match effect? {
            Effect::FetchBody { uid, class, .. } => {
                let class = match class {
                    Interactive => "i",
                    Soon => "s",
                    Maintenance => "m",
                    Bulk => "b",
                };
                format!("{class}{uid}")
            }
            Effect::ResyncFlags { from_uid, .. } => format!("resync{from_uid}"),
            Effect::RunRemoteOp { op, .. } => format!("op{}", op.as_uuid().as_u128()),
            Effect::FetchOlder { before_uid, .. } => format!("older{before_uid}"),
            other => format!("{other:?}"),
        })
    }

    fn drain(queue: &mut LaneQueue) -> Vec<String> {
        std::iter::from_fn(|| {
            let next = label(queue.pop());
            queue.finish();
            next
        })
        .collect()
    }

    #[test]
    fn background_fetches_wait_behind_every_other_effect_in_order() {
        // The old pre-load (`background: true`) is the lowest class now.
        let mut queue = LaneQueue::default();
        for effect in [
            body(1, Bulk),
            body(2, Interactive),
            body(3, Bulk),
            body(4, Interactive),
        ] {
            assert_eq!(queue.push(effect), 0);
        }
        assert_eq!(drain(&mut queue), ["i2", "i4", "b1", "b3"]);
    }

    #[test]
    fn a_higher_class_goes_first_and_fifo_holds_within_a_class() {
        let mut queue = LaneQueue::default();
        for effect in [
            body(1, Maintenance),
            body(2, Soon),
            body(3, Interactive),
            body(4, Soon),
            body(5, Maintenance),
            body(6, Interactive),
        ] {
            assert_eq!(queue.push(effect), 0);
        }
        assert_eq!(drain(&mut queue), ["i3", "i6", "s2", "s4", "m1", "m5"]);
    }

    #[test]
    fn effects_that_do_not_pass_keep_their_order() {
        let mut queue = LaneQueue::default();
        // A soon op behind a maintenance resync waits for it; a passing fetch does not.
        queue.push(resync(1));
        queue.push(op(2));
        queue.push(body(3, Maintenance));
        queue.push(resync(4));
        queue.push(body(5, Soon));
        assert_eq!(drain(&mut queue), ["s5", "resync1", "op2", "m3", "resync4"]);
    }

    #[test]
    fn user_fetches_go_first_and_other_effects_keep_their_order() {
        let mut queue = LaneQueue::default();
        queue.push(resync(10));
        queue.push(body(1, Soon));
        queue.push(resync(20));
        queue.push(body(2, Interactive));
        queue.push(resync(30));
        queue.push(body(3, Interactive));
        queue.push(body(4, Maintenance));
        assert_eq!(
            drain(&mut queue),
            ["i2", "i3", "s1", "resync10", "resync20", "resync30", "m4"]
        );
    }

    #[test]
    fn a_user_fetch_promotes_the_queued_pre_load_of_its_message_in_place() {
        let mut queue = LaneQueue::default();
        assert_eq!(queue.push(body(1, Soon)), 0);
        assert_eq!(queue.push(body(5, Interactive)), 0);
        assert_eq!(queue.push(resync(10)), 0);
        assert_eq!(queue.push(body(2, Maintenance)), 0);
        // The new fetch of UID 2 is dropped (it owes an empty result); the queued one keeps its
        // place and becomes interactive, behind UID 5, which was interactive before it.
        assert_eq!(queue.push(body(2, Interactive)), 1);
        // A lower class never lowers it.
        assert_eq!(queue.push(body(2, Bulk)), 1);
        assert_eq!(drain(&mut queue), ["i5", "i2", "s1", "resync10"]);
        // Raised to the higher of the two, in place: UID 3 stays ahead of UID 4.
        queue.push(body(3, Maintenance));
        queue.push(body(4, Soon));
        assert_eq!(queue.push(body(3, Soon)), 1);
        assert_eq!(drain(&mut queue), ["s3", "s4"]);
    }

    #[test]
    fn a_lane_keeps_one_fetch_per_message() {
        let mut queue = LaneQueue::default();
        assert_eq!(queue.push(body(1, Interactive)), 0);
        assert_eq!(queue.push(body(1, Interactive)), 1);
        assert_eq!(queue.push(body(1, Soon)), 1);
        assert_eq!(queue.push(body(2, Soon)), 0);
        assert_eq!(queue.push(body(2, Soon)), 1);
        assert_eq!(label(queue.pop()).as_deref(), Some("i1"));
        // UID 1 runs: its `BodyFetched` answers a fetch of it pushed meanwhile.
        assert_eq!(queue.push(body(1, Interactive)), 1);
        assert_eq!(queue.push(body(1, Soon)), 1);
        queue.finish();
        // Once it has run, a new fetch of it is queued again.
        assert_eq!(queue.push(body(1, Interactive)), 0);
        assert_eq!(label(queue.pop()).as_deref(), Some("i1"));
        queue.finish();
        assert_eq!(label(queue.pop()).as_deref(), Some("s2"));
        // The pre-load that runs answers the user's fetch too.
        assert_eq!(queue.push(body(2, Interactive)), 1);
        queue.finish();
        assert_eq!(label(queue.pop()), None);
    }

    #[test]
    fn fetches_of_one_message_from_two_places_are_not_duplicates() {
        let mut queue = LaneQueue::default();
        assert_eq!(queue.push(body(1, Soon)), 0);
        let moved = match body(1, Interactive) {
            Effect::FetchBody {
                account,
                message,
                imap,
                uid_validity,
                uid,
                class,
                ..
            } => Effect::FetchBody {
                account,
                message,
                path: "Archive".into(),
                imap,
                uid_validity,
                uid,
                class,
            },
            other => other,
        };
        assert_eq!(queue.push(moved), 0);
        assert_eq!(drain(&mut queue), ["i1", "s1"]);
    }

    #[test]
    fn the_oldest_candidate_runs_after_eight_picks_that_passed_it_over() {
        assert_eq!(AGEING, 8);
        let mut queue = LaneQueue::default();
        queue.push(older(1));
        for uid in 1..=12 {
            queue.push(body(uid, Interactive));
        }
        let order = drain(&mut queue);
        let expected: Vec<String> = (1..=8)
            .map(|uid| format!("i{uid}"))
            .chain(["older1".to_owned()])
            .chain((9..=12).map(|uid| format!("i{uid}")))
            .collect();
        assert_eq!(order, expected);
        // A pick of the oldest candidate resets the count.
        let mut queue = LaneQueue::default();
        queue.push(older(1));
        queue.push(older(2));
        for uid in 1..=10 {
            queue.push(body(uid, Soon));
        }
        let order = drain(&mut queue);
        assert_eq!(order[8], "older1");
        assert_eq!(
            &order[..8],
            ["s1", "s2", "s3", "s4", "s5", "s6", "s7", "s8"]
        );
        assert_eq!(&order[9..], ["s9", "s10", "older2"]);
        // Ageing chooses among candidates only: a waiting op never passes the resync before it.
        let mut queue = LaneQueue::default();
        queue.push(resync(1));
        queue.push(op(2));
        for uid in 1..=9 {
            queue.push(body(uid, Interactive));
        }
        let order = drain(&mut queue);
        let resync_at = order.iter().position(|l| l == "resync1").unwrap();
        let op_at = order.iter().position(|l| l == "op2").unwrap();
        assert_eq!(resync_at, 8);
        assert!(op_at > resync_at);
    }

    #[test]
    fn drop_preloads_removes_queued_soon_or_lower_fetches_and_reports_each() {
        let mut queue = LaneQueue::default();
        queue.push(body(1, Soon));
        queue.push(body(2, Maintenance));
        queue.push(body(3, Interactive));
        queue.push(body(4, Soon));
        queue.push(resync(10));
        // UID 5 runs: a drop does not stop it.
        queue.push(body(5, Soon));
        let mut ran = Vec::new();
        while let Some(effect) = queue.pop() {
            let label = label(Some(effect)).unwrap();
            let is_five = label == "s5";
            ran.push(label);
            if is_five {
                break;
            }
            queue.finish();
        }
        assert_eq!(ran, ["i3", "s1", "s4", "s5"]);
        // Left: m2, resync10. A promoted fetch stays; a fetch of another message stays.
        queue.push(body(6, Soon));
        queue.push(body(6, Interactive));
        queue.push(body(7, Soon));
        // Drops UID 2 (maintenance), not UID 5 (running), not UID 6 (interactive), not UID 8
        // (not queued): two removed, plus the drop itself, each owes an empty result.
        assert_eq!(queue.push(drop_preloads(&[2, 5, 6, 8, 7])), 3);
        queue.finish();
        assert_eq!(drain(&mut queue), ["i6", "resync10"]);
        // A fetch of another account is not touched.
        let mut queue = LaneQueue::default();
        let other = match body(1, Soon) {
            Effect::FetchBody {
                message,
                path,
                imap,
                uid_validity,
                uid,
                class,
                ..
            } => Effect::FetchBody {
                account: AccountId::from_uuid(uuid::Uuid::from_u128(2)),
                message,
                path,
                imap,
                uid_validity,
                uid,
                class,
            },
            other => other,
        };
        queue.push(other);
        assert_eq!(queue.push(drop_preloads(&[1])), 1);
        assert_eq!(drain(&mut queue), ["s1"]);
    }

    fn envelopes(n: u128, class: EffectClass) -> Effect {
        Effect::FetchEnvelopes {
            account: account(),
            mailbox: app_core::MailboxId::from_uuid(uuid::Uuid::from_u128(n)),
            path: format!("M{n}"),
            imap: imap(),
            uid_validity: Some(1),
            since_uid: Some(1),
            limit: 500,
            class,
        }
    }

    fn promote(n: u128) -> Effect {
        Effect::PromoteEnvelopes {
            account: account(),
            mailbox: app_core::MailboxId::from_uuid(uuid::Uuid::from_u128(n)),
        }
    }

    fn envelopes_label(effect: Option<Effect>) -> Option<String> {
        Some(match effect? {
            Effect::FetchEnvelopes { path, class, .. } => format!("{path}:{class:?}"),
            other => label(Some(other))?,
        })
    }

    #[test]
    fn promote_envelopes_raises_the_queued_fetch_of_its_mailbox_so_it_passes() {
        let mut queue = LaneQueue::default();
        queue.push(older(1));
        queue.push(envelopes(1, Maintenance));
        queue.push(envelopes(2, Maintenance));
        queue.push(envelopes(3, Maintenance));
        // Never queued: it owes an empty result itself.
        assert_eq!(queue.push(promote(3)), 1);
        let raised = queue
            .queued
            .iter()
            .find(|q| matches!(&q.effect, Effect::FetchEnvelopes { path, .. } if path == "M3"));
        let raised = raised.map(|q| (q.class, q.passes));
        assert_eq!(raised, Some((Interactive, true)));
        let order: Vec<String> = std::iter::from_fn(|| {
            let next = envelopes_label(queue.pop());
            queue.finish();
            next
        })
        .collect();
        assert_eq!(
            order,
            [
                "M3:Interactive",
                "older1",
                "M1:Maintenance",
                "M2:Maintenance"
            ]
        );
    }

    #[test]
    fn promote_envelopes_leaves_a_running_fetch_and_other_mailboxes_alone() {
        let mut queue = LaneQueue::default();
        queue.push(envelopes(1, Maintenance));
        queue.push(envelopes(2, Maintenance));
        // M1 runs on the shared connection: nothing is queued for it to raise.
        assert_eq!(
            envelopes_label(queue.pop()).as_deref(),
            Some("M1:Maintenance")
        );
        assert_eq!(queue.push(promote(1)), 1);
        assert_eq!(queue.push(promote(9)), 1);
        queue.finish();
        let left: Vec<(EffectClass, bool)> =
            queue.queued.iter().map(|q| (q.class, q.passes)).collect();
        assert_eq!(left, [(Maintenance, false)]);
    }

    #[test]
    fn only_interactive_effects_that_pass_go_to_the_connection_for_the_user() {
        let send = Effect::SmtpSend {
            draft: app_core::DraftId::from_uuid(uuid::Uuid::from_u128(1)),
            account: account(),
            smtp: app_core::SmtpLogin {
                login: "me@example.com".into(),
                server: imap().server,
                secret: SecretRef::for_account(account()),
                trusted: Vec::new(),
            },
            message: Box::new(app_core::OutgoingMessage {
                from: app_core::Addr {
                    name: None,
                    email: "me@example.com".into(),
                },
                to: Vec::new(),
                cc: Vec::new(),
                bcc: Vec::new(),
                subject: "S".into(),
                body_text: "B".into(),
                message_id: "m@x".into(),
                in_reply_to: None,
                references: Vec::new(),
                date_ms: 1,
                quote: None,
                attachments: Vec::new(),
            }),
            sent_copy: None,
        };
        assert_eq!(send.class(), Interactive);
        let mut queue = LaneQueue::default();
        queue.push(send);
        queue.push(op(1));
        queue.push(resync(1));
        queue.push(older(1));
        queue.push(body(1, Soon));
        queue.push(envelopes(1, Maintenance));
        queue.push(body(2, Interactive));
        queue.push(envelopes(2, Interactive));
        let mut beside = Vec::new();
        while let Some(effect) = queue.pop_beside(|_| true) {
            beside.push(envelopes_label(Some(effect)).unwrap_or_default());
            queue.finish_beside();
        }
        // Writes, the send, ordered reads and lower classes stay for the shared connection.
        assert_eq!(beside, ["i2", "M2:Interactive"]);
        assert_eq!(queue.queued.len(), 6);
        // A backend without the connection takes none.
        queue.push(body(3, Interactive));
        assert!(queue.pop_beside(|_| false).is_none());
    }

    #[test]
    fn a_body_on_the_connection_for_the_user_is_fetched_once_and_a_declined_one_goes_first() {
        let mut queue = LaneQueue::default();
        queue.push(resync(1));
        queue.push(body(1, Interactive));
        assert_eq!(label(queue.pop_beside(|_| true)).as_deref(), Some("i1"));
        // While it runs there, a fetch of it is dropped.
        assert_eq!(queue.push(body(1, Soon)), 1);
        assert_eq!(queue.push(body(1, Interactive)), 1);
        // Declined: queued again, first, and owes no empty result.
        queue.finish_beside();
        assert_eq!(queue.requeue(body(1, Interactive)), 0);
        queue.push(body(2, Interactive));
        assert_eq!(drain(&mut queue), ["i1", "i2", "resync1"]);
        // Declined while the same body was asked for again meanwhile on the shared side.
        queue.push(body(3, Interactive));
        assert_eq!(label(queue.pop()).as_deref(), Some("i3"));
        assert_eq!(queue.requeue(body(3, Interactive)), 1);
    }

    /// Runs shared effects and interactive body fetches beside, each held until its gate
    /// opens; every result is one `Tick` tagged by the effect (shared 1, beside 2, a body on
    /// the shared connection 3).
    #[derive(Default)]
    struct Gated {
        shared_started: tokio::sync::Notify,
        shared_go: tokio::sync::Notify,
        beside_started: tokio::sync::Notify,
        beside_go: tokio::sync::Notify,
        /// Decline every beside effect once its gate opens (its connection is refused).
        decline: bool,
        ran: std::sync::Mutex<Vec<&'static str>>,
    }

    impl crate::backend::Backend for Gated {
        fn name(&self) -> &'static str {
            "gated"
        }

        fn load_state(
            &self,
        ) -> crate::backend::BoxFuture<'_, Result<Option<app_core::AppState>, crate::SyncError>>
        {
            Box::pin(async { Ok(None) })
        }

        fn execute(
            &self,
            effect: Effect,
        ) -> crate::backend::BoxFuture<'_, Result<Vec<app_core::Event>, crate::SyncError>> {
            Box::pin(async move {
                self.ran.lock().unwrap().push(effect.name());
                if matches!(effect, Effect::FetchBody { .. }) {
                    return Ok(vec![app_core::Event::Tick { now_ms: 3 }]);
                }
                self.shared_started.notify_one();
                self.shared_go.notified().await;
                Ok(vec![app_core::Event::Tick { now_ms: 1 }])
            })
        }

        fn runs_beside(&self, effect: &Effect) -> bool {
            matches!(effect, Effect::FetchBody { .. })
        }

        fn execute_beside(
            &self,
            effect: Effect,
        ) -> crate::backend::BoxFuture<'_, crate::backend::Beside> {
            Box::pin(async move {
                self.ran.lock().unwrap().push("beside");
                self.beside_started.notify_one();
                self.beside_go.notified().await;
                if self.decline {
                    return Err(Box::new(effect));
                }
                Ok(Ok(vec![app_core::Event::Tick { now_ms: 2 }]))
            })
        }
    }

    type Done = tokio::sync::mpsc::UnboundedReceiver<Vec<app_core::Event>>;

    fn start(
        backend: &std::sync::Arc<Gated>,
    ) -> (
        tokio::sync::mpsc::UnboundedSender<Effect>,
        Done,
        tokio::task::JoinHandle<()>,
    ) {
        let (work, rx) = tokio::sync::mpsc::unbounded_channel();
        let (done, results) = tokio::sync::mpsc::unbounded_channel();
        let worker = tokio::spawn(super::worker(
            std::sync::Arc::clone(backend) as std::sync::Arc<dyn crate::backend::Backend>,
            std::sync::Arc::new(crate::clock::SystemClock),
            rx,
            done,
        ));
        (work, results, worker)
    }

    fn tags(results: &mut Done) -> Vec<i64> {
        std::iter::from_fn(|| results.try_recv().ok())
            .map(|events| match events.as_slice() {
                [app_core::Event::Tick { now_ms }] => *now_ms,
                // An empty result (a dropped effect) or anything else: no tag.
                _ => 0,
            })
            .collect()
    }

    async fn settle() {
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
    }

    /// A shared step that ends while a read runs beside reports after that read (the modseq
    /// rule, pending flags, FLOW-9's early fetch), and each reports once.
    async fn shared_result_waits_for_the_read_beside(shared: Effect) {
        let backend = std::sync::Arc::new(Gated::default());
        let (work, mut results, worker) = start(&backend);
        work.send(shared).unwrap();
        backend.shared_started.notified().await;
        work.send(body(1, Interactive)).unwrap();
        backend.beside_started.notified().await;
        // The shared step ends first: its result is held.
        backend.shared_go.notify_one();
        settle().await;
        assert_eq!(tags(&mut results), Vec::<i64>::new());
        // A shared effect queued meanwhile waits for the held one.
        work.send(older(7)).unwrap();
        settle().await;
        assert_eq!(backend.ran.lock().unwrap().len(), 2);
        backend.beside_go.notify_one();
        settle().await;
        assert_eq!(tags(&mut results), [2, 1]);
        backend.shared_go.notify_one();
        drop(work);
        worker.await.unwrap();
        assert_eq!(tags(&mut results), [1]);
    }

    #[tokio::test]
    async fn a_resync_that_ends_during_a_read_beside_reports_after_it() {
        shared_result_waits_for_the_read_beside(resync(1)).await;
    }

    #[tokio::test]
    async fn a_remote_op_that_ends_during_a_read_beside_reports_after_it() {
        shared_result_waits_for_the_read_beside(op(1)).await;
    }

    #[tokio::test]
    async fn a_read_beside_that_ends_first_reports_at_once_and_holds_nothing() {
        let backend = std::sync::Arc::new(Gated::default());
        let (work, mut results, worker) = start(&backend);
        work.send(resync(1)).unwrap();
        backend.shared_started.notified().await;
        work.send(body(1, Interactive)).unwrap();
        backend.beside_started.notified().await;
        backend.beside_go.notify_one();
        settle().await;
        assert_eq!(tags(&mut results), [2]);
        backend.shared_go.notify_one();
        drop(work);
        worker.await.unwrap();
        assert_eq!(tags(&mut results), [1]);
    }

    #[tokio::test]
    async fn a_read_beside_that_started_first_still_reports_before_the_shared_step() {
        // FLOW-9's order: the early fetch starts beside, then the listing on the shared slot.
        let backend = std::sync::Arc::new(Gated::default());
        let (work, mut results, worker) = start(&backend);
        work.send(body(1, Interactive)).unwrap();
        backend.beside_started.notified().await;
        work.send(resync(1)).unwrap();
        backend.shared_started.notified().await;
        backend.shared_go.notify_one();
        settle().await;
        assert_eq!(tags(&mut results), Vec::<i64>::new());
        backend.beside_go.notify_one();
        drop(work);
        worker.await.unwrap();
        assert_eq!(tags(&mut results), [2, 1]);
    }

    fn declining() -> std::sync::Arc<Gated> {
        std::sync::Arc::new(Gated {
            decline: true,
            ..Gated::default()
        })
    }

    #[tokio::test]
    async fn a_read_declined_while_the_shared_result_is_held_reports_before_it() {
        let backend = declining();
        let (work, mut results, worker) = start(&backend);
        work.send(resync(1)).unwrap();
        backend.shared_started.notified().await;
        work.send(body(1, Interactive)).unwrap();
        backend.beside_started.notified().await;
        backend.shared_go.notify_one();
        settle().await;
        assert_eq!(tags(&mut results), Vec::<i64>::new());
        // Declined: it runs next on the shared connection, then the held result reports.
        backend.beside_go.notify_one();
        drop(work);
        worker.await.unwrap();
        assert_eq!(tags(&mut results), [3, 1]);
        assert_eq!(
            *backend.ran.lock().unwrap(),
            ["resync_flags", "beside", "fetch_body"]
        );
    }

    #[tokio::test]
    async fn a_read_declined_while_the_shared_step_runs_reports_before_it() {
        let backend = declining();
        let (work, mut results, worker) = start(&backend);
        work.send(resync(1)).unwrap();
        backend.shared_started.notified().await;
        work.send(body(1, Interactive)).unwrap();
        backend.beside_started.notified().await;
        // Declined first; a shared effect queued meanwhile waits behind it.
        backend.beside_go.notify_one();
        work.send(older(7)).unwrap();
        settle().await;
        assert_eq!(tags(&mut results), Vec::<i64>::new());
        backend.shared_go.notify_one();
        settle().await;
        assert_eq!(tags(&mut results), [3, 1]);
        backend.shared_go.notify_one();
        drop(work);
        worker.await.unwrap();
        assert_eq!(tags(&mut results), [1]);
        assert_eq!(
            *backend.ran.lock().unwrap(),
            ["resync_flags", "beside", "fetch_body", "fetch_older"]
        );
    }

    #[tokio::test]
    async fn a_read_declined_with_the_shared_connection_free_goes_back_to_the_queue() {
        let backend = declining();
        let (work, mut results, worker) = start(&backend);
        work.send(body(1, Interactive)).unwrap();
        backend.beside_started.notified().await;
        backend.beside_go.notify_one();
        drop(work);
        worker.await.unwrap();
        assert_eq!(tags(&mut results), [3]);
        assert_eq!(*backend.ran.lock().unwrap(), ["beside", "fetch_body"]);
    }
}
