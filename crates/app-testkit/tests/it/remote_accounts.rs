//! Account commands from a device (ADR 0017 Amendment 1, SRV-14): each one, sent through
//! `RemoteSession` to a `TestServer`, runs on the server. A password goes one way only: it
//! reaches the server's keyring, and nothing the server sends back (receipts, the mirror's
//! snapshot and diffs) carries it, so the device never holds it.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::panic)]

use app_core::{
    Account, AccountId, AccountStatus, Command, DeviceRole, Effect, LinkStatus, Origin,
    ProviderPreset, Secret,
};
use app_testkit::{Fixture, TestDevice, TestServer};
use serde_json::Value;

use crate::remote::{options, server, until};

/// Obviously fake passwords; no real credential is ever used in tests.
const FIRST_PASSWORD: &str = "fake-password-from-a-device";
const NEW_PASSWORD: &str = "fake-new-password-from-a-device";

/// A user device of `server`, online.
async fn user_device(server: &TestServer) -> TestDevice {
    let device = server.device(DeviceRole::User, 1, options()).await.unwrap();
    let remote = device.session.remote().unwrap();
    assert_eq!(remote.wait_settled().await, Some(LinkStatus::Online));
    device
}

/// Submits `cmd` from the device as the user, waits for the server's effects, and returns the
/// receipt the server sent back, as JSON.
async fn run(device: &TestDevice, cmd: Command) -> Value {
    let conn = device.session.connection();
    let receipt = conn.submit(cmd, Origin::Cli).await.unwrap().unwrap();
    conn.flush().await.unwrap();
    serde_json::to_value(&receipt).unwrap()
}

/// The server's account with `email`.
fn served_account(server: &TestServer, email: &str) -> Account {
    server
        .session()
        .unwrap()
        .state()
        .accounts
        .values()
        .find(|account| account.email == email)
        .cloned()
        .unwrap_or_else(|| panic!("the server has no account {email}"))
}

/// Nothing the device holds carries `secret`: its mirror, its stored snapshot, its keyring, the
/// effects it ran (no `store_secret` at all: passwords live on the server).
fn device_never_holds(device: &TestDevice, secret: &str) {
    let mirror = serde_json::to_string(device.session.state().as_ref()).unwrap();
    assert!(!mirror.contains(secret), "the mirror holds the secret");
    let stored = serde_json::to_string(&device.backend.store().snapshot()).unwrap();
    assert!(
        !stored.contains(secret),
        "the device's store holds the secret"
    );
    assert!(!device.secrets.holds_value(secret));
    assert!(!device.backend.holds_secret_value(secret));
    assert!(
        !device
            .backend
            .executed()
            .iter()
            .any(|effect| matches!(effect, Effect::StoreSecret { .. })),
        "the device stored a password itself"
    );
}

async fn wait_status(
    server: &TestServer,
    id: AccountId,
    what: &str,
    check: fn(&AccountStatus) -> bool,
) {
    until(server.session().unwrap(), what, move |state| {
        state.accounts.get(&id).is_some_and(|a| check(&a.status))
    })
    .await;
}

#[tokio::test]
async fn add_account_from_a_device_stores_its_password_on_the_server_only() {
    let server = server("acct-add", Fixture::builtin("basic").unwrap()).await;
    let device = user_device(&server).await;
    let receipt = run(
        &device,
        Command::AddAccount {
            preset: ProviderPreset::Hostinger,
            email: "bob@example.com".into(),
            display_name: Some("Bob".into()),
            password: Some(Secret::new(FIRST_PASSWORD)),
            imap: None,
            smtp: None,
            login: None,
        },
    )
    .await;
    assert_eq!(receipt["name"], "add_account");
    assert!(!receipt.to_string().contains(FIRST_PASSWORD));

    let account = served_account(&server, "bob@example.com");
    assert_eq!(account.display_name, "Bob");
    assert!(
        server.backend().secret_is(&account.secret, FIRST_PASSWORD),
        "the server's keyring holds the password the device sent, not `<redacted>`"
    );
    until(&device.session, "the mirror has bob", |state| {
        state.accounts.contains_key(&account.id)
    })
    .await;
    device_never_holds(&device, FIRST_PASSWORD);
}

#[tokio::test]
async fn set_password_and_test_account_from_a_device_log_in_on_the_server() {
    let server = server("acct-password", Fixture::builtin("basic").unwrap()).await;
    let alice = served_account(&server, "alice@example.com");
    // The fake mail server now wants another password than the one stored.
    server.backend().edit_server(|fixture| {
        for account in &mut fixture.accounts {
            if account.email == "alice@example.com" {
                account.password = Some(NEW_PASSWORD.to_owned());
            }
        }
    });
    let device = user_device(&server).await;

    let receipt = run(&device, Command::TestAccount { id: alice.id }).await;
    assert_eq!(receipt["name"], "test_account");
    wait_status(&server, alice.id, "the old password fails", |status| {
        matches!(status, AccountStatus::Failed { .. })
    })
    .await;

    let receipt = run(
        &device,
        Command::SetPassword {
            id: alice.id,
            password: Secret::new(NEW_PASSWORD),
        },
    )
    .await;
    assert_eq!(receipt["name"], "set_password");
    assert!(!receipt.to_string().contains(NEW_PASSWORD));
    assert!(
        server.backend().secret_is(&alice.secret, NEW_PASSWORD),
        "the server's keyring holds the new password, not `<redacted>`"
    );
    wait_status(&server, alice.id, "the new password logs in", |status| {
        matches!(status, AccountStatus::Verified { .. })
    })
    .await;
    until(&device.session, "the mirror sees the login work", |state| {
        state
            .accounts
            .get(&alice.id)
            .is_some_and(|a| matches!(a.status, AccountStatus::Verified { .. }))
    })
    .await;
    device_never_holds(&device, NEW_PASSWORD);
}

#[tokio::test]
async fn update_account_and_identities_from_a_device_change_the_servers_account() {
    let server = server("acct-update", Fixture::builtin("basic").unwrap()).await;
    let alice = served_account(&server, "alice@example.com");
    let device = user_device(&server).await;

    run(
        &device,
        Command::UpdateAccount {
            id: alice.id,
            display_name: Some("Alice at work".into()),
            imap: None,
            smtp: None,
            login: None,
        },
    )
    .await;
    assert_eq!(
        served_account(&server, "alice@example.com").display_name,
        "Alice at work"
    );

    run(
        &device,
        Command::SetIdentity {
            account: alice.id,
            email: "sales@example.com".into(),
            name: Some("Sales".into()),
            signature: Some("Example Ltd.".into()),
        },
    )
    .await;
    let identities = served_account(&server, "alice@example.com").identities;
    let sales = identities
        .iter()
        .find(|identity| identity.email == "sales@example.com")
        .unwrap();
    assert_eq!(sales.name.as_deref(), Some("Sales"));
    assert_eq!(sales.signature.as_deref(), Some("Example Ltd."));

    run(
        &device,
        Command::RemoveIdentity {
            account: alice.id,
            email: "sales@example.com".into(),
        },
    )
    .await;
    assert!(
        !served_account(&server, "alice@example.com")
            .identities
            .iter()
            .any(|identity| identity.email == "sales@example.com")
    );
    until(
        &device.session,
        "the mirror has the server's account",
        |state| {
            state.accounts.get(&alice.id).is_some_and(|a| {
                a.display_name == "Alice at work"
                    && !a.identities.iter().any(|i| i.email == "sales@example.com")
            })
        },
    )
    .await;
}

#[tokio::test]
async fn discover_servers_from_a_device_looks_up_on_the_server() {
    let server = server("acct-discover", Fixture::builtin("basic").unwrap()).await;
    let device = user_device(&server).await;
    run(
        &device,
        Command::DiscoverServers {
            email: "carol@example.org".into(),
        },
    )
    .await;
    until(
        server.session().unwrap(),
        "the server found the servers",
        |state| {
            state.status.discovery.as_ref().is_some_and(|discovery| {
                discovery.email == "carol@example.org"
                    && discovery
                        .found
                        .as_ref()
                        .is_ok_and(|found| found.imap.host == "imap.example.org")
            })
        },
    )
    .await;
    assert!(
        !device
            .backend
            .executed()
            .iter()
            .any(|effect| matches!(effect, Effect::DiscoverServers { .. })),
        "the device looked the servers up itself"
    );
}

#[tokio::test]
async fn remove_account_from_a_device_deletes_the_servers_keyring_entry() {
    let server = server("acct-remove", Fixture::builtin("basic").unwrap()).await;
    let alice = served_account(&server, "alice@example.com");
    assert!(server.backend().has_secret(&alice.secret));
    let device = user_device(&server).await;
    run(
        &device,
        Command::RemoveAccount {
            id: alice.id,
            confirm: true,
        },
    )
    .await;
    assert!(server.session().unwrap().state().accounts.is_empty());
    assert!(!server.backend().has_secret(&alice.secret));
    until(&device.session, "the mirror drops the account", |state| {
        state.accounts.is_empty()
    })
    .await;
}

/// RES-1 (ADR 0017, Amendment 3): an account whose username is not its address, added and
/// changed from a device, logs in on the server; the device's state, store and effects hold
/// neither the username nor the password, also when the mail server quotes the username, and
/// whether the device carries every account or only this one.
#[tokio::test]
async fn device_state_holds_no_username_and_no_password() {
    const LOGIN: &str = "u1042-bob";
    const NEW_LOGIN: &str = "u2077-bob";
    let mut fixture = Fixture::builtin("basic").unwrap();
    // The fake servers know their accounts by login.
    let mut bob = fixture.accounts[0].clone();
    bob.email = LOGIN.to_owned();
    bob.password = Some(FIRST_PASSWORD.to_owned());
    fixture.accounts.push(bob);
    let server = server("acct-username", fixture).await;
    let device = user_device(&server).await;
    let receipt = run(
        &device,
        Command::AddAccount {
            preset: ProviderPreset::Hostinger,
            email: "bob@example.com".into(),
            display_name: Some("Bob".into()),
            password: Some(Secret::new(FIRST_PASSWORD)),
            imap: None,
            smtp: None,
            login: Some(Secret::new(LOGIN)),
        },
    )
    .await
    .to_string();
    assert!(!receipt.contains(LOGIN) && !receipt.contains(FIRST_PASSWORD));
    let bob = served_account(&server, "bob@example.com");
    assert_eq!(bob.login.as_deref(), Some(LOGIN), "not `<redacted>`");
    run(&device, Command::TestAccount { id: bob.id }).await;
    wait_status(&server, bob.id, "the username logs in", |status| {
        matches!(status, AccountStatus::Verified { .. })
    })
    .await;
    run(
        &device,
        Command::SyncNow {
            account: Some(bob.id),
        },
    )
    .await;

    // A device that carries only bob, paired once the username is there.
    let scoped = server
        .device_scoped(
            DeviceRole::User,
            app_core::AccountScope::Only([bob.id].into_iter().collect()),
            9,
            options(),
        )
        .await
        .unwrap();
    let remote = scoped.session.remote().unwrap();
    assert_eq!(remote.wait_settled().await, Some(LinkStatus::Online));

    // The mail server quotes the username in its refusal.
    server
        .session()
        .unwrap()
        .ingest(app_core::Event::AccountVerifyFailed {
            account: bob.id,
            error: format!("IMAP LOGIN failed: {LOGIN} is locked"),
        })
        .await
        .unwrap();
    for device in [&device, &scoped] {
        until(&device.session, "the mirror sees the refusal", |state| {
            state.accounts.get(&bob.id).is_some_and(|a| {
                matches!(&a.status, AccountStatus::Failed { error, .. }
                    if error == "IMAP LOGIN failed: <username> is locked")
            })
        })
        .await;
        assert!(
            device
                .session
                .state()
                .messages
                .values()
                .any(|m| m.account == bob.id),
            "bob's mail is mirrored"
        );
    }

    let receipt = run(
        &device,
        Command::UpdateAccount {
            id: bob.id,
            display_name: None,
            imap: None,
            smtp: None,
            login: Some(Secret::new(NEW_LOGIN)),
        },
    )
    .await
    .to_string();
    assert!(!receipt.contains(NEW_LOGIN) && !receipt.contains(LOGIN));
    let account = served_account(&server, "bob@example.com");
    assert_eq!(account.login.as_deref(), Some(NEW_LOGIN));
    for device in [&device, &scoped] {
        until(&device.session, "the mirror sees the change", |state| {
            state
                .accounts
                .get(&bob.id)
                .is_some_and(|a| a.status == AccountStatus::Unverified && a.login.is_none())
        })
        .await;
        for secret in [LOGIN, NEW_LOGIN, FIRST_PASSWORD] {
            device_never_holds(device, secret);
            let effects = serde_json::to_string(&device.backend.executed()).unwrap();
            assert!(!effects.contains(secret), "an effect of the device");
        }
    }
}
