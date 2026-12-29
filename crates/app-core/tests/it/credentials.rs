//! The credentials a device of a dail server keeps itself (ADR 0017, Amendment 3; RES-2):
//! `set_device_credentials` and `forget_device_credentials`, what the state and the store
//! remember of them, and what deletes them.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::panic)]

use app_core::{
    AccountId, AppState, Command, ConfirmedServers, CoreError, DeviceRole, Effect, Engine, Event,
    LinkFailure, LinkState, LinkStatus, Outcome, PersistDelta, ProviderPreset, RequestId, Secret,
    SecretRef, ServerEndpoint, StateDiff,
};

use crate::support::ctx;

const LOGIN: &str = "u1042-login";
const PASSWORD: &str = "fake-device-password";

fn token() -> SecretRef {
    SecretRef::for_server(uuid::Uuid::from_u128(0xd))
}

fn account(n: u128) -> AccountId {
    AccountId::from_uuid(uuid::Uuid::from_u128(n << 64))
}

/// A server's state with the accounts of seeds 1 and 2.
fn served() -> AppState {
    let mut server = Engine::default();
    for n in [1, 2] {
        let add = Command::AddAccount {
            preset: ProviderPreset::Hostinger,
            email: format!("me{n}@example.org"),
            display_name: None,
            password: None,
            imap: None,
            smtp: None,
            login: None,
        };
        server.dispatch(add, &ctx(n)).unwrap();
    }
    server.state().clone()
}

/// A paired user device that mirrors [`served`].
fn device() -> Engine {
    let mut engine = Engine::new(AppState {
        link: Some(LinkState {
            server: Some(ServerEndpoint {
                host: "home.example".into(),
                port: 7443,
                fingerprint: Some("5e".repeat(32)),
                token: Some(token()),
                ..ServerEndpoint::default()
            }),
            role: Some(DeviceRole::User),
            ..LinkState::default()
        }),
        ..AppState::default()
    });
    synced(&mut engine, 1, &served());
    engine
}

fn synced(engine: &mut Engine, revision: u64, server: &AppState) -> Outcome {
    feed(
        engine,
        900 + u128::from(revision),
        Event::RemoteSynced {
            revision,
            diff: Box::new(StateDiff::snapshot(server)),
            snapshot: true,
        },
    )
}

fn feed(engine: &mut Engine, n: u128, event: Event) -> Outcome {
    engine.ingest(event, &ctx(n)).unwrap()
}

fn set(n: u128) -> Command {
    Command::SetDeviceCredentials {
        account: account(n),
        login: Some(Secret::new(LOGIN)),
        password: Secret::new(PASSWORD),
        servers: None,
    }
}

/// The attempt of a `set_device_credentials` dispatched with seed `n`.
fn attempt(n: u128) -> RequestId {
    RequestId::from_uuid(uuid::Uuid::from_u128(n << 64))
}

fn stored(n: u128, seed: u128) -> Event {
    Event::DeviceCredentialsStored {
        account: account(n),
        attempt: attempt(seed),
        verified: true,
        error: None,
    }
}

fn refused(n: u128, seed: u128) -> Event {
    Event::DeviceCredentialsFailed {
        account: account(n),
        attempt: Some(attempt(seed)),
        error: "IMAP LOGIN failed: no".into(),
    }
}

fn kept(engine: &Engine, n: u128) -> Option<&app_core::DeviceCredentials> {
    engine.state().link.as_ref()?.credentials.get(&account(n))
}

/// The accounts in the last `link_device` row an outcome persists.
fn rows(outcome: &Outcome) -> Option<Vec<AccountId>> {
    outcome
        .effects
        .iter()
        .rev()
        .find_map(|effect| match effect {
            Effect::PersistState {
                delta: PersistDelta::LinkDevice(device),
            } => Some(device.credentials.iter().map(|row| row.account).collect()),
            _ => None,
        })
}

fn forgets(outcome: &Outcome) -> Vec<AccountId> {
    outcome
        .effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::ForgetDeviceCredentials { account, secret } => {
                assert_eq!(*secret, SecretRef::for_device(&token(), *account));
                Some(*account)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn the_login_is_tested_and_kept_for_the_servers_it_was_typed_for() {
    let mut engine = device();
    // Online or not: they concern this device.
    for (n, status) in [(1, LinkStatus::Offline), (2, LinkStatus::Online)] {
        feed(&mut engine, 10 + n, Event::LinkChanged { status });
        let seed = 20 + n;
        let outcome = engine.dispatch(set(n), &ctx(seed)).unwrap();
        assert_eq!(rows(&outcome).unwrap().len(), usize::try_from(n).unwrap());
        let found = engine.state().accounts[&account(n)].clone();
        let Some(Effect::StoreDeviceCredentials {
            login,
            password,
            imap,
            secret,
            email,
            ..
        }) = outcome.effects.last()
        else {
            panic!("{:?}", outcome.effects);
        };
        assert_eq!(login.as_ref().unwrap().expose(), LOGIN);
        assert_eq!(password.expose(), PASSWORD);
        assert_eq!((email, imap), (&found.email, &found.imap));
        // Never the server's entry, which the mirrored account names.
        assert_ne!(*secret, found.secret);
        assert_eq!(*secret, SecretRef::for_device(&token(), account(n)));
        assert!(!kept(&engine, n).unwrap().kept(), "not before the answer");
        assert!(engine.state().link.as_ref().unwrap().queued.is_empty());
        let outcome = feed(&mut engine, 30 + n, stored(n, seed));
        assert!(rows(&outcome).unwrap().contains(&account(n)));
        let entry = kept(&engine, n).unwrap();
        let confirmed = entry.confirmed.as_ref().unwrap();
        assert_eq!(
            (&confirmed.imap, &confirmed.smtp),
            (&found.imap, &found.smtp)
        );
        assert!(entry.verified_ms.is_some() && entry.testing.is_none());
        // Neither is in anything the engine shows or writes.
        for json in [
            serde_json::to_string(engine.state()).unwrap(),
            serde_json::to_string(&outcome.receipt).unwrap(),
            serde_json::to_string(&outcome.effects).unwrap(),
            serde_json::to_string(&set(n)).unwrap(),
            format!("{:?}", set(n)),
        ] {
            assert!(!json.contains(LOGIN) && !json.contains(PASSWORD), "{json}");
        }
    }
    // The device's own part comes back after a restart, from `config.toml`.
    let link = engine.state().link.clone().unwrap();
    let delta = PersistDelta::LinkDevice(app_core::LinkDevice::of(&link));
    let mut state = AppState {
        link: Some(LinkState::default()),
        ..AppState::default()
    };
    delta.apply_to(&mut state);
    let restored = state.link.unwrap();
    assert_eq!(restored.credentials, link.credentials);
    assert_eq!(restored.role, Some(DeviceRole::User));
}

#[test]
fn a_refused_login_keeps_nothing_new() {
    let mut engine = device();
    engine.dispatch(set(1), &ctx(20)).unwrap();
    // One test at a time; the answer of another attempt is ignored.
    assert!(matches!(
        engine.dispatch(set(1), &ctx(21)).unwrap_err(),
        CoreError::InvalidArgument { .. }
    ));
    feed(&mut engine, 22, stored(1, 19));
    assert!(!kept(&engine, 1).unwrap().kept());
    let outcome = feed(&mut engine, 23, refused(1, 20));
    let entry = kept(&engine, 1).unwrap();
    assert!(!entry.kept() && entry.refused);
    assert_eq!(entry.error.as_deref(), Some("IMAP LOGIN failed: no"));
    assert_eq!(rows(&outcome), Some(Vec::new()), "no entry to remember");
    // Kept, then a wrong one: the first stays.
    engine.dispatch(set(1), &ctx(24)).unwrap();
    feed(&mut engine, 25, stored(1, 24));
    engine.dispatch(set(1), &ctx(26)).unwrap();
    let outcome = feed(&mut engine, 27, refused(1, 26));
    let entry = kept(&engine, 1).unwrap();
    assert!(entry.kept() && entry.refused && entry.verified_ms.is_some());
    assert_eq!(rows(&outcome), Some(vec![account(1)]));
    // The mail server could not be reached: kept, not tested.
    engine.dispatch(set(1), &ctx(28)).unwrap();
    feed(
        &mut engine,
        29,
        Event::DeviceCredentialsStored {
            account: account(1),
            attempt: attempt(28),
            verified: false,
            error: Some("timed out".into()),
        },
    );
    let entry = kept(&engine, 1).unwrap();
    assert!(entry.kept() && !entry.refused && entry.verified_ms.is_none());
}

#[test]
fn only_a_user_device_with_the_account_keeps_credentials() {
    let secret = |login: Option<&str>, password: &str| Command::SetDeviceCredentials {
        account: account(1),
        login: login.map(Secret::new),
        password: Secret::new(password),
        servers: None,
    };
    let field = |err: CoreError| match err {
        CoreError::InvalidArgument { field, .. } => field,
        other => panic!("{other:?}"),
    };
    // The server itself, and any profile without a link.
    let mut server = Engine::new(served());
    assert!(matches!(
        server.dispatch(set(1), &ctx(5)),
        Err(CoreError::NotLinked)
    ));
    for role in [Some(DeviceRole::Agent), None] {
        let mut state = device().state().clone();
        state.link.as_mut().unwrap().role = role;
        let mut engine = Engine::new(state);
        assert_eq!(
            field(engine.dispatch(set(1), &ctx(5)).unwrap_err()),
            "account"
        );
        assert!(kept(&engine, 1).is_none());
    }
    let mut engine = device();
    assert!(matches!(
        engine.dispatch(set(9), &ctx(5)),
        Err(CoreError::NotFound { .. })
    ));
    let err = engine.dispatch(secret(None, ""), &ctx(6)).unwrap_err();
    assert_eq!(field(err), "password");
    let err = engine
        .dispatch(secret(Some("a\nb"), PASSWORD), &ctx(7))
        .unwrap_err();
    assert_eq!(field(err), "login");
    assert!(matches!(
        engine.dispatch(
            Command::ForgetDeviceCredentials {
                account: account(1)
            },
            &ctx(8)
        ),
        Err(CoreError::NotFound { .. })
    ));
    assert!(engine.state().link.as_ref().unwrap().credentials.is_empty());
    // The role comes with `hello` and is written down once.
    let mut state = device().state().clone();
    state.link.as_mut().unwrap().role = None;
    let mut engine = Engine::new(state);
    let hello = Event::LinkIdentified {
        device: app_core::DeviceId::from_uuid(uuid::Uuid::from_u128(7)),
        role: Some(DeviceRole::User),
    };
    assert!(rows(&feed(&mut engine, 9, hello.clone())).is_some());
    assert!(rows(&feed(&mut engine, 10, hello)).is_none());
    engine.dispatch(set(1), &ctx(11)).unwrap();
}

/// A device with credentials for both accounts.
fn with_both() -> Engine {
    let mut engine = device();
    for n in [1, 2] {
        engine.dispatch(set(n), &ctx(20 + n)).unwrap();
        feed(&mut engine, 30 + n, stored(n, 20 + n));
    }
    engine
}

#[test]
fn forgetting_deletes_the_entry_and_a_running_tests_answer() {
    let mut engine = with_both();
    engine.dispatch(set(1), &ctx(40)).unwrap();
    let forget = Command::ForgetDeviceCredentials {
        account: account(1),
    };
    let outcome = engine.dispatch(forget, &ctx(41)).unwrap();
    assert_eq!(forgets(&outcome), [account(1)]);
    assert_eq!(rows(&outcome), Some(vec![account(2)]));
    assert!(outcome.receipt.undo_label.is_none());
    feed(&mut engine, 42, stored(1, 40));
    assert!(kept(&engine, 1).is_none(), "it does not come back");
    // A keyring that fails to delete shows.
    let failed = Event::DeviceCredentialsFailed {
        account: account(1),
        attempt: None,
        error: "locked".into(),
    };
    feed(&mut engine, 43, failed);
    assert_eq!(
        engine.state().status.keyring_error.as_deref(),
        Some("locked")
    );
}

#[test]
fn an_account_that_leaves_the_mirror_takes_its_credentials_along() {
    // Out of the scope, or removed: a snapshot without it, then a diff without the other.
    let mut engine = with_both();
    let mut server = served();
    server.accounts.shift_remove(&account(1));
    let outcome = synced(&mut engine, 2, &server);
    assert_eq!(forgets(&outcome), [account(1)]);
    assert_eq!(rows(&outcome), Some(vec![account(2)]));
    let before = server.clone();
    server.accounts.shift_remove(&account(2));
    let outcome = feed(
        &mut engine,
        60,
        Event::RemoteSynced {
            revision: 3,
            diff: Box::new(StateDiff::diff(&before, &server)),
            snapshot: false,
        },
    );
    assert_eq!(forgets(&outcome), [account(2)]);
    assert!(engine.state().link.as_ref().unwrap().credentials.is_empty());
    // A sync that changes nothing here writes nothing.
    assert_eq!(rows(&synced(&mut engine, 4, &server)), None);
}

#[test]
fn unlinking_and_a_revocation_delete_everything() {
    let mut engine = with_both();
    let outcome = engine
        .dispatch(Command::DisconnectServer { confirm: true }, &ctx(50))
        .unwrap();
    assert_eq!(forgets(&outcome), [account(1), account(2)]);
    assert!(engine.state().status.revoked_by.is_none());

    let mut engine = with_both();
    feed(
        &mut engine,
        50,
        Event::LinkChanged {
            status: LinkStatus::Offline,
        },
    );
    let pin = Command::SetSetting {
        key: app_core::SettingKey::PollSecs,
        value: 300.into(),
    };
    engine.dispatch(pin, &ctx(51)).unwrap();
    assert_eq!(engine.state().link.as_ref().unwrap().queued.len(), 1);
    // Any other failure leaves everything as it is.
    let fail = |reason| Event::LinkFailed {
        error: "gone".into(),
        reason,
    };
    let outcome = feed(&mut engine, 52, fail(LinkFailure::Unreachable));
    assert!(forgets(&outcome).is_empty() && kept(&engine, 1).is_some());
    let outcome = feed(&mut engine, 53, fail(LinkFailure::Revoked));
    assert_eq!(forgets(&outcome), [account(1), account(2)]);
    let state = engine.state();
    assert!(state.link.is_none() && state.accounts.is_empty() && state.devices.is_empty());
    assert_eq!(
        state.status.revoked_by.as_deref(),
        Some("home.example:7443")
    );
    for wanted in [
        Effect::PersistState {
            delta: PersistDelta::Remote(None),
        },
        Effect::PersistState {
            delta: PersistDelta::OfflineQueue(app_core::OfflineQueue::default()),
        },
        Effect::DisconnectServer {
            secret: Some(token()),
        },
    ] {
        assert!(outcome.effects.contains(&wanted), "{wanted:?}");
    }
    // It can be paired again; the notice goes.
    let connect = Command::ConnectServer {
        host: "home.example".into(),
        port: 7443,
    };
    engine.dispatch(connect, &ctx(54)).unwrap();
    assert!(engine.state().status.revoked_by.is_none());
    // Without a pinned link the word means nothing.
    feed(&mut engine, 55, fail(LinkFailure::Revoked));
    assert!(engine.state().link.is_some());
}

/// The servers the user confirmed travel with the command: if the account names others by the
/// time it runs, nothing is tested or stored.
#[test]
fn credentials_for_other_servers_than_the_confirmed_ones_are_refused() {
    let mut engine = device();
    let account = engine.state().accounts[&account(1)].clone();
    let with = |change: &dyn Fn(&mut ConfirmedServers)| {
        let mut confirmed = ConfirmedServers::of(&account);
        change(&mut confirmed);
        let Command::SetDeviceCredentials {
            account,
            login,
            password,
            ..
        } = set(1)
        else {
            panic!("the command")
        };
        Command::SetDeviceCredentials {
            account,
            login,
            password,
            servers: Some(confirmed),
        }
    };
    let changes: [&dyn Fn(&mut ConfirmedServers); 4] = [
        &|s| s.imap.host = "other.example".into(),
        &|s| s.smtp.port += 1,
        &|s| s.smtp.security = app_core::Security::StartTls,
        &|s| s.certs.push("ab".repeat(32)),
    ];
    let before = engine.state().clone();
    for (n, change) in changes.iter().enumerate() {
        let err = engine
            .dispatch(with(change), &ctx(50 + n as u128))
            .unwrap_err();
        assert_eq!(
            err,
            CoreError::ServersChanged {
                email: account.email.clone()
            }
        );
        assert!(err.to_string().starts_with("ERR017: "));
        assert_eq!(engine.state(), &before, "nothing changed");
    }
    engine.dispatch(with(&|_| {}), &ctx(60)).unwrap();
    assert!(kept(&engine, 1).unwrap().testing.is_some());
    // Optional in JSON, and never there when it is missing.
    let json = serde_json::to_value(set(1)).unwrap();
    assert!(json["args"].get("servers").is_none());
}
