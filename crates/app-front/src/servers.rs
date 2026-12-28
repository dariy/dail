//! *Edit servers* (PAR-5): an account's IMAP and SMTP servers in a form, the wizard's server step
//! for an account that exists. The GUI, the TUI and touch draw [`Form`]; it holds the typed
//! text, says what is wrong with it, and builds the commands: `update_account` with the servers
//! that changed, then `test_account`, whose result arrives in the account's `status`.
//!
//! A server is typed as the wizard's are: `host:port`, optionally `:tls` or `:starttls`
//! (`Endpoint::parse`; without one, ports 143 and 587 mean STARTTLS).

use app_core::{AccountId, AccountStatus, AppState, Command, Endpoint};

use crate::i18n::Key;

/// The form's state: the account and the typed servers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Form {
    /// The account.
    pub account: AccountId,
    /// Its address, for the title. Untrusted only as far as the user typed it.
    pub email: String,
    /// The typed IMAP server.
    pub imap: String,
    /// The typed SMTP server.
    pub smtp: String,
    before: (Endpoint, Endpoint),
    /// The account's status when the form was submitted: the test's answer is a change of it
    /// (`test_account` does not reset it).
    sent: Option<AccountStatus>,
}

/// Where the account's login test is, after [`Form::submit`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Test {
    /// Not answered yet.
    Waiting,
    /// Both servers accepted the login.
    Verified,
    /// The test failed; the error in the session's language.
    Failed(String),
}

impl Form {
    /// The form of `account`, filled with its servers; `None` if there is no such account.
    pub fn of(state: &AppState, account: AccountId) -> Option<Self> {
        let found = state.accounts.get(&account)?;
        Some(Self {
            account,
            email: found.email.clone(),
            imap: found.imap.to_string(),
            smtp: found.smtp.to_string(),
            before: (found.imap.clone(), found.smtp.clone()),
            sent: None,
        })
    }

    /// The typed servers, or what is wrong with the first that does not parse.
    fn parsed(&self) -> Result<(Endpoint, Endpoint), String> {
        let parse = |name: &str, text: &str| {
            Endpoint::parse(text.trim()).map_err(|err| format!("{name}: {err}"))
        };
        Ok((parse("IMAP", &self.imap)?, parse("SMTP", &self.smtp)?))
    }

    /// What is wrong with the typed servers, if anything.
    pub fn problem(&self) -> Option<String> {
        self.parsed().err()
    }

    /// Whether a typed server differs from the account's.
    pub fn changed(&self) -> bool {
        self.parsed()
            .map_or(true, |(imap, smtp)| (imap, smtp) != self.before)
    }

    /// *Save and test*: `update_account` with the servers that changed (none: only the test),
    /// then `test_account`. `Err` says what is wrong with the typed text.
    pub fn submit(&mut self, state: &AppState) -> Result<Vec<Command>, String> {
        let (imap, smtp) = self.parsed()?;
        self.sent = Some(
            state
                .accounts
                .get(&self.account)
                .map(|a| a.status.clone())
                .unwrap_or_default(),
        );
        let imap = (imap != self.before.0).then_some(imap);
        let smtp = (smtp != self.before.1).then_some(smtp);
        let id = self.account;
        let mut out = Vec::new();
        if imap.is_some() || smtp.is_some() {
            out.push(Command::UpdateAccount {
                id,
                display_name: None,
                imap,
                smtp,
                login: None,
            });
        }
        out.push(Command::TestAccount { id });
        Ok(out)
    }

    /// Whether the form was submitted (its test is on screen).
    pub const fn submitted(&self) -> bool {
        self.sent.is_some()
    }

    /// Back to editing after a test (*Edit again*).
    pub fn edit(&mut self) {
        self.sent = None;
    }

    /// The login test's state after [`Form::submit`]: [`Test::Waiting`] until the account's
    /// status changes from what it was then, and for an account that is gone.
    pub fn test(&self, state: &AppState) -> Test {
        let status = state.accounts.get(&self.account).map(|a| &a.status);
        if status.is_none() || status == self.sent.as_ref() {
            return Test::Waiting;
        }
        match status {
            Some(AccountStatus::Verified { .. }) => Test::Verified,
            Some(AccountStatus::Failed { error, .. }) => Test::Failed(crate::i18n::message(error)),
            Some(AccountStatus::Unverified) | None => Test::Waiting,
        }
    }

    /// The form's title: *Edit servers*.
    pub fn title() -> &'static str {
        crate::i18n::s(Key::EditServers)
    }
}
