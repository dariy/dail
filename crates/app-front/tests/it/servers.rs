//! *Edit servers* (PAR-5): the form starts from the account's servers, says what is wrong with
//! typed text, sends only the servers that changed, then tests the login and waits for a new
//! answer.

use app_core::{AccountStatus, Command, Endpoint, Security};
use app_front::servers::{Form, Test};

use crate::support::synced_state;

#[test]
fn the_form_starts_from_the_account_and_sends_what_changed() {
    let state = synced_state();
    let id = *state.accounts.keys().next().unwrap();
    let account = &state.accounts[&id];
    let mut form = Form::of(&state, id).unwrap();
    assert_eq!(form.imap, account.imap.to_string());
    assert_eq!(form.smtp, account.smtp.to_string());
    assert!(!form.changed());
    assert_eq!(form.problem(), None);
    // Nothing changed: only the test.
    assert_eq!(
        form.clone().submit(&state).unwrap(),
        [Command::TestAccount { id }]
    );
    // A new SMTP server: only it is sent, then the test.
    form.smtp = " mail.example.org:587 ".into();
    assert!(form.changed());
    assert_eq!(
        form.submit(&state).unwrap(),
        [
            Command::UpdateAccount {
                id,
                display_name: None,
                imap: None,
                smtp: Some(Endpoint {
                    host: "mail.example.org".into(),
                    port: 587,
                    security: Security::StartTls,
                }),
                login: None,
            },
            Command::TestAccount { id },
        ]
    );
    assert!(Form::of(&state, app_core::IdGen::new(9).next_id()).is_none());
}

#[test]
fn typed_text_that_is_not_a_server_says_why() {
    let state = synced_state();
    let id = *state.accounts.keys().next().unwrap();
    let mut form = Form::of(&state, id).unwrap();
    form.imap = "mail.example.org".into();
    let problem = form.problem().unwrap();
    assert!(problem.starts_with("IMAP: "), "{problem}");
    assert_eq!(form.submit(&state), Err(problem));
    assert!(!form.submitted());
    form.imap = "mail.example.org:993".into();
    form.smtp = "mail.example.org:x".into();
    assert!(form.problem().unwrap().starts_with("SMTP: "));
}

#[test]
fn the_test_waits_for_a_new_answer() {
    let mut state = synced_state();
    let id = *state.accounts.keys().next().unwrap();
    state.accounts[&id].status = AccountStatus::Verified { at_ms: 1 };
    let mut form = Form::of(&state, id).unwrap();
    form.submit(&state).unwrap();
    assert!(form.submitted());
    // The old answer is not the test's.
    assert_eq!(form.test(&state), Test::Waiting);
    state.accounts[&id].status = AccountStatus::Failed {
        error: "IMAP LOGIN failed".into(),
        at_ms: 2,
    };
    assert!(matches!(form.test(&state), Test::Failed(e) if e.contains("IMAP LOGIN failed")));
    state.accounts[&id].status = AccountStatus::Verified { at_ms: 3 };
    assert_eq!(form.test(&state), Test::Verified);
    form.edit();
    assert!(!form.submitted());
}
