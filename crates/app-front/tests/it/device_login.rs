//! The password a device of a dail server keeps itself (RES-2): *Keep it on this device too* after
//! a password change, *Remove from this device…*, and the notice of a revoked device; where each
//! account's password is, the credentials dialog and the *Revoke…* warning (RES-5).

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::panic)]

use app_core::{
    AccountId, AppState, Command, ConfirmedServers, DeviceRole, Secret, Security, TrustedCert,
};
use app_front::actions::{Run, account_actions, device_password_actions};
use app_front::device_login::{Form, Keep, Outcome, View, held, line};
use app_front::i18n::{Key, Lang};
use app_front::palette::{Choice, Flow};
use app_front::status::problems;

use crate::support::{keeps_credentials, synced_state};

#[test]
fn a_new_password_is_offered_to_a_device_that_keeps_the_old_one() {
    let plain = synced_state();
    let id = *plain.accounts.keys().next().unwrap();
    let mut keep = Keep::new(id, Secret::new("new secret"));
    assert!(!format!("{keep:?}").contains("new secret"));
    assert!(!held(&plain, id));
    assert_eq!(keep.view(&plain), None);
    let mut state = keeps_credentials(plain);
    assert!(held(&state, id));
    let Some(View::Offer(text)) = keep.view(&state) else {
        panic!("offered");
    };
    assert!(text.contains(":993 · TLS"), "the servers are shown: {text}");
    // Not for servers the user has not seen: the account's row asks for the password.
    let mut moved = state.clone();
    moved.accounts[&id].imap.host = "elsewhere.example".into();
    assert_eq!(keep.view(&moved), None);
    assert!(keep.command(&moved).is_none());
    let servers = ConfirmedServers::of(&state.accounts[&id]);
    let cmd = keep.command(&state).unwrap();
    // Without a login: the username kept here stays.
    assert!(matches!(
        &cmd,
        Command::SetDeviceCredentials { account, login: None, password, servers: Some(sent) }
            if *account == id && password.expose() == "new secret" && *sent == servers
    ));
    assert!(keep.command(&state).is_none(), "sent once");
    let kept = |state: &mut app_core::AppState, refused, error: Option<&str>| {
        let entry = state.link.as_mut().unwrap();
        let entry = entry.credentials.get_mut(&id).unwrap();
        entry.refused = refused;
        entry.error = error.map(str::to_owned);
    };
    assert_eq!(keep.view(&state), Some(View::Kept));
    kept(&mut state, false, Some("timed out"));
    assert_eq!(keep.view(&state), Some(View::Kept), "kept, not tested");
    kept(&mut state, true, Some("no"));
    assert_eq!(keep.view(&state), Some(View::Failed("no".into())));
}

#[test]
fn remove_from_this_device_confirms_and_shows_only_while_it_keeps_one() {
    let plain = synced_state();
    let id = *plain.accounts.keys().next().unwrap();
    let run = Run::ForgetCredentials(id);
    assert!(account_actions(&plain, id).iter().all(|e| e.run != run));
    let state = keeps_credentials(plain);
    assert!(account_actions(&state, id).iter().any(|e| e.run == run));
    let Flow::Ask(step) = run.flow(&state) else {
        panic!("it asks first");
    };
    assert!(matches!(
        step.answer(&state, Choice::Yes),
        Flow::Run(Command::ForgetDeviceCredentials { account }) if account == id
    ));
}

#[test]
fn a_revoked_device_says_what_happened() {
    let mut state = app_core::AppState::default();
    state.status.revoked_by = Some("home.example:7443".into());
    let shown = problems(&state, Lang::English);
    assert_eq!(shown[0].text, "home.example:7443 revoked this device");
    assert!(shown[0].hint.as_deref().unwrap().contains("were deleted"));
}

/// The entry of the first account's credentials.
fn credentials(state: &mut AppState) -> &mut app_core::DeviceCredentials {
    let link = state.link.as_mut().unwrap();
    link.credentials.values_mut().next().unwrap()
}

/// A linked device that keeps no password, and its first account.
fn linked() -> (AppState, AccountId) {
    let mut state = keeps_credentials(synced_state());
    state.link.as_mut().unwrap().credentials.clear();
    let id = *state.accounts.keys().next().unwrap();
    (state, id)
}

#[test]
fn an_account_says_where_its_password_is() {
    let text = |state: &AppState, id| line(state, id, Lang::English).map(|l| (l.text, l.needed));
    let plain = synced_state();
    let (mut state, id) = linked();
    assert_eq!(text(&plain, id), None, "not a device of a dail server");
    assert_eq!(text(&state, id), Some(("On the server only".into(), false)));
    for role in [Some(DeviceRole::Agent), None] {
        state.link.as_mut().unwrap().role = role;
        assert_eq!(text(&state, id), None, "{role:?} keeps no passwords");
        assert!(device_password_actions(&state, id).is_empty());
    }

    let mut state = keeps_credentials(plain);
    assert_eq!(
        text(&state, id),
        Some(("Also on this device".into(), false))
    );
    credentials(&mut state).verified_ms = None;
    assert_eq!(
        text(&state, id),
        Some(("Also on this device · not tested".into(), false))
    );
    let needed = Some(("Password needed on this device".to_owned(), true));
    let detail = |state: &AppState| line(state, id, Lang::English).unwrap().detail.unwrap();
    // The mail server refused what is kept (S9).
    let mut stale = state.clone();
    credentials(&mut stale).stale = true;
    assert_eq!(text(&stale, id), needed);
    assert!(detail(&stale).starts_with("The server refused the password"));
    credentials(&mut stale).error = Some("no such login".into());
    assert_eq!(detail(&stale), "The login failed: no such login");
    // The first ones typed were refused: nothing is kept.
    let mut refused = state.clone();
    credentials(&mut refused).confirmed = None;
    credentials(&mut refused).refused = true;
    assert_eq!(text(&refused, id), needed);
    // Refused ones do not replace the ones kept before, which still work.
    let mut kept = state.clone();
    credentials(&mut kept).refused = true;
    assert!(!line(&kept, id, Lang::English).unwrap().needed);
    // The dail server names another mail server (answer 2 of the ADR).
    state.accounts.get_mut(&id).unwrap().imap.host = "elsewhere.example".into();
    assert_eq!(text(&state, id), needed);
    assert!(detail(&state).contains("names other servers"));
}

#[test]
fn the_actions_follow_the_place() {
    let labels = |state: &AppState, id| -> Vec<Key> {
        let list = device_password_actions(state, id);
        list.into_iter().map(|e| e.label).collect()
    };
    let (state, id) = linked();
    assert_eq!(labels(&state, id), [Key::AlsoOnDeviceDots]);
    let run = &device_password_actions(&state, id)[0].run;
    assert!(matches!(run.flow(&state), Flow::DeviceLogin(a) if a == id));
    let state = keeps_credentials(synced_state());
    assert_eq!(
        labels(&state, id),
        [Key::DevicePasswordDots, Key::RemoveFromDevice]
    );
    assert_eq!(labels(&synced_state(), id), []);
}

#[test]
fn the_form_sends_what_is_on_screen_and_never_shows_the_password() {
    let (mut state, id) = linked();
    assert!(Form::of(&synced_state(), id).is_none());
    let mut form = Form::of(&state, id).unwrap();
    let account = state.accounts[&id].clone();
    assert_eq!(form.login, account.email);
    let [imap, smtp] = form.servers();
    assert_eq!(
        imap.text,
        format!("{}:{} · TLS", account.imap.host, account.imap.port)
    );
    assert_eq!((imap.changed, smtp.changed), (None, None));
    assert_eq!(form.warning(), None);
    assert!(!form.ready(&state), "no password yet");
    assert!(form.submit(&state).is_none());
    form.password = "hunter2 secret".into();
    form.login = "  ".into();
    assert_eq!(form.problem(&state), Some("Enter the username."));
    form.login = " alice ".into();
    let debug = format!("{form:?}");
    assert!(!debug.contains("hunter2") && !debug.contains("alice "));
    let cmd = form.submit(&state).unwrap();
    assert!(matches!(
        &cmd,
        Command::SetDeviceCredentials { account, login: Some(login), password, servers: Some(sent) }
            if *account == id && login.expose() == "alice" && password.expose() == "hunter2 secret"
                && sent == form.confirmed()
    ));
    assert!(form.password.is_empty());
    assert!(!format!("{cmd:?}").contains("hunter2"));
    assert!(form.submit(&state).is_none(), "sent once");

    // What came of it.
    assert_eq!(form.outcome(&state), Some(Outcome::Testing));
    form.accept(Err("no".into()));
    assert_eq!(form.outcome(&state), Some(Outcome::Failed("no".into())));
    form.edit();
    assert_eq!(form.outcome(&state), None);
    assert_eq!(form.login, " alice ");
    form.password = "hunter2 secret".into();
    form.submit(&state).unwrap();
    let mut done = keeps_credentials(synced_state());
    let kept = done.link.as_ref().unwrap().credentials.clone();
    state.link.as_mut().unwrap().credentials = kept;
    form.accept(Ok(()));
    // A front end can have the answer before the state: the old state says nothing.
    assert_eq!(form.outcome(&linked().0), Some(Outcome::Testing));
    let outcome = |form: &Form, state: &AppState| match form.outcome(state) {
        Some(Outcome::Kept(text)) => text.to_owned(),
        other => panic!("{other:?}"),
    };
    assert!(outcome(&form, &state).starts_with("Connected."));
    credentials(&mut done).verified_ms = None;
    assert!(outcome(&form, &done).contains("not tested"));
    credentials(&mut done).refused = true;
    credentials(&mut done).error = Some("bad password".into());
    assert_eq!(
        form.outcome(&done),
        Some(Outcome::Failed("The login failed: bad password".into()))
    );
}

#[test]
fn it_does_not_save_for_servers_the_user_has_not_seen() {
    let state = keeps_credentials(synced_state());
    let id = *state.accounts.keys().next().unwrap();
    let mut form = Form::of(&state, id).unwrap();
    form.password = "secret".into();
    assert!(form.ready(&state));
    // The dail server names another server and a certificate while the dialog is open.
    let mut moved = state.clone();
    let account = moved.accounts.get_mut(&id).unwrap();
    let old = account.smtp.host.clone();
    account.smtp.host = "smtp.elsewhere.example".into();
    account.smtp.security = Security::StartTls;
    account.trusted_certs.push(TrustedCert {
        der: "00".into(),
        sha256: "cd".repeat(32),
        subject: "CN=elsewhere".into(),
        issuer: "CN=elsewhere".into(),
        not_before_ms: 0,
        not_after_ms: 1,
    });
    assert!(form.moved(&moved));
    assert!(form.problem(&moved).unwrap().contains("has just named"));
    assert!(form.submit(&moved).is_none());
    assert_eq!(form.password, "secret", "it stays in the form");
    assert!(
        form.servers()[1].text.starts_with(&old),
        "still the old one"
    );
    form.review(&moved);
    let [imap, smtp] = form.servers();
    assert_eq!(imap.changed, None);
    assert!(smtp.text.starts_with("smtp.elsewhere.example:"));
    assert!(smtp.text.ends_with("· STARTTLS"));
    assert!(smtp.changed.unwrap().contains(&old));
    let pins = form.pins();
    assert_eq!(pins[0].title, "CN=elsewhere (new)");
    assert_eq!(pins[0].lines.len(), 2);
    assert!(form.warning().is_some());
    assert!(!form.ready(&moved), "the password is typed again");
    form.password = "secret".into();
    assert!(form.ready(&moved));
    // Opened after the change, it is flagged against what was confirmed last time.
    let later = Form::of(&moved, id).unwrap();
    assert!(later.warning().is_some());
    assert!(later.servers()[1].changed.is_some());
}

#[test]
fn revoking_warns_about_the_passwords_a_lost_device_keeps() {
    let mut state = synced_state();
    let device = |role, seed| app_core::Device {
        id: app_core::IdGen::new(seed).next_id(),
        name: "phone".into(),
        role,
        paired_at_ms: 1,
        last_seen_ms: None,
        accounts: app_core::AccountScope::All,
    };
    let (phone, agent) = (device(DeviceRole::User, 80), device(DeviceRole::Agent, 81));
    let ids = (phone.id, agent.id);
    state.devices.insert(phone.id, phone);
    state.devices.insert(agent.id, agent);
    let prompt = |id| match Run::Revoke(id).flow(&state) {
        Flow::Ask(step) => step.prompt,
        other => panic!("{other:?}"),
    };
    assert!(prompt(ids.0).contains("keeps the passwords typed on it"));
    assert!(!prompt(ids.1).contains("passwords"), "an agent has none");
}

#[test]
fn an_empty_username_keeps_the_one_stored_here() {
    let state = keeps_credentials(synced_state());
    let id = *state.accounts.keys().next().unwrap();
    let mut form = Form::of(&state, id).unwrap();
    assert_eq!(form.login, "", "it cannot be shown");
    assert!(form.keeps_login(&state).unwrap().contains("Leave empty"));
    form.password = "secret".into();
    // Removed meanwhile: there is nothing to keep, so an empty one is not enough.
    let (gone, _) = linked();
    assert!(!form.ready(&gone));
    assert_eq!(form.keeps_login(&gone), None);
    let cmd = form.submit(&state).unwrap();
    assert!(matches!(
        cmd,
        Command::SetDeviceCredentials { login: None, .. }
    ));
    // Another one replaces it.
    form.edit();
    form.login = "u2077".into();
    form.password = "secret".into();
    let cmd = form.submit(&state).unwrap();
    assert!(matches!(
        cmd,
        Command::SetDeviceCredentials { login: Some(login), .. } if login.expose() == "u2077"
    ));
    // The first entry starts with the address, which is sent.
    let (first, _) = linked();
    let mut form = Form::of(&first, id).unwrap();
    assert_eq!(form.keeps_login(&first), None);
    form.password = "secret".into();
    let cmd = form.submit(&first).unwrap();
    assert!(matches!(
        cmd,
        Command::SetDeviceCredentials { login: Some(login), .. } if login.expose() == form.email
    ));
}
