//! What a paired device of a dail server may see and touch (ADR 0017, Amendment 1, SRV-16): the
//! projection of the server's state on a device's [`AccountScope`] ([`scope_state`]), the
//! device's scope ([`device_scope`]), and which accounts a command reaches
//! ([`Command::account_reach`]).
//!
//! The server enforces the scope with these: the engine refuses a command from a device whose
//! reach is not within its scope (`error_015_outside_device_scope`) and answers its queries from
//! the projection; the runtime sends the device only the projection (`state`, `watch`, `blob`).
//!
//! Every field of [`AppState`] is decided here, by exhaustive destructuring (a new field does
//! not compile until it is decided):
//!
//! - an account's `login` (its username) is left out for every device, whatever its scope
//!   (ADR 0017, Amendment 3): a device never gets one from the server;
//! - the keyed mail collections (`accounts`, `mailboxes`, `messages`, `threads`, `drafts`,
//!   `outbox`, `approvals`) keep the entries of the accounts in the scope;
//! - `devices` keeps every device (a user device lists them to revoke one), each one's `only`
//!   scope cut to the accounts in this scope, so no ID of another account shows;
//! - `settings` is the server's for everyone, but for the settings account, the pinned and the
//!   hidden mailboxes, which name accounts: those outside the scope are left out;
//! - `status`: the per-account parts (`sync`, `searches`, `cert_offers`) and those naming a
//!   mailbox, message or draft (`bodies_in_flight`, `drafts_saving`, `backfilling`,
//!   `fetching`, the hits of `index_searches`, `saves`) keep what the scope holds; the rest is
//!   server-wide (`keyring_error`, `next_poll_ms`, `discovery`, `serve_error`, `serve`) or
//!   device-local and never sent (`persist_error`, `compaction`, `quarantined`, `metered`,
//!   `revoked_by`);
//! - `synced`: the document (theme, shared preferences, rules) is server-wide; the account it
//!   was read from (`source`, `copy`, `pulling_from`) only shows when it is in the scope;
//! - `view` starts empty (a device's view is its own); `update`, `link` and `revision` are
//!   kept (the first two are device-local and never sent).

use std::collections::BTreeSet;

use crate::command::Command;
use crate::ids::{AccountId, DeviceId, DraftId, MailboxId, MessageId, ThreadId};
use crate::link::AccountScope;
use crate::message::BodyState;
use crate::state::{AppState, StatusState, ViewState};
use crate::synced::SyncedState;

/// The scope of `device` in `state` (`state.devices`). A device the state does not know (revoked
/// meanwhile) carries no account.
pub fn device_scope(state: &AppState, device: DeviceId) -> AccountScope {
    state.devices.get(&device).map_or_else(
        || AccountScope::Only(BTreeSet::new()),
        |device| device.accounts.clone(),
    )
}

/// `state` as a device with `scope` may see it: only its accounts and what belongs to them (see
/// the module documentation for every field), and never a username ([`crate::Account::login`]),
/// also for `All`.
pub fn scope_state(state: &AppState, scope: &AccountScope) -> AppState {
    let mut state = carried_state(state, scope);
    for account in state.accounts.values_mut() {
        account.login = None;
    }
    state
}

/// [`scope_state`] with the usernames, for the engine's own use: what it runs for a device's
/// query logs in with them. Never sent. `All` gives `state` unchanged.
pub(crate) fn carried_state(state: &AppState, scope: &AccountScope) -> AppState {
    let AccountScope::Only(carried) = scope else {
        return state.clone();
    };
    let has = |account: &AccountId| carried.contains(account);
    let AppState {
        accounts,
        mailboxes,
        messages,
        threads,
        drafts,
        outbox,
        approvals,
        devices,
        view: _,
        settings,
        status,
        update,
        synced,
        link,
        revision,
    } = state;
    let mailboxes: indexmap::IndexMap<_, _> = mailboxes
        .iter()
        .filter(|(_, mailbox)| has(&mailbox.account))
        .map(|(id, mailbox)| (*id, mailbox.clone()))
        .collect();
    let messages = messages.filtered(|message| has(&message.account));
    let drafts: indexmap::IndexMap<_, _> = drafts
        .iter()
        .filter(|(_, draft)| has(&draft.account))
        .map(|(id, draft)| (*id, draft.clone()))
        .collect();
    let mut settings = settings.clone();
    settings.pinned_mailboxes.retain(|key| has(&key.account));
    settings.hidden_mailboxes.retain(|key| has(&key.account));
    settings.settings_account = settings.settings_account.filter(has);
    let status = scope_status(
        status,
        carried,
        &|id: &MailboxId| mailboxes.contains_key(id),
        &|id: &MessageId| messages.contains_key(id),
        &|id: &DraftId| drafts.contains_key(id),
    );
    let synced = scope_synced(synced, carried, &|id: &MailboxId| {
        mailboxes.contains_key(id)
    });
    AppState {
        accounts: accounts
            .iter()
            .filter(|(id, _)| has(id))
            .map(|(id, account)| (*id, account.clone()))
            .collect(),
        threads: threads.filtered(|thread| has(&thread.account)),
        outbox: outbox
            .iter()
            .filter(|(_, op)| has(&op.account))
            .map(|(id, op)| (*id, op.clone()))
            .collect(),
        approvals: approvals
            .iter()
            .filter(|(_, approval)| has(&approval.account))
            .map(|(id, approval)| (*id, approval.clone()))
            .collect(),
        devices: devices
            .iter()
            .map(|(id, device)| {
                let mut device = device.clone();
                if let AccountScope::Only(ids) = &mut device.accounts {
                    ids.retain(has);
                }
                (*id, device)
            })
            .collect(),
        view: ViewState::default(),
        settings,
        status,
        update: update.clone(),
        synced,
        link: link.clone(),
        revision: *revision,
        mailboxes,
        messages,
        drafts,
    }
}

/// The status a device with the accounts `carried` sees.
fn scope_status(
    status: &StatusState,
    carried: &BTreeSet<AccountId>,
    mailbox: &dyn Fn(&MailboxId) -> bool,
    message: &dyn Fn(&MessageId) -> bool,
    draft: &dyn Fn(&DraftId) -> bool,
) -> StatusState {
    let StatusState {
        persist_error,
        keyring_error,
        sync,
        next_poll_ms,
        bodies_in_flight,
        drafts_saving,
        searches,
        backfilling,
        fetching,
        index_searches,
        discovery,
        compaction,
        saves,
        quarantined,
        metered,
        cert_offers,
        serve_error,
        serve,
        revoked_by,
    } = status;
    StatusState {
        persist_error: persist_error.clone(),
        keyring_error: keyring_error.clone(),
        sync: sync
            .iter()
            .filter(|(id, _)| carried.contains(id))
            .map(|(id, sync)| (*id, sync.clone()))
            .collect(),
        next_poll_ms: *next_poll_ms,
        bodies_in_flight: bodies_in_flight
            .iter()
            .filter(|id| message(id))
            .copied()
            .collect(),
        drafts_saving: drafts_saving
            .iter()
            .filter(|id| draft(id))
            .copied()
            .collect(),
        searches: searches
            .iter()
            .filter(|search| carried.contains(&search.account))
            .cloned()
            .collect(),
        backfilling: backfilling
            .iter()
            .filter(|id| mailbox(id))
            .copied()
            .collect(),
        fetching: fetching.iter().filter(|id| mailbox(id)).copied().collect(),
        index_searches: index_searches
            .iter()
            .map(|search| {
                let mut search = search.clone();
                search.hits.retain(|id| message(id));
                search
            })
            .collect(),
        discovery: discovery.clone(),
        compaction: compaction.clone(),
        saves: saves
            .iter()
            .filter(|save| message(&save.message))
            .cloned()
            .collect(),
        quarantined: quarantined.clone(),
        metered: *metered,
        cert_offers: cert_offers
            .iter()
            .filter(|offer| carried.contains(&offer.account))
            .cloned()
            .collect(),
        serve_error: serve_error.clone(),
        serve: serve.clone(),
        revoked_by: revoked_by.clone(),
    }
}

/// The settings sync a device with the accounts `carried` sees: the account it reads from only
/// when carried.
fn scope_synced(
    synced: &SyncedState,
    carried: &BTreeSet<AccountId>,
    mailbox: &dyn Fn(&MailboxId) -> bool,
) -> SyncedState {
    let SyncedState {
        settings,
        source,
        copy,
        pulled_ms,
        pushed_ms,
        pulling,
        pulling_from,
        pushing,
        dirty,
        error,
    } = synced;
    let source_carried = source.is_some_and(|id| carried.contains(&id));
    SyncedState {
        settings: settings.clone(),
        source: source.filter(|_| source_carried),
        copy: copy.filter(|_| source_carried),
        pulled_ms: *pulled_ms,
        pushed_ms: *pushed_ms,
        pulling: *pulling,
        pulling_from: pulling_from.filter(|id| carried.contains(id)),
        pushing: *pushing,
        dirty: *dirty,
        error: error.clone().map(|mut issue| {
            issue.mailbox = issue.mailbox.filter(|id| mailbox(id));
            issue
        }),
    }
}

/// Whether a device with `scope` may read the blob `blob` (a raw message body): a message of an
/// account it carries has it as its body. `All` may read any.
pub fn carries_blob(state: &AppState, scope: &AccountScope, blob: &str) -> bool {
    scope.is_all()
        || state.messages.values().any(|message| {
            scope.includes(message.account)
                && matches!(&message.body, BodyState::Fetched { blob: id } if id == blob)
        })
}

/// The accounts a command reaches in a state ([`Command::account_reach`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountReach {
    /// The accounts it names, directly or through a mailbox, thread, message, draft, pending
    /// op, approval or folder of theirs.
    pub accounts: BTreeSet<AccountId>,
    /// It names an ID the state does not hold, so its account is unknown.
    pub unknown: bool,
    /// It acts on every account at once: a sorting rule runs on all of them.
    pub every: bool,
}

impl AccountReach {
    /// Whether a device with `scope` may run the command: `All` may run anything; an `only`
    /// scope needs every named account in it, no unknown ID (so an ID outside the scope and one
    /// that does not exist are refused alike, and the refusal tells nothing about the other
    /// accounts) and, for a command on every account, every account of `state` in it.
    pub fn within(&self, scope: &AccountScope, state: &AppState) -> bool {
        let AccountScope::Only(carried) = scope else {
            return true;
        };
        !self.unknown
            && self.accounts.is_subset(carried)
            && (!self.every || state.accounts.keys().all(|id| carried.contains(id)))
    }

    /// The union of two reaches.
    pub fn union(mut self, other: Self) -> Self {
        self.accounts.extend(other.accounts);
        self.unknown |= other.unknown;
        self.every |= other.every;
        self
    }

    fn account(&mut self, state: &AppState, id: AccountId) {
        if state.accounts.contains_key(&id) {
            self.accounts.insert(id);
        } else {
            self.unknown = true;
        }
    }

    fn mailbox(&mut self, state: &AppState, id: MailboxId) {
        match state.mailboxes.get(&id) {
            Some(mailbox) => {
                self.accounts.insert(mailbox.account);
            }
            None => self.unknown = true,
        }
    }

    fn thread(&mut self, state: &AppState, id: ThreadId) {
        match state.threads.get(&id) {
            Some(thread) => {
                self.accounts.insert(thread.account);
            }
            None => self.unknown = true,
        }
    }

    fn message(&mut self, state: &AppState, id: MessageId) {
        match state.messages.get(&id) {
            Some(message) => {
                self.accounts.insert(message.account);
            }
            None => self.unknown = true,
        }
    }

    fn draft(&mut self, state: &AppState, id: DraftId) {
        match state.drafts.get(&id) {
            Some(draft) => {
                self.accounts.insert(draft.account);
            }
            None => self.unknown = true,
        }
    }

    fn threads_and_messages(&mut self, state: &AppState, threads: &[ThreadId], ids: &[MessageId]) {
        for id in threads {
            self.thread(state, *id);
        }
        for id in ids {
            self.message(state, *id);
        }
    }
}

impl Command {
    /// The accounts this command reaches in `state` (ADR 0017, Amendment 1): those it names
    /// directly or through one of their mailboxes, threads, messages, drafts, pending ops,
    /// approvals or folders. An exhaustive match, so a new command can't slip by.
    ///
    /// Not tied to an account (empty reach): settings, the device's own view and appearance,
    /// queries without an account filter (a device's are answered from what it carries),
    /// `add_account` (the new account joins the device's scope), `discover_servers`, the
    /// settings sync without an account (`push_settings`, `pull_settings {}`: the settings
    /// are the server's), `sync_now {}` and `retry_pending_ops {}` (the engine narrows them to
    /// the device's accounts), and the device and link commands. `start_pairing` and
    /// `set_device_accounts` name accounts but are the user's only: a user device may widen
    /// a scope (for it the scope is a choice, not a boundary), an agent can't submit them.
    /// `undo` and `redo` reach what the history step they would apply reaches; the engine
    /// adds it ([`crate::Engine`] keeps the history).
    ///
    /// On every account (`every`): saving, deleting and enabling a sorting rule, which runs on
    /// all of them.
    pub fn account_reach(&self, state: &AppState) -> AccountReach {
        let mut reach = AccountReach::default();
        match self {
            Self::TestAccount { id }
            | Self::UpdateAccount { id, .. }
            | Self::SetPassword { id, .. }
            | Self::RemoveAccount { id, .. }
            | Self::SetIdentity { account: id, .. }
            | Self::SetDeviceCredentials { account: id, .. }
            | Self::ForgetDeviceCredentials { account: id }
            | Self::RemoveIdentity { account: id, .. }
            | Self::TrustCertificate { account: id, .. }
            | Self::ForgetCertificate { account: id, .. }
            | Self::CreateFolder { account: id, .. }
            | Self::EmptyTrash { account: id, .. }
            | Self::EmptyJunk { account: id, .. }
            | Self::SetSettingsAccount { account: id }
            | Self::CreateDraft { account: id, .. }
            | Self::SyncNow { account: Some(id) }
            | Self::PullSettings { account: Some(id) }
            | Self::ListMailboxes { account: Some(id) }
            | Self::ListPendingOps { account: Some(id) }
            | Self::Search {
                account: Some(id), ..
            } => reach.account(state, *id),
            Self::FocusMailbox { id, account } => {
                if let Some(id) = id {
                    reach.mailbox(state, *id);
                }
                if let Some(account) = account {
                    reach.account(state, *account);
                }
            }
            Self::SetMailboxIdentity { mailbox: id, .. }
            | Self::RenameFolder { id, .. }
            | Self::DeleteFolder { id, .. }
            | Self::ApplyRules { mailbox: id }
            | Self::ListThreads { mailbox: id, .. }
            | Self::SetSyncWindow { mailbox: id, .. }
            | Self::OpenMailbox { id }
            | Self::PinMailbox { id }
            | Self::UnpinMailbox { id }
            | Self::HideMailbox { id }
            | Self::ShowMailbox { id }
            | Self::MarkMailboxRead { id } => reach.mailbox(state, *id),
            Self::SelectThreads { ids }
            | Self::CheckThreads { ids }
            | Self::UncheckThreads { ids } => {
                for id in ids {
                    reach.thread(state, *id);
                }
            }
            Self::OpenThread { id } | Self::GetThread { id, .. } => reach.thread(state, *id),
            Self::ExpandMessages { ids } | Self::CollapseMessages { ids } => {
                for id in ids {
                    reach.message(state, *id);
                }
            }
            Self::GetMessage { id, .. }
            | Self::ShowBodyAs { message: id, .. }
            | Self::SaveAttachments { message: id, .. }
            | Self::Reply { message: id, .. }
            | Self::ReplyAll { message: id, .. }
            | Self::Forward { message: id, .. }
            | Self::EditDraft { message: id } => reach.message(state, *id),
            Self::MarkRead { ids, messages }
            | Self::MarkUnread { ids, messages }
            | Self::Star { ids, messages }
            | Self::Unstar { ids, messages }
            | Self::PinThreads { ids, messages }
            | Self::UnpinThreads { ids, messages }
            | Self::ArchiveThreads { ids, messages }
            | Self::TrashThreads { ids, messages }
            | Self::MarkJunk { ids, messages }
            | Self::MarkNotJunk { ids, messages } => {
                reach.threads_and_messages(state, ids, messages);
            }
            Self::MoveThreads { ids, messages, to } => {
                reach.threads_and_messages(state, ids, messages);
                reach.mailbox(state, *to);
            }
            Self::RetryPendingOps { id: Some(id) } | Self::DiscardPendingOp { id } => {
                match state.outbox.get(id) {
                    Some(op) => {
                        reach.accounts.insert(op.account);
                    }
                    None => reach.unknown = true,
                }
            }
            Self::SetDraftFrom { id, .. }
            | Self::UpdateDraft { id, .. }
            | Self::DiscardDraft { id, .. }
            | Self::AttachFile { draft: id, .. }
            | Self::RemoveAttachment { draft: id, .. }
            | Self::SendDraft { id }
            | Self::CancelSend { id }
            | Self::OpenComposer { id } => reach.draft(state, *id),
            Self::RestoreDraft { draft } => reach.account(state, draft.account),
            Self::ApproveRequest { id } | Self::RejectRequest { id } => {
                match state.approvals.get(id) {
                    Some(approval) => {
                        reach.accounts.insert(approval.account);
                    }
                    None => reach.unknown = true,
                }
            }
            Self::CollapseFolders { keys } | Self::ExpandFolders { keys } => {
                for key in keys {
                    reach.account(state, key.account);
                }
            }
            Self::SaveRule { .. } | Self::DeleteRule { .. } | Self::EnableRule { .. } => {
                reach.every = true;
            }
            Self::GetSettings {}
            | Self::SetSetting { .. }
            | Self::SetKeybinding { .. }
            | Self::SetKeyPreset { .. }
            | Self::SetTheme { .. }
            | Self::Undo {}
            | Self::Redo {}
            | Self::OpenPalette {}
            | Self::ClosePalette {}
            | Self::AddAccount { .. }
            | Self::DiscoverServers { .. }
            | Self::SyncNow { account: None }
            | Self::PullSettings { account: None }
            | Self::PushSettings {}
            | Self::ListRules {}
            | Self::ListMailboxes { account: None }
            | Self::OpenUnifiedInbox {}
            | Self::CloseThread {}
            | Self::ShowImagesFrom { .. }
            | Self::HideImagesFrom { .. }
            | Self::ListPendingOps { account: None }
            | Self::RetryPendingOps { id: None }
            | Self::ListContacts { .. }
            | Self::Search { account: None, .. }
            | Self::SetSearch { .. }
            | Self::ClearSearch {}
            | Self::CloseComposer {}
            | Self::OpenSettings { .. }
            | Self::CloseSettings {}
            | Self::FocusPane { .. }
            | Self::SetListFilter { .. }
            | Self::ClearFocus {}
            | Self::ToggleSidebar {}
            | Self::CompactStore {}
            | Self::GetView {}
            | Self::CheckForUpdates {}
            | Self::DownloadUpdate {}
            | Self::InstallUpdate { .. }
            | Self::SkipUpdateVersion { .. }
            | Self::SetUpdatePolicy { .. }
            | Self::ListApprovals {}
            | Self::ListDevices {}
            | Self::StartPairing { .. }
            | Self::RevokeDevice { .. }
            | Self::SetDeviceAccounts { .. }
            | Self::ConnectServer { .. }
            | Self::TrustServer { .. }
            | Self::DisconnectServer { .. }
            | Self::RetryOffline {}
            | Self::DismissOfflineRejection { .. } => {}
        }
        reach
    }
}
