//! The *Pair a device…* dialog (ADR 0017, SRV-QR1): draws [`PairDialog`] and feeds it keys. The
//! form's fields (name, kind, the accounts of SRV-17) take the focus in turn with `Tab`; typing
//! always goes into the name. The flow (role, name and accounts, `start_pairing`, the code, its expiry, the fingerprint and the QR code)
//! is `app_front::pairing`'s. The QR code is drawn in half-blocks, black on white whatever the
//! theme, so it scans on light and dark terminals alike; with `NO_COLOR` it is plain text whose
//! glyphs are the light modules (scannable on the common light-on-dark terminal).

use app_core::{AppState, DeviceRole};
use app_front::i18n::Key;
use app_front::pairing::{PairDialog, Stage, countdown, fingerprint_lines, forbidden_in_name};
use app_front::qr::{Ink, QUIET_ZONE, half_blocks};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};

use crate::request::{Purpose, Request};
use crate::text::{clean, f, s};
use crate::view::{bold, dim, reverse};

/// What a key in the dialog did.
#[derive(Debug, Default)]
pub struct Outcome {
    /// Commands for the session.
    pub requests: Vec<Request>,
    /// The dialog closes.
    pub close: bool,
}

/// A field of the form; `Tab` moves to the next.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Field {
    /// The device's name: typing goes here.
    #[default]
    Name,
    /// The kind of device: arrows or `Space` switch it.
    Kind,
    /// The accounts it carries (SRV-17): arrows move, `Space` ticks.
    Accounts,
}

/// The dialog's UI state.
#[derive(Debug, Default)]
pub struct PairView {
    /// The shared state machine.
    pub dialog: PairDialog,
    /// The field with the focus.
    pub field: Field,
    /// The row of the account checklist under the cursor.
    pub cursor: usize,
}

impl PairView {
    /// The dialog waiting for the reply of a `start_pairing` submitted elsewhere.
    pub fn submitted(role: DeviceRole, name: &str, state: &AppState) -> Self {
        Self {
            dialog: PairDialog::submitted(role, name, state),
            ..Self::default()
        }
    }

    /// The next field after `Tab` (`back`: `Shift+Tab`); the accounts only when there are some.
    fn next_field(&self, back: bool, state: &AppState) -> Field {
        let mut order = vec![Field::Name, Field::Kind];
        if !state.accounts.is_empty() {
            order.push(Field::Accounts);
        }
        let at = order.iter().position(|f| *f == self.field).unwrap_or(0);
        let next = if back {
            (at + order.len() - 1) % order.len()
        } else {
            (at + 1) % order.len()
        };
        order.get(next).copied().unwrap_or_default()
    }

    fn switch_role(&mut self) {
        self.dialog.role = match self.dialog.role {
            DeviceRole::User => DeviceRole::Agent,
            DeviceRole::Agent => DeviceRole::User,
        };
    }

    /// Handles a key.
    pub fn key(&mut self, key: KeyEvent, state: &AppState) -> Outcome {
        let mut out = Outcome::default();
        if key.code == KeyCode::Esc {
            out.close = true;
            return out;
        }
        match self.dialog.stage() {
            Stage::Form => match (key.code, self.field) {
                (KeyCode::Tab | KeyCode::BackTab, _) => {
                    self.field = self.next_field(key.code == KeyCode::BackTab, state);
                }
                (
                    KeyCode::Up
                    | KeyCode::Down
                    | KeyCode::Left
                    | KeyCode::Right
                    | KeyCode::Char(' '),
                    Field::Kind,
                ) => self.switch_role(),
                (KeyCode::Up, Field::Accounts) => self.cursor = self.cursor.saturating_sub(1),
                (KeyCode::Down, Field::Accounts) => {
                    let rows = self
                        .dialog
                        .account_checks(state, app_front::i18n::current())
                        .len();
                    self.cursor = (self.cursor + 1).min(rows.saturating_sub(1));
                }
                (KeyCode::Char(' '), Field::Accounts) => {
                    let checks = self
                        .dialog
                        .account_checks(state, app_front::i18n::current());
                    if let Some(check) = checks.get(self.cursor) {
                        self.dialog.toggle(state, check.target);
                    }
                }
                (KeyCode::Backspace, _) => {
                    self.field = Field::Name;
                    self.dialog.name.pop();
                }
                (KeyCode::Enter, _) => {
                    if let Some(cmd) = self.dialog.submit(state) {
                        out.requests.push(Request {
                            purpose: Purpose::Pairing,
                            cmd,
                        });
                    }
                }
                // Typing goes into the name, whichever field has the focus.
                (KeyCode::Char(c), _)
                    if !key.modifiers.contains(KeyModifiers::CONTROL) && !forbidden_in_name(c) =>
                {
                    self.field = Field::Name;
                    self.dialog.name.push(c);
                }
                _ => {}
            },
            Stage::Opened(_) | Stage::Failed(_) => match key.code {
                KeyCode::Char('n') => self.dialog.again(),
                KeyCode::Char('q') | KeyCode::Enter => out.close = true,
                _ => {}
            },
            Stage::Waiting => {}
        }
        out
    }

    /// Pasted text goes into the name.
    pub fn paste(&mut self, text: &str) {
        if self.dialog.stage() == &Stage::Form {
            self.dialog
                .name
                .extend(text.chars().filter(|c| !forbidden_in_name(*c)));
        }
    }

    /// Draws the dialog over `area`.
    pub fn draw(
        &self,
        frame: &mut Frame,
        area: Rect,
        state: &AppState,
        (now_ms, no_color): (i64, bool),
    ) {
        frame.render_widget(Clear, area);
        let block = Block::bordered()
            .border_style(bold())
            .title(s(Key::PairADevice));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let mut lines: Vec<Line<'static>> = Vec::new();
        let footer = match self.dialog.stage() {
            Stage::Form => {
                self.form(&mut lines, state);
                Key::PairFormFooter
            }
            Stage::Waiting => {
                lines.push(Line::from(s(Key::PairingWaiting)));
                Key::PairFormFooter
            }
            Stage::Failed(error) => {
                lines.push(Line::from(Span::styled(
                    f(Key::PairingFailed, &[("error", &clean(error))]),
                    bold(),
                )));
                Key::PairOpenedFooter
            }
            Stage::Opened(opened) => {
                return self.draw_opened(frame, inner, opened, (now_ms, no_color));
            }
        };
        frame.render_widget(
            Paragraph::new(lines).wrap(Wrap { trim: false }),
            body(inner),
        );
        draw_footer(frame, inner, footer);
    }

    /// The opened code. The lines are laid out unwrapped (texts pre-wrapped to the width), so
    /// their count is known: when the QR code does not fit below the essentials (code, time
    /// left, address), the scan hint goes first, then the fingerprint; if it still does not
    /// fit, a line asks for a larger terminal. A QR code is drawn whole or not at all.
    fn draw_opened(
        &self,
        frame: &mut Frame,
        inner: Rect,
        opened: &app_front::pairing::Opened,
        (now_ms, no_color): (i64, bool),
    ) {
        let width = usize::from(inner.width).max(1);
        let height = usize::from(body(inner).height);
        let wrapped = |text: &str, style: Style| -> Vec<Line<'static>> {
            crate::text::wrap(text, width)
                .into_iter()
                .map(|l| Line::from(Span::styled(l, style)))
                .collect()
        };
        let role = match opened.role {
            DeviceRole::User => s(Key::DeviceOfYours),
            DeviceRole::Agent => s(Key::AnAgent),
        };
        let mut head = vec![Line::from(vec![
            Span::raw(format!("{}: ", s(Key::PairingCode))),
            Span::styled(opened.code.clone(), reverse()),
            Span::styled(format!("  {} · {role}", clean(&opened.name)), dim()),
        ])];
        let remaining = opened.remaining_ms(now_ms);
        head.extend(wrapped(
            &if remaining == 0 {
                s(Key::PairingExpired).to_owned()
            } else {
                f(Key::PairingExpiresIn, &[("time", &countdown(remaining))])
            },
            Style::new(),
        ));
        let mut fingerprint = Vec::new();
        if let Some(endpoint) = &opened.endpoint {
            let address = if endpoint.host.contains(':') {
                format!("[{}]:{}", endpoint.host, endpoint.port)
            } else {
                format!("{}:{}", endpoint.host, endpoint.port)
            };
            head.extend(wrapped(
                &f(Key::PairingAddress, &[("address", &address)]),
                Style::new(),
            ));
            fingerprint.extend(wrapped(s(Key::PairingFingerprint), dim()));
            for line in fingerprint_lines(&endpoint.fingerprint, 8) {
                fingerprint.extend(wrapped(&format!("  {line}"), Style::new()));
            }
        }
        let mut lines = head;
        match &opened.qr {
            Some(qr) => {
                let (ink, style) = if no_color {
                    (Ink::Light, Style::new())
                } else {
                    (Ink::Dark, Style::new().fg(Color::Black).bg(Color::White))
                };
                let rows = half_blocks(qr, QUIET_ZONE, ink);
                let qr_width = rows.first().map_or(0, |r| r.chars().count());
                let hint = wrapped(s(Key::PairingScanHint), dim());
                let fits =
                    |extra: usize| qr_width <= width && lines.len() + extra + rows.len() <= height;
                let (show_fp, show_hint) = if fits(fingerprint.len() + hint.len()) {
                    (true, true)
                } else if fits(fingerprint.len()) {
                    (true, false)
                } else {
                    (false, false)
                };
                if show_fp || fits(0) {
                    if show_fp {
                        lines.extend(fingerprint);
                    }
                    if show_hint {
                        lines.extend(hint);
                    }
                    lines.extend(
                        rows.into_iter()
                            .map(|row| Line::from(Span::styled(row, style))),
                    );
                } else {
                    lines.extend(fingerprint);
                    lines.extend(wrapped(s(Key::PairingEnlarge), bold()));
                }
            }
            None => {
                lines.extend(fingerprint);
                let why = match &opened.link_error {
                    Some(error) => f(Key::PairingNoLink, &[("error", &clean(error))]),
                    None => s(Key::PairingNoQr).to_owned(),
                };
                lines.extend(wrapped(&why, dim()));
            }
        }
        frame.render_widget(Paragraph::new(lines), body(inner));
        draw_footer(frame, inner, Key::PairOpenedFooter);
    }

    fn form(&self, lines: &mut Vec<Line<'static>>, state: &AppState) {
        let focus = |field: Field| {
            if self.field == field { bold() } else { dim() }
        };
        lines.push(Line::from(Span::styled(
            s(Key::PairWhichKindOfDevice),
            focus(Field::Kind),
        )));
        for (role, title, detail) in [
            (
                DeviceRole::User,
                Key::DeviceOfYours,
                Key::DeviceOfYoursDetail,
            ),
            (DeviceRole::Agent, Key::AnAgent, Key::AnAgentDetail),
        ] {
            let chosen = self.dialog.role == role;
            let mark = if chosen { "(•) " } else { "( ) " };
            lines.push(Line::from(vec![
                Span::styled(
                    format!("{mark}{}", s(title)),
                    if chosen && self.field == Field::Kind {
                        reverse()
                    } else {
                        Style::new()
                    },
                ),
                Span::styled(format!("  {}", s(detail)), dim()),
            ]));
        }
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            s(Key::DeviceNameQuestion),
            focus(Field::Name),
        )));
        let shown = if self.dialog.name.is_empty() {
            Span::styled(s(Key::DeviceNameHint).to_owned(), dim())
        } else {
            Span::raw(clean(&self.dialog.name))
        };
        lines.push(Line::from(vec![
            Span::raw("> "),
            shown,
            Span::styled(if self.field == Field::Name { "▏" } else { "" }, dim()),
        ]));
        lines.push(Line::from(""));
        // SRV-17: the accounts it carries.
        let checks = self
            .dialog
            .account_checks(state, app_front::i18n::current());
        if !checks.is_empty() {
            lines.push(Line::from(Span::styled(
                s(Key::PairWhichAccounts),
                focus(Field::Accounts),
            )));
            for (i, check) in checks.iter().enumerate() {
                let mark = if check.checked { "[x] " } else { "[ ] " };
                let here = self.field == Field::Accounts && i == self.cursor;
                let mut spans = vec![Span::styled(
                    format!("{mark}{}", check.label),
                    if here { reverse() } else { Style::new() },
                )];
                if let Some(detail) = &check.detail {
                    spans.push(Span::styled(format!("  {detail}"), dim()));
                }
                lines.push(Line::from(spans));
            }
            lines.push(Line::from(""));
        }
        lines.push(Line::from(Span::styled(
            format!("[ {} ]", s(Key::Pair)),
            if self.dialog.can_submit() {
                reverse()
            } else {
                dim()
            },
        )));
    }
}

/// The dialog's inside without its footer line.
const fn body(inner: Rect) -> Rect {
    Rect {
        height: inner.height.saturating_sub(1),
        ..inner
    }
}

fn draw_footer(frame: &mut Frame, inner: Rect, footer: Key) {
    let area = Rect {
        y: inner.bottom().saturating_sub(1),
        height: 1,
        ..inner
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(s(footer), dim()))),
        area,
    );
}
