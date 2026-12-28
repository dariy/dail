//! The screen models: everything Compose draws, as data. Every string from mail has been through
//! `app_front::text` (`ARCHITECTURE.md §9`).

use app_core::{DraftId, MessageId, ThreadId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::event::Field;
use crate::theme::{About, FrameTheme};

/// An entry of the frame's action table. IDs only grow, so an ID from an older frame is never
/// taken for another action: the presenter ignores it.
pub type ActionId = u32;

/// One screen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Frame {
    /// Counts the frames this presenter made.
    pub revision: u64,
    /// The few texts the apps compose themselves: English template → the current language.
    /// Empty in English: the apps fall back to the template.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub labels: std::collections::BTreeMap<String, String>,
    /// The window class and the panes on screen.
    pub layout: Layout,
    /// The top app bar.
    pub top_bar: TopBar,
    /// Accounts and mailboxes, while on screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drawer: Option<Drawer>,
    /// The thread list, while on screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list: Option<List>,
    /// The open thread, while on screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reader: Option<Reader>,
    /// The open draft, while on screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composer: Option<Composer>,
    /// The settings page, while open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<SettingsPage>,
    /// The account setup, while open (over the panes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup: Option<SetupSheet>,
    /// The bulk bar, while threads are checked (in place of the top bar's actions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bulk: Option<Bulk>,
    /// The floating button (compose).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fab: Option<Button>,
    /// A problem to fix (a failed login, a failed sync), else news: a new version of dail, or
    /// the question whether to check for one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub banner: Option<Banner>,
    /// A short message: a send counting down, an undoable action, a rejection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snackbar: Option<Snackbar>,
    /// The theme, in the first frame and whenever it changes (the settings, the system's dark
    /// mode); the host keeps the last one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<FrameTheme>,
    /// The About screen, while open (over everything else; Back closes it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<About>,
    /// The command palette, while open (a sheet over the panes; Back leaves its step, then
    /// closes it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub palette: Option<PaletteSheet>,
    /// A query's result, while open (over the panes; Back closes it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<ResultView>,
    /// A tapped link's full target, before it opens (a sheet; Back closes it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<LinkSheet>,
    /// A received attachment shown in the app (over the panes; Back closes it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<Preview>,
    /// A list of actions on one thing, while open: a folder's actions after a long press in the
    /// drawer (TCH-4). A bottom sheet; a tap outside, Back or `close` dismisses it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub menu: Option<ActionSheet>,
    /// Whether system Back is taken (send `back`); otherwise Android handles it.
    pub back: bool,
    /// When to send `tick`: the milliseconds until something on screen changes with the clock
    /// alone (a send's countdown, the snackbar's end, an age at its next minute, the
    /// mark-as-read timer), at least 50; `null` when nothing does. Each frame replaces the last
    /// one's wait: the host cancels the tick it armed and arms this one.
    pub next_tick_ms: Option<u64>,
}

/// Material's window size classes, by width.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    /// Under 600 dp: one pane.
    #[default]
    Compact,
    /// 600–839 dp: the list and the detail.
    Medium,
    /// 840 dp and wider: the drawer, the list and the detail.
    Expanded,
}

impl Class {
    /// The class of a window `width_dp` wide.
    pub const fn of(width_dp: u32) -> Self {
        if width_dp < 600 {
            Self::Compact
        } else if width_dp < 840 {
            Self::Medium
        } else {
            Self::Expanded
        }
    }
}

/// What a pane shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PaneKind {
    /// Accounts and mailboxes.
    Drawer,
    /// The thread list.
    List,
    /// The open thread.
    Reader,
    /// The open draft.
    Composer,
    /// The settings page.
    Settings,
}

/// The window class and the panes, left to right.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Layout {
    /// The window class.
    pub class: Class,
    /// The panes on screen, left to right.
    pub panes: Vec<PaneKind>,
    /// A pane drawn as a page over the panes and the top bar: the open message on a compact
    /// window (`reader`, MISC-18). It slides in from the right, and a swipe right takes it away
    /// (its `close`). The panes beneath keep their place. The snackbar, a modal drawer, the link
    /// dialog and what takes the panes' place (`about`, `setup`, `palette`, `result`, `preview`)
    /// show over it; it waits under them, in place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<PaneKind>,
}

/// Something to tap: an icon or a text button.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Button {
    /// The icon's name (`menu`, `back`, `search`, `edit`, `archive`, …), if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// The label (a tooltip and TalkBack's name for an icon).
    pub label: String,
    /// What a tap does.
    pub action: ActionId,
}

/// The top app bar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TopBar {
    /// Where the user is.
    pub title: String,
    /// The sync state (`synced 2m ago`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    /// The navigation button: the drawer, or back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub navigation: Option<Button>,
    /// The buttons on the right (icons, or text without an icon).
    pub actions: Vec<Button>,
    /// What does not fit as an icon (TCH-2): a ⋯ menu of text labels, drawn only when not empty.
    /// Its trigger's name is the label `More actions`. The presenter splits `actions` and
    /// `overflow` by the window class; together they are the bar's whole list, in order.
    pub overflow: Vec<Button>,
}

/// Accounts and their mailboxes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Drawer {
    /// A modal drawer over the panes of `layout` (compact and medium windows); otherwise it is
    /// the first pane.
    pub modal: bool,
    /// A navigation rail (icons only) rather than the full drawer (`toggle_sidebar`).
    pub rail: bool,
    /// Switches between the rail and the full tree (`toggle_sidebar`), where the pane can be
    /// either: a landscape window that is not compact, or an expanded one (MISC-11).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<Button>,
    /// Every account's inbox, with two accounts or more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub all_inboxes: Option<DrawerItem>,
    /// One section per account.
    pub accounts: Vec<DrawerAccount>,
    /// Below the accounts: *Settings*, *Add account*.
    pub footer: Vec<DrawerItem>,
}

/// An account in the drawer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DrawerAccount {
    /// The account's name.
    pub name: String,
    /// Its address.
    pub email: String,
    /// Its colour: an index into the theme's `tags`, with two accounts or more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<usize>,
    /// The chevron that folds the whole account (`collapse_folders` with an empty path).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fold: Option<Fold>,
    /// Its folders as the sidebar's tree shows them: in tree order, without the folders below
    /// a collapsed one, and none while the account is collapsed (MISC-10).
    pub mailboxes: Vec<DrawerItem>,
}

/// The chevron of a folder that has folders below it, or of an account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Fold {
    /// Whether the folders below are hidden (the chevron points right).
    pub collapsed: bool,
    /// Expands or collapses (`expand_folders` / `collapse_folders`).
    pub action: ActionId,
    /// TalkBack's name (`Work subfolders`).
    pub a11y: String,
}

/// A mailbox in the drawer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DrawerItem {
    /// The mailbox's name.
    pub label: String,
    /// Its level in the folder tree, `0` at the top (indent by it).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub depth: usize,
    /// The chevron, if folders hang below it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fold: Option<Fold>,
    /// The icon's name (`inbox`, `send`, `folder`, …).
    pub icon: String,
    /// Unread messages.
    pub unread: u32,
    /// Whether the list shows it.
    pub selected: bool,
    /// Opens it; for a folder the server does not let us open, the same as `fold`'s action.
    pub action: ActionId,
    /// A long press: opens the folder's actions in `Frame::menu` (TCH-4). Only on a real
    /// mailbox; TalkBack offers it as the custom action *Folder actions*.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub long_press: Option<ActionId>,
    /// TalkBack's name.
    pub a11y: String,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// Row heights (`list_density`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Density {
    /// Two lines.
    Cozy,
    /// One line.
    Compact,
    /// Three lines, with the snippet.
    Preview,
}

/// The thread list: a window of rows around the visible ones.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct List {
    /// The mailbox or the search.
    pub title: String,
    /// Rows in the whole list (`LazyColumn`'s item count).
    pub total: usize,
    /// The index of `rows[0]`; rows outside the window are placeholders.
    pub offset: usize,
    /// Row heights.
    pub density: Density,
    /// Checked threads (a bulk bar shows while any are).
    pub checked: usize,
    /// The user's pull to refresh is not answered yet: its spinner shows until the mailboxes on
    /// screen are fetched, or 15 s pass (FLOW-8). Background sync never sets it.
    pub refreshing: bool,
    /// The rows of the window.
    pub rows: Vec<Row>,
    /// The server search's state, while a search is open: running, or its last failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// What to say when the list is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub empty: Option<String>,
    /// A tap on the empty list opens the mailboxes (the drawer): no mailbox is open yet, and the
    /// drawer is not already on screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub empty_action: Option<ActionId>,
}

/// One thread in the list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Row {
    /// The thread (the item key).
    pub thread: ThreadId,
    /// A tap opens it (checks or unchecks it while threads are checked).
    pub action: ActionId,
    /// A long press checks it.
    pub long_press: ActionId,
    /// Swiped towards the start edge: archive.
    pub swipe_start: ActionId,
    /// Swiped towards the end edge: trash.
    pub swipe_end: ActionId,
    /// The senders.
    pub sender: String,
    /// The subject.
    pub subject: String,
    /// The start of the newest message.
    pub snippet: String,
    /// The newest message's date, short.
    pub date: String,
    /// Whether a message is unread.
    pub unread: bool,
    /// Whether a message is starred.
    pub starred: bool,
    /// Whether it is pinned to the top (MISC-4).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// Whether a message has attachments.
    pub attachments: bool,
    /// Messages in the thread.
    pub messages: usize,
    /// Its account's colour (an index into the theme's `tags`), with two accounts or more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<usize>,
    /// Whether it is the open or selected thread.
    pub selected: bool,
    /// Whether it is checked.
    pub checked: bool,
    /// The search words in the subject and the snippet, while a search is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marks: Option<RowMarks>,
    /// TalkBack's name.
    pub a11y: String,
}

/// Text cut where the search words are, to draw them marked.
pub type Marked = Vec<Piece>;

/// A piece of [`Marked`] text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Piece {
    /// The text.
    pub text: String,
    /// Whether it is a search word.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hit: bool,
}

/// A row's subject and snippet, cut where the search words are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RowMarks {
    /// The subject.
    pub subject: Marked,
    /// The snippet.
    pub snippet: Marked,
}

/// What can be done with the checked threads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Bulk {
    /// `3 selected`.
    pub title: String,
    /// The thread actions drawn as icons: archive, trash, read or unread, *Move…*, ….
    pub actions: Vec<Button>,
    /// What does not fit as an icon (TCH-2): a ⋯ menu of text labels, drawn only when not empty.
    /// Its trigger's name is the label `More actions`. The presenter splits `actions` and
    /// `overflow` by the window class; together they are the bar's whole list, in order.
    pub overflow: Vec<Button>,
    /// Unchecks every thread.
    pub close: Button,
}

/// The open thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Reader {
    /// The thread.
    pub thread: ThreadId,
    /// Its subject.
    pub subject: String,
    /// The × next to the subject: closes the message (`close_thread`), leaving the list
    /// (MISC-7).
    pub close: Button,
    /// Beside the ×: maximizes the message (no sidebar, no list, a bare top bar), or restores
    /// the panes. Only while there is something to hide or it is maximized (MISC-14).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maximize: Option<Button>,
    /// What can be done with it, drawn as icons: archive, trash, *Move…*, reply, ….
    pub actions: Vec<Button>,
    /// What does not fit as an icon (TCH-2): a ⋯ menu of text labels, drawn only when not empty.
    /// Its trigger's name is the label `More actions`. The presenter splits `actions` and
    /// `overflow` by the window class; together they are the bar's whole list, in order.
    pub overflow: Vec<Button>,
    /// The conversation above it in the list, if any: a pull past the top of the body turns to
    /// it (MISC-18; no button).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<Neighbour>,
    /// The conversation below it in the list, if any: a pull past the end of the body turns to
    /// it (MISC-18; no button).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<Neighbour>,
    /// A short pull past the top of the body (MISC-57): syncs the thread's account and reads
    /// its bodies again. A longer pull turns to [`Reader::previous`]. TalkBack's custom action.
    pub refresh: Button,
    /// The user's reload is not answered yet: its spinner shows until the thread's bodies are
    /// fetched (or failed), or 15 s pass (FLOW-8). Background sync never sets it.
    pub refreshing: bool,
    /// Where it is in the list (`2 of 14`); not drawn since the pager went (MISC-5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<String>,
    /// Its messages, oldest first.
    pub messages: Vec<ReaderMessage>,
}

/// A conversation beside the open one in the list (MISC-18).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Neighbour {
    /// Opens it (`open_thread`): what a pull past that end does, and TalkBack's and VoiceOver's
    /// custom action.
    pub open: Button,
    /// Its senders, as its list row shows them: the peek drawn while it slides in.
    pub sender: String,
    /// Its subject, as its list row shows it.
    pub subject: String,
    /// Its newest message's date, short, as its list row shows it.
    pub date: String,
}

/// A message of the open thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReaderMessage {
    /// The message.
    pub message: MessageId,
    /// The sender, in full (`Name <address>`).
    pub from: String,
    /// The recipients (`To` and `Cc`), in full.
    pub to: String,
    /// The date, short.
    pub date: String,
    /// Whether the body shows.
    pub expanded: bool,
    /// Expands or collapses it.
    pub toggle: ActionId,
    /// The start of the text, for a collapsed message.
    pub snippet: String,
    /// The key of the body's blocks, once downloaded (expanded messages only; FLOW-15). It names
    /// one exact list of blocks, their action IDs included: another list, or the same one built
    /// again after it left the screen, gets another key, and a key is never given again. The app
    /// keeps the blocks it was sent by key and draws them while a frame names the key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_key: Option<String>,
    /// The body as blocks (an HTML body's document, or the plain text's paragraphs with its
    /// signature and quote folded), only in the first frame that names its `body_key` (and after
    /// `missing_bodies`): a frame without a change carries none. An app that does not hold the
    /// blocks of a `body_key` sends `missing_bodies`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<Vec<DocBlock>>,
    /// Why the body is missing (FLOW-16): nothing for its first 300 ms, then `Loading…` for at
    /// least 400 ms; *Waiting for the connection* while its account is offline; a download error
    /// that says a pull down tries again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// The message is expanded and its body is not drawn (FLOW-16): the app draws a placeholder
    /// of at least one height under the header, holding `status` if any, so the card keeps its
    /// place while the body loads.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub placeholder: bool,
    /// Its attachments.
    pub attachments: Vec<Attachment>,
    /// *Save all*, with two attachments or more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub save_all: Option<Button>,
    /// Whether the body's own pictures show, and the button that changes it for the sender,
    /// when the body has any (`show_images_from`; nothing remote ever loads).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub images: Option<ImagesBar>,
    /// *Links (N)*: every link target in the body, in full; a tap shows it before it opens.
    pub links: Vec<Button>,
    /// What can be done with this message alone (MISC-44, `app_front::message_actions`): reply,
    /// reply all, forward, read or unread, star or unstar, trash; a draft has edit and discard,
    /// and the conversation stays; archive comes before trash. A tap is a `tap` of the button's
    /// action. Not drawn as a row: a long press on the card lists them (MISC-44e). A card has no
    /// swipes: in the reader a horizontal drag closes the message or scrolls a wide block.
    #[serde(default)]
    pub actions: Vec<Button>,
}

/// A block of a message body (`app_core::document::Block`, cleaned, with action IDs).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DocBlock {
    /// A run of text; `\n` in a span is a line break.
    Paragraph {
        /// The text.
        spans: Vec<DocSpan>,
    },
    /// A heading, 1 to 6.
    Heading {
        /// 1 to 6.
        level: u8,
        /// The text.
        spans: Vec<DocSpan>,
    },
    /// A list.
    List {
        /// Numbered.
        ordered: bool,
        /// The first item's number.
        start: u32,
        /// The items, each a list of blocks.
        items: Vec<Vec<DocBlock>>,
    },
    /// Quoted blocks.
    Quote {
        /// The quoted blocks.
        blocks: Vec<DocBlock>,
    },
    /// Monospace text with its spacing kept, line by line.
    Preformatted {
        /// The lines.
        lines: Vec<String>,
    },
    /// A data table.
    Table {
        /// The rows, each a list of cells.
        rows: Vec<Vec<DocCell>>,
    },
    /// A horizontal rule.
    Rule,
    /// Quoted earlier messages or a signature, folded until tapped.
    Fold {
        /// `Quoted text` or `Signature`.
        label: String,
        /// Whether it is open.
        expanded: bool,
        /// Opens or folds it.
        toggle: ActionId,
        /// What it holds, while open.
        blocks: Vec<DocBlock>,
    },
}

/// A table cell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DocCell {
    /// A header cell.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub header: bool,
    /// The text.
    pub spans: Vec<DocSpan>,
}

/// Text with one style.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DocSpan {
    /// The text.
    pub text: String,
    /// Bold.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bold: bool,
    /// Italic (also an image's alt text).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub italic: bool,
    /// Monospace.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub code: bool,
    /// Struck through.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub strike: bool,
    /// A search word, while a search is open.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hit: bool,
    /// A link: a tap shows its full target first (the text may say something else).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<ActionId>,
    /// A picture of the message, shown in place of `text` (its alt text) while the sender's
    /// pictures show.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<InlineImage>,
    /// A link's marker (MISC-28): its number in *Links*, drawn small and raised in the link colour. A marker span has
    /// no text of its own, so nothing a sender writes can pass for one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<u32>,
}

/// A link's full target, before it opens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LinkSheet {
    /// The target, in full.
    pub url: String,
    /// *Open* in the browser (a `mailto:` link opens a new draft instead).
    pub open: Button,
    /// *Copy* the target.
    pub copy: Button,
    /// Closes the sheet.
    pub close: Button,
}

/// A list of actions on one thing, drawn as a bottom sheet (TCH-4): a folder's actions today.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ActionSheet {
    /// What the actions act on (a folder's name): plain text, never interpreted.
    pub title: String,
    /// The actions in order, each with its icon and its text label; a tap closes the sheet and
    /// runs it.
    pub items: Vec<Button>,
    /// Dismisses the sheet without running anything.
    pub close: Button,
}

/// An attachment of a received message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Attachment {
    /// The MIME part.
    pub part: usize,
    /// The file name.
    pub name: String,
    /// The MIME type.
    pub mime: String,
    /// The size, for people (`12 KB`).
    pub size: String,
    /// Shows it in the app ([`Preview`]).
    pub open: ActionId,
    /// Saves it through the system's file picker.
    pub save: ActionId,
}

/// The pictures of a message body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ImagesBar {
    /// Whether they show.
    pub shown: bool,
    /// `Pictures in this message are hidden.`, or that they show.
    pub text: String,
    /// *Show images from …* or *Hide images from …*.
    pub toggle: Button,
}

/// A picture carried in the message (`cid:`), drawn from the body's blob.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InlineImage {
    /// The body's blob key (`blob`'s `inline` request).
    pub blob: String,
    /// The part's Content-ID.
    pub cid: String,
}

/// How an attachment is shown in the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PreviewKind {
    /// Decoded by the host (`blob`'s `image` request: width, height, RGBA).
    Image,
    /// Cleaned text from the host (`blob`'s `text` request: UTF-8).
    Text,
    /// PDF pages rendered by the host (`blob`'s `pdf_pages`, then `pdf_page` for each page and
    /// tile; ADR 0012).
    Pdf,
    /// Not shown; it can be saved.
    None,
}

/// A received attachment, shown in the app. There is no "open with": other apps get it only
/// through *Save*.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Preview {
    /// The file name.
    pub name: String,
    /// The MIME type and the size.
    pub detail: String,
    /// How to show it.
    pub kind: PreviewKind,
    /// The body's blob key.
    pub blob: String,
    /// The attachment's MIME part.
    pub part: usize,
    /// What to say instead of the content (no preview for this type).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// What to say when the host cannot load the content (a picture, a page or the text).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<String>,
    /// *Save*.
    pub save: Button,
    /// Closes it.
    pub close: Button,
}

/// The settings page (TCH-6): on a compact window the root lists the sections and a section
/// shows its groups alone; wider windows show the sections as tabs above the open one's groups.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SettingsPage {
    /// The open section (`accounts`, `rules`, `appearance`, `general`, `notifications`,
    /// `keys`), or `index` at the root of a compact window.
    pub section: String,
    /// The sections as tabs on medium and expanded windows (empty on compact); a tap opens one
    /// (`open_settings`, or the About screen).
    pub tabs: Vec<Choice>,
    /// The root's list of sections on a compact window (empty elsewhere and inside a section).
    pub sections: Vec<SettingsEntry>,
    /// The open section's rows, under captions.
    pub groups: Vec<SettingsGroup>,
    /// Under *Appearance*: sample rows of the message list in the chosen density (MISC-25).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<ListPreview>,
}

/// Sample rows of the message list (MISC-25), drawn as the list draws its rows. They are no
/// one's mail and do nothing: every action of theirs is a no-op.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ListPreview {
    /// The caption (`Preview`).
    pub title: String,
    /// The list's density, as `List::density`.
    pub density: Density,
    /// The rows.
    pub rows: Vec<Row>,
}

/// An entry of the settings root: a section, or *About*.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SettingsEntry {
    /// Its glyph (`person`, `keyboard`).
    pub icon: String,
    /// Its name (`Rules`).
    pub label: String,
    /// A line under it (`2 account(s)`, `No keyboard attached`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// Drawn subdued, as secondary: the keyboard's entry while none is attached.
    pub folded: bool,
    /// Opens it (`open_settings`, or the About screen).
    pub action: ActionId,
}

/// Rows of the settings page under one caption.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SettingsGroup {
    /// The caption (`Background & notifications`).
    pub title: String,
    /// What the group is about, if it needs saying.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// Its rows.
    pub rows: Vec<SettingRow>,
}

/// One setting, an account or a link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SettingRow {
    /// What it is (`Undo send`, an account's address).
    pub label: String,
    /// Its current value or state, as text.
    pub value: String,
    /// A line under it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// The values to choose from (segmented buttons; the current one selected). A tap sets it.
    pub choices: Vec<Choice>,
    /// Buttons (*Test*, *Password*, *Remove*, *Add an account*, a link).
    pub actions: Vec<Button>,
}

/// The kind of a setup field: chooses the keyboard and the autofill hints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {
    /// An email address (autofill: email address, username).
    Email,
    /// A name (autofill: person name).
    Name,
    /// A server, `host:port` (no autofill, no autocorrect).
    Server,
    /// A password (masked; autofill: password).
    Password,
    /// A short code to type (no autofill, no autocorrect, capitals).
    Code,
    /// Text of several lines, such as a signature: Return starts a new line (no autofill).
    Multiline,
}

/// A text field of the account setup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SetupField {
    /// Which field (`text` events name it).
    pub field: Field,
    /// Its label.
    pub label: String,
    /// The placeholder.
    pub hint: String,
    /// The keyboard and the autofill hints.
    pub input: InputKind,
    /// Its text. Always empty for the password, whose `version` changes when the host must
    /// clear it.
    pub value: TextValue,
}

/// A provider to choose in the first step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PresetChoice {
    /// `Gmail`, `Hostinger Mail`, `Other IMAP / SMTP`.
    pub label: String,
    /// What it needs (`Needs an App Password`).
    pub hint: String,
    /// Whether it is chosen.
    pub selected: bool,
    /// Chooses it.
    pub action: ActionId,
}

/// The account setup (over the panes; Back goes a step back, then closes it): provider →
/// address → password → test → sync, like the desktop's wizard. Also the password form of an
/// existing account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SetupSheet {
    /// `Add an account` or `Change the password`.
    pub title: String,
    /// The step (`2 / 4  Address`, or the account's address).
    pub step: String,
    /// The providers, in the first step; the addresses in *Sending addresses*, a tap edits one.
    pub presets: Vec<PresetChoice>,
    /// The text fields of the step.
    pub fields: Vec<SetupField>,
    /// A line to read (where the password goes, what *Find servers* found, the test's result).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// What is wrong (an invalid address, a failed login).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// A caution to read before going on, drawn above the fields: a pairing that a
    /// `dail://pair` link opened, and the server it names (SRV-QR2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    /// Certificate fingerprints to compare (*Connect to a dail server*): the one the server
    /// offers, and with a mismatch the pairing link's too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fingerprints: Vec<Fingerprint>,
    /// Whether it waits for the server (a spinner).
    pub busy: bool,
    /// The step's buttons, the main one last (*Next*, *Add and test*, *Sync now*, …).
    pub actions: Vec<Button>,
    /// *Back* or *Cancel*.
    pub back: Button,
}

/// A SHA-256 certificate fingerprint as the user compares it: groups of four hex digits, a line
/// each of `lines`, drawn in a monospace font (selectable, so it can be copied).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Fingerprint {
    /// What it is (`Fingerprint`, `In the pairing link`).
    pub label: String,
    /// Its lines.
    pub lines: Vec<String>,
}

/// A text field's content. The host reloads its field only when `version` changes, so a frame
/// never overwrites what the IME is composing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TextValue {
    /// The text.
    pub text: String,
    /// Changes whenever the presenter replaces the text (another draft, an edit from elsewhere,
    /// addresses taken from the typed text).
    pub version: u64,
}

/// An address in a recipient field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Chip {
    /// The address, in full (`Name <address>`).
    pub label: String,
    /// Removes it from the field.
    pub remove: ActionId,
}

/// `To`, `Cc` or `Bcc`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Recipients {
    /// Which field (`text` and `blur` events name it).
    pub field: Field,
    /// `To`, `Cc` or `Bcc`.
    pub label: String,
    /// Its addresses.
    pub chips: Vec<Chip>,
    /// What is typed and not yet an address.
    pub input: TextValue,
    /// Contacts matching the typed text; a tap adds one.
    pub suggestions: Vec<Button>,
}

/// One of the addresses a draft can be sent from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Choice {
    /// The address.
    pub label: String,
    /// Whether it is the draft's.
    pub selected: bool,
    /// Chooses it (`set_draft_from`).
    pub action: ActionId,
}

/// The original below a reply or a forward: read-only, folded until tapped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct QuoteFold {
    /// What the folded quote says (`Quoted message`, `Forwarded message`).
    pub label: String,
    /// The attribution or the forward header, line by line, while expanded.
    pub header: Vec<String>,
    /// Whether it is expanded.
    pub expanded: bool,
    /// Expands or folds it.
    pub toggle: ActionId,
}

/// The open draft, editable unless a send is scheduled or under way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Composer {
    /// The draft.
    pub draft: DraftId,
    /// `New message`, `Reply` or `Forward`.
    pub title: String,
    /// `saved`, `saving…`, `sending in 7 s`, …
    pub status: String,
    /// Whether the fields take typing (not while a send is scheduled or leaving).
    pub editable: bool,
    /// The sending address.
    pub from: String,
    /// The account's addresses, with two or more (a menu on `from`).
    pub from_choices: Vec<Choice>,
    /// `To`, `Cc` and `Bcc`.
    pub recipients: Vec<Recipients>,
    /// The subject.
    pub subject: TextValue,
    /// The body (the quote stays below it).
    pub body: TextValue,
    /// The original, for a reply or a forward.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<QuoteFold>,
    /// The attached files, in order.
    pub attachments: Vec<OutgoingFile>,
    /// What went wrong: a failed send (with its hint), a failed save.
    pub problems: Vec<String>,
    /// *Attach files* (`pick_files`) and *Discard*, while the draft is editable.
    pub actions: Vec<Button>,
}

/// A file attached to the open draft.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OutgoingFile {
    /// The file name recipients see.
    pub name: String,
    /// `checking…`, the size, or why it cannot be sent.
    pub detail: String,
    /// Whether the check failed (the draft cannot be sent with it).
    pub failed: bool,
    /// Removes it from the draft, while the draft is editable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remove: Option<ActionId>,
}

/// A problem and the action that may fix it, or news (`info`) with what to do about it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Banner {
    /// What went wrong, or the news.
    pub text: String,
    /// What it probably means and what to do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// The fix, or the main answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<Button>,
    /// A second, lesser button (*No thanks*, *Skip*).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dismiss: Option<Button>,
    /// News, not a problem: drawn in neutral colours without the warning sign.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub info: bool,
}

/// A short message at the bottom.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Snackbar {
    /// The message.
    pub text: String,
    /// Its button (Undo).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<Button>,
}

/// The command palette: the registry's commands, mailboxes and recent threads, then the
/// second steps of `app_front::palette`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PaletteSheet {
    /// The second step's question (`Move to which mailbox?`), if in one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// The input's placeholder.
    pub hint: String,
    /// The typed text (`text` events name the `query` field).
    pub query: TextValue,
    /// The rows, under captions (one untitled section with a query or in a step).
    pub sections: Vec<PaletteSection>,
    /// Leaves the step, else closes the palette.
    pub close: Button,
}

/// Rows of the palette under one caption.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PaletteSection {
    /// The caption (`Recent`, `Mail`, `Mailboxes`, …); empty for a ranked list.
    pub title: String,
    /// Its rows.
    pub rows: Vec<PaletteRow>,
}

/// One choice in the palette.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PaletteRow {
    /// The main label.
    pub title: String,
    /// The second label (a category, an account, the senders).
    pub detail: String,
    /// The key binding, for a hardware keyboard.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys: Option<String>,
    /// Chooses it.
    pub action: ActionId,
}

/// A query's result, read-only: a view people read (`sections`), or its raw JSON (`lines`) after
/// *Raw data* (MISC-22). Email content in it is untrusted data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ResultView {
    /// The command's title.
    pub title: String,
    /// Says that it is read-only and untrusted.
    pub note: String,
    /// The view, top to bottom; empty while raw.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sections: Vec<ResultSection>,
    /// The result (pretty JSON), line by line; only while raw.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<String>,
    /// *Raw data*, or *View* while raw.
    pub raw: Button,
    /// Closes it.
    pub close: Button,
}

/// A group of a result's fields and rows under an optional caption.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ResultSection {
    /// The caption.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Labelled values.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<ResultField>,
    /// Rows, drawn in the list's style.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rows: Vec<ResultRow>,
}

/// A labelled value of a result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ResultField {
    /// The label; empty for a line of text alone.
    pub label: String,
    /// The value.
    pub value: String,
}

/// A row of a result: a thread, a mailbox, a contact, a pending change, a check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ResultRow {
    /// The first line.
    pub title: String,
    /// The second line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The trailing text (a date, counts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<String>,
    /// `unread`, `starred`, `pinned`, `attachment`, `passed`, `failed` or `pending`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marks: Vec<String>,
    /// A tap closes the result and opens the thread or the mailbox.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<ActionId>,
}
