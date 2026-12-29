//! Direct mode (ADR 0017, Amendment 3, RES-3): while its dail server is away, a device works on
//! the mail of the accounts it keeps credentials for at the mail servers itself.
//!
//! An account goes direct on a tick, once the server has been out of reach for
//! [`DIRECT_GRACE_MS`] and [`DIRECT_FAILED_DIALS`] dials failed ([`Engine::go_direct`]). It starts
//! from the mirror: the same IDs and sync cursors, so the first sync is incremental. What the
//! user did offline meanwhile leaves the queue and runs here; what is the server's (its pending
//! ops, its scheduled sends, a send it may have made) stays the server's. From then on the
//! engine works on the account as on one of its own, and [`Engine::mirror`] lets its effects
//! through. After a restart nothing of this happens before the first dial is answered: the server
//! may be back ([`crate::LinkState::runs_direct`]). Drafts are saved to the account's Drafts mailbox as always. How it goes back is in
//! `returning`.

use crate::command::Command;
use crate::ctx::{Ctx, Origin};
use crate::draft::{AttachmentRef, AttachmentState, Draft};
use crate::error::CoreError;
use crate::event::Effect;
use crate::ids::{AccountId, DraftId, MessageId};
use crate::link::{
    AccountScope, DIRECT_FAILED_DIALS, DIRECT_GRACE_MS, DeviceRole, DirectAccount, QueuedCommand,
    QueuedWork,
};
use crate::message::BodyState;
use crate::ops::{OpState, RemoteOp};
use crate::receipt::{CommandReceipt, EntityRef, Outcome};
use crate::state::{AppState, WatchState};

use super::Engine;
use super::sync::CacheChanges;

impl Engine {
    /// `account` in direct mode, if it is.
    pub(super) fn direct_account(&self, account: AccountId) -> Option<&DirectAccount> {
        self.state.link.as_ref()?.direct.get(&account)
    }

    /// Whether the engine works on `account`'s mail while some accounts are direct: on those only,
    /// and not before the first dial of this run is answered.
    pub(super) fn runs_mail(&self, account: AccountId) -> bool {
        self.state.link.as_ref().is_none_or(|link| {
            link.direct.is_empty() || (link.runs_direct() && link.direct.contains_key(&account))
        })
    }

    /// The accounts in direct mode, as what `sync_now {}` syncs; `None` if there are none.
    pub(super) fn direct_scope(&self) -> Option<AccountScope> {
        let link = self.state.link.as_ref()?;
        (!link.direct.is_empty()).then(|| AccountScope::Only(link.direct.keys().copied().collect()))
    }

    /// Whether the send of `draft` is the dail server's, while its account is direct.
    pub(super) fn is_servers_send(&self, draft: &Draft) -> bool {
        self.direct_account(draft.account)
            .is_some_and(|direct| direct.server_sends.contains(&draft.id))
    }

    /// A device paired as `user` takes no agent: its server refuses `mcp`, and so does the device
    /// in direct mode. Otherwise an agent would get in exactly while the server is away.
    pub(super) fn refuse_agent_direct(&self, cmd: &Command, ctx: &Ctx) -> Result<(), CoreError> {
        let agent = matches!(ctx.origin, Origin::Mcp | Origin::McpAllowSend);
        if agent && self.direct_scope().is_some() {
            return Err(CoreError::OriginNotAllowed {
                command: cmd.name().to_owned(),
                origin: ctx.origin.as_str().to_owned(),
            });
        }
        Ok(())
    }

    /// The accounts that would go direct once the server has been away long enough.
    fn direct_candidates(&self) -> Vec<AccountId> {
        let Some(link) = self.state.link.as_ref().filter(|link| {
            link.runs_direct()
                && link.down_since_ms.is_some()
                && link.role == Some(DeviceRole::User)
        }) else {
            return Vec::new();
        };
        link.credentials
            .iter()
            .filter(|(id, _)| !link.direct.contains_key(id))
            .filter(|(id, kept)| {
                let account = self.state.accounts.get(*id);
                account.is_some_and(|account| kept.usable(account))
            })
            .map(|(id, _)| *id)
            .collect()
    }

    /// The tick on which the accounts that can will go direct.
    pub(super) fn direct_tick(&self, now_ms: i64) -> Option<Effect> {
        let link = self.state.link.as_ref()?;
        let due = link.down_since_ms?.saturating_add(DIRECT_GRACE_MS);
        let waits =
            link.failed_dials >= DIRECT_FAILED_DIALS && !self.direct_candidates().is_empty();
        waits.then(|| Effect::ScheduleTick {
            at_ms: due.max(now_ms),
        })
    }

    /// On a tick: the accounts whose server has been away for the grace period go direct.
    pub(super) fn go_direct(&mut self, now_ms: i64, changes: &mut CacheChanges) -> Vec<Effect> {
        let due = self.state.link.as_ref().is_some_and(|link| {
            link.failed_dials >= DIRECT_FAILED_DIALS
                && link
                    .down_since_ms
                    .is_some_and(|since| now_ms.saturating_sub(since) >= DIRECT_GRACE_MS)
        });
        if !due {
            return Vec::new();
        }
        self.direct_candidates()
            .into_iter()
            .flat_map(|account| {
                let folders = self.enter_direct(account, now_ms, changes);
                let mut effects = self.start_direct(account, now_ms, changes);
                effects.extend(folders);
                effects
            })
            .collect()
    }

    /// Takes `account` over from the mirror: sorts out what is this device's and what the
    /// server's. Returns the folder changes made offline.
    fn enter_direct(
        &mut self,
        account: AccountId,
        now_ms: i64,
        changes: &mut CacheChanges,
    ) -> Vec<Effect> {
        let queue = self
            .state
            .link
            .as_mut()
            .map(|link| std::mem::take(&mut link.queued))
            .unwrap_or_default();
        let mut direct = DirectAccount {
            since_ms: now_ms,
            ..DirectAccount::default()
        };
        let mut waits: Vec<QueuedCommand> = Vec::new();
        let mut folders = Vec::new();
        for entry in queue {
            if !entry.work.accounts.contains(&account) {
                waits.push(entry);
                continue;
            }
            // Once a command about a draft waits for the server, so do the later ones.
            let drafts = self.drafts_of(&entry);
            let locked = drafts.iter().any(|id| direct.server_sends.contains(id));
            if locked || (entry.work.sent && !self.repeatable(&entry)) {
                direct.server_sends.extend(drafts);
                waits.push(entry);
                continue;
            }
            folders.extend(entry.work.folders.iter().cloned());
            let narrowed = |accounts: Vec<AccountId>| QueuedCommand {
                command: entry
                    .command
                    .for_accounts(&self.state, &|id| accounts.contains(&id)),
                work: QueuedWork {
                    accounts,
                    ..entry.work.clone()
                },
                ..entry.clone()
            };
            let others: Vec<AccountId> = entry
                .work
                .accounts
                .iter()
                .copied()
                .filter(|id| *id != account)
                .collect();
            if !others.is_empty() {
                waits.push(narrowed(others));
            }
            direct.running.push(narrowed(vec![account]));
        }
        let own = |id: uuid::Uuid| direct.running.iter().any(|entry| entry.created(id));
        direct.server_ops = self
            .state
            .outbox
            .values()
            .filter(|op| op.account == account && !own(op.id.as_uuid()))
            .map(|op| op.id)
            .collect();
        self.sort_drafts(account, &mut direct, now_ms, changes);
        let imap = self.state.accounts.get(&account).map(|a| a.imap_login());
        if let Some(link) = self.state.link.as_mut() {
            link.queued = waits;
            link.direct.insert(account, direct);
        }
        let folder = |action| {
            Some(Effect::ManageFolder {
                account,
                imap: imap.clone()?,
                action,
            })
        };
        folders.into_iter().filter_map(folder).collect()
    }

    /// The drafts `entry` made or names.
    fn drafts_of(&self, entry: &QueuedCommand) -> Vec<DraftId> {
        let named = entry.command.draft_id();
        let made = self.state.drafts.keys().copied();
        let made = made.filter(|id| entry.created(id.as_uuid()));
        named
            .into_iter()
            .chain(made.filter(|id| Some(*id) != named))
            .collect()
    }

    /// Whether running `entry` here does no harm if the dail server ran it too: flags and moves,
    /// and edits of a draft. A send could leave twice, a copy or a folder be made twice; what an
    /// `undo` or a `redo` was is not known well enough.
    fn repeatable(&self, entry: &QueuedCommand) -> bool {
        let once = matches!(
            entry.command,
            Command::SendDraft { .. }
                | Command::CancelSend { .. }
                | Command::CreateFolder { .. }
                | Command::RenameFolder { .. }
                | Command::Undo {}
                | Command::Redo {}
        );
        let copies = || {
            self.state
                .outbox
                .values()
                .any(|op| matches!(op.op, RemoteOp::Copy { .. }) && entry.created(op.id.as_uuid()))
        };
        !once && !copies()
    }

    /// Which drafts of `account` the server knows, and whose their sends are. A send queued here
    /// starts its undo window now.
    fn sort_drafts(
        &mut self,
        account: AccountId,
        direct: &mut DirectAccount,
        now_ms: i64,
        changes: &mut CacheChanges,
    ) {
        let window = i64::try_from(self.state.settings.undo_send_ms).unwrap_or(i64::MAX);
        let made = |id: DraftId| direct.running.iter().any(|e| e.created(id.as_uuid()));
        let touched: Vec<DraftId> = direct
            .running
            .iter()
            .filter_map(|entry| entry.command.draft_id())
            .filter(|id| !made(*id))
            .collect();
        for draft in self.state.drafts.values_mut() {
            if draft.account != account {
                continue;
            }
            if !made(draft.id) {
                let same = !touched.contains(&draft.id) && !draft.needs_save();
                direct
                    .drafts
                    .insert(draft.id, same.then_some(draft.updated_ms));
            }
            if !draft.is_outgoing() || direct.server_sends.contains(&draft.id) {
                continue;
            }
            let sent_here = direct
                .running
                .iter()
                .any(|entry| matches!(entry.command, Command::SendDraft { id } if id == draft.id));
            if sent_here {
                draft.sending = false;
                draft.send_at = Some(now_ms.saturating_add(window));
                changes.drafts.insert(draft.id);
            } else {
                direct.server_sends.insert(draft.id);
            }
        }
        // Discarded here: the server still has them.
        for id in touched {
            direct.drafts.entry(id).or_insert(None);
        }
    }

    /// Starts the work on `account` at its mail servers: a full round from the mirror's cursors,
    /// its ops, its scheduled sends, the server drafts being opened.
    fn start_direct(
        &mut self,
        account: AccountId,
        now_ms: i64,
        changes: &mut CacheChanges,
    ) -> Vec<Effect> {
        self.forget_running(account);
        // The poll that was scheduled is the dail server's.
        self.state.status.next_poll_ms = None;
        let mut effects: Vec<Effect> = self.start_listing(account).into_iter().collect();
        self.state
            .status
            .sync
            .entry(account)
            .or_default()
            .last_full_ms = Some(now_ms);
        effects.extend(self.start_polling(now_ms));
        effects.extend(self.finish_direct(account, now_ms, changes));
        effects
    }

    /// Starts what this device has to finish of `account`: its ops, its scheduled sends, the
    /// server drafts being opened.
    fn finish_direct(
        &mut self,
        account: AccountId,
        now_ms: i64,
        changes: &mut CacheChanges,
    ) -> Vec<Effect> {
        let mut effects = self.pump_ops(account, now_ms, changes);
        let drafts: Vec<Draft> = self
            .state
            .drafts
            .values()
            .filter(|d| d.account == account && !self.is_servers_send(d))
            .cloned()
            .collect();
        for draft in drafts {
            if let Some(at_ms) = draft.send_at {
                effects.push(Effect::ScheduleTick { at_ms });
            }
            if let Some(message) = draft.loading_from {
                effects.extend(self.draft_load_effect(draft.id, message));
            }
        }
        effects
    }

    /// Forgets what the state says is running for `account`: it ran on the dail server, or not at
    /// all, or it belongs to a mode that ended (as [`Engine::new`] does after a restart).
    fn forget_running(&mut self, account: AccountId) {
        let servers = self
            .direct_account(account)
            .map(|direct| direct.server_ops.clone())
            .unwrap_or_default();
        for op in self.state.outbox.values_mut() {
            if op.account == account && !servers.contains(&op.id) && op.state == OpState::Running {
                op.state = OpState::Queued;
            }
        }
        let state = &mut self.state;
        let (drafts, messages, mailboxes) = (&state.drafts, &state.messages, &state.mailboxes);
        let status = &mut state.status;
        status
            .drafts_saving
            .retain(|id| drafts.get(id).is_some_and(|d| d.account != account));
        status
            .bodies_in_flight
            .retain(|id| messages.get(id).is_some_and(|m| m.account != account));
        let elsewhere =
            |id: &crate::ids::MailboxId| mailboxes.get(id).is_some_and(|m| m.account != account);
        status.fetching.retain(elsewhere);
        status.backfilling.retain(elsewhere);
        status.searches.retain(|search| search.account != account);
        if let Some(sync) = status.sync.get_mut(&account) {
            sync.pending = 0;
            sync.early.clear();
            sync.watch = WatchState::Off;
        }
    }

    /// Ends direct mode of `account` (of every account if `None`) while the dail server's state is
    /// not here yet: the credentials are gone or refused, or the server answered and refuses this
    /// device. What the device has not finished goes into the offline queue: the commands
    /// whose ops are still to be done, and its changes to drafts.
    #[must_use]
    pub(super) fn leave_direct(&mut self, account: Option<AccountId>, ctx: &Ctx) -> Vec<Effect> {
        let leaving: Vec<AccountId> = self
            .state
            .link
            .iter()
            .flat_map(|link| link.direct.keys().copied())
            .filter(|id| account.is_none_or(|a| a == *id))
            .collect();
        let mut ids = super::returning::entry_ids(ctx);
        let mut effects = Vec::new();
        for account in leaving {
            let Some(direct) = self
                .state
                .link
                .as_mut()
                .and_then(|link| link.direct.remove(&account))
            else {
                continue;
            };
            effects.push(Effect::CloseConnections { account });
            let mut queue = direct.running.clone();
            let commands = self.handover(account, &direct, None);
            queue.extend(super::returning::handed_over(
                account, commands, &mut ids, ctx.now_ms,
            ));
            self.forget_running(account);
            if let Some(link) = self.state.link.as_mut() {
                link.queued.extend(queue);
            }
        }
        effects
    }

    /// The commands that bring the dail server's drafts of `account` up to what this device did
    /// with them. A draft that is being sent is not among them: it may have left. With the
    /// server's state (`server`) that says which drafts it has, else what it had when the account
    /// went direct.
    pub(super) fn handover(
        &self,
        account: AccountId,
        direct: &DirectAccount,
        server: Option<&AppState>,
    ) -> Vec<Command> {
        let has = |id: DraftId| match server {
            Some(server) => server.drafts.contains_key(&id),
            None => direct.drafts.contains_key(&id),
        };
        let mut out = Vec::new();
        for draft in self.state.drafts.values() {
            let id = draft.id;
            // A server draft whose text is still being read did not change here.
            let reading = server.is_some() && draft.loading_from.is_some();
            if draft.account != account
                || draft.sending
                || reading
                || direct.server_sends.contains(&id)
            {
                continue;
            }
            let same = matches!(
                direct.drafts.get(&id),
                Some(Some(known)) if *known == draft.updated_ms
            );
            if !same && has(id) {
                out.push(Command::UpdateDraft {
                    id,
                    to: Some(draft.to.clone()),
                    cc: Some(draft.cc.clone()),
                    bcc: Some(draft.bcc.clone()),
                    subject: Some(draft.subject.clone()),
                    body: Some(draft.body_text.clone()),
                });
                if let Some(from) = &draft.from {
                    out.push(Command::SetDraftFrom {
                        id,
                        email: from.email.clone(),
                    });
                }
                if let Some(theirs) = server.and_then(|server| server.drafts.get(&id)) {
                    out.extend(files_changed(draft, theirs));
                }
            } else if !same {
                // Its files are here: each is uploaded on its own.
                out.push(Command::RestoreDraft {
                    draft: Box::new(Draft {
                        attachments: Vec::new(),
                        send_at: None,
                        ..draft.clone()
                    }),
                });
                out.extend(draft.attachments.iter().filter_map(|file| attach(id, file)));
            }
            if draft.send_at.is_some() {
                out.push(Command::SendDraft { id });
            }
        }
        let gone = direct.drafts.keys().filter(|id| {
            !self.state.drafts.contains_key(*id) && !direct.server_sends.contains(*id) && has(**id)
        });
        out.extend(gone.map(|id| Command::DiscardDraft {
            id: *id,
            keep_server_copy: false,
        }));
        out
    }

    /// `direct_available`: the runtime can work on accounts directly. Those that were direct when
    /// dail stopped go on once a dial is answered.
    pub(super) fn ingest_direct_available(
        &mut self,
        ctx: &Ctx,
        receipt: CommandReceipt,
    ) -> Outcome {
        let Some(link) = self.state.link.as_mut() else {
            return Outcome::new(receipt.with_data(serde_json::json!({ "ignored": true })));
        };
        let waited = !link.runs_direct();
        link.direct_ready = true;
        let mut outcome = Outcome::new(receipt.affecting(EntityRef::Link));
        if waited && link.dialed {
            outcome.effects.extend(self.resume_direct(false, ctx));
        }
        outcome.effects.extend(self.direct_tick(ctx.now_ms));
        outcome
    }

    /// The first dial of this run is answered: `back` if the server did. Accounts that were direct
    /// when dail stopped go on where they were; with the server back they only finish what this
    /// device has to do, before they return.
    pub(super) fn first_dial_answered(&mut self, back: bool, ctx: &Ctx) -> Vec<Effect> {
        let Some(link) = self.state.link.as_mut().filter(|link| !link.dialed) else {
            return Vec::new();
        };
        link.dialed = true;
        if link.runs_direct() {
            self.resume_direct(back, ctx)
        } else {
            Vec::new()
        }
    }

    fn resume_direct(&mut self, back: bool, ctx: &Ctx) -> Vec<Effect> {
        let Some(link) = self.state.link.as_ref() else {
            return Vec::new();
        };
        // Only with the credentials for the servers that were confirmed.
        let (going, lost): (Vec<AccountId>, Vec<AccountId>) =
            link.direct.keys().copied().partition(|id| {
                let account = self.state.accounts.get(id);
                let kept = link.credentials.get(id);
                account.is_some_and(|account| kept.is_some_and(|kept| kept.usable(account)))
            });
        let mut changes = CacheChanges::default();
        let mut effects = Vec::new();
        for account in lost {
            effects.extend(self.leave_direct(Some(account), ctx));
        }
        for account in going {
            if back {
                self.forget_running(account);
                effects.extend(self.finish_direct(account, ctx.now_ms, &mut changes));
            } else {
                effects.extend(self.start_direct(account, ctx.now_ms, &mut changes));
            }
        }
        self.persisted(changes).into_iter().chain(effects).collect()
    }

    /// `device_login_refused`: the account is offline until other credentials are typed.
    pub(super) fn ingest_device_login_refused(
        &mut self,
        account: AccountId,
        error: String,
        ctx: &Ctx,
        receipt: CommandReceipt,
    ) -> Outcome {
        let link = self.state.link.as_mut();
        let Some(kept) = link.and_then(|link| link.credentials.get_mut(&account)) else {
            return Outcome::new(receipt.with_data(serde_json::json!({ "ignored": true })));
        };
        kept.stale = true;
        kept.verified_ms = None;
        kept.error = Some(error);
        let closed = self.leave_direct(Some(account), ctx);
        let mut outcome = Outcome::new(receipt.affecting(EntityRef::Link));
        outcome.effects.extend(closed);
        outcome.effects.extend(self.persist_link_device());
        outcome
    }

    /// `body_missing`: the mail server has it.
    pub(super) fn ingest_body_missing(
        &mut self,
        message: MessageId,
        blob: &str,
        receipt: CommandReceipt,
    ) -> Outcome {
        let known = self.state.messages.get(&message).is_some_and(|m| {
            self.direct_account(m.account).is_some()
                && matches!(&m.body, BodyState::Fetched { blob: known } if known == blob)
        });
        if !known {
            return Outcome::new(receipt.with_data(serde_json::json!({ "ignored": true })));
        }
        if let Some(envelope) = self.state.messages.get_mut(&message) {
            envelope.body = BodyState::NotFetched;
        }
        let mut changes = CacheChanges::default();
        changes.messages.insert(message);
        let mut outcome = Outcome::new(receipt.affecting(EntityRef::Message(message)));
        outcome.effects.extend(self.persisted(changes));
        outcome.effects.extend(self.start_wanted_fetch(message));
        outcome
    }

    /// The effect that stores `changes`, if there are any.
    pub(super) fn persisted(&mut self, changes: CacheChanges) -> Option<Effect> {
        let delta = self.delta(changes);
        (!delta.is_empty()).then_some(Effect::PersistState {
            delta: crate::event::PersistDelta::Mail(delta),
        })
    }
}

/// Uploads `file` to the dail server's copy of `draft`, unless it could not even be read here.
fn attach(draft: DraftId, file: &AttachmentRef) -> Option<Command> {
    let readable = !matches!(file.state, AttachmentState::Failed { .. });
    readable.then(|| Command::AttachFile {
        draft,
        path: file.path.clone(),
        index: None,
    })
}

/// The commands that give the dail server's draft (`theirs`) the files of `draft`. A file the
/// server has already is named here by the server's path.
fn files_changed(draft: &Draft, theirs: &Draft) -> Vec<Command> {
    let has = |files: &[AttachmentRef], path: &str| files.iter().any(|f| f.path == path);
    // From the last one, so that the positions of the others hold.
    let removed = (0_u32..).zip(&theirs.attachments).collect::<Vec<_>>();
    let removed = removed
        .into_iter()
        .rev()
        .filter(|(_, file)| !has(&draft.attachments, &file.path))
        .map(|(index, _)| Command::RemoveAttachment {
            draft: draft.id,
            index,
        });
    let added = draft
        .attachments
        .iter()
        .filter(|file| !has(&theirs.attachments, &file.path))
        .filter_map(|file| attach(draft.id, file));
    removed.chain(added).collect()
}
