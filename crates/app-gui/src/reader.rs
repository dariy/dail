//! The reader: the open conversation, oldest message first, with its bodies.
//!
//! Bodies come from the shared body tracking (`app_front::body`): the shell submits its
//! background `get_thread {include_body: true}`. Everything shown here is email content and is
//! only displayed, never interpreted.

use app_front::i18n::Key;
use std::collections::HashSet;

use app_core::document::FoldKind;
use app_core::{AppState, BodyState, Command, Envelope, MessageId, Pane, Thread, listing};
use app_front::body::{Bodies, Body, links};
use app_front::{fold, format};
use app_theme::Icon;
use egui::Ui;

use crate::attachments::{self, AttachIo, Previews, Saver};
use crate::bridge::Request;
use crate::document::DocIo;
use crate::images::Images;
use crate::shell::External;
use crate::theme::Tokens;
use crate::ui;

/// The folds (quoted text, signatures) the user opened, per message. Presentation only, like
/// scrolling: not part of `AppState`.
#[derive(Debug, Default)]
pub struct Folds(HashSet<(MessageId, FoldKind)>);

impl Folds {
    /// Whether the user opened `message`'s fold of this kind.
    pub fn is_open(&self, message: MessageId, kind: FoldKind) -> bool {
        self.0.contains(&(message, kind))
    }

    /// Opens or closes it.
    pub fn toggle(&mut self, message: MessageId, kind: FoldKind) {
        if !self.0.remove(&(message, kind)) {
            self.0.insert((message, kind));
        }
    }
}

/// The button that opens or closes a fold; whether it was clicked.
pub fn fold_toggle(ui: &mut Ui, t: &Tokens, kind: FoldKind, open: bool) -> bool {
    let what = match kind {
        FoldKind::Quote => t.s(Key::QuotedText),
        FoldKind::Signature => t.s(Key::Signature),
    };
    let (label, icon) = if open {
        (t.f(Key::HideWhat, &[("what", what)]), Icon::UnfoldLess)
    } else {
        (t.f(Key::ShowWhat, &[("what", what)]), Icon::UnfoldMore)
    };
    let job = ui::icon_text(
        icon,
        &label,
        ui::font(&t.type_scale.body_sm),
        t.text_secondary,
    );
    let response = ui::ghost(ui, t, job);
    // The name keeps the dots it always had.
    let name = if open {
        label
    } else {
        format!("··· {label}")
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
    response.clicked()
}

/// Where the reader puts what the user asks for, and its caches.
pub struct ReaderIo<'a> {
    /// Inline images of the open conversation.
    pub images: &'a mut Images,
    /// The folds the user opened.
    pub folds: &'a mut Folds,
    /// The folder dialog for saving attachments.
    pub saver: &'a mut Saver,
    /// Attachment previews.
    pub previews: &'a mut Previews,
    /// Commands for the session.
    pub queue: &'a mut Vec<Request>,
    /// Requests outside the engine.
    pub externals: &'a mut Vec<External>,
    /// A palette step the toolbar asks for (*Move…*).
    pub ask: &'a mut Option<app_front::palette::Ask>,
    /// Scroll the conversation to its end this frame (a reply composer opened under it).
    pub scroll_to_end: bool,
}

/// Renders the open thread (or an empty-state hint).
pub fn show(
    ui: &mut Ui,
    t: &Tokens,
    state: &AppState,
    bodies: &Bodies,
    (now_ms, zone): (i64, format::Zone),
    io: ReaderIo<'_>,
) {
    let ReaderIo {
        images,
        folds,
        saver,
        previews,
        queue,
        externals,
        ask,
        scroll_to_end,
    } = io;
    let Some(thread) = state.view.thread.and_then(|id| state.threads.get(&id)) else {
        ui.add_space(t.m.frame.top_bar + t.m.space.xl);
        ui::empty_state(
            ui,
            t,
            t.s(Key::NoConversationOpen),
            &[
                ("j", t.s(Key::HintNext)),
                ("k", t.s(Key::HintPrevious)),
                ("Enter", t.s(Key::HintOpen)),
                ("Ctrl+K", t.s(Key::HintEverything)),
            ],
        );
        return;
    };
    // The draft open in the composer shows there, not again as the server's copy of it in the
    // conversation (a docked reply sits right under it).
    let composing = state.view.composer;
    let messages: Vec<&Envelope> = thread
        .messages
        .iter()
        .filter_map(|id| state.messages.get(id))
        .filter(|m| composing.is_none() || state.local_draft_of(m) != composing)
        .collect();
    let tool = Toolbar {
        state,
        thread: thread.id,
        messages: &messages,
    };
    if let Some(step) = toolbar(ui, t, &tool, queue) {
        *ask = Some(step);
    }
    ui.add_space(t.m.space.lg);
    let subject = if thread.subject.trim().is_empty() {
        t.s(Key::NoSubject)
    } else {
        &thread.subject
    };
    let title =
        ui.add(egui::Label::new(ui::job(&t.type_scale.headline_xl, subject, t.text_strong)).wrap());
    let region = egui::Id::unique(("subject", thread.id));
    crate::selection::context_menu(ui, t, title.rect, region, || subject.to_owned());
    if state.view.focus == Pane::Reader {
        let rect = ui.min_rect();
        ui.painter().hline(
            rect.x_range(),
            rect.bottom() + t.m.space.xs,
            egui::Stroke::new(t.m.stroke.hairline, t.focus),
        );
    }
    ui.add_space(t.m.space.sm);
    meta_line(ui, t, state, thread, messages.len());
    ui.add_space(t.m.space.lg);
    egui::ScrollArea::vertical()
        .id_salt("reader")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.set_max_width(ui.available_width().min(t.m.frame.text_width_max));
            for message in &messages {
                let body = bodies.get(message.id);
                if listing::is_expanded(state, thread, message) {
                    let io = ReaderIo {
                        images: &mut *images,
                        folds: &mut *folds,
                        saver: &mut *saver,
                        previews: &mut *previews,
                        queue: &mut *queue,
                        externals: &mut *externals,
                        ask: &mut *ask,
                        scroll_to_end: false,
                    };
                    let card = Card {
                        state,
                        thread,
                        message,
                        body,
                        now_ms,
                        zone,
                    };
                    message_card(ui, t, &card, io);
                    ui.add_space(t.m.space.md);
                } else {
                    collapsed_row(ui, t, message, body, now_ms, queue);
                    ui.add_space(t.m.space.xs + 2.0);
                }
            }
            if scroll_to_end {
                ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
            }
        });
}

/// A toolbar answer: its icon, name, key and command.
type Answer = (Icon, Key, &'static str, fn(MessageId) -> Command);

/// What the toolbar acts on.
struct Toolbar<'a> {
    state: &'a AppState,
    thread: app_core::ThreadId,
    messages: &'a [&'a Envelope],
}

/// The reader's toolbar (UI-7, MISC-37): icon buttons for reply, reply all, forward, star, read,
/// archive, trash, move and close, each named with its key. One flow that wraps in a narrow
/// pane or at large text scales; `j` and `k` move between conversations. Returns a palette step to open.
fn toolbar(
    ui: &mut Ui,
    t: &Tokens,
    tool: &Toolbar<'_>,
    queue: &mut Vec<Request>,
) -> Option<app_front::palette::Ask> {
    let ids = vec![tool.thread];
    let messages = tool.messages;
    // The thread's answers skip drafts (MISC-44).
    let last = tool.state.newest_message(tool.thread);
    let mut ask = None;
    ui::toolbar(ui, t, |ui| {
        let mut push = |cmd| queue.push(Request::user(cmd));
        if let Some(message) = last {
            let icon_color = t.text_secondary;
            let answers: [Answer; 3] = [
                (Icon::Reply, Key::Reply, "R", |message| Command::Reply {
                    message,
                    body: None,
                }),
                (Icon::ReplyAll, Key::ReplyAll, "A", |message| {
                    Command::ReplyAll {
                        message,
                        body: None,
                    }
                }),
                (Icon::Forward, Key::Forward, "F", |message| {
                    Command::Forward {
                        message,
                        body: None,
                    }
                }),
            ];
            for (icon, name, key, command) in answers {
                let label = format!("{} ({key})", t.s(name));
                if ui::icon_button(ui, t, icon_color, icon, &label).clicked() {
                    push(command(message));
                }
            }
        }
        ui::vdivider(ui, t);
        let starred = messages.iter().any(|m| m.flags.flagged);
        let (icon_color, strong) = (t.text_secondary, t.text_strong);
        let star = ui::icon_button(
            ui,
            t,
            if starred { strong } else { icon_color },
            Icon::Star,
            if starred {
                t.s(Key::UnstarKey)
            } else {
                t.s(Key::StarKey)
            },
        );
        if starred {
            // The starred state: the star filled over the outline.
            ui::paint_icon(
                ui,
                star.rect.center(),
                Icon::Star,
                t.m.controls.icon_md,
                strong,
                true,
            );
        }
        if star.clicked() {
            push(if starred {
                Command::Unstar {
                    ids: ids.clone(),
                    messages: Vec::new(),
                }
            } else {
                Command::Star {
                    ids: ids.clone(),
                    messages: Vec::new(),
                }
            });
        }
        let unread = messages.iter().any(|m| !m.flags.seen);
        let (read_icon, read_name) = if unread {
            (Icon::MarkEmailRead, t.s(Key::MarkReadKey))
        } else {
            (Icon::MarkEmailUnread, t.s(Key::MarkUnreadKey))
        };
        if ui::icon_button(ui, t, icon_color, read_icon, read_name).clicked() {
            push(if unread {
                Command::MarkRead {
                    ids: ids.clone(),
                    messages: Vec::new(),
                }
            } else {
                Command::MarkUnread {
                    ids: ids.clone(),
                    messages: Vec::new(),
                }
            });
        }
        if ui::icon_button(ui, t, icon_color, Icon::Archive, t.s(Key::ArchiveKey)).clicked() {
            push(Command::ArchiveThreads {
                ids: ids.clone(),
                messages: Vec::new(),
            });
        }
        if ui::icon_button(ui, t, icon_color, Icon::Delete, t.s(Key::TrashKey)).clicked() {
            push(Command::TrashThreads {
                ids: ids.clone(),
                messages: Vec::new(),
            });
        }
        let (junk_icon, junk_name) = if app_front::mailbox::in_junk(tool.state) {
            (Icon::Inbox, t.s(Key::NotJunkKey))
        } else {
            (Icon::Report, t.s(Key::JunkKey))
        };
        if ui::icon_button(ui, t, icon_color, junk_icon, junk_name).clicked() {
            push(app_front::mailbox::junk_command(tool.state, ids.clone()));
        }
        if ui::icon_button(ui, t, icon_color, Icon::DriveFileMove, t.s(Key::MoveKey)).clicked()
            && let app_front::palette::Flow::Ask(step) =
                app_front::palette::flow(app_core::CommandName::MoveThreads, tool.state)
        {
            ask = Some(step);
        }
        ui::vdivider(ui, t);
        if ui::icon_button(ui, t, icon_color, Icon::Close, t.s(Key::CloseEsc)).clicked() {
            push(Command::CloseThread {});
        }
    });
    ask
}

/// Chips under the subject: the mailbox (when it is not the inbox), the size of the
/// conversation, the account (with several).
fn meta_line(ui: &mut Ui, t: &Tokens, state: &AppState, thread: &Thread, count: usize) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = t.m.space.xs + 2.0;
        let mailbox = thread
            .messages
            .last()
            .and_then(|m| state.messages.get(m))
            .and_then(|m| state.mailboxes.get(&m.location()));
        if let Some(mailbox) = mailbox
            && mailbox.role != Some(app_core::MailboxRole::Inbox)
        {
            ui::badge(
                ui,
                t,
                &app_front::mailbox::mailbox_name(mailbox).to_uppercase(),
                ui::Badge::Outline,
            );
        }
        let messages = if count == 1 {
            t.s(Key::OneMessage).to_owned()
        } else {
            t.f(Key::MessagesCount, &[("n", &count.to_string())])
        };
        ui::badge(ui, t, &messages, ui::Badge::Count);
        if state.accounts.len() > 1
            && let Some(account) = state.accounts.get(&thread.account)
        {
            let tag = t.tag(state, account.id);
            let (rect, _) = ui.allocate_exact_size(
                egui::Vec2::new(t.m.space.xs, t.m.controls.badge),
                egui::Sense::hover(),
            );
            ui.painter()
                .rect_filled(rect, ui::radius(t.m.radius.sm), tag);
            ui::badge(ui, t, &account.email, ui::Badge::Outline);
        }
    });
}

fn sender(t: &Tokens, message: &Envelope) -> String {
    message
        .from
        .first()
        .map_or_else(|| t.s(Key::NoSender).to_owned(), format::full)
}

/// A collapsed message: sender, the start of its text and the date, on one line. A click
/// expands it.
fn collapsed_row(
    ui: &mut Ui,
    t: &Tokens,
    message: &Envelope,
    body: Option<&Body>,
    now_ms: i64,
    queue: &mut Vec<Request>,
) {
    let from = sender(t, message);
    let snippet = body
        .map(|b| fold::split(&b.text).main)
        .and_then(|text| text.lines().find(|l| !l.trim().is_empty()))
        .unwrap_or_default()
        .trim()
        .to_owned();
    let name = message
        .from
        .first()
        .map_or("?", |a| a.name.as_deref().unwrap_or(a.email.as_str()));
    let frame = ui::card_base(t)
        .inner_margin(egui::Margin::symmetric(
            t.m.space.md as i8,
            t.m.space.sm as i8,
        ))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = t.m.space.sm;
                ui::avatar(ui, t, name, t.m.controls.avatar_sm);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui::icon(
                        ui,
                        Icon::UnfoldMore,
                        t.m.controls.icon_sm,
                        t.text_muted,
                        false,
                    );
                    ui.label(ui::text(
                        &t.type_scale.label_sm,
                        format::age(message.date_ms, now_ms),
                        t.text_muted,
                    ));
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let body = &t.type_scale.body_md;
                        let weight = if message.flags.seen { 400 } else { 600 };
                        let mut job = egui::text::LayoutJob::default();
                        job.append(
                            &from,
                            0.0,
                            egui::TextFormat {
                                font_id: crate::theme::font_at(body, weight),
                                color: t.text_strong,
                                ..Default::default()
                            },
                        );
                        job.append(
                            &snippet,
                            t.m.space.md,
                            egui::TextFormat {
                                font_id: ui::font(body),
                                color: t.text_muted,
                                ..Default::default()
                            },
                        );
                        ui.add(egui::Label::new(job).truncate().selectable(false));
                    });
                });
            });
        });
    let label = t.f(Key::ExpandMessage, &[("from", &from)]);
    let response = ui
        .interact(
            frame.response.rect,
            ui.scope_id().with(("expand", message.id)),
            egui::Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
    if response.clicked() {
        queue.push(Request::user(Command::ExpandMessages {
            ids: vec![message.id],
        }));
    }
}

/// What a message card shows.
struct Card<'a> {
    state: &'a AppState,
    thread: &'a Thread,
    message: &'a Envelope,
    body: Option<&'a Body>,
    now_ms: i64,
    /// The local time zone of the date (MISC-46).
    zone: format::Zone,
}

fn message_card(ui: &mut Ui, t: &Tokens, card: &Card<'_>, io: ReaderIo<'_>) {
    let Card {
        state,
        thread,
        message,
        body: _,
        now_ms,
        zone,
    } = *card;
    let ReaderIo {
        images,
        folds,
        saver,
        previews,
        queue,
        externals,
        ask,
        ..
    } = io;
    ui::card_base(t).show(ui, |ui| {
        ui.set_width(ui.available_width());
        // In a conversation, a click on the header collapses the message to one line. The header
        // itself takes it, under its texts, which keep their clicks and drags to be selected.
        let from = sender(t, message);
        let collapses = thread.messages.len() > 1;
        let mut builder = egui::UiBuilder::new().id_salt(("header", message.id));
        if collapses {
            builder = builder.sense(egui::Sense::click());
        }
        let header = ui.scope_builder(builder, |ui| {
            card_header(ui, t, message, &from, now_ms, zone)
        });
        let (response, lines) = (header.response, header.inner);
        let region = egui::Id::unique(("header", message.id));
        crate::selection::context_menu(ui, t, response.rect, region, || lines.join("\n"));
        if collapses {
            let label = t.f(Key::CollapseMessage, &[("from", &from)]);
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
            if response.clicked() {
                queue.push(Request::user(Command::CollapseMessages {
                    ids: vec![message.id],
                }));
            }
        }
        if let Some(mailbox) = state.mailboxes.get(&message.location())
            && mailbox.role != Some(app_core::MailboxRole::Inbox)
        {
            ui.label(ui::text(
                &t.type_scale.label_sm,
                app_front::mailbox::mailbox_name(mailbox),
                t.text_muted,
            ));
        }
        if let BodyState::Fetched { blob } = &message.body {
            let job = ui::icon_text(
                Icon::OpenInNew,
                t.s(Key::OpenOriginal),
                ui::font(&t.type_scale.body_sm),
                t.text_secondary,
            );
            let response = ui::ghost(ui, t, job);
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, true, t.s(Key::OpenOriginalArrow))
            });
            if response.on_hover_text(t.s(Key::OpenOriginalHint)).clicked() {
                externals.push(External::OpenOriginal { blob: blob.clone() });
            }
        }
        card_actions(ui, t, card, queue, ask);
        ui.add_space(t.m.space.sm);
        message_body(
            ui,
            t,
            card,
            BodyIo {
                images,
                folds,
                saver,
                previews,
                queue,
                externals,
            },
        );
    });
}

/// The header of an expanded message: avatar, sender, date and recipients, all selectable.
/// Returns its lines, for *Copy all text*.
fn card_header(
    ui: &mut Ui,
    t: &Tokens,
    message: &Envelope,
    from: &str,
    now_ms: i64,
    zone: format::Zone,
) -> Vec<String> {
    let date = format!(
        "{} ({})",
        format::long_date(message.date_ms, zone),
        format::age(message.date_ms, now_ms)
    );
    let to: Vec<String> = message
        .to
        .iter()
        .chain(&message.cc)
        .map(format::full)
        .collect();
    let to = (!to.is_empty()).then(|| to.join(", "));
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = t.m.space.md;
        let name = message
            .from
            .first()
            .map_or("?", |a| a.name.as_deref().unwrap_or(a.email.as_str()));
        ui::avatar(ui, t, name, t.m.controls.avatar_lg);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = t.m.space.xs / 2.0;
            ui.horizontal(|ui| {
                let date = ui::text(&t.type_scale.label_md, date.as_str(), t.text_muted);
                // The truncated sender gets the space the date leaves. It is added first: a
                // selection spans labels in the order they are added.
                let date_width = egui::WidgetText::from(date.clone())
                    .into_galley(
                        ui,
                        Some(egui::TextWrapMode::Extend),
                        f32::INFINITY,
                        egui::TextStyle::Body,
                    )
                    .size()
                    .x;
                let room = ui.available_width() - date_width - ui.spacing().item_spacing.x;
                ui.scope(|ui| {
                    ui.set_max_width(room.max(0.0));
                    let sender = ui::text(&t.type_scale.headline_md, from, t.text_strong);
                    ui.add(egui::Label::new(sender).truncate());
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(date);
                });
            });
            if let Some(to) = &to {
                // The words around the names are not selectable: a copy has the addresses alone.
                let (before, after) = t.s(Key::ToList).split_once("{to}").unwrap_or_default();
                let text = |s: &str| ui::text(&t.type_scale.body_sm, s, t.text_secondary);
                ui.spacing_mut().interact_size.y = 0.0;
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    for (part, selectable) in [(before, false), (to, true), (after, false)] {
                        if !part.is_empty() {
                            ui.add(egui::Label::new(text(part)).selectable(selectable));
                        }
                    }
                });
            }
        });
    });
    [from.to_owned(), date].into_iter().chain(to).collect()
}

/// The message's own actions (MISC-44, `app_front::message_actions`): Reply, Reply all,
/// Forward, Read/Unread, Star/Unstar, *Make a rule…*, *Show plain text* and Trash, or Edit and Discard on a draft.
/// Icon buttons in the toolbar's style; each pushes its command for this message alone, or asks
/// for its palette step (*Make a rule…*, TCH-8).
fn card_actions(
    ui: &mut Ui,
    t: &Tokens,
    card: &Card<'_>,
    queue: &mut Vec<Request>,
    ask: &mut Option<app_front::palette::Ask>,
) {
    let Card {
        state,
        message,
        body,
        ..
    } = *card;
    use app_front::message_actions::{MessageAction, message_actions};
    let items = message_actions(state, message.id, body.is_some_and(|b| b.plain.is_some()));
    if items.is_empty() {
        return;
    }
    let from = sender(t, message);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = t.m.space.xs;
        for item in items {
            let (icon, filled) = match item.action {
                MessageAction::Reply => (Icon::Reply, false),
                MessageAction::ReplyAll => (Icon::ReplyAll, false),
                MessageAction::Forward => (Icon::Forward, false),
                MessageAction::MarkRead => (Icon::MarkEmailRead, false),
                MessageAction::MarkUnread => (Icon::MarkEmailUnread, false),
                MessageAction::Star => (Icon::Star, false),
                MessageAction::Unstar => (Icon::Star, true),
                MessageAction::Trash | MessageAction::Discard => (Icon::Delete, false),
                MessageAction::ShowPlainText | MessageAction::ShowHtml => {
                    (Icon::Description, false)
                }
                MessageAction::Edit | MessageAction::MakeRule => (Icon::Edit, false),
            };
            let color = if filled {
                t.text_strong
            } else {
                t.text_secondary
            };
            // Named with the sender, so each card's buttons differ from the toolbar's.
            let name = t.f(
                Key::MessageActionName,
                &[("action", t.s(item.action.label())), ("sender", &from)],
            );
            let response = ui::icon_button(ui, t, color, icon, &name);
            if filled {
                // The starred state: the star filled over the outline, as in the toolbar.
                ui::paint_icon(
                    ui,
                    response.rect.center(),
                    icon,
                    t.m.controls.icon_md,
                    color,
                    true,
                );
            }
            if response.clicked() {
                match item.run.flow(state) {
                    app_front::palette::Flow::Run(cmd) => queue.push(Request::user(cmd)),
                    app_front::palette::Flow::Ask(step) => *ask = Some(step),
                    _ => {}
                }
            }
        }
    });
}

/// Where the body puts what the user asks for.
struct BodyIo<'a> {
    images: &'a mut Images,
    folds: &'a mut Folds,
    saver: &'a mut Saver,
    previews: &'a mut Previews,
    queue: &'a mut Vec<Request>,
    externals: &'a mut Vec<External>,
}

/// The body of an expanded message, its images bar and its attachments.
fn message_body(ui: &mut Ui, t: &Tokens, card: &Card<'_>, io: BodyIo<'_>) {
    let Card {
        state,
        message,
        body,
        ..
    } = *card;
    let BodyIo {
        images,
        folds,
        saver,
        previews,
        queue,
        externals,
    } = io;
    match (&message.body, body) {
        (_, Some(body)) => {
            let blob = match &message.body {
                BodyState::Fetched { blob } => Some(blob.as_str()),
                _ => None,
            };
            let sender = message.from.first().map(|a| a.email.as_str());
            let shown = sender.is_some_and(|s| state.settings.shows_images_from(s));
            if let (Some(document), Some(sender)) = (body.shown(state, message.id), sender)
                && !document.images().is_empty()
            {
                images_bar(ui, t, sender, shown, queue);
            }
            let marks = state
                .view
                .search
                .as_deref()
                .map(app_front::highlight::words)
                .unwrap_or_default();
            let io = DocIo {
                message: message.id,
                folds,
                images: blob.filter(|_| shown).map(|blob| (blob, images)),
                externals: &mut *externals,
                marks: &marks,
            };
            let text = ui
                .scope(|ui| body_text(ui, t, (body, body.shown(state, message.id)), io))
                .response
                .rect;
            // Ctrl+C copies the selection (egui); the right click offers it too, and the whole text.
            let copy = || body.copy_text(state, message.id);
            crate::selection::context_menu(
                ui,
                t,
                text,
                egui::Id::unique(("body", message.id)),
                copy,
            );
            let io = AttachIo {
                saver,
                previews,
                externals,
            };
            attachments::show(ui, t, state, (message.id, blob), body, io);
        }
        (BodyState::Failed { error }, None) => {
            ui.colored_label(
                ui.visuals().error_fg_color,
                t.f(Key::BodyFailed, &[("error", error)]),
            );
        }
        _ => {
            ui.label(ui::text(
                &t.type_scale.body_md,
                t.s(Key::Loading),
                t.text_muted,
            ));
        }
    }
}

/// Says that the message has inline images, and whether its sender's are shown.
fn images_bar(ui: &mut Ui, t: &Tokens, sender: &str, shown: bool, queue: &mut Vec<Request>) {
    ui.horizontal_wrapped(|ui| {
        let (note, action) = if shown {
            (t.s(Key::PicturesShown), t.s(Key::HideImages))
        } else {
            (t.s(Key::PicturesHidden), t.s(Key::ShowImages))
        };
        ui.label(ui::text(&t.type_scale.body_sm, note, t.text_muted));
        let icon = if shown {
            Icon::VisibilityOff
        } else {
            Icon::Visibility
        };
        let label = t.f(Key::ActionFrom, &[("action", action), ("sender", sender)]);
        let job = ui::icon_text(
            icon,
            &label,
            ui::font(&t.type_scale.body_sm),
            t.text_secondary,
        );
        let response = ui::ghost(ui, t, job);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
        if response.on_hover_text(t.s(Key::PicturesHint)).clicked() {
            let sender = sender.to_owned();
            queue.push(Request::user(if shown {
                Command::HideImagesFrom { sender }
            } else {
                Command::ShowImagesFrom { sender }
            }));
        }
    });
    ui.add_space(t.m.space.xs);
}

fn body_text(
    ui: &mut Ui,
    t: &Tokens,
    (body, document): (&Body, Option<&app_core::document::Document>),
    io: DocIo<'_>,
) {
    let DocIo {
        message,
        folds,
        images,
        externals,
        marks,
    } = io;
    if let Some(document) = document {
        let io = DocIo {
            message,
            folds: &mut *folds,
            images,
            externals: &mut *externals,
            marks,
        };
        crate::document::show(ui, t, document, io);
    } else if body.text.trim().is_empty() {
        ui.label(ui::text(
            &t.type_scale.body_lg,
            t.s(Key::NoText),
            t.text_muted,
        ));
    } else {
        let folded = fold::split(&body.text);
        let mut job = ui::marked(
            t,
            folded.main,
            marks,
            ui::font(&t.type_scale.body_lg),
            t.text,
        );
        for section in &mut job.sections {
            section.format.line_height = Some(t.type_scale.body_lg.line_height);
        }
        ui.add(egui::Label::new(job).wrap());
        for (kind, text) in [
            (FoldKind::Signature, folded.signature),
            (FoldKind::Quote, folded.quote),
        ] {
            let Some(text) = text else {
                continue;
            };
            ui.add_space(t.m.space.xs);
            let open = folds.is_open(message, kind);
            if fold_toggle(ui, t, kind, open) {
                folds.toggle(message, kind);
            }
            if open {
                ui.add(
                    egui::Label::new(ui::text(&t.type_scale.body_md, text, t.text_secondary))
                        .wrap(),
                );
            }
        }
    }
    // A document's numbered links (MISC-28): `¹ url — title`; else the targets found in the text.
    let links: Vec<(String, String)> = match document.map(app_core::document::Document::notes) {
        Some(notes) if !notes.is_empty() => notes
            .into_iter()
            .map(|note| {
                let mut label = format!(
                    "{} {}",
                    app_front::format::superscript(note.number),
                    note.url
                );
                if !note.title.is_empty() {
                    label.push_str(" — ");
                    label.push_str(&app_front::text::clean(&note.title));
                }
                (label, note.url)
            })
            .collect(),
        _ => links(&body.text)
            .into_iter()
            .map(|url| (url.clone(), url))
            .collect(),
    };
    if !links.is_empty() {
        ui.add_space(t.m.space.md);
        ui::caption(
            ui,
            t,
            &t.f(Key::LinksCount, &[("n", &links.len().to_string())]),
        );
        for (label, url) in links {
            // The full target is in the label: what you see is where it goes. Opens only on click.
            let mut job = ui::icon_text(
                Icon::Link,
                &label,
                ui::font(&t.type_scale.body_md),
                t.text_strong,
            );
            if let Some(section) = job.sections.last_mut() {
                section.format.underline = egui::Stroke::new(t.m.stroke.hairline, t.text_strong);
            }
            let name = format!("↗ {url}");
            let response = ui
                .add(egui::Label::new(job).sense(egui::Sense::click()).truncate())
                .on_hover_text(t.f(Key::OpenInBrowser, &[("url", &url)]));
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &name));
            if response.clicked() {
                externals.push(External::OpenUrl(url));
            }
        }
    }
}
