//! Which accounts a device carries (ADR 0017, Amendment 1, SRV-17): the account checklists
//! every front end draws, and who may change them here.
//!
//! - [`device_checklist`]: a paired device's checklist in the *Devices* settings. It can be
//!   changed on the dail server itself and on a device that carries every account. A device with
//!   an `only` scope sees the other devices' scopes cut to its own accounts (`scope_state`), so
//!   a change from there would silently drop the accounts it does not see: there the checklist
//!   is read-only, a summary with the reason.
//! - [`own_checklist`]: *Accounts on this device* in a linked device's Accounts settings, for its
//!   own `state.link.device` entry (never cut). A device of the user may narrow its scope or
//!   widen it to *Every account*.
//! - [`checks`] and [`toggled`]: the rows of a checklist (*Every account*, then each account)
//!   and the scope a tap on one gives; *Pair a device…* uses them for its own choice
//!   ([`crate::pairing::PairDialog`]).
//! - [`accounts_note`]: on a linked device the account controls act on the server, and say so.
//! - [`rules_locked`]: rule edits need every account (ERR015 from a scoped device), so the rules
//!   screen of a scoped device says why it cannot change them.
//!
//! `set_device_accounts` is refused offline (ERR014): while the link is not online a checklist
//! is drawn disabled with [`Key::ScopeOffline`].

use std::collections::BTreeSet;

use app_core::{AccountId, AccountScope, AppState, Command, DeviceId, DeviceRole};

use crate::i18n::{self, Key, Lang, tr};
use crate::text::clean;

/// What a row of a checklist stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// *Every account*, the ones added later included.
    All,
    /// One account.
    Account(AccountId),
}

/// A row of a checklist: *Every account*, or an account.
#[derive(Debug, Clone, PartialEq)]
pub struct Check {
    /// What it stands for.
    pub target: Target,
    /// *Every account*, or the account's address (cleaned).
    pub label: String,
    /// *Also the ones added later* for *Every account*; the account's name, if it has one.
    pub detail: Option<String>,
    /// Whether it is ticked.
    pub checked: bool,
    /// What a tap runs (`set_device_accounts`); `None` while the checklist cannot be changed,
    /// and in the pairing dialog (which keeps its choice until *Pair*).
    pub run: Option<Command>,
}

/// The rows of a checklist over `scope`: *Every account* first, then each account of `state`
/// in order, ticked when the scope carries it. Without a command (see [`Check::run`]).
pub fn checks(state: &AppState, scope: &AccountScope, lang: Lang) -> Vec<Check> {
    let mut out = vec![Check {
        target: Target::All,
        label: i18n::text(lang, Key::EveryAccount).to_owned(),
        detail: Some(i18n::text(lang, Key::EveryAccountDetail).to_owned()),
        checked: scope.is_all(),
        run: None,
    }];
    out.extend(state.accounts.values().map(|account| {
        Check {
            target: Target::Account(account.id),
            label: clean(&account.email),
            detail: (!account.display_name.trim().is_empty()
                && account.display_name != account.email)
                .then(|| clean(&account.display_name)),
            checked: scope.includes(account.id),
            run: None,
        }
    }));
    out
}

/// The scope after a tap on `target` in a checklist over `scope`:
/// - *Every account* ticks to `all`, and unticks to exactly the accounts there are now;
/// - an account toggles in the list; unticking one while every account is carried keeps all
///   the others.
///
/// The result names only accounts `state` knows (the engine refuses others).
pub fn toggled(state: &AppState, scope: &AccountScope, target: Target) -> AccountScope {
    let known: BTreeSet<AccountId> = state.accounts.keys().copied().collect();
    match target {
        Target::All if scope.is_all() => AccountScope::Only(known),
        Target::All => AccountScope::All,
        Target::Account(account) => {
            let mut carried: BTreeSet<AccountId> = known
                .iter()
                .copied()
                .filter(|a| scope.includes(*a))
                .collect();
            if !carried.remove(&account) && known.contains(&account) {
                carried.insert(account);
            }
            AccountScope::Only(carried)
        }
    }
}

/// `Every account`, `2 of 5 accounts`, or `Chosen accounts` where this front end does not see
/// every account (the count would be wrong).
pub fn summary(state: &AppState, scope: &AccountScope, lang: Lang) -> String {
    match scope {
        AccountScope::All => i18n::text(lang, Key::EveryAccount).to_owned(),
        AccountScope::Only(ids) if sees_every_account(state) => {
            let carried = ids
                .iter()
                .filter(|id| state.accounts.contains_key(*id))
                .count();
            tr(
                lang,
                Key::ScopeCount,
                &[
                    ("n", &carried.to_string()),
                    ("total", &state.accounts.len().to_string()),
                ],
            )
        }
        AccountScope::Only(_) => i18n::text(lang, Key::ScopeChosen).to_owned(),
    }
}

/// This device's ID on its dail server (`state.link.device`); `None` on the server itself, on
/// a profile without a link, and before the server named it.
pub fn this_device(state: &AppState) -> Option<DeviceId> {
    state.link.as_ref().and_then(|link| link.device)
}

/// Whether this front end sees every account of the server: it runs on the server (or on a
/// profile without a link), or on a device whose own scope is `all`. A linked device the server
/// has not named yet does not know, and counts as not seeing them all.
pub fn sees_every_account(state: &AppState) -> bool {
    if state.link.is_none() {
        return true;
    }
    this_device(state)
        .and_then(|id| state.devices.get(&id))
        .is_some_and(|device| device.accounts.is_all())
}

/// Whether this is a linked device with an `only` scope (known from the server's answer).
pub fn is_scoped(state: &AppState) -> bool {
    this_device(state)
        .and_then(|id| state.devices.get(&id))
        .is_some_and(|device| !device.accounts.is_all())
}

/// Whether the accounts of devices can be changed here, and if not, why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// The checklist can be changed.
    Edit,
    /// This device is not connected to its server (`set_device_accounts` is refused offline).
    Offline,
    /// This device does not see every account: the checklist would drop the others.
    ReadOnly,
}

/// Whether device `device`'s accounts can be changed here: on the server always; on a linked
/// device only while online, its own entry always, the others' only when it carries every
/// account.
pub fn access(state: &AppState, device: DeviceId) -> Access {
    let Some(link) = state.link.as_ref() else {
        return Access::Edit;
    };
    if link.device != Some(device) && !sees_every_account(state) {
        Access::ReadOnly
    } else if !link.is_online() {
        Access::Offline
    } else {
        Access::Edit
    }
}

/// A device's account checklist, as the settings draw it.
#[derive(Debug, Clone, PartialEq)]
pub struct Checklist {
    /// The device.
    pub device: DeviceId,
    /// `Accounts on Phone`, or `Accounts on this device`.
    pub title: String,
    /// The scope in words ([`summary`]).
    pub summary: String,
    /// The rows; empty when read-only (the scope as this device sees it is cut).
    pub checks: Vec<Check>,
    /// A line about what a change does.
    pub hint: Option<String>,
    /// Why the checklist cannot be changed (drawn disabled, or as the summary only); `None`
    /// when it can.
    pub locked: Option<String>,
}

impl Checklist {
    /// Whether a tap on a row runs something.
    pub const fn editable(&self) -> bool {
        self.locked.is_none()
    }
}

fn checklist(state: &AppState, id: DeviceId, title: String, lang: Lang) -> Option<Checklist> {
    let device = state.devices.get(&id)?;
    let scope = &device.accounts;
    let access = access(state, id);
    let checks = match access {
        Access::ReadOnly => Vec::new(),
        Access::Edit | Access::Offline => checks(state, scope, lang)
            .into_iter()
            .map(|check| Check {
                run: (access == Access::Edit).then(|| Command::SetDeviceAccounts {
                    device: id,
                    accounts: toggled(state, scope, check.target),
                }),
                ..check
            })
            .collect(),
    };
    let locked = match access {
        Access::Edit => None,
        Access::Offline => Some(i18n::text(lang, Key::ScopeOffline).to_owned()),
        Access::ReadOnly => Some(i18n::text(lang, Key::ScopeReadOnly).to_owned()),
    };
    Some(Checklist {
        device: id,
        title,
        summary: summary(state, scope, lang),
        checks,
        hint: None,
        locked,
    })
}

/// The checklist of paired device `id` in the *Devices* settings; `None` if it is unknown or is
/// this device (its own is [`own_checklist`], in the Accounts settings). Read-only on a device
/// that does not carry every account.
pub fn device_checklist(state: &AppState, id: DeviceId, lang: Lang) -> Option<Checklist> {
    if this_device(state) == Some(id) {
        return None;
    }
    let name = clean(&state.devices.get(&id)?.name);
    checklist(
        state,
        id,
        tr(lang, Key::AccountsOnName, &[("name", &name)]),
        lang,
    )
}

/// *Accounts on this device*: the checklist of this linked device's own entry; `None` without
/// a link, before the server named this device, and on an agent's device (only a device of the
/// user may change scopes).
pub fn own_checklist(state: &AppState, lang: Lang) -> Option<Checklist> {
    let id = this_device(state)?;
    if state.devices.get(&id)?.role != DeviceRole::User {
        return None;
    }
    let mut out = checklist(
        state,
        id,
        i18n::text(lang, Key::AccountsOnThisDevice).to_owned(),
        lang,
    )?;
    out.hint = Some(
        i18n::text(
            lang,
            if is_scoped(state) {
                Key::ScopeOwnScopedHint
            } else {
                Key::ScopeOwnHint
            },
        )
        .to_owned(),
    );
    Some(out)
}

/// On a linked device, the line above its account controls: they act on the server (`These
/// accounts live on host; changes apply there.`). `None` without a link.
pub fn accounts_note(state: &AppState, lang: Lang) -> Option<String> {
    let link = state.link.as_ref()?;
    let server = link.server.as_ref().map_or_else(
        || i18n::text(lang, Key::DailServer).to_owned(),
        |server| clean(&server.host),
    );
    Some(tr(lang, Key::AccountsOnServer, &[("server", &server)]))
}

/// Why rules cannot be edited here: on a device with an `only` scope the server refuses rule
/// edits (they act on every account, ERR015). `None` where they can.
pub fn rules_locked(state: &AppState, lang: Lang) -> Option<String> {
    is_scoped(state).then(|| i18n::text(lang, Key::RulesNeedEveryAccount).to_owned())
}
