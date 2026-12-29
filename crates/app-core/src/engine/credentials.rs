//! The credentials a device of a dail server keeps itself (ADR 0017, Amendment 3, RES-2):
//! `set_device_credentials`, `forget_device_credentials`, and their deletion with the account.
//! The username and the password only pass through, in an effect, to this device's keyring; the
//! state remembers which accounts have an entry and for which servers it was typed.

use serde_json::json;

use super::accounts::checked_login;
use super::{Engine, invalid, not_found};
use crate::account::{Secret, SecretRef};
use crate::ctx::Ctx;
use crate::error::CoreError;
use crate::event::{Effect, PersistDelta};
use crate::ids::{AccountId, RequestId};
use crate::link::{
    ConfirmedServers, CredentialTest, DeviceCredentials, DeviceRole, LinkDevice, ServerEndpoint,
};
use crate::receipt::{CommandReceipt, EntityRef, Outcome};

impl Engine {
    /// `set_device_credentials`: one login test, whose answer decides whether they are kept.
    pub(super) fn set_device_credentials(
        &mut self,
        account: AccountId,
        login: Option<Secret>,
        password: Secret,
        confirmed: Option<ConfirmedServers>,
        ctx: &Ctx,
        receipt: CommandReceipt,
    ) -> Result<Outcome, CoreError> {
        let link = self.state.link.as_ref().ok_or(CoreError::NotLinked)?;
        let token = link
            .server
            .as_ref()
            .filter(|server| server.is_pinned())
            .and_then(|server: &ServerEndpoint| server.token.as_ref())
            .ok_or(CoreError::NotLinked)?;
        let found = self
            .state
            .accounts
            .get(&account)
            .ok_or_else(|| not_found("account", account))?;
        match link.role {
            Some(DeviceRole::User) => {}
            // The server's agent policy and approvals are its boundary.
            Some(DeviceRole::Agent) => {
                return Err(invalid("account", "an agent device keeps no passwords"));
            }
            None => {
                return Err(invalid(
                    "account",
                    "this device must have reached its dail server once first",
                ));
            }
        }
        if password.expose().is_empty() {
            return Err(invalid("password", "must not be empty"));
        }
        let login = match &login {
            Some(login) => Some(checked_login(login)?)
                .filter(|login| !login.is_empty())
                .map(Secret::new),
            None => None,
        };
        let servers = ConfirmedServers::of(found);
        // The dail server may have named others since the user looked.
        if confirmed.is_some_and(|confirmed| !confirmed.same(&servers)) {
            return Err(CoreError::ServersChanged {
                email: found.email.clone(),
            });
        }
        let attempt = RequestId::from_uuid(uuid::Uuid::from_u128(ctx.id_seed));
        let effect = Effect::StoreDeviceCredentials {
            account,
            attempt,
            email: found.email.clone(),
            login,
            password,
            imap: found.imap.clone(),
            smtp: found.smtp.clone(),
            trusted: found.trusted_certs.iter().map(|c| c.der.clone()).collect(),
            secret: SecretRef::for_device(token, account),
        };
        let secret = SecretRef::for_device(token, account);
        let Some(link) = self.state.link.as_mut() else {
            return Err(CoreError::NotLinked);
        };
        let entry = link
            .credentials
            .entry(account)
            .or_insert_with(|| DeviceCredentials {
                secret,
                confirmed: None,
                verified_ms: None,
                testing: None,
                refused: false,
                stale: false,
                error: None,
            });
        if entry.testing.is_some() {
            return Err(invalid("account", "a login test is running already"));
        }
        entry.testing = Some(CredentialTest { attempt, servers });
        entry.refused = false;
        entry.error = None;
        let mut outcome = Outcome::new(receipt.affecting(EntityRef::Link).with_data(json!({
            "account": account,
            "verification": "started",
            "undoable": false,
        })));
        // Written down before the entry exists, so that it can always be deleted.
        outcome.effects.extend(self.persist_link_device());
        Ok(outcome.with_effect(effect))
    }

    /// `forget_device_credentials`: the entry goes at once, a running test's result with it.
    pub(super) fn forget_device_credentials(
        &mut self,
        account: AccountId,
        ctx: &Ctx,
        receipt: CommandReceipt,
    ) -> Result<Outcome, CoreError> {
        let closed = self.leave_direct(Some(account), ctx);
        let link = self.state.link.as_mut().ok_or(CoreError::NotLinked)?;
        let kept = link
            .credentials
            .remove(&account)
            .ok_or_else(|| not_found("device credentials", account))?;
        let mut outcome = Outcome::new(
            receipt
                .affecting(EntityRef::Link)
                .with_data(json!({ "account": account, "undoable": false })),
        );
        outcome.effects.extend(closed);
        outcome.effects.extend(self.persist_link_device());
        Ok(outcome.with_effect(Effect::ForgetDeviceCredentials {
            account,
            secret: kept.secret,
        }))
    }

    /// `device_credentials_stored`: they are kept for the servers of the test.
    pub(super) fn ingest_credentials_stored(
        &mut self,
        account: AccountId,
        attempt: RequestId,
        verified_ms: Option<i64>,
        error: Option<String>,
        ctx: &Ctx,
        receipt: CommandReceipt,
    ) -> Outcome {
        let Some((entry, test)) = self.answered(account, attempt) else {
            return Outcome::new(receipt.with_data(json!({ "ignored": true })));
        };
        entry.confirmed = Some(test.servers);
        entry.verified_ms = verified_ms;
        entry.stale = false;
        entry.error = error;
        self.state.status.keyring_error = None;
        let mut outcome = Outcome::new(receipt.affecting(EntityRef::Link));
        outcome.effects.extend(self.persist_link_device());
        outcome.effects.extend(self.direct_tick(ctx.now_ms));
        outcome
    }

    /// `device_credentials_failed`: nothing new is kept, what was kept before stays. Without an
    /// attempt an entry could not be deleted.
    pub(super) fn ingest_credentials_failed(
        &mut self,
        account: AccountId,
        attempt: Option<RequestId>,
        error: String,
        receipt: CommandReceipt,
    ) -> Outcome {
        let Some(attempt) = attempt else {
            self.state.status.keyring_error = Some(error);
            return Outcome::new(receipt.affecting(EntityRef::Status));
        };
        let Some((entry, _)) = self.answered(account, attempt) else {
            return Outcome::new(receipt.with_data(json!({ "ignored": true })));
        };
        entry.refused = true;
        entry.error = Some(error);
        let mut outcome = Outcome::new(receipt.affecting(EntityRef::Link));
        outcome.effects.extend(self.persist_link_device());
        outcome
    }

    /// The entry whose running test is `attempt`, and that test, which is over.
    fn answered(
        &mut self,
        account: AccountId,
        attempt: RequestId,
    ) -> Option<(&mut DeviceCredentials, CredentialTest)> {
        let entry = self.state.link.as_mut()?.credentials.get_mut(&account)?;
        let test = entry.testing.take_if(|test| test.attempt == attempt)?;
        Some((entry, test))
    }

    /// Forgets the credentials of accounts that are not in the mirror any more: removed on the
    /// server, or out of this device's scope.
    pub(super) fn drop_stale_credentials(&mut self) -> Vec<Effect> {
        let accounts = &self.state.accounts;
        let Some(link) = self.state.link.as_mut() else {
            return Vec::new();
        };
        let mut closed: Vec<Effect> = Vec::new();
        link.direct.retain(|account, _| {
            let stays = accounts.contains_key(account);
            if !stays {
                closed.push(Effect::CloseConnections { account: *account });
            }
            stays
        });
        let mut effects: Vec<Effect> = Vec::new();
        link.credentials.retain(|account, kept| {
            let stays = accounts.contains_key(account);
            if !stays {
                effects.push(Effect::ForgetDeviceCredentials {
                    account: *account,
                    secret: kept.secret.clone(),
                });
            }
            stays
        });
        if !effects.is_empty() {
            effects.extend(self.persist_link_device());
        }
        effects.extend(closed);
        effects
    }

    /// Writes the device's own part of the link to its store.
    pub(super) fn persist_link_device(&self) -> Option<Effect> {
        let link = self.state.link.as_ref()?;
        Some(Effect::PersistState {
            delta: PersistDelta::LinkDevice(LinkDevice::of(link)),
        })
    }
}
