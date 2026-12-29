//! The password a device of a dail server keeps itself (ADR 0017, Amendment 3, RES-2). After
//! *Change the password* of an account the dail server has the new one, but the device still has the
//! old one, if it keeps one: the password forms then offer [`Keep`], *Keep it on this device
//! too*. Typing the first credentials and the choice per account come with RES-5.

use app_core::{AccountId, AppState, Command, Secret};

/// Whether this device keeps a username and a password for `account`.
pub fn held(state: &AppState, account: AccountId) -> bool {
    state
        .link
        .as_ref()
        .and_then(|link| link.credentials.get(&account))
        .is_some_and(app_core::DeviceCredentials::kept)
}

/// *Keep it on this device too*: the password just sent with `set_password`, until the user
/// takes the offer or the form closes. `Debug` never shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keep {
    account: AccountId,
    /// `None` once it was sent to this device's keyring.
    password: Option<Secret>,
}

/// What a password form shows of [`Keep`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum View {
    /// The button, with its hint.
    Offer,
    /// This device tests the login.
    Testing,
    /// The new password is kept here too.
    Kept,
    /// It is not; the error in the session's language.
    Failed(String),
}

impl Keep {
    /// The offer for the password just sent for `account`.
    pub const fn new(account: AccountId, password: Secret) -> Self {
        Self {
            account,
            password: Some(password),
        }
    }

    /// What to show once the dail server accepted the password; `None` if this device keeps none
    /// for the account.
    pub fn view(&self, state: &AppState) -> Option<View> {
        let kept = state.link.as_ref()?.credentials.get(&self.account)?;
        if !kept.kept() {
            return None;
        }
        Some(if self.password.is_some() {
            View::Offer
        } else if kept.testing.is_some() {
            View::Testing
        } else {
            // Kept untested if the mail server could not be reached.
            match &kept.error {
                Some(error) if kept.refused => View::Failed(crate::i18n::message(error)),
                _ => View::Kept,
            }
        })
    }

    /// The button: `set_device_credentials` with the password, which leaves this form; the
    /// username this device keeps stays. `None` once pressed.
    pub fn command(&mut self) -> Option<Command> {
        Some(Command::SetDeviceCredentials {
            account: self.account,
            login: None,
            password: self.password.take()?,
        })
    }
}
