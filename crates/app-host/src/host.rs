//! `Host`: one session and its presenter, driven by Kotlin's calls (ADR 0009).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use app_core::{AppState, Command, DraftId, Origin};
use app_io::pdf::PdfData;
use app_io::{ProfileDirs, ProfileStore};
use app_mobile::event::SaveFile;
use app_mobile::{External, Frame, Mobile, NoteAct, Purpose, Reply, Request, UiEvent};
use app_sync::{
    AuditLog, Backend, Bridge, Connection, LiveBackend, NetImap, NetVerifier, ProfileLock,
    RandomSeeds, RemoteOptions, Session, SessionClient, SystemClock, Wake,
};
use serde::Serialize;
use tokio::runtime::Runtime;
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;

use crate::config::{BackendChoice, BlobRequest, Config, DebugTask, Task};

/// Posts one notification (`app_mobile::Notification` as JSON): Kotlin's `Listener.alert`.
/// Called from runtime threads.
pub type Alert = Arc<dyn Fn(String) + Send + Sync>;
use crate::error::HostError;
use crate::platform::Platform;
use crate::trace::TimeToBody;

/// The most a `background` task waits (a short service's 3 minutes).
pub const BACKGROUND_LIMIT: Duration = Duration::from_secs(180);

/// What `event` and `frame` return: the next screen and what only Android can do.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Output {
    /// The next screen.
    pub frame: Frame,
    /// Host actions asked for since the last call.
    pub externals: Vec<External>,
}

/// The session, its bridge and the presenter. Kotlin calls `event` and `frame` on one thread,
/// `blob` and `background` on IO threads; none of them blocks on the network but `background`.
pub struct Host {
    runtime: Runtime,
    bridge: Mutex<Bridge<Purpose>>,
    client: SessionClient,
    /// Where commands go: `Connection::Remote` for every profile this host opens, so the
    /// commands for a dail server are forwarded (ADR 0017); the local session for a demo.
    conn: Connection,
    /// The backend the session runs over (`live` resolved to `remote` for a device).
    backend: BackendChoice,
    mobile: Mutex<Mobile>,
    /// The open whose body is awaited (debug builds, FLOW-21).
    opening: Mutex<TimeToBody>,
    task: Mutex<Option<JoinHandle<()>>>,
    /// The alert watcher (`watch_alerts`).
    alerts: JoinHandle<()>,
    /// Kotlin's `Listener.alert`.
    alert: Alert,
    /// Whether an activity is visible (the last `visible` event); alerts only while it is not.
    visible: Arc<AtomicBool>,
    wake: Wake,
    /// Where picked and shared files are copied (`outgoing`).
    outgoing: PathBuf,
    /// The open preview's PDF bytes, keyed by `(blob, part)`, so pages need not read it again.
    pdf: Mutex<Option<((String, usize), PdfData)>>,
    /// One PDF job at a time (ADR 0012).
    pdf_jobs: Arc<Semaphore>,
    _lock: Option<ProfileLock>,
}

/// How long a PDF job may wait and run before `blob` answers `None` (ADR 0012).
const PDF_TIMEOUT: Duration = Duration::from_secs(10);

impl std::fmt::Debug for Host {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Host").finish_non_exhaustive()
    }
}

/// A poisoned lock still holds consistent data here: every critical section is a whole call.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn runtime() -> Result<Runtime, HostError> {
    Ok(tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("dail-rt")
        .enable_all()
        .build()?)
}

impl Host {
    /// Opens the profile (or the demo) and its session. `wake` is called from runtime threads
    /// whenever a new frame is ready, `alert` with each notification while no activity is
    /// visible.
    pub fn open(
        config: &Config,
        platform: Platform,
        wake: Wake,
        alert: Alert,
    ) -> Result<Self, HostError> {
        let runtime = runtime()?;
        if !config.ca_certs.is_empty() {
            let taken = app_sync::tls::set_host_roots(&config.ca_certs);
            tracing::info!(
                taken,
                offered = config.ca_certs.len(),
                "host root certificates"
            );
        }
        let (session, lock, backend) = match &config.backend {
            choice @ (BackendChoice::Live | BackendChoice::Remote) => {
                let dirs = ProfileDirs::at(&config.profile_dir);
                dirs.ensure()?;
                let lock = ProfileLock::try_acquire(&dirs.lock_file())?
                    .ok_or_else(|| HostError::Locked(config.profile_dir.display().to_string()))?;
                let (session, backend) = runtime.block_on(open_live(&dirs, platform, choice))?;
                (session, Some(lock), backend)
            }
            BackendChoice::Memory(fixture) => (
                runtime.block_on(open_demo(fixture))?,
                None,
                config.backend.clone(),
            ),
        };
        let demo = matches!(config.backend, BackendChoice::Memory(_));
        if let Some(host) = update_host(platform, config.installer.as_deref()).filter(|_| !demo) {
            // The running build, for update checks (ADR 0011); a due periodic check starts now. The demo over fake
            // mail never checks: its screens (golden path, store screenshots) show no update question.
            runtime.block_on(session.ingest(app_core::Event::UpdateHostDetected { host }))?;
        }
        let outgoing = config
            .outgoing_dir
            .clone()
            .unwrap_or_else(|| config.profile_dir.join("outgoing"));
        let removed = crate::outgoing::sweep(&outgoing, &session.state());
        if removed > 0 {
            tracing::info!(removed, "removed outgoing copies no draft names");
        }
        if !matches!(backend, BackendChoice::Memory(_)) {
            let dir = ProfileDirs::at(&config.profile_dir).draft_files_dir();
            app_sync::draft_files::sweep(&dir, &session.state());
        }
        let mut host = Self::start(runtime, session, lock, wake, alert, outgoing);
        host.backend = backend;
        Ok(host)
    }

    /// Runs over an open `session` (opened on `runtime`), as the app with `Origin::Gui`; picked
    /// files are copied into `outgoing`.
    pub fn with_session(
        runtime: Runtime,
        session: Session,
        wake: Wake,
        alert: Alert,
        outgoing: PathBuf,
    ) -> Self {
        Self::start(runtime, session, None, wake, alert, outgoing)
    }

    fn start(
        runtime: Runtime,
        session: Session,
        lock: Option<ProfileLock>,
        wake: Wake,
        alert: Alert,
        outgoing: PathBuf,
    ) -> Self {
        let client = session.client();
        let conn = session.connection();
        let visible = Arc::new(AtomicBool::new(false));
        let alerts = runtime.spawn(watch_alerts(
            client.subscribe(),
            Arc::clone(&visible),
            Arc::clone(&alert),
        ));
        let (bridge, task) = Bridge::own(runtime.handle(), session, Origin::Gui, Arc::clone(&wake));
        Self {
            runtime,
            bridge: Mutex::new(bridge),
            client,
            conn,
            backend: BackendChoice::Live,
            mobile: Mutex::new(Mobile::default().with_zone(app_sync::clock::local_offset_ms)),
            opening: Mutex::default(),
            task: Mutex::new(Some(task)),
            alerts,
            alert,
            visible,
            wake,
            outgoing,
            pdf: Mutex::new(None),
            pdf_jobs: Arc::new(Semaphore::new(1)),
            _lock: lock,
        }
    }

    /// The current state.
    pub fn state(&self) -> Arc<AppState> {
        lock(&self.bridge).state()
    }

    /// The backend the session runs over: `remote` for a device of a dail server (a profile
    /// with `[remote]`), else as asked (a session given to [`Host::with_session`] counts as
    /// `live`).
    pub const fn backend(&self) -> &BackendChoice {
        &self.backend
    }

    /// One event from Kotlin: submits what it asks for and returns the next frame.
    pub fn event(&self, event: UiEvent) -> Output {
        if let UiEvent::Visible { visible } = event {
            self.visible.store(visible, Ordering::Relaxed);
        }
        // A device dials its server now, not after the back-off: when another network came up
        // (a VPN, Wi-Fi back) even over a live connection, which may be dead on the old one; when
        // the app comes to the front (the network may have come back while another app was in
        // front, with no callback to hear it) or the user pulls to refresh, if it is down.
        if let Connection::Remote(remote) = &self.conn {
            match event {
                UiEvent::Online => remote.network_changed(),
                UiEvent::Visible { visible: true } | UiEvent::Refresh => remote.dial_now(),
                _ => {}
            }
        }
        if let UiEvent::Network { metered } = event {
            // A fact about the world, so an `Event`, not a command (STORE-8).
            let client = self.client.clone();
            self.runtime.spawn(async move {
                if let Err(err) = client
                    .ingest(app_core::Event::NetworkChanged { metered })
                    .await
                {
                    tracing::warn!(error = %err, "network change not ingested");
                }
            });
        }
        let bridge = lock(&self.bridge);
        let mut mobile = lock(&self.mobile);
        let state = bridge.state();
        let requests = mobile.event(event, &state);
        lock(&self.opening).asked(&requests, &state);
        submit(&bridge, requests);
        let output = next(&bridge, &mut mobile);
        lock(&self.opening).drawn(&bridge.state(), &output.frame);
        self.forget_pdf(&output);
        output
    }

    /// [`Host::event`] over JSON.
    pub fn event_json(&self, event: &str) -> Result<Output, HostError> {
        Ok(self.event(serde_json::from_str(event)?))
    }

    /// Whether the engine's task ended while this host is open (STORE-4): no frame is current
    /// any more, and the front-end must say so instead of showing the last one.
    pub fn stopped(&self) -> bool {
        lock(&self.bridge).is_gone()
    }

    /// The next frame, after a wake-up: feeds the replies that arrived to the presenter.
    pub fn frame(&self) -> Output {
        let bridge = lock(&self.bridge);
        let mut mobile = lock(&self.mobile);
        let output = next(&bridge, &mut mobile);
        lock(&self.opening).drawn(&bridge.state(), &output.frame);
        self.forget_pdf(&output);
        output
    }

    /// Drops the cached PDF once no preview shows.
    fn forget_pdf(&self, output: &Output) {
        if output.frame.preview.is_none() {
            lock(&self.pdf).take();
        }
    }

    /// The PDF bytes of attachment `part` of `blob`, from the one-entry cache or the store.
    async fn pdf_data(&self, blob: &str, part: usize) -> Option<PdfData> {
        let key = (blob.to_owned(), part);
        if let Some((cached, data)) = lock(&self.pdf).as_ref()
            && *cached == key
        {
            return Some(data.clone());
        }
        let bytes = self.client.attachment_part(blob, part).await.ok()??.1.bytes;
        let data = PdfData::from(Arc::new(bytes));
        *lock(&self.pdf) = Some((key, data.clone()));
        Some(data)
    }

    /// Runs a PDF job on a blocking thread, one at a time, within [`PDF_TIMEOUT`].
    async fn pdf_job<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> Option<T> + Send + 'static,
    ) -> Option<T> {
        let jobs = self.pdf_jobs.clone();
        let run = async move {
            let permit = jobs.acquire_owned().await.ok()?;
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                job()
            })
            .await
            .ok()?
        };
        tokio::time::timeout(PDF_TIMEOUT, run).await.ok()?
    }

    /// Bytes of a stored part: as stored, or for an image (a picture or a PDF page) its width and
    /// height (two little-endian `u32`) and then RGBA, or a PDF's pages as JSON. `None` if it
    /// cannot be read, decoded or rendered in time. Blocks.
    pub fn blob(&self, request: &BlobRequest) -> Option<Vec<u8>> {
        let client = self.client.clone();
        self.runtime.block_on(async move {
            let (bytes, decode) = match request {
                BlobRequest::Attachment { blob, part } => {
                    (client.attachment_part(blob, *part).await.ok()??.1, false)
                }
                BlobRequest::Text { blob, part } => {
                    let bytes = client.attachment_part(blob, *part).await.ok()??.1;
                    return Some(app_mobile::preview_text(&bytes.bytes).into_bytes());
                }
                BlobRequest::Image { blob, part } => {
                    (client.attachment_part(blob, *part).await.ok()??.1, true)
                }
                BlobRequest::PdfPages { blob, part } => {
                    let data = self.pdf_data(blob, *part).await?;
                    let pages = self.pdf_job(move || app_io::pdf::pages(&data).ok()).await?;
                    let pages: Vec<[f32; 2]> = pages.iter().map(|p| [p.width, p.height]).collect();
                    let answer = serde_json::json!({
                        "pages": pages,
                        "max_side": app_io::images::MAX_SIDE,
                        "max_width": app_io::pdf::MAX_ZOOM_WIDTH,
                        "tile_max": app_io::pdf::TILE_MAX,
                    });
                    return Some(answer.to_string().into_bytes());
                }
                BlobRequest::PdfPage {
                    blob,
                    part,
                    page,
                    width,
                    tile,
                } => {
                    let data = self.pdf_data(blob, *part).await?;
                    let (page, width) = (*page, *width);
                    let tile = tile.map(|t| app_io::pdf::Tile {
                        x: t.x,
                        y: t.y,
                        w: t.w,
                        h: t.h,
                    });
                    let image = self
                        .pdf_job(move || app_io::pdf::render(&data, page, width, tile).ok())
                        .await?;
                    return Some(image_bytes(&image));
                }
                BlobRequest::Inline { blob, cid } => {
                    (client.inline_part(blob, cid).await.ok()??, true)
                }
            };
            if !decode {
                return Some(bytes.bytes);
            }
            let image = tokio::task::spawn_blocking(move || app_io::images::decode(&bytes.bytes))
                .await
                .ok()?
                .ok()?;
            Some(image_bytes(&image))
        })
    }

    /// Copies a picked or shared file into `outgoing` and attaches the copy to `draft` as the
    /// user; returns the copy's path. A file that cannot be copied shows in the snackbar too.
    /// Blocks while it copies.
    pub fn import(&self, draft: DraftId, name: &str, source: &Path) -> Result<PathBuf, HostError> {
        match crate::outgoing::import(&self.outgoing, name, source) {
            Ok(path) => {
                lock(&self.bridge).submit(
                    Purpose::User,
                    Command::AttachFile {
                        draft,
                        path: path.to_string_lossy().into_owned(),
                        index: None,
                    },
                );
                Ok(path)
            }
            Err(err) => {
                lock(&self.mobile).notify(&err.to_string());
                (self.wake)();
                Err(err.into())
            }
        }
    }

    /// Writes attachment `part` of `blob` to `target` (STORE-9); `Ok(false)` if the attachment is
    /// not stored. Blocks.
    pub fn save(&self, blob: String, part: usize, target: &Path) -> Result<bool, HostError> {
        let client = self.client.clone();
        let Some((_, file)) = self
            .runtime
            .block_on(async move { client.attachment_part(&blob, part).await })?
        else {
            return Ok(false);
        };
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(target)?;
        std::io::Write::write_all(&mut out, &file.bytes)?;
        out.sync_all()?;
        Ok(true)
    }

    /// Runs `task` until it is done or `limit` passed; `Ok(true)` when it finished. Blocks.
    pub fn background(&self, task: Task, limit: Duration) -> Result<bool, HostError> {
        if task == Task::Push {
            if let Some(note) = app_mobile::push_status(&AppState::default(), &self.state()) {
                send_note(&self.alert, &note);
            }
            return Ok(true);
        }
        let client = self.client.clone();
        let conn = self.conn.clone();
        self.runtime.block_on(async move {
            let work = async {
                match task {
                    // A device of a dail server talks to no mail server: the server polls and
                    // syncs. The check refreshes the link instead (SRV-7).
                    Task::Check if linked(&client.state()) => {
                        if let Connection::Remote(remote) = &conn {
                            remote.dial_now();
                            let _ = remote.wait_settled().await;
                        }
                        Ok(conn.flush().await?)
                    }
                    Task::Check => {
                        // A rejection (no accounts) leaves nothing to wait for.
                        let _ = client
                            .submit(Command::SyncNow { account: None }, Origin::Runtime)
                            .await?;
                        let mut state = client.subscribe();
                        state
                            .wait_for(|s| s.status.sync.values().all(|status| status.pending == 0))
                            .await
                            .map_err(|_| HostError::Closed)?;
                        Ok(())
                    }
                    Task::Flush | Task::Push => Ok::<(), HostError>(conn.flush().await?),
                    Task::Sends => {
                        let mut state = client.subscribe();
                        state
                            .wait_for(|s| !s.drafts.values().any(app_core::Draft::is_outgoing))
                            .await
                            .map_err(|_| HostError::Closed)?;
                        Ok(())
                    }
                }
            };
            match tokio::time::timeout(limit, work).await {
                Ok(result) => result.map(|()| true),
                Err(_) => Ok(false),
            }
        })
    }

    /// What a notification's button asks (`{"notification": …}`): submits its commands as the
    /// user and waits until they reached the servers, at most `limit`; `Ok(true)` when done.
    /// Blocks.
    pub fn notification(&self, act: &NoteAct, limit: Duration) -> Result<bool, HostError> {
        let commands = act.commands(&self.state());
        let conn = self.conn.clone();
        self.runtime.block_on(async move {
            let work = async {
                for command in commands {
                    // A rejection (the thread went meanwhile) leaves nothing to wait for.
                    let _ = conn.submit(command, Origin::Gui).await?;
                }
                Ok::<(), HostError>(conn.flush().await?)
            };
            match tokio::time::timeout(limit, work).await {
                Ok(result) => result.map(|()| true),
                Err(_) => Ok(false),
            }
        })
    }

    /// A task of the debug adb bridge: `{"receipt": …}` or `{"rejected": …}` for `exec`, the
    /// state for `state`. Release builds refuse it, and `exec` takes only `cli` and `mcp`, so the
    /// bridge can never speak as the app (`gui`) or the runtime. Blocks.
    pub fn debug(&self, task: DebugTask) -> Result<serde_json::Value, HostError> {
        if !cfg!(debug_assertions) {
            return Err(HostError::Debug("not in release builds"));
        }
        match task {
            DebugTask::State => Ok(serde_json::to_value(&*self.state())?),
            DebugTask::Exec { origin, command } => {
                if !matches!(origin, Origin::Cli | Origin::Mcp) {
                    return Err(HostError::Debug("the origin must be cli or mcp"));
                }
                let command = match Command::from_value(command) {
                    Ok(command) => command,
                    Err(invalid) => return Ok(serde_json::json!({ "rejected": invalid })),
                };
                let conn = self.conn.clone();
                let result = self
                    .runtime
                    .block_on(async move { conn.submit(command, origin).await })?;
                Ok(match result {
                    Ok(receipt) => serde_json::json!({ "receipt": receipt }),
                    Err(rejected) => serde_json::json!({ "rejected": rejected }),
                })
            }
        }
    }

    /// Shuts the session down after the queued requests (saving unsaved drafts) and waits.
    /// Later calls do nothing.
    pub fn close(&self) {
        self.alerts.abort();
        lock(&self.bridge).close();
        let task = lock(&self.task).take();
        if let Some(task) = task
            && let Err(err) = self.runtime.block_on(task)
        {
            tracing::warn!(error = %err, "session task failed");
        }
    }
}

/// Hands `alert` the notifications for each change of the state while no activity is visible
/// (`app_mobile::notifications`), and the push service's whenever its text changes
/// (`app_mobile::push_status`), as JSON. Ends with the session.
async fn watch_alerts(
    mut state: tokio::sync::watch::Receiver<Arc<AppState>>,
    visible: Arc<AtomicBool>,
    alert: Alert,
) {
    let mut before = Arc::clone(&state.borrow_and_update());
    // The push service's notification shows from the start, visible or not.
    if let Some(note) = app_mobile::push_status(&AppState::default(), &before) {
        send_note(&alert, &note);
    }
    while state.changed().await.is_ok() {
        let after = Arc::clone(&state.borrow_and_update());
        if let Some(note) = app_mobile::push_status(&before, &after) {
            send_note(&alert, &note);
        }
        if !visible.load(Ordering::Relaxed) {
            for note in app_mobile::notifications(&before, &after) {
                send_note(&alert, &note);
            }
        }
        before = after;
    }
}

fn send_note(alert: &Alert, note: &app_mobile::Notification) {
    match serde_json::to_string(note) {
        Ok(json) => alert(json),
        Err(err) => tracing::warn!(error = %err, "notification not encoded"),
    }
}

fn submit(bridge: &Bridge<Purpose>, requests: Vec<Request>) {
    for request in requests {
        bridge.submit(request.purpose, request.cmd);
    }
}

/// Feeds the replies, submits what they and the state call for, and draws.
/// An image as `blob` answers it: width and height (little-endian `u32`), then RGBA.
fn image_bytes(image: &app_io::images::Rgba) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + image.pixels.len());
    out.extend_from_slice(&image.width.to_le_bytes());
    out.extend_from_slice(&image.height.to_le_bytes());
    out.extend_from_slice(&image.pixels);
    out
}

fn next(bridge: &Bridge<Purpose>, mobile: &mut Mobile) -> Output {
    let replies = bridge
        .replies()
        .into_iter()
        .map(|reply| Reply {
            purpose: reply.tag,
            name: reply.name,
            result: reply.result.map_err(|err| err.to_string()),
        })
        .collect::<Vec<_>>();
    let state = bridge.state();
    if !replies.is_empty() {
        let requests = mobile.replies(replies, &state);
        submit(bridge, requests);
    }
    submit(bridge, mobile.refresh(&state));
    Output {
        frame: mobile.frame(&state),
        externals: mobile.externals().into_iter().map(safe_names).collect(),
    }
}

/// Makes the names of files to save safe (`app_io::mime::safe_file_name`: no path, no control
/// characters, no reserved names) before Kotlin suggests them to the documents provider.
fn safe_names(external: External) -> External {
    match external {
        External::SaveFiles { blob, files } => External::SaveFiles {
            blob,
            files: files
                .into_iter()
                .map(|file| SaveFile {
                    name: app_io::mime::safe_file_name(Some(&file.name), file.part),
                    ..file
                })
                .collect(),
        },
        other => other,
    }
}

/// The packages that install and update apps themselves (MISC-55): app stores (Google Play bans updating outside its
/// own mechanism) and Obtainium. An app one of them installed never checks for updates; the store updates it.
pub const UPDATING_INSTALLERS: &[&str] = &[
    "com.android.vending",             // Google Play
    "org.fdroid.fdroid",               // F-Droid
    "org.fdroid.basic",                // F-Droid Basic
    "com.looker.droidify",             // Droid-ify
    "com.machiav3lli.fdroid",          // Neo Store
    "app.accrescent.client",           // Accrescent
    "com.aurora.store",                // Aurora Store
    "dev.imranr.obtainium",            // Obtainium
    "dev.imranr.obtainium.fdroid",     // Obtainium (F-Droid build)
    "com.amazon.venezia",              // Amazon Appstore
    "com.sec.android.app.samsungapps", // Galaxy Store
    "com.huawei.appmarket",            // AppGallery
];

/// The running app as update checks see it: this crate's version (every version site is the
/// same, `cargo xtask release bump`), the platform as the manifest's target, and its install kind.
/// `None` for a platform without an install kind, and for an app an updating store installed.
pub fn update_host(platform: Platform, installer: Option<&str>) -> Option<app_core::UpdateHost> {
    let install = platform.install?;
    if installer.is_some_and(|i| UPDATING_INSTALLERS.contains(&i)) {
        return None;
    }
    let target = match install {
        app_core::InstallKind::Ios => "ios",
        _ => "android",
    };
    Some(app_core::UpdateHost {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        target: target.to_owned(),
        install,
    })
}

/// Whether `state`'s profile mirrors a dail server it is paired with (a pinned server).
fn linked(state: &AppState) -> bool {
    state
        .link
        .as_ref()
        .and_then(|link| link.server.as_ref())
        .is_some_and(app_core::ServerEndpoint::is_pinned)
}

/// The link of a phone to its dail server: as the desktop's, but fewer bodies pre-loaded over
/// one connection of their own (battery and data; pre-loading pauses on a metered network).
fn phone_link() -> RemoteOptions {
    RemoteOptions {
        preload_bodies: 100,
        preload_connections: 1,
        ..RemoteOptions::default()
    }
}

/// How many days of replay logs a mobile host keeps (STORE-10).
pub const REPLAY_KEEP_DAYS: i64 = 14;

/// The profile's session, as `app-cli` opens it: store, keyring, servers, the full-text index
/// and the audit log, as a possible device of a dail server (`Session::open_remote`): a profile
/// with `[remote]` mirrors its server at once ([`BackendChoice::Remote`]), a plain one once
/// *Connect to a dail server* pins one. The device token lives in the platform's secret store,
/// which pairing writes and the link reads.
async fn open_live(
    dirs: &ProfileDirs,
    platform: Platform,
    choice: &BackendChoice,
) -> Result<(Session, BackendChoice), HostError> {
    let store = ProfileStore::open(dirs)?;
    let resolved = match (store.config().is_remote(), choice) {
        (true, _) => BackendChoice::Remote,
        (false, BackendChoice::Remote) => {
            return Err(HostError::NotRemote(dirs.root().display().to_string()));
        }
        (false, _) => BackendChoice::Live,
    };
    let secrets = (platform.secrets)()?;
    let backend = LiveBackend::new(
        Arc::new(store),
        Arc::clone(&secrets),
        Arc::new(NetVerifier::new()?),
        Arc::new(NetImap::new()?),
    )
    .with_breaker(Arc::new(app_io::breaker::Breaker::open(dirs.breaker_dir())))
    .with_draft_files_dir(dirs.draft_files_dir());
    // Without an index, search still matches headers and asks the servers.
    let backend: Arc<dyn Backend> =
        match app_io::fulltext::FullText::open_or_rebuild(&dirs.index_dir()) {
            Ok(index) => Arc::new(backend.with_fulltext(Arc::new(index))),
            Err(err) => {
                tracing::warn!(error = %err, "no full-text index");
                Arc::new(backend)
            }
        };
    let audit = AuditLog::new(dirs.logs_dir());
    // Replay logs are kept for 14 days on a phone (STORE-10), swept at each open.
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    let swept = audit.sweep(now_ms, REPLAY_KEEP_DAYS);
    if swept > 0 {
        tracing::info!(files = swept, "old replay logs swept");
    }
    let session = Session::open_remote(
        backend,
        secrets,
        Arc::new(SystemClock),
        Arc::new(RandomSeeds),
        Some(audit),
        phone_link(),
    )
    .await?;
    if resolved == BackendChoice::Remote {
        tracing::info!("a device of a dail server");
    }
    Ok((session, resolved))
}

/// The demo: a fake server over `fixture`, its first account added and synced, the inbox open.
#[cfg(feature = "demo")]
async fn open_demo(fixture: &str) -> Result<Session, HostError> {
    use app_core::{MailboxRole, ProviderPreset, Secret};
    use app_testkit::{Fixture, MemoryBackend};

    let fixture = Fixture::builtin(fixture).map_err(|err| HostError::Demo(err.to_string()))?;
    let email = fixture
        .accounts
        .first()
        .map(|a| a.email.clone())
        .ok_or_else(|| HostError::Demo("the fixture has no account".to_owned()))?;
    let backend: Arc<dyn Backend> = Arc::new(MemoryBackend::from_fixture(fixture));
    let session = Session::open(backend, Arc::new(SystemClock), Arc::new(RandomSeeds)).await?;
    let add = Command::AddAccount {
        preset: ProviderPreset::Hostinger,
        email,
        display_name: None,
        password: Some(Secret::new("demo")),
        imap: None,
        smtp: None,
        login: None,
    };
    for cmd in [add, Command::SyncNow { account: None }] {
        let _ = session.submit(cmd, Origin::Cli).await?;
        session.flush().await?;
    }
    let inbox = session
        .state()
        .mailboxes
        .values()
        .find(|m| m.role == Some(MailboxRole::Inbox))
        .map(|m| m.id);
    if let Some(id) = inbox {
        let _ = session
            .submit(Command::OpenMailbox { id }, Origin::Cli)
            .await?;
    }
    Ok(session)
}

#[cfg(not(feature = "demo"))]
async fn open_demo(_fixture: &str) -> Result<Session, HostError> {
    Err(HostError::NoBackend("memory"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_to_save_are_made_safe() {
        let external = External::SaveFiles {
            blob: "b".to_owned(),
            files: vec![SaveFile {
                part: 3,
                name: "../../etc/\u{202e}fdp.exe\u{1b}".to_owned(),
                mime: "application/pdf".to_owned(),
            }],
        };
        let files = match safe_names(external) {
            External::SaveFiles { files, .. } => files,
            _ => Vec::new(),
        };
        assert_eq!(files.len(), 1, "still a save");
        let name = &files[0].name;
        assert!(!name.contains('/') && !name.contains('\u{202e}') && !name.contains('\u{1b}'));
        assert_eq!(files[0].part, 3);
        assert_eq!(safe_names(External::Haptic), External::Haptic);
    }
}
