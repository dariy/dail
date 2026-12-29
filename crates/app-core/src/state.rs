//! `AppState`: the single, serializable source of truth. Collections (accounts, mailboxes,
//! messages, threads, drafts, outbox, approvals) are added by the milestones that introduce them
//! (`ARCHITECTURE.md §4.2`).

use std::collections::{BTreeMap, BTreeSet};

use indexmap::IndexMap;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::account::Account;
use crate::approval::ApprovalRequest;
use crate::draft::Draft;
use crate::ids::{AccountId, ApprovalId, DraftId, MailboxId, MessageId, OpId, ThreadId};
use crate::mailbox::{FolderKey, Mailbox};
use crate::message::{Envelope, Thread};
use crate::ops::PendingOp;
use crate::shared::SharedMap;

// The collections that grow with the mail are `SharedMap`s: a clone shares them until one side writes
// (ADR 0019). Not in the doc comment, which is part of the wire schema's hash (`ipc::wire_schema`).
/// The whole application state. `Clone + Serialize`, no interior mutability.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AppState {
    /// Configured mail accounts, in the order they were added.
    pub accounts: IndexMap<AccountId, Account>,
    /// Mailboxes of all accounts, as last listed by their servers.
    pub mailboxes: IndexMap<MailboxId, Mailbox>,
    /// Cached message envelopes of all mailboxes (metadata only; bodies are blobs in the store).
    pub messages: SharedMap<MessageId, Envelope>,
    /// Conversations over `messages`.
    pub threads: SharedMap<ThreadId, Thread>,
    /// Messages being written, oldest first.
    #[serde(default)]
    pub drafts: IndexMap<DraftId, Draft>,
    /// Local changes not yet applied on the server, oldest first.
    #[serde(default)]
    pub outbox: IndexMap<OpId, PendingOp>,
    /// Agents' requests to send a draft, waiting for the user, oldest first.
    #[serde(default)]
    pub approvals: IndexMap<ApprovalId, ApprovalRequest>,
    /// The devices paired with this profile when it runs as a dail server (`dail serve`, ADR
    /// 0017), in pairing order. Shared with the server's mirrors, so that a paired desktop can
    /// list them. Their tokens are never here (the server keeps their hashes in `config.toml`).
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub devices: IndexMap<crate::ids::DeviceId, crate::link::Device>,
    /// What the user is looking at. Changed only by `View` commands.
    pub view: ViewState,
    /// User preferences.
    pub settings: Settings,
    /// Runtime health that must be visible to the user and to agents.
    pub status: StatusState,
    /// Updates of dail itself (Wave 7): the running build and where an update stands.
    #[serde(default)]
    pub update: crate::update::UpdateState,
    /// The settings that follow the user across devices, stored on the mail server (ADR 0015).
    #[serde(default, skip_serializing_if = "crate::synced::SyncedState::is_empty")]
    pub synced: crate::synced::SyncedState,
    /// The link to a dail server (ADR 0017), present only on a device that mirrors one (mirror
    /// mode: no network effects, server commands queued while offline). Device-local: never
    /// part of a [`crate::diff::StateDiff`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<crate::link::LinkState>,
    /// Counts the engine's inputs, so that a front-end can keep what it derived from a state
    /// until the next one (`listing` projections are O(n) per call). Not part of the state's
    /// value: never serialized, and equal in every comparison.
    #[serde(skip)]
    #[schemars(skip)]
    pub revision: Revision,
}

impl AppState {
    /// Whether this state may differ from `published`, a clone taken of it earlier: what a
    /// session asks before it publishes (ADR 0019). `messages` and `threads` count as changed
    /// once they were written to, whatever was written; no entry is compared. The other fields
    /// are small and compare by value.
    pub fn changed_since(&self, published: &Self) -> bool {
        // Every field is named, so that a new one has to be placed here.
        let Self {
            accounts,
            mailboxes,
            messages,
            threads,
            drafts,
            outbox,
            approvals,
            devices,
            view,
            settings,
            status,
            update,
            synced,
            link,
            revision: _,
        } = self;
        !messages.ptr_eq(&published.messages)
            || !threads.ptr_eq(&published.threads)
            || *view != published.view
            || *status != published.status
            || *accounts != published.accounts
            || *mailboxes != published.mailboxes
            || *drafts != published.drafts
            || *outbox != published.outbox
            || *approvals != published.approvals
            || *devices != published.devices
            || *settings != published.settings
            || *update != published.update
            || *synced != published.synced
            || *link != published.link
    }

    /// Whether a cached message is an unsent draft: flagged `\Draft`, or held in its account's
    /// Drafts mailbox (MISC-44).
    pub fn is_draft(&self, envelope: &Envelope) -> bool {
        envelope.flags.draft
            || self
                .mailboxes
                .get(&envelope.location())
                .is_some_and(|m| m.role == Some(crate::mailbox::MailboxRole::Drafts))
    }

    /// The local draft that is saved as `envelope` (same account and `Message-ID`), if any.
    pub fn local_draft_of(&self, envelope: &Envelope) -> Option<DraftId> {
        let header = envelope.message_id_hdr.as_deref()?;
        self.drafts
            .values()
            .find(|d| d.account == envelope.account && d.message_id_hdr == header)
            .map(|d| d.id)
    }

    /// The newest message of a thread that is not a draft (the newest message if every one is),
    /// the one a thread's Reply answers and a thread's Star marks (MISC-44).
    pub fn newest_message(&self, thread: ThreadId) -> Option<MessageId> {
        let messages = &self.threads.get(&thread)?.messages;
        messages
            .iter()
            .rev()
            .find(|id| self.messages.get(*id).is_some_and(|m| !self.is_draft(m)))
            .or_else(|| messages.last())
            .copied()
    }
}

/// The number of inputs the engine had applied when a state was taken (see
/// [`AppState::revision`]). Two revisions always compare equal, so that states compare by
/// their contents.
#[derive(Debug, Clone, Copy, Default)]
pub struct Revision(u64);

impl Revision {
    /// The count.
    pub const fn get(self) -> u64 {
        self.0
    }

    /// Counts one more input.
    pub const fn bump(&mut self) {
        self.0 = self.0.wrapping_add(1);
    }
}

impl PartialEq for Revision {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for Revision {}

/// Navigation and selection state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ViewState {
    /// Whether the command palette is open.
    pub palette_open: bool,
    /// The mailbox shown in the thread list (`open_mailbox`).
    pub mailbox: Option<MailboxId>,
    /// The thread list shows every account's inbox (`open_unified_inbox`) instead of `mailbox`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unified: bool,
    /// Selected threads, in selection order (`select_threads`).
    pub selected: Vec<ThreadId>,
    /// Checked threads, in the order they were checked (`check_threads`): the GUI and the TUI
    /// apply triage to them, if there are any, instead of the selection. Cleared when the list
    /// shows another mailbox or search.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub checked: Vec<ThreadId>,
    /// The thread shown in the reader (`open_thread`).
    pub thread: Option<ThreadId>,
    /// Messages of the open thread the user expanded (`true`) or collapsed (`false`) in the
    /// reader (`expand_messages`, `collapse_messages`). The others follow the default: unread
    /// messages and the newest one are expanded (`listing::is_expanded`). Cleared when another
    /// thread opens.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub expanded: BTreeMap<MessageId, bool>,
    /// Messages of the open thread the reader shows from their plain-text version
    /// (`show_body_as`); the others show their HTML version. Cleared when another thread opens.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub plain_text: BTreeSet<MessageId>,
    /// The search whose results the thread list shows instead of `mailbox` (`set_search`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search: Option<String>,
    /// The draft shown in the composer (`open_composer`).
    pub composer: Option<DraftId>,
    /// The pane that receives keyboard input (`focus_pane`).
    pub focus: Pane,
    /// Whether the mailbox sidebar is collapsed (`toggle_sidebar`).
    pub sidebar_collapsed: bool,
    /// Folders of the sidebar's tree whose children are hidden, and accounts (empty `path`)
    /// whose folders are (`collapse_folders`, `expand_folders`).
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub collapsed: BTreeSet<FolderKey>,
    /// The mailbox or account the sidebar is narrowed to (`focus_mailbox`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focused: Option<FocusTarget>,
    /// The thread list's quick filters (`set_list_filter`).
    #[serde(skip_serializing_if = "ListFilter::is_off")]
    pub filter: ListFilter,
    /// The settings page and its open section (`open_settings`), shown in place of the list
    /// and the reader.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<SettingsSection>,
}

/// A section of the settings page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SettingsSection {
    /// Theme, density, text size.
    #[default]
    Appearance,
    /// The key preset and the bindings.
    Keys,
    /// Undo-send window, polling, the first fetch, mark-as-read, history. Front ends without a
    /// Notifications section of their own (the desktop GUI, the TUI) also show the
    /// notification and background rows here.
    General,
    /// Notifications and background checks. A phone shows them apart from General; a
    /// desktop shows General in its place (TCH-6).
    Notifications,
    /// The list of the sections: a phone's settings root. A desktop shows its first section
    /// (`appearance`) in its place (TCH-6).
    Index,
    /// The accounts.
    Accounts,
    /// The sorting rules stored on the mail server (ADR 0015, SET-5).
    Rules,
    /// The version, the licences and the links.
    About,
}

impl SettingsSection {
    /// Every section, in tab order.
    pub const ALL: [Self; 5] = [
        Self::Appearance,
        Self::Keys,
        Self::General,
        Self::Accounts,
        Self::About,
    ];
}

/// Which version of a message's body the reader shows (`show_body_as`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BodyFormat {
    /// The HTML version, as headings, lists, tables and links; never its styles or remote images.
    #[default]
    Html,
    /// The plain-text version.
    Plain,
}

/// A pane of the main window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Pane {
    /// Accounts and mailboxes.
    Sidebar,
    /// The thread list (a mailbox or search results).
    #[default]
    List,
    /// The open thread.
    Reader,
    /// The open draft.
    Composer,
}

impl Pane {
    /// Every pane, in focus order (`Tab`).
    pub const ALL: &'static [Self] = &[Self::Sidebar, Self::List, Self::Reader, Self::Composer];

    /// The pane's `snake_case` name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sidebar => "sidebar",
            Self::List => "list",
            Self::Reader => "reader",
            Self::Composer => "composer",
        }
    }
}

/// The part of [`ViewState`] that survives a restart: the `[view]` table of `config.toml`
/// (UX-1). View commands that change it emit `PersistState { delta: view }`; it is never part
/// of undo history.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ViewPrefs {
    /// Whether the mailbox sidebar is collapsed (`toggle_sidebar`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub sidebar_collapsed: bool,
    /// Collapsed folders and accounts (`collapse_folders`).
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub collapsed: BTreeSet<FolderKey>,
    /// Focus mode (`focus_mailbox`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focused: Option<FocusTarget>,
    /// The list's quick filters (`set_list_filter`).
    #[serde(skip_serializing_if = "ListFilter::is_off")]
    pub list_filter: ListFilter,
}

/// The thread list's quick filters (`set_list_filter`, UX-7): a thread shows when it passes
/// every filter that is on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ListFilter {
    /// Only threads with unread mail.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unread: bool,
    /// Only starred threads.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub starred: bool,
    /// Only threads with attachments.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub attachments: bool,
}

impl ListFilter {
    /// Whether no filter is on.
    pub const fn is_off(&self) -> bool {
        !self.unread && !self.starred && !self.attachments
    }
}

/// What focus mode narrows the sidebar to (`focus_mailbox`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FocusTarget {
    /// One mailbox and the folders below it.
    Mailbox(MailboxId),
    /// One account.
    Account(AccountId),
}

impl ViewPrefs {
    /// Whether every preference has its default (nothing to write).
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl ViewState {
    /// The preferences to save.
    pub fn prefs(&self) -> ViewPrefs {
        ViewPrefs {
            sidebar_collapsed: self.sidebar_collapsed,
            collapsed: self.collapsed.clone(),
            focused: self.focused,
            list_filter: self.filter,
        }
    }

    /// Restores saved preferences.
    pub fn apply_prefs(&mut self, prefs: &ViewPrefs) {
        self.sidebar_collapsed = prefs.sidebar_collapsed;
        self.collapsed = prefs.collapsed.clone();
        self.focused = prefs.focused;
        self.filter = prefs.list_filter;
    }
}

impl ViewState {
    /// Drops references to mailboxes and threads that no longer exist. Returns whether anything
    /// changed.
    pub fn prune(
        &mut self,
        mailbox_exists: impl Fn(&MailboxId) -> bool,
        thread_exists: impl Fn(&ThreadId) -> bool,
    ) -> bool {
        let before = self.clone();
        if self.mailbox.is_some_and(|id| !mailbox_exists(&id)) {
            self.mailbox = None;
        }
        self.selected.retain(|id| thread_exists(id));
        self.checked.retain(|id| thread_exists(id));
        if self.thread.is_some_and(|id| !thread_exists(&id)) {
            self.thread = None;
            self.expanded.clear();
            self.plain_text.clear();
        }
        *self != before
    }

    /// Whether `pane` can have the focus: the reader needs an open thread, the composer an open
    /// draft and the sidebar must not be collapsed.
    pub const fn can_focus(&self, pane: Pane) -> bool {
        match pane {
            Pane::Sidebar => !self.sidebar_collapsed,
            Pane::List => true,
            Pane::Reader => self.thread.is_some(),
            Pane::Composer => self.composer.is_some(),
        }
    }

    /// Closes a composer whose draft is gone and moves the focus off a pane that can't have it
    /// (to the composer, the reader or the list, whichever is open first). Returns whether
    /// anything changed.
    pub fn settle(&mut self, draft_exists: impl Fn(&DraftId) -> bool) -> bool {
        let before = self.clone();
        if self.composer.is_some_and(|id| !draft_exists(&id)) {
            self.composer = None;
        }
        if !self.can_focus(self.focus) {
            self.focus = [Pane::Composer, Pane::Reader, Pane::List]
                .into_iter()
                .find(|pane| self.can_focus(*pane))
                .unwrap_or_default();
        }
        *self != before
    }
}

/// The light theme a fresh profile uses.
pub const DEFAULT_LIGHT_THEME: &str = "dail-light";
/// The dark theme a fresh profile uses.
pub const DEFAULT_DARK_THEME: &str = "dail-dark";
/// The high-contrast themes the legacy `theme` values 3 and 4 name.
pub const HIGH_CONTRAST_DARK_THEME: &str = "dail-dark-hc";
/// See [`HIGH_CONTRAST_DARK_THEME`].
pub const HIGH_CONTRAST_LIGHT_THEME: &str = "dail-light-hc";

impl Settings {
    /// Maps the legacy `theme` values onto a mode and a theme name: 3 becomes dark mode with
    /// `dail-dark-hc`, 4 light mode with `dail-light-hc` (ADR 0008). Other values stay.
    pub fn migrate_legacy_theme(&mut self) {
        match self.theme {
            3 => {
                self.theme = 2;
                HIGH_CONTRAST_DARK_THEME.clone_into(&mut self.theme_dark);
            }
            4 => {
                self.theme = 1;
                HIGH_CONTRAST_LIGHT_THEME.clone_into(&mut self.theme_light);
            }
            _ => {}
        }
    }
}

/// User preferences. Missing fields take their defaults (e.g. in a hand-edited `config.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Settings {
    /// Delay before a sent message actually leaves, in milliseconds (undo-send window).
    pub undo_send_ms: u64,
    /// Interval between INBOX polls, in seconds.
    pub poll_secs: u64,
    /// Number of newest messages fetched on the first sync of a mailbox.
    pub initial_window: u64,
    /// Maximum number of entries in the undo history.
    pub history_cap: u64,
    /// GUI theme mode: 0 = follow the system, 1 = light, 2 = dark. The legacy values 3
    /// (high-contrast dark) and 4 (high-contrast light) are mapped onto a mode and a theme name
    /// when read and when set (ADR 0008).
    pub theme: u64,
    /// The GUI theme for the light mode, by name (`dail-light`; `set_theme`).
    pub theme_light: String,
    /// The GUI theme for the dark mode, by name (`dail-dark`; `set_theme`).
    pub theme_dark: String,
    /// Thread list rows: 0 = cozy (two lines, 48 px), 1 = compact (one line, 40 px), 2 = preview
    /// (three lines with the snippet, 72 px).
    pub list_density: u64,
    /// UI language: 0 = follow the system, 1 = English, 2 = French, 3 = Spanish, 4 = Romanian,
    /// 5 = Brazilian Portuguese, 6 = European Portuguese, 7 = Latin, 8 = Italian.
    pub language: u64,
    /// TUI colours: 0 = the terminal's own (default, ADR 0004), 1 = the active theme's roles in
    /// truecolor (UI-16).
    pub tui_colors: u64,
    /// GUI text and widget size in percent.
    pub text_scale: u64,
    /// Desktop notifications while the GUI is in the background: 0 = off, 1 = on.
    pub notifications: u64,
    /// Android: mail checks while the app is not on screen: 0 = only while open, 1 = periodic
    /// (every `background_interval_mins`), 2 = push (IMAP IDLE in a foreground service). Read only
    /// by the Android host (ADR 0009).
    pub background_sync: u64,
    /// Android: minutes between periodic background checks (`background_sync` = 1).
    pub background_interval_mins: u64,
    /// Mark the open conversation read after this many milliseconds (0 = never; UX-5).
    pub mark_read_after_ms: u64,
    /// `open_mailbox` fetches the mailbox when its last fetch is older than this many seconds
    /// (0 = every time; UX-6).
    pub stale_secs: u64,
    /// Seconds between full rounds (every mailbox listed and fetched) of the poll; 0 = off
    /// (only INBOX and the open mailbox are polled; UX-6).
    pub full_sync_secs: u64,
    /// After the open conversation is triaged: 0 = open the next one, 1 = the previous one,
    /// 2 = back to the list (UX-12).
    pub after_triage: u64,
    /// Senders (lower-case addresses) whose messages show their inline images, the `cid:` parts
    /// of the message itself (`show_images_from`). Remote images are never loaded.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub images_from: BTreeSet<String>,
    /// The key bindings the front-ends start from (`set_key_preset`).
    #[serde(skip_serializing_if = "KeyPreset::is_gmail")]
    pub key_preset: KeyPreset,
    /// Key bindings of single commands, by command name, replacing the preset's
    /// (`set_keybinding`). An empty list unbinds the command.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub keys: BTreeMap<String, Vec<String>>,
    /// Folders in the sidebar's *Favourites*, in the order they were pinned (`pin_mailbox`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pinned_mailboxes: Vec<FolderKey>,
    /// Folders hidden from the sidebar's tree (`hide_mailbox`).
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub hidden_mailboxes: BTreeSet<FolderKey>,
    /// Update checks of dail itself (`set_update_policy`, `skip_update_version`; ADR 0011).
    pub updates: crate::update::UpdatePolicy,
    /// The account whose `dail/Settings` folder holds the synced settings
    /// (`set_settings_account`, ADR 0015). `None` or an account that is gone: the first account.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings_account: Option<crate::ids::AccountId>,
}

/// A set of key bindings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum KeyPreset {
    /// Gmail's keys: `j`/`k`, `e` archive, `#` trash, `u` read/unread, `z` undo, …
    #[default]
    Gmail,
    /// Vim-minded: as Gmail, but `u` undoes, `Ctrl+R` redoes, `d d` trashes, `m r` / `m u`
    /// mark read / unread and `F5` or `g r` syncs.
    Vim,
}

impl KeyPreset {
    /// [`KeyPreset::Gmail`].
    pub const fn is_gmail(&self) -> bool {
        matches!(self, Self::Gmail)
    }
}

impl Settings {
    /// Puts back the fields that belong to this device when the profile mirrors a dail server
    /// (ADR 0017): those set by `Client`-placed commands and setting keys (theme, text size,
    /// notifications, TUI colours, Android background checks, key bindings, the update policy).
    /// The rest is the server's: what its engine uses, the shared settings, the image senders,
    /// pinned and hidden folders and the settings account. A `StateDiff` never overwrites the
    /// device's fields. Every field is named, so a new one has to be classified here.
    pub fn keep_device_local(&mut self, device: &Self) {
        let Self {
            undo_send_ms: _,
            poll_secs: _,
            initial_window: _,
            history_cap: _,
            theme,
            theme_light,
            theme_dark,
            list_density: _,
            language: _,
            tui_colors,
            text_scale,
            notifications,
            background_sync,
            background_interval_mins,
            mark_read_after_ms: _,
            stale_secs: _,
            full_sync_secs: _,
            after_triage: _,
            images_from: _,
            key_preset,
            keys,
            pinned_mailboxes: _,
            hidden_mailboxes: _,
            updates,
            settings_account: _,
        } = device;
        self.theme = *theme;
        self.theme_light.clone_from(theme_light);
        self.theme_dark.clone_from(theme_dark);
        self.tui_colors = *tui_colors;
        self.text_scale = *text_scale;
        self.notifications = *notifications;
        self.background_sync = *background_sync;
        self.background_interval_mins = *background_interval_mins;
        self.key_preset = *key_preset;
        self.keys.clone_from(keys);
        self.updates = updates.clone();
    }

    /// Whether messages from `sender` show their inline images (`show_images_from`).
    pub fn shows_images_from(&self, sender: &str) -> bool {
        self.images_from.contains(&sender.trim().to_lowercase())
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            undo_send_ms: 10_000,
            poll_secs: 120,
            initial_window: 500,
            history_cap: 200,
            theme: 0,
            theme_light: DEFAULT_LIGHT_THEME.to_owned(),
            theme_dark: DEFAULT_DARK_THEME.to_owned(),
            list_density: 0,
            language: 0,
            tui_colors: 0,
            text_scale: 100,
            notifications: 1,
            background_sync: 1,
            background_interval_mins: 30,
            mark_read_after_ms: 2_000,
            stale_secs: 60,
            full_sync_secs: 900,
            after_triage: 0,
            images_from: BTreeSet::new(),
            key_preset: KeyPreset::Gmail,
            keys: BTreeMap::new(),
            pinned_mailboxes: Vec::new(),
            hidden_mailboxes: BTreeSet::new(),
            updates: crate::update::UpdatePolicy::default(),
            settings_account: None,
        }
    }
}

impl StatusState {
    /// Puts back the fields that describe this device when the profile mirrors a dail server
    /// (ADR 0017): its own store (`persist_error`, `quarantined`, `compaction`), its own network
    /// (`metered`) and the attachments it saved (`saves`, from the `client_with_blob`
    /// `save_attachments`). The rest is the server's: its keyring, sync, polls, fetches,
    /// searches, discovery, certificate offers, pairing failures and where it listens. A `StateDiff` never overwrites the device's
    /// fields. Every field is named, so a new one has to be classified here.
    pub fn keep_device_local(&mut self, device: &Self) {
        let Self {
            persist_error,
            keyring_error: _,
            sync: _,
            next_poll_ms: _,
            bodies_in_flight: _,
            drafts_saving: _,
            searches: _,
            backfilling: _,
            fetching: _,
            index_searches: _,
            discovery: _,
            compaction,
            saves,
            quarantined,
            metered,
            cert_offers: _,
            serve_error: _,
            serve: _,
            revoked_by,
        } = device;
        self.persist_error.clone_from(persist_error);
        self.compaction.clone_from(compaction);
        self.saves.clone_from(saves);
        self.quarantined.clone_from(quarantined);
        self.metered = *metered;
        self.revoked_by.clone_from(revoked_by);
    }
}

/// Runtime health.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StatusState {
    /// The last failure to persist local state, if it has not been resolved since.
    pub persist_error: Option<String>,
    /// The last failure to store or delete a password in the OS keyring, if it has not been
    /// resolved since.
    pub keyring_error: Option<String>,
    /// The dail server (`host:port`) that revoked this device (ADR 0017): the profile is a plain
    /// one again, its mirrored mail and the credentials kept here are deleted. Until the profile
    /// is linked again or gets an account of its own; not stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_by: Option<String>,
    /// Sync progress and health per account.
    pub sync: IndexMap<AccountId, SyncStatus>,
    /// When the next INBOX poll is due, in Unix milliseconds (`None`: not polling; `sync_now`
    /// starts polling).
    pub next_poll_ms: Option<i64>,
    /// Messages whose body is being downloaded.
    pub bodies_in_flight: BTreeSet<MessageId>,
    /// Drafts being saved to their account's Drafts mailbox.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub drafts_saving: BTreeSet<DraftId>,
    /// Recent server searches, oldest first (at most `MAX_SERVER_SEARCHES`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub searches: Vec<ServerSearch>,
    /// Mailboxes whose older messages are being fetched (history backfill, one batch at a time).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub backfilling: BTreeSet<MailboxId>,
    /// Mailboxes whose new envelopes are being fetched (`FetchEnvelopes` in flight).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub fetching: BTreeSet<MailboxId>,
    /// Recent searches of the local full-text index, oldest first (at most
    /// `MAX_SERVER_SEARCHES`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub index_searches: Vec<IndexSearch>,
    /// The answer to the last `discover_servers`, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery: Option<Discovery>,
    /// The last `compact_store`, if any (since the session started).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction: Option<Compaction>,
    /// Recent `save_attachments`, oldest first, one per message (at most `MAX_SAVES`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub saves: Vec<AttachmentSave>,
    /// Stored drafts, queued operations and approvals that this version could not read. They are
    /// kept aside in the store, never dropped, so a later version can read them (STORE-6).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quarantined: Vec<QuarantinedRow>,
    /// Whether the device's network is metered (`Event::NetworkChanged`, STORE-8): body prefetch
    /// and history backfill wait while it is.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub metered: bool,
    /// Certificates the user may trust for an account (ADR 0016): offered by its servers
    /// (`Event::CertificateOffered`) or forgotten in this session, newest last (at most
    /// `MAX_CERT_OFFERS`). `trust_certificate` takes one from here by fingerprint.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cert_offers: Vec<CertOffer>,
    /// The last failure of the dail server to open a pairing code or revoke a device (ADR
    /// 0017), e.g. because this profile is not running `dail serve`; cleared when a device
    /// pairs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serve_error: Option<String>,
    /// Where this profile's `dail serve` listens, while it runs (`Event::ServeListening`, ADR
    /// 0017, SRV-QR1): the host, port and fingerprint of the *Pair a device…* QR code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serve: Option<crate::link::ServeInfo>,
}

/// A certificate that `trust_certificate` may add to an account (ADR 0016).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CertOffer {
    /// The account.
    pub account: AccountId,
    /// The certificate.
    pub cert: crate::account::TrustedCert,
}

/// A stored row this version could not read, kept aside instead of dropped (STORE-6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct QuarantinedRow {
    /// The table it came from: `drafts`, `outbox` or `approvals`.
    pub table: String,
    /// Its key, the record's ID as a UUID.
    pub key: String,
    /// Why it did not read.
    pub error: String,
}

/// A search of the local full-text index of downloaded bodies (ADR 0005).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct IndexSearch {
    /// The canonical query, lower-cased.
    pub query: String,
    /// Messages whose subject, senders or body contain every word, best first.
    pub hits: Vec<MessageId>,
    /// Why the index could not be searched, if it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// When the answer arrived, in Unix milliseconds.
    pub updated_ms: i64,
}

/// What `discover_servers` found for an address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Discovery {
    /// The address looked up.
    pub email: String,
    /// The servers, or why there are none.
    pub found: Result<DiscoveredServers, String>,
}

/// Servers `discover_servers` found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DiscoveredServers {
    /// IMAP.
    pub imap: crate::account::Endpoint,
    /// SMTP submission.
    pub smtp: crate::account::Endpoint,
    /// Where they were found.
    pub source: String,
}

/// A compaction of the local store (`compact_store`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Compaction {
    /// The runtime is compacting.
    Running {
        /// When it started, in Unix milliseconds.
        started_ms: i64,
    },
    /// It finished.
    Done {
        /// When, in Unix milliseconds.
        at_ms: i64,
        /// Bodies deleted.
        removed_blobs: u64,
        /// Bytes freed by them.
        freed_bytes: u64,
    },
    /// It failed.
    Failed {
        /// When, in Unix milliseconds.
        at_ms: i64,
        /// Diagnostic.
        error: String,
    },
}

/// Saving a message's attachments into a folder (`save_attachments`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AttachmentSave {
    /// The message.
    pub message: MessageId,
    /// The folder.
    pub dir: String,
    /// Where it stands.
    pub state: SaveState,
    /// When it started or finished, in Unix milliseconds.
    pub updated_ms: i64,
}

/// The state of an [`AttachmentSave`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SaveState {
    /// The runtime is writing the files.
    Saving,
    /// Every file was written.
    Saved {
        /// The files, as absolute paths.
        files: Vec<String>,
    },
    /// Writing failed.
    Failed {
        /// The files written before the failure.
        files: Vec<String>,
        /// Diagnostic.
        error: String,
    },
}

/// A search of one account's mailboxes on the server, and the messages it found. Hits stay
/// in the cache; `search` shows them for the same query even if the match was in the body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ServerSearch {
    /// The canonical query, lower-cased.
    pub query: String,
    /// The searched account.
    pub account: AccountId,
    /// Mailbox searches still in flight.
    pub pending: u32,
    /// Cached messages the server found, in the order they were reported.
    pub hits: Vec<MessageId>,
    /// The last mailbox search that failed, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// When the search started or last reported, in Unix milliseconds.
    pub updated_ms: i64,
}

/// Sync progress and health of one account.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SyncStatus {
    /// Sync effects (listings, fetches) in flight. Non-zero means "syncing".
    pub pending: u32,
    /// When the last sync round finished (the moment `pending` dropped to 0), in Unix ms.
    pub last_sync_ms: Option<i64>,
    /// The last sync failure, if it has not been resolved since.
    pub last_error: Option<SyncIssue>,
    /// Push for the INBOX (IMAP IDLE): whether the server is being watched.
    #[serde(default, skip_serializing_if = "WatchState::is_off")]
    pub watch: WatchState,
    /// When the last full round (list every mailbox, fetch each) started, in Unix ms
    /// (`sync_now`, or the poll every `full_sync_secs`; UX-6).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_full_ms: Option<i64>,
    /// Failed sync steps since the last success: the poll backs off,
    /// `min(poll_secs × 2^(failures − 1), 15 min)` after the last failure (UX-6).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub failures: u32,
    /// The last failed folder change (`create_folder`, `rename_folder`, `delete_folder`;
    /// UX-14), until one succeeds. Listings don't clear it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_error: Option<SyncIssue>,
    /// Mailboxes on screen that `sync_now` fetched ahead of its listing (FLOW-9): the round's
    /// `MailboxesListed` does not fetch them again, and clears this. A failed fetch takes its
    /// mailbox out (the round fetches it); a failed step without a mailbox clears it.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub early: BTreeSet<MailboxId>,
}

const fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// Whether an account's INBOX is watched for new mail (IMAP IDLE). Polling continues for
/// accounts that aren't watched.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WatchState {
    /// Not watched (yet): the first INBOX sync starts it.
    #[default]
    Off,
    /// The runtime waits on the server for a change.
    Watching,
    /// The last watch failed; it starts again at `at_ms`.
    Retrying {
        /// When to try again, in Unix milliseconds.
        at_ms: i64,
        /// Why the watch ended.
        error: String,
    },
    /// The server has no IDLE: polling only.
    Unsupported,
}

impl WatchState {
    /// [`WatchState::Off`].
    pub const fn is_off(&self) -> bool {
        matches!(self, Self::Off)
    }
}

impl SyncStatus {
    /// Whether sync effects are in flight.
    pub const fn is_syncing(&self) -> bool {
        self.pending > 0
    }
}

/// A failed sync step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SyncIssue {
    /// Diagnostic from the server or the connection.
    pub error: String,
    /// The mailbox involved, if the step concerned one.
    pub mailbox: Option<MailboxId>,
    /// When the failure was reported, in Unix milliseconds.
    pub at_ms: i64,
}
