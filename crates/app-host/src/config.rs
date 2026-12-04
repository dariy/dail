//! What Kotlin sends: `open`'s configuration, `blob`'s request and `background`'s task.

use std::path::PathBuf;

use app_core::{DraftId, Origin};
use serde::{Deserialize, Serialize};

/// `open`'s argument.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// The profile directory (`<filesDir>/profiles/default`).
    pub profile_dir: PathBuf,
    /// The app's cache directory (temporary files).
    #[serde(default)]
    pub cache_dir: Option<PathBuf>,
    /// Where picked and shared files are copied before they are attached
    /// (`<filesDir>/outgoing`; `<profile_dir>/outgoing` if unset).
    #[serde(default)]
    pub outgoing_dir: Option<PathBuf>,
    /// Which backend the session runs over.
    #[serde(default)]
    pub backend: BackendChoice,
    /// The system's language tag, for the labels before the first frame.
    #[serde(default)]
    pub lang: Option<String>,
    /// The app's version name.
    #[serde(default)]
    pub version: Option<String>,
    /// The package that installed the app (Android's install source: `com.android.vending` for Google Play, …), or
    /// `None` (adb, unknown, iOS). An app store or Obtainium updates the app itself, so the session then checks
    /// nothing; any other installer (a browser download from GitHub, a file manager) gets the update banner (MISC-55).
    #[serde(default)]
    pub installer: Option<String>,
    /// More trusted root certificates, as hex DER: Android's `AndroidCAStore`, with the CAs the user installed
    /// (ADR 0016). Empty: the Mozilla roots only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ca_certs: Vec<String>,
}

/// The session's backend: `"live"`, `"remote"` or `{"memory": "<fixture>"}`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendChoice {
    /// The profile's store, the keyring and the mail servers. A profile with `[remote]` in its
    /// `config.toml` opens as [`BackendChoice::Remote`] instead (`Host::backend` says which), so
    /// the apps always send `"live"`. A plain profile can still become a device: its session
    /// runs the link from the moment *Connect to a dail server* pins one (ADR 0017).
    #[default]
    Live,
    /// A device of a dail server (ADR 0017, SRV-7): the profile's store as a mirror of the
    /// server's state, the device token in the platform's secret store (Keystore, Keychain)
    /// under `[remote].token`, and no mail server: the server syncs, runs the rules and sends.
    /// Refused for a profile without `[remote]` (`ERR311`).
    Remote,
    /// A fake server over a built-in fixture, its first account added and synced (the `demo`
    /// feature only).
    Memory(String),
}

/// `blob`'s argument: bytes of a stored message body's part.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlobRequest {
    /// Attachment `part` of the body `blob`, as stored.
    Attachment {
        /// The body's blob key.
        blob: String,
        /// The attachment's index.
        part: usize,
    },
    /// Attachment `part` as text for the preview: UTF-8, at most 256 KiB, every line cleaned
    /// (`app_mobile::preview_text`).
    Text {
        /// The body's blob key.
        blob: String,
        /// The attachment's index.
        part: usize,
    },
    /// Attachment `part`, decoded as an image (within `app_io::images`' limits).
    Image {
        /// The body's blob key.
        blob: String,
        /// The attachment's index.
        part: usize,
    },
    /// The pages of PDF attachment `part`, as UTF-8 JSON: `{"pages": [[w, h], …], "max_side",
    /// "max_width", "tile_max"}`, sizes in points as shown, limits in pixels (ADR 0012).
    PdfPages {
        /// The body's blob key.
        blob: String,
        /// The attachment's index.
        part: usize,
    },
    /// Page `page` (from 0) of PDF attachment `part` rendered at `width` pixels, as an image: the
    /// whole page (within `max_side`), or with `tile` that rectangle of it (within `max_width`
    /// and `tile_max`).
    PdfPage {
        /// The body's blob key.
        blob: String,
        /// The attachment's index.
        part: usize,
        /// The page, from 0.
        page: usize,
        /// The rendering's width in pixels.
        width: u32,
        /// A rectangle of the rendering, in its pixels.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tile: Option<PdfTile>,
    },
    /// The inline part `Content-ID: <cid>`, decoded as an image.
    Inline {
        /// The body's blob key.
        blob: String,
        /// The part's Content-ID, without angle brackets.
        cid: String,
    },
}

/// A rectangle of a PDF page's rendering, in its pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PdfTile {
    /// Left edge.
    pub x: u32,
    /// Top edge.
    pub y: u32,
    /// Width.
    pub w: u32,
    /// Height.
    pub h: u32,
}

/// `background`'s argument: work a job or a service runs while the app may be off screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Task {
    /// `sync_now` as `runtime`, then wait until no account is syncing. On a device of a dail
    /// server no mail server is contacted: the link is refreshed instead (dialed if it is
    /// down, the offline queue replayed, the mirror brought up to the server's state).
    Check,
    /// Wait until the queued work (remote ops, draft saves, attachment saves) is done.
    Flush,
    /// Wait until no send is scheduled or leaving (`MessageSent`, `SendFailed` or
    /// `cancel_send`): what the send service runs.
    Sends,
    /// Hand `Listener.alert` the push service's notification again (`app_mobile::push_status`),
    /// if push is on: what the push service runs once it is in the foreground.
    Push,
}

/// `background`'s argument for *Save* (STORE-9): `{"save": {"blob", "part", "target"}}`. The host
/// writes attachment `part` of `blob` to `target`, so the bytes never cross JNI as an array.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SaveTask {
    /// Write one attachment.
    Save {
        /// The body's blob key.
        blob: String,
        /// The attachment's index.
        part: usize,
        /// Where to write it: Kotlin's `/proc/self/fd/<n>` of a descriptor opened for writing.
        target: PathBuf,
    },
}

/// `background`'s argument for a file the user picked or shared: `{"import": {…}}`. The host
/// copies it into the app (`outgoing`) and attaches the copy to `draft`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportTask {
    /// Copy and attach one file.
    Import {
        /// The draft.
        draft: DraftId,
        /// The file's display name (sanitized before use).
        name: String,
        /// A path the host can read it from: Kotlin's `/proc/self/fd/<n>` of an open descriptor.
        source: PathBuf,
    },
}

/// `background`'s argument for a notification's button: `{"notification": {"act": …}}`, the
/// button's `act` passed back verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationTask {
    /// Do what the button says.
    Notification(app_mobile::NoteAct),
}

/// `background`'s argument from the debug adb bridge (debug builds only; a release build refuses
/// it): what an agent or an instrumented test asks of the session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DebugTask {
    /// Submit `command` as `origin`: `cli` (as the user at a terminal) or `mcp` (as an agent,
    /// under the agent policy). Any other origin is refused.
    Exec {
        /// Who submits it.
        origin: Origin,
        /// The registry command, `{"cmd": …, "args": {…}}` (`args` may be left out when empty).
        command: serde_json::Value,
    },
    /// The whole `AppState`.
    State,
}
