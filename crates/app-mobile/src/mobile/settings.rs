//! The settings page (`open_settings`): on a compact window a root listing the sections
//! (`index`), else the sections as tabs (TCH-6); each section a list of rows whose choices run
//! `set_setting`, `set_theme` or `set_key_preset` directly. *Notifications & background* holds
//! the phone's background checks and notifications. Settings that only the desktop reads
//! (`text_scale`, `tui_colors`, `history_cap`) are not shown; the desktop and `config.toml`
//! change them.

use app_core::{
    AccountStatus, AppState, Command, CommandName, KeyPreset, SettingKey, SettingsSection,
    ThemeMode,
};
use app_front::i18n::{self, Key};
use app_front::text::clean;
use app_theme::{Appearance, builtin};

use super::{Act, Mobile};
use crate::event::{External, SystemScreen};
use crate::frame::Class;
use crate::frame::{Button, Choice, SettingRow, SettingsEntry, SettingsGroup, SettingsPage};

/// The sections, in order (TCH-6): the settings root of a compact window lists them, wider
/// windows show them as tabs. `None` is *About*, the presenter's own screen (MISC-3). The
/// keyboard's place depends on whether one is attached ([`Mobile::entries`]).
const SECTIONS: [(Option<SettingsSection>, &str, Key); 7] = [
    (Some(SettingsSection::Accounts), "person", Key::Accounts),
    (
        Some(SettingsSection::Rules),
        "drive_file_move",
        Key::RulesTab,
    ),
    (
        Some(SettingsSection::Appearance),
        "contrast",
        Key::Appearance,
    ),
    (Some(SettingsSection::General), "settings", Key::General),
    (
        Some(SettingsSection::Notifications),
        "sync",
        Key::NotificationsBackground,
    ),
    (Some(SettingsSection::Keys), "keyboard", Key::Keyboard),
    (None, "info", Key::About),
];

/// The name of a section in the frame (its `open_settings` value).
const fn name(section: SettingsSection) -> &'static str {
    match section {
        SettingsSection::Appearance => "appearance",
        SettingsSection::Keys => "keys",
        SettingsSection::General | SettingsSection::About => "general",
        SettingsSection::Notifications => "notifications",
        SettingsSection::Accounts => "accounts",
        SettingsSection::Rules => "rules",
        SettingsSection::Index => "index",
    }
}

/// The values offered for a numeric setting, with their labels.
fn presets(key: SettingKey) -> Vec<(u64, &'static str)> {
    match key {
        SettingKey::UndoSendMs => vec![
            (0, i18n::s(Key::Off)),
            (5_000, "5 s"),
            (10_000, "10 s"),
            (20_000, "20 s"),
            (30_000, "30 s"),
        ],
        SettingKey::PollSecs => vec![
            (60, "1 min"),
            (120, "2 min"),
            (300, "5 min"),
            (900, "15 min"),
            (3_600, "1 h"),
        ],
        SettingKey::InitialWindow => {
            vec![(200, "200"), (500, "500"), (1_000, "1000"), (5_000, "5000")]
        }
        SettingKey::Language => i18n::languages(i18n::current()).to_vec(),
        SettingKey::ListDensity | SettingKey::Notifications | SettingKey::BackgroundSync => {
            app_front::palette::setting_choices(key)
        }
        SettingKey::BackgroundIntervalMins => vec![
            (15, "15 min"),
            (30, "30 min"),
            (60, "1 h"),
            (120, "2 h"),
            (360, "6 h"),
            (720, "12 h"),
        ],
        SettingKey::MarkReadAfterMs => vec![
            (0, i18n::s(Key::Never)),
            (250, i18n::s(Key::Immediately)),
            (2_000, i18n::s(Key::After2s)),
            (5_000, i18n::s(Key::After5s)),
        ],
        SettingKey::HistoryCap
        | SettingKey::Theme
        | SettingKey::TextScale
        | SettingKey::TuiColors
        | SettingKey::StaleSecs
        | SettingKey::FullSyncSecs
        | SettingKey::AfterTriage => Vec::new(),
    }
}

/// The label of a setting on the phone.
fn label(key: SettingKey) -> &'static str {
    match key {
        SettingKey::UndoSendMs => i18n::s(Key::UndoSend),
        SettingKey::PollSecs => i18n::s(Key::CheckTheInboxEvery),
        SettingKey::InitialWindow => i18n::s(Key::MessagesFetchedFirst),
        SettingKey::Language => i18n::s(Key::LanguageSetting),
        SettingKey::ListDensity => i18n::s(Key::ListDensity),
        SettingKey::Notifications => i18n::s(Key::Notifications),
        SettingKey::BackgroundSync => i18n::s(Key::MailChecksInTheBackground),
        SettingKey::BackgroundIntervalMins => i18n::s(Key::CheckEvery),
        SettingKey::HistoryCap => i18n::s(Key::UndoHistory),
        SettingKey::Theme => i18n::s(Key::Theme),
        SettingKey::TextScale => i18n::s(Key::TextSize),
        SettingKey::TuiColors => i18n::s(Key::TerminalColours),
        SettingKey::MarkReadAfterMs => i18n::s(Key::MarkAsReadAfter),
        SettingKey::StaleSecs => i18n::s(Key::RefreshAMailboxOnOpenAfter),
        SettingKey::FullSyncSecs => i18n::s(Key::SyncEveryFolderEvery),
        SettingKey::AfterTriage => i18n::s(Key::AfterArchiving),
    }
}

fn hint(key: SettingKey) -> Option<&'static str> {
    match key {
        SettingKey::UndoSendMs => Some(i18n::s(Key::HowLongASendCanStillBe)),
        SettingKey::PollSecs => Some(i18n::s(Key::WhileTheAppIsOpen)),
        SettingKey::BackgroundSync => Some(i18n::s(Key::BackgroundSyncHint)),
        SettingKey::Notifications => Some(i18n::s(Key::NewMailAndFailedSendsWhileDail)),
        SettingKey::InitialWindow => Some(i18n::s(Key::PerMailboxOnItsFirstSync)),
        _ => None,
    }
}

impl Mobile {
    fn choice(&mut self, label: &str, selected: bool, cmd: Command) -> Choice {
        Choice {
            label: label.to_owned(),
            selected,
            action: self.add(Act::Run(cmd)),
        }
    }

    /// A numeric setting as a row of choices (the current value added if it is none of them).
    fn setting_row(&mut self, state: &AppState, key: SettingKey) -> SettingRow {
        let current = key.get(&state.settings);
        let mut values: Vec<(u64, String)> = presets(key)
            .iter()
            .map(|(v, l)| (*v, (*l).to_owned()))
            .collect();
        if !values.iter().any(|(v, _)| *v == current) {
            values.push((current, current.to_string()));
        }
        let value = values
            .iter()
            .find(|(v, _)| *v == current)
            .map(|(_, l)| l.clone())
            .unwrap_or_default();
        let choices = values
            .into_iter()
            .map(|(v, l)| {
                self.choice(
                    &l,
                    v == current,
                    Command::SetSetting {
                        key,
                        value: v.into(),
                    },
                )
            })
            .collect();
        SettingRow {
            label: label(key).to_owned(),
            value,
            hint: hint(key).map(str::to_owned),
            choices,
            actions: Vec::new(),
        }
    }

    fn link(&mut self, label: &str, act: Act) -> Button {
        Button {
            icon: None,
            label: label.to_owned(),
            action: self.add(act),
        }
    }

    /// The sections in their order, each with whether it is folded: the keyboard's sits before
    /// *About* while a hardware keyboard is attached (`configure`), else last and folded.
    fn entries(&self) -> Vec<(Option<SettingsSection>, &'static str, Key, bool)> {
        let mut out: Vec<_> = SECTIONS
            .iter()
            .filter(|(s, ..)| self.keyboard || *s != Some(SettingsSection::Keys))
            .map(|&(s, icon, key)| (s, icon, key, false))
            .collect();
        if !self.keyboard
            && let Some(&(s, icon, key)) = SECTIONS
                .iter()
                .find(|(s, ..)| *s == Some(SettingsSection::Keys))
        {
            out.push((s, icon, key, true));
        }
        out
    }

    /// The section a settings page shows for the open one: `index` is the root on a compact
    /// window and the first section elsewhere; `about` is the desktop's (phones have an About
    /// screen of their own, MISC-3), shown as General. `None` at the root.
    fn shown_section(&self, open: SettingsSection) -> Option<SettingsSection> {
        match open {
            SettingsSection::Index if self.class() == Class::Compact => None,
            SettingsSection::Index => Some(
                self.entries()
                    .iter()
                    .find_map(|e| e.0)
                    .unwrap_or(SettingsSection::Accounts),
            ),
            SettingsSection::About => Some(SettingsSection::General),
            other => Some(other),
        }
    }

    /// The top bar's title over the settings page: the section's name inside a section of a
    /// compact window, else *Settings*.
    pub(super) fn settings_title(&self, state: &AppState) -> &'static str {
        let section = state.view.settings.and_then(|s| self.shown_section(s));
        match section {
            Some(section) if self.class() == Class::Compact => SECTIONS
                .iter()
                .find(|(s, ..)| *s == Some(section))
                .map_or(i18n::s(Key::Settings), |(_, _, key)| i18n::s(*key)),
            _ => i18n::s(Key::Settings),
        }
    }

    /// What Back submits inside a section of a compact window: back to the settings root.
    pub(super) fn settings_back(&self, state: &AppState) -> Option<Command> {
        let open = state.view.settings?;
        (self.class() == Class::Compact
            && !state.accounts.is_empty()
            && self.shown_section(open).is_some())
        .then_some(Command::OpenSettings {
            section: Some(SettingsSection::Index),
        })
    }

    /// The line under an entry of the root: how many accounts or rules, or that no keyboard is
    /// attached.
    fn entry_hint(
        state: &AppState,
        section: Option<SettingsSection>,
        folded: bool,
    ) -> Option<String> {
        let count = |n: usize, key: Key| i18n::f(key, &[("n", &n.to_string())]);
        match section {
            _ if folded => Some(i18n::s(Key::NoKeyboardAttached).to_owned()),
            Some(SettingsSection::Accounts) => {
                Some(count(state.accounts.len(), Key::SettingsAccountCount))
            }
            Some(SettingsSection::Rules) => Some(count(
                app_front::rules::panel(state).rows.len(),
                Key::SettingsRuleCount,
            )),
            _ => None,
        }
    }

    /// The settings page, while open: the root's list of sections on a compact window, else
    /// the open section's groups (under tabs on wider windows).
    pub(super) fn settings_page(&mut self, state: &AppState) -> Option<SettingsPage> {
        let open = state.view.settings?;
        let compact = self.class() == Class::Compact;
        let entries = self.entries();
        let Some(section) = self.shown_section(open) else {
            let sections = entries
                .into_iter()
                .map(|(s, icon, key, folded)| {
                    let act = s.map_or(Act::About, |section| {
                        Act::Run(Command::OpenSettings {
                            section: Some(section),
                        })
                    });
                    SettingsEntry {
                        icon: icon.to_owned(),
                        label: i18n::s(key).to_owned(),
                        hint: Self::entry_hint(state, s, folded),
                        folded,
                        action: self.add(act),
                    }
                })
                .collect();
            return Some(SettingsPage {
                section: name(SettingsSection::Index).to_owned(),
                tabs: Vec::new(),
                sections,
                groups: Vec::new(),
                preview: None,
            });
        };
        let tabs = if compact {
            Vec::new()
        } else {
            entries
                .into_iter()
                .map(|(s, _, key, _)| match s {
                    Some(s) => self.choice(
                        i18n::s(key),
                        s == section,
                        Command::OpenSettings { section: Some(s) },
                    ),
                    None => Choice {
                        label: i18n::s(key).to_owned(),
                        selected: false,
                        action: self.add(Act::About),
                    },
                })
                .collect()
        };
        let groups = match section {
            SettingsSection::Appearance => self.appearance(state),
            SettingsSection::Keys => self.keyboard(state),
            SettingsSection::General | SettingsSection::About | SettingsSection::Index => {
                self.general(state)
            }
            SettingsSection::Notifications => self.background(state),
            SettingsSection::Accounts => self.accounts(state),
            SettingsSection::Rules => self.rules(state),
        };
        let preview = (section == SettingsSection::Appearance).then(|| self.list_preview(state));
        Some(SettingsPage {
            section: name(section).to_owned(),
            tabs,
            sections: Vec::new(),
            groups,
            preview,
        })
    }

    fn appearance(&mut self, state: &AppState) -> Vec<SettingsGroup> {
        let mut settings = state.settings.clone();
        settings.migrate_legacy_theme();
        let modes = [
            (ThemeMode::System, i18n::s(Key::System), 0),
            (ThemeMode::Light, i18n::s(Key::Light), 1),
            (ThemeMode::Dark, i18n::s(Key::Dark), 2),
        ];
        let current = modes
            .iter()
            .find(|m| m.2 == settings.theme)
            .map_or(i18n::s(Key::System), |m| m.1);
        let choices = modes
            .iter()
            .map(|(mode, label, value)| {
                self.choice(
                    label,
                    *value == settings.theme,
                    Command::SetTheme {
                        mode: Some(*mode),
                        light: None,
                        dark: None,
                    },
                )
            })
            .collect();
        let mut rows = vec![SettingRow {
            label: i18n::s(Key::Mode).to_owned(),
            value: current.to_owned(),
            hint: Some(i18n::s(Key::SystemFollowsAndroidSDarkTheme).to_owned()),
            choices,
            actions: Vec::new(),
        }];
        for (appearance, label, chosen) in [
            (
                Appearance::Light,
                i18n::s(Key::LightTheme),
                &settings.theme_light,
            ),
            (
                Appearance::Dark,
                i18n::s(Key::DarkTheme),
                &settings.theme_dark,
            ),
        ] {
            let themes: Vec<_> = builtin::all()
                .into_iter()
                .filter(|t| t.appearance == appearance)
                .collect();
            let value = themes
                .iter()
                .find(|t| t.id == **chosen)
                .map_or_else(|| clean(chosen), |t| t.name.to_string());
            let choices = themes
                .iter()
                .map(|t| {
                    let id = t.id.to_string();
                    let (light, dark) = match appearance {
                        Appearance::Light => (Some(id), None),
                        Appearance::Dark => (None, Some(id)),
                    };
                    self.choice(
                        &t.name,
                        t.id == **chosen,
                        Command::SetTheme {
                            mode: None,
                            light,
                            dark,
                        },
                    )
                })
                .collect();
            rows.push(SettingRow {
                label: label.to_owned(),
                value,
                hint: None,
                choices,
                actions: Vec::new(),
            });
        }
        rows.push(self.setting_row(state, SettingKey::Language));
        rows.push(self.setting_row(state, SettingKey::ListDensity));
        vec![SettingsGroup {
            title: i18n::s(Key::Appearance).to_owned(),
            hint: Some(i18n::s(Key::TextSizeFollowsAndroidSFontSize).to_owned()),
            rows,
        }]
    }

    /// The Appearance preview (MISC-25): `app_front::sample`'s threads as list rows, in the
    /// list's density; the system's font size scales them as it scales the list.
    fn list_preview(&mut self, state: &AppState) -> crate::frame::ListPreview {
        let now = self.now_ms();
        let sample = app_front::sample::state(state, now);
        let mut rows = Vec::new();
        for thread in app_front::sample::threads(&sample)
            .iter()
            .filter_map(|id| sample.threads.get(id))
        {
            let summary = app_core::ThreadSummary::of(&sample, thread);
            let text = super::RowText::of(&summary, thread, now, self.zone);
            let snippet = summary
                .messages
                .last()
                .and_then(|m| m.snippet.as_deref())
                .unwrap_or_default();
            // Inert: a sample row opens, checks and swipes nothing.
            let inert = self.add(Act::Many(Vec::new()));
            rows.push(crate::frame::Row {
                thread: thread.id,
                action: inert,
                long_press: inert,
                swipe_start: inert,
                swipe_end: inert,
                sender: text.sender,
                subject: text.subject,
                snippet: clean(snippet),
                date: text.date,
                unread: summary.unread > 0,
                starred: summary.flagged,
                pinned: summary.pinned,
                attachments: summary.has_attachments,
                messages: summary.messages.len(),
                tag: None,
                selected: false,
                checked: false,
                marks: None,
                a11y: clean(&app_front::a11y::thread_row(
                    &summary, false, now, self.zone,
                )),
            });
        }
        crate::frame::ListPreview {
            title: i18n::s(Key::AppearancePreview).to_owned(),
            density: super::density_of(state),
            rows,
        }
    }

    fn keyboard(&mut self, state: &AppState) -> Vec<SettingsGroup> {
        let preset = state.settings.key_preset;
        let choices = [(KeyPreset::Gmail, "Gmail"), (KeyPreset::Vim, "Vim")]
            .into_iter()
            .map(|(p, label)| self.choice(label, p == preset, Command::SetKeyPreset { preset: p }))
            .collect();
        let change = self.link(
            i18n::s(Key::ChangeAKey),
            Act::Flow(CommandName::SetKeybinding),
        );
        let top = SettingRow {
            label: i18n::s(Key::Keys).to_owned(),
            value: match preset {
                KeyPreset::Gmail => "Gmail",
                KeyPreset::Vim => "Vim",
            }
            .to_owned(),
            hint: None,
            choices,
            actions: vec![change],
        };
        let mut bound = Vec::new();
        for &name in CommandName::ALL {
            let keys = crate::keys::deliverable(&state.settings, name);
            if keys.is_empty() {
                continue;
            }
            bound.push(SettingRow {
                label: app_front::i18n::title(name).to_owned(),
                value: keys.join(", "),
                hint: None,
                choices: Vec::new(),
                actions: Vec::new(),
            });
        }
        vec![
            SettingsGroup {
                title: i18n::s(Key::HardwareKeyboard).to_owned(),
                hint: Some(i18n::s(Key::ForAKeyboardOnATabletOr).to_owned()),
                rows: vec![top],
            },
            SettingsGroup {
                title: i18n::s(Key::Bindings).to_owned(),
                hint: None,
                rows: bound,
            },
        ]
    }

    fn general(&mut self, state: &AppState) -> Vec<SettingsGroup> {
        let general = [
            SettingKey::UndoSendMs,
            SettingKey::PollSecs,
            SettingKey::InitialWindow,
            SettingKey::MarkReadAfterMs,
        ]
        .into_iter()
        .map(|key| self.setting_row(state, key))
        .collect();
        let mut groups = vec![SettingsGroup {
            title: i18n::s(Key::General).to_owned(),
            hint: None,
            rows: general,
        }];
        groups.extend(self.synced(state));
        groups
    }

    /// *Synced settings* (TCH-7), under General as on the desktop: the settings account with a
    /// picker, the last pull with *Pull now*, the last push, the stored state with *Store on
    /// the server*, and the last error. Everything comes from `app_front::synced::panel`.
    fn synced(&mut self, state: &AppState) -> Option<SettingsGroup> {
        let panel = app_front::synced::panel(state)?;
        let rules = app_front::rules::panel(state);
        let now = self.now_ms();
        let when = |ms: Option<i64>| {
            ms.map_or_else(
                || i18n::s(Key::Never).to_owned(),
                |ms| app_front::format::age(ms, now),
            )
        };
        let accounts: Vec<_> = state
            .accounts
            .values()
            .map(|a| (a.id, clean(&a.email)))
            .collect();
        let choices = accounts
            .into_iter()
            .map(|(id, email)| {
                self.choice(
                    &email,
                    id == panel.account,
                    Command::SetSettingsAccount { account: id },
                )
            })
            .collect();
        let mut rows = vec![SettingRow {
            label: i18n::s(Key::SettingsAccount).to_owned(),
            value: panel.account_label.clone(),
            hint: Some(i18n::s(Key::SettingsAccountHint).to_owned()),
            choices,
            actions: Vec::new(),
        }];
        let pull = if panel.pulling {
            Vec::new()
        } else {
            vec![self.link(
                i18n::s(Key::SettingsPullNow),
                Act::Run(Command::PullSettings {
                    account: Some(panel.account),
                }),
            )]
        };
        rows.push(SettingRow {
            label: i18n::s(Key::SettingsLastPulled).to_owned(),
            value: if panel.pulling {
                i18n::s(Key::SettingsReading).to_owned()
            } else {
                when(panel.pulled_ms)
            },
            hint: None,
            choices: Vec::new(),
            actions: pull,
        });
        rows.push(SettingRow {
            label: i18n::s(Key::SettingsLastStored).to_owned(),
            value: when(panel.pushed_ms),
            hint: None,
            choices: Vec::new(),
            actions: Vec::new(),
        });
        let store = if panel.pending.is_some() && rules.can_push {
            vec![self.link(i18n::s(Key::RulesStore), Act::Run(Command::PushSettings {}))]
        } else {
            Vec::new()
        };
        rows.push(SettingRow {
            label: i18n::s(Key::SettingsSyncState).to_owned(),
            value: i18n::s(if panel.pending.is_some() {
                Key::RulesNotStored
            } else {
                Key::RulesStored
            })
            .to_owned(),
            hint: None,
            choices: Vec::new(),
            actions: store,
        });
        if let Some(error) = panel.error {
            rows.push(SettingRow {
                label: i18n::s(Key::SettingsLastError).to_owned(),
                value: error,
                hint: None,
                choices: Vec::new(),
                actions: Vec::new(),
            });
        }
        Some(SettingsGroup {
            title: i18n::s(Key::SyncedSettings).to_owned(),
            hint: Some(panel.shared.to_owned()),
            rows,
        })
    }

    /// *Notifications & background* (TCH-6): background checks, their interval, notifications
    /// and the system's battery and notification screens.
    fn background(&mut self, state: &AppState) -> Vec<SettingsGroup> {
        let mut background: Vec<SettingRow> = [SettingKey::BackgroundSync]
            .into_iter()
            .map(|key| self.setting_row(state, key))
            .collect();
        if state.settings.background_sync != 0 {
            background.push(self.setting_row(state, SettingKey::BackgroundIntervalMins));
        }
        background.push(self.setting_row(state, SettingKey::Notifications));
        let battery = self.link(
            i18n::s(Key::BatteryOptimization),
            Act::System(SystemScreen::Battery),
        );
        let channels = self.link(
            i18n::s(Key::NotificationSettings),
            Act::System(SystemScreen::Notifications),
        );
        background.push(SettingRow {
            label: i18n::s(Key::SystemSettings).to_owned(),
            value: String::new(),
            hint: Some(i18n::s(Key::BatteryExemptHint).to_owned()),
            choices: Vec::new(),
            actions: vec![battery, channels],
        });
        vec![SettingsGroup {
            title: i18n::s(Key::BackgroundNotifications).to_owned(),
            hint: None,
            rows: background,
        }]
    }

    fn accounts(&mut self, state: &AppState) -> Vec<SettingsGroup> {
        let mut rows = Vec::new();
        for account in state.accounts.values() {
            let id = account.id;
            let value = match &account.status {
                AccountStatus::Unverified => i18n::s(Key::NotTestedX).to_owned(),
                AccountStatus::Verified { .. } => i18n::s(Key::ConnectedX).to_owned(),
                AccountStatus::Failed { error, .. } => {
                    clean(&i18n::f(Key::Failed, &[("error", error)]))
                }
            };
            let mut actions = vec![
                self.link(i18n::s(Key::Test), Act::Run(Command::TestAccount { id })),
                self.link(i18n::s(Key::Password), Act::Reenter(id)),
                self.link(i18n::s(Key::Servers), Act::Servers(id)),
                self.link(i18n::s(Key::AddressesLink), Act::Addresses(id)),
                self.link(i18n::s(Key::Remove), Act::RemoveAccount(id)),
            ];
            // RES-2, RES-5: a device of a dail server may keep a password for the account.
            for entry in app_front::actions::device_password_actions(state, id) {
                actions.push(self.entry_link(entry));
            }
            let mut value = value;
            let mut hint: Vec<String> = Vec::new();
            if !account.display_name.is_empty() {
                hint.push(clean(&account.display_name));
            }
            if let Some(line) = app_front::device_login::line(state, id, self.lang) {
                value = format!("{value} · {}", line.text);
                hint.extend(line.detail);
            }
            rows.push(SettingRow {
                label: clean(&account.email),
                value,
                hint: (!hint.is_empty()).then(|| hint.join("\n")),
                choices: Vec::new(),
                actions,
            });
        }
        let add = self.link(
            i18n::s(Key::AddAnAccount),
            Act::Setup(super::setup::SetupAct::Open),
        );
        rows.push(SettingRow {
            label: i18n::s(Key::AnotherAccount).to_owned(),
            value: String::new(),
            hint: Some(i18n::s(Key::GmailHostingerMailOrAnyIMAPAnd).to_owned()),
            choices: Vec::new(),
            actions: vec![add],
        });
        let mut groups = vec![SettingsGroup {
            title: i18n::s(Key::Accounts).to_owned(),
            // SRV-17: on a device of a dail server the accounts are the server's.
            hint: app_front::scope::accounts_note(state, self.lang),
            rows,
        }];
        if let Some(list) = app_front::scope::own_checklist(state, self.lang) {
            groups.push(self.checklist(&list));
        }
        groups.extend(self.server_groups(state));
        groups
    }

    /// An account checklist (`app_front::scope`, SRV-17) as a group: a row per box (*Every
    /// account*, then each account) with *On* / *Off*; the other one runs the row's
    /// `set_device_accounts`. While it cannot be changed the rows have no choices and the
    /// group says why; read-only it has no rows.
    fn checklist(&mut self, list: &app_front::scope::Checklist) -> SettingsGroup {
        let rows = list
            .checks
            .iter()
            .map(|check| {
                let choices = match &check.run {
                    Some(cmd) => [(true, Key::On), (false, Key::Off)]
                        .into_iter()
                        .map(|(on, label)| {
                            let act = if on == check.checked {
                                Act::Many(Vec::new())
                            } else {
                                Act::Run(cmd.clone())
                            };
                            Choice {
                                label: i18n::s(label).to_owned(),
                                selected: on == check.checked,
                                action: self.add(act),
                            }
                        })
                        .collect(),
                    None => Vec::new(),
                };
                SettingRow {
                    label: check.label.clone(),
                    value: i18n::s(if check.checked { Key::On } else { Key::Off }).to_owned(),
                    hint: check.detail.clone(),
                    choices,
                    actions: Vec::new(),
                }
            })
            .collect();
        let hint: Vec<&str> = list
            .hint
            .iter()
            .chain(&list.locked)
            .map(String::as_str)
            .collect();
        SettingsGroup {
            title: list.title.clone(),
            hint: (!hint.is_empty()).then(|| hint.join(" ")),
            rows,
        }
    }

    /// An entry of `app_front::actions` as a settings button.
    fn entry_link(&mut self, entry: app_front::actions::Entry) -> Button {
        self.link(i18n::s(entry.label), Act::Action(entry.run))
    }

    /// The dail server under the accounts (ADR 0017, SRV-7), as the desktop's Accounts
    /// settings: the link's details with *Retry refused changes* and *Disconnect…*, each refused
    /// change with *Retry all* and *Dismiss*, then the paired devices with *Revoke…*.
    fn server_groups(&mut self, state: &AppState) -> Vec<SettingsGroup> {
        let (now, zone) = (self.now_ms(), self.zone());
        let mut groups = Vec::new();
        if state.link.is_some() {
            let mut rows: Vec<SettingRow> = app_front::server::details(state, self.lang)
                .into_iter()
                .map(|field| SettingRow {
                    label: field.label,
                    value: field.lines.join("\n"),
                    hint: None,
                    choices: Vec::new(),
                    actions: Vec::new(),
                })
                .collect();
            for rejection in app_front::server::rejections(state, self.lang, now, zone) {
                let actions = app_front::actions::rejection_actions(state, rejection.id)
                    .into_iter()
                    .map(|entry| self.entry_link(entry))
                    .collect();
                rows.push(SettingRow {
                    label: rejection.text,
                    value: rejection.when,
                    hint: Some(rejection.error),
                    choices: Vec::new(),
                    actions,
                });
            }
            let actions: Vec<Button> = app_front::actions::link_actions(state)
                .into_iter()
                .map(|entry| self.entry_link(entry))
                .collect();
            if let Some(last) = rows.last_mut() {
                last.actions.extend(actions);
            }
            groups.push(SettingsGroup {
                title: i18n::s(Key::DailServer).to_owned(),
                hint: None,
                rows,
            });
        }
        let devices = app_front::server::devices(state, self.lang, now, zone);
        if !devices.is_empty() {
            // SRV-17: each device's accounts, a group each after the list.
            let checklists: Vec<_> = devices
                .iter()
                .filter_map(|device| {
                    app_front::scope::device_checklist(state, device.id, self.lang)
                })
                .collect();
            let rows = devices
                .into_iter()
                .map(|device| {
                    let actions = app_front::actions::device_actions(state, device.id)
                        .into_iter()
                        .map(|entry| self.entry_link(entry))
                        .collect();
                    SettingRow {
                        label: device.name,
                        value: device.role,
                        hint: Some(format!(
                            "{} · {}\n{}",
                            device.paired, device.seen, device.accounts
                        )),
                        choices: Vec::new(),
                        actions,
                    }
                })
                .collect();
            groups.push(SettingsGroup {
                title: i18n::s(Key::Devices).to_owned(),
                hint: None,
                rows,
            });
            for list in &checklists {
                // Read-only: the device's row says what it carries; one note says why.
                if list.checks.is_empty() {
                    continue;
                }
                let group = self.checklist(list);
                groups.push(group);
            }
            if let Some(reason) = checklists
                .iter()
                .find(|list| list.checks.is_empty())
                .and_then(|list| list.locked.clone())
                && let Some(devices) = groups.iter_mut().find(|g| g.title == i18n::s(Key::Devices))
            {
                devices.hint = Some(reason);
            }
        }
        groups
    }

    /// The Rules section (ADR 0015, SET-5): a row per sorting rule (on/off, *Edit…*,
    /// *Delete*), then *Add a rule…* and *Apply to this mailbox*, and the push. Rule names and
    /// summaries are untrusted: cleaned plain text.
    fn rules(&mut self, state: &AppState) -> Vec<SettingsGroup> {
        let panel = app_front::rules::panel(state);
        // SRV-17: a device that does not carry every account shows the rules without their
        // controls, and says why.
        let editable = panel.locked.is_none();
        let mut rows = Vec::new();
        for rule in &panel.rows {
            let id = rule.id;
            if !editable {
                rows.push(SettingRow {
                    label: rule.name.clone(),
                    value: i18n::s(if rule.enabled { Key::On } else { Key::Off }).to_owned(),
                    hint: Some(rule.summary.clone()),
                    choices: Vec::new(),
                    actions: Vec::new(),
                });
                continue;
            }
            let choices = [(true, Key::On), (false, Key::Off)]
                .into_iter()
                .map(|(enabled, label)| {
                    self.choice(
                        i18n::s(label),
                        rule.enabled == enabled,
                        Command::EnableRule { id, enabled },
                    )
                })
                .collect();
            let actions = vec![
                self.link(i18n::s(Key::EditRule), Act::EditRule(id)),
                self.link(
                    i18n::s(Key::RuleDelete),
                    Act::Run(Command::DeleteRule { id }),
                ),
            ];
            rows.push(SettingRow {
                label: rule.name.clone(),
                value: i18n::s(if rule.enabled { Key::On } else { Key::Off }).to_owned(),
                hint: Some(rule.summary.clone()),
                choices,
                actions,
            });
        }
        let mut more = Vec::new();
        if editable {
            more.push(self.link(i18n::s(Key::AddRule), Act::AddRule));
        }
        if let Some(mailbox) = panel.mailbox {
            more.push(self.link(
                i18n::s(Key::RulesApplyHere),
                Act::Run(Command::ApplyRules { mailbox }),
            ));
        }
        rows.push(SettingRow {
            label: i18n::s(if editable {
                Key::AddRule
            } else {
                Key::RulesApplyHere
            })
            .to_owned(),
            value: String::new(),
            hint: panel
                .rows
                .is_empty()
                .then(|| i18n::s(Key::RulesEmpty).to_owned()),
            choices: Vec::new(),
            actions: more,
        });
        let store = if panel.dirty && panel.can_push {
            vec![self.link(i18n::s(Key::RulesStore), Act::Run(Command::PushSettings {}))]
        } else {
            Vec::new()
        };
        let server = SettingRow {
            label: i18n::s(Key::SettingsSyncState).to_owned(),
            value: i18n::s(if panel.dirty {
                Key::RulesNotStored
            } else {
                Key::RulesStored
            })
            .to_owned(),
            hint: None,
            choices: Vec::new(),
            actions: store,
        };
        vec![
            SettingsGroup {
                title: i18n::s(Key::RulesTitle).to_owned(),
                hint: Some(
                    panel
                        .locked
                        .clone()
                        .unwrap_or_else(|| i18n::s(Key::RulesHint).to_owned()),
                ),
                rows,
            },
            SettingsGroup {
                title: i18n::s(Key::SyncedSettings).to_owned(),
                hint: Some(i18n::s(Key::SettingsShared).to_owned()),
                rows: vec![server],
            },
        ]
    }

    /// Asks the host for a system settings screen.
    pub(super) fn system(&mut self, screen: SystemScreen) {
        self.externals.push(External::SystemSettings { screen });
    }
}
