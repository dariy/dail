//! The settings page and the account setup: the compact root's list of sections and the wider
//! windows' tabs (TCH-6), choices that run the settings commands, the
//! *Notifications & background* section, and setup from the first frame to *Sync now* (the
//! password never in a frame).

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use app_core::{AccountStatus, Command, Event, ProviderPreset, SettingKey, SettingsSection};
use app_mobile::event::{Field, SystemScreen};
use app_mobile::frame::{InputKind, SettingsPage, SetupSheet};
use app_mobile::{External, UiEvent};

use crate::support::{Phone, configure, from_drawer, requests_of};

fn page(phone: &mut Phone, section: SettingsSection) -> SettingsPage {
    phone.dispatch(Command::OpenSettings {
        section: Some(section),
    });
    phone.frame().settings.expect("the settings page")
}

/// The action of the choice `label` in the row `row`.
fn choice(page: &SettingsPage, row: &str, label: &str) -> u32 {
    page.groups
        .iter()
        .flat_map(|g| &g.rows)
        .find(|r| r.label == row)
        .unwrap_or_else(|| panic!("no row {row}"))
        .choices
        .iter()
        .find(|c| c.label == label)
        .unwrap_or_else(|| panic!("no choice {label} in {row}"))
        .action
}

fn button(page: &SettingsPage, label: &str) -> u32 {
    page.groups
        .iter()
        .flat_map(|g| &g.rows)
        .flat_map(|r| &r.actions)
        .find(|b| b.label == label)
        .unwrap_or_else(|| panic!("no button {label}"))
        .action
}

fn sheet_button(sheet: &SetupSheet, label: &str) -> u32 {
    sheet
        .actions
        .iter()
        .find(|b| b.label == label)
        .unwrap_or_else(|| panic!("no {label} in {:?}", sheet.actions))
        .action
}

#[test]
fn the_tabs_open_the_sections() {
    for (w, h) in [(700, 1000), (1280, 800)] {
        let mut phone = Phone::inbox(w, h);
        let page = page(&mut phone, SettingsSection::Appearance);
        let tabs: Vec<_> = page.tabs.iter().map(|t| t.label.as_str()).collect();
        assert_eq!(
            tabs,
            [
                "Accounts",
                "Rules",
                "Appearance",
                "General",
                "Notifications & background",
                "About",
                "Keyboard"
            ],
            "{w}x{h}: no keyboard, its tab last"
        );
        assert!(page.sections.is_empty());
        assert!(page.tabs[2].selected);
        assert_eq!(
            phone.tap(page.tabs[3].action),
            [Command::OpenSettings {
                section: Some(SettingsSection::General)
            }]
        );
        assert_eq!(phone.frame().settings.unwrap().section, "general");
        // A keyboard puts its tab before About.
        configure(&mut phone, w, h, true);
        let page = phone.frame().settings.unwrap();
        let tabs: Vec<_> = page.tabs.iter().map(|t| t.label.as_str()).collect();
        assert_eq!(
            &tabs[4..],
            ["Notifications & background", "Keyboard", "About"]
        );
        // About opens the About screen; the drawer's Settings opens the first tab.
        phone.tap(page.tabs[6].action);
        assert!(phone.frame().about.is_some());
        phone.event(UiEvent::Back);
        phone.dispatch(Command::OpenSettings {
            section: Some(SettingsSection::Index),
        });
        let page = phone.frame().settings.unwrap();
        assert_eq!(page.section, "accounts");
        assert!(page.tabs[0].selected && page.sections.is_empty());
        // Back leaves the settings as before.
        phone.event(UiEvent::Back);
        assert_eq!(phone.state().view.settings, None, "{w}x{h}");
    }
}

fn labels(page: &SettingsPage) -> Vec<(&str, bool)> {
    page.sections
        .iter()
        .map(|e| (e.label.as_str(), e.folded))
        .collect()
}

#[test]
fn a_compact_window_opens_the_settings_at_a_list_of_sections() {
    for (w, h) in [(360, 800), (360, 640)] {
        let mut phone = Phone::inbox(w, h);
        configure(&mut phone, w, h, true);
        let frame = from_drawer(&mut phone);
        assert_eq!(frame.top_bar.title, "Settings");
        let root = frame.settings.expect("the settings root");
        assert_eq!(root.section, "index");
        assert!(root.tabs.is_empty() && root.groups.is_empty());
        assert_eq!(
            labels(&root),
            [
                ("Accounts", false),
                ("Rules", false),
                ("Appearance", false),
                ("General", false),
                ("Notifications & background", false),
                ("Keyboard", false),
                ("About", false)
            ]
        );
        assert_eq!(root.sections[0].hint.as_deref(), Some("1 account(s)"));
        assert_eq!(root.sections[1].hint.as_deref(), Some("0 rule(s)"));
        assert_eq!(root.sections[0].icon, "person");

        // Without a keyboard its entry is last, folded, with a hint; still one tap away.
        configure(&mut phone, w, h, false);
        let root = phone.frame().settings.unwrap();
        assert_eq!(labels(&root)[5..], [("About", false), ("Keyboard", true)]);
        assert_eq!(
            root.sections[6].hint.as_deref(),
            Some("No keyboard attached")
        );

        // Every entry is one tap from the root; Back returns to it.
        let expected = [
            (SettingsSection::Accounts, "accounts", "Accounts"),
            (SettingsSection::Rules, "rules", "Rules"),
            (SettingsSection::Appearance, "appearance", "Appearance"),
            (SettingsSection::General, "general", "General"),
            (
                SettingsSection::Notifications,
                "notifications",
                "Notifications & background",
            ),
        ];
        for (at, (section, name, title)) in expected.into_iter().enumerate() {
            let root = phone.frame().settings.unwrap();
            assert_eq!(
                phone.tap(root.sections[at].action),
                [Command::OpenSettings {
                    section: Some(section)
                }]
            );
            let frame = phone.frame();
            assert_eq!(frame.top_bar.title, title);
            let page = frame.settings.unwrap();
            assert_eq!(page.section, name);
            assert!(page.tabs.is_empty() && page.sections.is_empty());
            assert!(!page.groups.is_empty(), "{name}");
            assert!(frame.back);
            assert_eq!(
                requests_of(&phone.event(UiEvent::Back)),
                [Command::OpenSettings {
                    section: Some(SettingsSection::Index)
                }]
            );
            assert_eq!(phone.frame().settings.unwrap().section, "index");
        }
        // The folded Keyboard opens its section.
        let root = phone.frame().settings.unwrap();
        phone.tap(root.sections[6].action);
        let frame = phone.frame();
        assert_eq!(frame.top_bar.title, "Keyboard");
        assert_eq!(frame.settings.unwrap().groups[0].title, "Hardware keyboard");
        phone.event(UiEvent::Back);
        // About opens the About screen, and closes back to the root.
        let root = phone.frame().settings.unwrap();
        assert!(phone.tap(root.sections[5].action).is_empty());
        assert!(phone.frame().about.is_some());
        phone.event(UiEvent::Back);
        let frame = phone.frame();
        assert!(frame.about.is_none());
        assert_eq!(frame.settings.unwrap().section, "index");
        // Back from the root closes the settings.
        phone.event(UiEvent::Back);
        assert_eq!(phone.state().view.settings, None);
        assert!(phone.frame().settings.is_none());
    }
}

#[test]
fn rules_are_one_tap_from_the_settings_root() {
    let mut phone = Phone::inbox(360, 640);
    let root = from_drawer(&mut phone).settings.unwrap();
    let rules = root.sections.iter().find(|e| e.label == "Rules").unwrap();
    phone.tap(rules.action);
    let page = phone.frame().settings.unwrap();
    assert_eq!(page.section, "rules");
    assert_eq!(page.groups[0].title, "Sorting rules");
}

#[test]
fn a_key_opens_the_settings_at_their_root() {
    let mut phone = Phone::inbox(360, 800);
    let requests = phone.event(UiEvent::Key {
        chord: "Ctrl+,".to_owned(),
    });
    assert_eq!(
        requests_of(&requests),
        [Command::OpenSettings {
            section: Some(SettingsSection::Index)
        }]
    );
}

#[test]
fn choices_run_the_settings_commands() {
    let mut phone = Phone::inbox(360, 800);
    let general = page(&mut phone, SettingsSection::General);
    assert_eq!(
        phone.tap(choice(&general, "Undo send", "30 s")),
        [Command::SetSetting {
            key: SettingKey::UndoSendMs,
            value: 30_000u64.into()
        }]
    );
    assert_eq!(phone.state().settings.undo_send_ms, 30_000);
    let general = phone.frame().settings.unwrap();
    let undo = general.groups[0]
        .rows
        .iter()
        .find(|r| r.label == "Undo send")
        .unwrap();
    assert_eq!(undo.value, "30 s");
    assert!(undo.choices.iter().any(|c| c.label == "30 s" && c.selected));

    let appearance = page(&mut phone, SettingsSection::Appearance);
    assert_eq!(
        phone.tap(choice(&appearance, "Mode", "Dark")),
        [Command::SetTheme {
            mode: Some(app_core::ThemeMode::Dark),
            light: None,
            dark: None
        }]
    );
    assert!(
        phone.frame().theme.is_some(),
        "the new theme goes to the host"
    );
    let appearance = phone.frame().settings.unwrap();
    phone.tap(choice(&appearance, "List density", "Compact"));
    assert_eq!(phone.state().settings.list_density, 1);

    let keys = page(&mut phone, SettingsSection::Keys);
    assert_eq!(
        phone.tap(choice(&keys, "Keys", "Vim")),
        [Command::SetKeyPreset {
            preset: app_core::KeyPreset::Vim
        }]
    );
    assert!(keys.groups[1].rows.iter().any(|r| r.label == "Archive"));
}

#[test]
fn background_and_notifications_have_a_section_of_their_own() {
    let mut phone = Phone::inbox(360, 800);
    let only_general = page(&mut phone, SettingsSection::General);
    assert_eq!(
        only_general.groups.len(),
        2,
        "General, then the synced settings"
    );
    assert!(
        !only_general
            .groups
            .iter()
            .flat_map(|g| &g.rows)
            .any(|r| r.label == "Notifications" || r.label == "Mail checks in the background")
    );
    let general = page(&mut phone, SettingsSection::Notifications);
    let group = general
        .groups
        .iter()
        .find(|g| g.title == "Background & notifications")
        .unwrap();
    let labels: Vec<_> = group.rows.iter().map(|r| r.label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "Mail checks in the background",
            "Check every",
            "Notifications",
            "System settings"
        ]
    );
    phone.tap(choice(&general, "Mail checks in the background", "Push"));
    assert_eq!(phone.state().settings.background_sync, 2);
    let general = phone.frame().settings.unwrap();
    phone.tap(choice(&general, "Check every", "1 h"));
    assert_eq!(phone.state().settings.background_interval_mins, 60);
    phone.externals();
    let general = phone.frame().settings.unwrap();
    phone.tap(button(&general, "Battery optimization"));
    assert_eq!(
        phone.externals(),
        [External::SystemSettings {
            screen: SystemScreen::Battery
        }]
    );
    // Only while open: no interval to choose.
    let general = phone.frame().settings.unwrap();
    phone.tap(choice(
        &general,
        "Mail checks in the background",
        "Only while open",
    ));
    let general = phone.frame().settings.unwrap();
    assert!(
        !general
            .groups
            .iter()
            .flat_map(|g| &g.rows)
            .any(|r| r.label == "Check every")
    );
}

#[test]
fn accounts_can_be_tested_and_removed_after_a_confirmation() {
    let mut phone = Phone::inbox(360, 800);
    let account = *phone.state().accounts.keys().next().unwrap();
    let accounts = page(&mut phone, SettingsSection::Accounts);
    assert_eq!(accounts.groups[0].rows[0].label, "alice@example.com");
    assert_eq!(
        phone.tap(button(&accounts, "Test")),
        [Command::TestAccount { id: account }]
    );
    let accounts = phone.frame().settings.unwrap();
    assert_eq!(
        phone.tap(button(&accounts, "Remove")),
        [Command::OpenPalette {}]
    );
    let sheet = phone.frame().palette.unwrap();
    assert!(sheet.prompt.unwrap().starts_with("Remove this account?"));
    let yes = sheet.sections[0].rows[0].action;
    let got = phone.tap(yes);
    assert_eq!(
        got[0],
        Command::RemoveAccount {
            id: account,
            confirm: true
        }
    );
    assert!(phone.state().accounts.is_empty());
}

#[test]
fn setup_adds_tests_and_syncs_an_account_without_showing_the_password() {
    let mut phone = Phone::new(app_core::AppState::default(), 360, 800);
    // A profile without accounts opens the setup once.
    let frame = phone.frame();
    assert!(frame.back);
    let sheet = frame.setup.expect("the setup opens on its own");
    assert_eq!(sheet.step, "1 / 4  Provider");
    let custom = sheet
        .presets
        .iter()
        .find(|p| p.label == "Other IMAP / SMTP")
        .unwrap()
        .action;
    phone.tap(custom);
    let sheet = phone.frame().setup.unwrap();
    phone.tap(sheet_button(&sheet, "Next"));
    let sheet = phone.frame().setup.unwrap();
    assert_eq!(sheet.step, "2 / 4  Address");
    let kinds: Vec<_> = sheet.fields.iter().map(|f| (f.field, f.input)).collect();
    assert_eq!(
        kinds,
        [
            (Field::Email, InputKind::Email),
            (Field::Name, InputKind::Name),
            (Field::Imap, InputKind::Server),
            (Field::Smtp, InputKind::Server),
        ]
    );
    assert!(sheet.actions.is_empty(), "nothing to go on with yet");
    phone.event(UiEvent::Text {
        field: Field::Email,
        text: "me@example.org".to_owned(),
    });
    let sheet = phone.frame().setup.unwrap();
    assert!(sheet.error.as_deref().unwrap().starts_with("IMAP"));
    assert_eq!(
        phone.tap(sheet_button(&sheet, "Find servers")),
        [Command::DiscoverServers {
            email: "me@example.org".to_owned()
        }]
    );
    let version = sheet.fields[2].value.version;
    phone.ingest(Event::ServersDiscovered {
        email: "me@example.org".to_owned(),
        imap: app_core::Endpoint::parse("imap.example.org:993").unwrap(),
        smtp: app_core::Endpoint::parse("smtp.example.org:465").unwrap(),
        source: "autoconfig".to_owned(),
    });
    let sheet = phone.frame().setup.unwrap();
    assert_eq!(sheet.fields[2].value.text, "imap.example.org:993:tls");
    assert!(
        sheet.fields[2].value.version > version,
        "the host reloads the field"
    );
    phone.tap(sheet_button(&sheet, "Next"));
    let sheet = phone.frame().setup.unwrap();
    assert_eq!(sheet.fields[0].input, InputKind::Password);
    phone.event(UiEvent::Text {
        field: Field::Password,
        text: "hunter2-secret".to_owned(),
    });
    let frame = phone.frame();
    assert!(!serde_json::to_string(&frame).unwrap().contains("hunter2"));
    let sheet = frame.setup.unwrap();
    let got = phone.tap(sheet_button(&sheet, "Add and test"));
    assert!(
        matches!(&got[0], Command::AddAccount { preset: ProviderPreset::Custom, email, .. } if email == "me@example.org")
    );
    let id = *phone.state().accounts.keys().next().unwrap();
    assert_eq!(got[1], Command::TestAccount { id });
    let sheet = phone.frame().setup.unwrap();
    assert!(sheet.busy);
    assert!(sheet.fields.is_empty());
    phone.ingest(Event::AccountVerified { account: id });
    let sheet = phone.frame().setup.unwrap();
    assert_eq!(
        phone.tap(sheet_button(&sheet, "Sync now")),
        [Command::SyncNow { account: Some(id) }]
    );
    assert!(phone.frame().setup.is_none());
    // Once closed, it does not open again on its own.
    assert!(phone.frame().setup.is_none());
}

/// STORE-12: a Microsoft address stops at the address step with a clear reason; Gmail's password step links to
/// Google's App Password page.
#[test]
fn oauth_only_addresses_stop_early_and_gmail_links_to_app_passwords() {
    let mut phone = Phone::new(app_core::AppState::default(), 360, 800);
    let sheet = phone.frame().setup.unwrap();
    let custom = sheet
        .presets
        .iter()
        .find(|p| p.label == "Other IMAP / SMTP")
        .unwrap()
        .action;
    phone.tap(custom);
    let sheet = phone.frame().setup.unwrap();
    phone.tap(sheet_button(&sheet, "Next"));
    phone.event(UiEvent::Text {
        field: Field::Email,
        text: "someone@Hotmail.co.uk".to_owned(),
    });
    let sheet = phone.frame().setup.unwrap();
    let error = sheet.error.unwrap();
    assert!(
        error.starts_with("Microsoft addresses need a sign-in"),
        "{error}"
    );
    assert!(sheet.actions.iter().all(|a| a.label != "Next"));

    // Back to the providers, then Gmail.
    phone.event(UiEvent::Back);
    let sheet = phone.frame().setup.unwrap();
    assert_eq!(sheet.step, "1 / 4  Provider");
    let gmail = sheet
        .presets
        .iter()
        .find(|p| p.label == "Gmail")
        .unwrap()
        .action;
    phone.tap(gmail);
    let sheet = phone.frame().setup.unwrap();
    phone.tap(sheet_button(&sheet, "Next"));
    phone.event(UiEvent::Text {
        field: Field::Email,
        text: "me@gmail.com".to_owned(),
    });
    let sheet = phone.frame().setup.unwrap();
    phone.tap(sheet_button(&sheet, "Next"));
    let sheet = phone.frame().setup.unwrap();
    assert_eq!(sheet.fields[0].input, InputKind::Password);
    let _ = phone.externals();
    phone.tap(sheet_button(&sheet, "Create an App Password"));
    assert_eq!(
        phone.externals(),
        [External::OpenUrl {
            url: "https://myaccount.google.com/apppasswords".to_owned()
        }]
    );
    assert!(phone.frame().setup.is_some(), "the setup stays open");
}

#[test]
fn a_failed_login_tries_another_password_and_the_banner_reenters_it() {
    let mut phone = Phone::new(app_core::AppState::default(), 360, 800);
    let sheet = phone.frame().setup.unwrap();
    phone.tap(sheet_button(&sheet, "Next"));
    phone.event(UiEvent::Text {
        field: Field::Email,
        text: "me@gmail.com".to_owned(),
    });
    let sheet = phone.frame().setup.unwrap();
    assert_eq!(sheet.fields.len(), 2, "Gmail needs no servers");
    phone.tap(sheet_button(&sheet, "Next"));
    phone.event(UiEvent::Text {
        field: Field::Password,
        text: "wrong".to_owned(),
    });
    let sheet = phone.frame().setup.unwrap();
    assert_eq!(sheet.fields[0].label, "App Password");
    phone.tap(sheet_button(&sheet, "Add and test"));
    let id = *phone.state().accounts.keys().next().unwrap();
    phone.ingest(Event::AccountVerifyFailed {
        account: id,
        error: "IMAP LOGIN failed: [AUTHENTICATIONFAILED]".to_owned(),
    });
    let sheet = phone.frame().setup.unwrap();
    assert!(
        sheet
            .error
            .as_deref()
            .unwrap()
            .contains("AUTHENTICATIONFAILED")
    );
    assert_eq!(
        phone.tap(sheet_button(&sheet, "Try another password")),
        [Command::RemoveAccount { id, confirm: true }]
    );
    let sheet = phone.frame().setup.unwrap();
    assert_eq!(sheet.step, "3 / 4  Password");
    let labels: Vec<&str> = sheet.actions.iter().map(|a| a.label.as_str()).collect();
    // Only Gmail's link (STORE-12): no submit without a password.
    assert_eq!(
        labels,
        ["Create an App Password"],
        "the old password is gone"
    );
    // Back steps back, then closes.
    phone.event(UiEvent::Back);
    phone.event(UiEvent::Back);
    phone.event(UiEvent::Back);
    assert!(phone.frame().setup.is_none());

    // An existing account whose login fails: the banner's fix is the password form.
    let mut phone = Phone::inbox(360, 800);
    let id = *phone.state().accounts.keys().next().unwrap();
    phone.ingest(Event::AccountVerifyFailed {
        account: id,
        error: "IMAP LOGIN failed: [AUTHENTICATIONFAILED] Invalid credentials".to_owned(),
    });
    assert!(matches!(
        phone.state().accounts[&id].status,
        AccountStatus::Failed { .. }
    ));
    let banner = phone.frame().banner.unwrap();
    phone.tap(banner.action.expect("a fix").action);
    let sheet = phone.frame().setup.expect("the password form");
    assert_eq!(sheet.title, "Change the password");
    assert_eq!(sheet.step, "alice@example.com");
    phone.event(UiEvent::Text {
        field: Field::Password,
        text: "right".to_owned(),
    });
    let sheet = phone.frame().setup.unwrap();
    let got = phone.tap(sheet_button(&sheet, "Save and test"));
    assert!(matches!(got[0], Command::SetPassword { id: got_id, .. } if got_id == id));
}

/// A rule that stars mail from `news@` (SET-5).
pub fn news_rule() -> Command {
    Command::SaveRule {
        id: None,
        rule: app_core::Rule {
            name: "News".into(),
            enabled: true,
            when: app_core::Condition::From {
                contains: "news@".into(),
            },
            then: vec![app_core::RuleAction::Star],
        },
    }
}

/// SET-5: the Rules section lists the rules with on/off, *Edit…* and *Delete*, adds one through
/// the palette's steps, and stores the edits on the server.
#[test]
fn the_rules_section_drives_the_rule_commands() {
    let mut phone = Phone::inbox(360, 800);
    phone.dispatch(news_rule());
    let id = *phone.state().synced.settings.rules.keys().next().unwrap();
    let rules = page(&mut phone, SettingsSection::Rules);
    assert_eq!(rules.section, "rules");
    let row = rules.groups[0]
        .rows
        .iter()
        .find(|r| r.label == "News")
        .unwrap();
    assert!(row.hint.as_deref().unwrap().contains("news@"), "{row:?}");
    let off = choice(&rules, "News", "Off");
    assert_eq!(phone.tap(off), [Command::EnableRule { id, enabled: false }]);
    let rules = page(&mut phone, SettingsSection::Rules);
    let delete = button(&rules, "Delete");
    assert_eq!(phone.tap(delete), [Command::DeleteRule { id }]);
    let rules = page(&mut phone, SettingsSection::Rules);
    let store = button(&rules, "Store on the server");
    assert_eq!(phone.tap(store), [Command::PushSettings {}]);
    let rules = page(&mut phone, SettingsSection::Rules);
    let add = button(&rules, "Add a rule…");
    assert_eq!(phone.tap(add), [Command::OpenPalette {}]);
    let sheet = phone
        .frame()
        .palette
        .expect("the palette at the first step");
    assert_eq!(sheet.prompt.as_deref(), Some("Match mail by what?"));
}

#[test]
fn resizing_moves_between_the_root_and_the_tabs() {
    let mut phone = Phone::inbox(360, 800);
    phone.dispatch(Command::OpenSettings {
        section: Some(SettingsSection::Index),
    });
    assert_eq!(phone.frame().settings.unwrap().section, "index");
    configure(&mut phone, 700, 1000, false);
    let page = phone.frame().settings.unwrap();
    assert_eq!(page.section, "accounts");
    assert!(page.tabs[0].selected && page.tabs[0].label == "Accounts");
    assert!(!page.groups.is_empty() && page.sections.is_empty());

    let mut phone = Phone::inbox(700, 1000);
    phone.dispatch(Command::OpenSettings {
        section: Some(SettingsSection::Rules),
    });
    assert!(!phone.frame().settings.unwrap().tabs.is_empty());
    configure(&mut phone, 360, 800, false);
    let frame = phone.frame();
    assert_eq!(frame.top_bar.title, "Rules");
    let page = frame.settings.unwrap();
    assert_eq!(page.section, "rules");
    assert!(page.tabs.is_empty() && page.sections.is_empty());
    phone.event(UiEvent::Back);
    assert_eq!(phone.frame().settings.unwrap().section, "index");
}

#[test]
fn escape_agrees_with_back_in_the_compact_settings() {
    let escape = || UiEvent::Key {
        chord: "Escape".to_owned(),
    };
    let mut phone = Phone::inbox(360, 800);
    phone.dispatch(Command::OpenSettings {
        section: Some(SettingsSection::Rules),
    });
    assert_eq!(
        {
            phone.take();
            requests_of(&phone.event(escape()))
        },
        [Command::OpenSettings {
            section: Some(SettingsSection::Index)
        }]
    );
    assert_eq!(
        {
            phone.take();
            requests_of(&phone.event(escape()))
        },
        [Command::CloseSettings {}]
    );
    assert_eq!(phone.state().view.settings, None);
    // A medium window closes them from a tab, as before.
    let mut phone = Phone::inbox(700, 1000);
    phone.dispatch(Command::OpenSettings {
        section: Some(SettingsSection::Rules),
    });
    assert_eq!(
        {
            phone.take();
            requests_of(&phone.event(escape()))
        },
        [Command::CloseSettings {}]
    );
}

/// The *Synced settings* group of General (TCH-7).
fn synced(phone: &mut Phone) -> app_mobile::frame::SettingsGroup {
    phone.dispatch(Command::OpenSettings {
        section: Some(SettingsSection::General),
    });
    phone
        .frame()
        .settings
        .unwrap()
        .groups
        .into_iter()
        .find(|g| g.title == "Settings on the server")
        .expect("the synced settings group")
}

fn row<'a>(
    group: &'a app_mobile::frame::SettingsGroup,
    label: &str,
) -> &'a app_mobile::frame::SettingRow {
    group
        .rows
        .iter()
        .find(|r| r.label == label)
        .unwrap_or_else(|| panic!("no row {label}"))
}

#[test]
fn settings_sync_has_its_rows_under_general() {
    for (w, h) in [(360, 800), (1280, 800)] {
        let mut phone = Phone::inbox(w, h);
        let account = *phone.state().accounts.keys().next().unwrap();
        let group = synced(&mut phone);
        let labels: Vec<_> = group.rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Settings account",
                "Last pulled",
                "Last stored",
                "Settings sync"
            ],
            "{w}x{h}"
        );
        // No account chosen: the first one, marked so; a tap chooses it.
        let picker = row(&group, "Settings account");
        assert!(picker.value.contains("alice@example.com") && picker.value != "alice@example.com");
        assert_eq!(picker.choices.len(), phone.state().accounts.len());
        assert_eq!(
            phone.tap(picker.choices[0].action),
            [Command::SetSettingsAccount { account }]
        );
        let group = synced(&mut phone);
        assert_eq!(row(&group, "Settings account").value, "alice@example.com");
        assert_eq!(row(&group, "Last stored").value, "Never");

        // A pull runs: the row says so and offers no second one.
        let pulled = row(&group, "Last pulled");
        if pulled.actions.is_empty() {
            // `set_settings_account` pulls at once.
            assert_eq!(pulled.value, "reading from the server…");
        } else {
            assert_eq!(
                phone.tap(pulled.actions[0].action),
                [Command::PullSettings {
                    account: Some(account)
                }]
            );
        }
        let group = synced(&mut phone);
        let pulled = row(&group, "Last pulled");
        assert_eq!(pulled.value, "reading from the server…");
        assert!(pulled.actions.is_empty());
        phone.ingest(Event::SettingsRead {
            account,
            copy: None,
            document: None,
        });
        let group = synced(&mut phone);
        let pulled = row(&group, "Last pulled");
        assert_eq!(pulled.value, "just now");
        assert_eq!(pulled.actions[0].label, "Pull now");
        assert_eq!(
            phone.tap(pulled.actions[0].action),
            [Command::PullSettings {
                account: Some(account)
            }]
        );

        // A failed pull shows its error with the code.
        phone.ingest(Event::SettingsFailed {
            account,
            write: false,
            error: "ERR023: the server said no".to_owned(),
        });
        let group = synced(&mut phone);
        assert!(row(&group, "Last error").value.starts_with("ERR023: "));

        // A rule change waits for a push; *Store on the server* pushes, and the push lands.
        phone.dispatch(news_rule());
        phone.dispatch(Command::PullSettings { account: None });
        phone.ingest(Event::SettingsRead {
            account,
            copy: None,
            document: None,
        });
        let group = synced(&mut phone);
        let store = row(&group, "Settings sync");
        assert_eq!(
            phone.tap(store.actions[0].action),
            [Command::PushSettings {}]
        );
        phone.ingest(Event::SettingsWritten { account });
        let group = synced(&mut phone);
        assert_eq!(row(&group, "Last stored").value, "just now");
        assert!(row(&group, "Settings sync").actions.is_empty());
        assert!(group.rows.iter().all(|r| r.label != "Last error"));
    }
}

/// PAR-5: an account's *Servers* opens *Edit servers* in the setup sheet with its servers;
/// *Save and test* sends the changed one and the test, a failed test offers *Edit again*.
#[test]
fn edit_servers_changes_a_server_and_tests_the_login() {
    let mut phone = Phone::inbox(400, 800);
    let account = *phone.state().accounts.keys().next().unwrap();
    let imap = phone.state().accounts[&account].imap.to_string();
    let page = page(&mut phone, SettingsSection::Accounts);
    assert!(phone.tap(button(&page, "Servers")).is_empty());
    let sheet = phone.frame().setup.expect("the form opens");
    assert_eq!(sheet.title, "Edit servers");
    let fields: Vec<(Field, &str)> = sheet
        .fields
        .iter()
        .map(|f| (f.field, f.value.text.as_str()))
        .collect();
    assert_eq!(fields[0], (Field::Imap, imap.as_str()));
    assert_eq!(fields[1].0, Field::Smtp);
    assert!(sheet.fields.iter().all(|f| f.input == InputKind::Server));
    phone.event(UiEvent::Text {
        field: Field::Smtp,
        text: "mail.example.org".into(),
    });
    let sheet = phone.frame().setup.unwrap();
    assert!(sheet.error.as_deref().unwrap().starts_with("SMTP: "));
    assert!(sheet.actions.iter().all(|b| b.label != "Save and test"));
    phone.event(UiEvent::Text {
        field: Field::Smtp,
        text: "mail.example.org:587".into(),
    });
    let sheet = phone.frame().setup.unwrap();
    let sent = phone.tap(sheet_button(&sheet, "Save and test"));
    assert_eq!(
        sent,
        [
            Command::UpdateAccount {
                id: account,
                display_name: None,
                imap: None,
                smtp: Some(app_core::Endpoint::parse("mail.example.org:587").unwrap()),
                login: None,
            },
            Command::TestAccount { id: account },
        ]
    );
    let sheet = phone.frame().setup.unwrap();
    assert!(sheet.busy && sheet.fields.is_empty());
    phone.ingest(Event::AccountVerifyFailed {
        account,
        error: "SMTP AUTH failed".into(),
    });
    let sheet = phone.frame().setup.unwrap();
    assert!(sheet.error.as_deref().unwrap().contains("SMTP AUTH failed"));
    phone.tap(sheet_button(&sheet, "Edit again"));
    let sheet = phone.frame().setup.unwrap();
    assert_eq!(sheet.fields[1].value.text, "mail.example.org:587");
    assert_eq!(sheet.back.label, "Cancel");
    phone.tap(sheet.back.action);
    assert!(phone.frame().setup.is_none());
}

/// FLOW-6: a double tap on a palette row chooses once. The second tap comes before the next
/// frame, whose rows are of the next step; it must not choose the row there at its place.
#[test]
fn a_double_tap_on_a_rule_step_row_chooses_once() {
    let at_first_step = || {
        let mut phone = Phone::inbox(360, 800);
        let rules = page(&mut phone, SettingsSection::Rules);
        phone.tap(button(&rules, "Add a rule…"));
        let sheet = phone.frame().palette.unwrap();
        assert_eq!(sheet.prompt.as_deref(), Some("Match mail by what?"));
        let row = sheet.sections[0].rows[0].action;
        (phone, row)
    };
    let (mut once, row) = at_first_step();
    once.tap(row);
    let want = once.frame().palette.unwrap();
    assert_ne!(want.prompt.as_deref(), Some("Match mail by what?"));
    let (mut twice, row) = at_first_step();
    twice.tap(row);
    twice.tap(row);
    let got = twice.frame().palette.unwrap();
    assert_eq!(
        (got.prompt, got.query.text),
        (want.prompt, want.query.text),
        "the second tap chose nothing"
    );
}

/// FLOW-6: a provider, then *Next*, with no frame between: both run, as a button of the same
/// step keeps working after a tap that did not change the step.
#[test]
fn a_provider_then_next_runs_before_the_next_frame() {
    let mut phone = Phone::new(app_core::AppState::default(), 360, 800);
    let first = phone.frame().setup.unwrap();
    let next = sheet_button(&first, "Next");
    phone.tap(first.presets[1].action);
    phone.tap(next);
    let sheet = phone.frame().setup.unwrap();
    assert_ne!(sheet.step, first.step, "Next ran");
    assert!(sheet.presets.is_empty(), "past the provider step");
}

/// PAR-6: an account's *Addresses* lists them in the setup sheet; a tap edits one, the signature
/// has several lines, *Save* returns to the list once stored, Back goes to the list, then closes.
#[test]
fn sending_addresses_are_listed_edited_and_removed() {
    let mut phone = Phone::inbox(400, 800);
    let account = *phone.state().accounts.keys().next().unwrap();
    let page = page(&mut phone, SettingsSection::Accounts);
    assert!(phone.tap(button(&page, "Addresses")).is_empty());
    let sheet = phone.frame().setup.expect("the form opens");
    assert_eq!(sheet.title, "Sending addresses");
    assert_eq!(sheet.presets.len(), 1);
    assert_eq!(sheet.presets[0].hint, "the account's own address");
    phone.tap(sheet_button(&sheet, "Add an address"));
    let sheet = phone.frame().setup.unwrap();
    let fields: Vec<(Field, InputKind)> = sheet.fields.iter().map(|f| (f.field, f.input)).collect();
    assert_eq!(
        fields,
        [
            (Field::Email, InputKind::Email),
            (Field::Name, InputKind::Name),
            (Field::Signature, InputKind::Multiline),
        ]
    );
    assert!(sheet.actions.is_empty(), "nothing to save or remove yet");
    for (field, text) in [
        (Field::Email, "sales@example.org"),
        (Field::Name, "Sales"),
        (Field::Signature, "Sales team\nExample Ltd."),
    ] {
        phone.event(UiEvent::Text {
            field,
            text: text.into(),
        });
    }
    let sheet = phone.frame().setup.unwrap();
    assert_eq!(
        phone.tap(sheet_button(&sheet, "Save")),
        [Command::SetIdentity {
            account,
            email: "sales@example.org".into(),
            name: Some("Sales".into()),
            signature: Some("Sales team\nExample Ltd.".into()),
        }]
    );
    let sheet = phone.frame().setup.unwrap();
    assert_eq!(sheet.presets.len(), 2, "stored: the list is back");
    phone.tap(sheet.presets[1].action);
    let sheet = phone.frame().setup.unwrap();
    assert_eq!(sheet.title, "Edit address");
    assert_eq!(sheet.fields[2].value.text, "Sales team\nExample Ltd.");
    phone.event(UiEvent::Back);
    let sheet = phone.frame().setup.unwrap();
    assert_eq!(sheet.title, "Sending addresses");
    phone.tap(sheet.presets[1].action);
    let sheet = phone.frame().setup.unwrap();
    assert_eq!(
        phone.tap(sheet_button(&sheet, "Remove")),
        [Command::RemoveIdentity {
            account,
            email: "sales@example.org".into()
        }]
    );
    let sheet = phone.frame().setup.unwrap();
    assert_eq!(sheet.presets.len(), 1);
    phone.event(UiEvent::Back);
    assert!(phone.frame().setup.is_none(), "closed");
}

/// RES-2: once the dail server accepted a new password, a phone that keeps the old one offers to
/// keep the new one too; *Remove from this device…* is among the account's links.
#[test]
fn a_new_password_can_be_kept_on_this_phone_too() {
    let state = crate::support::keeps_credentials(crate::support::synced_state());
    let id = *state.accounts.keys().next().unwrap();
    let mut phone = Phone::new(state, 360, 800);
    let page = page(&mut phone, SettingsSection::Accounts);
    button(&page, "Remove from this device…");
    phone.tap(button(&page, "Password"));
    phone.event(UiEvent::Text {
        field: Field::Password,
        text: "new secret".to_owned(),
    });
    let sheet = phone.frame().setup.unwrap();
    phone.tap(sheet_button(&sheet, "Save and test"));
    phone.ingest(Event::AccountVerified { account: id });
    let sheet = phone.frame().setup.unwrap();
    assert!(!format!("{sheet:?}").contains("new secret"));
    let sent = phone.tap(sheet_button(&sheet, "Keep it on this device too"));
    assert!(
        matches!(
            &sent[..],
            [Command::SetDeviceCredentials { account, login: None, password, servers: Some(_) }]
                if *account == id && password.expose() == "new secret"
        ),
        "{sent:?}"
    );
    let sheet = phone.frame().setup.unwrap();
    assert!(sheet.busy, "this phone tests the login");
    let labels: Vec<&str> = sheet.actions.iter().map(|b| b.label.as_str()).collect();
    assert_eq!(labels, ["Sync now"]);
}

/// RES-5: *Also on this device…* takes the first username and password of an account, for the
/// servers on screen only. No frame and no state has the password.
#[test]
fn a_phone_takes_the_first_password_of_an_account() {
    let mut state = crate::support::keeps_credentials(crate::support::synced_state());
    let id = *state.accounts.keys().next().unwrap();
    let email = state.accounts[&id].email.clone();
    let host = state.accounts[&id].imap.host.clone();
    state.link.as_mut().unwrap().credentials.clear();
    let mut phone = Phone::new(state, 360, 800);
    let accounts = page(&mut phone, SettingsSection::Accounts);
    phone.tap(button(&accounts, "Also on this device…"));
    let type_password = |phone: &mut Phone| {
        phone.event(UiEvent::Text {
            field: Field::Password,
            text: "hunter2".to_owned(),
        });
    };
    // Every frame and state on the way, the password in none of them.
    let look = |phone: &mut Phone| {
        let frame = phone.frame();
        let texts = [
            serde_json::to_string(&frame).unwrap(),
            serde_json::to_string(phone.state()).unwrap(),
            format!("{frame:?}"),
        ];
        assert!(texts.iter().all(|text| !text.contains("hunter2")));
        frame.setup.unwrap()
    };
    let sheet = look(&mut phone);
    assert_eq!(sheet.title, "Also on this device");
    assert_eq!(sheet.fields[0].label, "Username");
    assert_eq!(sheet.fields[0].value.text, email);
    let note = sheet.note.unwrap();
    assert!(note.contains(&format!("IMAP server: {host}:993 · TLS")));
    assert!(note.contains("If you lose this device"));
    assert!(sheet.actions.is_empty(), "no password yet");
    type_password(&mut phone);
    let sheet = look(&mut phone);
    let save = sheet_button(&sheet, "Save and test");

    // The dail server names another mail server meanwhile. The old button sends nothing.
    let mut moved = phone.state().clone();
    moved.accounts[&id].imap.host = "imap.elsewhere.example".into();
    phone.engine = app_core::Engine::new(moved);
    assert!(phone.tap(save).is_empty());
    let sheet = look(&mut phone);
    assert!(sheet.error.unwrap().contains("has just named"));
    let labels: Vec<&str> = sheet.actions.iter().map(|b| b.label.as_str()).collect();
    assert_eq!(labels, ["Show the new servers"]);
    let version = sheet.fields[1].value.version;
    phone.tap(sheet.actions[0].action);
    let sheet = look(&mut phone);
    assert!(sheet.warning.is_some());
    assert!(sheet.note.unwrap().contains("Changed. It was"));
    assert!(sheet.actions.is_empty(), "the password is typed again");
    assert_ne!(sheet.fields[1].value.version, version, "the field clears");
    type_password(&mut phone);
    let sheet = look(&mut phone);
    phone.tap(sheet_button(&sheet, "Save and test"));
    let sheet = look(&mut phone);
    assert!(sheet.busy && sheet.fields.is_empty());
    let kept = &phone.state().link.as_ref().unwrap().credentials[&id];
    let test = kept.testing.as_ref().unwrap();
    assert_eq!(test.servers.imap.host, "imap.elsewhere.example");
    let attempt = test.attempt;
    phone.ingest(Event::DeviceCredentialsStored {
        account: id,
        attempt,
        verified: true,
        error: None,
    });
    let sheet = look(&mut phone);
    assert!(sheet.note.unwrap().starts_with("Connected."));
    phone.event(UiEvent::Back);
    let accounts = page(&mut phone, SettingsSection::Accounts);
    assert!(format!("{accounts:?}").contains("Also on this device"));
    button(&accounts, "Password on this device…");
}

/// RES-5: while the dail server is away, the top bar and the account's row say *Direct*, or that
/// this phone needs a password.
#[test]
fn direct_and_a_needed_password_are_shown() {
    let mut state = crate::support::keeps_credentials(crate::support::synced_state());
    let id = *state.accounts.keys().next().unwrap();
    let link = state.link.as_mut().unwrap();
    link.status = app_core::LinkStatus::Offline;
    link.direct.insert(id, app_core::DirectAccount::default());
    let mut needed = state.clone();
    let link = needed.link.as_mut().unwrap();
    link.direct.clear();
    link.credentials.get_mut(&id).unwrap().stale = true;
    for (state, bar, row) in [
        (state, "Direct · ", " · Direct"),
        (
            needed,
            "Offline · Password needed on this device",
            " · Password needed on this device",
        ),
    ] {
        let mut phone = Phone::new(state, 360, 800);
        let subtitle = phone.frame().top_bar.subtitle.unwrap();
        assert!(subtitle.starts_with(bar), "{subtitle}");
        let page = page(&mut phone, SettingsSection::Accounts);
        assert!(page.groups[0].rows[0].value.ends_with(row), "{page:?}");
    }
}
