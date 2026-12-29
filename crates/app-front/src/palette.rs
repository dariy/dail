//! The command palette's logic, shared by the GUI and the TUI: fuzzy search over the available
//! commands of the registry, the mailboxes and recent threads, then second-step pickers for the
//! arguments a command needs.
//!
//! Entries come from `Command::specs()`; [`flow`] says how each command gets its arguments.
//! It is an exhaustive `match` over [`CommandName`], so a new command does not compile until the
//! palette knows how to build it (the "appears in the palette" parity of `ARCHITECTURE.md
//! §4.5`). [`Palette`] is the state of an open palette without any drawing: the query, the
//! cursor and the current step.

use crate::i18n::Key;
use std::fmt;
use std::sync::Arc;

use app_core::{
    AccountId, AppState, ApprovalId, Category, Command, CommandName, DraftId, MailboxId, MessageId,
    OpId, Pane, RuleId, SettingKey, ThreadId, ThreadSummary, listing,
};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

use crate::format;
use crate::mailbox::mailbox_name;

/// How many recent threads the palette offers.
const RECENT_THREADS: usize = 20;

/// Mailbox roles for the `g <letter>` bindings of `open_mailbox`.
pub const GO_TO: &[(char, app_core::MailboxRole)] = &[
    ('i', app_core::MailboxRole::Inbox),
    ('s', app_core::MailboxRole::Sent),
    ('d', app_core::MailboxRole::Drafts),
    ('a', app_core::MailboxRole::Archive),
    ('t', app_core::MailboxRole::Trash),
];

/// A value picked in a second step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// A mailbox.
    Mailbox(MailboxId),
    /// A thread.
    Thread(ThreadId),
    /// A draft.
    Draft(DraftId),
    /// An account.
    Account(AccountId),
    /// A pending op.
    Op(OpId),
    /// An agent's send request.
    Approval(ApprovalId),
    /// A setting.
    Setting(SettingKey),
    /// A pane.
    Pane(Pane),
    /// A value of the `language` setting.
    Language(u64),
    /// A position in a list (e.g. an attachment).
    Index(u32),
    /// A sorting rule.
    Rule(RuleId),
    /// Typed text.
    Text(String),
    /// Confirmation of a destructive step.
    Yes,
}

/// What a second step offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AskKind {
    /// Mailboxes, of one account if given.
    Mailboxes(Option<AccountId>),
    /// Recent threads.
    Threads,
    /// Drafts; only scheduled ones with `scheduled`.
    Drafts {
        /// Only drafts whose send is scheduled.
        scheduled: bool,
    },
    /// Accounts.
    Accounts,
    /// Pending ops.
    Ops,
    /// Agents' send requests.
    Approvals,
    /// Settings.
    Settings,
    /// The choices of the `language` setting, by name.
    Languages,
    /// Panes that can have the focus.
    Panes,
    /// A draft's attachments.
    Attachments(DraftId),
    /// The sorting rules.
    Rules,
    /// Fixed options, each a title and a detail; the answer is [`Choice::Index`].
    Options(Vec<(String, String)>),
    /// Free text; the hint is shown in the input.
    Text(String),
    /// Yes / no.
    Confirm(String),
}

type Next = Box<dyn Fn(&AppState, Choice) -> Flow + Send + Sync>;

/// A second step: what to ask and what to do with the answer.
pub struct Ask {
    /// Shown above the choices.
    pub prompt: String,
    /// What to offer.
    pub kind: AskKind,
    /// The files the path of a [`AskKind::Text`] step stands for: a front end with the
    /// system's pickers (touch, PAR-4) opens them instead of asking for a path.
    pub files: Option<Files>,
    next: Next,
}

/// What a path step is for, so that a front end can pick the files instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Files {
    /// Files to attach to this draft (`attach_file`).
    Attach(DraftId),
    /// This message's attachments, to save (`save_attachments`).
    Save(MessageId),
}

impl Ask {
    /// Continues the flow with `choice`.
    pub fn answer(&self, state: &AppState, choice: Choice) -> Flow {
        (self.next)(state, choice)
    }
}

impl fmt::Debug for Ask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ask")
            .field("prompt", &self.prompt)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

/// What choosing a command in the palette leads to.
#[derive(Debug)]
pub enum Flow {
    /// Submit this command.
    Run(Command),
    /// Ask for an argument first.
    Ask(Ask),
    /// Open the account wizard (adding an account needs a password form).
    Wizard,
    /// Open the password form for this account (`set_password`; a password is never typed
    /// into the palette).
    Password(app_core::AccountId),
    /// Open the *Edit servers* form of this account (`crate::servers`, PAR-5): the account's
    /// *Edit servers…* action leads here, the palette's `update_account` does not.
    Servers(app_core::AccountId),
    /// Open the *Sending addresses* form of this account (`crate::identities`, PAR-6): the
    /// account's *Sending addresses…* action leads here, the palette's `set_identity` asks for
    /// an address and a one-line signature.
    Addresses(app_core::AccountId),
    /// Open the credentials dialog of this account (`crate::device_login::Form`, RES-5): the
    /// account's *Also on this device…* action and `set_device_credentials` lead here.
    DeviceLogin(app_core::AccountId),
    /// Not offered in the palette.
    Hidden,
}

fn ask(
    prompt: impl Into<String>,
    kind: AskKind,
    next: impl Fn(&AppState, Choice) -> Flow + Send + Sync + 'static,
) -> Flow {
    Flow::Ask(Ask {
        prompt: prompt.into(),
        kind,
        files: None,
        next: Box::new(next),
    })
}

/// `flow` (a path step) marked as standing for `files`.
fn for_files(flow: Flow, files: Files) -> Flow {
    match flow {
        Flow::Ask(step) => Flow::Ask(Ask {
            files: Some(files),
            ..step
        }),
        flow => flow,
    }
}

/// The threads a triage command acts on: the checked ones, else the selection, else the open
/// thread.
pub fn targets(state: &AppState) -> Vec<ThreadId> {
    if !state.view.checked.is_empty() {
        state.view.checked.clone()
    } else if state.view.selected.is_empty() {
        state.view.thread.into_iter().collect()
    } else {
        state.view.selected.clone()
    }
}

/// The newest message of a thread that is not a draft (see `AppState::newest_message`).
pub fn newest_message(state: &AppState, thread: ThreadId) -> Option<MessageId> {
    state.newest_message(thread)
}

/// The sender of the open thread's newest message.
pub fn open_sender(state: &AppState) -> Option<String> {
    let message = newest_message(state, state.view.thread?)?;
    let from = state.messages.get(&message)?.from.first()?;
    Some(from.email.clone())
}

/// The account new mail is written from: the open mailbox's, else the first.
pub fn current_account(state: &AppState) -> Option<AccountId> {
    state
        .view
        .mailbox
        .and_then(|m| state.mailboxes.get(&m))
        .map(|m| m.account)
        .or_else(|| state.accounts.keys().next().copied())
}

/// Runs `make(threads)` on the targets, or asks for a thread first.
fn on_threads(state: &AppState, make: fn(Vec<ThreadId>) -> Command) -> Flow {
    let ids = targets(state);
    if ids.is_empty() {
        ask(
            crate::i18n::s(Key::WhichConversation),
            AskKind::Threads,
            move |_, choice| match choice {
                Choice::Thread(id) => Flow::Run(make(vec![id])),
                _ => Flow::Hidden,
            },
        )
    } else {
        Flow::Run(make(ids))
    }
}

/// Runs `make(message)` on the open thread's newest message, or asks for a thread first.
fn on_message(state: &AppState, make: fn(MessageId) -> Command) -> Flow {
    if let Some(message) = state.view.thread.and_then(|t| newest_message(state, t)) {
        return Flow::Run(make(message));
    }
    ask(
        crate::i18n::s(Key::WhichConversation),
        AskKind::Threads,
        move |state, choice| match choice {
            Choice::Thread(id) => {
                newest_message(state, id).map_or(Flow::Hidden, |m| Flow::Run(make(m)))
            }
            _ => Flow::Hidden,
        },
    )
}

/// The newest draft message of a thread (a message with `AppState::is_draft`).
fn newest_draft(state: &AppState, thread: ThreadId) -> Option<MessageId> {
    state
        .threads
        .get(&thread)?
        .messages
        .iter()
        .rev()
        .find(|id| state.messages.get(*id).is_some_and(|m| state.is_draft(m)))
        .copied()
}

/// `edit_draft` on the open thread's newest draft, or on one of a chosen thread.
fn on_thread_draft(state: &AppState) -> Flow {
    let edit = |message| Flow::Run(Command::EditDraft { message });
    if let Some(message) = state.view.thread.and_then(|t| newest_draft(state, t)) {
        return edit(message);
    }
    ask(
        crate::i18n::s(Key::WhichConversation),
        AskKind::Threads,
        move |state, choice| match choice {
            Choice::Thread(id) => newest_draft(state, id).map_or(Flow::Hidden, edit),
            _ => Flow::Hidden,
        },
    )
}

/// Runs `make(draft)` on the composer's draft, or asks for one.
fn on_draft(state: &AppState, scheduled: bool, make: fn(DraftId) -> Command) -> Flow {
    if let Some(id) = state.view.composer
        && !scheduled
    {
        return Flow::Run(make(id));
    }
    ask(
        crate::i18n::s(Key::WhichDraft),
        AskKind::Drafts { scheduled },
        move |_, choice| match choice {
            Choice::Draft(id) => Flow::Run(make(id)),
            _ => Flow::Hidden,
        },
    )
}

fn pick_mailbox(
    prompt: &str,
    account: Option<AccountId>,
    make: impl Fn(MailboxId) -> Command + Send + Sync + 'static,
) -> Flow {
    ask(
        prompt,
        AskKind::Mailboxes(account),
        move |_, choice| match choice {
            Choice::Mailbox(id) => Flow::Run(make(id)),
            _ => Flow::Hidden,
        },
    )
}

/// The step that picks a certificate offered to `account` (every account's if `None`) and trusts
/// it. Its options show subject, issuer, dates and fingerprint: choosing one is the confirmation.
#[must_use]
pub fn trust_certificate(state: &AppState, account: Option<AccountId>) -> Flow {
    let mut certs = crate::certs::all_offers(state);
    certs.retain(|(id, _, _)| account.is_none_or(|a| a == *id));
    pick_cert(
        crate::i18n::s(Key::TrustWhichCertificate),
        certs,
        |account, sha256| Command::TrustCertificate { account, sha256 },
    )
}

/// The step that picks a certificate `account` trusts (any account's if `None`) and forgets it.
#[must_use]
pub fn forget_certificate(state: &AppState, account: Option<AccountId>) -> Flow {
    let mut certs = crate::certs::all_trusted(state);
    certs.retain(|(id, _, _)| account.is_none_or(|a| a == *id));
    pick_cert(
        crate::i18n::s(Key::ForgetWhichCertificate),
        certs,
        |account, sha256| Command::ForgetCertificate { account, sha256 },
    )
}

/// A step that picks one of `certs` (with their accounts) and runs `make` on it.
fn pick_cert(
    prompt: &str,
    certs: Vec<(AccountId, String, &app_core::TrustedCert)>,
    make: fn(AccountId, String) -> Command,
) -> Flow {
    let lang = crate::i18n::current();
    let options = certs
        .iter()
        .map(|(_, email, cert)| {
            let subject = crate::certs::title(cert);
            (
                crate::i18n::tr(
                    lang,
                    Key::CertForAccount,
                    &[("subject", &subject), ("email", email)],
                ),
                crate::certs::detail(cert, lang).replace('\n', " · "),
            )
        })
        .collect();
    let picks: Vec<(AccountId, String)> = certs
        .into_iter()
        .map(|(account, _, cert)| (account, cert.sha256.clone()))
        .collect();
    ask(
        prompt,
        AskKind::Options(options),
        move |_, choice| match choice {
            Choice::Index(i) => picks
                .get(i as usize)
                .map_or(Flow::Hidden, |(account, sha)| {
                    Flow::Run(make(*account, sha.clone()))
                }),
            _ => Flow::Hidden,
        },
    )
}

fn pick_account(make: impl Fn(&AppState, AccountId) -> Flow + Send + Sync + 'static) -> Flow {
    ask(
        crate::i18n::s(Key::WhichAccount),
        AskKind::Accounts,
        move |state, choice| match choice {
            Choice::Account(id) => make(state, id),
            _ => Flow::Hidden,
        },
    )
}

/// The step that asks for `key`'s new value: `set_setting` past its "which setting" step.
#[must_use]
pub fn set_setting(state: &AppState, key: SettingKey) -> Flow {
    if key == SettingKey::Language {
        return ask(
            crate::i18n::s(Key::LanguageSetting),
            AskKind::Languages,
            move |_, choice| match choice {
                Choice::Language(value) => Flow::Run(Command::SetSetting {
                    key,
                    value: value.into(),
                }),
                _ => Flow::Hidden,
            },
        );
    }
    let current = key.get(&state.settings);
    let choices = setting_choices(key);
    if !choices.is_empty() {
        let now = crate::i18n::s(Key::Current);
        let picks = choices
            .into_iter()
            .map(|(value, title)| {
                let detail = if value == current { now } else { "" };
                (title.to_owned(), detail.to_owned(), value)
            })
            .collect();
        return pick(
            &crate::i18n::f(Key::NewValueFor, &[("key", key.as_str())]),
            picks,
            move |value| Command::SetSetting {
                key,
                value: value.into(),
            },
        );
    }
    let allowed = key.allowed();
    ask(
        crate::i18n::f(Key::NewValueFor, &[("key", key.as_str())]),
        AskKind::Text(crate::i18n::f(
            Key::NowXX,
            &[("allowed", &allowed), ("current", &current.to_string())],
        )),
        move |_, choice| match choice {
            Choice::Text(text) => text.trim().parse::<u64>().map_or(Flow::Hidden, |value| {
                Flow::Run(Command::SetSetting {
                    key,
                    value: value.into(),
                })
            }),
            _ => Flow::Hidden,
        },
    )
}

/// The values of a setting that is a closed set, each with its label; empty for a number.
#[must_use]
pub fn setting_choices(key: SettingKey) -> Vec<(u64, &'static str)> {
    use crate::i18n::s;
    match key {
        SettingKey::Theme => vec![(0, s(Key::System)), (1, s(Key::Light)), (2, s(Key::Dark))],
        SettingKey::ListDensity => vec![
            (0, s(Key::CozyX)),
            (1, s(Key::CompactX)),
            (2, s(Key::Preview)),
        ],
        SettingKey::Notifications => vec![(0, s(Key::Off)), (1, s(Key::On))],
        SettingKey::TuiColors => vec![
            (0, s(Key::TheTerminalsOwnColours)),
            (1, s(Key::TheThemesColours)),
        ],
        SettingKey::BackgroundSync => vec![
            (0, s(Key::OnlyWhileOpen)),
            (1, s(Key::Periodic)),
            (2, s(Key::Push)),
        ],
        SettingKey::AfterTriage => vec![
            (0, s(Key::NextConversationX)),
            (1, s(Key::PreviousConversationX)),
            (2, s(Key::BackToTheList)),
        ],
        SettingKey::UndoSendMs
        | SettingKey::PollSecs
        | SettingKey::InitialWindow
        | SettingKey::HistoryCap
        | SettingKey::TextScale
        | SettingKey::BackgroundIntervalMins
        | SettingKey::MarkReadAfterMs
        | SettingKey::StaleSecs
        | SettingKey::FullSyncSecs
        | SettingKey::Language => Vec::new(),
    }
}

/// The confirmation step of `remove_account` for `id` (the settings' *Remove* starts here).
pub fn remove_account(state: &AppState, id: AccountId) -> Flow {
    let email = state
        .accounts
        .get(&id)
        .map(|a| a.email.clone())
        .unwrap_or_default();
    ask(
        crate::i18n::s(Key::RemoveThisAccountThisCannotBeUndone),
        AskKind::Confirm(crate::i18n::f(
            Key::RemoveAndItsPassword,
            &[("email", &email)],
        )),
        move |_, choice| match choice {
            Choice::Yes => Flow::Run(Command::RemoveAccount { id, confirm: true }),
            _ => Flow::Hidden,
        },
    )
}

/// *Remove from this device…* of account `id` (RES-2): a confirmation, then
/// `forget_device_credentials`.
pub fn forget_credentials(state: &AppState, id: AccountId) -> Flow {
    let email = state
        .accounts
        .get(&id)
        .map(|a| a.email.clone())
        .unwrap_or_default();
    ask(
        crate::i18n::s(Key::RemoveFromDeviceQuestion),
        AskKind::Confirm(crate::i18n::f(Key::RemovePasswordOf, &[("email", &email)])),
        move |_, choice| match choice {
            Choice::Yes => Flow::Run(Command::ForgetDeviceCredentials { account: id }),
            _ => Flow::Hidden,
        },
    )
}

/// `forget_device_credentials`: one of the accounts this device keeps a password for.
fn forget_which_credentials(state: &AppState) -> Flow {
    let picks = state
        .accounts
        .values()
        .filter(|a| crate::device_login::held(state, a.id))
        .map(|a| (a.email.clone(), String::new(), a.id))
        .collect();
    pick(
        crate::i18n::s(Key::RemoveFromDeviceQuestion),
        picks,
        |account| Command::ForgetDeviceCredentials { account },
    )
}

/// `start_pairing`: which kind of device, then its name. The GUI and the TUI show the receipt
/// (the code and its QR code) in their pairing dialog (`crate::pairing::PairDialog::submitted`).
pub fn start_pairing() -> Flow {
    let roles = [app_core::DeviceRole::User, app_core::DeviceRole::Agent];
    options(
        crate::i18n::s(Key::PairWhichKindOfDevice),
        roles.iter().map(|role| role_labels(*role)).collect(),
        move |_, i| {
            let Some(role) = roles.get(i).copied() else {
                return Flow::Hidden;
            };
            text(
                crate::i18n::s(Key::DeviceNameQuestion),
                crate::i18n::s(Key::DeviceNameHint),
                move |name| Command::StartPairing {
                    role,
                    name,
                    accounts: app_core::AccountScope::All,
                },
            )
        },
    )
}

/// A device role's title and detail.
fn role_labels(role: app_core::DeviceRole) -> (String, String) {
    let (title, detail) = match role {
        app_core::DeviceRole::User => (Key::DeviceOfYours, Key::DeviceOfYoursDetail),
        app_core::DeviceRole::Agent => (Key::AnAgent, Key::AnAgentDetail),
    };
    (
        crate::i18n::s(title).to_owned(),
        crate::i18n::s(detail).to_owned(),
    )
}

/// `revoke_device`: which device, then the confirmation.
fn revoke_device(state: &AppState) -> Flow {
    let devices: Vec<app_core::DeviceId> = state.devices.keys().copied().collect();
    let items = state
        .devices
        .values()
        .map(|d| (d.name.clone(), role_labels(d.role).0))
        .collect();
    options(
        crate::i18n::s(Key::RevokeWhichDevice),
        items,
        move |state, i| {
            devices
                .get(i)
                .map_or(Flow::Hidden, |id| revoke_this_device(state, *id))
        },
    )
}

/// `set_device_accounts`: which device, then *Every account* or one account to add to or
/// remove from its scope (one change per run; SRV-17 draws a checklist).
fn device_accounts(state: &AppState) -> Flow {
    let devices: Vec<(app_core::DeviceId, String)> = state
        .devices
        .values()
        .map(|d| (d.id, d.name.clone()))
        .collect();
    let items = state
        .devices
        .values()
        .map(|d| (d.name.clone(), role_labels(d.role).0))
        .collect();
    options(
        crate::i18n::s(Key::AccountsOfWhichDevice),
        items,
        move |state, i| {
            let Some((id, name)) = devices.get(i).cloned() else {
                return Flow::Hidden;
            };
            device_accounts_of(state, id, &name)
        },
    )
}

/// The second step of `set_device_accounts` for device `id`: *Every account*, then each
/// account of the server, marked as carried or not; choosing one toggles it.
pub fn device_accounts_of(state: &AppState, id: app_core::DeviceId, name: &str) -> Flow {
    use app_core::AccountScope;
    let scope = state
        .devices
        .get(&id)
        .map(|d| d.accounts.clone())
        .unwrap_or_default();
    let accounts: Vec<AccountId> = state.accounts.keys().copied().collect();
    let mut items = vec![(
        crate::i18n::s(Key::EveryAccount).to_owned(),
        crate::i18n::s(Key::EveryAccountDetail).to_owned(),
    )];
    items.extend(state.accounts.values().map(|account| {
        let detail = if scope.includes(account.id) {
            Key::OnThisDeviceChooseToRemove
        } else {
            Key::NotOnThisDeviceChooseToAdd
        };
        (account.email.clone(), crate::i18n::s(detail).to_owned())
    }));
    options(
        &crate::i18n::f(Key::AccountsOnName, &[("name", name)]),
        items,
        move |_, i| {
            let accounts = match i.checked_sub(1) {
                None => AccountScope::All,
                Some(at) => {
                    let Some(account) = accounts.get(at).copied() else {
                        return Flow::Hidden;
                    };
                    let mut carried: std::collections::BTreeSet<AccountId> = accounts
                        .iter()
                        .copied()
                        .filter(|a| scope.includes(*a))
                        .collect();
                    if !carried.remove(&account) {
                        carried.insert(account);
                    }
                    AccountScope::Only(carried)
                }
            };
            Flow::Run(Command::SetDeviceAccounts {
                device: id,
                accounts,
            })
        },
    )
}

/// The confirmation step of `revoke_device` for device `id` (the *Devices* settings' *Revoke…*
/// starts here). It warns that a lost device keeps the passwords typed on it (RES-5); an agent's
/// device has none.
pub fn revoke_this_device(state: &AppState, id: app_core::DeviceId) -> Flow {
    let device = state.devices.get(&id);
    let name = device.map(|d| d.name.clone()).unwrap_or_default();
    let mut prompt = crate::i18n::s(Key::RevokeThisDevice).to_owned();
    if device.is_none_or(|d| d.role == app_core::DeviceRole::User) {
        prompt = format!("{prompt} {}", crate::i18n::s(Key::RevokedKeepsPasswords));
    }
    ask(
        prompt,
        AskKind::Confirm(crate::i18n::f(Key::RevokeName, &[("name", &name)])),
        move |_, choice| match choice {
            Choice::Yes => Flow::Run(Command::RevokeDevice { id, confirm: true }),
            _ => Flow::Hidden,
        },
    )
}

/// `host:port` as `connect_server` takes it (`[::1]:7443` for an IPv6 address).
fn host_port(text: &str) -> Option<(String, u16)> {
    let (host, port) = text.trim().rsplit_once(':')?;
    let port = port.parse::<u16>().ok().filter(|port| *port != 0)?;
    (!host.is_empty()).then(|| (host.to_owned(), port))
}

/// `connect_server`: the server's `host:port`.
fn connect_server() -> Flow {
    ask(
        crate::i18n::s(Key::WhichDailServer),
        AskKind::Text(crate::i18n::s(Key::ServerHostPortHint).into()),
        |_, choice| match choice {
            Choice::Text(text) => host_port(&text).map_or(Flow::Hidden, |(host, port)| {
                Flow::Run(Command::ConnectServer { host, port })
            }),
            _ => Flow::Hidden,
        },
    )
}

/// `trust_server`: the fingerprint the server offered, to compare, then the pairing code.
fn trust_server(state: &AppState) -> Flow {
    let Some(fingerprint) = state
        .link
        .as_ref()
        .and_then(|link| link.server.as_ref())
        .and_then(|server| server.offered.clone())
    else {
        return Flow::Hidden;
    };
    ask(
        crate::i18n::s(Key::DoesTheServerShowThisFingerprint),
        AskKind::Confirm(crate::i18n::f(
            Key::TrustFingerprint,
            &[("fingerprint", &fingerprint)],
        )),
        move |_, choice| match choice {
            Choice::Yes => {
                let fingerprint = fingerprint.clone();
                text(
                    crate::i18n::s(Key::PairingCodeQuestion),
                    "ABCD2345",
                    move |code| Command::TrustServer {
                        fingerprint: fingerprint.clone(),
                        code: app_core::Secret::new(code),
                    },
                )
            }
            _ => Flow::Hidden,
        },
    )
}

/// `disconnect_server`: the confirmation (the link's *Disconnect…* starts here).
pub fn disconnect_server(state: &AppState) -> Flow {
    let server = state
        .link
        .as_ref()
        .and_then(|link| link.server.as_ref())
        .map(|s| format!("{}:{}", s.host, s.port))
        .unwrap_or_default();
    ask(
        crate::i18n::s(Key::DisconnectFromTheServer),
        AskKind::Confirm(crate::i18n::f(Key::DisconnectFrom, &[("server", &server)])),
        |_, choice| match choice {
            Choice::Yes => Flow::Run(Command::DisconnectServer { confirm: true }),
            _ => Flow::Hidden,
        },
    )
}

/// `dismiss_offline_rejection`: which refused change.
fn dismiss_offline_rejection(state: &AppState) -> Flow {
    let rejected = state
        .link
        .as_ref()
        .map(|link| link.rejected.as_slice())
        .unwrap_or_default();
    let ids: Vec<app_core::RequestId> = rejected.iter().map(|r| r.request_id).collect();
    let items = rejected
        .iter()
        .map(|r| {
            (
                crate::i18n::title_in(crate::i18n::current(), r.command.command_name()).to_owned(),
                crate::i18n::message_in(crate::i18n::current(), &r.error),
            )
        })
        .collect();
    options(
        crate::i18n::s(Key::DismissWhichRefusedChange),
        items,
        move |_, i| {
            ids.get(i).map_or(Flow::Hidden, |id| {
                Flow::Run(Command::DismissOfflineRejection { id: *id })
            })
        },
    )
}

/// The confirmation step of `install_update` (the About screen's *Install* starts here).
pub fn install_update(state: &AppState) -> Flow {
    let version = match &state.update.status {
        app_core::UpdateStatus::Ready { release, .. } => release.version.clone(),
        _ => String::new(),
    };
    ask(
        crate::i18n::s(Key::InstallTheUpdateDailAsksToRestart),
        AskKind::Confirm(crate::i18n::f(Key::InstallDail, &[("version", &version)])),
        move |_, choice| match choice {
            Choice::Yes => Flow::Run(Command::InstallUpdate { confirm: true }),
            _ => Flow::Hidden,
        },
    )
}

/// `set_update_policy`: off, or on with one of the intervals of [`crate::updates::intervals`].
fn update_policy(state: &AppState) -> Flow {
    use app_core::UpdateChecks;
    let policy = &state.settings.updates;
    let current = crate::i18n::s(Key::Current);
    let off = policy.checks == UpdateChecks::Off;
    let mut picks = vec![(
        crate::i18n::s(Key::Off).to_owned(),
        if off { current } else { "" }.to_owned(),
        (UpdateChecks::Off, None),
    )];
    for (hours, label) in crate::updates::intervals() {
        let chosen = policy.checks == UpdateChecks::On && policy.interval_hours == hours;
        picks.push((
            label.to_owned(),
            if chosen { current } else { "" }.to_owned(),
            (UpdateChecks::On, Some(hours)),
        ));
    }
    pick(
        crate::i18n::s(Key::CheckForUpdates),
        picks,
        |(checks, interval_hours)| Command::SetUpdatePolicy {
            checks: Some(checks),
            interval_hours,
        },
    )
}

/// "Move to…" for `ids`: asks for the target among their account's mailboxes.
pub fn move_to(state: &AppState, ids: Vec<ThreadId>) -> Flow {
    let account = ids
        .first()
        .and_then(|t| state.threads.get(t))
        .map(|t| t.account);
    pick_mailbox(crate::i18n::s(Key::MoveTo), account, move |to| {
        Command::MoveThreads {
            ids: ids.clone(),
            messages: Vec::new(),
            to,
        }
    })
}

/// "New subfolder…" of `parent` (the sidebar's context menu, UX-14): asks for the name.
pub fn new_subfolder(state: &AppState, parent: MailboxId) -> Flow {
    let Some(mailbox) = state.mailboxes.get(&parent) else {
        return Flow::Hidden;
    };
    let (account, prefix) = (
        mailbox.account,
        format!("{}{}", mailbox.path, mailbox.separator()),
    );
    ask(
        crate::i18n::f(Key::NewFolderIn, &[("path", &mailbox.path)]),
        AskKind::Text(crate::i18n::s(Key::ItsName).into()),
        move |_, choice| match choice {
            Choice::Text(name) if !name.trim().is_empty() => Flow::Run(Command::CreateFolder {
                account,
                path: format!("{prefix}{}", name.trim()),
            }),
            _ => Flow::Hidden,
        },
    )
}

/// "Rename…" of folder `id`: asks for the new full path.
pub fn rename_folder(state: &AppState, id: MailboxId) -> Flow {
    let now = state
        .mailboxes
        .get(&id)
        .map_or_else(String::new, |m| m.path.clone());
    ask(
        crate::i18n::s(Key::NewNameFullPath),
        AskKind::Text(crate::i18n::f(Key::NowX, &[("now", &now)])),
        move |_, choice| match choice {
            Choice::Text(path) if !path.trim().is_empty() => {
                Flow::Run(Command::RenameFolder { id, path })
            }
            _ => Flow::Hidden,
        },
    )
}

/// "Delete…" of folder `id`: the confirmation step.
pub fn delete_folder(state: &AppState, id: MailboxId) -> Flow {
    let path = state
        .mailboxes
        .get(&id)
        .map_or_else(String::new, |m| m.path.clone());
    ask(
        crate::i18n::s(Key::DeleteThisFolderAndAllMailIn),
        AskKind::Confirm(crate::i18n::f(Key::DeleteX, &[("path", &path)])),
        move |_, choice| match choice {
            Choice::Yes => Flow::Run(Command::DeleteFolder { id, confirm: true }),
            _ => Flow::Hidden,
        },
    )
}

/// The folder with `role` (Trash or Junk) of `account` and how many messages it holds: the
/// server's count, or the cached ones if more are shown there (moves that have not reached the
/// server yet).
#[must_use]
pub fn folder_of(
    state: &AppState,
    account: AccountId,
    role: app_core::MailboxRole,
) -> Option<(MailboxId, u32)> {
    let folder = state
        .mailboxes
        .values()
        .find(|m| m.account == account && m.role == Some(role))?;
    let cached = state
        .messages
        .values()
        .filter(|m| m.account == account && m.location() == folder.id)
        .count();
    Some((
        folder.id,
        folder.total.max(u32::try_from(cached).unwrap_or(u32::MAX)),
    ))
}

/// [`folder_of`] the Trash.
#[must_use]
pub fn trash_of(state: &AppState, account: AccountId) -> Option<(MailboxId, u32)> {
    folder_of(state, account, app_core::MailboxRole::Trash)
}

/// "Empty Trash" (MISC-41) or, for `role` Junk, "Empty Junk" (MISC-43) of `account`: the
/// confirmation step, with the number of messages.
pub fn empty_folder(state: &AppState, account: AccountId, role: app_core::MailboxRole) -> Flow {
    let junk = role == app_core::MailboxRole::Junk;
    let n = folder_of(state, account, role)
        .map_or(0, |(_, n)| n)
        .to_string();
    let email = state
        .accounts
        .get(&account)
        .map(|a| a.email.clone())
        .unwrap_or_default();
    let (prompt, label) = if junk {
        (Key::EmptyJunkOfForever, Key::EmptyJunkN)
    } else {
        (Key::EmptyTrashOfForever, Key::EmptyTrashN)
    };
    ask(
        crate::i18n::f(prompt, &[("n", &n), ("email", &email)]),
        AskKind::Confirm(crate::i18n::f(label, &[("n", &n)])),
        move |_, choice| match choice {
            Choice::Yes if junk => Flow::Run(Command::EmptyJunk {
                account,
                confirm: true,
            }),
            Choice::Yes => Flow::Run(Command::EmptyTrash {
                account,
                confirm: true,
            }),
            _ => Flow::Hidden,
        },
    )
}

/// [`empty_folder`] of the Trash.
pub fn empty_trash(state: &AppState, account: AccountId) -> Flow {
    empty_folder(state, account, app_core::MailboxRole::Trash)
}

/// The palette's `empty_trash` / `empty_junk`: the open mailbox's account, the only account
/// with such a folder, or one the user picks.
fn empty_flow(state: &AppState, role: app_core::MailboxRole) -> Flow {
    let open = state
        .view
        .mailbox
        .filter(|_| !state.view.unified)
        .and_then(|id| state.mailboxes.get(&id))
        .map(|m| m.account);
    let mut with = state
        .accounts
        .keys()
        .filter(|id| folder_of(state, **id, role).is_some());
    match (open, with.next(), with.next()) {
        (Some(account), _, _) | (None, Some(&account), None) => empty_folder(state, account, role),
        _ => ask(
            crate::i18n::s(if role == app_core::MailboxRole::Junk {
                Key::EmptyJunkOfWhichAccount
            } else {
                Key::EmptyTrashOfWhichAccount
            }),
            AskKind::Accounts,
            move |state, choice| match choice {
                Choice::Account(id) => empty_folder(state, id, role),
                _ => Flow::Hidden,
            },
        ),
    }
}

/// `make` for the open mailbox, else for one the user picks.
fn on_mailbox(
    state: &AppState,
    prompt: &str,
    make: impl Fn(MailboxId) -> Command + Send + Sync + 'static,
) -> Flow {
    match state.view.mailbox.filter(|_| !state.view.unified) {
        Some(id) => Flow::Run(make(id)),
        None => pick_mailbox(prompt, None, make),
    }
}

/// Unread mail above which "Mark all as read" asks first (UX-7).
pub const MARK_ALL_CONFIRM_ABOVE: u32 = 50;

/// `mark_mailbox_read` for `id`, after a confirmation when much is unread.
pub fn mark_mailbox_read(state: &AppState, id: MailboxId) -> Flow {
    let unread = state.mailboxes.get(&id).map_or(0, |m| m.unread);
    if unread <= MARK_ALL_CONFIRM_ABOVE {
        return Flow::Run(Command::MarkMailboxRead { id });
    }
    ask(
        crate::i18n::f(
            Key::MarkAllUnreadMessagesReadUndoRestores,
            &[("n", &unread.to_string())],
        ),
        AskKind::Confirm(crate::i18n::f(
            Key::MarkMessagesRead,
            &[("n", &unread.to_string())],
        )),
        move |_, choice| match choice {
            Choice::Yes => Flow::Run(Command::MarkMailboxRead { id }),
            _ => Flow::Hidden,
        },
    )
}

/// `set_theme`: the mode, then for light or dark one of the built-in themes of that mode.
fn set_theme(state: &AppState) -> Flow {
    use app_core::ThemeMode;
    use app_theme::Appearance;
    let settings = &state.settings;
    let current = crate::i18n::s(Key::Current);
    let mode = ThemeMode::of(settings.theme);
    let modes = [
        (Key::System, ThemeMode::System, None),
        (Key::Light, ThemeMode::Light, Some(Appearance::Light)),
        (Key::Dark, ThemeMode::Dark, Some(Appearance::Dark)),
    ];
    let items = modes
        .iter()
        .map(|(key, m, _)| {
            let detail = if *m == mode { current } else { "" };
            (crate::i18n::s(*key).to_owned(), detail.to_owned())
        })
        .collect();
    options(crate::i18n::s(Key::WhichTheme), items, move |state, i| {
        let Some(&(_, mode, appearance)) = modes.get(i) else {
            return Flow::Hidden;
        };
        let Some(appearance) = appearance else {
            return Flow::Run(Command::SetTheme {
                mode: Some(mode),
                light: None,
                dark: None,
            });
        };
        let (prompt, chosen) = match appearance {
            Appearance::Light => (Key::LightTheme, &state.settings.theme_light),
            Appearance::Dark => (Key::DarkTheme, &state.settings.theme_dark),
        };
        let current = crate::i18n::s(Key::Current);
        let themes = app_theme::builtin::all()
            .into_iter()
            .filter(|t| t.appearance == appearance)
            .map(|t| {
                let detail = if t.id == chosen.as_str() { current } else { "" };
                (t.name.to_string(), detail.to_owned(), t.id.to_string())
            })
            .collect();
        pick(crate::i18n::s(prompt), themes, move |id| {
            let (light, dark) = match appearance {
                Appearance::Light => (Some(id), None),
                Appearance::Dark => (None, Some(id)),
            };
            Command::SetTheme {
                mode: Some(mode),
                light,
                dark,
            }
        })
    })
}

/// `set_key_preset`: Gmail's keys or Vim's.
fn key_preset(state: &AppState) -> Flow {
    use app_core::KeyPreset;
    let current = crate::i18n::s(Key::Current);
    let picks = [
        (crate::i18n::s(Key::PresetGmail), KeyPreset::Gmail),
        ("Vim", KeyPreset::Vim),
    ]
    .into_iter()
    .map(|(title, preset)| {
        let detail = if preset == state.settings.key_preset {
            current
        } else {
            ""
        };
        (title.to_owned(), detail.to_owned(), preset)
    })
    .collect();
    pick(crate::i18n::s(Key::WhichKeys), picks, |preset| {
        Command::SetKeyPreset { preset }
    })
}

/// The addresses `account` sends from: its own first, then its other identities, each with its
/// name (or, for its own, a note that it is the account's).
fn addresses(state: &AppState, account: AccountId) -> Vec<(String, String)> {
    let Some(account) = state.accounts.get(&account) else {
        return Vec::new();
    };
    let own = crate::i18n::s(Key::TheAccountsOwnAddress).to_owned();
    std::iter::once((account.email.clone(), own))
        .chain(
            account
                .identities
                .iter()
                .filter(|i| !i.email.eq_ignore_ascii_case(&account.email))
                .map(|i| {
                    let name = i.name.as_deref().unwrap_or_default();
                    (i.email.clone(), crate::text::clean(name))
                }),
        )
        .collect()
}

/// `set_draft_from` of draft `id`: one of its account's addresses.
fn draft_from(state: &AppState, id: DraftId) -> Flow {
    let Some(account) = state.drafts.get(&id).map(|d| d.account) else {
        return Flow::Hidden;
    };
    let picks = addresses(state, account)
        .into_iter()
        .map(|(email, detail)| (email.clone(), detail, email))
        .collect();
    pick(
        crate::i18n::s(Key::SendFromWhichAddress),
        picks,
        move |email| Command::SetDraftFrom { id, email },
    )
}

/// `set_mailbox_identity` of `mailbox`: the account's own address (no identity of its own) or
/// one of its other addresses. The one new messages from the folder use now is marked.
pub fn mailbox_identity(state: &AppState, mailbox: MailboxId) -> Flow {
    let Some(found) = state.mailboxes.get(&mailbox) else {
        return Flow::Hidden;
    };
    let addresses = addresses(state, found.account);
    let now = found
        .identity
        .as_deref()
        .and_then(|now| {
            addresses
                .iter()
                .position(|(email, _)| email.eq_ignore_ascii_case(now))
        })
        .unwrap_or(0);
    let current = crate::i18n::s(Key::Current);
    let picks = addresses
        .into_iter()
        .enumerate()
        .map(|(i, (email, detail))| {
            let detail = match (i == now, detail.is_empty()) {
                (false, _) => detail,
                (true, true) => current.to_owned(),
                (true, false) => format!("{detail} · {current}"),
            };
            (email.clone(), detail, (i > 0).then_some(email))
        })
        .collect();
    pick(
        crate::i18n::s(Key::SendFromWhichAddress),
        picks,
        move |email| Command::SetMailboxIdentity { mailbox, email },
    )
}

/// `remove_identity` of `account`: one of the addresses set for it.
fn remove_identity(state: &AppState, account: AccountId) -> Flow {
    let picks = state
        .accounts
        .get(&account)
        .map(|a| {
            a.identities
                .iter()
                .map(|i| {
                    let name = crate::text::clean(i.name.as_deref().unwrap_or_default());
                    (i.email.clone(), name, i.email.clone())
                })
                .collect()
        })
        .unwrap_or_default();
    pick(
        crate::i18n::s(Key::RemoveWhichAddress),
        picks,
        move |email| Command::RemoveIdentity { account, email },
    )
}

/// A step that offers `(title, detail, value)` options and runs `make` on the chosen value.
fn pick<T: Clone + Send + Sync + 'static>(
    prompt: &str,
    picks: Vec<(String, String, T)>,
    make: impl Fn(T) -> Command + Send + Sync + 'static,
) -> Flow {
    let (items, values): (Vec<_>, Vec<_>) = picks
        .into_iter()
        .map(|(title, detail, value)| ((title, detail), value))
        .unzip();
    options(prompt, items, move |_, i| {
        values
            .get(i)
            .map_or(Flow::Hidden, |v| Flow::Run(make(v.clone())))
    })
}

fn text(
    prompt: &str,
    hint: impl Into<String>,
    make: impl Fn(String) -> Command + Send + Sync + 'static,
) -> Flow {
    ask(
        prompt,
        AskKind::Text(hint.into()),
        move |_, choice| match choice {
            Choice::Text(text) if !text.trim().is_empty() => {
                Flow::Run(make(text.trim().to_owned()))
            }
            _ => Flow::Hidden,
        },
    )
}

/// A rule made in the palette: mail whose sender contains `sender` moves to `to`.
fn sender_rule(sender: String, to: String) -> app_core::Rule {
    app_core::Rule {
        name: crate::i18n::f(Key::RuleFromTo, &[("sender", &sender), ("to", &to)]),
        enabled: true,
        when: app_core::Condition::From { contains: sender },
        then: vec![app_core::RuleAction::Move { to }],
    }
}

fn pick_rule(
    prompt: &str,
    make: impl Fn(&AppState, RuleId) -> Command + Send + Sync + 'static,
) -> Flow {
    ask(prompt, AskKind::Rules, move |state, choice| match choice {
        Choice::Rule(id) => Flow::Run(make(state, id)),
        _ => Flow::Hidden,
    })
}

/// The palette's `save_rule`: the sender text, then the target folder.
fn save_rule() -> Flow {
    ask(
        crate::i18n::s(Key::RuleSenderContains),
        AskKind::Text(crate::i18n::s(Key::RuleSenderHint).into()),
        |_, choice| match choice {
            Choice::Text(text) if !text.trim().is_empty() => {
                let sender = text.trim().to_owned();
                ask(
                    crate::i18n::s(Key::RuleMoveToWhichFolder),
                    AskKind::Mailboxes(None),
                    move |state, choice| match choice {
                        Choice::Mailbox(id) => state.mailboxes.get(&id).map_or(Flow::Hidden, |m| {
                            Flow::Run(Command::SaveRule {
                                id: None,
                                rule: sender_rule(sender.clone(), m.path.clone()),
                            })
                        }),
                        _ => Flow::Hidden,
                    },
                )
            }
            _ => Flow::Hidden,
        },
    )
}

/// A step that offers fixed `(title, detail)` options; the answer is the option's index.
fn options(
    prompt: &str,
    items: Vec<(String, String)>,
    next: impl Fn(&AppState, usize) -> Flow + Send + Sync + 'static,
) -> Flow {
    let count = items.len();
    ask(
        prompt,
        AskKind::Options(items),
        move |state, choice| match choice {
            Choice::Index(i) if (i as usize) < count => next(state, i as usize),
            _ => Flow::Hidden,
        },
    )
}

type Then<T> = Arc<dyn Fn(&AppState, T) -> Flow + Send + Sync>;

/// A test of the condition step: its title, and how its text becomes the condition (`None`:
/// a test without text).
type Test = (Key, Option<fn(String) -> app_core::Condition>);

/// Asks for a rule's condition: which test, then the text it looks for.
fn pick_condition(next: Then<app_core::Condition>) -> Flow {
    use app_core::Condition;
    let tests: [Test; 6] = [
        (
            Key::RuleTestFrom,
            Some(|contains| Condition::From { contains }),
        ),
        (Key::RuleTestTo, Some(|contains| Condition::To { contains })),
        (Key::RuleTestCc, Some(|contains| Condition::Cc { contains })),
        (
            Key::RuleTestSubject,
            Some(|contains| Condition::Subject { contains }),
        ),
        (
            Key::RuleTestList,
            Some(|contains| Condition::ListId { contains }),
        ),
        (Key::RuleTestAttachment, None),
    ];
    let items = tests
        .iter()
        .map(|(key, _)| (crate::i18n::s(*key).to_owned(), String::new()))
        .collect();
    options(
        crate::i18n::s(Key::RuleWhichTest),
        items,
        move |state, i| match tests.get(i).map(|(_, make)| *make) {
            Some(Some(make)) => {
                let next = next.clone();
                ask(
                    crate::i18n::s(Key::RuleContainsWhat),
                    AskKind::Text(crate::i18n::s(Key::RuleContainsHint).into()),
                    move |state, choice| match choice {
                        Choice::Text(text) if !text.trim().is_empty() => {
                            next(state, make(text.trim().to_owned()))
                        }
                        _ => Flow::Hidden,
                    },
                )
            }
            Some(None) => next(state, Condition::HasAttachment),
            None => Flow::Hidden,
        },
    )
}

/// Asks for a rule's action: move (then the folder), archive, mark read or star.
fn pick_action(next: Then<app_core::RuleAction>) -> Flow {
    use app_core::RuleAction;
    let items = [
        Key::RuleActionMove,
        Key::RuleActionArchive,
        Key::RuleActionRead,
        Key::RuleActionStar,
    ]
    .iter()
    .map(|key| (crate::i18n::s(*key).to_owned(), String::new()))
    .collect();
    options(
        crate::i18n::s(Key::RuleWhichAction),
        items,
        move |state, i| {
            let action = match i {
                0 => {
                    let next = next.clone();
                    return ask(
                        crate::i18n::s(Key::RuleMoveToWhichFolder),
                        AskKind::Mailboxes(None),
                        move |state, choice| match choice {
                            Choice::Mailbox(id) => {
                                state.mailboxes.get(&id).map_or(Flow::Hidden, |m| {
                                    next(state, RuleAction::Move { to: m.path.clone() })
                                })
                            }
                            _ => Flow::Hidden,
                        },
                    );
                }
                1 => RuleAction::Archive,
                2 => RuleAction::MarkRead,
                _ => RuleAction::Star,
            };
            next(state, action)
        },
    )
}

/// A new rule's name: its summary, cut to the longest name the format allows.
fn rule_name(rule: &app_core::Rule) -> String {
    crate::rules::summary(rule)
        .chars()
        .take(app_core::synced::MAX_TEXT_CHARS)
        .collect()
}

/// Saves a new enabled rule `when → then` under its summary as the name.
fn new_rule_command(when: app_core::Condition, then: app_core::RuleAction) -> Command {
    let mut rule = app_core::Rule {
        name: String::new(),
        enabled: true,
        when,
        then: vec![then],
    };
    rule.name = rule_name(&rule);
    Command::SaveRule { id: None, rule }
}

/// *Add a rule…* of the Rules screen: the condition, then the action; ends in `save_rule`.
pub fn new_rule() -> Flow {
    pick_condition(Arc::new(|_, when| {
        let when = Arc::new(when);
        pick_action(Arc::new(move |_, then| {
            Flow::Run(new_rule_command((*when).clone(), then))
        }))
    }))
}

/// *Edit…* of a rule on the Rules screen: its name, its condition or its action (the new
/// condition or action replaces the old ones), or deleting it; ends in `save_rule` or
/// `delete_rule`.
pub fn edit_rule(state: &AppState, id: RuleId) -> Flow {
    let Some(rule) = state
        .synced
        .settings
        .rules
        .get(&id)
        .and_then(|e| e.rule.clone())
    else {
        return Flow::Hidden;
    };
    let simple = editable_here(&rule);
    let rule = Arc::new(rule);
    let mut ops = vec![EditOp::Name, EditOp::Toggle];
    if simple {
        ops.extend([EditOp::Condition, EditOp::Action]);
    }
    ops.push(EditOp::Delete);
    let items = ops
        .iter()
        .map(|op| match op {
            EditOp::Name => (
                crate::i18n::s(Key::RuleEditName).to_owned(),
                crate::text::clean(&rule.name),
            ),
            EditOp::Toggle => (
                crate::i18n::s(if rule.enabled {
                    Key::RuleDisable
                } else {
                    Key::RuleEnable
                })
                .to_owned(),
                String::new(),
            ),
            EditOp::Condition => (
                crate::i18n::s(Key::RuleEditCondition).to_owned(),
                crate::rules::when(&rule.when),
            ),
            EditOp::Action => (
                crate::i18n::s(Key::RuleEditAction).to_owned(),
                crate::rules::then(&rule.then),
            ),
            EditOp::Delete => (crate::i18n::s(Key::RuleDelete).to_owned(), String::new()),
        })
        .collect();
    let prompt = if simple {
        crate::i18n::s(Key::RuleEditWhat)
    } else {
        crate::i18n::s(Key::RuleEditComplex)
    };
    options(prompt, items, move |_, i| {
        let rule = rule.clone();
        let save = move |rule: app_core::Rule| Flow::Run(Command::SaveRule { id: Some(id), rule });
        match ops.get(i) {
            Some(EditOp::Name) => ask(
                crate::i18n::s(Key::RuleNewName),
                AskKind::Text(crate::text::clean(&rule.name)),
                move |_, choice| match choice {
                    Choice::Text(text) if !text.trim().is_empty() => save(app_core::Rule {
                        name: text.trim().to_owned(),
                        ..(*rule).clone()
                    }),
                    _ => Flow::Hidden,
                },
            ),
            Some(EditOp::Toggle) => Flow::Run(Command::EnableRule {
                id,
                enabled: !rule.enabled,
            }),
            Some(EditOp::Condition) => pick_condition(Arc::new(move |_, when| {
                save(app_core::Rule {
                    when,
                    ..(*rule).clone()
                })
            })),
            Some(EditOp::Action) => pick_action(Arc::new(move |_, then| {
                save(app_core::Rule {
                    then: vec![then],
                    ..(*rule).clone()
                })
            })),
            Some(EditOp::Delete) => Flow::Run(Command::DeleteRule { id }),
            None => Flow::Hidden,
        }
    })
}

/// A step of *Edit…* on a rule.
#[derive(Debug, Clone, Copy)]
enum EditOp {
    Name,
    Toggle,
    Condition,
    Action,
    Delete,
}

/// Whether the palette's steps can rebuild `rule`'s condition and actions without losing any:
/// one test the condition step offers and one action the action step offers. Other rules are
/// edited from the CLI or by an agent (`save_rule`); here only renamed, toggled or deleted.
pub fn editable_here(rule: &app_core::Rule) -> bool {
    use app_core::{Condition, RuleAction};
    let leaf = matches!(
        rule.when,
        Condition::From { .. }
            | Condition::To { .. }
            | Condition::Cc { .. }
            | Condition::Subject { .. }
            | Condition::ListId { .. }
            | Condition::HasAttachment
    );
    let action = matches!(
        rule.then.as_slice(),
        [RuleAction::Move { .. } | RuleAction::Archive | RuleAction::MarkRead | RuleAction::Star]
    );
    leaf && action
}

/// The message *Make a rule from this message* starts from: the newest message of the first
/// target thread (checked, selected or open).
pub fn rule_source(state: &AppState) -> Option<MessageId> {
    targets(state)
        .first()
        .and_then(|thread| newest_message(state, *thread))
}

/// *Make a rule from this message*: a test pre-filled from the message's envelope (its sender,
/// its mailing list, its subject), then the action; ends in `save_rule`.
pub fn rule_from_message(state: &AppState) -> Flow {
    match rule_source(state) {
        Some(message) => rule_from(state, message),
        None => Flow::Hidden,
    }
}

/// [`rule_from_message`] from `message` (a thread's *Make a rule…*, PAR-1).
pub fn rule_from(state: &AppState, message: MessageId) -> Flow {
    use app_core::Condition;
    let Some(envelope) = state.messages.get(&message) else {
        return Flow::Hidden;
    };
    let mut tests: Vec<(Key, Condition)> = Vec::new();
    if let Some(from) = envelope.from.first().filter(|a| !a.email.trim().is_empty()) {
        tests.push((
            Key::RuleTestFrom,
            Condition::From {
                contains: from.email.trim().to_owned(),
            },
        ));
    }
    if let Some(list) = envelope.list_id.as_deref().filter(|l| !l.trim().is_empty()) {
        tests.push((
            Key::RuleTestList,
            Condition::ListId {
                contains: list.trim().to_owned(),
            },
        ));
    }
    if !envelope.subject.trim().is_empty() {
        tests.push((
            Key::RuleTestSubject,
            Condition::Subject {
                contains: envelope.subject.trim().to_owned(),
            },
        ));
    }
    if tests.is_empty() {
        return Flow::Hidden;
    }
    let items = tests
        .iter()
        .map(|(key, condition)| {
            (
                crate::i18n::s(*key).to_owned(),
                crate::rules::when(condition),
            )
        })
        .collect();
    options(
        crate::i18n::s(Key::RuleFromMessageWhich),
        items,
        move |_, i| {
            let Some(when) = tests.get(i).map(|(_, c)| c.clone()) else {
                return Flow::Hidden;
            };
            pick_action(Arc::new(move |_, then| {
                Flow::Run(new_rule_command(when.clone(), then))
            }))
        },
    )
}

/// The offline windows [`sync_window`] offers besides the default and *All messages*.
pub const SYNC_WINDOWS: [u32; 4] = [200, 500, 1000, 5000];

/// `set_sync_window` of `mailbox`: how many of the newest messages to keep offline, the
/// default (the `initial_window` setting), one of [`SYNC_WINDOWS`], or all of them.
pub fn sync_window(state: &AppState, mailbox: MailboxId) -> Flow {
    let current = crate::i18n::s(Key::Current);
    let now = state.mailboxes.get(&mailbox).and_then(|m| m.sync_window);
    let default = crate::i18n::f(
        Key::DefaultN,
        &[("n", &state.settings.initial_window.to_string())],
    );
    let mut windows = vec![(default, None)];
    windows.extend(SYNC_WINDOWS.iter().map(|&n| {
        let title = crate::i18n::f(Key::NMessages, &[("n", &n.to_string())]);
        (title, Some(n))
    }));
    windows.push((crate::i18n::s(Key::AllMessages).to_owned(), Some(0)));
    let picks = windows
        .into_iter()
        .map(|(title, window)| {
            let detail = if window == now { current } else { "" };
            (title, detail.to_owned(), window)
        })
        .collect();
    pick(
        crate::i18n::s(Key::KeepHowManyOfTheNewestMessages),
        picks,
        move |window| Command::SetSyncWindow { mailbox, window },
    )
}

/// `set_identity` of `account`: asks for the address, then its signature. An address the account
/// has already keeps its name (the *Sending addresses* form changes it, PAR-6).
fn set_identity(account: AccountId) -> Flow {
    ask(
        crate::i18n::s(Key::WhichAddress),
        AskKind::Text("sales@example.org".into()),
        move |_, choice| match choice {
            Choice::Text(email) if !email.trim().is_empty() => {
                let email = email.trim().to_owned();
                ask(
                    crate::i18n::s(Key::ItsSignatureEmptyNone),
                    AskKind::Text(crate::i18n::s(Key::NameCompany).into()),
                    move |state, choice| match choice {
                        Choice::Text(signature) => Flow::Run(Command::SetIdentity {
                            account,
                            email: email.clone(),
                            name: state
                                .accounts
                                .get(&account)
                                .and_then(|a| a.identity(&email))
                                .and_then(|i| i.name),
                            signature: Some(signature.trim().to_owned()).filter(|s| !s.is_empty()),
                        }),
                        _ => Flow::Hidden,
                    },
                )
            }
            _ => Flow::Hidden,
        },
    )
}

/// How the palette builds `name` in `state`.
pub fn flow(name: CommandName, state: &AppState) -> Flow {
    match name {
        CommandName::GetSettings => Flow::Run(Command::GetSettings {}),
        CommandName::DiscoverServers => text(
            crate::i18n::s(Key::FindTheMailServersOfWhichAddress),
            crate::i18n::s(Key::YouExampleOrgAsksTheProviderThen),
            |email| Command::DiscoverServers { email },
        ),
        CommandName::SetKeyPreset => key_preset(state),
        CommandName::SetTheme => set_theme(state),
        CommandName::SetKeybinding => {
            let names: Vec<CommandName> = CommandName::ALL
                .iter()
                .copied()
                .filter(|&n| offered(n))
                .collect();
            let items = names
                .iter()
                .map(|&n| (crate::i18n::title(n).to_owned(), n.as_str().to_owned()))
                .collect();
            options(crate::i18n::s(Key::WhichCommand), items, move |_, i| {
                let Some(command) = names.get(i).map(|n| n.as_str().to_owned()) else {
                    return Flow::Hidden;
                };
                ask(
                    crate::i18n::s(Key::WhichKeysCommaSeparatedEmptyThePreset),
                    AskKind::Text("e, Shift+E, g a".into()),
                    move |_, choice| match choice {
                        Choice::Text(keys) => {
                            let keys: Vec<String> = keys
                                .split(',')
                                .map(|k| k.trim().to_owned())
                                .filter(|k| !k.is_empty())
                                .collect();
                            Flow::Run(Command::SetKeybinding {
                                command: command.clone(),
                                keys: (!keys.is_empty()).then_some(keys),
                            })
                        }
                        _ => Flow::Hidden,
                    },
                )
            })
        }
        CommandName::SetSetting => ask(
            crate::i18n::s(Key::WhichSetting),
            AskKind::Settings,
            |state, choice| {
                let Choice::Setting(key) = choice else {
                    return Flow::Hidden;
                };
                set_setting(state, key)
            },
        ),
        CommandName::Undo => Flow::Run(Command::Undo {}),
        CommandName::Redo => Flow::Run(Command::Redo {}),
        // The palette is already open.
        CommandName::OpenPalette => Flow::Hidden,
        CommandName::ClosePalette => Flow::Run(Command::ClosePalette {}),
        CommandName::AddAccount => Flow::Wizard,
        CommandName::TestAccount => pick_account(|_, id| Flow::Run(Command::TestAccount { id })),
        CommandName::SetPassword => pick_account(|_, id| Flow::Password(id)),
        CommandName::UpdateAccount => pick_account(|state, id| {
            let current = state
                .accounts
                .get(&id)
                .map(|a| a.display_name.clone())
                .unwrap_or_default();
            text(crate::i18n::s(Key::NewDisplayName), current, move |name| {
                Command::UpdateAccount {
                    id,
                    display_name: Some(name),
                    imap: None,
                    smtp: None,
                    login: None,
                }
            })
        }),
        CommandName::RemoveAccount => pick_account(remove_account),
        CommandName::SyncNow => Flow::Run(Command::SyncNow { account: None }),
        CommandName::PullSettings => Flow::Run(Command::PullSettings { account: None }),
        CommandName::PushSettings => Flow::Run(Command::PushSettings {}),
        CommandName::SetSettingsAccount => ask(
            crate::i18n::s(Key::SettingsAccountWhich),
            AskKind::Accounts,
            |_, choice| match choice {
                Choice::Account(account) => Flow::Run(Command::SetSettingsAccount { account }),
                _ => Flow::Hidden,
            },
        ),
        CommandName::ListRules => Flow::Run(Command::ListRules {}),
        CommandName::SaveRule => save_rule(),
        CommandName::DeleteRule => pick_rule(crate::i18n::s(Key::DeleteWhichRule), |_, id| {
            Command::DeleteRule { id }
        }),
        CommandName::EnableRule => pick_rule(crate::i18n::s(Key::ToggleWhichRule), |state, id| {
            let enabled = state
                .synced
                .settings
                .rules
                .get(&id)
                .and_then(|entry| entry.rule.as_ref())
                .is_some_and(|rule| rule.enabled);
            Command::EnableRule {
                id,
                enabled: !enabled,
            }
        }),
        CommandName::ApplyRules => match state.view.mailbox.filter(|_| !state.view.unified) {
            Some(mailbox) => Flow::Run(Command::ApplyRules { mailbox }),
            None => pick_mailbox(
                crate::i18n::s(Key::ApplyRulesWhichMailbox),
                None,
                |mailbox| Command::ApplyRules { mailbox },
            ),
        },
        CommandName::ListMailboxes => Flow::Run(Command::ListMailboxes { account: None }),
        CommandName::ListThreads => {
            pick_mailbox(crate::i18n::s(Key::WhichMailbox), None, |mailbox| {
                Command::ListThreads {
                    mailbox,
                    offset: 0,
                    limit: 50,
                }
            })
        }
        CommandName::SetSyncWindow => match state.view.mailbox {
            Some(mailbox) => sync_window(state, mailbox),
            None => ask(
                crate::i18n::s(Key::WhichMailbox),
                AskKind::Mailboxes(None),
                move |state, choice| match choice {
                    Choice::Mailbox(id) => sync_window(state, id),
                    _ => Flow::Hidden,
                },
            ),
        },
        CommandName::OpenUnifiedInbox => Flow::Run(Command::OpenUnifiedInbox {}),
        CommandName::OpenMailbox => pick_mailbox(crate::i18n::s(Key::GoToMailbox), None, |id| {
            Command::OpenMailbox { id }
        }),
        CommandName::SetIdentity => pick_account(|_, account| set_identity(account)),
        CommandName::RemoveIdentity => pick_account(remove_identity),
        CommandName::TrustCertificate => trust_certificate(state, None),
        CommandName::ForgetCertificate => forget_certificate(state, None),
        CommandName::SetMailboxIdentity => match state.view.mailbox {
            Some(mailbox) => mailbox_identity(state, mailbox),
            None => ask(
                crate::i18n::s(Key::WhichMailbox),
                AskKind::Mailboxes(None),
                |state, choice| match choice {
                    Choice::Mailbox(id) => mailbox_identity(state, id),
                    _ => Flow::Hidden,
                },
            ),
        },
        CommandName::SetDraftFrom => match state.view.composer {
            Some(id) => draft_from(state, id),
            None => ask(
                crate::i18n::s(Key::WhichDraft),
                AskKind::Drafts { scheduled: false },
                |state, choice| match choice {
                    Choice::Draft(id) => draft_from(state, id),
                    _ => Flow::Hidden,
                },
            ),
        },
        CommandName::ListContacts => text(
            crate::i18n::s(Key::ListContactsMatching),
            crate::i18n::s(Key::ANameOrAnAddress),
            |query| Command::ListContacts { query, limit: 50 },
        ),
        CommandName::CheckThreads => Flow::Run(Command::CheckThreads { ids: Vec::new() }),
        CommandName::UncheckThreads => Flow::Run(Command::UncheckThreads { ids: Vec::new() }),
        CommandName::SelectThreads => ask(
            crate::i18n::s(Key::SelectWhichConversation),
            AskKind::Threads,
            |_, choice| match choice {
                Choice::Thread(id) => Flow::Run(Command::SelectThreads { ids: vec![id] }),
                _ => Flow::Hidden,
            },
        ),
        CommandName::OpenThread => ask(
            crate::i18n::s(Key::OpenWhichConversation),
            AskKind::Threads,
            |_, choice| match choice {
                Choice::Thread(id) => Flow::Run(Command::OpenThread { id }),
                _ => Flow::Hidden,
            },
        ),
        CommandName::CloseThread => Flow::Run(Command::CloseThread {}),
        CommandName::ExpandMessages => Flow::Run(Command::ExpandMessages { ids: Vec::new() }),
        CommandName::CollapseMessages => Flow::Run(Command::CollapseMessages { ids: Vec::new() }),
        CommandName::ShowBodyAs => match state
            .view
            .thread
            .and_then(|thread| newest_message(state, thread))
        {
            Some(message) => Flow::Run(crate::message_actions::other_format(state, message)),
            None => Flow::Hidden,
        },
        CommandName::GetThread => match state.view.thread {
            Some(id) => Flow::Run(Command::GetThread {
                id,
                include_body: false,
                rich_body: false,
            }),
            None => ask(
                crate::i18n::s(Key::WhichConversation),
                AskKind::Threads,
                |_, choice| match choice {
                    Choice::Thread(id) => Flow::Run(Command::GetThread {
                        id,
                        include_body: false,
                        rich_body: false,
                    }),
                    _ => Flow::Hidden,
                },
            ),
        },
        CommandName::GetMessage => on_message(state, |id| Command::GetMessage {
            id,
            include_body: false,
        }),
        CommandName::ShowImagesFrom => match open_sender(state) {
            Some(sender) => Flow::Run(Command::ShowImagesFrom { sender }),
            None => text(
                crate::i18n::s(Key::ShowImagesFromWhichSender),
                "news@example.org",
                |sender| Command::ShowImagesFrom { sender },
            ),
        },
        CommandName::HideImagesFrom => {
            match open_sender(state).filter(|s| state.settings.shows_images_from(s)) {
                Some(sender) => Flow::Run(Command::HideImagesFrom { sender }),
                None => text(
                    crate::i18n::s(Key::HideImagesFromWhichSender),
                    "news@example.org",
                    |sender| Command::HideImagesFrom { sender },
                ),
            }
        }
        CommandName::SaveAttachments => {
            let folder = |message| {
                let step = text(
                    crate::i18n::s(Key::SaveTheAttachmentsIntoWhichFolder),
                    crate::i18n::s(Key::AnAbsolutePathEGHomeMe),
                    move |dir| Command::SaveAttachments {
                        message,
                        parts: Vec::new(),
                        dir,
                    },
                );
                for_files(step, Files::Save(message))
            };
            match state.view.thread.and_then(|t| newest_message(state, t)) {
                Some(message) => folder(message),
                None => ask(
                    crate::i18n::s(Key::WhichConversation),
                    AskKind::Threads,
                    move |state, choice| match choice {
                        Choice::Thread(id) => {
                            newest_message(state, id).map_or(Flow::Hidden, folder)
                        }
                        _ => Flow::Hidden,
                    },
                ),
            }
        }
        CommandName::MarkJunk => on_threads(state, |ids| Command::MarkJunk {
            ids,
            messages: Vec::new(),
        }),
        CommandName::MarkNotJunk => on_threads(state, |ids| Command::MarkNotJunk {
            ids,
            messages: Vec::new(),
        }),
        CommandName::MarkRead => on_threads(state, |ids| Command::MarkRead {
            ids,
            messages: Vec::new(),
        }),
        CommandName::MarkUnread => on_threads(state, |ids| Command::MarkUnread {
            ids,
            messages: Vec::new(),
        }),
        CommandName::Star => on_threads(state, |ids| Command::Star {
            ids,
            messages: Vec::new(),
        }),
        CommandName::Unstar => on_threads(state, |ids| Command::Unstar {
            ids,
            messages: Vec::new(),
        }),
        CommandName::PinThreads => on_threads(state, |ids| Command::PinThreads {
            ids,
            messages: Vec::new(),
        }),
        CommandName::UnpinThreads => on_threads(state, |ids| Command::UnpinThreads {
            ids,
            messages: Vec::new(),
        }),
        CommandName::ArchiveThreads => on_threads(state, |ids| Command::ArchiveThreads {
            ids,
            messages: Vec::new(),
        }),
        CommandName::TrashThreads => on_threads(state, |ids| Command::TrashThreads {
            ids,
            messages: Vec::new(),
        }),
        CommandName::MoveThreads => {
            let then = move_to;
            let ids = targets(state);
            if ids.is_empty() {
                ask(
                    crate::i18n::s(Key::MoveWhichConversation),
                    AskKind::Threads,
                    move |state, choice| match choice {
                        Choice::Thread(id) => then(state, vec![id]),
                        _ => Flow::Hidden,
                    },
                )
            } else {
                then(state, ids)
            }
        }
        CommandName::ListPendingOps => Flow::Run(Command::ListPendingOps { account: None }),
        CommandName::RetryPendingOps => Flow::Run(Command::RetryPendingOps { id: None }),
        CommandName::DiscardPendingOp => ask(
            crate::i18n::s(Key::DiscardWhichChange),
            AskKind::Ops,
            |_, choice| match choice {
                Choice::Op(id) => Flow::Run(Command::DiscardPendingOp { id }),
                _ => Flow::Hidden,
            },
        ),
        CommandName::CreateDraft => {
            let make = |account| {
                Flow::Run(Command::CreateDraft {
                    account,
                    to: Vec::new(),
                    cc: Vec::new(),
                    bcc: Vec::new(),
                    subject: String::new(),
                    body: String::new(),
                })
            };
            match current_account(state) {
                Some(account) if state.accounts.len() == 1 || state.view.mailbox.is_some() => {
                    make(account)
                }
                _ => pick_account(move |_, id| make(id)),
            }
        }
        CommandName::EditDraft => on_thread_draft(state),
        CommandName::Reply => on_message(state, |message| Command::Reply {
            message,
            body: None,
        }),
        CommandName::ReplyAll => on_message(state, |message| Command::ReplyAll {
            message,
            body: None,
        }),
        CommandName::Forward => on_message(state, |message| Command::Forward {
            message,
            body: None,
        }),
        // Drafts are edited in the composer.
        CommandName::UpdateDraft => on_draft(state, false, |id| Command::OpenComposer { id }),
        CommandName::DiscardDraft => on_draft(state, false, |id| Command::DiscardDraft {
            id,
            keep_server_copy: false,
        }),
        // Only `undo` restores drafts.
        CommandName::RestoreDraft => Flow::Hidden,
        CommandName::AttachFile => {
            let then = |draft: DraftId| {
                let step = text(
                    crate::i18n::s(Key::AttachWhichFile),
                    crate::i18n::s(Key::AbsolutePathEGHomeMeReport),
                    move |path| Command::AttachFile {
                        draft,
                        path,
                        index: None,
                    },
                );
                for_files(step, Files::Attach(draft))
            };
            match state.view.composer {
                Some(draft) => then(draft),
                None => ask(
                    crate::i18n::s(Key::AttachToWhichDraft),
                    AskKind::Drafts { scheduled: false },
                    move |_, choice| match choice {
                        Choice::Draft(id) => then(id),
                        _ => Flow::Hidden,
                    },
                ),
            }
        }
        CommandName::RemoveAttachment => {
            let then = |draft: DraftId| {
                ask(
                    crate::i18n::s(Key::RemoveWhichAttachment),
                    AskKind::Attachments(draft),
                    move |_, choice| match choice {
                        Choice::Index(index) => {
                            Flow::Run(Command::RemoveAttachment { draft, index })
                        }
                        _ => Flow::Hidden,
                    },
                )
            };
            match state.view.composer {
                Some(draft) => then(draft),
                None => ask(
                    crate::i18n::s(Key::FromWhichDraft),
                    AskKind::Drafts { scheduled: false },
                    move |_, choice| match choice {
                        Choice::Draft(id) => then(id),
                        _ => Flow::Hidden,
                    },
                ),
            }
        }
        CommandName::SendDraft => on_draft(state, false, |id| Command::SendDraft { id }),
        CommandName::CancelSend => on_draft(state, true, |id| Command::CancelSend { id }),
        CommandName::Search => text(
            crate::i18n::s(Key::SearchMailResultsAsData),
            "from:alice is:unread",
            |query| Command::Search {
                query,
                account: None,
                offset: 0,
                limit: 50,
                server: true,
                order: app_core::SearchOrder::default(),
            },
        ),
        CommandName::SetSearch => text(
            crate::i18n::s(Key::Search),
            "from:alice has:attachment after:2024-01-01",
            |query| Command::SetSearch { query },
        ),
        CommandName::ClearSearch => Flow::Run(Command::ClearSearch {}),
        CommandName::OpenComposer => on_draft(state, false, |id| Command::OpenComposer { id }),
        CommandName::CloseComposer => Flow::Run(Command::CloseComposer {}),
        CommandName::OpenSettings => Flow::Run(Command::OpenSettings { section: None }),
        CommandName::CloseSettings => Flow::Run(Command::CloseSettings {}),
        CommandName::FocusPane => ask(
            crate::i18n::s(Key::FocusWhichPane),
            AskKind::Panes,
            |_, choice| match choice {
                Choice::Pane(pane) => Flow::Run(Command::FocusPane { pane }),
                _ => Flow::Hidden,
            },
        ),
        CommandName::ToggleSidebar => Flow::Run(Command::ToggleSidebar {}),
        CommandName::FocusMailbox => match state.view.mailbox {
            Some(id) if !state.view.unified => Flow::Run(Command::FocusMailbox {
                id: Some(id),
                account: None,
            }),
            _ => pick_mailbox(crate::i18n::s(Key::FocusOnWhichMailbox), None, |id| {
                Command::FocusMailbox {
                    id: Some(id),
                    account: None,
                }
            }),
        },
        CommandName::ClearFocus => Flow::Run(Command::ClearFocus {}),
        CommandName::CreateFolder => {
            let named = |account| {
                ask(
                    crate::i18n::s(Key::NameOfTheNewFolder),
                    AskKind::Text(crate::i18n::s(Key::APathLikeWorkClients).into()),
                    move |_, choice| match choice {
                        Choice::Text(path) if !path.trim().is_empty() => {
                            Flow::Run(Command::CreateFolder { account, path })
                        }
                        _ => Flow::Hidden,
                    },
                )
            };
            match current_account(state) {
                Some(account) if state.accounts.len() == 1 => named(account),
                _ => pick_account(move |_, account| named(account)),
            }
        }
        CommandName::RenameFolder => match state.view.mailbox.filter(|_| !state.view.unified) {
            Some(id) => rename_folder(state, id),
            None => ask(
                crate::i18n::s(Key::RenameWhichFolder),
                AskKind::Mailboxes(None),
                |state, choice| match choice {
                    Choice::Mailbox(id) => rename_folder(state, id),
                    _ => Flow::Hidden,
                },
            ),
        },
        CommandName::EmptyTrash => empty_flow(state, app_core::MailboxRole::Trash),
        CommandName::EmptyJunk => empty_flow(state, app_core::MailboxRole::Junk),
        CommandName::DeleteFolder => match state.view.mailbox.filter(|_| !state.view.unified) {
            Some(id) => delete_folder(state, id),
            None => ask(
                crate::i18n::s(Key::DeleteWhichFolder),
                AskKind::Mailboxes(None),
                |state, choice| match choice {
                    Choice::Mailbox(id) => delete_folder(state, id),
                    _ => Flow::Hidden,
                },
            ),
        },
        CommandName::PinMailbox => on_mailbox(state, crate::i18n::s(Key::PinWhichMailbox), |id| {
            Command::PinMailbox { id }
        }),
        CommandName::UnpinMailbox => {
            on_mailbox(state, crate::i18n::s(Key::UnpinWhichMailbox), |id| {
                Command::UnpinMailbox { id }
            })
        }
        CommandName::HideMailbox => {
            on_mailbox(state, crate::i18n::s(Key::HideWhichMailbox), |id| {
                Command::HideMailbox { id }
            })
        }
        CommandName::ShowMailbox => {
            pick_mailbox(crate::i18n::s(Key::ShowWhichHiddenMailbox), None, |id| {
                Command::ShowMailbox { id }
            })
        }
        CommandName::MarkMailboxRead => match state.view.mailbox.filter(|_| !state.view.unified) {
            Some(id) => mark_mailbox_read(state, id),
            None => pick_mailbox(crate::i18n::s(Key::MarkWhichMailboxRead), None, |id| {
                Command::MarkMailboxRead { id }
            }),
        },
        CommandName::SetListFilter => {
            let filter = state.view.filter;
            let now = (filter.unread, filter.starred, filter.attachments);
            let current = crate::i18n::s(Key::Current);
            let picks = [
                (crate::i18n::s(Key::AllConversations), (false, false, false)),
                (crate::i18n::s(Key::Unread), (true, false, false)),
                (crate::i18n::s(Key::Starred), (false, true, false)),
                (crate::i18n::s(Key::Attachments), (false, false, true)),
            ]
            .into_iter()
            .map(|(title, value)| {
                let detail = if value == now { current } else { "" };
                (title.to_owned(), detail.to_owned(), value)
            })
            .collect();
            pick(
                crate::i18n::s(Key::ShowOnlyWhichThreads),
                picks,
                |(unread, starred, attachments)| Command::SetListFilter {
                    unread: Some(unread),
                    starred: Some(starred),
                    attachments: Some(attachments),
                },
            )
        }
        CommandName::CollapseFolders => Flow::Run(Command::CollapseFolders { keys: Vec::new() }),
        CommandName::ExpandFolders => Flow::Run(Command::ExpandFolders { keys: Vec::new() }),
        CommandName::GetView => Flow::Run(Command::GetView {}),
        CommandName::CompactStore => Flow::Run(Command::CompactStore {}),
        CommandName::CheckForUpdates => Flow::Run(Command::CheckForUpdates {}),
        CommandName::DownloadUpdate => Flow::Run(Command::DownloadUpdate {}),
        CommandName::InstallUpdate => install_update(state),
        CommandName::SkipUpdateVersion => match &state.update.status {
            app_core::UpdateStatus::Available { release } => {
                Flow::Run(Command::SkipUpdateVersion {
                    version: Some(release.version.clone()),
                })
            }
            _ => Flow::Run(Command::SkipUpdateVersion { version: None }),
        },
        CommandName::SetUpdatePolicy => update_policy(state),
        CommandName::ListApprovals => Flow::Run(Command::ListApprovals {}),
        CommandName::ApproveRequest => ask(
            crate::i18n::s(Key::ApproveWhichSendRequest),
            AskKind::Approvals,
            |_, choice| match choice {
                Choice::Approval(id) => Flow::Run(Command::ApproveRequest { id }),
                _ => Flow::Hidden,
            },
        ),
        CommandName::RejectRequest => ask(
            crate::i18n::s(Key::RejectWhichSendRequest),
            AskKind::Approvals,
            |_, choice| match choice {
                Choice::Approval(id) => Flow::Run(Command::RejectRequest { id }),
                _ => Flow::Hidden,
            },
        ),
        CommandName::ListDevices => Flow::Run(Command::ListDevices {}),
        CommandName::StartPairing => start_pairing(),
        CommandName::RevokeDevice => revoke_device(state),
        CommandName::SetDeviceAccounts => device_accounts(state),
        CommandName::ConnectServer => connect_server(),
        CommandName::TrustServer => trust_server(state),
        CommandName::ForgetDeviceCredentials => forget_which_credentials(state),
        CommandName::SetDeviceCredentials => pick_account(|_, id| Flow::DeviceLogin(id)),
        CommandName::DisconnectServer => disconnect_server(state),
        CommandName::RetryOffline => Flow::Run(Command::RetryOffline {}),
        CommandName::DismissOfflineRejection => dismiss_offline_rejection(state),
    }
}

/// Whether the palette offers `name` at all.
pub const fn offered(name: CommandName) -> bool {
    !matches!(name, CommandName::OpenPalette | CommandName::RestoreDraft)
}

/// One row of the palette.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    /// What choosing it does.
    pub target: Target,
    /// Main label.
    pub title: String,
    /// Dimmed second label (category, account, sender).
    pub detail: String,
    /// Shortcut hint.
    pub keys: Option<String>,
}

/// A run of rows under one caption ([`Palette::sections`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// The caption: `Recent`, a command category, `Mailboxes` or `Threads`.
    pub title: &'static str,
    /// The first row.
    pub start: usize,
    /// One past the last row.
    pub end: usize,
}

/// What a row stands for.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// A registry command.
    Command(CommandName),
    /// Go to a mailbox.
    Mailbox(MailboxId),
    /// Open a thread.
    Thread(ThreadId),
    /// Search for the typed text.
    Search(String),
    /// *Make a rule from this message* (SET-5): a flow of the front-ends, not a registry
    /// command; it ends in `save_rule`.
    RuleFromMessage,
    /// An answer to the current second step.
    Choice(Choice),
}

/// The first-step rows: available commands, mailboxes and recent threads.
pub fn root_rows(state: &AppState) -> Vec<Row> {
    root_rows_in(state, crate::i18n::current())
}

/// [`root_rows`] with the commands' titles and categories in `lang`.
pub fn root_rows_in(state: &AppState, lang: crate::i18n::Lang) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut specs = app_core::Command::specs();
    // Everyday commands first; the sort is stable, so the catalogue order holds within a group.
    specs.sort_by_key(|spec| match spec.category {
        Category::Mail => 0,
        Category::Compose => 1,
        Category::Navigation => 2,
        Category::Account => 3,
        Category::App => 4,
    });
    for spec in specs {
        let Some(name) = CommandName::from_name(spec.name) else {
            continue;
        };
        if offered(name) && (spec.available)(state) {
            rows.push(Row {
                target: Target::Command(name),
                title: crate::i18n::title_in(lang, name).to_owned(),
                detail: crate::i18n::text(lang, crate::i18n::category_key(spec.category))
                    .to_owned(),
                keys: crate::keymap::keys_for(&state.settings, name)
                    .into_iter()
                    .next(),
            });
        }
    }
    if rule_source(state).is_some() {
        // At the end of the Mail commands, so that it shows in their section.
        let at = rows
            .iter()
            .position(
                |r| matches!(r.target, Target::Command(n) if n.spec().category != Category::Mail),
            )
            .unwrap_or(rows.len());
        rows.insert(
            at,
            Row {
                target: Target::RuleFromMessage,
                title: crate::i18n::text(lang, Key::MakeRuleFromMessage).to_owned(),
                detail: crate::i18n::text(lang, crate::i18n::category_key(Category::Mail))
                    .to_owned(),
                keys: None,
            },
        );
    }
    for mailbox in listing::mailboxes(state, None) {
        let account = state
            .accounts
            .get(&mailbox.account)
            .map(|a| a.display_name.clone())
            .unwrap_or_default();
        let current = current_account(state) == Some(mailbox.account);
        let keys = GO_TO
            .iter()
            .find(|(_, role)| current && mailbox.role == Some(*role))
            .map(|(letter, _)| format!("g {letter}"));
        rows.push(Row {
            target: Target::Mailbox(mailbox.id),
            title: crate::i18n::tr(lang, Key::GoTo, &[("name", &mailbox_name(mailbox))]),
            detail: account,
            keys,
        });
    }
    for (title, detail, id) in recent_threads(state) {
        rows.push(Row {
            target: Target::Thread(id),
            title,
            detail,
            keys: None,
        });
    }
    rows
}

fn recent_threads(state: &AppState) -> Vec<(String, String, ThreadId)> {
    let mut threads: Vec<_> = state.threads.values().collect();
    threads.sort_by(|a, b| {
        b.last_date_ms
            .cmp(&a.last_date_ms)
            .then_with(|| a.id.cmp(&b.id))
    });
    threads
        .into_iter()
        .take(RECENT_THREADS)
        .map(|t| {
            let summary = ThreadSummary::of(state, t);
            let subject = if t.subject.trim().is_empty() {
                crate::i18n::s(Key::NoSubject)
            } else {
                &t.subject
            };
            (subject.to_owned(), format::names(&summary.senders), t.id)
        })
        .collect()
}

/// The rows of a second step.
pub fn ask_rows(state: &AppState, kind: &AskKind, query: &str) -> Vec<Row> {
    let row = |choice: Choice, title: String, detail: String| Row {
        target: Target::Choice(choice),
        title,
        detail,
        keys: None,
    };
    match kind {
        AskKind::Mailboxes(account) => listing::mailboxes(state, *account)
            .into_iter()
            .map(|m| {
                let owner = state
                    .accounts
                    .get(&m.account)
                    .map(|a| a.display_name.clone())
                    .unwrap_or_default();
                row(Choice::Mailbox(m.id), mailbox_name(m), owner)
            })
            .collect(),
        AskKind::Threads => {
            let mut ids = targets(state);
            for id in listing::visible_threads(state) {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            let mut rows: Vec<Row> = ids
                .into_iter()
                .filter_map(|id| state.threads.get(&id))
                .map(|t| {
                    let summary = ThreadSummary::of(state, t);
                    row(
                        Choice::Thread(t.id),
                        t.subject.clone(),
                        format::names(&summary.senders),
                    )
                })
                .collect();
            for (title, detail, id) in recent_threads(state) {
                if !rows
                    .iter()
                    .any(|r| r.target == Target::Choice(Choice::Thread(id)))
                {
                    rows.push(row(Choice::Thread(id), title, detail));
                }
            }
            rows
        }
        AskKind::Drafts { scheduled } => state
            .drafts
            .values()
            .filter(|d| {
                if *scheduled {
                    d.send_at.is_some() && !d.sending
                } else {
                    !d.sending
                }
            })
            .map(|d| {
                let to: Vec<&app_core::Addr> = d.to.iter().collect();
                let subject = if d.subject.trim().is_empty() {
                    crate::i18n::s(Key::NoSubject).to_owned()
                } else {
                    d.subject.clone()
                };
                row(
                    Choice::Draft(d.id),
                    subject,
                    crate::i18n::f(Key::ToList, &[("to", &format::names(&to))]),
                )
            })
            .collect(),
        AskKind::Accounts => state
            .accounts
            .values()
            .map(|a| {
                row(
                    Choice::Account(a.id),
                    a.display_name.clone(),
                    a.email.clone(),
                )
            })
            .collect(),
        AskKind::Approvals => state
            .approvals
            .values()
            .map(|approval| {
                let draft = state.drafts.get(&approval.draft);
                let subject = draft
                    .map(|d| d.subject.trim())
                    .filter(|subject| !subject.is_empty())
                    .unwrap_or(crate::i18n::s(Key::NoSubject))
                    .to_owned();
                let to: Vec<&app_core::Addr> =
                    draft.map(|d| d.to.iter().collect()).unwrap_or_default();
                row(
                    Choice::Approval(approval.id),
                    subject,
                    crate::i18n::f(Key::ToList, &[("to", &format::names(&to))]),
                )
            })
            .collect(),
        AskKind::Ops => state
            .outbox
            .values()
            .map(|op| {
                let what = match &op.op {
                    app_core::RemoteOp::SetFlag {
                        flag,
                        value,
                        messages,
                    } => crate::i18n::f(
                        if *value {
                            Key::SetFlagOn
                        } else {
                            Key::ClearFlagOn
                        },
                        &[
                            ("flag", flag_name(*flag)),
                            ("n", &messages.len().to_string()),
                        ],
                    ),
                    app_core::RemoteOp::Move { to, messages, .. } => format!(
                        "move {} message(s) to {}",
                        messages.len(),
                        state
                            .mailboxes
                            .get(to)
                            .map_or_else(String::new, mailbox_name)
                    ),
                    app_core::RemoteOp::Copy { to, copies } => format!(
                        "copy {} message(s) to {}",
                        copies.len(),
                        state
                            .mailboxes
                            .get(to)
                            .map_or_else(String::new, mailbox_name)
                    ),
                    app_core::RemoteOp::FlagMailbox {
                        mailbox,
                        flag,
                        value,
                    } => crate::i18n::f(
                        if *value {
                            Key::SetFlagAll
                        } else {
                            Key::ClearFlagAll
                        },
                        &[
                            ("flag", flag_name(*flag)),
                            (
                                "mailbox",
                                &state
                                    .mailboxes
                                    .get(mailbox)
                                    .map_or_else(String::new, mailbox_name),
                            ),
                        ],
                    ),
                    app_core::RemoteOp::EmptyMailbox { mailbox } => crate::i18n::f(
                        Key::EmptyMailboxOp,
                        &[(
                            "mailbox",
                            &state
                                .mailboxes
                                .get(mailbox)
                                .map_or_else(String::new, mailbox_name),
                        )],
                    ),
                };
                let detail = op
                    .last_error
                    .clone()
                    .unwrap_or_else(|| format!("{:?}", op.state).to_lowercase());
                row(Choice::Op(op.id), what, detail)
            })
            .collect(),
        AskKind::Settings => SettingKey::ALL
            .iter()
            .map(|key| {
                row(
                    Choice::Setting(*key),
                    key.as_str().to_owned(),
                    format!("{} (range {})", key.get(&state.settings), key.allowed()),
                )
            })
            .collect(),
        AskKind::Languages => crate::i18n::languages(crate::i18n::current())
            .iter()
            .map(|(value, name)| row(Choice::Language(*value), (*name).to_owned(), String::new()))
            .collect(),
        AskKind::Panes => Pane::ALL
            .iter()
            .filter(|pane| **pane == Pane::Sidebar || state.view.can_focus(**pane))
            .map(|pane| row(Choice::Pane(*pane), pane.as_str().to_owned(), String::new()))
            .collect(),
        AskKind::Rules => state
            .synced
            .settings
            .live_rules()
            .map(|(id, rule)| {
                row(
                    Choice::Rule(id),
                    rule.name.clone(),
                    crate::i18n::s(if rule.enabled {
                        Key::RuleOn
                    } else {
                        Key::RuleOff
                    })
                    .to_owned(),
                )
            })
            .collect(),
        AskKind::Options(items) => items
            .iter()
            .zip(0_u32..)
            .map(|((title, detail), i)| row(Choice::Index(i), title.clone(), detail.clone()))
            .collect(),
        AskKind::Attachments(draft) => state
            .drafts
            .get(draft)
            .map(|d| {
                d.attachments
                    .iter()
                    .zip(0_u32..)
                    .map(|(a, i)| row(Choice::Index(i), a.name.clone(), a.path.clone()))
                    .collect()
            })
            .unwrap_or_default(),
        AskKind::Text(hint) => {
            if query.trim().is_empty() {
                vec![Row {
                    target: Target::Choice(Choice::Text(String::new())),
                    title: crate::i18n::s(Key::TypeThenEnter).to_owned(),
                    detail: hint.clone(),
                    keys: None,
                }]
            } else {
                vec![row(
                    Choice::Text(query.to_owned()),
                    crate::i18n::f(Key::Use, &[("query", query)]),
                    hint.clone(),
                )]
            }
        }
        AskKind::Confirm(what) => vec![
            row(
                Choice::Yes,
                what.clone(),
                crate::i18n::s(Key::CannotBeUndone).to_owned(),
            ),
            row(
                Choice::Text(String::new()),
                crate::i18n::s(Key::Cancel).to_owned(),
                String::new(),
            ),
        ],
    }
}

/// `rows` that match `query` (in the title or the detail), best first: title matches before
/// detail-only matches (all rows, in order, for an empty query).
pub fn filter(rows: Vec<Row>, query: &str, matcher: &mut Matcher) -> Vec<Row> {
    let query = query.trim();
    if query.is_empty() {
        return rows;
    }
    let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
    let mut buf = Vec::new();
    let mut scored: Vec<(bool, u32, usize, Row)> = rows
        .into_iter()
        .enumerate()
        .filter_map(|(i, row)| {
            let haystack = format!("{} {}", row.title, row.detail);
            let score = pattern.score(Utf32Str::new(&haystack, &mut buf), matcher)?;
            let in_title = pattern
                .score(Utf32Str::new(&row.title, &mut buf), matcher)
                .is_some();
            Some((in_title, score, i, row))
        })
        .collect();
    // Rows whose title matches come before rows that match only through their detail ("Compose"
    // before "Send", whose category is Compose); equal scores: the shorter title is the closer
    // match ("Move to…" before "Move to Trash").
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then(b.1.cmp(&a.1))
            .then(a.3.title.chars().count().cmp(&b.3.title.chars().count()))
            .then(a.2.cmp(&b.2))
    });
    scored.into_iter().map(|(_, _, _, row)| row).collect()
}

/// What choosing a row led to.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Chosen {
    /// Submit these as user commands, in order (the last one closes the palette).
    pub commands: Vec<Command>,
    /// Open the account wizard (adding an account needs a password form).
    pub wizard: bool,
    /// Open the password form for this account.
    pub password: Option<app_core::AccountId>,
    /// Open the credentials dialog of this account (RES-5).
    pub device_login: Option<app_core::AccountId>,
    /// The new step is a path for these files ([`Ask::files`]).
    pub files: Option<Files>,
}

/// The state of an open palette: the query, the highlighted row and the current second step.
/// A front-end draws it and feeds it the keys; closing is the engine's (`close_palette`).
pub struct Palette {
    query: String,
    selected: usize,
    step: Option<Ask>,
    matcher: Matcher,
    /// Commands chosen in this session: how often, and when (a count of choices).
    uses: Vec<Use>,
    /// Choices made so far.
    clock: u32,
}

/// How often and how lately a command was chosen in the palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Use {
    name: CommandName,
    count: u32,
    last: u32,
}

/// Commands remembered for frecency.
const MAX_USES: usize = 32;

impl Default for Palette {
    fn default() -> Self {
        Self {
            query: String::new(),
            selected: 0,
            step: None,
            matcher: Matcher::new(Config::DEFAULT),
            uses: Vec::new(),
            clock: 0,
        }
    }
}

impl fmt::Debug for Palette {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Palette")
            .field("query", &self.query)
            .field("selected", &self.selected)
            .field("step", &self.step)
            .finish_non_exhaustive()
    }
}

impl Palette {
    /// Starts at a second step (a key binding whose command needs an argument).
    pub fn open_at(&mut self, step: Ask) {
        self.step = Some(step);
        self.query.clear();
        self.selected = 0;
    }

    /// The typed text.
    pub fn query(&self) -> &str {
        &self.query
    }

    /// Replaces the typed text; the cursor goes back to the best match.
    pub fn set_query(&mut self, query: impl Into<String>) {
        self.query = query.into();
        self.selected = 0;
    }

    /// The typed text, for an input widget that edits it in place. Call [`Palette::reset_cursor`]
    /// when it changed.
    pub fn query_mut(&mut self) -> &mut String {
        &mut self.query
    }

    /// Moves the cursor back to the first row.
    pub fn reset_cursor(&mut self) {
        self.selected = 0;
    }

    /// The highlighted row's index (clamp it with [`Palette::clamp`] after the rows changed).
    pub const fn selected(&self) -> usize {
        self.selected
    }

    /// Keeps the cursor within `len` rows.
    pub fn clamp(&mut self, len: usize) {
        self.selected = self.selected.min(len.saturating_sub(1));
    }

    /// Moves the cursor by `step` rows within `len`.
    pub fn move_by(&mut self, step: isize, len: usize) {
        self.selected = self.selected.saturating_add_signed(step);
        self.clamp(len);
    }

    /// The current second step, if any.
    pub const fn step(&self) -> Option<&Ask> {
        self.step.as_ref()
    }

    /// The input's placeholder: the free-text hint, `Filter…` or the root prompt.
    pub fn hint(&self) -> String {
        match &self.step {
            Some(Ask {
                kind: AskKind::Text(hint),
                ..
            }) => hint.clone(),
            Some(_) => crate::i18n::s(Key::Filter).to_owned(),
            None => crate::i18n::s(Key::TypeACommandOrSearch).to_owned(),
        }
    }

    /// Escape: leaves a second step for the command list. Returns `false` at the top level,
    /// where Escape closes the palette (`close_palette`).
    pub fn back(&mut self) -> bool {
        if self.step.is_none() {
            return false;
        }
        self.step = None;
        self.query.clear();
        self.selected = 0;
        true
    }

    /// How much `name` was used lately: its count, halved for every 8 choices since its last
    /// use (0 if never).
    fn frecency(&self, name: CommandName) -> u32 {
        self.uses.iter().find(|u| u.name == name).map_or(0, |u| {
            let age = self.clock.saturating_sub(u.last) / 8;
            (u.count * 8) >> age.min(31)
        })
    }

    /// Remembers that `name` was chosen.
    fn record(&mut self, name: CommandName) {
        self.clock = self.clock.saturating_add(1);
        let clock = self.clock;
        match self.uses.iter_mut().find(|u| u.name == name) {
            Some(used) => {
                used.count = used.count.saturating_add(1);
                used.last = clock;
            }
            None => {
                self.uses.push(Use {
                    name,
                    count: 1,
                    last: clock,
                });
                if self.uses.len() > MAX_USES {
                    // Forget the least recently used.
                    if let Some(oldest) = self
                        .uses
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, u)| u.last)
                        .map(|(i, _)| i)
                    {
                        self.uses.remove(oldest);
                    }
                }
            }
        }
    }

    /// Puts the commands used lately first (stable among equals): with no query, by frecency;
    /// with one, among rows that match equally well (title or detail) by frecency first.
    fn by_frecency(&self, rows: Vec<Row>, query: &str) -> Vec<Row> {
        if self.uses.is_empty() {
            return rows;
        }
        let rank = |row: &Row| match row.target {
            Target::Command(name) => self.frecency(name),
            _ => 0,
        };
        let mut rows: Vec<(usize, Row)> = rows.into_iter().enumerate().collect();
        if query.trim().is_empty() {
            rows.sort_by(|a, b| rank(&b.1).cmp(&rank(&a.1)).then(a.0.cmp(&b.0)));
        } else {
            // Only among the best matches, so that a typed command name still wins.
            let best = rows.first().map(|(_, r)| r.title.to_lowercase());
            let query = query.trim().to_lowercase();
            let exact = best.is_some_and(|t| t.starts_with(&query));
            if !exact {
                let head = rows.len().min(5);
                rows[..head].sort_by(|a, b| rank(&b.1).cmp(&rank(&a.1)).then(a.0.cmp(&b.0)));
            }
        }
        rows.into_iter().map(|(_, row)| row).collect()
    }

    /// The sections of `rows` (from [`Self::rows`]) under captions, for an empty query on the
    /// first step: *Recent* (the commands used before, as frecency put them first), then one
    /// section per command category, *Mailboxes* and *Threads*. With a query or in a second
    /// step the rows are one ranked list, and this is empty. The rows keep their order, so the
    /// cursor still walks every row.
    pub fn sections(&self, rows: &[Row]) -> Vec<Section> {
        if self.step.is_some() || !self.query.trim().is_empty() {
            return Vec::new();
        }
        let key = |i: usize, row: &Row| -> &'static str {
            match &row.target {
                Target::Command(name) => {
                    if i < self.recent_head(rows) {
                        crate::i18n::s(Key::Recent)
                    } else {
                        crate::i18n::s(crate::i18n::category_key(name.spec().category))
                    }
                }
                Target::RuleFromMessage => {
                    crate::i18n::s(crate::i18n::category_key(Category::Mail))
                }
                Target::Mailbox(_) => crate::i18n::s(Key::Mailboxes),
                Target::Thread(_) => crate::i18n::s(Key::Threads),
                Target::Search(_) | Target::Choice(_) => "",
            }
        };
        let mut out: Vec<Section> = Vec::new();
        for (i, row) in rows.iter().enumerate() {
            let title = key(i, row);
            match out.last_mut() {
                Some(last) if last.title == title => last.end = i + 1,
                _ => out.push(Section {
                    title,
                    start: i,
                    end: i + 1,
                }),
            }
        }
        out
    }

    /// How many leading rows frecency put first (commands used before).
    fn recent_head(&self, rows: &[Row]) -> usize {
        rows.iter()
            .take_while(|row| match row.target {
                Target::Command(name) => self.frecency(name) > 0,
                _ => false,
            })
            .count()
    }

    /// The highlighted row's help: the first sentence of its command's doc comment.
    pub fn help(rows: &[Row], selected: usize) -> Option<String> {
        let Target::Command(name) = rows.get(selected)?.target else {
            return None;
        };
        let first: String = crate::i18n::help(name).chars().take(200).collect();
        (!first.is_empty()).then_some(first)
    }

    /// The rows shown for the current step and query.
    pub fn rows(&mut self, state: &AppState) -> Vec<Row> {
        match &self.step {
            Some(step) => {
                let rows = ask_rows(state, &step.kind, &self.query);
                if matches!(step.kind, AskKind::Text(_)) {
                    rows
                } else {
                    filter(rows, &self.query, &mut self.matcher)
                }
            }
            None => {
                let rows = filter(root_rows(state), &self.query, &mut self.matcher);
                let mut rows = self.by_frecency(rows, &self.query.clone());
                let query = self.query.trim();
                if !query.is_empty() {
                    rows.push(Row {
                        target: Target::Search(query.to_owned()),
                        title: crate::i18n::f(Key::SearchMailFor, &[("query", query)]),
                        detail: crate::i18n::s(Key::Navigation).to_owned(),
                        keys: Some("/".to_owned()),
                    });
                }
                rows
            }
        }
    }

    /// Chooses `target`: the commands to submit, or the next step (kept here).
    pub fn choose(&mut self, state: &AppState, target: Target) -> Chosen {
        let flow = match target {
            Target::Command(name) => {
                self.record(name);
                flow(name, state)
            }
            Target::Mailbox(id) => Flow::Run(Command::OpenMailbox { id }),
            Target::Thread(id) => Flow::Run(Command::OpenThread { id }),
            Target::Search(query) => Flow::Run(Command::SetSearch { query }),
            Target::RuleFromMessage => rule_from_message(state),
            Target::Choice(choice) => match &self.step {
                Some(step) => step.answer(state, choice),
                None => Flow::Hidden,
            },
        };
        if !matches!(flow, Flow::Ask(_)) {
            // The flow ended; the palette closes once `close_palette` is through.
            self.step = None;
            self.query.clear();
            self.selected = 0;
        }
        let close = Command::ClosePalette {};
        match flow {
            Flow::Run(cmd) => {
                let commands = if cmd == close {
                    vec![cmd]
                } else {
                    vec![cmd, close]
                };
                Chosen {
                    commands,
                    ..Chosen::default()
                }
            }
            Flow::Ask(next) => {
                let files = next.files;
                self.step = Some(next);
                self.query.clear();
                self.selected = 0;
                Chosen {
                    files,
                    ..Chosen::default()
                }
            }
            Flow::Wizard => Chosen {
                commands: vec![close],
                wizard: true,
                ..Chosen::default()
            },
            Flow::Password(account) => Chosen {
                commands: vec![close],
                password: Some(account),
                ..Chosen::default()
            },
            Flow::DeviceLogin(account) => Chosen {
                commands: vec![close],
                device_login: Some(account),
                ..Chosen::default()
            },
            // A cancelled or empty answer ends the flow. No palette flow leads to the servers or
            // the addresses form (only the account's actions do).
            Flow::Servers(_) | Flow::Addresses(_) | Flow::Hidden => Chosen {
                commands: vec![close],
                ..Chosen::default()
            },
        }
    }
}

/// A flag's name in the current language.
fn flag_name(flag: app_core::FlagKind) -> &'static str {
    crate::i18n::s(match flag {
        app_core::FlagKind::Seen => Key::ReadFlag,
        app_core::FlagKind::Flagged => Key::StarredX,
        app_core::FlagKind::Pinned => Key::PinnedX,
    })
}
