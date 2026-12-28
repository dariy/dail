//! What the host sends in (`UiEvent`) and what it is asked to do (`External`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use app_core::DraftId;

use crate::frame::ActionId;

/// A text field of the composer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    /// `To` recipients.
    To,
    /// `Cc` recipients.
    Cc,
    /// `Bcc` recipients.
    Bcc,
    /// The subject.
    Subject,
    /// The body.
    Body,
    /// The palette's input.
    Query,
    /// Account setup: the email address.
    Email,
    /// Account setup: the display name.
    Name,
    /// Account setup: the IMAP server (`host:port`).
    Imap,
    /// Account setup: the SMTP server (`host:port`).
    Smtp,
    /// Account setup: the password. It never comes back in a frame: the presenter moves it
    /// into a `Secret` for the keyring.
    Password,
    /// *Connect to a dail server*: the server (`host[:port]`), or a pasted `dail://pair` link.
    Server,
    /// *Connect to a dail server*: the 8-character pairing code.
    Code,
    /// *Sending addresses*: the signature, of several lines.
    Signature,
}

/// One event from the host, in the order the user caused it. Kotlin never builds a command: it
/// returns the action IDs of the frame it shows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "event", content = "args", rename_all = "snake_case")]
pub enum UiEvent {
    /// The window and the system settings, at start and whenever they change.
    Configure {
        /// Window width in dp.
        width_dp: u32,
        /// Window height in dp.
        height_dp: u32,
        /// The system's dark mode.
        #[serde(default)]
        dark: bool,
        /// The system's font scale (1.0 = default).
        #[serde(default = "one")]
        font_scale: f32,
        /// The system's language tag (`en-US`; `en-XA` is the pseudo-locale).
        #[serde(default)]
        locale: Option<String>,
        /// A hardware keyboard is attached.
        #[serde(default)]
        keyboard: bool,
    },
    /// The app came on screen (`true`) or left it.
    Visible {
        /// Whether an activity is visible.
        visible: bool,
    },
    /// A tap on something carrying an action ID.
    Tap {
        /// The action.
        action: ActionId,
    },
    /// A long press on something carrying a long-press action ID.
    LongPress {
        /// The action.
        action: ActionId,
    },
    /// A row swiped past its threshold (the row's `swipe_start` or `swipe_end` action).
    Swipe {
        /// The action.
        action: ActionId,
    },
    /// A pinch on the message body ended (MISC-6): zooming in (fingers apart) gives the message
    /// more room, one step per gesture (first the sidebar goes, then the list); zooming out
    /// brings them back. The text size does not change.
    Pinch {
        /// Fingers apart (`true`) or together.
        zoom_in: bool,
    },
    /// The thread list scrolled: rows `first..first + count` are visible.
    Scrolled {
        /// The first visible row.
        first: usize,
        /// How many rows are visible.
        count: usize,
    },
    /// System Back (only sent while the frame's `back` is true).
    Back,
    /// Pull to refresh.
    Refresh,
    /// A network came back, or another one became the default (a VPN came up), while the app
    /// is visible: syncs, as a pull would (nothing while the app is off screen or has no
    /// account). A device of a dail server dials it again, even over a live connection.
    Online,
    /// The default network's metered state, at start and on every change (STORE-8). The host
    /// passes it to the engine as `Event::NetworkChanged`; the presenter ignores it.
    Network {
        /// Whether the network is billed by use.
        metered: bool,
    },
    /// A tap on a notification: what its `open` said, passed back verbatim (opens the thread
    /// or the draft, if it still exists).
    Notification {
        /// The notification's `open`.
        act: crate::notify::NoteAct,
    },
    /// A text field changed (the whole text, as the IME left it).
    Text {
        /// The field.
        field: Field,
        /// Its text.
        text: String,
    },
    /// The focus left a text field.
    Blur {
        /// The field.
        field: Field,
    },
    /// A key chord from a hardware keyboard, in the keymap's notation (`Ctrl+Z`, `j`, `#`).
    Key {
        /// The chord.
        chord: String,
    },
    /// A key pressed on a hardware keyboard that no text field took, as Android reports it; the
    /// presenter maps it onto the keymap (`app_mobile::keys`).
    KeyDown {
        /// `KeyEvent.getKeyCode()`.
        code: i32,
        /// The character as typed with Shift only (`getUnicodeChar` without Ctrl, Alt and Meta);
        /// 0 for none.
        #[serde(default)]
        unicode: u32,
        /// Ctrl is held.
        #[serde(default)]
        ctrl: bool,
        /// Shift is held.
        #[serde(default)]
        shift: bool,
        /// Alt is held.
        #[serde(default)]
        alt: bool,
        /// Meta (Search, Windows) is held.
        #[serde(default)]
        meta: bool,
    },
    /// The clock moved on: sent once the newest frame's `next_tick_ms` has passed.
    Tick,
    /// A frame named a reader message's `body_key` without its blocks, and the app does not hold
    /// them (it lost a frame, or started again): the next frame carries the blocks of every body
    /// on screen (FLOW-15).
    MissingBodies,
    /// Another app opened a `mailto:` link or shared text or files with dail: a new draft from
    /// the current account opens in the composer. It is never sent. Only `content://` files of
    /// other apps are attached (copied first); `file://` URIs and dail's own are refused.
    Share {
        /// The `mailto:` URI, if it was one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mailto: Option<String>,
        /// Addresses (`EXTRA_EMAIL`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        to: Vec<String>,
        /// The subject (`EXTRA_SUBJECT`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subject: Option<String>,
        /// The text (`EXTRA_TEXT`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        /// The shared files' URIs (`EXTRA_STREAM`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<String>,
    },
    /// A `dail://pair` link from outside the app (the system's deep link; the in-app scanner
    /// sends `scanned`):
    /// opens *Connect to a dail server* with it. The presenter reads it as untrusted input
    /// (`app_front::pairing::parse_uri`) and contacts the server it names; the user still compares
    /// the fingerprint and taps *Pair*. Ignored, with a note, on a phone that already has
    /// accounts or a server.
    PairLink {
        /// The link, as read.
        uri: String,
    },
    /// The in-app scanner (`scan_qr`) decoded a QR code: its text, as decoded. The presenter
    /// reads it as untrusted input: a valid `dail://pair` link fills in *Connect to a dail
    /// server* as `pair_link` does (the user still taps *Connect*, then *Pair*); any other text
    /// only shows a snackbar. Ignored unless the presenter asked for the scan.
    Scanned {
        /// The decoded text.
        text: String,
    },
    /// The user closed the scanner without a code (Back, *Cancel*).
    ScanCancelled,
    /// The scanner could not run: the snackbar says why.
    ScanFailed {
        /// Why.
        reason: ScanFailure,
    },
}

/// Why the in-app scanner could not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScanFailure {
    /// The user refused the camera permission (now or for good).
    Denied,
    /// The device has no camera (an emulator, a simulator).
    NoCamera,
    /// The camera did not start (in use, an error).
    Failed,
}

const fn one() -> f32 {
    1.0
}

/// Something only the host can do; the presenter asks for it after an event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "external", content = "args", rename_all = "snake_case")]
pub enum External {
    /// A short vibration, after a swipe that acted.
    Haptic,
    /// Open the system file picker (several files). The host copies each picked file into the
    /// app and attaches the copy to `draft` (`app-android`'s `import`).
    PickFiles {
        /// The draft the files go to.
        draft: DraftId,
    },
    /// Copy these shared files (content URIs that passed the presenter's check) into the app and
    /// attach them to `draft`, as `pick_files` does with picked ones.
    ImportFiles {
        /// The draft.
        draft: DraftId,
        /// The content URIs.
        uris: Vec<String>,
    },
    /// Open this `http` or `https` URL in the browser (the user saw it in full and chose
    /// *Open*).
    OpenUrl {
        /// The URL.
        url: String,
    },
    /// Save attachments of a stored message through the Storage Access Framework: one file
    /// with the system's "create document" picker, several into a folder the user picks.
    /// Nothing is overwritten (the documents provider gives a taken name a suffix). The host
    /// reads each file with `blob`'s `attachment` request.
    SaveFiles {
        /// The body's blob key.
        blob: String,
        /// The files.
        files: Vec<SaveFile>,
    },
    /// Put this text on the clipboard.
    Copy {
        /// The text.
        text: String,
    },
    /// A send was scheduled: keep the process alive (a foreground service running the
    /// `sends` task) until no send is scheduled or leaving, so leaving the app never loses it.
    Sending {
        /// The draft being sent.
        draft: DraftId,
    },
    /// The background schedule (`background_sync`, `background_interval_mins`), with the first
    /// frame and whenever it changes: the host keeps a periodic check unless `sync` is 0
    /// (2 adds push).
    Schedule {
        /// `background_sync`: 0 only while open, 1 periodic, 2 push.
        sync: u64,
        /// `background_interval_mins`.
        interval_mins: u64,
    },
    /// Open the in-app QR code scanner (*Scan QR code* on *Connect to a dail server*): ask for
    /// the camera permission if it is not granted, then a full-screen preview that decodes QR
    /// codes only. The host returns the first decoded text as `scanned`, or `scan_cancelled`, or
    /// `scan_failed`. It decides nothing about the text.
    ScanQr,
    /// Open a screen of the system's settings (a link in dail's settings).
    SystemSettings {
        /// Which screen.
        screen: SystemScreen,
    },
}

/// A screen of the system's settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SystemScreen {
    /// The battery-optimization list (exempting dail keeps background checks on time).
    Battery,
    /// dail's notification settings (channels, lock screen).
    Notifications,
}

/// One attachment to save.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SaveFile {
    /// The MIME part.
    pub part: usize,
    /// The file name to suggest: the host makes it safe (`app_io::mime::safe_file_name`)
    /// before Kotlin sees it.
    pub name: String,
    /// The MIME type.
    pub mime: String,
}
