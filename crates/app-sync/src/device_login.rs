//! The username and password a device of a dail server keeps for an account (ADR 0017, Amendment
//! 3): one keyring entry holds both, so they cannot get out of step.

use app_core::{AccountId, Event, RequestId, Secret, hide_login};
use serde_json::{Value, json};

use crate::error::SyncError;
use crate::verify::LoginError;

/// What a device logs in with.
#[derive(Clone, PartialEq, Eq)]
pub struct DeviceLogin {
    /// The username (the email address if the user gave no other).
    pub login: String,
    /// The password.
    pub password: Secret,
}

impl std::fmt::Debug for DeviceLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Neither the username nor the password.
        f.debug_struct("DeviceLogin").finish_non_exhaustive()
    }
}

impl DeviceLogin {
    /// What the user typed: without a `login` the username of `kept` (the entry's value now), else
    /// the account's `email`.
    pub fn typed(
        login: Option<&Secret>,
        password: Secret,
        kept: Option<&Secret>,
        email: &str,
    ) -> Self {
        let login = login
            .map(|login| login.expose().to_owned())
            .or_else(|| Some(Self::from_secret(kept?)?.login))
            .unwrap_or_else(|| email.to_owned());
        Self { login, password }
    }

    /// The keyring entry's value.
    pub fn to_secret(&self) -> Result<Secret, SyncError> {
        serde_json::to_string(&json!({
            "v": 1,
            "login": self.login,
            "password": self.password.expose(),
        }))
        .map(Secret::new)
        .map_err(|err| SyncError::Keyring(err.to_string()))
    }

    /// Reads a keyring entry's value; `None` if it is not one.
    pub fn from_secret(value: &Secret) -> Option<Self> {
        let value: Value = serde_json::from_str(value.expose()).ok()?;
        Some(Self {
            login: value.get("login")?.as_str()?.to_owned(),
            password: Secret::new(value.get("password")?.as_str()?),
        })
    }

    /// `text` without the password and the username (but the account's `email`, which is no secret
    /// here).
    pub fn clean(&self, text: &str, email: &str) -> String {
        let text = text.replace(self.password.expose(), Secret::REDACTED);
        if self.login.eq_ignore_ascii_case(email) {
            text
        } else {
            hide_login(&text, &self.login)
        }
    }

    /// The event for the answer of the login test: refused keeps nothing, anything else is kept.
    /// Its text is [`DeviceLogin::clean`], whatever the mail server quoted.
    pub fn event(
        &self,
        account: AccountId,
        attempt: RequestId,
        email: &str,
        tested: Result<(), LoginError>,
    ) -> Event {
        let clean = |text: String| self.clean(&text, email);
        match tested {
            Err(err) if err.refused => Event::DeviceCredentialsFailed {
                account,
                attempt: Some(attempt),
                error: clean(err.text),
            },
            tested => Event::DeviceCredentialsStored {
                account,
                attempt,
                verified: tested.is_ok(),
                error: tested.err().map(|err| clean(err.text)),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_entry_keeps_both_and_a_new_password_keeps_the_username() {
        let first = DeviceLogin::typed(
            Some(&Secret::new("u1042")),
            Secret::new("p \"1\""),
            None,
            "me@example.org",
        );
        let entry = first.to_secret().unwrap();
        assert_eq!(DeviceLogin::from_secret(&entry), Some(first.clone()));
        let next = DeviceLogin::typed(None, Secret::new("p2"), Some(&entry), "me@example.org");
        assert_eq!(next.login, "u1042");
        assert_eq!(next.password, Secret::new("p2"));
        let plain = DeviceLogin::typed(None, Secret::new("p"), None, "me@example.org");
        assert_eq!(plain.login, "me@example.org");
        assert_eq!(DeviceLogin::from_secret(&Secret::new("not json")), None);
        assert_eq!(format!("{first:?}"), "DeviceLogin { .. }");
    }

    #[test]
    fn a_failure_text_holds_neither() {
        let login = DeviceLogin::typed(
            Some(&Secret::new("u1042")),
            Secret::new("hunter2"),
            None,
            "me@example.org",
        );
        let id = AccountId::from_uuid(uuid::Uuid::from_u128(1));
        let attempt = RequestId::from_uuid(uuid::Uuid::from_u128(2));
        for refused in [true, false] {
            let text = "no U1042/hunter2 for me@example.org".to_owned();
            let event = login.event(
                id,
                attempt,
                "me@example.org",
                Err(LoginError { refused, text }),
            );
            let text = "no <username>/<redacted> for me@example.org".to_owned();
            let expected = if refused {
                Event::DeviceCredentialsFailed {
                    account: id,
                    attempt: Some(attempt),
                    error: text,
                }
            } else {
                Event::DeviceCredentialsStored {
                    account: id,
                    attempt,
                    verified: false,
                    error: Some(text),
                }
            };
            assert_eq!(event, expected);
        }
    }
}
