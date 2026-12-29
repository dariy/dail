//! `Mobile`: the presenter's UI-local state, and the projection of `AppState` into a [`Frame`].
//!
//! Navigation is the `ViewState`, as in the TUI: the drawer is `focus_pane sidebar`, a thread is
//! `open_thread`, and Back is the `Escape` binding. The window class only chooses panes
//! (`app_front::panes`); it never dispatches a command.

use app_front::i18n;
use app_front::i18n::Key as Text;
use std::collections::{HashMap, HashSet};

use app_core::document::FoldKind;
use app_core::{
    AccountId, Addr, AppState, AttachmentState, Command, CommandName, Draft, DraftId, FolderKey,
    MailboxId, MailboxRole, MessageId, Pane, QuoteStyle, SettingsSection, Thread, ThreadId,
    ThreadSummary, listing,
};
use app_front::body::Bodies;
use app_front::i18n::Lang;
use app_front::keymap::{Action, Chord, Key, KeyState, Press, parse_chord};
use app_front::mailbox::{self, mailbox_name};
use app_front::notice::{self, LastAction};
use app_front::panes::{self, Slot, Width};
use app_front::status::{self, Fix};
use app_front::text::{clean, clean_lines};
use app_front::{a11y, compose, format, palette, updates};

use crate::composer::Buffers;
use crate::event::{External, Field, UiEvent};
use crate::frame::{
    ActionId, ActionSheet, Banner, Bulk, Button, Chip, Choice, Class, Composer, Density, Drawer,
    DrawerAccount, DrawerItem, Fold, Frame, Layout, List, OutgoingFile, PaneKind, QuoteFold,
    Recipients, Row, Snackbar, TopBar,
};
use crate::request::{Purpose, Reply, Request};

mod connect;
mod pull;
mod reader;
pub use reader::preview_text;
mod settings;
mod setup;
mod sheet;
mod table;

/// How long a notice or an undo offer stays in the snackbar.
const NOTICE_MS: i64 = 6_000;

/// The least wait before a tick (`Mobile::next_tick_ms`).
const MIN_TICK_MS: i64 = 50;

/// A minute, in ms.
const MINUTE_MS: i64 = 60_000;

/// Rows sent around the visible ones, before and after.
const MARGIN: usize = 20;

/// Rows the list window holds before the host reports what is visible.
const FIRST_WINDOW: usize = 30;

/// What an action ID does.
#[derive(Debug, Clone, PartialEq)]
enum Act {
    /// Submit this command.
    Run(Command),
    /// Submit these commands in order (open a mailbox, then close the modal drawer).
    Many(Vec<Command>),
    /// What Back does.
    Back,
    /// Start a new message from the current account (`create_draft`, then the composer).
    Compose,
    /// Open the About screen.
    About,
    /// Open this page of the About screen (an index into `theme::licences`).
    AboutPage(usize),
    /// Maximize the message pane, or restore the panes (MISC-14).
    Maximize,
    /// Reload the open message (MISC-57): fetch its missing and failed bodies again (`open_thread`),
    /// read them again and sync its account.
    Reload(AccountId),
    /// Add a suggested contact to a recipient field of this draft, while the composer has it.
    Suggest(DraftId, Field, Addr),
    /// `remove_attachment` of this file, at this index: only while the draft still has it there
    /// (another channel may have removed one before it, and an index names another file then).
    RemoveFile {
        draft: DraftId,
        index: u32,
        path: String,
    },
    /// `undo` of the step this snackbar offered (`Mobile::undo_offer`): only while it is still
    /// the latest, or the offer would undo a later step.
    Undo(u64),
    /// `close_thread` of this thread, while it is the open one.
    CloseThread(ThreadId),
    /// Expand or fold the composer's quote.
    ToggleQuote,
    /// Ask the host for files to attach to a draft.
    Pick(DraftId),
    /// Choose a row of the palette.
    Choose(palette::Target),
    /// Leave the palette's step, else close it.
    PaletteBack,
    /// Open the palette at this command's step (a key binding's *Change…*).
    Flow(CommandName),
    /// An action of `app_front::actions` (PAR-1): its command, or its palette step.
    Action(app_front::actions::Run),
    /// Open or fold a message's quote or signature.
    Fold(MessageId, FoldKind),
    /// Show a link's full target (the link sheet).
    Link(String),
    /// Open the link of the sheet.
    OpenLink(String),
    /// Copy the link of the sheet.
    CopyLink(String),
    /// Show a message's attachment in the app.
    Preview(MessageId, usize),
    /// Save attachments of the body with this blob.
    Save(Option<String>, Vec<crate::event::SaveFile>),
    /// A button of the account setup.
    Setup(setup::SetupAct),
    /// A button of *Connect to a dail server*, drawn at the flow's stage (`connect::tag`).
    Connect(connect::ConnectAct, u8),
    /// Open the password form of an account.
    Reenter(AccountId),
    /// Open *Edit servers* of an account (PAR-5).
    Servers(AccountId),
    /// Open *Sending addresses* of an account (PAR-6).
    Addresses(AccountId),
    /// Ask to confirm removing an account (the palette's confirmation step).
    RemoveAccount(AccountId),
    /// Open a screen of the system's settings.
    System(crate::event::SystemScreen),
    /// Switch a query's result between its view and its raw JSON (MISC-22).
    RawResult,
    /// A row of a query's result: close the result and run its command.
    FromResult(Command),
    /// *Add a rule…* of the Rules settings: the palette's steps (SET-5).
    AddRule,
    /// *Edit…* of a sorting rule: the palette's steps (SET-5).
    EditRule(app_core::RuleId),
    /// A long press on a folder in the drawer: open its actions (TCH-4).
    Menu(MailboxId),
    /// An entry of the open action sheet: close the sheet, then run it (its command, or its
    /// palette step); `true` when a modal drawer closes first.
    FromMenu(app_front::actions::Run, bool),
    /// Dismiss the action sheet.
    CloseMenu,
}

/// How many frames' actions are kept: the current one's and the three before it. An action
/// still on screen keeps its ID (FLOW-6); one that left it works while a kept frame showed it,
/// for a tap on a frame the host drew before the action left.
const KEPT_FRAMES: usize = 4;

/// The window, as the host last configured it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Window {
    width_dp: u32,
    height_dp: u32,
}

/// The thread list's rows, kept until the state's revision changes (`listing` is O(n)).
#[derive(Debug, Default)]
struct RowCache {
    revision: Option<u64>,
    ids: Vec<ThreadId>,
}

impl RowCache {
    fn get(&mut self, state: &AppState) -> &[ThreadId] {
        let revision = state.revision.get();
        if self.revision != Some(revision) {
            self.ids = listing::visible_threads(state);
            self.revision = Some(revision);
        }
        &self.ids
    }
}

/// What a thread's list row says of it, cleaned: its senders, its subject and its newest date.
/// A neighbour's peek in the reader says the same (MISC-18).
struct RowText {
    sender: String,
    subject: String,
    date: String,
}

impl RowText {
    fn of(summary: &ThreadSummary, thread: &Thread, now: i64, zone: format::Zone) -> Self {
        let sender = format::names(&summary.senders);
        Self {
            sender: if sender.is_empty() {
                i18n::s(Text::NoSender).to_owned()
            } else {
                clean(&sender)
            },
            subject: match thread.subject.trim() {
                "" => i18n::s(Text::NoSubject).to_owned(),
                s => clean(s),
            },
            date: format::short_date(thread.last_date_ms, now, zone),
        }
    }
}

/// The panes of a frame (`Mobile::panes`).
struct Panes {
    kinds: Vec<PaneKind>,
    /// The open message as a page over the list (compact windows, MISC-18).
    page: Option<PaneKind>,
    /// The drawer is modal, over the other panes.
    modal: bool,
    rail: bool,
    side: bool,
    /// Something is beside the message to hide (MISC-14).
    crowded: bool,
    maximized: bool,
}

/// UI-local state that is not part of `AppState`.
pub struct Mobile {
    clock: fn() -> i64,
    /// The clock's time for the frame being built, read once at its start (`Mobile::frame`).
    frame_now: Option<i64>,
    /// The local time zone of the dates shown (MISC-46); the host passes the system's in.
    zone: format::Zone,
    lang: Lang,
    /// The device's language, for the `language` setting's "system".
    system_lang: Lang,
    window: Window,
    visible: bool,
    /// The first visible row and how many are visible (`scrolled`).
    scrolled: (usize, usize),
    rows: RowCache,
    /// The action IDs of the last [`KEPT_FRAMES`] frames (FLOW-6).
    actions: table::Table,
    /// The steps the newest frame shows, for the actions that hang on them.
    steps: table::Steps,
    revision: u64,
    bodies: Bodies,
    keys: KeyState,
    last: LastAction,
    /// A message for the snackbar, until the given time (Unix ms).
    notice: Option<(String, i64)>,
    /// Until when the snackbar offers to undo the latest action.
    undo_until: i64,
    /// The number of the latest step the snackbar can undo: counts the user's undoable
    /// receipts, so an Undo drawn for one step never undoes a later one (`Act::Undo`).
    undo_offer: u64,
    /// The draft a `remove_attachment` was asked for, until its answer (`Act::RemoveFile`).
    removing: Option<DraftId>,
    /// The draft whose send this presenter scheduled, while it can be cancelled.
    sending: Option<DraftId>,
    externals: Vec<External>,
    /// The presenter asked for the in-app scanner (`External::ScanQr`) and no answer came yet.
    scanning: bool,
    /// The system's dark mode (`configure`).
    dark: bool,
    /// A hardware keyboard is attached (`configure`): places the settings' Keyboard (TCH-6).
    keyboard: bool,
    /// The theme the host has, by slug.
    theme_sent: Option<String>,
    /// Whether the About screen is open.
    about: bool,
    /// The open page of the About screen, if one is.
    about_page: Option<usize>,
    /// Panes a pinch took away from the reader (MISC-6): 0 none, 1 the sidebar, 2 the list too.
    /// Kept across threads.
    pane_step: u8,
    /// The composer's typed text.
    compose: Buffers,
    /// The drafts whose scheduled or leaving send the host was told about (`sending`).
    kept: Vec<DraftId>,
    /// The background schedule last told to the host (`External::Schedule`).
    schedule: Option<(u64, u64)>,
    /// The send errors already told in the snackbar, by draft.
    told: Vec<(DraftId, String)>,
    /// The palette's query and step.
    palette: palette::Palette,
    /// The version of the palette's query field; changes when the presenter replaces it.
    palette_version: u64,
    /// Whether the palette was open at the last look (to forget its step once closed).
    palette_open: bool,
    /// A query's result, until Back.
    result: Option<sheet::Result>,
    /// The folds (quotes, signatures) the user opened, per message.
    folds: HashSet<(MessageId, FoldKind)>,
    /// The tapped link, while its sheet is open.
    link: Option<String>,
    /// The folder whose actions are open in the action sheet (TCH-4).
    menu: Option<MailboxId>,
    /// The attachment shown in the app, by message and part.
    preview: Option<(MessageId, usize)>,
    /// The account setup, while open.
    setup: Option<setup::Setup>,
    /// *Connect to a dail server*, while open (over the setup, if that is open too).
    connect: Option<connect::Connect>,
    /// Whether the setup was opened on its own for a profile without accounts (once).
    offered: bool,
    /// Mark as read after a delay (UX-5, MISC-47): the desktop's timer, counted while visible.
    autoread: app_front::autoread::AutoRead,
    /// The user's pull, while its spinner turns (FLOW-8).
    pull: Option<pull::Pull>,
    /// The expanded messages of the open thread whose body is not drawn yet, and their moments
    /// (FLOW-16).
    loading: HashMap<MessageId, reader::Loading>,
    /// The keys of the bodies on screen, and whether the app holds their blocks (FLOW-15).
    sent: reader::Sent,
}

impl Default for Mobile {
    fn default() -> Self {
        Self::with_clock(system_now_ms)
    }
}

impl std::fmt::Debug for Mobile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mobile")
            .field("revision", &self.revision)
            .finish_non_exhaustive()
    }
}

fn system_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// The icon of a mailbox in the drawer.
const fn mailbox_icon(role: Option<MailboxRole>) -> &'static str {
    match role {
        Some(MailboxRole::Inbox) => "inbox",
        Some(MailboxRole::Sent) => "send",
        Some(MailboxRole::Drafts) => "draft",
        Some(MailboxRole::Trash) => "delete",
        Some(MailboxRole::Archive) => "archive",
        Some(MailboxRole::Junk) => "report",
        Some(MailboxRole::All) => "all_inbox",
        Some(MailboxRole::Flagged) => "star",
        None => "folder",
    }
}

impl Mobile {
    /// A presenter that reads the time from `clock` (Unix ms) instead of the system clock.
    pub fn with_clock(clock: fn() -> i64) -> Self {
        Self {
            clock,
            frame_now: None,
            zone: format::utc,
            lang: Lang::default(),
            system_lang: Lang::default(),
            window: Window {
                width_dp: 360,
                height_dp: 800,
            },
            visible: true,
            scrolled: (0, FIRST_WINDOW),
            rows: RowCache::default(),
            actions: table::Table::default(),
            steps: table::Steps::default(),
            revision: 0,
            bodies: Bodies::rich(),
            keys: KeyState::default(),
            last: LastAction::default(),
            notice: None,
            undo_until: 0,
            undo_offer: 0,
            removing: None,
            sending: None,
            externals: Vec::new(),
            scanning: false,
            dark: false,
            keyboard: false,
            theme_sent: None,
            about: false,
            about_page: None,
            pane_step: 0,
            compose: Buffers::default(),
            told: Vec::new(),
            kept: Vec::new(),
            schedule: None,
            palette: palette::Palette::default(),
            palette_version: 1,
            palette_open: false,
            result: None,
            folds: HashSet::new(),
            link: None,
            menu: None,
            preview: None,
            setup: None,
            connect: None,
            offered: false,
            autoread: app_front::autoread::AutoRead::default(),
            pull: None,
            loading: HashMap::new(),
            sent: reader::Sent::new(clock()),
        }
    }

    /// Shows dates in the local time of `zone` instead of UTC (MISC-46). This crate reads no time
    /// zone: the host passes the system's in.
    #[must_use]
    pub fn with_zone(mut self, zone: format::Zone) -> Self {
        self.zone = zone;
        self
    }

    /// The time zone of the dates shown.
    pub fn zone(&self) -> format::Zone {
        self.zone
    }

    /// The time the presenter shows (Unix ms).
    pub fn now_ms(&self) -> i64 {
        self.frame_now.unwrap_or_else(self.clock)
    }

    /// The window class of the last `configure`.
    pub const fn class(&self) -> Class {
        Class::of(self.window.width_dp)
    }

    /// Whether the app is on screen (the last `visible`).
    pub const fn visible(&self) -> bool {
        self.visible
    }

    /// The requests the state calls for without an event (bodies for the open thread). The
    /// host calls this before each frame.
    pub fn refresh(&mut self, state: &AppState) -> Vec<Request> {
        self.bodies
            .refresh(state)
            .map(|(thread, cmd)| Request {
                purpose: Purpose::Bodies(thread),
                cmd,
            })
            .into_iter()
            .chain(self.autoread(state))
            .collect()
    }

    /// Mark as read after a delay (UX-5, MISC-47): the open thread's unread expanded messages
    /// get one `mark_read` from the user once it has been open `mark_read_after_ms` while the
    /// app is visible and the message on screen. Polled before each frame, on every tick and
    /// on `visible`.
    fn autoread(&mut self, state: &AppState) -> Option<Request> {
        let now = self.now_ms();
        let focused = self.visible && self.reader_on_screen(state);
        match self.autoread.poll(state, now, focused) {
            app_front::autoread::Poll::Fire(cmd) => Some(Request::user(cmd)),
            app_front::autoread::Poll::Wait(_) | app_front::autoread::Poll::Idle => None,
        }
    }

    /// Shows `text` in the snackbar for a while: something the host did on its own failed
    /// (a picked file that could not be copied).
    pub fn notify(&mut self, text: &str) {
        self.notice = Some((clean(&i18n::message(text)), self.now_ms() + NOTICE_MS));
    }

    /// What only the host can do, asked for since the last call.
    pub fn externals(&mut self) -> Vec<External> {
        std::mem::take(&mut self.externals)
    }

    /// Turns one event into what to submit.
    pub fn event(&mut self, event: UiEvent, state: &AppState) -> Vec<Request> {
        self.compose.sync(state);
        self.palette_sync(state);
        let acts = matches!(
            event,
            UiEvent::Tap { .. }
                | UiEvent::LongPress { .. }
                | UiEvent::Swipe { .. }
                | UiEvent::Back
                | UiEvent::Refresh
                | UiEvent::Notification { .. }
                | UiEvent::Key { .. }
                | UiEvent::KeyDown { .. }
        );
        // Typed text goes back before any command, so the command sees it.
        let flushed: Vec<Request> = if acts {
            self.compose.flush(state).into_iter().collect()
        } else {
            Vec::new()
        };
        let mut out = self.handle(event, state);
        // Settings opened without a section (the palette, a key) start at their root (TCH-6).
        if state.view.settings.is_none() {
            for request in &mut out {
                if request.cmd == (Command::OpenSettings { section: None }) {
                    request.cmd = Command::OpenSettings {
                        section: Some(SettingsSection::Index),
                    };
                }
            }
        }
        if !flushed.is_empty() {
            out.splice(0..0, flushed);
        }
        // The user's `mark_unread` disarms the timer until another thread opens.
        for request in &out {
            self.autoread.note(&request.cmd);
        }
        out
    }

    fn handle(&mut self, event: UiEvent, state: &AppState) -> Vec<Request> {
        let now = self.now_ms();
        match event {
            UiEvent::Configure {
                width_dp,
                height_dp,
                dark,
                locale,
                keyboard,
                ..
            } => {
                self.dark = dark;
                self.keyboard = keyboard;
                self.window = Window {
                    width_dp,
                    height_dp,
                };
                self.system_lang = Lang::from_tag(locale.as_deref());

                Vec::new()
            }
            UiEvent::Visible { visible } => {
                // Bring the timer up to now under the old focus first, so time spent in the
                // background never counts (MISC-47). It may fire for the time just before.
                let read = self.autoread(state);
                self.visible = visible;
                read.into_iter().collect()
            }
            UiEvent::Tap { action } => self.act(action, state),
            UiEvent::LongPress { action } | UiEvent::Swipe { action } => {
                let menu = self.menu;
                let out = self.act(action, state);
                if !out.is_empty() || (self.menu.is_some() && self.menu != menu) {
                    self.externals.push(External::Haptic);
                }
                out
            }
            UiEvent::Pinch { zoom_in } => {
                self.pane_step = if zoom_in {
                    (self.pane_step + 1).min(2)
                } else {
                    self.pane_step.saturating_sub(1)
                };
                Vec::new()
            }
            UiEvent::Scrolled { first, count } => {
                self.scrolled = (first, count);
                Vec::new()
            }
            UiEvent::Back => self.back(state),
            UiEvent::Refresh => {
                self.pull = Some(pull::Pull::new(pull::On::List, now));
                vec![Request::user(Command::SyncNow { account: None })]
            }
            UiEvent::Notification { act } => {
                act.commands(state).into_iter().map(Request::user).collect()
            }
            // The host ingests it as an event (STORE-8); nothing to draw.
            UiEvent::Network { .. } => Vec::new(),
            // A network that comes back acts like a pull (FLOW-9): the open thread's missing and
            // failed bodies, then every account's sync, which fetches the open mailbox first. The
            // spinner does not turn: it answers only the user's own pull (FLOW-8).
            UiEvent::Online => {
                if self.visible && !state.accounts.is_empty() {
                    let open = state
                        .view
                        .thread
                        .filter(|thread| state.threads.contains_key(thread))
                        .map(|id| Request::user(Command::OpenThread { id }));
                    open.into_iter()
                        .chain([Request::user(Command::SyncNow { account: None })])
                        .collect()
                } else {
                    Vec::new()
                }
            }
            UiEvent::Key { chord } => match parse_chord(&chord) {
                Some(chord) => self.press(chord, state),
                None => Vec::new(),
            },
            UiEvent::KeyDown {
                code,
                unicode,
                ctrl,
                shift,
                alt,
                meta,
            } => {
                let key = crate::keys::AndroidKey {
                    code,
                    unicode,
                    ctrl,
                    shift,
                    alt,
                    meta,
                };
                match crate::keys::chord_of(key) {
                    Some(chord) => self.press(chord, state),
                    None => Vec::new(),
                }
            }
            UiEvent::Text {
                field: Field::Query,
                text,
            } => {
                self.palette_query(text);
                Vec::new()
            }
            UiEvent::Text {
                field:
                    field @ (Field::Email
                    | Field::Name
                    | Field::Imap
                    | Field::Smtp
                    | Field::Password
                    | Field::Signature),
                text,
            } => {
                if let Some(setup) = self.setup.as_mut() {
                    setup.text(field, text);
                }
                Vec::new()
            }
            UiEvent::Text {
                field: field @ (Field::Server | Field::Code),
                text,
            } => {
                if let Some(connect) = self.connect.as_mut() {
                    connect.text(field, text);
                }
                Vec::new()
            }
            UiEvent::Blur {
                field:
                    Field::Email
                    | Field::Name
                    | Field::Imap
                    | Field::Smtp
                    | Field::Password
                    | Field::Server
                    | Field::Code
                    | Field::Signature,
            } => Vec::new(),
            UiEvent::PairLink { uri } => self.pair_link(&uri, state),
            UiEvent::Scanned { text } => self.scanned(&text, state),
            UiEvent::ScanCancelled => {
                self.scanning = false;
                Vec::new()
            }
            UiEvent::ScanFailed { reason } => {
                self.scan_failed(reason);
                Vec::new()
            }
            UiEvent::Text { field, text } => self.compose.text(field, text, state, now),
            UiEvent::Blur { field } => self.compose.blur(field, state),
            UiEvent::MissingBodies => {
                self.sent.resend();
                Vec::new()
            }
            UiEvent::Tick => self
                .compose
                .idle(state, now)
                .into_iter()
                .chain(self.autoread(state))
                .collect(),
            UiEvent::Share {
                mailto,
                to,
                subject,
                text,
                files,
            } => self.share(state, mailto.as_deref(), &to, subject, text, files),
        }
    }

    /// Takes the results of earlier requests; returns what they lead to (a new draft opens in
    /// the composer, as in the GUI).
    pub fn replies(&mut self, replies: Vec<Reply>, _state: &AppState) -> Vec<Request> {
        let mut out = Vec::new();
        let now = self.now_ms();
        for mut reply in replies {
            if reply.name == CommandName::RemoveAttachment {
                self.removing = None;
            }
            if matches!(reply.purpose, Purpose::Shared(_))
                && let Purpose::Shared(files) = std::mem::replace(&mut reply.purpose, Purpose::User)
            {
                let draft = reply
                    .result
                    .as_ref()
                    .ok()
                    .and_then(|r| r.as_ref().ok())
                    .and_then(|r| serde_json::from_value(r.data["id"].clone()).ok());
                if let Some(draft) = draft
                    && !files.is_empty()
                {
                    self.externals
                        .push(External::ImportFiles { draft, uris: files });
                }
            }
            match reply.purpose {
                Purpose::Connect => {
                    if let Some(connect) = self.connect.as_mut() {
                        connect.accept(&reply, now);
                    }
                }
                Purpose::Setup => {
                    if let Some(next) = self.setup.as_mut().and_then(|s| s.accept(&reply)) {
                        out.push(next);
                    }
                }
                Purpose::Bodies(thread) => {
                    let receipt = reply.result.as_ref().ok().and_then(|r| r.as_ref().ok());
                    self.bodies.accept(thread, receipt);
                }
                // A share's draft is a user action once its files are handed on.
                Purpose::User | Purpose::Shared(_) => match &reply.result {
                    Ok(Ok(receipt)) => {
                        let before = self.last.label().map(str::to_owned);
                        if let Some(draft) = self.last.observe(receipt) {
                            self.sending = Some(draft);
                        }

                        if self.last.label().is_some() && self.last.label() != before.as_deref() {
                            self.undo_until = now + NOTICE_MS;
                        }
                        // A new step to undo: the snackbar's Undo names it (`Act::Undo`).
                        if receipt.undo_label.is_some() && self.last.label().is_some() {
                            self.undo_offer += 1;
                        }
                        if let Some(result) = sheet::Result::of(reply.name, receipt) {
                            self.result = Some(result);
                        }
                        if let Some(id) =
                            app_front::compose::draft_to_open(reply.name, &receipt.data)
                        {
                            out.push(Request::user(Command::OpenComposer { id }));
                        }
                    }
                    Ok(Err(err)) => {
                        let text = notice::rejection(app_front::i18n::title(reply.name), err);
                        self.notice = Some((text, now + NOTICE_MS));
                    }
                    Err(err) => self.notice = Some((format!("dail: {err}"), now + NOTICE_MS)),
                },
            }
        }
        out
    }

    /// When the screen next changes with the clock alone (FLOW-7), in ms from now (at least
    /// [`MIN_TICK_MS`], so a due time that has passed does not spin), or `None` when nothing on it
    /// does. A change of state comes with a frame of its own; only time is counted here:
    ///
    /// - a scheduled send's countdown (`Sending in 7 s`), at its next second;
    /// - the snackbar's notice or undo offer, at its end;
    /// - typed text written back once typing pauses (`Buffers::idle_at`);
    /// - *Connect to a dail server*'s grace before an unchanged error counts as the failure;
    /// - the mark-as-read timer of the open message (none once it fired, or while hidden);
    /// - the top bar's `synced 2m ago · next in 45s`, when its age or countdown moves on;
    /// - the list's dates (`09:41`, `Nov 14`, the date groups), at local midnight;
    /// - the pull's spinner, at its cap (`pull::CAP_MS`) if what it waits for has not come;
    /// - an open message's missing body (FLOW-16): *Loading…* at 300 ms, and its end 400 ms
    ///   after it showed;
    /// - the fallback, the next minute of the clock, for ages with no due time of their own:
    ///   the settings (the synced settings' and the devices' ages, the Appearance preview's
    ///   times) and a query's result.
    pub fn next_tick_ms(&self, state: &AppState) -> Option<u64> {
        let now = self.now_ms();
        let future = |at: &i64| *at > now;
        let sends = state
            .drafts
            .values()
            .filter(|d| !d.sending)
            .filter_map(|d| d.send_at)
            .filter(future)
            // `compose::seconds_left` rounds up: it moves on at each whole second before the send.
            .map(|at| at - (at - now - 1) / 1000 * 1000);
        let notice = self.notice.as_ref().map(|(_, until)| *until).filter(future);
        let undo = Some(self.undo_until).filter(future);
        let typing = self.compose.idle_at(state);
        let connect = self
            .connect
            .as_ref()
            .and_then(connect::Connect::grace_ends)
            .filter(future);
        let focused = self.visible && self.reader_on_screen(state);
        let autoread = match self.autoread.clone().poll(state, now, focused) {
            app_front::autoread::Poll::Wait(ms) => {
                Some(now.saturating_add(i64::try_from(ms).unwrap_or(i64::MAX)))
            }
            app_front::autoread::Poll::Fire(_) => Some(now),
            app_front::autoread::Poll::Idle => None,
        };
        let accounts = !state.accounts.is_empty();
        let synced = accounts
            .then(|| status::sync_text_changes_at(state, now))
            .flatten();
        let dates = accounts.then(|| format::next_local_midnight(now, self.zone));
        let fallback = (state.view.settings.is_some() || self.result.is_some())
            .then(|| (now.div_euclid(MINUTE_MS) + 1).saturating_mul(MINUTE_MS));
        let pull = self.pull.as_ref().map(pull::Pull::ends_at).filter(future);
        let loading = self
            .loading
            .values()
            .map(reader::Loading::changes_at)
            .filter(future);
        let due = sends
            .chain(loading)
            .chain(
                [
                    notice, undo, typing, connect, autoread, synced, dates, fallback, pull,
                ]
                .into_iter()
                .flatten(),
            )
            .min()?;
        u64::try_from(due.saturating_sub(now).max(MIN_TICK_MS)).ok()
    }

    fn act(&mut self, action: ActionId, state: &AppState) -> Vec<Request> {
        let Some((act, scope)) = self.actions.get(action) else {
            return Vec::new();
        };
        // An earlier frame's action runs if it names what it acts on. A step of the palette or of
        // the setup means something else once the step has changed: it runs only while the
        // newest frame shows the step it was given in.
        if scope != self.steps.scope(act) {
            return Vec::new();
        }
        let act = act.clone();
        // About is over everything: a command from elsewhere (a mailbox in the drawer) moves on
        // from it, or the panes would change unseen beneath it (MISC-12).
        if matches!(
            act,
            Act::Run(_)
                | Act::Many(_)
                | Act::RemoveFile { .. }
                | Act::Undo(_)
                | Act::CloseThread(_)
        ) {
            self.about = false;
            self.about_page = None;
        }
        match act {
            Act::Run(cmd) => vec![Request::user(cmd)],
            Act::RawResult => {
                if let Some(result) = &mut self.result {
                    result.raw = !result.raw;
                }
                Vec::new()
            }
            Act::FromResult(cmd) => {
                self.result = None;
                vec![Request::user(cmd)]
            }
            Act::Many(cmds) => cmds.into_iter().map(Request::user).collect(),
            Act::Back => self.back(state),
            Act::Reload(account) => {
                self.bodies.reload();
                // `open_thread` fetches its missing and failed bodies again, in flight in the
                // state (`bodies_in_flight`) until each ends: what the pull's spinner waits for.
                let open = state.view.thread.map(|thread| {
                    self.pull = Some(pull::Pull::new(pull::On::Reader(thread), self.now_ms()));
                    Request::user(Command::OpenThread { id: thread })
                });
                open.into_iter()
                    .chain([Request::user(Command::SyncNow {
                        account: Some(account),
                    })])
                    .collect()
            }
            Act::Maximize => {
                // The largest pinch step (MISC-6), or back to none; it stays across threads.
                self.pane_step = if self.pane_step >= 2 { 0 } else { 2 };
                Vec::new()
            }
            Act::About => {
                self.about = true;
                self.about_page = None;
                Vec::new()
            }
            Act::AboutPage(at) => {
                self.about_page = Some(at);
                Vec::new()
            }
            Act::Suggest(draft, field, addr) => {
                if self.compose.draft(state).map(|d| d.id) != Some(draft) {
                    return Vec::new();
                }
                self.compose.suggest(field, addr, state)
            }
            Act::RemoveFile { draft, index, path } => {
                let here = state
                    .drafts
                    .get(&draft)
                    .and_then(|d| d.attachments.get(usize::try_from(index).ok()?))
                    .is_some_and(|file| file.path == path);
                // A second tap before the first one's answer would see the old list.
                if !here || self.removing == Some(draft) {
                    return Vec::new();
                }
                self.removing = Some(draft);
                vec![Request::user(Command::RemoveAttachment { draft, index })]
            }
            Act::Undo(offer) => {
                if offer != self.undo_offer {
                    return Vec::new();
                }
                // Once: a second tap would undo the step before. The snackbar hides at once too
                // (a frame drawn before the answer would offer the step before), until the next
                // undoable step offers again.
                self.undo_offer += 1;
                self.undo_until = 0;
                vec![Request::user(Command::Undo {})]
            }
            Act::CloseThread(thread) => {
                if state.view.thread != Some(thread) {
                    return Vec::new();
                }
                vec![Request::user(Command::CloseThread {})]
            }
            Act::ToggleQuote => {
                self.compose.quote_open = !self.compose.quote_open;
                Vec::new()
            }
            Act::Choose(target) => self.palette_choose(target, state),
            Act::PaletteBack => self.palette_back(),
            Act::Flow(name) => self.palette_flow(name, state),
            Act::Action(run) => self.ask(run.flow(state), state),
            Act::Fold(message, kind) => {
                self.toggle_fold(message, kind);
                Vec::new()
            }
            Act::Link(url) => {
                self.link = Some(url);
                Vec::new()
            }
            Act::OpenLink(url) => self.open_link(&url, state),
            Act::CopyLink(url) => {
                self.copy_link(url);
                Vec::new()
            }
            Act::Preview(message, part) => {
                self.preview = Some((message, part));
                Vec::new()
            }
            Act::Save(blob, files) => {
                self.save(blob, files);
                Vec::new()
            }
            Act::Setup(act) => self.setup_act(act, state),
            Act::Connect(act, at) => self.connect_act(act, at, state),
            Act::Reenter(account) => {
                self.open_reenter(state, account);
                Vec::new()
            }
            Act::Servers(account) => {
                self.open_servers(state, account);
                Vec::new()
            }
            Act::Addresses(account) => {
                self.open_addresses(state, account);
                Vec::new()
            }
            Act::RemoveAccount(account) => self.ask(palette::remove_account(state, account), state),
            Act::AddRule => self.ask(palette::new_rule(), state),
            Act::EditRule(id) => self.ask(palette::edit_rule(state, id), state),
            Act::Menu(id) => {
                self.menu = Some(id);
                Vec::new()
            }
            Act::CloseMenu => {
                self.menu = None;
                Vec::new()
            }
            Act::FromMenu(run, close_drawer) => {
                self.menu = None;
                let mut out = Vec::new();
                // The modal drawer closes first, so what the entry leads to (the palette's
                // step, the focused list) is on screen.
                if close_drawer {
                    out.push(Request::user(Command::FocusPane { pane: Pane::List }));
                }
                out.extend(self.ask(run.flow(state), state));
                out
            }
            Act::System(screen) => {
                self.system(screen);
                Vec::new()
            }
            Act::Pick(draft) => {
                self.externals.push(External::PickFiles { draft });
                Vec::new()
            }
            Act::Compose => palette::current_account(state)
                .map(|account| {
                    Request::user(Command::CreateDraft {
                        account,
                        to: Vec::new(),
                        cc: Vec::new(),
                        bcc: Vec::new(),
                        subject: String::new(),
                        body: String::new(),
                    })
                })
                .into_iter()
                .collect(),
        }
    }

    /// A new draft from a share or a `mailto:` link; the files follow once it exists.
    fn share(
        &mut self,
        state: &AppState,
        mailto: Option<&str>,
        to: &[String],
        subject: Option<String>,
        text: Option<String>,
        files: Vec<String>,
    ) -> Vec<Request> {
        let Some(account) = palette::current_account(state) else {
            self.notify(i18n::s(Text::AddAnAccountInDailBeforeSharing));
            return Vec::new();
        };
        let mut fields = mailto
            .and_then(app_front::mailto::parse)
            .unwrap_or_default();
        for addr in to.iter().filter_map(|a| compose::parse_addr(a)) {
            if !fields
                .to
                .iter()
                .any(|a| a.email.eq_ignore_ascii_case(&addr.email))
            {
                fields.to.push(addr);
            }
        }
        if let Some(subject) = subject.filter(|s| !s.trim().is_empty()) {
            fields.subject = subject;
        }
        if let Some(text) = text.filter(|t| !t.trim().is_empty()) {
            fields.body = if fields.body.is_empty() {
                text
            } else {
                format!("{}\n\n{text}", fields.body)
            };
        }
        let total = files.len();
        let files: Vec<String> = files.into_iter().filter(|u| shareable(u)).collect();
        if files.len() < total {
            let refused = total - files.len();
            self.notify(&i18n::f(
                if refused == 1 {
                    Text::SharedRefusedOne
                } else {
                    Text::SharedRefused
                },
                &[("n", &refused.to_string())],
            ));
        }
        vec![Request {
            purpose: Purpose::Shared(files),
            cmd: Command::CreateDraft {
                account,
                to: fields.to,
                cc: fields.cc,
                bcc: fields.bcc,
                subject: fields.subject,
                body: fields.body,
            },
        }]
    }

    fn press(&mut self, chord: Chord, state: &AppState) -> Vec<Request> {
        let now = self.now_ms();
        let typing = state.view.composer.is_some() && state.view.focus == Pane::Composer;
        match self.keys.press(chord, typing, state, now) {
            // Escape inside a section of a compact window's settings goes to their root, as Back
            // does (TCH-6).
            Press::Done(Action::Run(Command::CloseSettings {}))
                if self.settings_back(state).is_some() =>
            {
                self.settings_back(state)
                    .into_iter()
                    .map(Request::user)
                    .collect()
            }
            Press::Done(Action::Run(cmd)) => vec![Request::user(cmd)],
            Press::Done(Action::Ask(step)) => self.ask(palette::Flow::Ask(step), state),
            Press::Done(Action::Wizard) => self.ask(palette::Flow::Wizard, state),
            Press::Done(Action::Password(id)) => self.ask(palette::Flow::Password(id), state),
            Press::Done(Action::DeviceLogin(id)) => self.ask(palette::Flow::DeviceLogin(id), state),
            Press::Pending | Press::Unbound => Vec::new(),
        }
    }

    /// What Back submits: the `Escape` binding (close the composer, the thread, the search, …),
    /// else uncheck the checked threads, else from the drawer of a one-pane window back to the list.
    fn back(&mut self, state: &AppState) -> Vec<Request> {
        if self.about {
            // From a page back to the list, from the list out of About.
            if self.about_page.take().is_none() {
                self.about = false;
            }
            return Vec::new();
        }
        if self.connect.is_some() {
            return self.connect_back(state);
        }
        if let Some(setup) = self.setup.as_mut() {
            if !setup.back() {
                self.setup = None;
            }
            return Vec::new();
        }
        if self.result.take().is_some()
            || self.menu.take().is_some()
            || self.link.take().is_some()
            || self.preview.take().is_some()
        {
            return Vec::new();
        }
        if state.view.palette_open {
            return self.palette_back();
        }
        // A modal drawer closes before what it covers.
        if self.drawer_back(state) {
            return vec![Request::user(Command::FocusPane { pane: Pane::List })];
        }
        // Inside a section of a compact window, back to the settings root (TCH-6).
        if let Some(cmd) = self.settings_back(state) {
            return vec![Request::user(cmd)];
        }
        if let Some(cmd) = self.escape(state) {
            return vec![Request::user(cmd)];
        }
        if !state.view.checked.is_empty() {
            return vec![Request::user(Command::UncheckThreads { ids: Vec::new() })];
        }
        Vec::new()
    }

    fn escape(&mut self, state: &AppState) -> Option<Command> {
        self.keys.sync(&state.settings);
        let escape = Chord::plain(Key::Escape);
        self.keys
            .bindings()
            .iter()
            .filter(|b| b.keys == [escape])
            .find_map(|b| match app_front::keymap::resolve(b, state) {
                Some(Action::Run(cmd)) => Some(cmd),
                _ => None,
            })
    }

    /// Whether the drawer is modal and open: compact and medium windows, the sidebar focused.
    /// The panes the frame shows: which, the phone's page, and how (MISC-6, MISC-11, MISC-14,
    /// MISC-18). The frame and the mark-as-read timer (MISC-47) share it.
    fn panes(&self, state: &AppState, class: Class) -> Panes {
        let width = match class {
            Class::Compact => Width::Narrow,
            Class::Medium => Width::Medium,
            Class::Expanded => Width::Wide,
        };
        let modal = self.drawer_back(state);
        let slots = if state.accounts.is_empty() {
            vec![Slot::List]
        } else if modal {
            panes::behind_drawer(width, state)
        } else {
            panes::choose(width, state)
        };
        let mut kinds: Vec<PaneKind> = slots
            .iter()
            .map(|slot| match slot {
                Slot::Mailboxes => PaneKind::Drawer,
                Slot::List => PaneKind::List,
                Slot::Reader => PaneKind::Reader,
                Slot::Composer => PaneKind::Composer,
            })
            .collect();
        // The settings page takes the place of the list and the detail, as in the GUI.
        if state.view.settings.is_some() && !state.accounts.is_empty() {
            kinds.retain(|k| *k == PaneKind::Drawer);
            kinds.push(PaneKind::Settings);
        }
        // A landscape window that is not compact always has the left pane (MISC-6). There, and
        // on any expanded window, `toggle_sidebar` switches it between the full tree and an
        // icon rail (`sidebar_collapsed`, persisted in `[view]`; MISC-11).
        let landscape = self.window.width_dp > self.window.height_dp;
        let side = !state.accounts.is_empty()
            && !modal
            && (class == Class::Expanded || (landscape && class != Class::Compact));
        let rail = side && state.view.sidebar_collapsed;
        if (rail || (side && landscape)) && !kinds.contains(&PaneKind::Drawer) {
            kinds.insert(0, PaneKind::Drawer);
        }
        // Whether there is anything beside the message to hide (MISC-14).
        let crowded = kinds.contains(&PaneKind::Reader) && kinds.len() > 1;
        // A pinch gave the message more room (MISC-6).
        if kinds.contains(&PaneKind::Reader) {
            if self.pane_step >= 1 {
                kinds.retain(|k| *k != PaneKind::Drawer);
            }
            if self.pane_step >= 2 && kinds.len() > 1 {
                kinds.retain(|k| *k != PaneKind::List);
            }
        }
        // On a phone the open message is a page over the list, which keeps its place (MISC-18).
        let page = (class == Class::Compact && kinds == [PaneKind::Reader]).then(|| {
            kinds = vec![PaneKind::List];
            PaneKind::Reader
        });
        let maximized = self.pane_step >= 2 && kinds == [PaneKind::Reader];
        Panes {
            kinds,
            page,
            modal,
            rail,
            side,
            crowded,
            maximized,
        }
    }

    /// Whether the open message is on screen: its pane or page is shown and nothing covers it
    /// (a modal drawer, About, the setup, the palette, a result or a preview).
    /// Whether the reader's reload of `thread` turns the pull's spinner (FLOW-8).
    fn pulling_on(&self, thread: ThreadId) -> bool {
        self.pull.as_ref().map(pull::Pull::on) == Some(pull::On::Reader(thread))
    }

    fn reader_on_screen(&self, state: &AppState) -> bool {
        let panes = self.panes(state, self.class());
        (panes.kinds.contains(&PaneKind::Reader) || panes.page.is_some())
            && !panes.modal
            && !self.about
            && self.setup.is_none()
            && self.connect.is_none()
            && !state.view.palette_open
            && self.result.is_none()
            && self.preview.is_none()
    }

    fn drawer_back(&self, state: &AppState) -> bool {
        self.class() != Class::Expanded
            && state.view.focus == Pane::Sidebar
            && !state.accounts.is_empty()
    }

    /// The ID of `act` in this frame: the one it has on a kept frame, else a new one (FLOW-6).
    fn add(&mut self, act: Act) -> ActionId {
        let scope = self.steps.scope(&act);
        self.actions.give(act, scope)
    }

    /// The button of an action of `app_front::actions` (PAR-1).
    fn action_button(&mut self, entry: app_front::actions::Entry) -> Button {
        self.button(entry.icon, i18n::s(entry.label), Act::Action(entry.run))
    }

    /// Opens the command palette: the top bar's search, and the entry of a bar that hides it
    /// (TCH-1).
    fn palette_button(&mut self) -> Button {
        self.button(
            "search",
            i18n::s(Text::SearchOrRun),
            Act::Run(Command::OpenPalette {}),
        )
    }

    fn button(&mut self, icon: &str, label: &str, act: Act) -> Button {
        Button {
            icon: Some(icon.to_owned()),
            label: label.to_owned(),
            action: self.add(act),
        }
    }

    /// The next screen. An action keeps its ID while it stays on screen, and the action IDs of
    /// the [`KEPT_FRAMES`] newest frames work: the host may not have drawn this one yet when a
    /// finger lands on one before (ticks or replies made it meanwhile), and that tap must not be
    /// lost. The IDs of actions no kept frame shows stop working (FLOW-6).
    ///
    /// The clock is read once per frame: what it shows and its `next_tick_ms` count from the same
    /// moment, so a due time cannot fall between the two and be lost (FLOW-7).
    pub fn frame(&mut self, state: &AppState) -> Frame {
        self.frame_now = Some((self.clock)());
        let frame = self.build(state);
        self.frame_now = None;
        frame
    }

    fn build(&mut self, state: &AppState) -> Frame {
        self.lang = Lang::resolve(state.settings.language, self.system_lang);
        i18n::set_current(self.lang);
        self.compose.sync(state);
        self.palette_sync(state);
        self.actions.begin();
        self.revision += 1;
        // A device of a dail server is set up: its mail comes from the server (SRV-7).
        if !self.offered
            && app_front::connect::availability(state) == app_front::connect::Availability::Open
        {
            self.offered = true;
            self.open_setup();
        }
        // The palette's step is known once its rows are (`palette_sheet`).
        self.steps = table::Steps {
            palette: None,
            setup: self.setup_step(),
        };
        // The pull's spinner stops once what the screen shows is fresh, or at its cap (FLOW-8).
        let now = self.now_ms();
        if let Some(mut pull) = self.pull.take()
            && pull.turns(state, &self.bodies, now)
        {
            self.pull = Some(pull);
        }
        let class = self.class();
        let Panes {
            kinds,
            page,
            modal,
            rail,
            side,
            crowded,
            maximized,
        } = self.panes(state, class);
        let mut top_bar = self.top_bar(state, &kinds);
        if maximized {
            // Minimal: the message has the room; its own bar keeps its actions.
            top_bar.actions.clear();
            top_bar.overflow.clear();
        }
        let chosen = crate::theme::chosen(&state.settings, self.dark);
        // A modal drawer gives way to the About screen it opened.
        let drawer = ((modal && !self.about) || kinds.contains(&PaneKind::Drawer))
            .then(|| self.drawer(state, modal, rail, side, chosen.tags.len()));
        let list = kinds
            .contains(&PaneKind::List)
            .then(|| self.list(state, chosen.tags.len(), drawer.is_some()));
        let mut reader = if kinds.contains(&PaneKind::Reader) || page.is_some() {
            // TCH-1: the reader carries the palette only where the top bar's search is not on
            // screen: a phone's page covers the top bar, a maximized message clears its actions.
            self.reader(
                state,
                reader_budget(class, &kinds),
                page.is_some() || maximized,
            )
        } else {
            None
        };
        if let Some(reader) = reader.as_mut()
            && (crowded || maximized)
        {
            reader.maximize = Some(if maximized {
                self.button(
                    "close_fullscreen",
                    i18n::s(Text::RestorePanes),
                    Act::Maximize,
                )
            } else {
                self.button(
                    "open_in_full",
                    i18n::s(Text::MaximizeMessage),
                    Act::Maximize,
                )
            });
        }
        let composer = if kinds.contains(&PaneKind::Composer) {
            self.composer(state)
        } else {
            None
        };
        let settings = if kinds.contains(&PaneKind::Settings) {
            self.settings_page(state)
        } else {
            None
        };
        let fab = (!self.about
            && page.is_none()
            && self.setup.is_none()
            && self.connect.is_none()
            && !state.accounts.is_empty()
            && !kinds.contains(&PaneKind::Composer)
            && !kinds.contains(&PaneKind::Settings))
        .then(|| self.button("edit", i18n::s(Text::Compose), Act::Compose));
        self.tell_send_errors(state);
        self.keep_sends(state);
        self.tell_schedule(state);
        let bulk = self.bulk(state);
        let banner = self.banner(state);
        let snackbar = self.snackbar(state);
        let theme = (self.theme_sent.as_deref() != Some(&*chosen.id)).then(|| {
            self.theme_sent = Some(chosen.id.to_string());
            crate::theme::frame_theme(&chosen)
        });
        let about = self.about.then(|| self.about_screen());
        let setup = match self.connect_sheet(state) {
            Some(sheet) => Some(sheet),
            None => self.setup_sheet(state),
        };
        let palette = self.palette_sheet(state);
        let result = self.result_view(state);
        // The keys of the bodies no longer on screen are dropped (FLOW-15).
        self.sent.end_frame();
        if reader.is_none() {
            self.link = None;
            self.preview = None;
            self.loading.clear();
        }
        let link = self.link_sheet();
        // The sheet goes with its drawer and its folder (deleted, account removed).
        if drawer.is_none() {
            self.menu = None;
        }
        let menu = self.menu_sheet(state, modal);
        let preview = self.preview_view(state);
        if preview.is_none() {
            self.preview = None;
        }
        // Nothing floats over a preview (its pages zoom under the whole screen).
        let fab = fab.filter(|_| preview.is_none());
        let back = self.about
            || setup.is_some()
            || palette.is_some()
            || result.is_some()
            || link.is_some()
            || menu.is_some()
            || preview.is_some()
            || self.escape(state).is_some()
            || !state.view.checked.is_empty()
            || self.drawer_back(state);
        Frame {
            revision: self.revision,
            labels: native_labels(),
            layout: Layout {
                class,
                panes: kinds,
                page,
            },
            top_bar,
            drawer,
            list,
            reader,
            composer,
            settings,
            setup,
            bulk,
            fab,
            banner,
            snackbar,
            theme,
            about,
            palette,
            result,
            link,
            preview,
            menu,
            back,
            next_tick_ms: self.next_tick_ms(state),
        }
    }

    /// The open folder's actions (TCH-4): `app_front::actions::mailbox_actions`, as the desktop's
    /// folder menu lists them, under the folder's name. Gone with its folder.
    fn menu_sheet(&mut self, state: &AppState, modal: bool) -> Option<ActionSheet> {
        let id = self.menu?;
        let Some(mailbox) = state.mailboxes.get(&id) else {
            self.menu = None;
            return None;
        };
        let title = clean(&mailbox_name(mailbox));
        let items = app_front::actions::mailbox_actions(state, id)
            .into_iter()
            .map(|entry| {
                self.button(
                    entry.icon,
                    i18n::s(entry.label),
                    Act::FromMenu(entry.run, modal),
                )
            })
            .collect();
        let close = self.button("close", i18n::s(Text::Close), Act::CloseMenu);
        Some(ActionSheet {
            title,
            items,
            close,
        })
    }

    /// The About screen: a row per licence, or the open page's text.
    fn about_screen(&mut self) -> crate::theme::About {
        let licences = crate::theme::licences();
        let page = self.about_page.and_then(|at| licences.get(at).cloned());
        let pages = if page.is_some() {
            Vec::new()
        } else {
            licences
                .into_iter()
                .enumerate()
                .map(|(at, licence)| crate::theme::AboutPage {
                    label: licence.name,
                    action: self.add(Act::AboutPage(at)),
                })
                .collect()
        };
        crate::theme::about(pages, page)
    }

    fn top_bar(&mut self, state: &AppState, kinds: &[PaneKind]) -> TopBar {
        if let Some(page) = self.about_page.filter(|_| self.about) {
            // A licence page: its name, and back to the list.
            let title = crate::theme::licences()
                .into_iter()
                .nth(page)
                .map(|l| l.name)
                .unwrap_or_default();
            return TopBar {
                title,
                subtitle: None,
                navigation: Some(self.button("arrow_back", i18n::s(Text::Back), Act::Back)),
                actions: Vec::new(),
                overflow: Vec::new(),
            };
        }
        if self.about {
            // MISC-3: the About screen closes from its own top bar, not only with Back.
            return TopBar {
                // `× About dail (<version>)` (MISC-13).
                title: crate::theme::about_title(),
                subtitle: None,
                navigation: Some(self.button("close", i18n::s(Text::Close), Act::Back)),
                actions: Vec::new(),
                overflow: Vec::new(),
            };
        }
        let one = match kinds {
            [only] => Some(*only),
            _ => None,
        };
        let title = match one {
            Some(PaneKind::Drawer) => i18n::s(Text::Mailboxes).to_owned(),
            Some(PaneKind::Reader) => i18n::s(Text::Message).to_owned(),
            Some(PaneKind::Composer) => i18n::s(Text::Draft).to_owned(),
            Some(PaneKind::Settings) => self.settings_title(state).to_owned(),
            Some(PaneKind::List) | None => list_title(state),
        };
        let synced = (!state.accounts.is_empty())
            .then(|| status::sync_text(state, self.now_ms(), self.lang))
            .filter(|s| !s.is_empty());
        // A device of a dail server: the link first (`Online`, `Offline · 3 queued`; SRV-7).
        let subtitle = match (app_front::server::summary(state, self.lang), synced) {
            (Some(link), Some(synced)) => Some(format!("{} · {synced}", link.line())),
            (Some(link), None) => Some(link.line()),
            (None, synced) => synced,
        };
        let navigation = match one {
            _ if state.accounts.is_empty() => None,
            Some(PaneKind::Reader | PaneKind::Composer | PaneKind::Drawer | PaneKind::Settings) => {
                Some(self.button("arrow_back", i18n::s(Text::Back), Act::Back))
            }
            Some(PaneKind::List) | None if !kinds.contains(&PaneKind::Drawer) => Some(self.button(
                "menu",
                i18n::s(Text::Mailboxes),
                Act::Run(Command::FocusPane {
                    pane: Pane::Sidebar,
                }),
            )),
            Some(PaneKind::List) | None => None,
        };
        let mut actions = Vec::new();
        if !state.accounts.is_empty() {
            actions.push(self.palette_button());
        }
        if state.accounts.is_empty() {
            actions.push(Button {
                icon: None,
                label: i18n::s(Text::AddAccount).to_owned(),
                action: self.add(Act::Setup(setup::SetupAct::Open)),
            });
        }
        if state.accounts.is_empty() {
            // Without accounts there is no drawer: *About* stays here (MISC-3).
            actions.push(Button {
                icon: None,
                label: i18n::s(Text::About).to_owned(),
                action: self.add(Act::About),
            });
        }
        // Every button of the top bar is primary; TCH-1 adds what overflows.
        let (actions, overflow) = split(
            actions.into_iter().map(|b| (b, true)).collect(),
            bar_budget(self.class(), self.window.width_dp),
        );
        TopBar {
            title,
            subtitle,
            navigation,
            actions,
            overflow,
        }
    }

    /// The chevron of a folder or an account: `collapse_folders` or `expand_folders` for `key`.
    /// It never closes a modal drawer.
    fn fold(&mut self, state: &AppState, key: FolderKey, a11y: String) -> Fold {
        let collapsed = state.view.collapsed.contains(&key);
        let keys = vec![key];
        let cmd = if collapsed {
            Command::ExpandFolders { keys }
        } else {
            Command::CollapseFolders { keys }
        };
        Fold {
            collapsed,
            action: self.add(Act::Run(cmd)),
            a11y,
        }
    }

    /// The drawer. A tap in a modal drawer also closes it (`focus_pane list`).
    fn drawer(
        &mut self,
        state: &AppState,
        modal: bool,
        rail: bool,
        side: bool,
        tags: usize,
    ) -> Drawer {
        // A mailbox opened while the settings page is up leaves it, or the page would stay in
        // place of the list with no way back but Back (iOS has none).
        let leave_settings = state.view.settings.is_some();
        let open = |cmd: Command| {
            let mut cmds = Vec::new();
            if leave_settings && !matches!(cmd, Command::OpenSettings { .. }) {
                cmds.push(Command::CloseSettings {});
            }
            cmds.push(cmd);
            if modal {
                cmds.push(Command::FocusPane { pane: Pane::List });
            }
            match <[Command; 1]>::try_from(cmds) {
                Ok([cmd]) => Act::Run(cmd),
                Err(cmds) => Act::Many(cmds),
            }
        };
        let browsing = state.view.search.is_none() && state.view.settings.is_none();
        let several = state.accounts.len() > 1;
        let all_inboxes = several.then(|| {
            let unread = state
                .mailboxes
                .values()
                .filter(|m| m.role == Some(MailboxRole::Inbox))
                .map(|m| m.unread)
                .sum();
            let label = i18n::s(Text::AllInboxes).to_owned();
            DrawerItem {
                a11y: a11y::nav_row(&label, unread),
                label,
                depth: 0,
                fold: None,
                icon: "all_inbox".to_owned(),
                unread,
                selected: state.view.unified && browsing,
                action: self.add(open(Command::OpenUnifiedInbox {})),
                long_press: None,
            }
        });
        let mut accounts = Vec::new();
        for (index, account) in state.accounts.values().enumerate() {
            if !mailbox::shows_account(state, account.id) {
                continue;
            }
            let name = clean(&account.display_name);
            // The folder tree, as the desktop sidebar shows it (MISC-10).
            let nodes = mailbox::sidebar_tree(state, account.id);
            let mut mailboxes = Vec::new();
            for node in mailbox::visible_rows(state, account.id, &nodes) {
                let label = clean(&node.label);
                let fold = node.is_parent().then(|| {
                    self.fold(
                        state,
                        node.key.clone(),
                        i18n::f(Text::SubfolderList, &[("name", &label)]),
                    )
                });
                let action = match (node.mailbox, &fold) {
                    (Some(id), _) => self.add(open(Command::OpenMailbox { id })),
                    (None, Some(fold)) => fold.action,
                    (None, None) => continue,
                };
                mailboxes.push(DrawerItem {
                    a11y: a11y::nav_row(&label, node.unread_total()),
                    label,
                    depth: node.depth,
                    fold,
                    icon: mailbox_icon(node.role).to_owned(),
                    unread: node.unread_total(),
                    selected: !state.view.unified
                        && node.mailbox.is_some()
                        && state.view.mailbox == node.mailbox
                        && browsing,
                    action,
                    long_press: node.mailbox.map(|id| self.add(Act::Menu(id))),
                });
            }
            let key = FolderKey {
                account: account.id,
                path: String::new(),
            };
            let fold = (!nodes.is_empty())
                .then(|| self.fold(state, key, i18n::f(Text::FolderList, &[("name", &name)])));
            accounts.push(DrawerAccount {
                name,
                email: clean(&account.email),
                tag: (several && tags > 0).then(|| index % tags),
                fold,
                mailboxes,
            });
        }
        let mut footer = Vec::new();
        for (label, icon, section) in [
            (
                i18n::s(Text::Settings),
                "settings",
                Some(SettingsSection::Index),
            ),
            (
                i18n::s(Text::AddAccount),
                "add",
                Some(SettingsSection::Accounts),
            ),
        ] {
            let root = section == Some(SettingsSection::Index);
            let selected = root && state.view.settings.is_some() && !self.about;
            footer.push(DrawerItem {
                a11y: label.to_owned(),
                label: label.to_owned(),
                depth: 0,
                fold: None,
                icon: icon.to_owned(),
                unread: 0,
                selected,
                action: self.add(open(Command::OpenSettings { section })),
                long_press: None,
            });
            if root {
                // MISC-3: *About* right after *Settings* (no command: the screen is the
                // presenter's).
                footer.push(DrawerItem {
                    a11y: i18n::s(Text::About).to_owned(),
                    label: i18n::s(Text::About).to_owned(),
                    depth: 0,
                    fold: None,
                    icon: "info".to_owned(),
                    unread: 0,
                    selected: self.about,
                    action: self.add(Act::About),
                    long_press: None,
                });
            }
        }
        // The rail ↔ full tree switch, where the pane can be either (MISC-11).
        let style = side.then(|| {
            let (icon, label) = if rail {
                ("chevron_right", i18n::s(Text::ShowFolderNames))
            } else {
                ("chevron_left", i18n::s(Text::IconsOnly))
            };
            self.button(icon, label, Act::Run(Command::ToggleSidebar {}))
        });
        Drawer {
            modal,
            rail,
            style,
            all_inboxes,
            accounts,
            footer,
        }
    }

    /// The thread list; `drawer` is on screen already (a pane, or the modal drawer open).
    fn list(&mut self, state: &AppState, tags: usize, drawer: bool) -> List {
        let title = list_title(state);
        let density = density_of(state);
        if state.accounts.is_empty() {
            return List {
                title,
                total: 0,
                offset: 0,
                density,
                checked: 0,
                refreshing: false,
                rows: Vec::new(),
                server: None,
                empty: Some(i18n::s(Text::NoAccountsYetAddOneToRead).to_owned()),
                empty_action: None,
            };
        }
        let ids = self.rows.get(state).to_vec();
        let total = ids.len();
        let (first, count) = self.scrolled;
        let offset = first.saturating_sub(MARGIN).min(total);
        let end = first
            .saturating_add(count)
            .saturating_add(MARGIN)
            .min(total);
        let now = self.now_ms();
        let cursor = state.view.selected.last().copied().or(state.view.thread);
        let checking = !state.view.checked.is_empty();
        let composing = app_front::panes::composer_open(state);
        let words = state
            .view
            .search
            .as_deref()
            .map(app_front::highlight::words)
            .unwrap_or_default();
        let mut rows = Vec::new();
        for thread in ids
            .get(offset..end)
            .unwrap_or_default()
            .iter()
            .filter_map(|id| state.threads.get(id))
        {
            let summary = ThreadSummary::of(state, thread);
            let checked = state.view.checked.contains(&thread.id);
            let toggle = if checked {
                Command::UncheckThreads {
                    ids: vec![thread.id],
                }
            } else {
                Command::CheckThreads {
                    ids: vec![thread.id],
                }
            };
            // A row shows its thread even from the composer (MISC-30): the draft is kept
            // (typed text is flushed before any tap) and the composer gives the pane back.
            let tap = if checking {
                Act::Run(toggle.clone())
            } else if composing {
                Act::Many(vec![
                    Command::CloseComposer {},
                    Command::OpenThread { id: thread.id },
                ])
            } else {
                Act::Run(Command::OpenThread { id: thread.id })
            };
            let action = self.add(tap);
            let long_press = self.add(Act::Run(toggle));
            let swipe_start = self.add(Act::Run(Command::ArchiveThreads {
                ids: vec![thread.id],
                messages: Vec::new(),
            }));
            let swipe_end = self.add(Act::Run(Command::TrashThreads {
                ids: vec![thread.id],
                messages: Vec::new(),
            }));
            let text = RowText::of(&summary, thread, now, self.zone);
            let snippet = summary
                .messages
                .last()
                .and_then(|m| m.snippet.as_deref())
                .unwrap_or_default()
                .trim();
            let subject = match thread.subject.trim() {
                "" => i18n::s(Text::NoSubject),
                s => s,
            };
            rows.push(Row {
                thread: thread.id,
                action,
                long_press,
                swipe_start,
                swipe_end,
                sender: text.sender,
                subject: text.subject,
                snippet: clean(snippet),
                date: text.date,
                unread: summary.unread > 0,
                starred: summary.flagged,
                pinned: summary.pinned,
                attachments: summary.has_attachments,
                messages: summary.messages.len(),
                tag: (state.accounts.len() > 1 && tags > 0)
                    .then(|| state.accounts.get_index_of(&thread.account))
                    .flatten()
                    .map(|i| i % tags),
                selected: Some(thread.id) == cursor,
                checked,
                marks: sheet::row_marks(&words, subject, snippet),
                a11y: clean(&a11y::thread_row(&summary, checked, now, self.zone)),
            });
        }
        let empty = (total == 0).then(|| {
            if state.view.search.is_some() {
                i18n::s(Text::NoMatches)
            } else if state.view.mailbox.is_some() {
                i18n::s(Text::NoConversations)
            } else {
                i18n::s(Text::PickAMailboxFromTheMenu)
            }
            .to_owned()
        });
        // Nothing is open yet: the whole empty list is the way to the mailboxes, as the top bar's
        // menu button (a phone held in a bumper case reaches the middle sooner than a corner).
        let empty_action =
            (total == 0 && state.view.search.is_none() && state.view.mailbox.is_none() && !drawer)
                .then(|| {
                    self.add(Act::Run(Command::FocusPane {
                        pane: Pane::Sidebar,
                    }))
                });
        List {
            title,
            total,
            offset,
            density,
            checked: state.view.checked.len(),
            refreshing: self.pull.as_ref().map(pull::Pull::on) == Some(pull::On::List),
            rows,
            server: sheet::server_state(state),
            empty,
            empty_action,
        }
    }

    /// The bulk bar over `palette::targets` (the checked threads), while any are checked.
    fn bulk(&mut self, state: &AppState) -> Option<Bulk> {
        if state.view.checked.is_empty() {
            return None;
        }
        let ids = palette::targets(state);
        let mut items: Vec<_> = app_front::actions::thread_actions(state, &ids)
            .into_iter()
            .map(|entry| {
                let primary = entry.primary;
                (self.action_button(entry), primary)
            })
            .collect();
        // TCH-3: *Select all* of the list, after the thread actions (not primary).
        if let Some(entry) = app_front::actions::select_all(state) {
            items.push((self.action_button(entry), false));
        }
        // TCH-1: the bulk bar replaces the top bar and its search: the palette, last and not
        // primary (it keeps the checked threads as its targets).
        items.push((self.palette_button(), false));
        let (actions, overflow) = split(items, bar_budget(self.class(), self.window.width_dp));
        let close = self.button(
            "close",
            i18n::s(Text::UncheckAll),
            Act::Run(Command::UncheckThreads { ids: Vec::new() }),
        );
        Some(Bulk {
            title: i18n::f(Text::Selected, &[("n", &ids.len().to_string())]),
            actions,
            overflow,
            close,
        })
    }

    /// The open draft, with the typed text of the buffers.
    fn composer(&mut self, state: &AppState) -> Option<Composer> {
        let draft = self.compose.draft(state)?.clone();
        let now = self.now_ms();
        let editable = !draft.is_outgoing();
        let account = state.accounts.get(&draft.account);
        let from = draft.from.as_ref().map_or_else(
            || account.map_or_else(String::new, |a| a.email.clone()),
            format::full,
        );
        let sending_from = draft
            .from
            .as_ref()
            .map(|a| a.email.clone())
            .or_else(|| account.map(|a| a.email.clone()))
            .unwrap_or_default();
        // Any connected account's address (MISC-36); the draft moves to that account.
        let aliases = compose::senders(state, draft.account);
        let mut from_choices = Vec::new();
        if aliases.len() > 1 && editable {
            for email in aliases {
                let selected = email.eq_ignore_ascii_case(&sending_from);
                let action = self.add(Act::Run(Command::SetDraftFrom {
                    id: draft.id,
                    email: email.clone(),
                }));
                from_choices.push(Choice {
                    label: clean(&email),
                    selected,
                    action,
                });
            }
        }
        let mut recipients = Vec::new();
        for (field, target) in [
            (Field::To, compose::Field::To),
            (Field::Cc, compose::Field::Cc),
            (Field::Bcc, compose::Field::Bcc),
        ] {
            let addrs = target.of(&draft);
            let mut chips = Vec::new();
            for (i, addr) in addrs.iter().enumerate() {
                let mut rest = addrs.to_vec();
                rest.remove(i);
                let remove = self.add(Act::Run(target.update(&draft, rest)));
                chips.push(Chip {
                    label: clean(&format::full(addr)),
                    remove,
                });
            }
            let mut suggestions = Vec::new();
            if editable {
                for addr in self.compose.suggestions(state, &draft, field) {
                    let label = clean(&format::full(&addr));
                    suggestions.push(Button {
                        icon: None,
                        label,
                        action: self.add(Act::Suggest(draft.id, field, addr)),
                    });
                }
            }
            recipients.push(Recipients {
                field,
                label: target.label().to_owned(),
                chips,
                input: self.compose.value(field),
                suggestions,
            });
        }
        let quote = draft.quote.as_ref().map(|q| {
            let expanded = self.compose.quote_open;
            QuoteFold {
                label: match q.style {
                    QuoteStyle::Forward => i18n::s(Text::ForwardedMessage),
                    QuoteStyle::Reply => i18n::s(Text::QuotedMessage),
                }
                .to_owned(),
                header: if expanded {
                    clean_lines(q.header.trim_end())
                } else {
                    Vec::new()
                },
                expanded,
                toggle: self.add(Act::ToggleQuote),
            }
        });
        let mut problems = Vec::new();
        if let Some(error) = &draft.send_error {
            problems.push(i18n::f(Text::NotSent, &[("error", &clean(error))]));
            if let Some(hint) = status::send_hint(state, draft.account, error, self.lang) {
                problems.push(clean(&hint));
            }
        }
        if let Some(error) = &draft.save_error {
            problems.push(i18n::f(Text::DraftSaveFailed, &[("error", &clean(error))]));
        }
        let mut attachments = Vec::new();
        for (i, file) in draft.attachments.iter().enumerate() {
            let (detail, failed) = match &file.state {
                AttachmentState::Checking => (i18n::s(Text::Checking).to_owned(), false),
                AttachmentState::Ready { size, .. } => (format::size(*size), false),
                AttachmentState::Failed { error } => (clean(error), true),
            };
            let remove = editable
                .then(|| u32::try_from(i).ok())
                .flatten()
                .map(|index| {
                    self.add(Act::RemoveFile {
                        draft: draft.id,
                        index,
                        path: file.path.clone(),
                    })
                });
            attachments.push(OutgoingFile {
                name: clean(&file.name),
                detail,
                failed,
                remove,
            });
        }
        let mut actions = Vec::new();
        if editable && compose::sendable(&draft) {
            actions.push(self.button(
                "send",
                i18n::s(Text::Send),
                Act::Run(Command::SendDraft { id: draft.id }),
            ));
        }
        if editable {
            actions.push(self.button(
                "attach_file",
                i18n::s(Text::AttachFilesTitle),
                Act::Pick(draft.id),
            ));
            actions.push(self.button(
                "delete",
                i18n::s(Text::Discard),
                Act::Run(Command::DiscardDraft {
                    id: draft.id,
                    keep_server_copy: false,
                }),
            ));
        }
        Some(Composer {
            draft: draft.id,
            title: compose::title(&draft).to_owned(),
            status: compose::draft_status(state, &draft, now),
            editable,
            from: clean(&from),
            from_choices,
            recipients,
            subject: self.compose.value(Field::Subject),
            body: self.compose.value(Field::Body),
            quote,
            attachments,
            problems,
            actions,
        })
    }

    /// `External::Schedule` with the first frame and when the background settings change.
    fn tell_schedule(&mut self, state: &AppState) {
        let now = (
            state.settings.background_sync,
            state.settings.background_interval_mins,
        );
        if self.schedule != Some(now) {
            self.schedule = Some(now);
            self.externals.push(External::Schedule {
                sync: now.0,
                interval_mins: now.1,
            });
        }
    }

    /// `External::Sending` once per send that is scheduled or leaving, from `send_draft` or the
    /// undo of `cancel_send`, whoever scheduled it.
    fn keep_sends(&mut self, state: &AppState) {
        let outgoing = |id: &DraftId| state.drafts.get(id).is_some_and(Draft::is_outgoing);
        self.kept.retain(|id| outgoing(id));
        for draft in state.drafts.values().filter(|d| d.is_outgoing()) {
            if !self.kept.contains(&draft.id) {
                self.kept.push(draft.id);
                self.externals.push(External::Sending { draft: draft.id });
            }
        }
    }

    /// *Not sent* once per send error (a failed send, or one a restart cancelled), until the
    /// draft's error changes.
    fn tell_send_errors(&mut self, state: &AppState) {
        self.told.retain(|(id, error)| {
            state
                .drafts
                .get(id)
                .is_some_and(|d| d.send_error.as_ref() == Some(error))
        });
        for draft in state.drafts.values() {
            let Some(error) = &draft.send_error else {
                continue;
            };
            if self.told.iter().any(|(id, _)| *id == draft.id) {
                continue;
            }
            self.told.push((draft.id, error.clone()));
            let subject = match draft.subject.trim() {
                "" => i18n::s(Text::NoSubject),
                s => s,
            };
            self.notify(&i18n::f(
                Text::NotSentX,
                &[("subject", subject), ("error", error)],
            ));
        }
    }

    fn banner(&mut self, state: &AppState) -> Option<Banner> {
        let Some(problem) = status::problems(state, self.lang).into_iter().next() else {
            return self.update_banner(state);
        };
        let action = problem.fix.map(|fix| {
            let act = match fix {
                Fix::Retry(account) => Act::Run(Command::SyncNow {
                    account: Some(account),
                }),
                Fix::Test(id) => Act::Run(Command::TestAccount { id }),
                Fix::Password(account) => Act::Reenter(account),
                Fix::Trust(account) => {
                    Act::Action(app_front::actions::Run::TrustCertificate(account))
                }
                // A dail server's refusal (ADR 0017): *Retry all* here, *Dismiss* beside it.
                Fix::Refused(_) => Act::Run(Command::RetryOffline {}),
            };
            Button {
                icon: None,
                label: fix.label(self.lang),
                action: self.add(act),
            }
        });
        // A refusal's second button: *Dismiss* of `actions::rejection_actions`.
        let dismiss = match problem.fix {
            Some(Fix::Refused(id)) => app_front::actions::rejection_actions(state, id)
                .into_iter()
                .nth(1)
                .map(|entry| Button {
                    icon: None,
                    label: i18n::s(entry.label).to_owned(),
                    action: self.add(Act::Action(entry.run)),
                }),
            _ => None,
        };
        Some(Banner {
            text: clean(&problem.text),
            hint: problem.hint.map(|h| clean(&h)),
            action,
            dismiss,
            info: false,
        })
    }

    /// Wave 7 F2/F3: the first-run question about update checks, else a new version with its
    /// release page (the apps do not install: the user updates from there, or Obtainium does).
    fn update_banner(&mut self, state: &AppState) -> Option<Banner> {
        if updates::ask_first_run(state) {
            let yes = self.add(Act::Run(updates::answer(true)));
            let no = self.add(Act::Run(updates::answer(false)));
            return Some(Banner {
                text: updates::question().to_owned(),
                hint: Some(updates::question_detail().to_owned()),
                action: Some(Button {
                    icon: None,
                    label: i18n::s(Text::Check).to_owned(),
                    action: yes,
                }),
                dismiss: Some(Button {
                    icon: None,
                    label: i18n::s(Text::NoThanks).to_owned(),
                    action: no,
                }),
                info: true,
            });
        }
        let release = updates::pending(state)?;
        let open = self.add(Act::OpenLink(release.notes_url.clone()));
        let skip = self.add(Act::Run(Command::SkipUpdateVersion {
            version: Some(release.version.clone()),
        }));
        Some(Banner {
            text: i18n::f(
                Text::DailIsAvailable,
                &[("version", &clean(&release.version))],
            ),
            hint: None,
            action: Some(Button {
                icon: None,
                label: i18n::s(Text::Open).to_owned(),
                action: open,
            }),
            dismiss: Some(Button {
                icon: None,
                label: i18n::s(Text::Skip).to_owned(),
                action: skip,
            }),
            info: true,
        })
    }

    fn snackbar(&mut self, state: &AppState) -> Option<Snackbar> {
        let now = self.now_ms();
        if let Some(draft) = self.sending.filter(|id| notice::send_pending(state, *id)) {
            let text = notice::sending_text(state, draft, now);
            let action = self.add(Act::Run(Command::CancelSend { id: draft }));
            return Some(Snackbar {
                text,
                action: Some(Button {
                    icon: None,
                    label: i18n::s(Text::Undo).to_owned(),
                    action,
                }),
            });
        }
        if let Some((text, until)) = &self.notice
            && *until > now
        {
            return Some(Snackbar {
                text: clean(text),
                action: None,
            });
        }
        if self.undo_until > now
            && let Some(label) = self.last.label().map(str::to_owned)
        {
            let action = self.add(Act::Undo(self.undo_offer));
            return Some(Snackbar {
                text: clean(&label),
                action: Some(Button {
                    icon: None,
                    label: i18n::s(Text::Undo).to_owned(),
                    action,
                }),
            });
        }
        None
    }
}

/// The application ID; content URIs of its providers are its own files.
const APP_ID: &str = "net.darii.dail";

/// Whether a shared URI may be attached: a `content://` URI of another app. `file://` would
/// let a sender name any file dail can read, and dail's own providers serve its private files.
fn shareable(uri: &str) -> bool {
    let Some(rest) = uri
        .get(..10)
        .filter(|s| s.eq_ignore_ascii_case("content://"))
        .and_then(|_| uri.get(10..))
    else {
        return false;
    };
    // `user@` before the host names another user's provider (`content://10@…`).
    let authority = rest.split('/').next().unwrap_or_default();
    let authority = authority
        .rsplit('@')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    !authority.is_empty() && authority != APP_ID && !authority.starts_with(&format!("{APP_ID}."))
}

/// The list's title: the search, or the open mailbox.
fn list_title(state: &AppState) -> String {
    if let Some(search) = &state.view.search {
        return i18n::f(Text::SearchTitle, &[("query", &clean(search))]);
    }
    if state.view.unified {
        return i18n::s(Text::AllInboxes).to_owned();
    }
    state
        .view
        .mailbox
        .and_then(|id| state.mailboxes.get(&id))
        .map_or_else(
            || i18n::s(Text::Conversations).to_owned(),
            |m| clean(&mailbox_name(m)),
        )
}

/// How many buttons a full-width bar (the top bar, the bulk bar) draws as icons (TCH-2): four on
/// a compact window, three on one narrower than 360 dp (with Close and the ⋯ menu, four would
/// leave the title 32 dp at 320 dp: *2 selected* wrapped a letter a line), all of them on a wider
/// window (its whole list fits from 600 dp).
const fn bar_budget(class: Class, width_dp: u32) -> usize {
    match class {
        Class::Compact if width_dp < 360 => 3,
        Class::Compact => 4,
        Class::Medium | Class::Expanded => usize::MAX,
    }
}

/// How many buttons the reader's toolbar draws as icons (TCH-2): four on a compact window (the
/// page is the window's width, and narrow) and in the detail pane of a medium window beside the
/// list; six in the detail pane of an expanded window beside other panes; all of them when the
/// message has a medium or expanded window to itself.
fn reader_budget(class: Class, kinds: &[PaneKind]) -> usize {
    let alone = kinds == [PaneKind::Reader];
    match class {
        Class::Compact => 4,
        Class::Medium | Class::Expanded if alone => usize::MAX,
        Class::Medium => 4,
        Class::Expanded => 6,
    }
}

/// Splits a bar's buttons into icons and a ⋯ menu (TCH-2): when they do not all fit in
/// `budget`, the icons are the primary ones (`app_front::actions::Entry::primary`) in list order
/// up to `budget`, then others in list order while room is left; the rest is the overflow. Both
/// keep list order, so together they are the whole list.
fn split(items: Vec<(Button, bool)>, budget: usize) -> (Vec<Button>, Vec<Button>) {
    if items.len() <= budget {
        return (items.into_iter().map(|(b, _)| b).collect(), Vec::new());
    }
    let primaries = items.iter().filter(|(_, p)| *p).count().min(budget);
    let mut others = budget - primaries;
    let mut taken = 0;
    let mut actions = Vec::new();
    let mut overflow = Vec::new();
    for (button, primary) in items {
        if primary && taken < primaries {
            taken += 1;
            actions.push(button);
        } else if !primary && others > 0 {
            others -= 1;
            actions.push(button);
        } else {
            overflow.push(button);
        }
    }
    (actions, overflow)
}

/// The list's density (`list_density`).
fn density_of(state: &AppState) -> Density {
    match state.settings.list_density {
        1 => Density::Compact,
        2 => Density::Preview,
        _ => Density::Cozy,
    }
}

/// The texts Kotlin and Swift compose themselves.
fn native_labels() -> std::collections::BTreeMap<String, String> {
    if i18n::current() == Lang::English {
        return std::collections::BTreeMap::new();
    }
    [
        Text::NativeSaved,
        Text::NativeSavedN,
        Text::NativeSavedPart,
        Text::NativeNoLinkApp,
        Text::NativeNoSettings,
        Text::FromHeader,
        Text::RemoveName,
        Text::NativeRelease,
        Text::NativeSave,
        Text::LinksCount,
        Text::HideWhat,
        Text::ShowWhat,
        Text::NativeOpenLink,
        Text::NativePage,
        Text::NativeSelect,
        Text::NativeFailed,
        Text::NativePassed,
        Text::NativePending,
        Text::NativeMoreActions,
        Text::NativeFolderActions,
        Text::Pinned,
        Text::ToNameLower,
        Text::Subject,
        Text::Message,
        Text::Trash,
        // The QR code scanner (SRV-QR3): its title, hint and button.
        Text::ScanQr,
        Text::NativeScanHint,
        Text::Cancel,
    ]
    .into_iter()
    .map(|key| (i18n::english(key).to_owned(), i18n::s(key).to_owned()))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::{Button, split};

    fn items(spec: &[(&str, bool)]) -> Vec<(Button, bool)> {
        spec.iter()
            .zip(1..)
            .map(|((label, primary), action)| {
                (
                    Button {
                        icon: None,
                        label: (*label).to_owned(),
                        action,
                    },
                    *primary,
                )
            })
            .collect()
    }

    fn labels(buttons: &[Button]) -> Vec<&str> {
        buttons.iter().map(|b| b.label.as_str()).collect()
    }

    #[test]
    fn everything_fits() {
        let (icons, more) = split(items(&[("a", false), ("b", true), ("c", false)]), 3);
        assert_eq!(labels(&icons), ["a", "b", "c"]);
        assert!(more.is_empty());
    }

    #[test]
    fn more_primaries_than_the_budget() {
        let spec = [
            ("a", true),
            ("x", false),
            ("b", true),
            ("c", true),
            ("d", true),
        ];
        let (icons, more) = split(items(&spec), 2);
        assert_eq!(labels(&icons), ["a", "b"]);
        assert_eq!(labels(&more), ["x", "c", "d"]);
    }

    #[test]
    fn others_fill_what_primaries_leave() {
        let spec = [
            ("x", false),
            ("a", true),
            ("y", false),
            ("z", false),
            ("b", true),
        ];
        let (icons, more) = split(items(&spec), 3);
        assert_eq!(labels(&icons), ["x", "a", "b"]);
        assert_eq!(labels(&more), ["y", "z"]);
        let mut all: Vec<u32> = icons.iter().chain(&more).map(|b| b.action).collect();
        all.sort_unstable();
        assert_eq!(all, [1, 2, 3, 4, 5], "nothing lost or duplicated");
    }
}
