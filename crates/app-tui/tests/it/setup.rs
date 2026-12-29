//! Account setup in the TUI: preset → address → masked password → add_account → test_account →
//! sync_now, and another password after a failed login.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::panic)]

use app_core::{AppState, Command, Endpoint, Event, ProviderPreset};
use ratatui::crossterm::event::{KeyCode, KeyModifiers};

use crate::support::Term;

/// Walks the wizard up to the password and submits it. Returns the new account.
fn added(t: &mut Term) -> app_core::AccountId {
    // No accounts: Enter starts the setup.
    t.key(KeyCode::Enter);
    assert!(t.tui.setup_open());
    t.key(KeyCode::Enter); // Gmail
    t.typed("alice@gmail.com");
    t.key(KeyCode::Enter);
    t.key(KeyCode::Enter); // no name
    t.typed("app pass word");
    let screen = t.screen();
    assert!(
        !screen.contains("app pass"),
        "the password is masked:\n{screen}"
    );
    assert!(screen.contains("App Password: •••••••••••••"), "{screen}");
    t.key(KeyCode::Enter);
    // The setup's own request (its reply carries the new account's ID).
    let Some(Command::AddAccount {
        preset,
        email,
        password,
        ..
    }) = t.out.first().map(|r| r.cmd.clone())
    else {
        panic!("{:?}", t.out);
    };
    assert_eq!(preset, ProviderPreset::Gmail);
    assert_eq!(email, "alice@gmail.com");
    assert_eq!(password.as_ref().unwrap().expose(), "app pass word");
    // add_account, then (from its reply) test_account, both the setup's own.
    assert!(t.pump().is_empty());
    let id = *t.engine.state().accounts.keys().next().unwrap();
    let screen = t.screen();
    assert!(screen.contains("Testing the login"), "{screen}");
    id
}

#[test]
fn a_new_account_is_added_tested_and_synced() {
    let mut t = Term::new(AppState::default(), 40, 20);
    insta::assert_snapshot!(t.screen());
    let id = added(&mut t);
    t.ingest(Event::AccountVerified { account: id });
    assert!(t.screen().contains("Connected."));
    t.key(KeyCode::Enter);
    assert_eq!(t.pump(), [Command::SyncNow { account: Some(id) }]);
    assert!(!t.tui.setup_open());
}

#[test]
fn a_failed_login_can_be_retried_with_another_password() {
    let mut t = Term::new(AppState::default(), 80, 24);
    let id = added(&mut t);
    t.ingest(Event::AccountVerifyFailed {
        account: id,
        error: "IMAP LOGIN failed: [AUTHENTICATIONFAILED]".into(),
    });
    let screen = t.screen();
    assert!(screen.contains("AUTHENTICATIONFAILED"), "{screen}");
    t.key(KeyCode::Char('p'));
    assert_eq!(t.pump(), [Command::RemoveAccount { id, confirm: true }]);
    let screen = t.screen();
    assert!(
        screen.contains("App Password: ▏"),
        "an empty field again:\n{screen}"
    );
}

#[test]
fn custom_servers_are_checked_before_the_password() {
    let mut t = Term::new(AppState::default(), 80, 24);
    t.key(KeyCode::Enter);
    t.key(KeyCode::Down);
    t.key(KeyCode::Down);
    t.key(KeyCode::Enter); // Other IMAP / SMTP
    t.typed("me@example.com");
    t.key(KeyCode::Tab);
    t.key(KeyCode::Tab);
    t.typed("imap.example.com:notaport");
    t.key(KeyCode::Tab);
    t.typed("smtp.example.com:465");
    t.key(KeyCode::Enter);
    let screen = t.screen();
    assert!(screen.contains("IMAP:"), "{screen}");
    assert!(!screen.contains("Password:"));
    assert!(t.take().is_empty());
}

#[test]
fn ctrl_f_finds_the_custom_servers() {
    let mut t = Term::new(AppState::default(), 120, 24);
    t.key(KeyCode::Enter);
    t.key(KeyCode::Down);
    t.key(KeyCode::Down);
    t.key(KeyCode::Enter); // Other IMAP / SMTP
    t.typed("me@example.org");
    assert!(t.screen().contains("Ctrl+F finds the servers"));
    t.chord(KeyModifiers::CONTROL, KeyCode::Char('f'));
    assert_eq!(
        t.out.iter().map(|r| r.cmd.clone()).collect::<Vec<_>>(),
        [Command::DiscoverServers {
            email: "me@example.org".into()
        }],
        "the setup's own request: its receipt is not shown"
    );
    assert!(t.pump().is_empty());
    assert!(t.tui.setup_open());
    t.ingest(Event::ServersDiscovered {
        email: "me@example.org".into(),
        imap: Endpoint::parse("imap.example.org:993").unwrap(),
        smtp: Endpoint::parse("smtp.example.org:587").unwrap(),
        source: "https://autoconfig.example.org/mail/config-v1.1.xml".into(),
    });
    let screen = t.screen();
    assert!(
        screen.contains("Found at https://autoconfig.example.org"),
        "{screen}"
    );
    t.chord(KeyModifiers::CONTROL, KeyCode::Char('f'));
    assert!(t.take().is_empty(), "no second lookup");
    let screen = t.screen();
    assert!(
        screen.contains("IMAP host:port: imap.example.org:993:tls"),
        "{screen}"
    );
    assert!(
        screen.contains("SMTP host:port: smtp.example.org:587:starttls"),
        "{screen}"
    );
    t.key(KeyCode::Enter);
    t.key(KeyCode::Enter);
    t.key(KeyCode::Enter);
    t.key(KeyCode::Enter);
    assert!(t.screen().contains("Password:"), "the servers parse");
}

#[test]
fn the_palette_changes_a_password_through_the_setup() {
    let mut state = crate::support::synced_state();
    let id = *state.accounts.keys().next().unwrap();
    state.accounts[&id].status = app_core::AccountStatus::Failed {
        error: "IMAP LOGIN failed: [AUTHENTICATIONFAILED]".into(),
        at_ms: 0,
    };
    let mut t = Term::new(state, 120, 24);
    let screen = t.screen();
    assert!(
        screen.contains("login failed (palette: Change account password)"),
        "{screen}"
    );
    t.chord(KeyModifiers::CONTROL, KeyCode::Char('k'));
    t.pump();
    t.typed("change account password");
    t.key(KeyCode::Enter); // the command
    t.key(KeyCode::Enter); // the only account
    assert_eq!(t.pump(), [Command::ClosePalette {}]);
    assert!(t.tui.setup_open());
    let screen = t.screen();
    assert!(screen.contains("Change the password"), "{screen}");
    t.typed("new secret");
    t.key(KeyCode::Enter);
    let [
        Command::SetPassword {
            id: changed,
            password,
        },
    ] = &t.out.iter().map(|r| r.cmd.clone()).collect::<Vec<_>>()[..]
    else {
        panic!("{:?}", t.out)
    };
    assert_eq!((*changed, password.expose()), (id, "new secret"));
    assert!(t.pump().is_empty());
    assert!(t.screen().contains("Testing the login"));
    t.ingest(Event::AccountVerified { account: id });
    assert!(t.screen().contains("Connected."));
}

/// PAR-5: *Edit servers* starts from the account's servers, refuses text that is not a server,
/// sends the one that changed and the login test, and edits again after a failure.
#[test]
fn edit_servers_sends_what_changed_and_tests() {
    use app_tui::setup::{Setup, Step};
    use ratatui::crossterm::event::KeyEvent;
    let mut state = crate::support::synced_state();
    let id = *state.accounts.keys().next().unwrap();
    let mut setup = Setup::servers(&state, id).unwrap();
    assert_eq!(setup.step(), Step::Servers);
    let press = |setup: &mut Setup, state: &AppState, code| {
        setup.key(KeyEvent::new(code, KeyModifiers::NONE), state)
    };
    // To the SMTP field, cleared, then a new server.
    press(&mut setup, &state, KeyCode::Tab);
    let smtp = state.accounts[&id].smtp.to_string();
    for _ in 0..smtp.chars().count() {
        press(&mut setup, &state, KeyCode::Backspace);
    }
    for c in "mail.example.org".chars() {
        press(&mut setup, &state, KeyCode::Char(c));
    }
    let out = press(&mut setup, &state, KeyCode::Enter);
    assert!(out.requests.is_empty(), "no port: not a server");
    for c in ":587".chars() {
        press(&mut setup, &state, KeyCode::Char(c));
    }
    let out = press(&mut setup, &state, KeyCode::Enter);
    let sent: Vec<Command> = out.requests.into_iter().map(|r| r.cmd).collect();
    assert_eq!(
        sent,
        [
            Command::UpdateAccount {
                id,
                display_name: None,
                imap: None,
                smtp: Some(Endpoint::parse("mail.example.org:587").unwrap()),
                login: None,
            },
            Command::TestAccount { id },
        ]
    );
    state.accounts[&id].status = app_core::AccountStatus::Failed {
        error: "SMTP AUTH failed".into(),
        at_ms: 1,
    };
    assert!(!press(&mut setup, &state, KeyCode::Enter).close);
    press(&mut setup, &state, KeyCode::Char('e'));
    let out = press(&mut setup, &state, KeyCode::Enter);
    assert!(
        matches!(
            out.requests.last().map(|r| &r.cmd),
            Some(Command::TestAccount { .. })
        ),
        "edited again and sent again"
    );
    assert!(press(&mut setup, &state, KeyCode::Esc).close);
}

/// PAR-5: the row under the account in the Accounts settings opens *Edit servers*.
#[test]
fn the_accounts_settings_open_edit_servers() {
    let mut t = Term::new(crate::support::synced_state(), 100, 40);
    t.apply(Command::OpenSettings {
        section: Some(app_core::SettingsSection::Accounts),
    });
    let screen = t.screen();
    assert!(screen.contains("  Edit servers…"), "{screen}");
    t.key(KeyCode::Down);
    t.key(KeyCode::Enter);
    assert!(t.tui.setup_open());
    let screen = t.screen();
    assert!(
        screen.contains("Edit servers · alice@example.com"),
        "{screen}"
    );
    assert!(screen.contains("IMAP host:port: "), "{screen}");
    t.key(KeyCode::Esc);
    assert!(!t.tui.setup_open());
}

/// PAR-6: the row under the account opens *Sending addresses*; an address is added with a
/// signature of two lines, and the list is back once the state shows it.
#[test]
fn sending_addresses_are_added_edited_and_removed() {
    let mut t = Term::new(crate::support::synced_state(), 100, 40);
    t.apply(Command::OpenSettings {
        section: Some(app_core::SettingsSection::Accounts),
    });
    t.key(KeyCode::Down);
    t.key(KeyCode::Down);
    t.key(KeyCode::Enter);
    let screen = t.screen();
    assert!(
        screen.contains("Sending addresses · alice@example.com"),
        "{screen}"
    );
    assert!(screen.contains("the account's own address"), "{screen}");
    t.key(KeyCode::Char('a'));
    t.typed("sales@example.org");
    t.key(KeyCode::Tab);
    t.typed("Sales");
    t.key(KeyCode::Tab);
    t.typed("Sales team");
    t.key(KeyCode::Enter);
    t.typed("Example Ltd.");
    let screen = t.screen();
    assert!(screen.contains("Sales team"), "{screen}");
    assert!(screen.contains("Example Ltd."), "{screen}");
    t.chord(KeyModifiers::CONTROL, KeyCode::Char('s'));
    assert!(
        matches!(
            t.pump().as_slice(),
            [Command::SetIdentity { email, name: Some(name), signature: Some(signature), .. }]
                if email == "sales@example.org"
                    && name == "Sales"
                    && signature == "Sales team\nExample Ltd."
        ),
        "saved"
    );
    let screen = t.screen();
    assert!(screen.contains("Add an address"), "the list: {screen}");
    assert!(screen.contains("sales@example.org"), "{screen}");
    t.key(KeyCode::Down);
    t.key(KeyCode::Char('d'));
    assert!(matches!(
        t.pump().as_slice(),
        [Command::RemoveIdentity { email, .. }] if email == "sales@example.org"
    ));
    t.key(KeyCode::Esc);
    assert!(!t.tui.setup_open());
}

/// RES-2: after a password change `k` keeps the new one on this device too, if it keeps the old
/// one; the row under the account removes it.
#[test]
fn a_new_password_can_be_kept_on_this_device_too() {
    let state = crate::support::keeps_credentials(crate::support::synced_state());
    let id = *state.accounts.keys().next().unwrap();
    let mut t = Term::new(state, 120, 40);
    t.chord(KeyModifiers::CONTROL, KeyCode::Char('k'));
    t.pump();
    t.typed("change account password");
    t.key(KeyCode::Enter); // the command
    t.key(KeyCode::Enter); // the only account
    t.pump();
    t.typed("new secret");
    t.key(KeyCode::Enter);
    t.pump();
    t.ingest(Event::AccountVerified { account: id });
    let screen = t.screen();
    assert!(screen.contains("k keep it on this device too"), "{screen}");
    t.key(KeyCode::Char('k'));
    let sent = t.pump();
    assert!(
        matches!(
            &sent[..],
            [Command::SetDeviceCredentials { account, login: None, password, servers: Some(_) }]
                if *account == id && password.expose() == "new secret"
        ),
        "{sent:?}"
    );
    t.key(KeyCode::Char('k'));
    assert!(t.pump().is_empty(), "sent once");
    t.key(KeyCode::Esc);
    assert!(!t.tui.setup_open());
    t.apply(Command::OpenSettings {
        section: Some(app_core::SettingsSection::Accounts),
    });
    let screen = t.screen();
    assert!(screen.contains("  Remove from this device…"), "{screen}");
}

/// RES-5: *Also on this device…* takes the first username and password of an account, for the
/// servers on screen only. The password is masked, and the state never has it.
#[test]
fn a_device_takes_the_first_password_of_an_account() {
    let mut state = crate::support::keeps_credentials(crate::support::synced_state());
    let id = *state.accounts.keys().next().unwrap();
    state.link.as_mut().unwrap().credentials.clear();
    let mut t = Term::new(state, 120, 40);
    t.apply(Command::OpenSettings {
        section: Some(app_core::SettingsSection::Accounts),
    });
    let screen = t.screen();
    assert!(screen.contains("  On the server only"), "{screen}");
    let row = |screen: &str, text: &str| screen.lines().position(|l| l.contains(text)).unwrap();
    // The first row is the line under the tabs and a blank line.
    let first = row(&screen, "These accounts live on");
    for _ in first..row(&screen, "Also on this device…") {
        t.key(KeyCode::Down);
    }
    t.key(KeyCode::Enter);
    assert!(t.tui.setup_open());
    t.key(KeyCode::Tab);
    t.typed("hunter2");
    let screen = t.screen();
    assert!(!screen.contains("hunter2"), "{screen}");
    assert!(screen.contains("Password: •••••••▏"), "{screen}");
    assert!(screen.contains(":993 · TLS"), "{screen}");
    assert!(screen.contains("If you lose this device"), "{screen}");

    // The dail server names another mail server meanwhile: Enter shows it first.
    let mut moved = t.engine.state().clone();
    moved.accounts[&id].imap.host = "imap.elsewhere.example".into();
    t.engine = app_core::Engine::new(moved);
    let screen = t.screen();
    assert!(screen.contains("Enter show the new servers"), "{screen}");
    assert!(!screen.contains("elsewhere"), "{screen}");
    t.key(KeyCode::Enter);
    assert!(t.pump().is_empty(), "nothing was sent");
    let screen = t.screen();
    assert!(screen.contains("imap.elsewhere.example:993"), "{screen}");
    assert!(screen.contains("Changed. It was"), "{screen}");
    t.key(KeyCode::Enter);
    assert!(t.pump().is_empty(), "the password is typed again");
    t.typed("hunter2");
    t.key(KeyCode::Enter);
    t.pump();
    let screen = t.screen();
    assert!(screen.contains("Testing the login…"), "{screen}");
    let state = t.engine.state();
    assert!(!serde_json::to_string(state).unwrap().contains("hunter2"));
    let kept = &state.link.as_ref().unwrap().credentials[&id];
    let attempt = kept.testing.as_ref().unwrap().attempt;
    t.ingest(Event::DeviceCredentialsFailed {
        account: id,
        attempt: Some(attempt),
        error: "IMAP LOGIN failed".into(),
    });
    let screen = t.screen();
    assert!(screen.contains("IMAP LOGIN failed"), "{screen}");
    t.key(KeyCode::Char('e'));
    let screen = t.screen();
    assert!(screen.contains("Password: ▏"), "typed again: {screen}");
    t.key(KeyCode::Esc);
    assert!(!t.tui.setup_open());
    let screen = t.screen();
    assert!(
        screen.contains("  Password needed on this device"),
        "{screen}"
    );
    assert!(
        screen.contains("The login failed: IMAP LOGIN failed"),
        "{screen}"
    );
}

/// A long list of certificates in a small terminal scrolls; the footer stays on screen.
#[test]
fn the_credentials_dialog_scrolls_in_a_small_terminal() {
    let mut state = crate::support::keeps_credentials(crate::support::synced_state());
    let id = *state.accounts.keys().next().unwrap();
    for n in 0..8_u8 {
        state.accounts[&id]
            .trusted_certs
            .push(app_core::TrustedCert {
                der: "00".into(),
                sha256: format!("{n:02x}").repeat(32),
                subject: format!("CN=mail{n}.example.org"),
                issuer: String::new(),
                not_before_ms: 0,
                not_after_ms: 0,
            });
    }
    let mut t = Term::new(state, 80, 24);
    t.chord(KeyModifiers::CONTROL, KeyCode::Char('k'));
    t.pump();
    t.typed("keep a password on this device");
    t.key(KeyCode::Enter); // the command
    t.key(KeyCode::Enter); // the only account
    t.pump();
    let top = t.screen();
    assert!(top.contains("Username: "), "{top}");
    assert!(top.contains("PgUp PgDn scroll · Tab field"), "{top}");
    assert!(!top.contains("mail7"), "{top}");
    for _ in 0..20 {
        t.key(KeyCode::PageDown);
        t.screen();
    }
    let end = t.screen();
    assert!(end.contains("at your provider."), "the end: {end}");
    assert!(end.contains("PgUp PgDn scroll · Tab field"), "{end}");
    t.key(KeyCode::PageUp);
    assert!(t.screen().contains("mail7"), "one page up from the end");
    // Typing shows the fields again.
    t.key(KeyCode::Tab);
    t.typed("x");
    let screen = t.screen();
    assert!(screen.contains("Password: •▏"), "{screen}");
}
