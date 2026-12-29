//! The password a device of a dail server keeps itself (RES-2): *Keep it on this device too* after
//! a password change, *Remove from this device…*, and the notice of a revoked device.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::panic)]

use app_core::{Command, Secret};
use app_front::actions::{Run, account_actions};
use app_front::device_login::{Keep, View, held};
use app_front::i18n::Lang;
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
    assert_eq!(keep.view(&state), Some(View::Offer));
    let cmd = keep.command().unwrap();
    // Without a login: the username kept here stays.
    assert!(matches!(
        &cmd,
        Command::SetDeviceCredentials { account, login: None, password }
            if *account == id && password.expose() == "new secret"
    ));
    assert!(keep.command().is_none(), "sent once");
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
