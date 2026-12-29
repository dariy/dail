//! The devices paired with a dail server (ADR 0017): `list_devices`, `start_pairing`,
//! `revoke_device`, `set_device_accounts`, the account scopes an added or removed account
//! changes, and the runtime's `device_paired`, `device_seen`, `link_identified`, `serve_failed`
//! and `serve_listening`.

use serde_json::json;

use crate::account::Secret;
use crate::ctx::Ctx;
use crate::error::CoreError;
use crate::event::Effect;
use crate::ids::{AccountId, DeviceId};
use crate::link::{AccountScope, Device, DeviceRole, PAIRING_TTL_MS, ServeInfo, pairing_code};
use crate::receipt::{CommandReceipt, EntityRef, Outcome};

use super::certificates::sha256_hex;
use super::{Engine, invalid, not_found};

/// The longest device name, in characters.
pub const MAX_DEVICE_NAME_CHARS: usize = 64;

/// The trimmed `name` of a device, or `error_002_invalid_argument`.
fn device_name(name: &str) -> Result<String, CoreError> {
    let name = name.trim();
    let count = name.chars().count();
    if count == 0 || count > MAX_DEVICE_NAME_CHARS || name.chars().any(char::is_control) {
        return Err(invalid(
            "name",
            "must be 1 to 64 characters without control characters",
        ));
    }
    Ok(name.to_owned())
}

impl Engine {
    /// `accounts` if every account it names exists, or `error_004_not_found` (`account`) for
    /// the first one that does not.
    fn known_scope(&self, accounts: AccountScope) -> Result<AccountScope, CoreError> {
        if let AccountScope::Only(ids) = &accounts
            && let Some(missing) = ids.iter().find(|id| !self.state.accounts.contains_key(*id))
        {
            return Err(not_found("account", missing));
        }
        Ok(accounts)
    }

    /// An account added by `device` (`Ctx::device`) joins that device's scope if it carries
    /// only some accounts; the effect stores the new scope. Other devices' scopes are left
    /// alone, and a device that carries every account already has it.
    pub(super) fn join_device_scope(
        &mut self,
        device: Option<DeviceId>,
        account: AccountId,
    ) -> Option<Effect> {
        let device = self.state.devices.get_mut(&device?)?;
        let AccountScope::Only(ids) = &mut device.accounts else {
            return None;
        };
        ids.insert(account);
        Some(Effect::SetDeviceAccounts {
            id: device.id,
            accounts: device.accounts.clone(),
        })
    }

    /// A removed account leaves every scope that named it, each stored again.
    pub(super) fn leave_device_scopes(&mut self, account: AccountId) -> Vec<Effect> {
        self.state
            .devices
            .values_mut()
            .filter_map(|device| {
                let AccountScope::Only(ids) = &mut device.accounts else {
                    return None;
                };
                ids.remove(&account).then(|| Effect::SetDeviceAccounts {
                    id: device.id,
                    accounts: device.accounts.clone(),
                })
            })
            .collect()
    }
}

impl Engine {
    /// `list_devices`: every paired device, in pairing order.
    pub(super) fn list_devices(&self, receipt: CommandReceipt) -> Outcome {
        let devices: Vec<&Device> = self.state.devices.values().collect();
        Outcome::new(receipt.with_data(json!({ "devices": devices })))
    }

    /// `start_pairing`: a single-use code derived from the call's seed, in the receipt only.
    /// The device it pairs gets `accounts` as its scope.
    pub(super) fn start_pairing(
        &self,
        role: DeviceRole,
        name: &str,
        accounts: AccountScope,
        ctx: &Ctx,
        receipt: CommandReceipt,
    ) -> Result<Outcome, CoreError> {
        let name = device_name(name)?;
        let accounts = self.known_scope(accounts)?;
        let code = pairing_code(ctx.id_seed);
        let expires_at_ms = ctx.now_ms.saturating_add(PAIRING_TTL_MS);
        let mut data = json!({
            "code": code,
            "role": role,
            "name": name,
            "expires_at_ms": expires_at_ms,
            "undoable": false,
        });
        if !accounts.is_all() {
            data["accounts"] = json!(accounts);
        }
        Ok(
            Outcome::new(receipt.with_data(data)).with_effect(Effect::OpenPairing {
                code: Secret::new(code),
                role,
                name,
                expires_at_ms,
                accounts,
            }),
        )
    }

    /// `revoke_device`: forgets the device; the server drops its token and connections.
    pub(super) fn revoke_device(
        &mut self,
        id: DeviceId,
        confirm: bool,
        receipt: CommandReceipt,
    ) -> Result<Outcome, CoreError> {
        if !confirm {
            return Err(CoreError::ConfirmationRequired {
                command: "revoke_device".to_owned(),
            });
        }
        let Some(device) = self.state.devices.shift_remove(&id) else {
            return Err(not_found("device", id));
        };
        let data = json!({
            "revoked": id,
            "name": device.name,
            "undoable": false,
        });
        Ok(
            Outcome::new(receipt.affecting(EntityRef::Device(id)).with_data(data))
                .with_effect(Effect::RevokeDevice { id }),
        )
    }

    /// `set_device_accounts`: the device carries `accounts` from now on; the server stores the
    /// scope with the device (`Effect::SetDeviceAccounts`). Not recorded in history: `undo`
    /// is open to agents, and an agent must not widen a device's scope by undoing.
    pub(super) fn set_device_accounts(
        &mut self,
        id: DeviceId,
        accounts: AccountScope,
        receipt: CommandReceipt,
    ) -> Result<Outcome, CoreError> {
        if !self.state.devices.contains_key(&id) {
            return Err(not_found("device", id));
        }
        let accounts = self.known_scope(accounts)?;
        let Some(device) = self.state.devices.get_mut(&id) else {
            return Err(not_found("device", id));
        };
        let previous = std::mem::replace(&mut device.accounts, accounts.clone());
        let data = json!({
            "device": id,
            "name": device.name,
            "accounts": accounts,
            "previous": previous,
            "undoable": false,
        });
        Ok(
            Outcome::new(receipt.affecting(EntityRef::Device(id)).with_data(data))
                .with_effect(Effect::SetDeviceAccounts { id, accounts }),
        )
    }

    /// `link_identified`: the server named this device in its `hello` answer; without a link
    /// it is ignored.
    pub(super) fn ingest_link_identified(
        &mut self,
        device: DeviceId,
        role: Option<DeviceRole>,
        ctx: &Ctx,
        receipt: CommandReceipt,
    ) -> Outcome {
        let mut returns = self.first_dial_answered(true, ctx);
        returns.extend(self.begin_returns(ctx.now_ms));
        match self.state.link.as_mut() {
            Some(link) => {
                link.device = Some(device);
                link.down_since_ms = None;
                link.failed_dials = 0;
                let known = role.is_none() || link.role == role;
                link.role = role.or(link.role);
                let mut outcome = Outcome::new(receipt.affecting(EntityRef::Link));
                if !known {
                    outcome.effects.extend(self.persist_link_device());
                }
                outcome.effects.extend(returns);
                outcome
            }
            None => Outcome::new(receipt.with_data(json!({ "ignored": true }))),
        }
    }

    /// `device_paired`: the device joins the list (replacing one with its ID) and the last
    /// pairing failure is resolved.
    pub(super) fn ingest_device_paired(
        &mut self,
        device: Device,
        receipt: CommandReceipt,
    ) -> Outcome {
        let id = device.id;
        self.state.devices.insert(id, device);
        self.state.status.serve_error = None;
        Outcome::new(
            receipt
                .affecting(EntityRef::Device(id))
                .affecting(EntityRef::Status),
        )
    }

    /// `device_seen`: records the device's last connection; an unknown device is ignored.
    pub(super) fn ingest_device_seen(
        &mut self,
        id: DeviceId,
        at_ms: i64,
        receipt: CommandReceipt,
    ) -> Outcome {
        match self.state.devices.get_mut(&id) {
            Some(device) => {
                device.last_seen_ms = Some(at_ms);
                Outcome::new(receipt.affecting(EntityRef::Device(id)))
            }
            None => Outcome::new(receipt.with_data(json!({ "ignored": true }))),
        }
    }

    /// `serve_failed`: the server could not open a code or revoke a device.
    pub(super) fn ingest_serve_failed(
        &mut self,
        error: String,
        receipt: CommandReceipt,
    ) -> Outcome {
        self.state.status.serve_error = Some(error);
        Outcome::new(receipt.affecting(EntityRef::Status))
    }

    /// `serve_listening`: where the server listens, for the pairing QR code; a fingerprint
    /// that is not SHA-256 hex is ignored.
    pub(super) fn ingest_serve_listening(
        &mut self,
        addresses: Vec<String>,
        advertise: Vec<String>,
        fingerprint: &str,
        receipt: CommandReceipt,
    ) -> Outcome {
        let Ok(fingerprint) = sha256_hex("fingerprint", fingerprint) else {
            return Outcome::new(receipt.with_data(json!({ "ignored": true })));
        };
        self.state.status.serve = Some(ServeInfo {
            addresses,
            advertise,
            fingerprint,
        });
        Outcome::new(receipt.affecting(EntityRef::Status))
    }
}
