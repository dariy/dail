//! *Sending addresses* (PAR-6): the addresses an account sends from, in a form. The GUI, the TUI
//! and touch draw [`Form`]: the list (the account's own address first), then one address with
//! its name and its signature of several lines. It holds the typed text, says what is wrong
//! with it, and builds the commands: `set_identity`, and for a changed address
//! `set_mailbox_identity` for the folders that used the old one, then `remove_identity`.
//!
//! The form goes back to the list once the state shows what was sent ([`Form::settle`]), so an
//! engine's refusal (a linked device that is offline) keeps the typed text on screen.

use app_core::{AccountId, AppState, Command, CoreError, Identity};

use crate::i18n::Key;

/// The form's state: the account, and the address being edited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Form {
    /// The account.
    pub account: AccountId,
    /// Its own address, for the title.
    pub email: String,
    /// The address being edited; `None` shows the list.
    pub editing: Option<Edit>,
}

/// An address being edited, as typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    /// The address. Fixed for the account's own ([`Edit::own`]).
    pub email: String,
    /// Its name; empty: the account's.
    pub name: String,
    /// Its signature, of several lines; empty: none.
    pub signature: String,
    /// What it was; `None` for a new address.
    before: Option<Identity>,
    /// Whether it is the account's own address, which can be neither changed nor removed.
    own: bool,
    /// The identity last sent, which the state may not show yet. It counts only while the typed
    /// text is still it: after a refusal the user may type another address.
    sent: Option<Identity>,
}

/// One address of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The address.
    pub email: String,
    /// Its name, or a note that it is the account's own address; plain text.
    pub detail: String,
    /// Whether it is the account's own address (no *Remove*).
    pub own: bool,
}

impl Edit {
    /// Whether it is the account's own address: only its name and signature change.
    pub const fn own(&self) -> bool {
        self.own
    }

    /// The address as the account has it, to remove; `None` for a new one.
    pub fn saved(&self) -> Option<&str> {
        self.before.as_ref().map(|before| before.email.as_str())
    }

    /// The typed identity as the engine would store it, or why it would not.
    fn typed(&self) -> Result<Identity, CoreError> {
        Identity {
            email: self.email.clone(),
            name: Some(self.name.trim().to_owned()),
            signature: Some(self.signature.trim_end().to_owned()),
        }
        .checked()
    }

    /// What it was, normalized as [`Edit::typed`] does, so that the two compare.
    fn was(&self) -> Option<Identity> {
        let before = self.before.as_ref()?;
        Self {
            email: before.email.clone(),
            name: before.name.clone().unwrap_or_default(),
            signature: before.signature.clone().unwrap_or_default(),
            before: None,
            own: self.own,
            sent: None,
        }
        .typed()
        .ok()
    }
}

/// Whether two identities are the same (an address in any case).
fn same(a: &Identity, b: &Identity) -> bool {
    a.email.eq_ignore_ascii_case(&b.email) && a.name == b.name && a.signature == b.signature
}

impl Form {
    /// The form of `account`, at its list; `None` if there is no such account.
    pub fn of(state: &AppState, account: AccountId) -> Option<Self> {
        let found = state.accounts.get(&account)?;
        Some(Self {
            account,
            email: found.email.clone(),
            editing: None,
        })
    }

    /// The addresses, the account's own first.
    pub fn rows(&self, state: &AppState) -> Vec<Row> {
        let Some(account) = state.accounts.get(&self.account) else {
            return Vec::new();
        };
        let named = |identity: Option<&Identity>| {
            crate::text::clean(identity.and_then(|i| i.name.as_deref()).unwrap_or_default())
        };
        let own = account.identity(&account.email);
        let note = crate::i18n::s(Key::TheAccountsOwnAddress);
        let name = named(own.as_ref());
        let detail = if name.is_empty() {
            note.to_owned()
        } else {
            format!("{name} · {note}")
        };
        std::iter::once(Row {
            email: account.email.clone(),
            detail,
            own: true,
        })
        .chain(
            account
                .identities
                .iter()
                .filter(|i| !i.email.eq_ignore_ascii_case(&account.email))
                .map(|i| Row {
                    email: i.email.clone(),
                    detail: named(Some(i)),
                    own: false,
                }),
        )
        .collect()
    }

    /// Edits the address `email` of the list; nothing if the account does not send from it.
    pub fn edit(&mut self, state: &AppState, email: &str) {
        let Some(account) = state.accounts.get(&self.account) else {
            return;
        };
        let Some(identity) = account.identity(email) else {
            return;
        };
        self.editing = Some(Edit {
            email: identity.email.clone(),
            name: identity.name.clone().unwrap_or_default(),
            signature: identity.signature.clone().unwrap_or_default(),
            own: identity.email.eq_ignore_ascii_case(&account.email),
            before: Some(identity),
            sent: None,
        });
    }

    /// Edits a new address.
    pub fn add(&mut self) {
        self.editing = Some(Edit {
            email: String::new(),
            name: String::new(),
            signature: String::new(),
            before: None,
            own: false,
            sent: None,
        });
    }

    /// Back to the list, dropping what was typed; `false` if the list is on screen already.
    pub fn back(&mut self) -> bool {
        self.editing.take().is_some()
    }

    /// Goes back to the list once the state shows the address that was sent. Front ends call it
    /// before they draw.
    pub fn settle(&mut self, state: &AppState) {
        let Some(edit) = &self.editing else {
            return;
        };
        let stored = state
            .accounts
            .get(&self.account)
            .and_then(|account| account.identity(&edit.email));
        if let (Some(stored), Ok(typed)) = (stored, edit.typed())
            && edit.sent.as_ref() == Some(&typed)
            && same(&stored, &typed)
        {
            self.editing = None;
        }
    }

    /// What is wrong with the typed address, if anything.
    pub fn problem(&self, state: &AppState) -> Option<String> {
        let edit = self.editing.as_ref()?;
        let typed = match edit.typed() {
            Ok(typed) => typed,
            Err(CoreError::InvalidArgument { field, .. }) if field == "signature" => {
                return Some(crate::i18n::f(
                    Key::SignatureTooLong,
                    &[
                        ("n", &edit.signature.trim_end().len().to_string()),
                        ("max", &Identity::MAX_SIGNATURE.to_string()),
                    ],
                ));
            }
            Err(_) => return Some(crate::i18n::s(Key::EnterEmail).to_owned()),
        };
        // `sales@example.org`, not `Sales <sales@example.org>`.
        if crate::compose::parse_addr(&typed.email).is_none_or(|a| a.name.is_some()) {
            return Some(crate::i18n::s(Key::EnterEmail).to_owned());
        }
        let kept = edit
            .before
            .as_ref()
            .is_some_and(|before| before.email.eq_ignore_ascii_case(&typed.email));
        // The address just sent may be in the state already.
        let taken = !kept
            && edit.sent.as_ref() != Some(&typed)
            && state
                .accounts
                .get(&self.account)
                .is_some_and(|account| account.identity(&typed.email).is_some());
        taken.then(|| crate::i18n::f(Key::AddressExists, &[("email", &typed.email)]))
    }

    /// *Save*: the commands that store the typed address. Nothing changed: none, and the list is
    /// back. `Err` says what is wrong with the typed text.
    pub fn submit(&mut self, state: &AppState) -> Result<Vec<Command>, String> {
        if let Some(problem) = self.problem(state) {
            return Err(problem);
        }
        let account = self.account;
        let Some(edit) = self.editing.as_mut() else {
            return Ok(Vec::new());
        };
        let Ok(typed) = edit.typed() else {
            return Ok(Vec::new());
        };
        if edit.was().as_ref() == Some(&typed) {
            self.editing = None;
            return Ok(Vec::new());
        }
        edit.sent = Some(typed.clone());
        // The account's own address without a name and a signature of its own is what it is
        // without an identity.
        if edit.own && typed.name.is_none() && typed.signature.is_none() {
            return Ok(vec![Command::RemoveIdentity {
                account,
                email: typed.email,
            }]);
        }
        let mut out = vec![Command::SetIdentity {
            account,
            email: typed.email.clone(),
            name: typed.name,
            signature: typed.signature,
        }];
        let old = edit
            .before
            .as_ref()
            .map(|before| &before.email)
            .filter(|old| !old.eq_ignore_ascii_case(&typed.email));
        if let Some(old) = old {
            // The folders that sent from the old address send from the new one.
            out.extend(
                state
                    .mailboxes
                    .values()
                    .filter(|m| m.account == account)
                    .filter(|m| {
                        m.identity
                            .as_deref()
                            .is_some_and(|i| i.eq_ignore_ascii_case(old))
                    })
                    .map(|m| Command::SetMailboxIdentity {
                        mailbox: m.id,
                        email: Some(typed.email.clone()),
                    }),
            );
            out.push(Command::RemoveIdentity {
                account,
                email: old.clone(),
            });
        }
        Ok(out)
    }

    /// *Remove* of the address `email` (undoable); none for the account's own.
    pub fn remove(&self, email: &str) -> Option<Command> {
        (!email.eq_ignore_ascii_case(&self.email)).then(|| Command::RemoveIdentity {
            account: self.account,
            email: email.to_owned(),
        })
    }

    /// The title of what is on screen: *Sending addresses*, *Edit address* or *Add an address*.
    pub fn title(&self) -> &'static str {
        crate::i18n::s(match &self.editing {
            None => Key::SendingAddressesTitle,
            Some(edit) if edit.before.is_some() => Key::EditAddress,
            Some(_) => Key::AddAddress,
        })
    }
}
