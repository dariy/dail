//! The return from direct mode (ADR 0017, Amendment 3, RES-4): the dail server answers again, and
//! each direct account goes back to it step by step.
//!
//! 1. `finish`: the device's ops and sends reach the mail servers. An op that has not after
//!    [`RETURN_STEP_MS`] becomes an entry of `link.rejected`; a send is always waited for,
//!    because it may have left.
//! 2. `server`: the runtime has the dail server sync the account, then takes a snapshot. With it
//!    the engine knows which drafts the server has, and puts what this device did with drafts
//!    into the offline queue.
//! 3. `drafts`: the runtime replays the queue and takes another snapshot. With that one the
//!    account is the server's again ([`Engine::switch_back`]).
//!
//! Until then the account stays direct and what the server says about it is left out
//! ([`Engine::keep_direct`]). New work on it runs here and starts the steps over; a link that
//! breaks forgets them, and the next `hello` starts them again.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::Value;

use crate::approval::ApprovalRequest;
use crate::command::Command;
use crate::ctx::{Ctx, Origin};
use crate::draft::Draft;
use crate::error::CoreError;
use crate::event::{Effect, Event};
use crate::ids::{AccountId, DraftId, IdGen, MailboxId, MessageId, OpId, RequestId, ThreadId};
use crate::link::{
    DirectAccount, OfflinePolicy, OfflineRejection, QueuedCommand, QueuedWork, RETURN_STEP_MS,
    ReturnStep, Returning,
};
use crate::mailbox::Mailbox;
use crate::message::{Envelope, Thread};
use crate::ops::{OpState, PendingOp};
use crate::receipt::{CommandReceipt, EntityRef, Outcome};
use crate::state::{AppState, FocusTarget, ServerSearch, SyncStatus};

use super::Engine;
use super::sync::CacheChanges;

/// What the mirror holds of the accounts in direct mode, kept over the server's changes.
#[derive(Default)]
pub(super) struct DirectMail {
    accounts: BTreeSet<AccountId>,
    account: Vec<crate::account::Account>,
    mailboxes: Vec<Mailbox>,
    messages: Vec<Envelope>,
    threads: Vec<Thread>,
    drafts: Vec<Draft>,
    outbox: Vec<PendingOp>,
    approvals: Vec<ApprovalRequest>,
    sync: Vec<(AccountId, SyncStatus)>,
    searches: Vec<ServerSearch>,
    bodies: BTreeSet<MessageId>,
    saving: BTreeSet<DraftId>,
    backfilling: BTreeSet<MailboxId>,
    fetching: BTreeSet<MailboxId>,
    next_poll_ms: Option<i64>,
}

/// The IDs of one account that only this device knows, and the dail server's for the same
/// things; `None` for what the server does not have.
#[derive(Default)]
struct Translation {
    messages: BTreeMap<MessageId, Option<MessageId>>,
    threads: BTreeMap<ThreadId, Option<ThreadId>>,
    mailboxes: BTreeMap<MailboxId, Option<MailboxId>>,
}

/// The ID that stands for `id`, if any.
fn renamed<K: Ord + Copy>(map: &BTreeMap<K, Option<K>>, id: K) -> Option<K> {
    map.get(&id).copied().unwrap_or(Some(id))
}

impl Translation {
    /// `command` with the server's IDs. What the server does not have keeps its ID, and the
    /// server refuses it.
    fn command(&self, command: &Command) -> Command {
        // Only commands on mail name such IDs, and those hold no secret (which JSON leaves out).
        if !command.command_name().changes_mail() {
            return command.clone();
        }
        let names: HashMap<String, String> = self
            .messages
            .iter()
            .filter_map(|(from, to)| Some((from.to_string(), (*to)?.to_string())))
            .chain(
                self.threads
                    .iter()
                    .filter_map(|(from, to)| Some((from.to_string(), (*to)?.to_string()))),
            )
            .chain(
                self.mailboxes
                    .iter()
                    .filter_map(|(from, to)| Some((from.to_string(), (*to)?.to_string()))),
            )
            .collect();
        if names.is_empty() {
            return command.clone();
        }
        let Ok(mut json) = serde_json::to_value(command) else {
            return command.clone();
        };
        rename(&mut json, &names);
        serde_json::from_value(json).unwrap_or_else(|_| command.clone())
    }
}

/// Replaces every string of `json` that is a key of `names`.
fn rename(json: &mut Value, names: &HashMap<String, String>) {
    match json {
        Value::String(text) => {
            if let Some(name) = names.get(text) {
                text.clone_from(name);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| rename(item, names)),
        Value::Object(fields) => fields.values_mut().for_each(|item| rename(item, names)),
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

impl Engine {
    /// Whether this device does `cmd` itself although it is one for the dail server: it is work on
    /// the mail of accounts in direct mode. (What it asks of other accounts is queued for the
    /// server.) While the server is away that is also a `sync_now` of every account, which then
    /// is one of the direct ones. The runtime asks before it dispatches, to know whether to
    /// forward the command.
    pub fn runs_here(&self, cmd: &Command, ctx: &Ctx) -> bool {
        let alone = || {
            let away = self.state.link.as_ref().is_some_and(|l| !l.is_online());
            away && self.direct_scope().is_some() && cmd.offline_policy() == OfflinePolicy::Refuse
        };
        cmd.placement().on_server() && (self.plan(cmd, ctx).is_direct() || alone())
    }

    /// `hello` succeeded: every direct account starts to go back.
    pub(super) fn begin_returns(&mut self, now_ms: i64) -> Vec<Effect> {
        let Some(link) = self.state.link.as_mut() else {
            return Vec::new();
        };
        let mut effects = Vec::new();
        for direct in link.direct.values_mut() {
            effects.push(enter(direct, ReturnStep::Finish, now_ms));
        }
        effects
    }

    /// The link is not up: the direct accounts stay where they are until the next `hello`.
    pub(super) fn stop_returns(&mut self) {
        if let Some(link) = self.state.link.as_mut() {
            for direct in link.direct.values_mut() {
                direct.returning = None;
            }
        }
    }

    /// `return_ready`: the next snapshot ends the step `round`.
    pub(super) fn ingest_return_ready(
        &mut self,
        account: AccountId,
        round: u32,
        receipt: CommandReceipt,
    ) -> Outcome {
        let step = self
            .state
            .link
            .as_mut()
            .and_then(|link| link.direct.get_mut(&account)?.returning.as_mut())
            .filter(|step| step.round == round && step.step != ReturnStep::Finish);
        match step {
            Some(step) => {
                step.ready = true;
                Outcome::new(receipt.affecting(EntityRef::Link))
            }
            None => Outcome::new(receipt.with_data(serde_json::json!({ "ignored": true }))),
        }
    }

    /// The last step of every input while accounts return: goes on once a device has finished,
    /// and back to `finish` if there is new work.
    pub(super) fn settle_returns(&mut self, now_ms: i64, outcome: &mut Outcome) {
        let returning: Vec<(AccountId, Returning)> = self
            .state
            .link
            .iter()
            .flat_map(|link| &link.direct)
            .filter_map(|(id, direct)| Some((*id, direct.returning?)))
            .collect();
        for (account, now) in returning {
            let late = now.overdue || now_ms.saturating_sub(now.since_ms) >= RETURN_STEP_MS;
            let next = match now.step {
                ReturnStep::Finish => {
                    if late {
                        self.give_up_ops(account, now_ms, outcome);
                    }
                    let done = !self.unfinished(account, !late, !late);
                    if done {
                        // Those the mail server refused for good.
                        self.give_up_ops(account, now_ms, outcome);
                    }
                    done.then_some(ReturnStep::Server)
                }
                ReturnStep::Server | ReturnStep::Drafts => {
                    let folder = outcome.effects.iter().any(|effect| {
                        matches!(effect, Effect::ManageFolder { account: a, .. } if *a == account)
                    });
                    (folder || self.unfinished(account, true, false)).then_some(ReturnStep::Finish)
                }
            };
            let Some(direct) = self
                .state
                .link
                .as_mut()
                .and_then(|link| link.direct.get_mut(&account))
            else {
                continue;
            };
            match (next, direct.returning.as_mut()) {
                (Some(step), _) => outcome.effects.push(enter(direct, step, now_ms)),
                (None, Some(step)) => step.overdue = late,
                (None, None) => {}
            }
        }
    }

    /// Whether this device still has work on `account` that must reach the mail servers: an op, a
    /// send, with `loading` a server draft whose text is being read, with `saves` a draft that is
    /// being saved.
    fn unfinished(&self, account: AccountId, loading: bool, saves: bool) -> bool {
        let Some(direct) = self.direct_account(account) else {
            return false;
        };
        let state = &self.state;
        let op = state.outbox.values().any(|op| {
            op.account == account
                && op.state != OpState::Failed
                && !direct.server_ops.contains(&op.id)
        });
        let draft = state.drafts.values().any(|draft| {
            draft.account == account
                && !direct.server_sends.contains(&draft.id)
                && (draft.is_outgoing()
                    || (loading && draft.loading_from.is_some())
                    || (saves && state.status.drafts_saving.contains(&draft.id)))
        });
        op || draft
    }

    /// Takes this device's ops of `account` out of the outbox: what they come from goes into
    /// `link.rejected`. An op of a rule comes from no command, and the dail server runs the
    /// same rules.
    fn give_up_ops(&mut self, account: AccountId, now_ms: i64, outcome: &mut Outcome) {
        let state = &mut self.state;
        let Some(link) = state.link.as_mut() else {
            return;
        };
        let Some(direct) = link.direct.get_mut(&account) else {
            return;
        };
        let ops: Vec<OpId> = state
            .outbox
            .values()
            .filter(|op| op.account == account && !direct.server_ops.contains(&op.id))
            .map(|op| op.id)
            .collect();
        if ops.is_empty() {
            return;
        }
        for entry in std::mem::take(&mut direct.running) {
            if !ops.iter().any(|op| entry.created(op.as_uuid())) {
                direct.running.push(entry);
                continue;
            }
            let error = CoreError::UnfinishedDirect {
                command: entry.command.name().to_owned(),
            };
            link.rejected.push(OfflineRejection {
                request_id: entry.request_id,
                seed: entry.seed,
                origin: entry.origin,
                command: entry.command,
                code: error.code().to_owned(),
                error: error.to_string(),
                at_ms: now_ms,
            });
        }
        let mut changes = CacheChanges::default();
        for id in ops {
            state.outbox.shift_remove(&id);
            changes.removed_ops.insert(id);
        }
        outcome.receipt.affected.push(EntityRef::Link);
        outcome.effects.extend(self.persisted(changes));
    }

    /// The accounts whose return a snapshot of `server` carries on: those to hand the drafts
    /// over, and those to switch. A step that new work interrupted starts over.
    pub(super) fn ready_returns(
        &mut self,
        server: &AppState,
        now_ms: i64,
    ) -> (Vec<AccountId>, Vec<AccountId>, Vec<Effect>) {
        let ready: Vec<(AccountId, ReturnStep)> = self
            .state
            .link
            .iter()
            .flat_map(|link| &link.direct)
            .filter_map(|(id, direct)| Some((*id, direct.returning?)))
            .filter(|(id, step)| step.ready && server.accounts.contains_key(id))
            .map(|(id, step)| (id, step.step))
            .collect();
        let (mut hand_over, mut switch, mut effects) = (Vec::new(), Vec::new(), Vec::new());
        for (account, step) in ready {
            let saves = step == ReturnStep::Drafts;
            if self.unfinished(account, true, saves) {
                if let Some(link) = self.state.link.as_mut()
                    && let Some(direct) = link.direct.get_mut(&account)
                {
                    effects.push(enter(direct, ReturnStep::Finish, now_ms));
                }
            } else if saves {
                switch.push(account);
            } else {
                hand_over.push(account);
            }
        }
        (hand_over, switch, effects)
    }

    /// Queues what this device did with the drafts of `account` for the dail server, whose state
    /// is `server`. From here on only later changes are to be told.
    pub(super) fn hand_over(
        &mut self,
        account: AccountId,
        server: &AppState,
        ids: &mut IdGen,
        now_ms: i64,
    ) {
        let Some(direct) = self.direct_account(account).cloned() else {
            return;
        };
        let names = self.translation(account, server);
        let commands = self.handover(account, &direct, Some(server));
        let commands = commands.into_iter().map(|cmd| match cmd {
            Command::RestoreDraft { draft } => Command::RestoreDraft {
                draft: Box::new(translated(*draft, &names)),
            },
            cmd => cmd,
        });
        let entries = handed_over(account, commands, ids, now_ms);
        let told: BTreeMap<DraftId, Option<i64>> = self
            .state
            .drafts
            .values()
            .filter(|d| d.account == account && d.loading_from.is_none())
            .map(|d| (d.id, Some(d.updated_ms)))
            .collect();
        if let Some(link) = self.state.link.as_mut() {
            link.queued.extend(entries);
            if let Some(direct) = link.direct.get_mut(&account) {
                direct.drafts = told;
            }
        }
    }

    /// The next step after the drafts were queued.
    pub(super) fn wait_for_drafts(&mut self, account: AccountId, now_ms: i64) {
        if let Some(link) = self.state.link.as_mut()
            && let Some(direct) = link.direct.get_mut(&account)
        {
            // Nothing times it: it ends with the queue, or with the link.
            enter(direct, ReturnStep::Drafts, now_ms);
        }
    }

    /// Makes `account` the dail server's again, right before its state (`server`) replaces the
    /// mirror: what changed in drafts since they were handed over is queued, the undo steps go,
    /// and the view and the queue get the server's IDs. Returns the drafts to show until the
    /// server has those changes (`None`: discarded).
    pub(super) fn switch_back(
        &mut self,
        account: AccountId,
        server: &AppState,
        ids: &mut IdGen,
        now_ms: i64,
    ) -> Vec<(DraftId, Option<Draft>)> {
        let Some(direct) = self.direct_account(account).cloned() else {
            return Vec::new();
        };
        let names = self.translation(account, server);
        let state = &self.state;
        self.history.forget(|entry| {
            entry
                .inverse
                .iter()
                .chain([&entry.forward])
                .any(|cmd| cmd.account_reach(state).accounts.contains(&account))
        });
        let mut newer = Vec::new();
        for command in self.handover(account, &direct, Some(server)) {
            if let Some(id) = command.draft_id()
                && newer.iter().all(|(known, _)| *known != id)
            {
                let draft = self.state.drafts.get(&id).cloned();
                newer.push((id, draft.map(|draft| translated(draft, &names))));
            }
        }
        let before = self.state.link.as_ref().map_or(0, |link| link.queued.len());
        self.hand_over(account, server, ids, now_ms);
        self.translate_view(&names);
        if let Some(link) = self.state.link.as_mut() {
            link.direct.remove(&account);
            for entry in link.queued.iter_mut().take(before) {
                entry.command = names.command(&entry.command);
            }
            for entry in &mut link.rejected {
                entry.command = names.command(&entry.command);
            }
        }
        newer
    }

    /// What of `account` the dail server knows under another ID, matched by the IMAP key
    /// (mailbox path, UIDVALIDITY, UID), else by `Message-ID`.
    fn translation(&self, account: AccountId, server: &AppState) -> Translation {
        let mut names = Translation::default();
        let paths: HashMap<&str, &Mailbox> = server
            .mailboxes
            .values()
            .filter(|m| m.account == account)
            .map(|m| (m.path.as_str(), m))
            .collect();
        for mailbox in self.state.mailboxes.values() {
            if mailbox.account == account && !server.mailboxes.contains_key(&mailbox.id) {
                let same = paths.get(mailbox.path.as_str()).map(|m| m.id);
                names.mailboxes.insert(mailbox.id, same);
            }
        }
        let unknown: Vec<&Envelope> = self
            .state
            .messages
            .values()
            .filter(|m| m.account == account && !server.messages.contains_key(&m.id))
            .collect();
        if !unknown.is_empty() {
            let mut keys: HashMap<(MailboxId, u32), MessageId> = HashMap::new();
            let mut headers: HashMap<&str, Vec<(MailboxId, MessageId)>> = HashMap::new();
            for message in server.messages.values().filter(|m| m.account == account) {
                if !message.is_placeholder() {
                    keys.insert((message.mailbox, message.uid), message.id);
                }
                if let Some(header) = message.message_id_hdr.as_deref() {
                    let places = headers.entry(header).or_default();
                    places.push((message.location(), message.id));
                }
            }
            for message in unknown {
                let there = |id: MailboxId| {
                    let mailbox = self.state.mailboxes.get(&id)?;
                    Some((mailbox, *paths.get(mailbox.path.as_str())?))
                };
                let by_key = there(message.mailbox)
                    .filter(|(own, same)| {
                        own.uid_validity.is_some() && own.uid_validity == same.uid_validity
                    })
                    .filter(|_| !message.is_placeholder())
                    .and_then(|(_, same)| keys.get(&(same.id, message.uid)).copied());
                let by_header = || {
                    let places = headers.get(message.message_id_hdr.as_deref()?)?;
                    let place = there(message.location()).map(|(_, same)| same.id);
                    places
                        .iter()
                        .find(|(mailbox, _)| Some(*mailbox) == place)
                        .or_else(|| places.first())
                        .map(|(_, id)| *id)
                };
                names.messages.insert(message.id, by_key.or_else(by_header));
            }
        }
        for thread in self.state.threads.values() {
            if thread.account == account && !server.threads.contains_key(&thread.id) {
                let same = thread
                    .messages
                    .iter()
                    .filter_map(|id| renamed(&names.messages, *id))
                    .find_map(|id| Some(server.messages.get(&id)?.thread));
                names.threads.insert(thread.id, same);
            }
        }
        names
    }

    /// Gives the view the dail server's IDs; what the server does not have is reset.
    fn translate_view(&mut self, names: &Translation) {
        let view = &mut self.state.view;
        view.mailbox = view.mailbox.and_then(|id| renamed(&names.mailboxes, id));
        view.thread = view.thread.and_then(|id| renamed(&names.threads, id));
        for threads in [&mut view.selected, &mut view.checked] {
            let mut seen = BTreeSet::new();
            *threads = std::mem::take(threads)
                .into_iter()
                .filter_map(|id| renamed(&names.threads, id))
                .filter(|id| seen.insert(*id))
                .collect();
        }
        view.expanded = std::mem::take(&mut view.expanded)
            .into_iter()
            .filter_map(|(id, open)| Some((renamed(&names.messages, id)?, open)))
            .collect();
        view.plain_text = std::mem::take(&mut view.plain_text)
            .into_iter()
            .filter_map(|id| renamed(&names.messages, id))
            .collect();
        if let Some(FocusTarget::Mailbox(id)) = view.focused {
            view.focused = renamed(&names.mailboxes, id).map(FocusTarget::Mailbox);
        }
    }

    /// Copies what the mirror holds of the accounts in direct mode that the dail server still
    /// has, before a change of the server's is applied.
    pub(super) fn direct_mail(&self, gone: impl Fn(AccountId) -> bool) -> DirectMail {
        let state = &self.state;
        let accounts: BTreeSet<AccountId> = state
            .link
            .iter()
            .flat_map(|link| link.direct.keys().copied())
            .filter(|id| !gone(*id))
            .collect();
        if accounts.is_empty() {
            return DirectMail::default();
        }
        let mine = |id: AccountId| accounts.contains(&id);
        let mailbox = |id: &MailboxId| state.mailboxes.get(id).is_some_and(|m| mine(m.account));
        let status = &state.status;
        DirectMail {
            account: state
                .accounts
                .values()
                .filter(|a| mine(a.id))
                .cloned()
                .collect(),
            mailboxes: own(state.mailboxes.values(), |m| mine(m.account)),
            messages: own(state.messages.values(), |m| mine(m.account)),
            threads: own(state.threads.values(), |t| mine(t.account)),
            drafts: own(state.drafts.values(), |d| mine(d.account)),
            outbox: own(state.outbox.values(), |op| mine(op.account)),
            approvals: own(state.approvals.values(), |a| {
                state.drafts.get(&a.draft).is_some_and(|d| mine(d.account))
            }),
            sync: status
                .sync
                .iter()
                .filter(|(id, _)| mine(**id))
                .map(|(id, sync)| (*id, sync.clone()))
                .collect(),
            searches: own(status.searches.iter(), |s| mine(s.account)),
            bodies: status
                .bodies_in_flight
                .iter()
                .filter(|id| state.messages.get(id).is_some_and(|m| mine(m.account)))
                .copied()
                .collect(),
            saving: status
                .drafts_saving
                .iter()
                .filter(|id| state.drafts.get(*id).is_some_and(|d| mine(d.account)))
                .copied()
                .collect(),
            backfilling: status
                .backfilling
                .iter()
                .filter(|id| mailbox(id))
                .copied()
                .collect(),
            fetching: status
                .fetching
                .iter()
                .filter(|id| mailbox(id))
                .copied()
                .collect(),
            next_poll_ms: status.next_poll_ms,
            accounts,
        }
    }

    /// Puts `kept` back over what the dail server said about those accounts.
    pub(super) fn keep_direct(&mut self, kept: DirectMail) {
        if kept.accounts.is_empty() {
            return;
        }
        let state = &mut self.state;
        let mine = |id: AccountId| kept.accounts.contains(&id);
        let (mailboxes, messages, drafts) = (&state.mailboxes, &state.messages, &state.drafts);
        let status = &mut state.status;
        let elsewhere = |id: &MailboxId| mailboxes.get(id).is_none_or(|m| !mine(m.account));
        status.backfilling.retain(elsewhere);
        status.fetching.retain(elsewhere);
        status
            .bodies_in_flight
            .retain(|id| messages.get(id).is_none_or(|m| !mine(m.account)));
        status
            .drafts_saving
            .retain(|id| drafts.get(id).is_none_or(|d| !mine(d.account)));
        status.searches.retain(|search| !mine(search.account));
        status.backfilling.extend(kept.backfilling);
        status.fetching.extend(kept.fetching);
        status.bodies_in_flight.extend(kept.bodies);
        status.drafts_saving.extend(kept.saving);
        status.searches.extend(kept.searches);
        status.sync.extend(kept.sync);
        status.next_poll_ms = kept.next_poll_ms;
        state
            .approvals
            .retain(|_, a| drafts.get(&a.draft).is_none_or(|d| !mine(d.account)));
        state.mailboxes.retain(|_, m| !mine(m.account));
        state.drafts.retain(|_, d| !mine(d.account));
        state.outbox.retain(|_, op| !mine(op.account));
        state.messages = state.messages.filtered(|m| !mine(m.account));
        state.threads = state.threads.filtered(|t| !mine(t.account));
        state
            .accounts
            .extend(kept.account.into_iter().map(|a| (a.id, a)));
        state
            .mailboxes
            .extend(kept.mailboxes.into_iter().map(|m| (m.id, m)));
        state
            .drafts
            .extend(kept.drafts.into_iter().map(|d| (d.id, d)));
        state
            .outbox
            .extend(kept.outbox.into_iter().map(|op| (op.id, op)));
        state
            .approvals
            .extend(kept.approvals.into_iter().map(|a| (a.id, a)));
        for message in kept.messages {
            state.messages.insert(message.id, message);
        }
        for thread in kept.threads {
            state.threads.insert(thread.id, thread);
        }
    }

    /// Whether `event` is the late answer of an effect that ran while an account was in direct
    /// mode: what the mail servers say is the dail server's business again. What became of a send
    /// or of an op still counts.
    pub(super) fn is_late(&self, event: &Event) -> bool {
        let state = &self.state;
        if state.link.is_none() {
            return false;
        }
        let account = match event {
            Event::MailboxesListed { account, .. }
            | Event::EnvelopesFetched { account, .. }
            | Event::FlagsChanged { account, .. }
            | Event::OlderFetched { account, .. }
            | Event::BackfillFailed { account, .. }
            | Event::SyncFailed { account, .. }
            | Event::MailboxWatched { account, .. }
            | Event::WatchFailed { account, .. }
            | Event::SearchResults { account, .. }
            | Event::SearchFailed { account, .. }
            | Event::FolderManaged { account, .. }
            | Event::FolderFailed { account, .. } => Some(*account),
            Event::BodyFetchFailed { message, .. } => {
                state.messages.get(message).map(|m| m.account)
            }
            Event::DraftSaved { draft, .. } | Event::DraftSaveFailed { draft, .. } => {
                state.drafts.get(draft).map(|d| d.account)
            }
            _ => None,
        };
        account
            .is_some_and(|id| state.accounts.contains_key(&id) && self.direct_account(id).is_none())
    }
}

fn own<'a, T: Clone + 'a>(all: impl Iterator<Item = &'a T>, mine: impl Fn(&T) -> bool) -> Vec<T> {
    all.filter(|item| mine(item)).cloned().collect()
}

/// Starts `step` of a return, and the timer that ends the wait for it.
fn enter(direct: &mut DirectAccount, step: ReturnStep, now_ms: i64) -> Effect {
    let round = direct.returning.map_or(0, |now| now.round.wrapping_add(1));
    direct.returning = Some(Returning {
        step,
        since_ms: now_ms,
        round,
        overdue: false,
        ready: false,
    });
    Effect::ScheduleTick {
        at_ms: now_ms.saturating_add(RETURN_STEP_MS),
    }
}

/// `draft` with the dail server's IDs. The quote of a message the server does not have keeps
/// its header.
fn translated(mut draft: Draft, names: &Translation) -> Draft {
    draft.reply_to = draft.reply_to.and_then(|id| renamed(&names.messages, id));
    draft.loading_from = draft
        .loading_from
        .and_then(|id| renamed(&names.messages, id));
    if let Some(quote) = draft.quote.as_mut()
        && let Some(id) = renamed(&names.messages, quote.message)
    {
        quote.message = id;
    }
    draft
}

/// The IDs of the queue entries an input adds on its own, behind those it makes otherwise.
pub(super) fn entry_ids(ctx: &Ctx) -> IdGen {
    IdGen::new(ctx.id_seed.wrapping_add(1 << 40))
}

/// Queue entries for `commands` about drafts of `account`, which this device sends by itself.
pub(super) fn handed_over(
    account: AccountId,
    commands: impl IntoIterator<Item = Command>,
    ids: &mut IdGen,
    now_ms: i64,
) -> Vec<QueuedCommand> {
    commands
        .into_iter()
        .map(|command| {
            let id: RequestId = ids.next_id();
            QueuedCommand {
                request_id: id,
                seed: id.as_uuid().as_u128(),
                // The server takes no `runtime` from a device.
                origin: Origin::Batch,
                command,
                queued_at_ms: now_ms,
                work: QueuedWork {
                    accounts: vec![account],
                    ..QueuedWork::default()
                },
            }
        })
        .collect()
}
