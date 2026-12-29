//! A paired device's account scope (ADR 0017, Amendment 1; SRV-15): `set_device_accounts`,
//! `start_pairing {accounts}`, an account added from a scoped device joining its scope, a
//! removed account leaving every scope, and `link_identified`.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeSet;

use app_core::{
    AccountId, AccountScope, Command, CommandKind, CommandName, CoreError, Ctx, Device, DeviceId,
    DeviceRole, Effect, Engine, EntityRef, Event, LinkStatus, Origin, Placement, ProviderPreset,
    Secret,
};
use serde_json::json;

use crate::support::{T0, ctx, names};

fn device_id(n: u128) -> DeviceId {
    DeviceId::from_uuid(uuid::Uuid::from_u128(n))
}

fn device(n: u128, name: &str, accounts: AccountScope) -> Device {
    Device {
        id: device_id(n),
        name: name.to_owned(),
        role: DeviceRole::User,
        paired_at_ms: T0,
        last_seen_ms: None,
        accounts,
    }
}

fn only(ids: &[AccountId]) -> AccountScope {
    AccountScope::Only(ids.iter().copied().collect())
}

fn add(email: &str) -> Command {
    Command::AddAccount {
        preset: ProviderPreset::Hostinger,
        email: email.to_owned(),
        display_name: None,
        password: Some(Secret::new("hunter2")),
        imap: None,
        smtp: None,
        login: None,
    }
}

/// The account `add_account` creates when dispatched with seed `n << 64`.
fn account_id(n: u128) -> AccountId {
    AccountId::from_uuid(uuid::Uuid::from_u128(n << 64))
}

/// Dispatches `cmd` with seed `n << 64` from the CLI, as `device` if given.
fn run_from(
    engine: &mut Engine,
    n: u128,
    device: Option<DeviceId>,
    cmd: Command,
) -> Result<app_core::Outcome, CoreError> {
    engine.dispatch(cmd, &Ctx { device, ..ctx(n) })
}

/// A server with two accounts (`a`, seed 1; `b`, seed 2), a phone carrying only `a` and a
/// laptop carrying everything.
fn server() -> (Engine, AccountId, AccountId) {
    let mut engine = Engine::default();
    run_from(&mut engine, 1, None, add("a@example.org")).unwrap();
    run_from(&mut engine, 2, None, add("b@example.org")).unwrap();
    let (a, b) = (account_id(1), account_id(2));
    for (n, name, scope) in [(1, "Phone", only(&[a])), (2, "Laptop", AccountScope::All)] {
        engine
            .ingest(
                Event::DevicePaired {
                    device: device(n, name, scope),
                },
                &ctx(10 + n),
            )
            .unwrap();
    }
    (engine, a, b)
}

#[test]
fn the_scope_serializes_deterministically_and_old_json_is_all() {
    let (a, b) = (account_id(1), account_id(2));
    // Sorted, whatever order it was given in.
    let scope: AccountScope = serde_json::from_value(json!({ "only": [b, a, b] })).unwrap();
    assert_eq!(
        serde_json::to_value(&scope).unwrap(),
        json!({ "only": [a, b] })
    );
    assert_eq!(
        serde_json::to_value(AccountScope::All).unwrap(),
        json!("all")
    );
    assert_eq!(
        serde_json::from_value::<AccountScope>(json!({ "only": [] })).unwrap(),
        AccountScope::Only(BTreeSet::new())
    );
    // A device of SRV-2 (no `accounts`) carries everything, and `all` is left out again.
    let old = json!({
        "id": device_id(1),
        "name": "Phone",
        "role": "user",
        "paired_at_ms": T0,
    });
    let parsed: Device = serde_json::from_value(old.clone()).unwrap();
    assert_eq!(parsed.accounts, AccountScope::All);
    assert_eq!(serde_json::to_value(&parsed).unwrap(), old);
    // So does an old `start_pairing`.
    let cmd =
        Command::from_value(json!({"cmd": "start_pairing", "args": {"role": "user", "name": "P"}}))
            .unwrap();
    assert!(matches!(
        cmd,
        Command::StartPairing {
            accounts: AccountScope::All,
            ..
        }
    ));
    assert!(scope.includes(a) && !only(&[a]).includes(b) && AccountScope::All.includes(b));
}

#[test]
fn the_registry_entry() {
    let name = CommandName::SetDeviceAccounts;
    let spec = name.spec();
    assert_eq!(spec.name, "set_device_accounts");
    assert_eq!(spec.kind, CommandKind::Mutation);
    assert_eq!(spec.agents, app_core::AgentAccess::UserOnly);
    assert_eq!(name.placement(), Placement::Server);
    assert_eq!(name.offline_policy(), app_core::OfflinePolicy::Refuse);
    // Offered once there is a device to scope.
    assert!(!(spec.available)(&app_core::AppState::default()));
    assert!((spec.available)(server().0.state()));
}

#[test]
fn set_device_accounts_changes_the_scope_and_stores_it() {
    let (mut engine, a, b) = server();
    let phone = device_id(1);
    let outcome = run_from(
        &mut engine,
        3,
        None,
        Command::SetDeviceAccounts {
            device: phone,
            accounts: only(&[b, a]),
        },
    )
    .unwrap();
    assert_eq!(
        outcome.effects,
        [Effect::SetDeviceAccounts {
            id: phone,
            accounts: only(&[a, b]),
        }]
    );
    assert_eq!(outcome.receipt.affected, [EntityRef::Device(phone)]);
    assert_eq!(
        outcome.receipt.data,
        json!({
            "device": phone,
            "name": "Phone",
            "accounts": { "only": [a, b] },
            "previous": { "only": [a] },
            "undoable": false,
        })
    );
    assert_eq!(engine.state().devices[&phone].accounts, only(&[a, b]));

    // Back to every account; then none at all.
    run_from(
        &mut engine,
        4,
        None,
        Command::SetDeviceAccounts {
            device: phone,
            accounts: AccountScope::All,
        },
    )
    .unwrap();
    assert!(engine.state().devices[&phone].accounts.is_all());
    run_from(
        &mut engine,
        5,
        None,
        Command::SetDeviceAccounts {
            device: phone,
            accounts: only(&[]),
        },
    )
    .unwrap();
    assert_eq!(engine.state().devices[&phone].accounts, only(&[]));
    // The laptop was never touched.
    assert!(engine.state().devices[&device_id(2)].accounts.is_all());
}

#[test]
fn set_device_accounts_errors_change_nothing() {
    let (mut engine, a, _) = server();
    let before = engine.state().clone();
    let unknown_device = run_from(
        &mut engine,
        3,
        None,
        Command::SetDeviceAccounts {
            device: device_id(9),
            accounts: only(&[a]),
        },
    )
    .unwrap_err();
    assert!(
        matches!(&unknown_device, CoreError::NotFound { entity, .. } if entity == "device"),
        "{unknown_device:?}"
    );
    let unknown_account = run_from(
        &mut engine,
        4,
        None,
        Command::SetDeviceAccounts {
            device: device_id(1),
            accounts: only(&[a, account_id(9)]),
        },
    )
    .unwrap_err();
    assert!(
        matches!(&unknown_account, CoreError::NotFound { entity, id } if entity == "account" && *id == account_id(9).to_string()),
        "{unknown_account:?}"
    );
    // User only: an agent may not widen (or narrow) a device's reach.
    let agent = engine
        .dispatch(
            Command::SetDeviceAccounts {
                device: device_id(1),
                accounts: AccountScope::All,
            },
            &Ctx {
                origin: Origin::Mcp,
                ..ctx(5)
            },
        )
        .unwrap_err();
    assert_eq!(agent.code(), "ERR008", "{agent:?}");
    assert_eq!(engine.state(), &before);
}

#[test]
fn set_device_accounts_is_not_undoable() {
    let (mut engine, _, b) = server();
    let phone = device_id(1);
    let cmd = Command::SetDeviceAccounts {
        device: phone,
        accounts: only(&[b]),
    };
    run_from(&mut engine, 3, None, cmd).unwrap();
    // `undo` undoes the last recorded command, the second `add_account`, not the scope:
    // agents may undo, and must not widen a scope that way.
    let undone = run_from(&mut engine, 4, None, Command::Undo {}).unwrap();
    assert!(!engine.state().accounts.contains_key(&b));
    // Removing `b` takes it out of the phone's scope too.
    assert_eq!(engine.state().devices[&phone].accounts, only(&[]));
    assert!(names(&undone.effects).contains(&"set_device_accounts"));
    // Redo adds it back (from no device: no scope grows).
    run_from(&mut engine, 5, None, Command::Redo {}).unwrap();
    assert!(engine.state().accounts.contains_key(&b));
    assert_eq!(engine.state().devices[&phone].accounts, only(&[]));
}

#[test]
fn an_account_added_from_a_scoped_device_joins_only_its_scope() {
    let (mut engine, a, _) = server();
    let (phone, laptop, tablet) = (device_id(1), device_id(2), device_id(3));
    engine
        .ingest(
            Event::DevicePaired {
                device: device(3, "Tablet", only(&[a])),
            },
            &ctx(13),
        )
        .unwrap();
    let outcome = run_from(&mut engine, 4, Some(phone), add("c@example.org")).unwrap();
    let c = account_id(4);
    assert_eq!(
        engine.state().devices[&phone].accounts,
        only(&[a, c]),
        "the phone carries what it added"
    );
    assert_eq!(engine.state().devices[&tablet].accounts, only(&[a]));
    assert!(engine.state().devices[&laptop].accounts.is_all());
    assert!(outcome.receipt.affected.contains(&EntityRef::Device(phone)));
    assert!(outcome.effects.contains(&Effect::SetDeviceAccounts {
        id: phone,
        accounts: only(&[a, c]),
    }));

    // From a device that carries everything, or from no device: no scope changes.
    let outcome = run_from(&mut engine, 5, Some(laptop), add("d@example.org")).unwrap();
    assert!(!names(&outcome.effects).contains(&"set_device_accounts"));
    let outcome = run_from(&mut engine, 6, None, add("e@example.org")).unwrap();
    assert!(!names(&outcome.effects).contains(&"set_device_accounts"));
    // A device the server does not know (revoked meanwhile): nothing either.
    let outcome = run_from(&mut engine, 7, Some(device_id(9)), add("f@example.org")).unwrap();
    assert!(!names(&outcome.effects).contains(&"set_device_accounts"));
    assert_eq!(engine.state().devices[&phone].accounts, only(&[a, c]));
}

#[test]
fn a_removed_account_leaves_every_scope() {
    let (mut engine, a, b) = server();
    engine
        .ingest(
            Event::DevicePaired {
                device: device(3, "Tablet", only(&[a, b])),
            },
            &ctx(13),
        )
        .unwrap();
    let outcome = run_from(
        &mut engine,
        4,
        None,
        Command::RemoveAccount {
            id: a,
            confirm: true,
        },
    )
    .unwrap();
    let state = engine.state();
    assert_eq!(state.devices[&device_id(1)].accounts, only(&[]));
    assert_eq!(state.devices[&device_id(3)].accounts, only(&[b]));
    assert!(state.devices[&device_id(2)].accounts.is_all());
    let stored: Vec<&Effect> = outcome
        .effects
        .iter()
        .filter(|e| e.name() == "set_device_accounts")
        .collect();
    assert_eq!(
        stored,
        [
            &Effect::SetDeviceAccounts {
                id: device_id(1),
                accounts: only(&[]),
            },
            &Effect::SetDeviceAccounts {
                id: device_id(3),
                accounts: only(&[b]),
            },
        ]
    );
}

#[test]
fn start_pairing_carries_the_scope_to_the_code() {
    let (mut engine, a, _) = server();
    let outcome = run_from(
        &mut engine,
        3,
        None,
        Command::StartPairing {
            role: DeviceRole::User,
            name: "Watch".into(),
            accounts: only(&[a]),
        },
    )
    .unwrap();
    assert_eq!(outcome.receipt.data["accounts"], json!({ "only": [a] }));
    let Effect::OpenPairing { accounts, .. } = &outcome.effects[0] else {
        panic!("{:?}", outcome.effects);
    };
    assert_eq!(accounts, &only(&[a]));
    // Every account: nothing extra in the receipt.
    let all = run_from(
        &mut engine,
        4,
        None,
        Command::StartPairing {
            role: DeviceRole::User,
            name: "Watch".into(),
            accounts: AccountScope::All,
        },
    )
    .unwrap();
    assert!(all.receipt.data.get("accounts").is_none());
    // An account the server does not have.
    let err = run_from(
        &mut engine,
        5,
        None,
        Command::StartPairing {
            role: DeviceRole::User,
            name: "Watch".into(),
            accounts: only(&[account_id(9)]),
        },
    )
    .unwrap_err();
    assert!(
        matches!(&err, CoreError::NotFound { entity, .. } if entity == "account"),
        "{err:?}"
    );
}

#[test]
fn a_linked_device_learns_its_id_from_hello() {
    let mut engine = Engine::default();
    // Without a link it is ignored.
    let outcome = engine
        .ingest(
            Event::LinkIdentified {
                device: device_id(1),
                role: None,
            },
            &ctx(1),
        )
        .unwrap();
    assert_eq!(outcome.receipt.data, json!({ "ignored": true }));
    assert!(engine.state().link.is_none());
    engine
        .ingest(
            Event::LinkChanged {
                status: LinkStatus::Connecting,
            },
            &ctx(2),
        )
        .unwrap();
    let outcome = engine
        .ingest(
            Event::LinkIdentified {
                device: device_id(1),
                role: None,
            },
            &ctx(3),
        )
        .unwrap();
    assert_eq!(outcome.receipt.affected, [EntityRef::Link]);
    assert!(outcome.effects.is_empty());
    let link = engine.state().link.as_ref().unwrap();
    assert_eq!(link.device, Some(device_id(1)));
    // It is device-local: never part of a diff of the server's state.
    let json = serde_json::to_value(link).unwrap();
    assert_eq!(json["device"], json!(device_id(1)));
}

#[test]
fn offline_the_scope_cannot_change() {
    let (mut engine, a, _) = server();
    engine
        .ingest(
            Event::LinkChanged {
                status: LinkStatus::Offline,
            },
            &ctx(3),
        )
        .unwrap();
    let before = engine.state().clone();
    let err = run_from(
        &mut engine,
        4,
        None,
        Command::SetDeviceAccounts {
            device: device_id(1),
            accounts: only(&[a]),
        },
    )
    .unwrap_err();
    assert_eq!(err.code(), "ERR014", "{err:?}");
    assert_eq!(engine.state(), &before);
}

#[test]
fn the_device_is_recorded_in_the_replay_log() {
    let ctx = Ctx {
        device: Some(device_id(1)),
        ..ctx(1)
    };
    let record =
        app_core::ReplayRecord::new(&ctx, app_core::ReplayInput::Command(add("a@example.org")));
    let line = record.redacted_line();
    assert!(
        line.contains(&format!("\"device\":\"{}\"", device_id(1))),
        "{line}"
    );
    let parsed = app_core::replay::parse_log(&line).unwrap();
    assert_eq!(parsed[0].1.ctx(1).device, Some(device_id(1)));
    // A local input has none.
    let local = app_core::ReplayRecord::new(
        &crate::support::ctx(1),
        app_core::ReplayInput::Command(add("a@example.org")),
    );
    assert!(!local.redacted_line().contains("device"));
}
