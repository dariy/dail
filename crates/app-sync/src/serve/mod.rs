//! The dail server (ADR 0017, `ARCHITECTURE.md §5.4`): the profile socket's JSON-RPC over TLS, for
//! devices paired with a code.
//!
//! - [`ServerIdentity`]: the P-256 key and self-signed certificate in `<profile>/serve/`.
//! - [`ServeHub`]: what the server knows about devices: the open pairing codes
//!   (`Effect::OpenPairing`), the paired devices and their token hashes (`config.toml`
//!   `[[serve.devices]]`), their live connections (closed at once by `Effect::RevokeDevice`) and
//!   the answers to their last submissions.
//! - [`DailServer`]: TLS listeners serving a session to paired devices.
//!
//! Protocol version [`PROTOCOL`], one JSON-RPC 2.0 request per line, answered in order. The first
//! request of a connection is `pair` or `hello`; anything else closes it.
//!
//! ```text
//! → pair {code}                      ← {token, device: {id, name, role, accounts?}, protocol, instance}  (then closed)
//! → hello {token, protocol, client_version}
//!                                    ← {protocol, server_version, instance, features, device: {id, name, role, accounts?}}
//! → submit {origin, command, request_id, seed}  ← {"ok": receipt} | {"rejected": CoreError}
//! → preview {origin, command}        ← {"ok": Preview} | {"rejected": CoreError}
//! → flush                            ← null
//! → state                            ← {revision, state: StateDiff (a snapshot)}
//! → watch {since?, instance?}        ← null, then only notifications:
//!                                    ← changed {revision, diff: StateDiff}
//!                                    ← resync {revision, state: StateDiff (a snapshot)}
//! → blob {id}                        ← {bytes: base64} | null
//! → put_file {name, bytes: base64}   ← {path}
//! ```
//!
//! `seed` is a `u128` as a decimal string. `pair` takes no other parameter in version 1 (the
//! name and role are those of `start_pairing`; unknown parameters are ignored).

mod cert;

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use app_core::diff::StateDiff;
use app_core::{
    AccountScope, AppState, Command, DeviceId, DeviceRole, Effect, Event, IdGen, Origin, RequestId,
    Secret, carries_blob, device_scope, scope_state,
};
use app_io::{ConfigStore, ServeDevice};
use base64ct::{Base64, Base64UrlUnpadded, Encoding as _};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tokio::io::AsyncWriteExt as _;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio_rustls::TlsAcceptor;

pub use cert::{CERT_VALIDITY, ServerIdentity};

use crate::clock::{Clock, SeedSource};
use crate::error::SyncError;
use crate::ipc::{PreviewReply, SubmitParams, SubmitReply, internal};
use crate::rpc::{
    self, BoxWrite, INTERNAL_ERROR, INVALID_PARAMS, INVALID_REQUEST, LineReader, METHOD_NOT_FOUND,
    Request,
};
use crate::session::SessionClient;
use crate::tls::encode_hex;

/// The protocol version. In version 1 a client's `hello.protocol` must equal it.
pub const PROTOCOL: u32 = 1;

/// `hello.features`: the server keeps a username apart from an account's email address
/// (`add_account` and `update_account` with `login`, RES-1). An older server names no features and
/// would silently ignore the argument, so a device does not send it there.
pub const ACCOUNT_LOGIN: &str = "account_login";

/// The largest file a device may upload with `put_file` (25 MiB, what most mail servers take
/// in one message).
pub const MAX_UPLOAD_BYTES: usize = 25 * 1024 * 1024;

/// The answers to the last this many submissions of each device are kept, so that a resend
/// is answered without dispatching again. Queries are not kept: they run again.
pub const REPLAY_MEMORY: usize = 1024;

/// Wrong pairing codes from one address within [`WRONG_CODE_WINDOW_MS`] that burn every open
/// code.
pub const MAX_WRONG_CODES: usize = 5;

/// The window of [`MAX_WRONG_CODES`], in milliseconds.
pub const WRONG_CODE_WINDOW_MS: i64 = 60_000;

/// JSON-RPC error: the pairing code or the device token was refused, or the first request was
/// neither `pair` nor `hello`. The connection is closed after it.
pub const NOT_AUTHORIZED: i64 = -32001;
/// JSON-RPC error: the client's protocol version is not [`PROTOCOL`]. The connection is closed
/// after it.
pub const PROTOCOL_MISMATCH: i64 = -32002;
/// JSON-RPC error: a request or an upload is too large.
pub const TOO_LARGE: i64 = -32003;
/// JSON-RPC error: the device's role may not claim the submission's origin.
pub const ORIGIN_REFUSED: i64 = -32004;

/// The longest first line (`pair`, `hello`) before a device is authenticated.
const MAX_FIRST_LINE: usize = 16 * 1024;
/// The longest request line of an authenticated device: an upload in base64 and some room. A
/// device reads a `blob` answer of at most this size too.
pub(crate) const MAX_LINE: usize = MAX_UPLOAD_BYTES / 3 * 4 + 64 * 1024;
/// How long the TLS handshake and the first request may take.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// `DeviceSeen` is reported at most this often per device.
const SEEN_EVERY_MS: i64 = 60_000;
/// States kept to answer `watch {since}` with a diff.
const HISTORY: usize = 16;
/// `changed` notifications a watcher of a scope may fall behind by before it gets a `resync`.
const FEED_CAPACITY: usize = 64;

/// Connections from one peer address that may be unauthenticated at once: in the TLS handshake
/// or before their first request is decided. Further ones are closed as soon as they are
/// accepted, so one address can't hold the server's handshakes open (each may take up to 10 s).
/// A NAT or Tailscale exit node shares one address among its devices; 8 leaves them room.
pub const MAX_UNAUTHENTICATED_PER_IP: usize = 8;

/// Upload folders (`serve/uploads/<uuid>`) that no draft names are removed by [`sweep_uploads`]
/// once they are this old: a device attaches its upload right after `put_file`.
pub const UPLOAD_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// Whether a listen address stays on a private network: loopback, RFC 1918, CGNAT
/// (`100.64.0.0/10`, Tailscale) or a unique local IPv6 address (`fc00::/7`). The server listens
/// anywhere; for other addresses it warns.
pub fn is_private_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            v4.is_loopback() || v4.is_private() || (a == 100 && (b & 0xc0) == 64)
        }
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => is_private_address(IpAddr::V4(v4)),
            None => v6.is_loopback() || (v6.segments()[0] & 0xfe00) == 0xfc00,
        },
    }
}

/// Removes the upload folders of `dir` (`<profile>/serve/uploads`) that no draft's attachment
/// lies in and that were last changed more than `max_age` before `now`. `dail serve` runs it at
/// start ([`UPLOAD_MAX_AGE`]). Returns how many it removed.
pub fn sweep_uploads(
    dir: &std::path::Path,
    state: &AppState,
    max_age: Duration,
    now: std::time::SystemTime,
) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let named: Vec<&std::path::Path> = state
        .drafts
        .values()
        .flat_map(|d| &d.attachments)
        .map(|a| std::path::Path::new(&a.path))
        .collect();
    let mut removed = 0;
    for entry in entries.flatten() {
        let folder = entry.path();
        if !folder.is_dir() || named.iter().any(|path| path.starts_with(&folder)) {
            continue;
        }
        let fresh = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|modified| now.duration_since(modified).unwrap_or_default() <= max_age);
        if fresh {
            continue;
        }
        match std::fs::remove_dir_all(&folder) {
            Ok(()) => removed += 1,
            Err(err) => tracing::warn!(error = %err, "an old upload folder stays"),
        }
    }
    removed
}

/// The unauthenticated connections per peer address ([`MAX_UNAUTHENTICATED_PER_IP`]).
#[derive(Debug, Default)]
struct PreAuth {
    counts: Mutex<HashMap<IpAddr, usize>>,
}

impl PreAuth {
    /// Counts a new connection from `ip`, or `None` when `ip` already has the most.
    fn admit(self: &Arc<Self>, ip: IpAddr) -> Option<PreAuthSlot> {
        let mut counts = self.counts.lock();
        let count = counts.entry(ip).or_default();
        if *count >= MAX_UNAUTHENTICATED_PER_IP {
            return None;
        }
        *count += 1;
        Some(PreAuthSlot {
            gate: Arc::clone(self),
            ip,
        })
    }
}

/// One unauthenticated connection, counted until dropped.
#[derive(Debug)]
struct PreAuthSlot {
    gate: Arc<PreAuth>,
    ip: IpAddr,
}

impl Drop for PreAuthSlot {
    fn drop(&mut self) {
        let mut counts = self.gate.counts.lock();
        if let Some(count) = counts.get_mut(&self.ip) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                counts.remove(&self.ip);
            }
        }
    }
}

/// Whether `role` may submit as `origin`: a user device as the GUI, the TUI, the CLI or a batch;
/// an agent only as MCP (`mcp_allow_send` too when the server runs with `--allow-send`).
pub const fn origin_allowed(role: DeviceRole, origin: Origin, allow_send: bool) -> bool {
    match role {
        DeviceRole::User => matches!(
            origin,
            Origin::Gui | Origin::Tui | Origin::Cli | Origin::Batch
        ),
        DeviceRole::Agent => {
            matches!(origin, Origin::Mcp) || (allow_send && matches!(origin, Origin::McpAllowSend))
        }
    }
}

/// Whether two byte strings are equal, in time that depends only on their lengths.
fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// A device token: 32 bytes from the OS random source, and the text a device sends.
fn new_token() -> Result<([u8; 32], String), SyncError> {
    let mut token = [0u8; 32];
    getrandom::fill(&mut token)
        .map_err(|err| SyncError::Serve(format!("no OS randomness: {err}")))?;
    let text = Base64UrlUnpadded::encode_string(&token);
    Ok((token, text))
}

/// SHA-256 of a token's bytes, lower-case hex: what `config.toml` keeps.
fn token_hash(token: &[u8]) -> String {
    encode_hex(&Sha256::digest(token))
}

/// An open pairing code.
struct OpenCode {
    code: Secret,
    role: DeviceRole,
    name: String,
    expires_at_ms: i64,
    accounts: AccountScope,
}

/// What a redeemed pairing code gives the new device.
struct Redeemed {
    role: DeviceRole,
    name: String,
    accounts: AccountScope,
}

/// The answers to a device's last submissions. The durable ones (not queries, not
/// `start_pairing`, whose receipt holds the pairing code) are also in
/// `<profile>/serve/answers/<device>.json`, so that a device's replay after a restart of the
/// server is not dispatched twice (SRV-5b).
#[derive(Default)]
struct Replies {
    order: VecDeque<RequestId>,
    answers: HashMap<RequestId, (Value, bool)>,
}

/// One remembered answer in `serve/answers/<device>.json`.
#[derive(serde::Serialize, Deserialize)]
struct StoredAnswer {
    request_id: RequestId,
    answer: Value,
}

impl Replies {
    fn get(&self, id: &RequestId) -> Option<&Value> {
        self.answers.get(id).map(|(answer, _)| answer)
    }

    /// Remembers `answer`; `durable`: it goes to the device's answers file too.
    fn insert(&mut self, id: RequestId, answer: Value, durable: bool) {
        if self.answers.insert(id, (answer, durable)).is_none() {
            self.order.push_back(id);
            if self.order.len() > REPLAY_MEMORY
                && let Some(oldest) = self.order.pop_front()
            {
                self.answers.remove(&oldest);
            }
        }
    }

    /// The durable answers, oldest first, as the answers file holds them.
    fn durable(&self) -> Vec<StoredAnswer> {
        self.order
            .iter()
            .filter_map(|id| match self.answers.get(id) {
                Some((answer, true)) => Some(StoredAnswer {
                    request_id: *id,
                    answer: answer.clone(),
                }),
                _ => None,
            })
            .collect()
    }

    /// The answers of a file written by [`Replies::durable`]; an unreadable file is skipped
    /// (the device's next resend is then dispatched again, as before SRV-5b).
    fn read(path: &std::path::Path) -> Self {
        let mut replies = Self::default();
        let stored = match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice::<Vec<StoredAnswer>>(&bytes),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return replies,
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "cannot read the answers file");
                return replies;
            }
        };
        match stored {
            Ok(stored) => {
                for StoredAnswer { request_id, answer } in stored {
                    replies.insert(request_id, answer, true);
                }
            }
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "skipping an unreadable answers file");
            }
        }
        replies
    }
}

/// Whether the answer to `cmd` is kept across restarts: a query is harmless to run again, and
/// the receipt of `start_pairing` holds its pairing code, which never goes to disk.
const fn durable_answer(cmd: &Command) -> bool {
    !matches!(cmd.kind(), app_core::CommandKind::Query)
        && !matches!(cmd, Command::StartPairing { .. })
}

#[derive(Default)]
struct HubState {
    codes: Vec<OpenCode>,
    wrong: HashMap<IpAddr, VecDeque<i64>>,
    devices: Vec<ServeDevice>,
    connections: HashMap<u64, (DeviceId, watch::Sender<bool>)>,
    next_connection: u64,
    seen: HashMap<DeviceId, i64>,
    replies: HashMap<DeviceId, Arc<tokio::sync::Mutex<Replies>>>,
}

/// What a dail server knows about devices (see the module doc). Shared by the effects that
/// open codes and revoke devices (`LiveBackend::with_serve`) and the listeners
/// ([`DailServer`]).
pub struct ServeHub {
    config: Arc<ConfigStore>,
    clock: Arc<dyn Clock>,
    /// `<profile>/serve/answers`: the durable answers of each device ([`Replies`]).
    answers_dir: Option<PathBuf>,
    state: Mutex<HubState>,
}

impl std::fmt::Debug for ServeHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServeHub").finish_non_exhaustive()
    }
}

impl ServeHub {
    /// A hub whose paired devices live in `config` (`[[serve.devices]]`).
    pub fn new(config: Arc<ConfigStore>, clock: Arc<dyn Clock>) -> Self {
        let devices = config.serve().devices;
        let answers_dir = config
            .path()
            .parent()
            .map(|profile| profile.join("serve").join("answers"));
        Self {
            config,
            clock,
            answers_dir,
            state: Mutex::new(HubState {
                devices,
                ..HubState::default()
            }),
        }
    }

    /// The paired devices.
    pub fn devices(&self) -> Vec<ServeDevice> {
        self.state.lock().devices.clone()
    }

    /// How many pairing codes are open (expired ones included until the next attempt).
    pub fn open_codes(&self) -> usize {
        self.state.lock().codes.len()
    }

    /// How many authenticated connections are open.
    pub fn connections(&self) -> usize {
        self.state.lock().connections.len()
    }

    /// Opens `code` once, until `expires_at_ms`, for a device with `role`, `name` and the
    /// account scope `accounts`.
    pub fn open_pairing(
        &self,
        code: Secret,
        role: DeviceRole,
        name: String,
        expires_at_ms: i64,
        accounts: AccountScope,
    ) {
        let code = Secret::new(code.expose().trim().to_ascii_uppercase());
        let mut state = self.state.lock();
        state
            .codes
            .retain(|open| open.code.expose() != code.expose());
        state.codes.push(OpenCode {
            code,
            role,
            name,
            expires_at_ms,
            accounts,
        });
    }

    /// Forgets device `id` (its token stops working at once), closes its connections and removes
    /// it from `config.toml`. Revoking an unknown device succeeds.
    pub async fn revoke(&self, id: DeviceId) -> Result<(), SyncError> {
        let replies = {
            let mut state = self.state.lock();
            state.devices.retain(|device| device.id != id);
            state.seen.remove(&id);
            for (device, closing) in state.connections.values() {
                if *device == id {
                    closing.send_replace(true);
                }
            }
            state.replies.remove(&id)
        };
        // A submission still running holds its replies: the file goes after it was written,
        // and a later save sees the device gone (`save_replies`).
        let _held = match &replies {
            Some(replies) => Some(replies.lock().await),
            None => None,
        };
        if let Some(path) = self.answers_file(id) {
            let _ = tokio::fs::remove_file(path).await;
        }
        let config = Arc::clone(&self.config);
        tokio::task::spawn_blocking(move || {
            config.update_serve(|serve| serve.devices.retain(|device| device.id != id))
        })
        .await
        .map_err(|err| SyncError::Serve(format!("config task failed: {err}")))?
        .map_err(|err| SyncError::Serve(format!("cannot remove the device: {err}")))
    }

    /// Stores the account scope of device `id`, in memory and in `config.toml`. An unknown
    /// device (revoked meanwhile) is left alone.
    pub async fn set_accounts(
        &self,
        id: DeviceId,
        accounts: AccountScope,
    ) -> Result<(), SyncError> {
        {
            let mut state = self.state.lock();
            if let Some(device) = state.devices.iter_mut().find(|device| device.id == id) {
                device.set_scope(&accounts);
            }
        }
        let config = Arc::clone(&self.config);
        tokio::task::spawn_blocking(move || {
            config.update_serve(|serve| {
                if let Some(device) = serve.devices.iter_mut().find(|device| device.id == id) {
                    device.set_scope(&accounts);
                }
            })
        })
        .await
        .map_err(|err| SyncError::Serve(format!("config task failed: {err}")))?
        .map_err(|err| SyncError::Serve(format!("cannot save the device's accounts: {err}")))
    }

    /// Runs the server's effects (`OpenPairing`, `RevokeDevice`, `SetDeviceAccounts`); `None`
    /// for any other.
    pub async fn execute(&self, effect: &Effect) -> Option<Result<Vec<Event>, SyncError>> {
        match effect {
            Effect::OpenPairing {
                code,
                role,
                name,
                expires_at_ms,
                accounts,
            } => {
                self.open_pairing(
                    code.clone(),
                    *role,
                    name.clone(),
                    *expires_at_ms,
                    accounts.clone(),
                );
                Some(Ok(Vec::new()))
            }
            Effect::RevokeDevice { id } => Some(self.revoke(*id).await.map(|()| Vec::new())),
            Effect::SetDeviceAccounts { id, accounts } => Some(
                self.set_accounts(*id, accounts.clone())
                    .await
                    .map(|()| Vec::new()),
            ),
            _ => None,
        }
    }

    /// Takes `code` if it is open and unexpired. A wrong one counts against `peer`; the
    /// [`MAX_WRONG_CODES`]th within [`WRONG_CODE_WINDOW_MS`] burns every open code.
    fn redeem(&self, code: &str, peer: IpAddr) -> Option<Redeemed> {
        let now = self.clock.now_ms();
        let mut state = self.state.lock();
        state.codes.retain(|open| open.expires_at_ms > now);
        let found = state
            .codes
            .iter()
            .position(|open| same_bytes(open.code.expose().as_bytes(), code.as_bytes()));
        if let Some(index) = found {
            let open = state.codes.remove(index);
            return Some(Redeemed {
                role: open.role,
                name: open.name,
                accounts: open.accounts,
            });
        }
        state
            .wrong
            .retain(|_, times| times.back().is_some_and(|t| now - t < WRONG_CODE_WINDOW_MS));
        let times = state.wrong.entry(peer).or_default();
        times.retain(|t| now - t < WRONG_CODE_WINDOW_MS);
        times.push_back(now);
        if times.len() >= MAX_WRONG_CODES {
            times.clear();
            state.codes.clear();
            tracing::warn!(
                %peer,
                "{MAX_WRONG_CODES} wrong pairing codes within a minute: every open code is burnt"
            );
        }
        None
    }

    /// Adds a paired device, in memory and in `config.toml`.
    async fn register(&self, device: ServeDevice) -> Result<(), SyncError> {
        let config = Arc::clone(&self.config);
        let row = device.clone();
        tokio::task::spawn_blocking(move || {
            config.update_serve(|serve| {
                serve.devices.retain(|d| d.id != row.id);
                serve.devices.push(row);
            })
        })
        .await
        .map_err(|err| SyncError::Serve(format!("config task failed: {err}")))?
        .map_err(|err| SyncError::Serve(format!("cannot save the device: {err}")))?;
        let mut state = self.state.lock();
        state.devices.retain(|d| d.id != device.id);
        state.devices.push(device);
        Ok(())
    }

    /// The device whose token is `token`, with its connection registered in the same critical
    /// section, so that a revocation either comes first (the token fails) or signals this
    /// connection. Every stored hash is compared, in constant time.
    fn authenticate_and_attach(
        &self,
        token: &str,
    ) -> Option<(ServeDevice, u64, watch::Receiver<bool>)> {
        let bytes = Base64UrlUnpadded::decode_vec(token).ok()?;
        if bytes.len() != 32 {
            return None;
        }
        let hash = token_hash(&bytes);
        let mut state = self.state.lock();
        let mut found = None;
        for device in &state.devices {
            if same_bytes(device.token_sha256.as_bytes(), hash.as_bytes()) {
                found = Some(device.clone());
            }
        }
        let device = found?;
        let (key, closing) = Self::attach_locked(&mut state, device.id)?;
        Some((device, key, closing))
    }

    /// Registers a connection of `id`, a device that must still be paired; the receiver turns
    /// `true` when the device is revoked.
    fn attach_locked(state: &mut HubState, id: DeviceId) -> Option<(u64, watch::Receiver<bool>)> {
        if !state.devices.iter().any(|device| device.id == id) {
            return None;
        }
        let (tx, rx) = watch::channel(false);
        let key = state.next_connection;
        state.next_connection += 1;
        state.connections.insert(key, (id, tx));
        Some((key, rx))
    }

    fn detach(&self, key: u64) {
        self.state.lock().connections.remove(&key);
    }

    /// Whether `DeviceSeen` is due for `id` now (at most once a minute); records it if so.
    fn seen_due(&self, id: DeviceId, now: i64) -> bool {
        let mut state = self.state.lock();
        let due = state
            .seen
            .get(&id)
            .is_none_or(|last| now - last >= SEEN_EVERY_MS);
        if due {
            state.seen.insert(id, now);
        }
        due
    }

    /// The answers file of device `id`.
    fn answers_file(&self, id: DeviceId) -> Option<PathBuf> {
        self.answers_dir
            .as_ref()
            .map(|dir| dir.join(format!("{}.json", id.as_uuid())))
    }

    /// The answers to `id`'s last submissions, read from its answers file the first time.
    async fn replies(&self, id: DeviceId) -> Arc<tokio::sync::Mutex<Replies>> {
        if let Some(replies) = self.state.lock().replies.get(&id) {
            return Arc::clone(replies);
        }
        let loaded = match self.answers_file(id) {
            Some(path) => tokio::task::spawn_blocking(move || Replies::read(&path))
                .await
                .unwrap_or_default(),
            None => Replies::default(),
        };
        Arc::clone(
            self.state
                .lock()
                .replies
                .entry(id)
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(loaded))),
        )
    }

    /// Writes the durable answers of `id` (user-only permissions).
    /// Called with the device's replies locked; a revoked device's file is not written again.
    async fn save_replies(&self, id: DeviceId, replies: &Replies) {
        let (Some(dir), Some(path)) = (self.answers_dir.clone(), self.answers_file(id)) else {
            return;
        };
        if !self
            .state
            .lock()
            .devices
            .iter()
            .any(|device| device.id == id)
        {
            return;
        }
        let bytes = match serde_json::to_vec(&replies.durable()) {
            Ok(bytes) => bytes,
            Err(err) => {
                tracing::warn!(error = %err, "cannot encode the answers");
                return;
            }
        };
        let written = tokio::task::spawn_blocking(move || {
            cert::ensure_private_dir(&dir)?;
            cert::write_private(&path, &bytes)
        })
        .await;
        match written {
            Ok(Ok(())) => {}
            Ok(Err(err)) => tracing::warn!(error = %err, "cannot save the answers"),
            Err(err) => tracing::warn!(error = %err, "answers task failed"),
        }
    }
}

/// How a [`DailServer`] serves.
#[derive(Debug, Clone)]
pub struct ServeOptions {
    /// Whether agent devices may claim `mcp_allow_send` (`dail serve --allow-send`).
    pub allow_send: bool,
    /// Where `put_file` stores uploads (`<profile>/serve/uploads`), one directory per upload.
    pub uploads_dir: PathBuf,
}

impl ServeOptions {
    /// Uploads under `uploads_dir`, agents without `--allow-send`.
    pub const fn new(uploads_dir: PathBuf) -> Self {
        Self {
            allow_send: false,
            uploads_dir,
        }
    }
}

struct Shared {
    hub: Arc<ServeHub>,
    session: SessionClient,
    seeds: Arc<dyn SeedSource>,
    acceptor: TlsAcceptor,
    instance: String,
    options: ServeOptions,
    /// Recent states, oldest first, for `watch {since}`.
    history: Mutex<VecDeque<Arc<AppState>>>,
    /// One feed of `changed` notifications per account scope being watched (ADR 0017,
    /// Amendment 1): the diff is computed once per scope, not once per watcher.
    feeds: Mutex<HashMap<AccountScope, Feed>>,
    /// Unauthenticated connections per peer address.
    pre_auth: Arc<PreAuth>,
}

impl Shared {
    fn remember(&self, state: &Arc<AppState>) {
        let mut history = self.history.lock();
        let revision = state.revision.get();
        if history
            .back()
            .is_some_and(|last| last.revision.get() >= revision)
        {
            return;
        }
        history.push_back(Arc::clone(state));
        if history.len() > HISTORY {
            history.pop_front();
        }
    }

    /// Follows the feed of `scope`, made from `current` if nobody watches that scope yet: its
    /// notifications, and the state (on the scope) the next one starts from.
    fn join(
        &self,
        scope: &AccountScope,
        current: &Arc<AppState>,
    ) -> (broadcast::Receiver<Arc<Value>>, Arc<AppState>) {
        let mut feeds = self.feeds.lock();
        let feed = feeds.entry(scope.clone()).or_insert_with(|| Feed {
            last: project(current, scope),
            sender: broadcast::channel(FEED_CAPACITY).0,
        });
        (feed.sender.subscribe(), Arc::clone(&feed.last))
    }

    /// Brings every watched scope to `state`: one diff per scope, sent to its watchers when it
    /// is not empty. A scope nobody watches any more is forgotten.
    fn advance(&self, state: &Arc<AppState>) {
        let mut feeds = self.feeds.lock();
        feeds.retain(|_, feed| feed.sender.receiver_count() > 0);
        for (scope, feed) in feeds.iter_mut() {
            if state.revision.get() <= feed.last.revision.get() {
                continue;
            }
            let next = project(state, scope);
            let diff = StateDiff::diff(&feed.last, &next);
            if !diff.is_empty() {
                let _ = feed.sender.send(Arc::new(rpc::notification(
                    "changed",
                    json!({ "revision": next.revision.get(), "diff": diff }),
                )));
            }
            feed.last = next;
        }
    }

    fn recall(&self, revision: u64) -> Option<Arc<AppState>> {
        self.history
            .lock()
            .iter()
            .find(|state| state.revision.get() == revision)
            .cloned()
    }

    /// Reports that `id` connected, at most once a minute.
    async fn seen(&self, id: DeviceId) {
        let now = self.hub.clock.now_ms();
        if self.hub.seen_due(id, now)
            && let Err(err) = self
                .session
                .ingest(Event::DeviceSeen { id, at_ms: now })
                .await
        {
            tracing::debug!(error = %err, "device seen not recorded");
        }
    }
}

/// The `changed` notifications of one account scope.
struct Feed {
    /// The last state on the scope, which the next diff starts from.
    last: Arc<AppState>,
    sender: broadcast::Sender<Arc<Value>>,
}

/// `state` as a device with `scope` sees it ([`scope_state`]); the state itself for `All` when no
/// account has a username to leave out.
fn project(state: &Arc<AppState>, scope: &AccountScope) -> Arc<AppState> {
    if scope.is_all() && state.accounts.values().all(|a| a.login.is_none()) {
        Arc::clone(state)
    } else {
        Arc::new(scope_state(state, scope))
    }
}

/// A dail server: TLS listeners that serve one session to paired devices. Dropping it stops
/// every listener and closes every connection.
pub struct DailServer {
    shared: Arc<Shared>,
    tasks: Vec<JoinHandle<()>>,
}

impl std::fmt::Debug for DailServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DailServer")
            .field("instance", &self.shared.instance)
            .finish_non_exhaustive()
    }
}

impl DailServer {
    /// A server with `identity`'s certificate over `session`. `seeds` gives the IDs of new
    /// devices and uploads (the session's seed source). Must be called inside a tokio runtime;
    /// [`DailServer::listen`] adds the addresses.
    pub fn start(
        identity: &ServerIdentity,
        hub: Arc<ServeHub>,
        session: SessionClient,
        seeds: Arc<dyn SeedSource>,
        options: ServeOptions,
    ) -> Result<Self, SyncError> {
        let acceptor = TlsAcceptor::from(identity.server_config()?);
        let shared = Arc::new(Shared {
            hub,
            session,
            seeds,
            acceptor,
            instance: uuid::Uuid::new_v4().to_string(),
            options,
            history: Mutex::new(VecDeque::new()),
            feeds: Mutex::new(HashMap::new()),
            pre_auth: Arc::default(),
        });
        let recorder = {
            let shared = Arc::clone(&shared);
            let mut changes = shared.session.subscribe();
            tokio::spawn(async move {
                loop {
                    let state = Arc::clone(&changes.borrow_and_update());
                    shared.remember(&state);
                    shared.advance(&state);
                    if changes.changed().await.is_err() {
                        break;
                    }
                }
            })
        };
        Ok(Self {
            shared,
            tasks: vec![recorder],
        })
    }

    /// The identifier of this server process, in `hello`'s answer: a device that sees another
    /// one knows the server restarted and its revisions started over.
    pub fn instance(&self) -> &str {
        &self.shared.instance
    }

    /// Listens on `addr` (port 0: any free port) and returns the bound address. An address
    /// outside private networks ([`is_private_address`]) is allowed, with a warning.
    pub async fn listen(&mut self, addr: SocketAddr) -> Result<SocketAddr, SyncError> {
        let listener = TcpListener::bind(addr)
            .await
            .map_err(|err| SyncError::Serve(format!("cannot listen on {addr}: {err}")))?;
        let bound = listener
            .local_addr()
            .map_err(|err| SyncError::Serve(format!("cannot listen on {addr}: {err}")))?;
        if !is_private_address(bound.ip()) {
            tracing::warn!(
                address = %bound,
                "the dail server listens outside loopback and private networks; only TLS and the device tokens protect it"
            );
        }
        let shared = Arc::clone(&self.shared);
        self.tasks.push(tokio::spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => match accepted {
                        Ok((stream, peer)) => match shared.pre_auth.admit(peer.ip()) {
                            Some(slot) => {
                                connections.spawn(serve_connection(
                                    Arc::clone(&shared),
                                    stream,
                                    peer,
                                    slot,
                                ));
                            }
                            None => tracing::debug!(
                                %peer,
                                "too many unauthenticated connections from this address"
                            ),
                        },
                        Err(err) => tracing::warn!(error = %err, "dail server accept failed"),
                    },
                    Some(_) = connections.join_next(), if !connections.is_empty() => {}
                }
            }
        }));
        tracing::info!(address = %bound, "dail server listening");
        Ok(bound)
    }
}

impl Drop for DailServer {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// Serves one connection. `slot` counts it as unauthenticated until its first request is
/// decided.
async fn serve_connection(
    shared: Arc<Shared>,
    tcp: TcpStream,
    peer: SocketAddr,
    slot: PreAuthSlot,
) {
    let tls = match tokio::time::timeout(HANDSHAKE_TIMEOUT, shared.acceptor.accept(tcp)).await {
        Ok(Ok(tls)) => tls,
        Ok(Err(err)) => {
            tracing::debug!(%peer, error = %err, "TLS handshake failed");
            return;
        }
        Err(_) => {
            tracing::debug!(%peer, "TLS handshake timed out");
            return;
        }
    };
    let (recv, mut send) = rpc::split(tls);
    let mut lines = LineReader::new(recv);
    let first = match tokio::time::timeout(HANDSHAKE_TIMEOUT, lines.next_line(MAX_FIRST_LINE)).await
    {
        Ok(Ok(Some(line))) => line,
        _ => return,
    };
    let request = match serde_json::from_str::<Request>(&first) {
        Ok(request) => request,
        Err(err) => {
            let reply = rpc::error(Value::Null, INVALID_REQUEST, &format!("bad request: {err}"));
            close(send, Some(reply)).await;
            return;
        }
    };
    match request.method.as_str() {
        "pair" => {
            let reply = pair(&shared, request, peer.ip()).await;
            close(send, Some(reply)).await;
        }
        "hello" => match hello(&shared, &request) {
            Ok((attached, answer)) => {
                drop(slot);
                if rpc::write_line(&mut send, &answer).await.is_ok() {
                    authenticated(&shared, attached, lines, send).await;
                }
            }
            Err(reply) => close(send, Some(reply)).await,
        },
        _ => {
            let reply = rpc::error(
                request.id,
                NOT_AUTHORIZED,
                "the first request must be `hello` or `pair`",
            );
            close(send, Some(reply)).await;
        }
    }
}

/// Writes `reply` if any and closes the connection (TLS `close_notify`).
async fn close(mut send: BoxWrite, reply: Option<Value>) {
    if let Some(reply) = reply {
        let _ = rpc::write_line(&mut send, &reply).await;
    }
    let _ = send.shutdown().await;
}

#[derive(Deserialize)]
struct PairParams {
    code: String,
}

async fn pair(shared: &Shared, request: Request, peer: IpAddr) -> Value {
    let id = request.id;
    let Ok(params) = serde_json::from_value::<PairParams>(request.params) else {
        return rpc::error(id, INVALID_PARAMS, "bad pair params");
    };
    let code = params.code.trim().to_ascii_uppercase();
    let Some(Redeemed {
        role,
        name,
        accounts,
    }) = shared.hub.redeem(&code, peer)
    else {
        return rpc::error(
            id,
            NOT_AUTHORIZED,
            "the pairing code is wrong, expired or already used",
        );
    };
    let (token, text) = match new_token() {
        Ok(token) => token,
        Err(err) => return rpc::error(id, INTERNAL_ERROR, &err.to_string()),
    };
    let device_id: DeviceId = IdGen::new(shared.seeds.next_seed()).next_id();
    let row = ServeDevice {
        id: device_id,
        name,
        role,
        token_sha256: token_hash(&token),
        paired_at_ms: shared.hub.clock.now_ms(),
        accounts: accounts.only(),
    };
    let device = row.to_device();
    if let Err(err) = shared.hub.register(row).await {
        tracing::warn!(error = %err, "pairing failed");
        return rpc::error(id, INTERNAL_ERROR, &err.to_string());
    }
    if let Err(err) = shared
        .session
        .ingest(Event::DevicePaired {
            device: device.clone(),
        })
        .await
    {
        tracing::warn!(error = %err, "paired device not recorded in the state");
    }
    tracing::info!(device = %device_id, role = role.as_str(), "device paired");
    rpc::answer(
        id,
        json!({
            "token": text,
            "device": device_info(&device),
            "protocol": PROTOCOL,
            "instance": shared.instance,
        }),
    )
}

/// A device as `pair` and `hello` answer it: its ID, name, role and account scope (`accounts`,
/// left out when it is every account).
fn device_info(device: &app_core::Device) -> Value {
    let mut info = json!({ "id": device.id, "name": device.name, "role": device.role });
    if !device.accounts.is_all() {
        info["accounts"] = json!(device.accounts);
    }
    info
}

#[derive(Deserialize)]
struct HelloParams {
    token: String,
    protocol: u32,
    #[serde(default)]
    client_version: String,
}

/// A connection registered with the hub ([`ServeHub::authenticate_and_attach`]); dropping it
/// unregisters the connection.
struct Attached<'a> {
    hub: &'a ServeHub,
    key: u64,
    device: ServeDevice,
    closing: watch::Receiver<bool>,
}

impl Drop for Attached<'_> {
    fn drop(&mut self) {
        self.hub.detach(self.key);
    }
}

/// Checks `hello`: the paired device, registered before anything is answered, and the answer;
/// or the error to close with.
fn hello<'a>(shared: &'a Shared, request: &Request) -> Result<(Attached<'a>, Value), Value> {
    let id = request.id.clone();
    let params = serde_json::from_value::<HelloParams>(request.params.clone())
        .map_err(|_| rpc::error(id.clone(), INVALID_PARAMS, "bad hello params"))?;
    if params.protocol != PROTOCOL {
        return Err(rpc::error(
            id,
            PROTOCOL_MISMATCH,
            &format!(
                "this server speaks protocol {PROTOCOL}, not {}",
                params.protocol
            ),
        ));
    }
    let (device, key, closing) = shared
        .hub
        .authenticate_and_attach(&params.token)
        .ok_or_else(|| rpc::error(id.clone(), NOT_AUTHORIZED, "unknown device token"))?;
    tracing::debug!(device = %device.id, client_version = %params.client_version, "device connected");
    let answer = rpc::answer(
        id,
        json!({
            "protocol": PROTOCOL,
            "server_version": env!("CARGO_PKG_VERSION"),
            "instance": shared.instance,
            "features": [ACCOUNT_LOGIN],
            "device": device_info(&device.to_device()),
        }),
    );
    let attached = Attached {
        hub: &shared.hub,
        key,
        device,
        closing,
    };
    Ok((attached, answer))
}

async fn revoked(closing: &mut watch::Receiver<bool>) {
    // A dropped sender (the hub forgot the connection) closes it too.
    let _ = closing.wait_for(|revoked| *revoked).await;
}

/// Serves an authenticated device until it closes the connection or is revoked.
async fn authenticated(
    shared: &Shared,
    mut attached: Attached<'_>,
    mut lines: LineReader<rpc::BoxRead>,
    mut send: BoxWrite,
) {
    // A revocation since `hello` has already flipped this signal: the loop ends at once.
    let device = attached.device.clone();
    let closing = &mut attached.closing;
    shared.seen(device.id).await;
    loop {
        let line = tokio::select! {
            line = lines.next_line(MAX_LINE) => line,
            () = revoked(closing) => break,
        };
        let line = match line {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(err) => {
                let reply = rpc::error(Value::Null, TOO_LARGE, &err.to_string());
                let _ = rpc::write_line(&mut send, &reply).await;
                break;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        let request = match serde_json::from_str::<Request>(&line) {
            Ok(request) => request,
            Err(err) => {
                let reply =
                    rpc::error(Value::Null, INVALID_REQUEST, &format!("bad request: {err}"));
                if rpc::write_line(&mut send, &reply).await.is_err() {
                    break;
                }
                continue;
            }
        };
        if request.method == "watch" {
            shared.seen(device.id).await;
            tokio::select! {
                () = watch_changes(shared, device.id, request, &mut send, &mut lines) => {}
                () = revoked(closing) => {}
            }
            break;
        }
        let id = request.id.clone();
        let outcome = tokio::select! {
            outcome = respond(shared, &device, request) => outcome,
            () = revoked(closing) => break,
        };
        let reply = match outcome {
            Ok(result) => {
                shared.seen(device.id).await;
                rpc::answer(id, result)
            }
            Err((code, message)) => rpc::error(id, code, &message),
        };
        if rpc::write_line(&mut send, &reply).await.is_err() {
            break;
        }
    }
    let _ = send.shutdown().await;
}

type Outcome = Result<Value, (i64, String)>;

async fn respond(shared: &Shared, device: &ServeDevice, request: Request) -> Outcome {
    match request.method.as_str() {
        "submit" => submit(shared, device, request.params).await,
        "preview" => preview(shared, device, request.params).await,
        "flush" => shared
            .session
            .flush()
            .await
            .map(|()| Value::Null)
            .map_err(internal),
        "state" => {
            let state = shared.session.state();
            shared.remember(&state);
            let state = project(&state, &device_scope(&state, device.id));
            Ok(json!({
                "revision": state.revision.get(),
                "state": StateDiff::snapshot(&state),
            }))
        }
        "blob" => blob(shared, device, request.params).await,
        "put_file" => put_file(shared, request.params).await,
        "hello" | "pair" => Err((INVALID_REQUEST, "already connected".to_owned())),
        other => Err((METHOD_NOT_FOUND, format!("unknown method `{other}`"))),
    }
}

fn check_origin(
    shared: &Shared,
    device: &ServeDevice,
    origin: Origin,
) -> Result<(), (i64, String)> {
    if origin_allowed(device.role, origin, shared.options.allow_send) {
        return Ok(());
    }
    let origin = serde_json::to_value(origin)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default();
    Err((
        ORIGIN_REFUSED,
        format!(
            "a device with role `{}` can't submit as `{origin}`",
            device.role.as_str()
        ),
    ))
}

#[derive(Deserialize)]
struct SubmitExtra {
    request_id: RequestId,
    seed: Value,
}

/// A `u128` seed written as a decimal string (or a JSON number).
fn parse_seed(value: &Value) -> Option<u128> {
    match value {
        Value::String(text) => text.parse().ok(),
        Value::Number(number) => number.as_u64().map(u128::from),
        _ => None,
    }
}

async fn submit(shared: &Shared, device: &ServeDevice, params: Value) -> Outcome {
    let extra: SubmitExtra = serde_json::from_value(params.clone())
        .map_err(|err| (INVALID_PARAMS, format!("bad submit params: {err}")))?;
    let seed = parse_seed(&extra.seed)
        .ok_or_else(|| (INVALID_PARAMS, "bad submit params: seed".to_owned()))?;
    let params: SubmitParams = serde_json::from_value(params)
        .map_err(|err| (INVALID_PARAMS, format!("bad submit params: {err}")))?;
    check_origin(shared, device, params.origin)?;
    let cmd = Command::from_value(params.command);
    // A query runs at once, outside the device's replay memory: it changes nothing, so running
    // it again is harmless, and it never waits for (nor holds up) the device's other
    // submissions, a reader's body parse among them (FLOW-11).
    if let Ok(cmd) = &cmd
        && cmd.kind() == app_core::CommandKind::Query
    {
        let reply = match shared
            .session
            .submit_from_device(cmd.clone(), params.origin, seed, device.id)
            .await
            .map_err(internal)?
        {
            Ok(receipt) => SubmitReply::Ok(receipt),
            Err(err) => SubmitReply::Rejected(err),
        };
        return serde_json::to_value(reply).map_err(|err| (INTERNAL_ERROR, err.to_string()));
    }
    // One submission of a device at a time, so that a resend waits for the first answer.
    let replies = shared.hub.replies(device.id).await;
    let mut replies = replies.lock().await;
    if let Some(answer) = replies.get(&extra.request_id) {
        return Ok(answer.clone());
    }
    let (reply, durable) = match cmd {
        Ok(cmd) => {
            let durable = durable_answer(&cmd);
            let reply = match shared
                .session
                .submit_from_device(cmd, params.origin, seed, device.id)
                .await
                .map_err(internal)?
            {
                Ok(receipt) => SubmitReply::Ok(receipt),
                Err(err) => SubmitReply::Rejected(err),
            };
            (reply, durable)
        }
        Err(err) => (SubmitReply::Rejected(err), false),
    };
    let answer = serde_json::to_value(reply).map_err(|err| (INTERNAL_ERROR, err.to_string()))?;
    replies.insert(extra.request_id, answer.clone(), durable);
    if durable {
        shared.hub.save_replies(device.id, &replies).await;
    }
    Ok(answer)
}

async fn preview(shared: &Shared, device: &ServeDevice, params: Value) -> Outcome {
    let params: SubmitParams = serde_json::from_value(params)
        .map_err(|err| (INVALID_PARAMS, format!("bad preview params: {err}")))?;
    check_origin(shared, device, params.origin)?;
    let reply = match Command::from_value(params.command) {
        Ok(cmd) => match shared
            .session
            .preview_from_device(cmd, params.origin, device.id)
            .await
            .map_err(internal)?
        {
            Ok(preview) => PreviewReply::Ok(preview),
            Err(err) => PreviewReply::Rejected(err),
        },
        Err(err) => PreviewReply::Rejected(err),
    };
    serde_json::to_value(reply).map_err(|err| (INTERNAL_ERROR, err.to_string()))
}

#[derive(Deserialize)]
struct BlobParams {
    id: String,
}

/// A raw message body: `null` when the store has none, or when no message of an account the
/// device carries names it (the same answer, so it tells nothing about other accounts).
async fn blob(shared: &Shared, device: &ServeDevice, params: Value) -> Outcome {
    let params: BlobParams = serde_json::from_value(params)
        .map_err(|err| (INVALID_PARAMS, format!("bad blob params: {err}")))?;
    let valid = params.id.len() == 64
        && params
            .id
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if !valid {
        return Err((INVALID_PARAMS, "bad blob id".to_owned()));
    }
    let state = shared.session.state();
    if !carries_blob(&state, &device_scope(&state, device.id), &params.id) {
        return Ok(Value::Null);
    }
    match shared.session.blob(&params.id).await.map_err(internal)? {
        Some(bytes) => Ok(json!({ "bytes": Base64::encode_string(&bytes) })),
        None => Ok(Value::Null),
    }
}

#[derive(Deserialize)]
struct PutFileParams {
    name: String,
    bytes: String,
}

async fn put_file(shared: &Shared, params: Value) -> Outcome {
    let params: PutFileParams = serde_json::from_value(params)
        .map_err(|err| (INVALID_PARAMS, format!("bad put_file params: {err}")))?;
    let too_large = || {
        (
            TOO_LARGE,
            format!(
                "the file is larger than {} MiB",
                MAX_UPLOAD_BYTES / (1024 * 1024)
            ),
        )
    };
    if params.bytes.len() > MAX_UPLOAD_BYTES.div_ceil(3) * 4 {
        return Err(too_large());
    }
    let bytes = Base64::decode_vec(&params.bytes)
        .map_err(|_| (INVALID_PARAMS, "bad put_file params: bytes".to_owned()))?;
    if bytes.len() > MAX_UPLOAD_BYTES {
        return Err(too_large());
    }
    let name = app_io::mime::safe_file_name(Some(&params.name), 1);
    let folder = uuid::Uuid::from_u128(shared.seeds.next_seed()).to_string();
    let dir = shared.options.uploads_dir.join(folder);
    let path = dir.join(name);
    let target = path.clone();
    tokio::task::spawn_blocking(move || {
        cert::ensure_private_dir(&dir)?;
        cert::write_private(&target, &bytes)
    })
    .await
    .map_err(|err| (INTERNAL_ERROR, err.to_string()))?
    .map_err(internal)?;
    Ok(json!({ "path": path.display().to_string() }))
}

#[derive(Deserialize, Default)]
struct WatchParams {
    #[serde(default)]
    since: Option<u64>,
    #[serde(default)]
    instance: Option<String>,
}

/// After `watch`: `changed` with the diff after each burst of changes, starting with the change
/// since `since` (or `resync` with a snapshot when that state is unknown, or the client saw
/// another server instance). Everything is the state on `device`'s account scope, from the feed
/// of that scope ([`Shared::join`]); a change of the scope (`set_device_accounts`, an account
/// added from the device or removed) sends a `resync` on the new scope at once.
async fn watch_changes(
    shared: &Shared,
    device: DeviceId,
    request: Request,
    send: &mut BoxWrite,
    lines: &mut LineReader<rpc::BoxRead>,
) {
    let params: WatchParams = serde_json::from_value(request.params).unwrap_or_default();
    let mut states = shared.session.subscribe();
    let current = Arc::clone(&states.borrow_and_update());
    shared.remember(&current);
    if rpc::write_line(send, &rpc::answer(request.id, Value::Null))
        .await
        .is_err()
    {
        return;
    }
    let mut scope = device_scope(&current, device);
    let (mut feed, last) = shared.join(&scope, &current);
    let same_instance = params
        .instance
        .as_deref()
        .is_none_or(|instance| instance == shared.instance);
    // A diff from `since` only when the device saw it on the same scope and the feed is not
    // behind it.
    let base = params
        .since
        .filter(|_| same_instance)
        .and_then(|since| shared.recall(since))
        .filter(|base| {
            device_scope(base, device) == scope && base.revision.get() <= last.revision.get()
        });
    let first = match base {
        Some(base) if base.revision.get() == last.revision.get() => None,
        Some(base) => Some(changed(&project(&base, &scope), &last)),
        None => Some(resync(&last)),
    };
    if let Some(first) = first
        && rpc::write_line(send, &first).await.is_err()
    {
        return;
    }
    loop {
        let line = tokio::select! {
            notice = feed.recv() => match notice {
                Ok(notice) => notice,
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    let current = Arc::clone(&states.borrow());
                    let (next, last) = shared.join(&scope, &current);
                    feed = next;
                    Arc::new(resync(&last))
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
            result = states.changed() => {
                if result.is_err() {
                    break;
                }
                let next = Arc::clone(&states.borrow_and_update());
                let now = device_scope(&next, device);
                if now == scope {
                    continue;
                }
                scope = now;
                let (next_feed, last) = shared.join(&scope, &next);
                feed = next_feed;
                Arc::new(resync(&last))
            }
            line = lines.next_line(MAX_FIRST_LINE) => match line {
                // A watching client has nothing to say; anything it sends is ignored.
                Ok(Some(_)) => continue,
                Ok(None) | Err(_) => break,
            },
        };
        if rpc::write_line(send, line.as_ref()).await.is_err() {
            break;
        }
    }
}

fn changed(old: &AppState, new: &AppState) -> Value {
    rpc::notification(
        "changed",
        json!({ "revision": new.revision.get(), "diff": StateDiff::diff(old, new) }),
    )
}

/// A `resync` notification: a snapshot of `state`.
fn resync(state: &AppState) -> Value {
    rpc::notification(
        "resync",
        json!({ "revision": state.revision.get(), "state": StateDiff::snapshot(state) }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn private_addresses_are_told_apart() {
        for private in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.10",
            "100.64.0.1",
            "100.127.255.254",
            "::1",
            "fd7a:115c:a1e0::1",
            "fc00::1",
            "::ffff:192.168.0.2",
        ] {
            assert!(is_private_address(ip(private)), "{private}");
        }
        for public in [
            "0.0.0.0",
            "8.8.8.8",
            "100.63.255.255",
            "100.128.0.1",
            "172.32.0.1",
            "::",
            "2001:db8::1",
            "fe80::1",
            "::ffff:8.8.8.8",
        ] {
            assert!(!is_private_address(ip(public)), "{public}");
        }
    }

    #[test]
    fn roles_claim_their_origins_only() {
        use DeviceRole::{Agent, User};
        for origin in [Origin::Gui, Origin::Tui, Origin::Cli, Origin::Batch] {
            assert!(origin_allowed(User, origin, false));
            assert!(!origin_allowed(Agent, origin, true));
        }
        assert!(!origin_allowed(User, Origin::Mcp, true));
        assert!(origin_allowed(Agent, Origin::Mcp, false));
        assert!(!origin_allowed(Agent, Origin::McpAllowSend, false));
        assert!(origin_allowed(Agent, Origin::McpAllowSend, true));
        assert!(!origin_allowed(User, Origin::Runtime, true));
        assert!(!origin_allowed(Agent, Origin::Rule, true));
    }

    #[test]
    fn replies_keep_the_last_ones() {
        let mut replies = Replies::default();
        for n in 0..=REPLAY_MEMORY as u128 {
            replies.insert(
                RequestId::from_uuid(uuid::Uuid::from_u128(n)),
                json!(n),
                true,
            );
        }
        assert_eq!(replies.answers.len(), REPLAY_MEMORY);
        assert!(
            !replies
                .answers
                .contains_key(&RequestId::from_uuid(uuid::Uuid::from_u128(0)))
        );
    }

    fn hub(name: &str) -> ServeHub {
        let dir = std::env::temp_dir().join(format!("dail-hub-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let config = Arc::new(ConfigStore::open(dir.join("config.toml")).unwrap());
        ServeHub::new(config, Arc::new(crate::clock::SystemClock))
    }

    fn paired(hub: &ServeHub, n: u128) -> (DeviceId, String) {
        let id = DeviceId::from_uuid(uuid::Uuid::from_u128(n));
        let token = [u8::try_from(n).unwrap(); 32];
        hub.state.lock().devices.push(ServeDevice {
            id,
            name: "Phone".to_owned(),
            role: DeviceRole::User,
            token_sha256: token_hash(&token),
            paired_at_ms: 0,
            accounts: None,
        });
        (id, Base64UrlUnpadded::encode_string(&token))
    }

    #[tokio::test]
    async fn a_revocation_removes_the_answers_and_a_later_save_does_not_bring_them_back() {
        let hub = Arc::new(hub("answers-revoke"));
        let (id, _token) = paired(&hub, 3);
        let file = hub.answers_file(id).unwrap();
        let replies = hub.replies(id).await;
        let mut held = replies.lock().await;
        held.insert(
            RequestId::from_uuid(uuid::Uuid::from_u128(1)),
            json!(1),
            true,
        );
        // A revocation while the submission runs waits for it.
        let revoking = tokio::spawn({
            let hub = Arc::clone(&hub);
            async move { hub.revoke(id).await }
        });
        tokio::task::yield_now().await;
        hub.save_replies(id, &held).await;
        drop(held);
        revoking.await.unwrap().unwrap();
        assert!(!file.exists(), "removed after the running save");
        // A save after the revocation writes nothing.
        let replies = hub.replies(id).await;
        let held = replies.lock().await;
        hub.save_replies(id, &held).await;
        assert!(!file.exists());
    }

    #[tokio::test]
    async fn a_revocation_reaches_a_connection_attached_with_its_token() {
        let hub = hub("attach");
        let (id, token) = paired(&hub, 1);
        // Attached before the revocation (e.g. while the hello answer is written): signalled.
        let (device, _key, closing) = hub.authenticate_and_attach(&token).unwrap();
        assert_eq!(device.id, id);
        assert!(!*closing.borrow());
        hub.revoke(id).await.unwrap();
        assert!(*closing.borrow());
        // After it: refused, and the device can't be attached by its ID either.
        assert!(hub.authenticate_and_attach(&token).is_none());
        assert!(ServeHub::attach_locked(&mut hub.state.lock(), id).is_none());
        assert_eq!(
            hub.connections(),
            1,
            "until the signalled connection detaches"
        );
    }

    #[test]
    fn unauthenticated_connections_are_capped_per_address() {
        let gate = Arc::new(PreAuth::default());
        let slots: Vec<PreAuthSlot> = (0..MAX_UNAUTHENTICATED_PER_IP)
            .map(|_| gate.admit(ip("100.64.0.7")).unwrap())
            .collect();
        assert!(gate.admit(ip("100.64.0.7")).is_none(), "one too many");
        // Another address has its own count.
        let other = gate.admit(ip("100.64.0.8")).unwrap();
        // A connection that authenticated (or closed) frees its place.
        let mut slots = slots;
        slots.pop();
        let again = gate.admit(ip("100.64.0.7")).unwrap();
        assert!(gate.admit(ip("100.64.0.7")).is_none());
        drop((slots, again, other));
        assert!(gate.counts.lock().is_empty(), "no address is remembered");
    }

    #[test]
    fn bytes_compare_in_full() {
        assert!(same_bytes(b"abc", b"abc"));
        assert!(!same_bytes(b"abc", b"abd"));
        assert!(!same_bytes(b"abc", b"ab"));
    }
}
