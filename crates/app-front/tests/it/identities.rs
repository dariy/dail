//! *Sending addresses* (PAR-6): the list, what an address starts from, what is wrong with typed
//! text, the commands *Save* sends, and the return to the list once the state shows them.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::panic)]

use app_core::{AccountId, AppState, Command, Identity};
use app_front::identities::{Edit, Form};

use crate::support::synced_state;

fn sales() -> Identity {
    Identity {
        email: "sales@example.org".into(),
        name: Some("Sales".into()),
        signature: Some("Sales team\nExample Ltd.".into()),
    }
}

/// The fixture with a second address, and its form.
fn with_sales() -> (AppState, AccountId, Form) {
    let mut state = synced_state();
    let id = *state.accounts.keys().next().unwrap();
    state.accounts[&id].identities.push(sales());
    let form = Form::of(&state, id).unwrap();
    (state, id, form)
}

fn edit(form: &mut Form) -> &mut Edit {
    form.editing.as_mut().unwrap()
}

#[test]
fn the_list_starts_with_the_accounts_own_address() {
    let (mut state, id, form) = with_sales();
    let own = state.accounts[&id].email.clone();
    let rows = form.rows(&state);
    assert_eq!(rows.len(), 2);
    assert_eq!((rows[0].email.as_str(), rows[0].own), (own.as_str(), true));
    assert_eq!(rows[0].detail, "the account's own address");
    assert_eq!(
        (rows[1].email.as_str(), rows[1].detail.as_str(), rows[1].own),
        ("sales@example.org", "Sales", false)
    );
    assert_eq!(form.remove(&own), None);
    assert_eq!(
        form.remove("sales@example.org"),
        Some(Command::RemoveIdentity {
            account: id,
            email: "sales@example.org".into()
        })
    );
    // A name and signature of its own do not list it twice.
    state.accounts[&id].identities.push(Identity {
        email: own.to_uppercase(),
        name: Some("Alice".into()),
        signature: None,
    });
    let rows = form.rows(&state);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].detail, "Alice · the account's own address");
    assert!(Form::of(&state, app_core::IdGen::new(9).next_id()).is_none());
}

#[test]
fn an_edit_keeps_the_name_and_the_lines_of_the_signature() {
    let (mut state, id, mut form) = with_sales();
    form.edit(&state, "SALES@example.org");
    assert_eq!(form.title(), "Edit address");
    assert_eq!(edit(&mut form).name, "Sales");
    assert_eq!(edit(&mut form).signature, "Sales team\nExample Ltd.");
    // Nothing changed: nothing is sent, and the list is back.
    assert_eq!(form.clone().submit(&state), Ok(Vec::new()));
    edit(&mut form).signature.push_str("\n+32 2 000 00 00\n");
    let changed = Identity {
        signature: Some("Sales team\nExample Ltd.\n+32 2 000 00 00".into()),
        ..sales()
    };
    assert_eq!(
        form.submit(&state).unwrap(),
        [Command::SetIdentity {
            account: id,
            email: changed.email.clone(),
            name: changed.name.clone(),
            signature: changed.signature.clone(),
        }]
    );
    // The typed text stays until the state shows it: a refusal loses nothing.
    form.settle(&state);
    assert!(form.editing.is_some());
    state.accounts[&id].identities[0] = changed;
    form.settle(&state);
    assert!(form.editing.is_none());
    assert_eq!(form.title(), "Sending addresses");
    assert!(!form.back(), "the list is on screen");
}

#[test]
fn a_changed_address_takes_its_folders_along() {
    let (mut state, id, mut form) = with_sales();
    let mailbox = *state.mailboxes.keys().next().unwrap();
    state.mailboxes[&mailbox].identity = Some("sales@example.org".into());
    form.edit(&state, "sales@example.org");
    edit(&mut form).email = " shop@example.org ".into();
    let sales = sales();
    assert_eq!(
        form.submit(&state).unwrap(),
        [
            Command::SetIdentity {
                account: id,
                email: "shop@example.org".into(),
                name: sales.name,
                signature: sales.signature,
            },
            Command::SetMailboxIdentity {
                mailbox,
                email: Some("shop@example.org".into()),
            },
            Command::RemoveIdentity {
                account: id,
                email: sales.email,
            },
        ]
    );
}

#[test]
fn the_own_address_changes_only_its_name_and_signature() {
    let (mut state, id, mut form) = with_sales();
    let own = state.accounts[&id].email.clone();
    form.edit(&state, &own);
    assert!(edit(&mut form).own());
    assert_eq!(edit(&mut form).name, "");
    edit(&mut form).name = "Alice".into();
    let set = Command::SetIdentity {
        account: id,
        email: own.clone(),
        name: Some("Alice".into()),
        signature: None,
    };
    assert_eq!(form.submit(&state).unwrap(), [set]);
    // Cleared again: the account's own address without an identity.
    state.accounts[&id].identities.push(Identity {
        email: own.clone(),
        name: Some("Alice".into()),
        signature: None,
    });
    form.edit(&state, &own);
    edit(&mut form).name.clear();
    assert_eq!(
        form.submit(&state).unwrap(),
        [Command::RemoveIdentity {
            account: id,
            email: own
        }]
    );
    state.accounts[&id].identities.pop();
    form.settle(&state);
    assert!(form.editing.is_none());
}

#[test]
fn typed_text_the_engine_would_refuse_says_why() {
    let (state, _, mut form) = with_sales();
    form.add();
    assert_eq!(form.title(), "Add an address");
    for bad in ["", "shop", "shop@example", "Shop <shop@example.org>"] {
        edit(&mut form).email = bad.into();
        let problem = form.problem(&state).unwrap();
        assert!(
            problem.starts_with("Enter an email address"),
            "{bad}: {problem}"
        );
        assert_eq!(form.submit(&state), Err(problem));
    }
    edit(&mut form).email = "Sales@example.org".into();
    assert_eq!(
        form.problem(&state).unwrap(),
        "This account already sends from Sales@example.org."
    );
    edit(&mut form).email = "shop@example.org".into();
    assert_eq!(form.problem(&state), None);
    edit(&mut form).signature = "x".repeat(Identity::MAX_SIGNATURE + 1);
    assert_eq!(
        form.problem(&state).unwrap(),
        "The signature is too long: 4097 of at most 4096 bytes."
    );
}

#[test]
fn a_refused_save_still_refuses_an_address_the_account_has() {
    let (mut state, id, mut form) = with_sales();
    let shop = Identity {
        email: "shop@example.org".into(),
        ..sales()
    };
    state.accounts[&id].identities.push(shop);
    form.edit(&state, "sales@example.org");
    edit(&mut form).email = "info@example.org".into();
    assert_eq!(form.submit(&state).unwrap().len(), 2);
    // Refused (a linked device that is offline): the state is as it was, and the same text can
    // be sent again.
    form.settle(&state);
    assert_eq!(form.problem(&state), None);
    assert_eq!(form.clone().submit(&state).unwrap().len(), 2);
    // Another address, which the account has: it would be overwritten and sales removed.
    edit(&mut form).email = "shop@example.org".into();
    form.settle(&state);
    assert!(form.editing.is_some(), "it was not sent");
    let exists = "This account already sends from shop@example.org.";
    assert_eq!(form.problem(&state).as_deref(), Some(exists));
    assert_eq!(form.submit(&state), Err(exists.to_owned()));
    // So is the account's own address.
    let own = form.email.clone();
    edit(&mut form).email = own;
    assert!(form.submit(&state).is_err());
}
