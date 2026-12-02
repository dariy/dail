//! The account checklists (SRV-17): the rows and the scope a tap gives, who may change a
//! device's accounts (the server, a device carrying every account, a device's own entry), the
//! offline and read-only reasons, *Accounts on this device*, the note over the account controls
//! of a linked device, the rules' lock on a scoped device, and *Pair a device…*'s choice.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeSet;

use app_core::{
    AccountId, AccountScope, AppState, Command, CommandName, Device, DeviceId, DeviceRole, IdGen,
    LinkState, LinkStatus, ServerEndpoint,
};
use app_front::i18n::Lang;
use app_front::pairing::PairDialog;
use app_front::reach::{FrontEnd, Reach, reach};
use app_front::scope::{
    Access, Target, access, accounts_note, checks, device_checklist, own_checklist, rules_locked,
    summary, toggled,
};

use crate::support::{NOW, synced_state};

/// The fixture with three accounts (alice's and two copies), in order.
fn three_accounts() -> (AppState, Vec<AccountId>) {
    let mut state = synced_state();
    let first = state.accounts.values().next().unwrap().clone();
    let mut ids = IdGen::new(40);
    for email in ["bob@example.com", "carol@example.com"] {
        let mut account = first.clone();
        account.id = ids.next_id();
        account.email = email.into();
        account.display_name = String::new();
        state.accounts.insert(account.id, account);
    }
    let accounts = state.accounts.keys().copied().collect();
    (state, accounts)
}

fn device(id: DeviceId, name: &str, accounts: AccountScope) -> Device {
    Device {
        id,
        name: name.into(),
        role: DeviceRole::User,
        paired_at_ms: NOW - 86_400_000,
        last_seen_ms: None,
        accounts,
    }
}

fn only(ids: &[AccountId]) -> AccountScope {
    AccountScope::Only(ids.iter().copied().collect::<BTreeSet<_>>())
}

/// The server's state with a phone carrying `phone` and a laptop carrying everything.
fn server(phone: AccountScope) -> (AppState, Vec<AccountId>, DeviceId, DeviceId) {
    let (mut state, accounts) = three_accounts();
    let mut ids = IdGen::new(50);
    let (phone_id, laptop_id) = (ids.next_id(), ids.next_id());
    state
        .devices
        .insert(phone_id, device(phone_id, "Phone", phone));
    state
        .devices
        .insert(laptop_id, device(laptop_id, "Laptop", AccountScope::All));
    (state, accounts, phone_id, laptop_id)
}

/// `state` as this device (`me`) mirrors it, `status`.
fn linked(mut state: AppState, me: DeviceId, status: LinkStatus) -> AppState {
    state.link = Some(LinkState {
        status,
        device: Some(me),
        server: Some(ServerEndpoint {
            host: "home.example".into(),
            port: 7443,
            fingerprint: Some("ab".repeat(32)),
            ..ServerEndpoint::default()
        }),
        ..LinkState::default()
    });
    state
}

fn ticks(list: &[app_front::scope::Check]) -> Vec<(String, bool)> {
    list.iter().map(|c| (c.label.clone(), c.checked)).collect()
}

#[test]
fn a_checklist_is_every_account_then_each_account() {
    let (state, accounts) = three_accounts();
    let rows = checks(&state, &only(&accounts[1..2]), Lang::English);
    assert_eq!(
        ticks(&rows),
        [
            ("Every account".to_owned(), false),
            (state.accounts[&accounts[0]].email.clone(), false),
            ("bob@example.com".to_owned(), true),
            ("carol@example.com".to_owned(), false),
        ]
    );
    assert_eq!(rows[0].detail.as_deref(), Some("Also the ones added later"));
    assert_eq!(rows[0].target, Target::All);
    assert_eq!(rows[2].target, Target::Account(accounts[1]));
    let all = checks(&state, &AccountScope::All, Lang::English);
    assert!(all.iter().all(|c| c.checked), "all ticks every row");
    assert!(all.iter().all(|c| c.run.is_none()));
}

#[test]
fn a_tap_gives_the_new_scope() {
    let (state, accounts) = three_accounts();
    // Every account unticked: exactly the accounts there are now.
    assert_eq!(
        toggled(&state, &AccountScope::All, Target::All),
        only(&accounts)
    );
    assert_eq!(
        toggled(&state, &only(&accounts[..1]), Target::All),
        AccountScope::All
    );
    // An account unticked under all keeps the others.
    assert_eq!(
        toggled(&state, &AccountScope::All, Target::Account(accounts[0])),
        only(&accounts[1..])
    );
    assert_eq!(
        toggled(&state, &only(&accounts[..1]), Target::Account(accounts[2])),
        only(&[accounts[0], accounts[2]])
    );
    assert_eq!(
        toggled(&state, &only(&accounts[..1]), Target::Account(accounts[0])),
        only(&[])
    );
    // An account the state does not know is never added, and dropped from the list.
    let stranger: AccountId = IdGen::new(77).next_id();
    let with_stranger = only(&[accounts[0], stranger]);
    assert_eq!(
        toggled(&state, &with_stranger, Target::Account(stranger)),
        only(&accounts[..1])
    );
}

#[test]
fn the_summary_counts_where_every_account_shows() {
    let (state, accounts, ..) = server(AccountScope::All);
    assert_eq!(
        summary(&state, &AccountScope::All, Lang::English),
        "Every account"
    );
    assert_eq!(
        summary(&state, &only(&accounts[..2]), Lang::English),
        "2 of 3 accounts"
    );
    assert_eq!(
        summary(&state, &only(&accounts[..2]), Lang::French),
        "2 comptes sur 3"
    );
}

#[test]
fn on_the_server_every_device_has_a_checklist_that_sets_its_accounts() {
    let (state, accounts, phone, laptop) = server(only(&accounts_of(2)));
    let _ = laptop;
    assert_eq!(access(&state, phone), Access::Edit);
    let list = device_checklist(&state, phone, Lang::English).unwrap();
    assert_eq!(list.title, "Accounts on Phone");
    assert_eq!(list.summary, "2 of 3 accounts");
    assert!(list.editable());
    assert_eq!(list.locked, None);
    assert_eq!(list.checks.len(), 4);
    // Ticking carol's account adds it; every row runs `set_device_accounts` for the phone.
    let carol = &list.checks[3];
    assert!(!carol.checked);
    assert_eq!(
        carol.run,
        Some(Command::SetDeviceAccounts {
            device: phone,
            accounts: only(&accounts),
        })
    );
    assert_eq!(
        list.checks[0].run,
        Some(Command::SetDeviceAccounts {
            device: phone,
            accounts: AccountScope::All,
        })
    );
    assert!(device_checklist(&state, IdGen::new(99).next_id(), Lang::English).is_none());
    // The server has no *Accounts on this device*, nor a note over its accounts.
    assert!(own_checklist(&state, Lang::English).is_none());
    assert!(accounts_note(&state, Lang::English).is_none());
    assert!(rules_locked(&state, Lang::English).is_none());
}

/// The first `n` account IDs of [`three_accounts`] (the same IDs every call).
fn accounts_of(n: usize) -> Vec<AccountId> {
    three_accounts().1.into_iter().take(n).collect()
}

#[test]
fn a_device_carrying_every_account_changes_the_others_but_not_offline() {
    let (state, accounts, phone, laptop) = server(only(&accounts_of(1)));
    let on_laptop = linked(state.clone(), laptop, LinkStatus::Online);
    assert_eq!(access(&on_laptop, phone), Access::Edit);
    let list = device_checklist(&on_laptop, phone, Lang::English).unwrap();
    assert!(list.editable());
    assert_eq!(list.summary, "1 of 3 accounts");
    assert_eq!(
        list.checks[2].run,
        Some(Command::SetDeviceAccounts {
            device: phone,
            accounts: only(&accounts[..2]),
        })
    );
    // Its own entry is not in Devices: it is *Accounts on this device*.
    assert!(device_checklist(&on_laptop, laptop, Lang::English).is_none());
    // Offline: drawn, disabled, with the reason.
    for status in [LinkStatus::Offline, LinkStatus::Connecting] {
        let offline = linked(state.clone(), laptop, status);
        assert_eq!(access(&offline, phone), Access::Offline);
        let list = device_checklist(&offline, phone, Lang::English).unwrap();
        assert!(!list.editable());
        assert_eq!(list.checks.len(), 4, "still drawn");
        assert!(list.checks.iter().all(|c| c.run.is_none()));
        assert!(list.locked.as_deref().unwrap().starts_with("Offline"));
    }
}

#[test]
fn a_scoped_device_shows_the_others_read_only() {
    let (state, accounts, phone, laptop) = server(only(&accounts_of(1)));
    // What the phone mirrors: its own accounts only (the server's projection).
    let mut mirror = app_core::scoping::scope_state(&state, &only(&accounts[..1]));
    mirror = linked(mirror, phone, LinkStatus::Online);
    assert_eq!(access(&mirror, laptop), Access::ReadOnly);
    let list = device_checklist(&mirror, laptop, Lang::English).unwrap();
    assert!(
        list.checks.is_empty(),
        "no boxes that would drop hidden accounts"
    );
    assert_eq!(list.summary, "Every account");
    assert_eq!(
        list.locked.as_deref(),
        Some(
            "Change this on the dail server or on a device that carries every account: this device \
             does not see them all."
        )
    );
    // Read-only wins over offline: there is nothing to enable later.
    let offline = linked(
        app_core::scoping::scope_state(&state, &only(&accounts[..1])),
        phone,
        LinkStatus::Offline,
    );
    assert_eq!(access(&offline, laptop), Access::ReadOnly);
    // A device the server has not named yet does not know what it carries.
    let mut unnamed = mirror.clone();
    unnamed.link.as_mut().unwrap().device = None;
    assert_eq!(access(&unnamed, laptop), Access::ReadOnly);
    assert!(own_checklist(&unnamed, Lang::English).is_none());
}

#[test]
fn accounts_on_this_device_narrow_or_widen_its_own_scope() {
    let (state, accounts, phone, laptop) = server(only(&accounts_of(2)));
    let mirror = linked(
        app_core::scoping::scope_state(&state, &only(&accounts[..2])),
        phone,
        LinkStatus::Online,
    );
    let own = own_checklist(&mirror, Lang::English).unwrap();
    assert_eq!(own.device, phone);
    assert_eq!(own.title, "Accounts on this device");
    assert_eq!(own.summary, "Chosen accounts");
    assert!(own.editable());
    // Its two accounts, ticked, and *Every account* to widen.
    assert_eq!(
        own.checks.iter().map(|c| c.checked).collect::<Vec<_>>(),
        [false, true, true]
    );
    assert_eq!(
        own.checks[0].run,
        Some(Command::SetDeviceAccounts {
            device: phone,
            accounts: AccountScope::All,
        })
    );
    assert_eq!(
        own.checks[2].run,
        Some(Command::SetDeviceAccounts {
            device: phone,
            accounts: only(&accounts[..1]),
        })
    );
    assert!(own.hint.unwrap().contains("other accounts do not show"));
    // Offline: disabled with the reason.
    let mut offline = mirror.clone();
    offline.link.as_mut().unwrap().status = LinkStatus::Offline;
    let own = own_checklist(&offline, Lang::English).unwrap();
    assert!(own.checks.iter().all(|c| c.run.is_none()));
    assert!(own.locked.is_some());
    // On a device that carries everything the hint says what unticking does.
    let laptop_view = linked(state, laptop, LinkStatus::Online);
    let own = own_checklist(&laptop_view, Lang::English).unwrap();
    assert_eq!(own.summary, "Every account");
    assert!(own.hint.unwrap().contains("stays on the server"));
}

#[test]
fn an_agents_device_has_no_checklist_of_its_own() {
    let (mut state, _, phone, _) = server(AccountScope::All);
    state.devices.get_mut(&phone).unwrap().role = DeviceRole::Agent;
    let mirror = linked(state, phone, LinkStatus::Online);
    assert!(own_checklist(&mirror, Lang::English).is_none());
}

#[test]
fn a_linked_device_says_its_accounts_live_on_the_server() {
    let (state, _, phone, _) = server(AccountScope::All);
    let mirror = linked(state, phone, LinkStatus::Online);
    assert_eq!(
        accounts_note(&mirror, Lang::English).as_deref(),
        Some("These accounts live on home.example; changes apply there.")
    );
    assert_eq!(
        accounts_note(&mirror, Lang::French).as_deref(),
        Some("Ces comptes sont sur home.example ; les modifications s’y appliquent.")
    );
}

#[test]
fn a_scoped_device_cannot_edit_rules_and_says_why() {
    let (state, accounts, phone, laptop) = server(only(&accounts_of(1)));
    let phone_view = linked(
        app_core::scoping::scope_state(&state, &only(&accounts[..1])),
        phone,
        LinkStatus::Online,
    );
    let reason = rules_locked(&phone_view, Lang::English).unwrap();
    assert!(reason.starts_with("Rules act on every account"), "{reason}");
    assert!(app_front::rules::panel(&phone_view).locked.is_some());
    let laptop_view = linked(state, laptop, LinkStatus::Online);
    assert!(rules_locked(&laptop_view, Lang::English).is_none());
    assert!(app_front::rules::panel(&laptop_view).locked.is_none());
}

#[test]
fn the_devices_list_marks_this_device_and_says_what_each_carries() {
    let (state, accounts, phone, laptop) = server(only(&accounts_of(2)));
    let on_laptop = linked(state, laptop, LinkStatus::Online);
    let rows = app_front::server::devices(&on_laptop, Lang::English, NOW, app_front::format::utc);
    let shown: Vec<_> = rows
        .iter()
        .map(|r| (r.id, r.role.as_str(), r.accounts.as_str()))
        .collect();
    assert_eq!(
        shown,
        [
            (phone, "A device of yours", "Accounts: 2 of 3 accounts"),
            (
                laptop,
                "A device of yours · this device",
                "Accounts: Every account"
            ),
        ]
    );
    let _ = accounts;
}

#[test]
fn pair_a_device_offers_every_account_or_a_subset() {
    let (state, accounts) = three_accounts();
    let mut dialog = PairDialog::default();
    let rows = dialog.account_checks(&state, Lang::English);
    assert_eq!(rows.len(), 4);
    assert!(rows.iter().all(|c| c.checked), "every account by default");
    dialog.name = "Phone".into();
    dialog.toggle(&state, Target::Account(accounts[1]));
    assert_eq!(dialog.accounts(), &only(&[accounts[0], accounts[2]]));
    let Some(Command::StartPairing {
        accounts: scope, ..
    }) = dialog.submit(&state)
    else {
        panic!("submits")
    };
    assert_eq!(scope, only(&[accounts[0], accounts[2]]));
    // Not on the form: the choice stays.
    dialog.toggle(&state, Target::All);
    assert_eq!(dialog.accounts(), &only(&[accounts[0], accounts[2]]));
    // Without accounts there is nothing to choose, and the device gets every account.
    let empty = AppState::default();
    let mut dialog = PairDialog::default();
    assert!(dialog.account_checks(&empty, Lang::English).is_empty());
    dialog.name = "Phone".into();
    let Some(Command::StartPairing {
        accounts: scope, ..
    }) = dialog.submit(&empty)
    else {
        panic!("submits")
    };
    assert_eq!(scope, AccountScope::All);
}

#[test]
fn set_device_accounts_has_a_control_on_every_front_end() {
    for &front in FrontEnd::ALL {
        assert_eq!(
            reach(CommandName::SetDeviceAccounts, front),
            Reach::Control,
            "{front:?}"
        );
    }
}
