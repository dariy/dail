//! The username and the password a device of a dail server keeps itself (ADR 0017, Amendment 3).
//!
//! - [`place`] and [`line`] say per account where its password is: *On the server only*, *Also on
//!   this device*, *Password needed on this device*, or *Direct* while the device does the account's
//!   work (RES-5).
//! - [`Form`] is the dialog that takes them: the username, the password, and the servers they are
//!   for. A dail server could name another server after the user looked, so the form does not
//!   submit while the servers on screen are not the account's ([`Form::moved`]).
//! - After *Change the password* the dail server has the new one, but the device still has the old
//!   one, if it keeps one: the password forms then offer [`Keep`], *Keep it on this device too*
//!   (RES-2).

use app_core::{
    Account, AccountId, AppState, Command, ConfirmedServers, DeviceCredentials, DeviceRole,
    Endpoint, LinkStatus, Secret, Security,
};

use crate::i18n::{self, Key, Lang, tr};
use crate::text::clean;

/// Whether this device can keep a username and a password for `account`: a paired device of the
/// user's (an agent's keeps none).
pub fn offered(state: &AppState, account: AccountId) -> bool {
    state.accounts.contains_key(&account)
        && state.link.as_ref().is_some_and(|link| {
            link.role == Some(DeviceRole::User)
                && link
                    .server
                    .as_ref()
                    .is_some_and(|server| server.is_pinned() && server.token.is_some())
        })
}

/// What this device remembers of the credentials of `account`: those it keeps, or the last ones
/// typed.
pub fn entry(state: &AppState, account: AccountId) -> Option<&DeviceCredentials> {
    state.link.as_ref()?.credentials.get(&account)
}

/// Where the password of an account is, as this device sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// On the dail server only.
    ServerOnly,
    /// This device tests the login that was typed first.
    Testing,
    /// Also on this device.
    Device {
        /// Whether a mail server accepted the login.
        tested: bool,
    },
    /// The user chose *Also on this device*, but it has none that works.
    Needed(Need),
}

/// Why a password is needed on this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// Nothing is kept: the mail server refused what was typed, or dail stopped before it answered.
    Missing,
    /// The mail server refused what is kept.
    Refused,
    /// The dail server names other servers or certificates than those the user confirmed.
    Changed,
}

/// The place of the password of `account`; `None` where this device can keep none. An account
/// the user never chose to keep here is [`Place::ServerOnly`], never [`Place::Needed`].
pub fn place(state: &AppState, account: AccountId) -> Option<Place> {
    if !offered(state, account) {
        return None;
    }
    let found = state.accounts.get(&account)?;
    Some(match entry(state, account) {
        None => Place::ServerOnly,
        Some(kept) if !kept.kept() && kept.testing.is_some() => Place::Testing,
        Some(kept) if !kept.kept() => Place::Needed(Need::Missing),
        Some(kept) if kept.stale => Place::Needed(Need::Refused),
        Some(kept) if !kept.usable(found) => Place::Needed(Need::Changed),
        Some(kept) => Place::Device {
            tested: kept.verified_ms.is_some(),
        },
    })
}

/// Whether *Password needed on this device* holds for `account`.
pub fn needed(state: &AppState, account: AccountId) -> bool {
    matches!(place(state, account), Some(Place::Needed(_))) && direct(state, account).is_none()
}

/// Whether `account` is direct, and then whether it is returning to the dail server. One that was
/// when dail stopped is not until a dial is answered.
pub fn direct(state: &AppState, account: AccountId) -> Option<bool> {
    let link = state.link.as_ref().filter(|link| link.runs_direct())?;
    let direct = link.direct.get(&account)?;
    Some(direct.returning.is_some())
}

/// `Direct`, or `Direct · returning`.
pub fn direct_text(returning: bool, lang: Lang) -> String {
    let direct = i18n::text(lang, Key::Direct);
    if returning {
        tr(lang, Key::DirectReturning, &[("status", direct)])
    } else {
        direct.to_owned()
    }
}

/// The place of an account's password in words, for the account's row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// `On the server only`, `Also on this device`, `Direct`, `Password needed on this device`.
    pub text: String,
    /// What it means, or what went wrong; plain text.
    pub detail: Option<String>,
    /// Whether the user has something to do.
    pub needed: bool,
}

/// The [`Line`] of `account`; `None` where this device can keep no password.
pub fn line(state: &AppState, account: AccountId, lang: Lang) -> Option<Line> {
    let place = place(state, account)?;
    let word = |key| i18n::text(lang, key).to_owned();
    if let Some(returning) = direct(state, account) {
        return Some(Line {
            text: direct_text(returning, lang),
            detail: Some(word(if returning {
                Key::DirectReturningHint
            } else {
                Key::DirectHint
            })),
            needed: false,
        });
    }
    let (text, detail) = match place {
        Place::ServerOnly => (word(Key::OnServerOnly), None),
        Place::Testing => (word(Key::TestingLogin), None),
        Place::Device { tested: true } => (word(Key::AlsoOnDevice), None),
        Place::Device { tested: false } => (
            format!("{} · {}", word(Key::AlsoOnDevice), word(Key::NotTested)),
            None,
        ),
        Place::Needed(Need::Changed) => {
            (word(Key::PasswordNeededHere), Some(word(Key::NamesOthers)))
        }
        Place::Needed(Need::Missing | Need::Refused) => {
            // The error is not kept across a restart.
            let error = entry(state, account).and_then(|kept| kept.error.as_deref());
            let detail = error.map_or_else(
                || word(Key::HintPassword),
                |error| {
                    let error = clean(&i18n::message_in(lang, error));
                    tr(lang, Key::LoginFailedError, &[("error", &error)])
                },
            );
            (word(Key::PasswordNeededHere), Some(detail))
        }
    };
    Some(Line {
        text,
        detail,
        needed: matches!(place, Place::Needed(_)),
    })
}

/// The accounts that need a password on this device while the dail server is away, when it
/// matters: the link says so then.
pub fn needed_now(state: &AppState) -> Vec<AccountId> {
    let away = state
        .link
        .as_ref()
        .is_some_and(|link| link.status != LinkStatus::Online);
    state
        .accounts
        .keys()
        .copied()
        .filter(|account| away && needed(state, *account))
        .collect()
}

/// `imap.example.org:993 · TLS`.
fn server_text(server: &Endpoint) -> String {
    let security = match server.security {
        Security::Tls => "TLS",
        Security::StartTls => "STARTTLS",
    };
    clean(&format!("{}:{} · {security}", server.host, server.port))
}

/// A server the password goes to, as [`Form`] shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    /// `IMAP server` or `SMTP server`.
    pub label: &'static str,
    /// `imap.example.org:993 · TLS`.
    pub text: String,
    /// It changed since last time: `Changed; it was imap.example.net:993 · TLS`.
    pub changed: Option<String>,
}

/// A certificate the account trusts besides the usual ones, as [`Form`] lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    /// Its subject, cleaned; `(new)` added when it was not there last time.
    pub title: String,
    /// Its SHA-256 fingerprint, on two lines.
    pub lines: Vec<String>,
}

/// Where the submission of a [`Form`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sent {
    /// Being typed.
    No,
    /// Submitted; the engine has not answered.
    Submitted,
    /// The engine took it: `link.credentials` has the test, then its answer.
    Taken,
}

/// What came of a submitted [`Form`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The login test runs.
    Testing,
    /// They are kept; the text says so, and whether they were tested.
    Kept(&'static str),
    /// They are not: what went wrong, a whole sentence.
    Failed(String),
}

/// The credentials dialog of an account. Its `Debug` shows neither what was typed as the username
/// nor the password.
pub struct Form {
    /// The account.
    pub account: AccountId,
    /// Its address, for the title.
    pub email: String,
    /// The typed username. It starts as the address, or empty where this device keeps one
    /// already, which it cannot show ([`Form::keeps_login`]).
    pub login: String,
    /// The typed password. It moves into the command on [`Form::submit`].
    pub password: String,
    /// The servers on screen: what the user confirms.
    shown: ConfirmedServers,
    /// The subjects of the certificates on screen, by fingerprint.
    subjects: Vec<(String, String)>,
    /// The servers the user saw last, to tell what changed.
    before: Option<ConfirmedServers>,
    sent: Sent,
    /// The entry when it was submitted: a front end can see a state older than the answer.
    was: Option<DeviceCredentials>,
    /// Whether the state showed the login test since then.
    seen: bool,
    /// Why the engine refused the command.
    refused: Option<String>,
}

impl std::fmt::Debug for Form {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Form")
            .field("account", &self.account)
            .field("shown", &self.shown)
            .field("sent", &self.sent)
            .finish_non_exhaustive()
    }
}

/// The subjects of the certificates `account` trusts, by fingerprint.
fn subjects(account: &Account) -> Vec<(String, String)> {
    let certs = account.trusted_certs.iter();
    certs
        .map(|cert| (cert.sha256.clone(), crate::certs::title(cert)))
        .collect()
}

impl Form {
    /// The dialog of `account`; `None` where this device can keep no password.
    pub fn of(state: &AppState, account: AccountId) -> Option<Self> {
        if !offered(state, account) {
            return None;
        }
        let found = state.accounts.get(&account)?;
        Some(Self {
            account,
            email: found.email.clone(),
            login: if held(state, account) {
                String::new()
            } else {
                found.email.clone()
            },
            password: String::new(),
            shown: ConfirmedServers::of(found),
            subjects: subjects(found),
            before: entry(state, account).and_then(|kept| kept.confirmed.clone()),
            sent: Sent::No,
            was: None,
            seen: false,
            refused: None,
        })
    }

    /// The dialog's title: *Also on this device*.
    pub fn title() -> &'static str {
        i18n::s(Key::AlsoOnDevice)
    }

    /// The servers and certificates on screen, as `set_device_credentials` takes them.
    pub const fn confirmed(&self) -> &ConfirmedServers {
        &self.shown
    }

    /// The servers the password goes to: IMAP, then SMTP.
    pub fn servers(&self) -> [Server; 2] {
        let server = |label, now: &Endpoint, before: Option<&Endpoint>| Server {
            label: i18n::s(label),
            text: server_text(now),
            changed: before
                .filter(|before| *before != now)
                .map(|before| i18n::f(Key::ServerWas, &[("server", &server_text(before))])),
        };
        let before = self.before.as_ref();
        [
            server(Key::ImapServer, &self.shown.imap, before.map(|b| &b.imap)),
            server(Key::SmtpServer, &self.shown.smtp, before.map(|b| &b.smtp)),
        ]
    }

    /// The certificates the account trusts besides the usual ones, which this device then trusts
    /// for it too.
    pub fn pins(&self) -> Vec<Pin> {
        let certs = self.shown.certs.iter();
        certs
            .map(|sha256| {
                let subject = self.subjects.iter().find(|(sha, _)| sha == sha256);
                let title = subject.map(|(_, title)| title.clone()).unwrap_or_default();
                let new = self
                    .before
                    .as_ref()
                    .is_some_and(|before| !before.certs.contains(sha256));
                Pin {
                    title: if new {
                        i18n::f(Key::CertNew, &[("certificate", &title)])
                    } else {
                        title
                    },
                    lines: crate::connect::fingerprint_lines(sha256),
                }
            })
            .collect()
    }

    /// The caution above the fields: the servers or the certificates changed since the user saw
    /// them last (a certificate that is gone counts too).
    pub fn warning(&self) -> Option<&'static str> {
        let changed = self
            .before
            .as_ref()
            .is_some_and(|before| *before != self.shown);
        changed.then(|| i18n::s(Key::ServersChanged))
    }

    /// Whether the dail server named other servers or certificates since the ones on screen: the
    /// user must look at them first ([`Form::review`]).
    pub fn moved(&self, state: &AppState) -> bool {
        state
            .accounts
            .get(&self.account)
            .is_none_or(|account| ConfirmedServers::of(account) != self.shown)
    }

    /// *Show the new servers*: puts the account's servers on screen, with what changed. The
    /// password is typed again, so that a second press of the same button does not send it.
    pub fn review(&mut self, state: &AppState) {
        if let Some(account) = state.accounts.get(&self.account) {
            let now = ConfirmedServers::of(account);
            if now != self.shown {
                self.before = Some(std::mem::replace(&mut self.shown, now));
                self.subjects = subjects(account);
                self.password.clear();
            }
        }
    }

    /// Whether an empty username keeps the one stored on this device: the hint of its field.
    pub fn keeps_login(&self, state: &AppState) -> Option<&'static str> {
        held(state, self.account).then(|| i18n::s(Key::UsernameKept))
    }

    /// Why it cannot be saved, in words; an empty password says nothing.
    pub fn problem(&self, state: &AppState) -> Option<&'static str> {
        if self.moved(state) {
            Some(i18n::s(Key::ServersMoved))
        } else if self.login.trim().is_empty() && !held(state, self.account) {
            Some(i18n::s(Key::EnterUsername))
        } else {
            None
        }
    }

    /// Whether *Save and test* does something.
    pub fn ready(&self, state: &AppState) -> bool {
        self.sent == Sent::No && !self.password.is_empty() && self.problem(state).is_none()
    }

    /// Whether it takes text (it was not submitted, or the user edits it again).
    pub fn typing(&self) -> bool {
        self.sent == Sent::No
    }

    /// *Save and test*: `set_device_credentials` with what was typed; the password leaves the
    /// form. `None` unless [`Form::ready`].
    pub fn submit(&mut self, state: &AppState) -> Option<Command> {
        if !self.ready(state) {
            return None;
        }
        self.sent = Sent::Submitted;
        self.was = entry(state, self.account).cloned();
        self.seen = false;
        self.refused = None;
        let login = self.login.trim();
        Some(Command::SetDeviceCredentials {
            account: self.account,
            // Empty: the one kept here stays.
            login: (!login.is_empty()).then(|| Secret::new(login)),
            password: Secret::new(std::mem::take(&mut self.password)),
            // The engine checks them again: they can change on the way.
            servers: Some(self.shown.clone()),
        })
    }

    /// Takes the engine's answer to the command: its error in the session's language, if it
    /// refused.
    pub fn accept(&mut self, answer: Result<(), String>) {
        if self.sent == Sent::Submitted {
            self.sent = Sent::Taken;
            self.refused = answer.err();
        }
    }

    /// Follows the state: notes that the login test began. Front ends call it before they draw.
    pub fn sync(&mut self, state: &AppState) {
        self.seen |= self.sent != Sent::No
            && entry(state, self.account).is_some_and(|kept| kept.testing.is_some());
    }

    /// What came of it; `None` while it is being typed.
    pub fn outcome(&self, state: &AppState) -> Option<Outcome> {
        if self.sent == Sent::No {
            return None;
        }
        if let Some(error) = &self.refused {
            return Some(Outcome::Failed(error.clone()));
        }
        let kept = entry(state, self.account);
        Some(match kept {
            _ if self.sent == Sent::Submitted => Outcome::Testing,
            // The state from before the command.
            kept if !self.seen && kept == self.was.as_ref() => Outcome::Testing,
            Some(kept) if kept.testing.is_some() => Outcome::Testing,
            Some(kept) if kept.kept() && !kept.refused && !kept.stale => {
                Outcome::Kept(i18n::s(if kept.verified_ms.is_some() {
                    Key::DeviceLoginKept
                } else {
                    Key::DeviceLoginUntested
                }))
            }
            // Removed meanwhile, or refused.
            _ => Outcome::Failed(kept.and_then(|kept| kept.error.as_deref()).map_or_else(
                || i18n::s(Key::HintPassword).to_owned(),
                |error| i18n::f(Key::LoginFailedError, &[("error", &i18n::message(error))]),
            )),
        })
    }

    /// *Edit again* after a failure: the username stays, the password is typed again.
    pub fn edit(&mut self) {
        self.sent = Sent::No;
        self.refused = None;
    }
}

/// Whether this device keeps a username and a password for `account`.
pub fn held(state: &AppState, account: AccountId) -> bool {
    entry(state, account).is_some_and(DeviceCredentials::kept)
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
    /// The button, with its hint and the servers the password goes to, on several lines.
    Offer(String),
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
    /// for the account. It is not offered for other servers than those the user confirmed: the
    /// account then says *Password needed on this device*, and its dialog shows what changed.
    pub fn view(&self, state: &AppState) -> Option<View> {
        let kept = entry(state, self.account)?;
        if !kept.kept() {
            return None;
        }
        if self.password.is_some() {
            let confirmed = kept.confirmed.as_ref()?;
            let now = ConfirmedServers::of(state.accounts.get(&self.account)?);
            return confirmed.same(&now).then(|| {
                View::Offer(format!(
                    "{}\n{}\n{}: {}\n{}: {}",
                    i18n::s(Key::KeepOnDeviceHint),
                    i18n::s(Key::PasswordGoesTo),
                    i18n::s(Key::ImapServer),
                    server_text(&confirmed.imap),
                    i18n::s(Key::SmtpServer),
                    server_text(&confirmed.smtp),
                ))
            });
        }
        Some(if kept.testing.is_some() {
            View::Testing
        } else {
            // Kept untested if the mail server could not be reached.
            match &kept.error {
                Some(error) if kept.refused => View::Failed(i18n::message(error)),
                _ => View::Kept,
            }
        })
    }

    /// The button: `set_device_credentials` with the password, which leaves this form, for the
    /// servers on screen; the username this device keeps stays. `None` unless it is offered.
    pub fn command(&mut self, state: &AppState) -> Option<Command> {
        if !matches!(self.view(state), Some(View::Offer(_))) {
            return None;
        }
        let servers = entry(state, self.account)?.confirmed.clone();
        Some(Command::SetDeviceCredentials {
            account: self.account,
            login: None,
            password: self.password.take()?,
            servers,
        })
    }
}
