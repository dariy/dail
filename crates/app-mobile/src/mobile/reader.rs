//! The reader: the open thread's messages, collapsed and expanded, with HTML bodies drawn from
//! `app_core::document` and plain text with its folds (`app_front::fold`); the toolbar, the
//! previous and next conversation, *Links (N)*, and the sheet that shows a link's full target
//! before it opens.
//!
//! Everything here is email content: only displayed, never interpreted. Every string goes
//! through `app_front::text`.

use std::collections::HashMap;

use app_core::document::{Block, Document, FoldKind, Span};
use app_core::{AppState, BodyState, Command, MessageId, ThreadSummary, listing};
use app_front::body::{self, Body};
use app_front::i18n::{self, Key};
use app_front::message_actions::{self, MessageAction};
use app_front::text::{clean, clean_lines};
use app_front::{fold, format, highlight, palette};

use super::{Act, Mobile, RowText};
use crate::event::{External, SaveFile};
use crate::frame::{
    Attachment, Button, DocBlock, DocCell, DocSpan, ImagesBar, InlineImage, LinkSheet, Neighbour,
    Preview, PreviewKind, Reader, ReaderMessage,
};
use crate::request::Request;

/// One line of untrusted text per line, joined again: line breaks stay, nothing else unsafe.
fn clean_text(text: &str) -> String {
    clean_lines(text).join("\n")
}

/// What a fold says.
fn fold_label(kind: FoldKind) -> &'static str {
    match kind {
        FoldKind::Quote => i18n::s(Key::QuotedTextX),
        FoldKind::Signature => i18n::s(Key::SignatureX),
    }
}

/// How long a missing body shows nothing before *Loading…* (FLOW-16): a body that comes sooner
/// appears without a flash.
pub(super) const LOADING_AFTER_MS: i64 = 300;
/// How long *Loading…* stays once shown, even if the body comes sooner (FLOW-16).
pub(super) const LOADING_FOR_MS: i64 = 400;

/// The moments of an expanded message whose body is not drawn yet (FLOW-16), kept by the
/// presenter while it is: the state holds no time a fetch started.
#[derive(Debug, Clone, Copy)]
pub(super) struct Loading {
    /// The first frame that showed the message expanded without its body.
    seen: i64,
    /// The frame that first said *Loading…*, if one did.
    shown: Option<i64>,
}

impl Loading {
    /// When the placeholder next changes with the clock alone: *Loading…* appears, or may end.
    pub(super) fn changes_at(&self) -> i64 {
        match self.shown {
            None => self.seen.saturating_add(LOADING_AFTER_MS),
            Some(at) => at.saturating_add(LOADING_FOR_MS),
        }
    }
}

/// The bodies the app holds (FLOW-15): an expanded body's blocks cross once, under a key, and
/// later frames name the key only.
///
/// A key names one exact list of blocks, action IDs included. The blocks are built in every
/// frame (which keeps their actions' IDs, FLOW-6) and compared with those the key names; any
/// difference (the fold state, the pictures, the search words, the language, a link's ID, the
/// body itself) gets a new key. A key is never given again, and starts with the presenter's
/// first moment, so the blocks an app holds under a key are always the ones the frame shows,
/// and their action IDs work while a frame names it. A message that leaves the screen loses its
/// key: its blocks cross again when it comes back.
#[derive(Debug)]
pub(super) struct Sent {
    /// The clock when the presenter was made: keys of another presenter never match.
    epoch: i64,
    /// The number of the latest key.
    last: u64,
    /// Per message on screen: its body's key and the blocks the key names.
    keys: HashMap<MessageId, (String, Vec<DocBlock>)>,
    /// The messages whose body the frame being built shows.
    shown: Vec<MessageId>,
    /// The app is missing blocks (`missing_bodies`): the next frame carries every body.
    resend: bool,
}

impl Sent {
    pub(super) fn new(epoch: i64) -> Self {
        Self {
            epoch,
            last: 0,
            keys: HashMap::new(),
            shown: Vec::new(),
            resend: false,
        }
    }

    /// The next frame carries the blocks of every body on screen.
    pub(super) const fn resend(&mut self) {
        self.resend = true;
    }

    /// The key of `message`'s body `blocks`, and the blocks if the app may not hold them.
    fn key(
        &mut self,
        message: MessageId,
        blocks: Vec<DocBlock>,
    ) -> (String, Option<Vec<DocBlock>>) {
        self.shown.push(message);
        if let Some((key, held)) = self.keys.get(&message)
            && *held == blocks
        {
            return (key.clone(), self.resend.then_some(blocks));
        }
        self.last += 1;
        let key = format!("{}-{}", self.epoch, self.last);
        self.keys.insert(message, (key.clone(), blocks.clone()));
        (key, Some(blocks))
    }

    /// The frame is built: the keys of bodies it does not show are forgotten.
    pub(super) fn end_frame(&mut self) {
        let shown = std::mem::take(&mut self.shown);
        self.keys.retain(|message, _| shown.contains(message));
        self.resend = false;
    }
}

/// Builds a message's blocks, adding the action IDs of its links and folds.
struct Doc<'a> {
    mobile: &'a mut Mobile,
    message: MessageId,
    words: &'a [String],
    /// The body's blob, while the sender's pictures show.
    images: Option<&'a str>,
}

impl Doc<'_> {
    fn blocks(&mut self, blocks: &[Block]) -> Vec<DocBlock> {
        blocks.iter().map(|b| self.block(b)).collect()
    }

    fn block(&mut self, block: &Block) -> DocBlock {
        match block {
            Block::Paragraph { spans } => DocBlock::Paragraph {
                spans: self.spans(spans),
            },
            Block::Heading { level, spans } => DocBlock::Heading {
                level: *level,
                spans: self.spans(spans),
            },
            Block::List {
                ordered,
                start,
                items,
            } => DocBlock::List {
                ordered: *ordered,
                start: *start,
                items: items.iter().map(|item| self.blocks(item)).collect(),
            },
            Block::Quote { blocks } => DocBlock::Quote {
                blocks: self.blocks(blocks),
            },
            Block::Preformatted { text } => DocBlock::Preformatted {
                lines: clean_lines(text),
            },
            Block::Table { rows } => DocBlock::Table {
                rows: rows
                    .iter()
                    .map(|row| {
                        row.iter()
                            .map(|cell| DocCell {
                                header: cell.header,
                                spans: self.spans(&cell.spans),
                            })
                            .collect()
                    })
                    .collect(),
            },
            Block::Rule => DocBlock::Rule,
            Block::Fold { kind, blocks } => {
                let message = self.message;
                self.fold(*kind, |doc| doc.blocks(blocks), message)
            }
        }
    }

    /// A fold, its blocks built only while it is open.
    fn fold(
        &mut self,
        kind: FoldKind,
        inner: impl FnOnce(&mut Self) -> Vec<DocBlock>,
        message: MessageId,
    ) -> DocBlock {
        let expanded = self.mobile.folds.contains(&(message, kind));
        let toggle = self.mobile.add(Act::Fold(message, kind));
        DocBlock::Fold {
            label: fold_label(kind).to_owned(),
            expanded,
            toggle,
            blocks: if expanded { inner(self) } else { Vec::new() },
        }
    }

    /// Spans with their link actions, cut at the search words. An inline image shows as its
    /// alt text, or as itself while the sender's pictures show.
    fn spans(&mut self, spans: &[Span]) -> Vec<DocSpan> {
        let mut out = Vec::new();
        for span in spans {
            let link = span
                .link
                .as_ref()
                .map(|url| self.mobile.add(Act::Link(url.clone())));
            let image = span
                .image
                .as_ref()
                .zip(self.images)
                .map(|(cid, blob)| InlineImage {
                    blob: blob.to_owned(),
                    // A Content-ID with unsafe characters is cleaned like any text from mail
                    // (and then finds no part).
                    cid: clean(cid),
                });
            let style = DocSpan {
                text: String::new(),
                bold: span.bold,
                italic: span.italic || span.image.is_some(),
                code: span.code,
                strike: span.strike,
                hit: false,
                link,
                image,
                note: None,
            };
            out.extend(self.marked(&span.text, &style));
            // The link's marker, a span of its own (MISC-28).
            if let Some(number) = span.note {
                out.push(DocSpan {
                    link,
                    note: Some(number),
                    ..DocSpan::default()
                });
            }
        }
        out
    }

    /// `text` in `style`, cut where the search words are.
    fn marked(&self, text: &str, style: &DocSpan) -> Vec<DocSpan> {
        highlight::pieces(text, self.words)
            .into_iter()
            .filter(|(piece, _)| !piece.is_empty())
            .map(|(piece, hit)| DocSpan {
                text: clean_text(piece),
                hit,
                ..style.clone()
            })
            .collect()
    }

    /// Plain text: its paragraphs, then the signature and the quote folded.
    fn plain(&mut self, text: &str) -> Vec<DocBlock> {
        let folded = fold::split(text);
        let mut out = self.paragraphs(folded.main);
        for (kind, part) in [
            (FoldKind::Signature, folded.signature),
            (FoldKind::Quote, folded.quote),
        ] {
            if let Some(part) = part {
                let message = self.message;
                out.push(self.fold(kind, |doc| doc.paragraphs(part), message));
            }
        }
        if out.is_empty() {
            out.push(DocBlock::Paragraph {
                spans: vec![DocSpan {
                    text: i18n::s(Key::NoText).to_owned(),
                    italic: true,
                    ..DocSpan::default()
                }],
            });
        }
        out
    }

    /// Text split at blank lines into paragraphs.
    fn paragraphs(&self, text: &str) -> Vec<DocBlock> {
        let mut out = Vec::new();
        let mut current: Vec<&str> = Vec::new();
        let flush = |current: &mut Vec<&str>, out: &mut Vec<DocBlock>| {
            if !current.is_empty() {
                let text = current.join("\n");
                out.push(DocBlock::Paragraph {
                    spans: self.marked(&text, &DocSpan::default()),
                });
                current.clear();
            }
        };
        for line in text.lines() {
            if line.trim().is_empty() {
                flush(&mut current, &mut out);
            } else {
                current.push(line.trim_end());
            }
        }
        flush(&mut current, &mut out);
        out
    }
}

/// The *Links* entries of a body, label and target (MISC-28): a document's numbered links as `¹ url — title` (the
/// marker repeated, then the full target, then the link's text if it has any), else the targets found in the text.
fn link_entries(body: &Body, document: Option<&Document>) -> Vec<(String, String)> {
    match document.filter(|d| !d.notes().is_empty()) {
        Some(document) => document
            .notes()
            .into_iter()
            .map(|note| {
                let mut label = format!(
                    "{} {}",
                    app_front::format::superscript(note.number),
                    clean(&note.url)
                );
                if !note.title.is_empty() {
                    label.push_str(" — ");
                    label.push_str(&clean(&note.title));
                }
                (label, note.url)
            })
            .collect(),
        None => link_targets(body, document)
            .into_iter()
            .map(|url| (clean(&url), url))
            .collect(),
    }
}

/// The link targets of a body: the document's, else those found in the text.
fn link_targets(body: &Body, document: Option<&Document>) -> Vec<String> {
    match document {
        Some(document) => {
            let mut links: Vec<String> = document.links().into_iter().map(str::to_owned).collect();
            for url in body::links(&body.text) {
                if !links.contains(&url) {
                    links.push(url);
                }
            }
            links
        }
        None => body::links(&body.text),
    }
}

/// Whether a link target may be opened: `http`, `https` or `mailto` (the document keeps no
/// other kind, and the text scan finds no other kind; this holds the line).
fn openable(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    ["https://", "http://", "mailto:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme))
}

impl Mobile {
    /// The open thread; its toolbar draws `budget` buttons as icons (TCH-2), and ends with the
    /// palette when `palette` (the top bar's search is not on screen, TCH-1).
    pub(super) fn reader(
        &mut self,
        state: &AppState,
        budget: usize,
        palette: bool,
    ) -> Option<Reader> {
        let Some(thread) = state.view.thread.and_then(|id| state.threads.get(&id)) else {
            self.loading.clear();
            return None;
        };
        let now = self.now_ms();
        let waiting = app_front::status::waiting_for_connection(state, thread.account);
        // The expanded messages whose body is not drawn in this frame (FLOW-16).
        let mut placeholders = Vec::new();
        let envelopes: Vec<_> = thread
            .messages
            .iter()
            .filter_map(|id| state.messages.get(id))
            .collect();
        // PAR-1: the thread's actions, then Reply. TCH-2: Reply is primary here, and the read
        // toggle is not (opening the message reads it), so a phone's four icons are Archive,
        // Trash, *Move…* and Reply.
        let mut items: Vec<_> = app_front::actions::thread_actions(state, &[thread.id])
            .into_iter()
            .map(|entry| {
                let primary =
                    entry.primary && !matches!(entry.label, Key::MarkRead | Key::MarkUnread);
                (self.action_button(entry), primary)
            })
            .collect();
        if let Some(message) = palette::newest_message(state, thread.id) {
            let reply = self.button(
                "reply",
                i18n::s(Key::Reply),
                Act::Run(Command::Reply {
                    message,
                    body: None,
                }),
            );
            items.push((reply, true));
        }
        if palette {
            items.push((self.palette_button(), false));
        }
        let (actions, overflow) = super::split(items, budget);
        let (previous, next, position) = self.neighbours(state, thread.id);
        let words = state
            .view
            .search
            .as_deref()
            .map(highlight::words)
            .unwrap_or_default();
        let mut out = Vec::new();
        for message in envelopes {
            let expanded = listing::is_expanded(state, thread, message);
            let toggle = self.add(Act::Run(if expanded {
                Command::CollapseMessages {
                    ids: vec![message.id],
                }
            } else {
                Command::ExpandMessages {
                    ids: vec![message.id],
                }
            }));
            let loaded = self.bodies.get(message.id).cloned();
            let snippet = loaded
                .as_ref()
                .map(|b| fold::split(&b.text).main)
                .and_then(|text| text.lines().find(|l| !l.trim().is_empty()))
                .or(message.snippet.as_deref())
                .unwrap_or_default()
                .trim()
                .chars()
                .take(120)
                .collect::<String>();
            let blob = match &message.body {
                BodyState::Fetched { blob } => Some(blob.clone()),
                _ => None,
            };
            let sender = message
                .from
                .first()
                .map(|a| a.email.clone())
                .unwrap_or_default();
            let pictures = loaded
                .as_ref()
                .and_then(|b| b.shown(state, message.id))
                .is_some_and(|d| !d.images().is_empty());
            let shown = pictures && state.settings.shows_images_from(&sender);
            // FLOW-16: *Loading…*, once shown, stays its time even if the body has come.
            let held = self
                .loading
                .get(&message.id)
                .and_then(|l| l.shown)
                .is_some_and(|at| now < at.saturating_add(LOADING_FOR_MS));
            let (body_key, body, status) = match (expanded, &loaded, &message.body) {
                (false, _, _) => (None, None, None),
                (true, Some(_), _) if held => {
                    placeholders.push(message.id);
                    (None, None, Some(i18n::s(Key::Loading).to_owned()))
                }
                (true, Some(loaded), _) => {
                    let mut doc = Doc {
                        mobile: self,
                        message: message.id,
                        words: &words,
                        images: blob.as_deref().filter(|_| shown),
                    };
                    let blocks = match loaded.shown(state, message.id) {
                        Some(document) => doc.blocks(&document.blocks),
                        None => doc.plain(loaded.text.trim_end()),
                    };
                    let (key, blocks) = self.sent.key(message.id, blocks);
                    (Some(key), blocks, None)
                }
                // MISC-57: a pull on the open message fetches its failed bodies again.
                (true, None, BodyState::Failed { error }) => {
                    let error = clean(error);
                    let error = error.trim_end_matches('.');
                    (
                        None,
                        None,
                        Some(i18n::f(Key::BodyFailedPull, &[("error", error)])),
                    )
                }
                (true, None, _) => {
                    placeholders.push(message.id);
                    let loading = self.loading.entry(message.id).or_insert(Loading {
                        seen: now,
                        shown: None,
                    });
                    let status = if waiting {
                        Some(i18n::s(Key::WaitingForConnection))
                    } else if now >= loading.seen.saturating_add(LOADING_AFTER_MS) {
                        loading.shown.get_or_insert(now);
                        Some(i18n::s(Key::Loading))
                    } else {
                        None
                    };
                    (None, None, status.map(str::to_owned))
                }
            };
            let placeholder = expanded && body_key.is_none();
            let links = match (&loaded, expanded && !held) {
                (Some(loaded), true) => link_entries(loaded, loaded.shown(state, message.id))
                    .into_iter()
                    .map(|(label, url)| Button {
                        icon: Some("link".to_owned()),
                        label,
                        action: self.add(Act::Link(url)),
                    })
                    .collect(),
                _ => Vec::new(),
            };
            let images = (expanded && !held && pictures && !sender.is_empty()).then(|| {
                let who = clean(&sender);
                let (text, label, cmd) = if shown {
                    (
                        i18n::s(Key::PicturesShown),
                        i18n::f(Key::HideImagesFrom, &[("who", &who)]),
                        Command::HideImagesFrom {
                            sender: sender.clone(),
                        },
                    )
                } else {
                    (
                        i18n::s(Key::PicturesHidden),
                        i18n::f(Key::ShowImagesFrom, &[("who", &who)]),
                        Command::ShowImagesFrom {
                            sender: sender.clone(),
                        },
                    )
                };
                ImagesBar {
                    shown,
                    text: text.to_owned(),
                    toggle: Button {
                        icon: Some(
                            if shown {
                                "visibility_off"
                            } else {
                                "visibility"
                            }
                            .to_owned(),
                        ),
                        label,
                        action: self.add(Act::Run(cmd)),
                    },
                }
            });
            // FLOW-16: a held body's attachments (and *Save all*) wait with it.
            let files = loaded
                .as_ref()
                .filter(|_| expanded && !held)
                .map(|b| b.attachments.clone())
                .unwrap_or_default();
            let mut attachments = Vec::new();
            for file in &files {
                let save = SaveFile {
                    part: file.part,
                    name: file.name.clone(),
                    mime: file.content_type.clone(),
                };
                attachments.push(Attachment {
                    part: file.part,
                    name: clean(&file.name),
                    mime: clean(&file.content_type),
                    size: format::size(file.size),
                    open: self.add(Act::Preview(message.id, file.part)),
                    save: self.add(Act::Save(blob.clone(), vec![save])),
                });
            }
            let save_all = (files.len() > 1).then(|| {
                let all = files
                    .iter()
                    .map(|file| SaveFile {
                        part: file.part,
                        name: file.name.clone(),
                        mime: file.content_type.clone(),
                    })
                    .collect();
                self.button(
                    "download",
                    &i18n::f(Key::SaveAllX, &[("n", &files.len().to_string())]),
                    Act::Save(blob.clone(), all),
                )
            });
            let to: Vec<String> = message
                .to
                .iter()
                .chain(&message.cc)
                .map(|a| clean(&format::full(a)))
                .collect();
            let actions = self.message_actions(
                state,
                message.id,
                loaded.as_ref().is_some_and(|b| b.plain.is_some()),
            );
            out.push(ReaderMessage {
                message: message.id,
                from: message.from.first().map_or_else(
                    || i18n::s(Key::NoSender).to_owned(),
                    |a| clean(&format::full(a)),
                ),
                to: to.join(", "),
                date: format::short_date(message.date_ms, now, self.zone()),
                expanded,
                toggle,
                snippet: clean(&snippet),
                body_key,
                body,
                status,
                placeholder,
                attachments,
                save_all,
                images,
                links,
                actions,
            });
        }
        self.loading.retain(|id, _| placeholders.contains(id));
        let close = self.button(
            "close",
            i18n::s(Key::CloseMessage),
            Act::CloseThread(thread.id),
        );
        let refresh = self.button("sync", i18n::s(Key::Refresh), Act::Reload(thread.account));
        Some(Reader {
            close,
            refresh,
            refreshing: self.pulling_on(thread.id),
            maximize: None,
            thread: thread.id,
            subject: match thread.subject.trim() {
                "" => i18n::s(Key::NoSubject).to_owned(),
                s => clean(s),
            },
            actions,
            overflow,
            previous,
            next,
            position,
            messages: out,
        })
    }

    /// The buttons of one message card (MISC-44): `app_front::message_actions`, with icons, and
    /// *Archive* (this message alone) before *Trash*.
    fn message_actions(&mut self, state: &AppState, message: MessageId, both: bool) -> Vec<Button> {
        let items = message_actions::message_actions(state, message, both);
        let mut actions = Vec::with_capacity(items.len() + 1);
        for item in items {
            let icon = match item.action {
                MessageAction::Reply => "reply",
                MessageAction::ReplyAll => "reply_all",
                MessageAction::Forward => "forward",
                MessageAction::MarkRead => "mark_email_read",
                MessageAction::MarkUnread => "mark_email_unread",
                MessageAction::Star | MessageAction::Unstar => "star",
                MessageAction::Trash | MessageAction::Discard => "delete",
                MessageAction::ShowPlainText | MessageAction::ShowHtml => "description",
                MessageAction::Edit | MessageAction::MakeRule => "edit",
            };
            if item.action == MessageAction::Trash {
                actions.push(self.button(
                    "archive",
                    i18n::s(Key::Archive),
                    Act::Run(Command::ArchiveThreads {
                        ids: Vec::new(),
                        messages: vec![message],
                    }),
                ));
            }
            let label = i18n::s(item.action.label());
            actions.push(self.button(icon, label, Act::Action(item.run)));
        }
        actions
    }

    /// The conversations above and below the open one in the list, and where it is.
    fn neighbours(
        &mut self,
        state: &AppState,
        thread: app_core::ThreadId,
    ) -> (Option<Neighbour>, Option<Neighbour>, Option<String>) {
        let rows = self.rows.get(state);
        let Some(at) = rows.iter().position(|r| *r == thread) else {
            return (None, None, None);
        };
        let total = rows.len();
        let previous = at.checked_sub(1).and_then(|i| rows.get(i)).copied();
        let next = rows.get(at + 1).copied();
        let previous = previous.and_then(|id| {
            self.neighbour(
                state,
                id,
                "expand_less",
                i18n::s(Key::PreviousConversationX),
            )
        });
        let next = next.and_then(|id| {
            self.neighbour(state, id, "expand_more", i18n::s(Key::NextConversationX))
        });
        (
            previous,
            next,
            Some(i18n::f(
                Key::NOfM,
                &[("n", &(at + 1).to_string()), ("m", &total.to_string())],
            )),
        )
    }

    /// A conversation beside the open one: what opens it, and its peek as its list row shows it.
    fn neighbour(
        &mut self,
        state: &AppState,
        id: app_core::ThreadId,
        icon: &str,
        label: &str,
    ) -> Option<Neighbour> {
        let thread = state.threads.get(&id)?;
        let text = RowText::of(
            &ThreadSummary::of(state, thread),
            thread,
            self.now_ms(),
            self.zone(),
        );
        Some(Neighbour {
            open: self.button(icon, label, Act::Run(Command::OpenThread { id })),
            sender: text.sender,
            subject: text.subject,
            date: text.date,
        })
    }

    /// The sheet of the tapped link, while open.
    pub(super) fn link_sheet(&mut self) -> Option<LinkSheet> {
        let url = self.link.clone()?;
        let open = self.button(
            "open_in_new",
            i18n::s(Key::Open),
            Act::OpenLink(url.clone()),
        );
        let copy = self.button(
            "content_copy",
            i18n::s(Key::Copy),
            Act::CopyLink(url.clone()),
        );
        let close = self.button("close", i18n::s(Key::Close), Act::Back);
        Some(LinkSheet {
            url: clean(&url),
            open,
            copy,
            close,
        })
    }

    /// *Open* on the link sheet: the browser for `http(s)`, a new draft for `mailto:`.
    pub(super) fn open_link(&mut self, url: &str, state: &AppState) -> Vec<Request> {
        self.link = None;
        if !openable(url) {
            return Vec::new();
        }
        if url
            .get(..7)
            .is_some_and(|s| s.eq_ignore_ascii_case("mailto:"))
        {
            return self.share(state, Some(url), &[], None, None, Vec::new());
        }
        self.externals.push(External::OpenUrl {
            url: url.to_owned(),
        });
        Vec::new()
    }

    /// *Copy* on the link sheet.
    pub(super) fn copy_link(&mut self, url: String) {
        self.link = None;
        self.externals.push(External::Copy { text: url });
        self.notify(i18n::s(Key::LinkCopied));
    }

    /// Opens or folds a message's quote or signature.
    pub(super) fn toggle_fold(&mut self, message: MessageId, kind: FoldKind) {
        if !self.folds.remove(&(message, kind)) {
            self.folds.insert((message, kind));
        }
    }
}

/// Text a preview carries at most.
const MAX_PREVIEW_BYTES: usize = 256 * 1024;

/// A text attachment's bytes as the preview shows them: UTF-8 (invalid sequences replaced),
/// at most 256 KiB, every line cleaned (`app_front::text`). The host answers `blob`'s `text`
/// request with it.
pub fn preview_text(bytes: &[u8]) -> String {
    let cut = bytes.len() > MAX_PREVIEW_BYTES;
    let text = String::from_utf8_lossy(bytes.get(..MAX_PREVIEW_BYTES).unwrap_or(bytes));
    let mut out = clean_text(&text);
    if cut {
        out.push_str("\n…");
    }
    out
}

/// How attachment `name` of type `mime` is shown: the picture formats `app_io::images` decodes,
/// PDF (ADR 0012), text but HTML (not shown as its source, as on the desktop). A file sent as
/// `application/octet-stream` is judged by its extension.
fn preview_kind(mime: &str, name: &str) -> PreviewKind {
    let mime = mime.trim().to_ascii_lowercase();
    let mime = mime.split(';').next().unwrap_or_default().trim();
    let by_type = match mime {
        "image/png" | "image/jpeg" | "image/jpg" | "image/pjpeg" | "image/gif" | "image/webp" => {
            PreviewKind::Image
        }
        "application/pdf" | "application/x-pdf" => PreviewKind::Pdf,
        _ if mime.starts_with("text/") && mime != "text/html" => PreviewKind::Text,
        _ => PreviewKind::None,
    };
    if mime != "application/octet-stream" {
        return by_type;
    }
    let extension = name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" => PreviewKind::Image,
        "pdf" => PreviewKind::Pdf,
        "txt" => PreviewKind::Text,
        _ => PreviewKind::None,
    }
}

impl Mobile {
    /// The attachment shown in the app, while open (and still in the open thread).
    pub(super) fn preview_view(&mut self, state: &AppState) -> Option<Preview> {
        let (message, part) = self.preview?;
        let blob = match state.messages.get(&message).map(|m| &m.body) {
            Some(BodyState::Fetched { blob }) => blob.clone(),
            _ => return None,
        };
        let file = self
            .bodies
            .get(message)?
            .attachments
            .iter()
            .find(|a| a.part == part)?
            .clone();
        let kind = preview_kind(&file.content_type, &file.name);
        let save = SaveFile {
            part,
            name: file.name.clone(),
            mime: file.content_type.clone(),
        };
        let save = self.button(
            "download",
            i18n::s(Key::Save),
            Act::Save(Some(blob.clone()), vec![save]),
        );
        let close = self.button("close", i18n::s(Key::Close), Act::Back);
        Some(Preview {
            name: clean(&file.name),
            detail: format!(
                "{} · {}",
                clean(&file.content_type),
                format::size(file.size)
            ),
            kind,
            blob,
            part,
            note: (kind == PreviewKind::None)
                .then(|| i18n::s(Key::DailDoesNotShowThisKindOf).to_owned()),
            failed: match kind {
                PreviewKind::Image => Some(i18n::s(Key::ThisPictureCouldNotBeShown)),
                PreviewKind::Pdf => Some(i18n::s(Key::ThisPageCouldNotBeShown)),
                PreviewKind::Text => Some(i18n::s(Key::TheFileCouldNotBeRead)),
                PreviewKind::None => None,
            }
            .map(str::to_owned),
            save,
            close,
        })
    }

    /// A path step of the palette as the system's pickers (PAR-4): the file picker for a
    /// draft, the save pickers for a message's attachments.
    pub(super) fn files(&mut self, files: palette::Files, state: &AppState) {
        match files {
            palette::Files::Attach(draft) => self.externals.push(External::PickFiles { draft }),
            palette::Files::Save(message) => {
                let blob = match state.messages.get(&message).map(|m| &m.body) {
                    Some(BodyState::Fetched { blob }) => Some(blob.clone()),
                    _ => None,
                };
                let files = self
                    .bodies
                    .get(message)
                    .map(|b| {
                        b.attachments
                            .iter()
                            .map(|file| SaveFile {
                                part: file.part,
                                name: file.name.clone(),
                                mime: file.content_type.clone(),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                self.save(blob, files);
            }
        }
    }

    /// *Save* or *Save all*: the host's pickers, with the names made safe by the host.
    pub(super) fn save(&mut self, blob: Option<String>, files: Vec<SaveFile>) {
        match blob {
            Some(blob) if !files.is_empty() => {
                self.externals.push(External::SaveFiles { blob, files });
            }
            _ => self.notify(i18n::s(Key::TheMessageIsNotDownloadedYet)),
        }
    }
}
