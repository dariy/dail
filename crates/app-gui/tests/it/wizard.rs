//! The account wizard: preset → address → password → test → sync.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::panic)]

use crate::support::{Gui, apply, gui, ingest, synced_state};
use app_core::{AccountId, AppState, Command, Endpoint, Event, ProviderPreset};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{By, Queryable};

fn button(h: &Harness<'static, Gui>, label: &str) {
    h.get(By::new().role(Role::Button).label(label)).click();
}

fn type_into(h: &mut Harness<'static, Gui>, label: &str, text: &str) {
    // Text fields are labelled by their caption (the password field has its own role).
    h.get_by_label(label).click();
    h.run();
    h.event(egui::Event::Text(text.to_owned()));
    h.run();
}

/// Runs the wizard up to the test step for a Hostinger account; returns the new account.
fn add_hostinger(h: &mut Harness<'static, Gui>) -> AccountId {
    button(h, "Hostinger Mail");
    h.run();
    button(h, "Next");
    h.run();
    type_into(h, "Email address", "alice@example.com");
    button(h, "Next");
    h.run();
    type_into(h, "Password", "hunter2");
    button(h, "Add and test");
    h.run();
    // add_account goes out as the wizard's background request; its reply triggers the test.
    assert!(h.state_mut().pump().is_empty());
    h.run();
    let test = h.state_mut().pump();
    let [Command::TestAccount { id }] = test[..] else {
        panic!("expected test_account, got {test:?}");
    };
    h.run();
    id
}

#[test]
fn it_opens_on_first_run_and_adds_tests_and_syncs_an_account() {
    let mut h = gui(AppState::default());
    h.run();
    h.get_by_label("Add an account");
    let id = add_hostinger(&mut h);
    let account = &h.state().engine.state().accounts[&id];
    assert_eq!(account.preset, ProviderPreset::Hostinger);
    assert_eq!(account.email, "alice@example.com");
    let saved = serde_json::to_string(h.state().engine.state()).unwrap();
    assert!(
        !saved.contains("hunter2"),
        "the password never reaches the state"
    );
    h.get_by_label("Signing in to alice@example.com…");
    ingest(&mut h, Event::AccountVerified { account: id });
    h.get_by_label_contains("Connected");
    button(&h, "Sync now");
    h.run();
    assert_eq!(
        h.state_mut().pump(),
        [Command::SyncNow { account: Some(id) }]
    );
    h.run();
    assert!(h.query_by_label("Add an account").is_none(), "closed");
}

#[test]
fn a_failed_login_can_be_retried_with_another_password() {
    let mut h = gui(AppState::default());
    h.run();
    let id = add_hostinger(&mut h);
    ingest(
        &mut h,
        Event::AccountVerifyFailed {
            account: id,
            error: "IMAP LOGIN failed: authentication failed".into(),
        },
    );
    // The wizard and the test's result window (MISC-22) both say why.
    assert!(
        h.query_all_by_label_contains("authentication failed")
            .next()
            .is_some()
    );
    button(&h, "Try another password");
    h.run();
    assert_eq!(
        h.state_mut().pump(),
        [Command::RemoveAccount { id, confirm: true }]
    );
    h.run();
    h.get_by_label("3 / 4  PASSWORD");
    assert!(h.state().engine.state().accounts.is_empty());
}

#[test]
fn custom_servers_must_parse() {
    let mut h = gui(AppState::default());
    h.run();
    button(&h, "Other IMAP / SMTP");
    h.run();
    button(&h, "Next");
    h.run();
    type_into(&mut h, "Email address", "me@example.org");
    type_into(&mut h, "IMAP server", "imap.example.org");
    type_into(&mut h, "SMTP server", "smtp.example.org:587");
    h.get_by_label_contains("expected host:port");
    button(&h, "Next");
    h.run();
    h.get_by_label("2 / 4  ADDRESS");
    type_into(&mut h, "IMAP server", ":993");
    button(&h, "Next");
    h.run();
    h.get_by_label("3 / 4  PASSWORD");
}

#[test]
fn custom_servers_can_be_found_from_the_address() {
    let mut h = gui(AppState::default());
    h.run();
    button(&h, "Other IMAP / SMTP");
    h.run();
    button(&h, "Next");
    h.run();
    h.get_by_label_contains("then Mozilla's list");
    type_into(&mut h, "Email address", "me@example.org");
    button(&h, "Find servers");
    h.run();
    assert_eq!(
        h.state_mut()
            .out
            .iter()
            .map(|r| r.cmd.clone())
            .collect::<Vec<_>>(),
        [Command::DiscoverServers {
            email: "me@example.org".into()
        }]
    );
    assert!(h.state_mut().pump().is_empty(), "the wizard's own request");
    h.run();
    h.get_by_label("Looking…");
    ingest(
        &mut h,
        Event::ServersDiscovered {
            email: "me@example.org".into(),
            imap: Endpoint::parse("imap.example.org:993").unwrap(),
            smtp: Endpoint::parse("smtp.example.org:587").unwrap(),
            source: "https://autoconfig.example.org/mail/config-v1.1.xml".into(),
        },
    );
    h.run();
    h.get_by_label_contains("Found at https://autoconfig.example.org");
    assert!(
        h.query_by_label_contains("\"state\"").is_none(),
        "no result window"
    );
    button(&h, "Next");
    h.run();
    h.get_by_label("3 / 4  PASSWORD");
    type_into(&mut h, "Password", "hunter2");
    button(&h, "Add and test");
    h.run();
    h.state_mut().pump();
    let account = h.state().engine.state().accounts.values().next().unwrap();
    assert_eq!(
        account.imap,
        Endpoint::parse("imap.example.org:993").unwrap()
    );
    assert_eq!(
        account.smtp,
        Endpoint::parse("smtp.example.org:587:starttls").unwrap()
    );
}

#[test]
fn it_opens_from_the_sidebar_and_cancels() {
    let mut h = gui(synced_state());
    h.run();
    assert!(
        h.query_by_label("Add an account").is_none(),
        "not on first run with accounts"
    );
    h.get_by_label("+ Add account").click();
    h.run();
    h.get_by_label("Add an account");
    h.get(By::new().role(Role::Button).label_contains("Cancel"))
        .click();
    h.run();
    assert!(h.query_by_label("Add an account").is_none());
    assert!(h.state_mut().pump().is_empty());
}

#[test]
fn a_failed_login_offers_to_re_enter_the_password() {
    let mut state = synced_state();
    let id = *state.accounts.keys().next().unwrap();
    state.accounts[&id].status = app_core::AccountStatus::Failed {
        error: "IMAP LOGIN failed: [AUTHENTICATIONFAILED] Invalid credentials".into(),
        at_ms: 0,
    };
    let mut h = gui(state);
    h.run();
    // The top bar's status chip opens the list of problems with their fixes.
    h.get(By::new().role(Role::Button).label_contains("login failed"))
        .click();
    h.run();
    button(&h, "re-enter password");
    h.run();
    h.run();
    h.get_by_label("Change the password");
    type_into(&mut h, "Password", "new secret");
    button(&h, "Save and test");
    h.run();
    let sent: Vec<Command> = h.state().out.iter().map(|r| r.cmd.clone()).collect();
    let [
        Command::SetPassword {
            id: changed,
            password,
        },
    ] = &sent[..]
    else {
        panic!("{sent:?}")
    };
    assert_eq!((*changed, password.expose()), (id, "new secret"));
    assert!(h.state_mut().pump().is_empty(), "the form's own request");
    h.run();
    h.get_by_label_contains("Signing in");
    ingest(
        &mut h,
        Event::AccountVerifyFailed {
            account: id,
            error: "IMAP LOGIN failed: still wrong".into(),
        },
    );
    button(&h, "Try another password");
    h.run();
    assert!(h.state_mut().pump().is_empty(), "the account is kept");
    h.run();
    h.get_by_label("Change the password");
    assert!(h.state().engine.state().accounts.contains_key(&id));
}

/// PAR-5: *Edit servers…* in the account's settings opens the form with its servers; a server
/// that does not parse blocks it; *Save and test* sends the changed one and the test, then
/// shows the answer.
#[test]
fn edit_servers_changes_a_server_and_tests_the_login() {
    let state = synced_state();
    let id = *state.accounts.keys().next().unwrap();
    let smtp = state.accounts[&id].smtp.to_string();
    let mut h = gui(state);
    h.run();
    apply(
        &mut h,
        Command::OpenSettings {
            section: Some(app_core::SettingsSection::Accounts),
        },
    );
    button(&h, "Edit servers…");
    h.run();
    h.run();
    h.get_by_label("Edit servers");
    // The SMTP field holds the account's server; a new one replaces it.
    h.get_by_label("SMTP server").click();
    h.run();
    h.event(egui::Event::Key {
        key: egui::Key::A,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::COMMAND,
    });
    h.run();
    h.event(egui::Event::Text("mail.example.org".to_owned()));
    h.run();
    h.get_by_label_contains("expected host:port");
    type_into(&mut h, "SMTP server", ":587");
    assert!(h.query_by_label_contains("expected host:port").is_none());
    button(&h, "Save and test");
    h.run();
    let sent: Vec<Command> = h.state_mut().pump();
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
        ],
        "was {smtp}"
    );
    h.run();
    h.get_by_label_contains("Signing in");
    ingest(&mut h, Event::AccountVerified { account: id });
    h.get_by_label_contains("Connected");
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(h.query_by_label("Edit servers").is_none(), "closed");
}

/// PAR-6: *Sending addresses…* in the account's settings lists the addresses; a new one is typed
/// with a name and a signature of two lines, and the list shows it once it is stored.
#[test]
fn sending_addresses_adds_one_with_a_signature_of_two_lines() {
    let state = synced_state();
    let id = *state.accounts.keys().next().unwrap();
    let mut h = gui(state);
    h.run();
    apply(
        &mut h,
        Command::OpenSettings {
            section: Some(app_core::SettingsSection::Accounts),
        },
    );
    button(&h, "Sending addresses…");
    h.run();
    h.run();
    h.get_by_label("Sending addresses");
    h.get_by_label("the account's own address");
    button(&h, "Add an address");
    h.run();
    h.run();
    type_into(&mut h, "Email address", "sales@example");
    h.get_by_label_contains("Enter an email address");
    type_into(&mut h, "Email address", ".org");
    type_into(&mut h, "Name (optional)", "Sales");
    type_into(&mut h, "Signature (optional)", "Sales team\nExample Ltd.");
    button(&h, "Save");
    h.run();
    let set = Command::SetIdentity {
        account: id,
        email: "sales@example.org".into(),
        name: Some("Sales".into()),
        signature: Some("Sales team\nExample Ltd.".into()),
    };
    assert_eq!(h.state_mut().pump(), [set]);
    h.run();
    h.run();
    h.get_by_label("sales@example.org");
    button(&h, "Remove");
    h.run();
    assert_eq!(
        h.state_mut().pump(),
        [Command::RemoveIdentity {
            account: id,
            email: "sales@example.org".into()
        }]
    );
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(h.query_by_label("Sending addresses").is_none(), "closed");
}

/// RES-2: once the dail server accepted a new password, a device that keeps the old one offers to
/// keep the new one too; one that keeps none does not.
#[test]
fn a_new_password_can_be_kept_on_this_device_too() {
    for keeps in [true, false] {
        let mut state = synced_state();
        let id = *state.accounts.keys().next().unwrap();
        state.accounts[&id].status = app_core::AccountStatus::Failed {
            error: "IMAP LOGIN failed: [AUTHENTICATIONFAILED] Invalid credentials".into(),
            at_ms: 0,
        };
        if keeps {
            state = crate::support::keeps_credentials(state);
        }
        let mut h = gui(state);
        h.run();
        apply(
            &mut h,
            Command::OpenSettings {
                section: Some(app_core::SettingsSection::Accounts),
            },
        );
        assert_eq!(
            h.query_by_label("Remove from this device…").is_some(),
            keeps
        );
        button(&h, "Re-enter password");
        h.run();
        h.run();
        type_into(&mut h, "Password", "new secret");
        button(&h, "Save and test");
        h.run();
        h.state_mut().pump();
        h.run();
        assert!(h.query_by_label("Keep it on this device too").is_none());
        ingest(&mut h, Event::AccountVerified { account: id });
        h.run();
        if !keeps {
            assert!(h.query_by_label("Keep it on this device too").is_none());
            continue;
        }
        button(&h, "Keep it on this device too");
        h.run();
        let sent = h.state_mut().pump();
        assert!(
            matches!(
                &sent[..],
                [Command::SetDeviceCredentials { account, login: None, password, servers: Some(_) }]
                    if *account == id && password.expose() == "new secret"
            ),
            "{sent:?}"
        );
        h.run();
        assert!(h.query_by_label("Keep it on this device too").is_none());
        let state = h.state().engine.state();
        let test = &state.link.as_ref().unwrap().credentials[&id].testing;
        let attempt = test.as_ref().unwrap().attempt;
        ingest(
            &mut h,
            Event::DeviceCredentialsStored {
                account: id,
                attempt,
                verified: true,
                error: None,
            },
        );
        h.run();
        h.get_by_label("The new password is kept on this device too.");
    }
}

/// RES-5: *Also on this device…* takes the first username and password of an account, for the
/// servers on screen only. The password is masked, and the state never has it.
#[test]
fn a_device_takes_the_first_password_of_an_account() {
    let mut state = crate::support::keeps_credentials(synced_state());
    let id = *state.accounts.keys().next().unwrap();
    let email = state.accounts[&id].email.clone();
    state.link.as_mut().unwrap().credentials.clear();
    let mut h = gui(state);
    h.run();
    apply(
        &mut h,
        Command::OpenSettings {
            section: Some(app_core::SettingsSection::Accounts),
        },
    );
    h.get_by_label("On the server only");
    button(&h, "Also on this device…");
    h.run();
    h.run();
    h.get_by_label("The password goes only to these servers:");
    h.get_by_label_contains("If you lose this device");
    let host = h.state().engine.state().accounts[&id].imap.host.clone();
    let shown = format!("IMAP server: {host}:993 · TLS");
    h.get_by_label(&shown);
    type_into(&mut h, "Password", "hunter2");
    assert!(h.query_by_value("hunter2").is_none(), "masked");

    // The dail server names another mail server meanwhile: nothing is sent to it unseen.
    let gui = h.state_mut();
    let mut moved = gui.engine.state().clone();
    moved.accounts[&id].imap.host = "imap.elsewhere.example".into();
    gui.engine = app_core::Engine::new(moved);
    h.run();
    h.run();
    assert!(h.query_by_label("Save and test").is_none());
    h.get_by_label(&shown);
    button(&h, "Show the new servers");
    h.run();
    h.run();
    h.get_by_label("IMAP server: imap.elsewhere.example:993 · TLS");
    h.get_by_label(&format!("Changed. It was {host}:993 · TLS"));
    type_into(&mut h, "Password", "hunter2");
    let save = h.get(By::new().role(Role::Button).label("Save and test"));
    assert!(save.rect().bottom() < 800.0, "on screen: {:?}", save.rect());
    button(&h, "Save and test");
    h.run();
    h.state_mut().pump();
    h.run();
    h.get_by_label(&format!("Signing in to {email}…"));
    let state = h.state().engine.state();
    assert!(!serde_json::to_string(state).unwrap().contains("hunter2"));
    let kept = &state.link.as_ref().unwrap().credentials[&id];
    let test = kept.testing.as_ref().unwrap();
    assert_eq!(test.servers.imap.host, "imap.elsewhere.example");
    let attempt = test.attempt;
    ingest(
        &mut h,
        Event::DeviceCredentialsStored {
            account: id,
            attempt,
            verified: true,
            error: None,
        },
    );
    h.run();
    h.get_by_label("Connected. The username and the password are kept on this device.");
    h.key_press(egui::Key::Escape);
    h.run();
    h.run();
    h.get_by_label("Also on this device");
    button(&h, "Password on this device…");
}

/// The credentials dialog keeps its title and its buttons on screen in the smallest window, with
/// a long list of certificates and in a long language.
#[test]
fn the_credentials_dialog_fits_the_smallest_window() {
    let mut state = crate::support::keeps_credentials(synced_state());
    let id = *state.accounts.keys().next().unwrap();
    state.settings.language = 4;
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
    let mut h = gui(state);
    h.run();
    apply(
        &mut h,
        Command::OpenSettings {
            section: Some(app_core::SettingsSection::Accounts),
        },
    );
    button(&h, "Parola de pe acest dispozitiv…");
    h.run();
    h.set_size(egui::vec2(640.0, 400.0));
    h.run();
    h.run();
    for label in ["Și pe acest dispozitiv", "Salvați și testați"] {
        let rect = h.get_by_label(label).rect();
        assert!(
            rect.top() >= 0.0 && rect.bottom() <= 400.0,
            "{label}: {rect:?}"
        );
    }
}
