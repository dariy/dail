//! `Engine`: the only place where `AppState` changes.

mod accounts;
mod approvals;
mod backfill;
mod certificates;
mod credentials;
mod devices;
mod direct;
pub use devices::MAX_DEVICE_NAME_CHARS;
mod draft_saves;
mod drafts;
mod folders;
mod identities;
mod images;
mod keys;
mod link;
mod mailbox_prefs;
mod moves;
mod outbox;
mod pending;
mod preload;
mod preview;
mod queries;
mod returning;
mod rules;
mod saves;
mod search;
mod sends;
mod settings_sync;
mod sync;
pub use sync::PREFETCH_MAX_BYTES;
mod triage;
mod updates;
mod view;
mod watch;

pub use preview::{Change, Diff, Preview};
pub use watch::WATCH_RETRY_MS;

use std::collections::{BTreeMap, BTreeSet};

use crate::command::{Command, SettingKey, ThemeMode};
use crate::ctx::{Ctx, Origin};
use crate::error::CoreError;
use crate::event::{Effect, Event, PersistDelta};
use crate::history::{History, HistoryEntry};
use crate::ids::{AccountId, MessageId};
use crate::message::BodyState;
use crate::ops::{FlagKind, OpState};
use crate::receipt::{CommandReceipt, EntityRef, Outcome};
use crate::registry::AgentAccess;
use crate::state::{
    AppState, FocusTarget, HIGH_CONTRAST_DARK_THEME, HIGH_CONTRAST_LIGHT_THEME, ViewPrefs,
};
use crate::threading::Threader;
use mailbox_prefs::MailboxPref;

/// The deterministic state machine. State changes enter only through [`Engine::dispatch`] and
/// [`Engine::ingest`].
#[derive(Debug, Clone, Default)]
pub struct Engine {
    state: AppState,
    history: History,
    /// Threading indexes kept between merges, per account, with the `index_epoch` they were
    /// built at: rebuilding one costs ~60 ms at 100k messages. Derived from `state`, never
    /// serialized.
    threaders: BTreeMap<AccountId, (u64, Threader)>,
    /// Bumped whenever messages change outside a merge (removed, placeholders added), which
    /// the kept indexes don't follow.
    index_epoch: u64,
    /// The thread list's rows kept between navigations (FLOW-20, [`preload::KeptListing`]).
    /// Derived from `state`, never serialized.
    listing: Option<preload::KeptListing>,
    /// Bumped before and after every input that may change what the rows depend on.
    listing_epoch: u64,
    /// How many times the rows were listed rather than reused ([`Engine::listing_builds`]).
    listing_builds: u64,
    /// The messages the last navigation pre-loaded (ADR 0018): `preload_around`'s and the
    /// collapsed messages of `open_thread`, not the unread pre-load. The next navigation drops
    /// those it moved away from (`DropPreloads`). Derived, never serialized.
    preloaded: BTreeSet<MessageId>,
    /// The messages whose download in flight the unread INBOX pre-load started (class
    /// `maintenance`): a navigation that pre-loads one asks again as `soon`, and the lane raises
    /// it in place (ADR 0018). Derived, never serialized.
    prefetched: BTreeSet<MessageId>,
}

/// The result of applying one command, before history bookkeeping.
struct Applied {
    outcome: Outcome,
    /// `(label, inverse commands)` if the command is undoable.
    undo: Option<(String, Vec<Command>)>,
}

impl Applied {
    fn plain(outcome: Outcome) -> Self {
        Self {
            outcome,
            undo: None,
        }
    }
}

impl Engine {
    /// Leaves the settings page: a navigation command shows its target (MISC-26).
    fn close_settings(&mut self) {
        self.state.view.settings = None;
    }

    /// An engine over an existing state (e.g. a snapshot loaded from the store). Ops that were
    /// running when the state was saved are queued again (every remote step is safe to repeat).
    pub fn new(state: AppState) -> Self {
        let mut state = state;
        for op in state.outbox.values_mut() {
            if op.state == OpState::Running {
                op.state = OpState::Queued;
            }
        }
        // Saves that were running are simply made again (the draft still needs saving).
        state.status.drafts_saving.clear();
        // Approval requests go with their drafts.
        let drafts = state.drafts.clone();
        state
            .approvals
            .retain(|_, approval| drafts.contains_key(&approval.draft));
        // Server searches in flight never report; their hits are in the cache anyway.
        state.status.searches.clear();
        // Nor do fetches.
        state.status.fetching.clear();
        // A send is never made behind the user's back after a restart: scheduled sends lost
        // their undo window, and an interrupted one may or may not have left.
        // Not on a device of a dail server: the server sends, and knows better.
        // The sends of an account in direct mode are this device's, but for the server's own.
        let own = |draft: &crate::draft::Draft| {
            state.link.as_ref().is_none_or(|link| {
                let direct = link.direct.get(&draft.account);
                direct.is_some_and(|d| !d.server_sends.contains(&draft.id))
            })
        };
        for draft in state.drafts.values_mut().filter(|draft| own(draft)) {
            if draft.sending {
                draft.send_error =
                    Some("sending was interrupted; check Sent before sending it again".to_owned());
            } else if draft.send_at.is_some() {
                draft.send_error =
                    Some("the scheduled send was cancelled by a restart; send it again".to_owned());
            }
            draft.sending = false;
            draft.send_at = None;
        }
        // The link is not up yet: a return starts over with the next `hello`.
        if let Some(link) = state.link.as_mut() {
            for direct in link.direct.values_mut() {
                direct.returning = None;
            }
        }
        Self {
            state,
            history: History::default(),
            threaders: BTreeMap::new(),
            index_epoch: 0,
            listing: None,
            listing_epoch: 0,
            listing_builds: 0,
            preloaded: BTreeSet::new(),
            prefetched: BTreeSet::new(),
        }
    }

    /// The account's threading index: the kept one if nothing changed since, else a new one.
    fn take_threader(&mut self, account: AccountId) -> Threader {
        match self.threaders.remove(&account) {
            Some((epoch, threader)) if epoch == self.index_epoch => threader,
            _ => Threader::new(account, self.state.messages.values()),
        }
    }

    /// Keeps the index a merge brought up to date.
    fn keep_threader(&mut self, account: AccountId, threader: Threader) {
        self.threaders.insert(account, (self.index_epoch, threader));
    }

    /// Messages changed in a way the kept threading indexes don't follow.
    fn messages_changed(&mut self) {
        self.index_epoch = self.index_epoch.wrapping_add(1);
    }

    /// Read-only view of the current state.
    pub fn state(&self) -> &AppState {
        &self.state
    }

    /// How many times the engine listed the thread list's rows instead of reusing the kept ones
    /// (FLOW-20). A diagnostic for tests and measurements; it is not state.
    pub fn listing_builds(&self) -> u64 {
        self.listing_builds
    }

    /// Read-only view of the undo/redo history.
    pub fn history(&self) -> &History {
        &self.history
    }

    /// User/agent intent. Validates, mutates, records history and returns the effects to run. A
    /// rejected command leaves the state and the history untouched.
    ///
    /// In mirror mode (`state.link` set, ADR 0017) the command applies locally as usual, but only
    /// the effects that stay on the device are returned. While the link is not online a command
    /// is queued in `link.queued` or refused (`error_014_refused_offline`) as its
    /// [`Command::offline_policy`] says, and a change of the queue is persisted (see
    /// [`crate::link`]).
    ///
    /// A command from a paired device with an `only` account scope (`ctx.device`, ADR 0017
    /// Amendment 1) must reach only accounts it carries ([`Command::account_reach`]), else it
    /// is refused (`error_015_outside_device_scope`). Its queries, and the commands that do not
    /// run on a server (its view, its appearance), run on the projection of the state on its
    /// scope ([`crate::scope_state`]): their receipts hold only what it carries, their changes
    /// are dropped, and only a query's effects run.
    ///
    /// Only opening a list and the navigation inside it keep the thread list's rows for the next
    /// navigation; every other command drops them, before it runs and after (FLOW-20).
    pub fn dispatch(&mut self, cmd: Command, ctx: &Ctx) -> Result<Outcome, CoreError> {
        let keeps = preload::keeps_listing(&cmd);
        if !keeps {
            self.listing_changed();
        }
        let outcome = self.dispatch_kept(cmd, ctx);
        if !keeps {
            self.listing_changed();
        }
        outcome
    }

    /// [`Engine::dispatch`] within the rule on the kept rows.
    fn dispatch_kept(&mut self, cmd: Command, ctx: &Ctx) -> Result<Outcome, CoreError> {
        self.state.revision.bump();
        if let Some(scope) = self.only_scope(ctx) {
            if !self.reach(&cmd).within(&scope, &self.state) {
                return Err(CoreError::OutsideDeviceScope {
                    command: cmd.name().to_owned(),
                });
            }
            if cmd.kind() == crate::CommandKind::Query || !cmd.placement().on_server() {
                return self.dispatch_projected(cmd, ctx, &scope);
            }
        }
        self.refuse_agent_direct(&cmd, ctx)?;
        let plan = self.plan(&cmd, ctx);
        self.refuse_offline(&cmd, &plan)?;
        let prefs = self.state.view.prefs();
        let queue = self.queue_mark();
        let mut outcome = self.dispatch_unsettled(cmd, ctx)?;
        self.settle_view();
        self.persist_view_prefs(&prefs, &mut outcome);
        self.mirror(&mut outcome, plan);
        self.settle_returns(ctx.now_ms, &mut outcome);
        self.persist_queue(queue, &mut outcome);
        Ok(outcome)
    }

    /// The account scope of the device that submitted an input (`ctx.device`), if it carries
    /// only some accounts; `None` for every local input and for a device with every account.
    fn only_scope(&self, ctx: &Ctx) -> Option<crate::link::AccountScope> {
        let scope = crate::scoping::device_scope(&self.state, ctx.device?);
        (!scope.is_all()).then_some(scope)
    }

    /// The accounts the input's device carries: every account for a local input.
    fn carried(&self, ctx: &Ctx) -> crate::link::AccountScope {
        ctx.device.map_or(crate::link::AccountScope::All, |device| {
            crate::scoping::device_scope(&self.state, device)
        })
    }

    /// What `cmd` reaches; `undo` and `redo` reach what the step they would apply reaches.
    fn reach(&self, cmd: &Command) -> crate::scoping::AccountReach {
        let step = match cmd {
            Command::Undo {} => self
                .history
                .peek_undo()
                .map(|entry| entry.inverse.as_slice()),
            Command::Redo {} => self
                .history
                .peek_redo()
                .map(|entry| std::slice::from_ref(&entry.forward)),
            _ => None,
        };
        step.unwrap_or_default()
            .iter()
            .fold(cmd.account_reach(&self.state), |reach, cmd| {
                reach.union(cmd.account_reach(&self.state))
            })
    }

    /// Runs `cmd` of a scoped device on the projection of the state on `scope`: a query's
    /// receipt and effects come from what the device carries; a command that does not run on
    /// a server (the device's view or appearance) changes nothing here and runs nothing.
    fn dispatch_projected(
        &self,
        cmd: Command,
        ctx: &Ctx,
        scope: &crate::link::AccountScope,
    ) -> Result<Outcome, CoreError> {
        let query = cmd.kind() == crate::CommandKind::Query;
        // With the usernames: the effects of a query (a login test, a fetch) need them, and no
        // query's receipt holds an account.
        let mut projected = Self {
            state: crate::scoping::carried_state(&self.state, scope),
            ..Self::default()
        };
        let ctx = Ctx {
            device: None,
            ..*ctx
        };
        let mut outcome = projected.dispatch(cmd, &ctx)?;
        if !query {
            outcome.effects.clear();
        }
        Ok(outcome)
    }

    /// Saves the view preferences if the input changed them (`[view]`, UX-1).
    fn persist_view_prefs(&self, before: &ViewPrefs, outcome: &mut Outcome) {
        let prefs = self.state.view.prefs();
        if prefs != *before {
            outcome.effects.push(Effect::PersistState {
                delta: PersistDelta::View(prefs),
            });
        }
    }

    /// Keeps `ViewState` consistent after every change: a composer whose draft is gone closes,
    /// the focus leaves a pane that is no longer shown, and a checked thread that left the list
    /// (moved, archived, hidden by the filter) is unchecked.
    fn settle_view(&mut self) {
        if !self.state.view.checked.is_empty() {
            self.visible_rows();
            if let Some(kept) = &self.listing {
                let shown = kept.rows();
                self.state.view.checked.retain(|id| shown.contains(id));
            }
        }
        let AppState {
            view,
            drafts,
            mailboxes,
            accounts,
            ..
        } = &mut self.state;
        view.settle(|id| drafts.contains_key(id));
        // Focus mode ends with its mailbox or account.
        let gone = match view.focused {
            Some(FocusTarget::Mailbox(id)) => !mailboxes.contains_key(&id),
            Some(FocusTarget::Account(id)) => !accounts.contains_key(&id),
            None => false,
        };
        if gone {
            view.focused = None;
        }
    }

    fn dispatch_unsettled(&mut self, cmd: Command, ctx: &Ctx) -> Result<Outcome, CoreError> {
        match cmd {
            Command::Undo {} => self.undo(ctx),
            Command::Redo {} => self.redo(ctx),
            cmd => {
                check_origin(&cmd, ctx)?;
                let forward = self.recorded_forward(&cmd);
                let Applied { mut outcome, undo } = self.apply(cmd, ctx)?;
                if let Some((label, inverse)) = undo {
                    outcome.receipt.undo_label = Some(label.clone());
                    self.history.record(
                        HistoryEntry {
                            label,
                            forward,
                            inverse,
                            id_seed: ctx.id_seed,
                        },
                        self.history_cap(),
                    );
                }
                Ok(outcome)
            }
        }
    }

    /// Fact from the outside world (the result of an `Effect`). Never recorded in history.
    /// In mirror mode only the effects that stay on the device are returned.
    ///
    /// Every event but a body's arrival (while no row can depend on it) and the bookkeeping
    /// that cannot change the rows (`persisted`, `network_changed`, ...) drops the thread
    /// list's kept rows, before it is applied and after (FLOW-20).
    pub fn ingest(&mut self, event: Event, ctx: &Ctx) -> Result<Outcome, CoreError> {
        let keeps = preload::event_keeps_listing(&event, &self.state.view);
        if !keeps {
            self.listing_changed();
        }
        let outcome = self.ingest_kept(event, ctx);
        if !keeps {
            self.listing_changed();
        }
        outcome
    }

    /// [`Engine::ingest`] within the rule on the kept rows.
    fn ingest_kept(&mut self, mut event: Event, ctx: &Ctx) -> Result<Outcome, CoreError> {
        self.state.revision.bump();
        if self.is_late(&event) {
            let receipt = CommandReceipt::event(event.name());
            return Ok(Outcome::new(
                receipt.with_data(serde_json::json!({ "ignored": true })),
            ));
        }
        crate::login::hide_logins(&mut event, &self.state);
        // A tick says what time it is.
        let now_ms = match event {
            Event::Tick { now_ms } => now_ms,
            _ => ctx.now_ms,
        };
        let prefs = self.state.view.prefs();
        let queue = self.queue_mark();
        let mut outcome = self.ingest_unsettled(event, ctx)?;
        self.settle_view();
        self.persist_view_prefs(&prefs, &mut outcome);
        self.mirror(&mut outcome, link::Plan::default());
        self.settle_returns(now_ms, &mut outcome);
        self.persist_queue(queue, &mut outcome);
        Ok(outcome)
    }

    fn ingest_unsettled(&mut self, event: Event, ctx: &Ctx) -> Result<Outcome, CoreError> {
        let receipt = CommandReceipt::event(event.name());
        match event {
            Event::AccountVerified { .. }
            | Event::AccountVerifyFailed { .. }
            | Event::SecretStored { .. }
            | Event::SecretDeleted { .. }
            | Event::SecretFailed { .. } => Ok(self.ingest_account_event(event, ctx, receipt)),
            Event::MailboxesListed { account, mailboxes } => {
                Ok(self.ingest_mailboxes_listed(account, mailboxes, ctx, receipt))
            }
            Event::EnvelopesFetched {
                account,
                mailbox,
                uid_validity,
                uid_next,
                total,
                unread,
                envelopes,
            } => {
                let (mut outcome, added) = self.ingest_envelopes_fetched(
                    sync::FetchedEnvelopes {
                        account,
                        mailbox,
                        uid_validity,
                        uid_next,
                        total,
                        unread,
                        envelopes,
                    },
                    ctx,
                    receipt,
                );
                self.run_rules_on_fetch(mailbox, &added, ctx, &mut outcome);
                Ok(outcome)
            }
            Event::FlagsChanged {
                account,
                mailbox,
                uid_validity,
                from_uid,
                to_uid,
                flags,
                existing,
                vanished,
                highest_modseq,
            } => Ok(self.ingest_flags_changed(
                sync::ChangedFlags {
                    account,
                    mailbox,
                    uid_validity,
                    from_uid,
                    to_uid,
                    flags,
                    existing,
                    vanished,
                    highest_modseq,
                },
                ctx,
                receipt,
            )),
            Event::BodyFetched {
                message,
                blob,
                has_attachments,
                snippet,
            } => {
                let mut outcome = self.ingest_body(
                    message,
                    BodyState::Fetched { blob },
                    Some((has_attachments, snippet)),
                    receipt,
                );
                self.drafts_after_body(message, &mut outcome);
                Ok(outcome)
            }
            Event::BodyFetchFailed { message, error } => {
                let mut outcome =
                    self.ingest_body(message, BodyState::Failed { error }, None, receipt);
                self.drafts_after_body(message, &mut outcome);
                Ok(outcome)
            }
            Event::DraftRead {
                draft,
                message,
                body,
                bcc,
                attachments,
            } => Ok(self.ingest_draft_read(draft, message, Ok((body, bcc, attachments)), receipt)),
            Event::DraftReadFailed {
                draft,
                message,
                error,
            } => Ok(self.ingest_draft_read(draft, message, Err(error), receipt)),
            Event::SyncFailed {
                account,
                mailbox,
                error,
            } => Ok(self.ingest_sync_failed(account, mailbox, error, ctx, receipt)),
            Event::RemoteOpSucceeded { op } => Ok(self.ingest_op_succeeded(op, ctx, receipt)),
            Event::RemoteOpFailed {
                op,
                error,
                permanent,
            } => Ok(self.ingest_op_failed(op, error, permanent, ctx, receipt)),
            Event::Tick { now_ms } => Ok(self.ingest_tick(now_ms, receipt)),
            Event::CertificateOffered { host, port, cert } => {
                Ok(self.ingest_certificate_offered(&host, port, cert, receipt))
            }
            Event::NetworkChanged { metered } => {
                self.state.status.metered = metered;
                Ok(Outcome::new(receipt.affecting(EntityRef::Status)))
            }
            Event::Closing {} => Ok(self.ingest_closing(ctx, receipt)),
            Event::LinkChanged { status } => Ok(self.ingest_link_changed(status, receipt)),
            Event::RemoteSynced {
                revision,
                diff,
                snapshot,
            } => Ok(self.ingest_remote_synced(revision, &diff, snapshot, ctx, receipt)),
            Event::DevicePaired { device } => Ok(self.ingest_device_paired(device, receipt)),
            Event::DeviceSeen { id, at_ms } => Ok(self.ingest_device_seen(id, at_ms, receipt)),
            Event::LinkIdentified { device, role } => {
                Ok(self.ingest_link_identified(device, role, ctx, receipt))
            }
            Event::ServeFailed { error } => Ok(self.ingest_serve_failed(error, receipt)),
            Event::ServeListening {
                addresses,
                advertise,
                fingerprint,
            } => Ok(self.ingest_serve_listening(addresses, advertise, &fingerprint, receipt)),
            Event::LinkFailed { error, reason } => {
                Ok(self.ingest_link_failed(error, reason, ctx, receipt))
            }
            Event::DirectAvailable {} => Ok(self.ingest_direct_available(ctx, receipt)),
            Event::DeviceLoginRefused { account, error } => {
                Ok(self.ingest_device_login_refused(account, error, ctx, receipt))
            }
            Event::BodyMissing { message, blob } => {
                Ok(self.ingest_body_missing(message, &blob, receipt))
            }
            Event::ReturnReady { account, round } => {
                Ok(self.ingest_return_ready(account, round, receipt))
            }
            Event::DeviceCredentialsStored {
                account,
                attempt,
                verified,
                error,
            } => {
                let verified_ms = verified.then_some(ctx.now_ms);
                Ok(self.ingest_credentials_stored(
                    account,
                    attempt,
                    verified_ms,
                    error,
                    ctx,
                    receipt,
                ))
            }
            Event::DeviceCredentialsFailed {
                account,
                attempt,
                error,
            } => Ok(self.ingest_credentials_failed(account, attempt, error, receipt)),
            Event::ServerPaired { fingerprint } => {
                Ok(self.ingest_server_paired(&fingerprint, receipt))
            }
            Event::ServerOffered {
                host,
                port,
                fingerprint,
            } => Ok(self.ingest_server_offered(&host, port, &fingerprint, receipt)),
            Event::QueuedDelivered { request_id } => {
                Ok(self.ingest_queued_delivered(request_id, receipt))
            }
            Event::QueuedRejected {
                request_id,
                code,
                error,
                at_ms,
            } => Ok(self.ingest_queued_rejected(request_id, code, error, at_ms, receipt)),
            Event::QueuedSent { request_id } => Ok(self.ingest_queued_sent(request_id, receipt)),
            Event::Requeued { entry } => Ok(self.ingest_requeued(*entry, receipt)),
            Event::DraftSaved { draft, revision } => {
                Ok(self.ingest_draft_saved(draft, Ok(revision), ctx, receipt))
            }
            Event::DraftSaveFailed { draft, error } => {
                Ok(self.ingest_draft_saved(draft, Err(error), ctx, receipt))
            }
            Event::KeywordsRefused { account, path } => {
                Ok(self.ingest_keywords_refused(account, &path, receipt))
            }
            Event::SettingsRead {
                account,
                copy,
                document,
            } => Ok(self.ingest_settings_read(account, copy, document.as_deref(), ctx, receipt)),
            Event::SettingsWritten { account } => {
                Ok(self.ingest_settings_written(account, ctx, receipt))
            }
            Event::SettingsFailed {
                account,
                write,
                error,
            } => Ok(self.ingest_settings_failed(account, write, error, ctx, receipt)),
            Event::FolderManaged { account, .. } => {
                Ok(self.ingest_folder(account, None, ctx, receipt))
            }
            Event::FolderFailed { account, error, .. } => {
                Ok(self.ingest_folder(account, Some(error), ctx, receipt))
            }
            Event::DraftDeleted { draft } => {
                Ok(Outcome::new(receipt.affecting(EntityRef::Draft(draft))))
            }
            Event::DraftDeleteFailed {
                account,
                draft,
                error,
            } => Ok(self.ingest_draft_delete_failed(account, draft, error, ctx, receipt)),
            Event::MessageSent {
                draft,
                sent_copy_error,
            } => Ok(self.ingest_message_sent(draft, sent_copy_error, ctx, receipt)),
            Event::SendFailed { draft, error } => {
                Ok(self.ingest_send_failed(draft, error, receipt))
            }
            Event::AttachmentInspected {
                draft,
                path,
                size,
                content_type,
            } => Ok(self.ingest_attachment(
                draft,
                &path,
                crate::draft::AttachmentState::Ready { size, content_type },
                receipt,
            )),
            Event::AttachmentFailed { draft, path, error } => Ok(self.ingest_attachment(
                draft,
                &path,
                crate::draft::AttachmentState::Failed { error },
                receipt,
            )),
            Event::ServersDiscovered {
                email,
                imap,
                smtp,
                source,
            } => Ok(self.ingest_discovery(
                email,
                Ok(crate::state::DiscoveredServers { imap, smtp, source }),
                receipt,
            )),
            Event::DiscoveryFailed { email, error } => {
                Ok(self.ingest_discovery(email, Err(error), receipt))
            }
            Event::IndexSearched { search, hits } => {
                Ok(self.ingest_index_search(search, Ok(hits), ctx, receipt))
            }
            Event::IndexSearchFailed { search, error } => {
                Ok(self.ingest_index_search(search, Err(error), ctx, receipt))
            }
            Event::StoreCompacted {
                removed_blobs,
                freed_bytes,
            } => Ok(self.ingest_compacted(
                crate::state::Compaction::Done {
                    at_ms: ctx.now_ms,
                    removed_blobs,
                    freed_bytes,
                },
                receipt,
            )),
            Event::CompactFailed { error } => Ok(self.ingest_compacted(
                crate::state::Compaction::Failed {
                    at_ms: ctx.now_ms,
                    error,
                },
                receipt,
            )),
            Event::OlderFetched {
                account,
                mailbox,
                uid_validity,
                envelopes,
                complete,
            } => Ok(self.ingest_older(
                account,
                mailbox,
                Ok((uid_validity, envelopes, complete)),
                ctx,
                receipt,
            )),
            Event::BackfillFailed {
                account,
                mailbox,
                error,
            } => Ok(self.ingest_older(account, mailbox, Err(error), ctx, receipt)),
            Event::MailboxWatched {
                account,
                mailbox,
                changed,
            } => Ok(self.ingest_watched(account, mailbox, changed, receipt)),
            Event::WatchFailed {
                account,
                mailbox,
                error,
                unsupported,
            } => Ok(self.ingest_watch_failed(account, mailbox, error, unsupported, ctx, receipt)),
            Event::AttachmentsSaved { message, files } => Ok(self.ingest_saved(
                message,
                crate::state::SaveState::Saved { files },
                ctx,
                receipt,
            )),
            Event::AttachmentsSaveFailed {
                message,
                files,
                error,
            } => Ok(self.ingest_saved(
                message,
                crate::state::SaveState::Failed { files, error },
                ctx,
                receipt,
            )),
            Event::SearchResults {
                account,
                mailbox,
                uid_validity,
                search,
                started_ms,
                mailboxes,
                envelopes,
            } => Ok(self.ingest_search_results(
                search::SearchRound {
                    account,
                    mailbox,
                    search,
                    started_ms,
                    mailboxes,
                },
                Ok((uid_validity, envelopes)),
                ctx,
                receipt,
            )),
            Event::SearchFailed {
                account,
                mailbox,
                search,
                started_ms,
                mailboxes,
                error,
            } => Ok(self.ingest_search_results(
                search::SearchRound {
                    account,
                    mailbox,
                    search,
                    started_ms,
                    mailboxes,
                },
                Err(error),
                ctx,
                receipt,
            )),
            Event::UpdateHostDetected { host } => {
                Ok(self.ingest_update_host(host, ctx.now_ms, receipt))
            }
            Event::UpdateChecked { manifest } => {
                Ok(self.ingest_update_checked(manifest, ctx.now_ms, receipt))
            }
            Event::UpdateDownloaded { version, path } => {
                Ok(self.ingest_update_downloaded(version, path, receipt))
            }
            Event::UpdateInstalled { version } => {
                Ok(self.ingest_update_installed(version, receipt))
            }
            Event::UpdateFailed { reason } => {
                Ok(self.ingest_update_failed(reason, ctx.now_ms, receipt))
            }
            Event::Persisted {} => {
                self.state.status.persist_error = None;
                Ok(Outcome::new(receipt.affecting(EntityRef::Status)))
            }
            Event::PersistFailed { error } => {
                self.state.status.persist_error = Some(error);
                Ok(Outcome::new(receipt.affecting(EntityRef::Status)))
            }
        }
    }

    fn history_cap(&self) -> usize {
        usize::try_from(self.state.settings.history_cap).unwrap_or(usize::MAX)
    }

    /// Applies one command without touching the history.
    fn apply(&mut self, cmd: Command, ctx: &Ctx) -> Result<Applied, CoreError> {
        let edited = match &cmd {
            Command::UpdateDraft { .. }
            | Command::SetDraftFrom { .. }
            | Command::AttachFile { .. }
            | Command::RemoveAttachment { .. } => cmd.draft_id(),
            _ => None,
        };
        let mut applied = self.apply_command(cmd, ctx)?;
        if let Some(draft) = edited.filter(|_| ctx.origin.is_agent()) {
            self.withdraw_on_agent_edit(draft, &mut applied);
        }
        Ok(applied)
    }

    fn apply_command(&mut self, cmd: Command, ctx: &Ctx) -> Result<Applied, CoreError> {
        let receipt = CommandReceipt::command(cmd.name(), cmd.kind());
        match cmd {
            Command::GetSettings {} => {
                // reason: serializing a plain struct cannot fail; `Null` is a harmless fallback.
                let data = serde_json::to_value(&self.state.settings).unwrap_or_default();
                Ok(Applied::plain(Outcome::new(
                    receipt.affecting(EntityRef::Settings).with_data(data),
                )))
            }
            Command::SetKeybinding { command, keys } => {
                self.set_keybinding(&command, keys, receipt)
            }
            Command::SetKeyPreset { preset } => Ok(self.set_key_preset(preset, receipt)),
            Command::SetTheme { mode, light, dark } => {
                self.set_theme(mode, light, dark, ctx.now_ms, receipt)
            }
            Command::SetSetting { key, value } => {
                let new = validate_setting(key, &value)?;
                // The legacy high-contrast values name a theme now (ADR 0008).
                if key == SettingKey::Theme && new >= 3 {
                    let (mode, light, dark) = if new == 3 {
                        (
                            ThemeMode::Dark,
                            None,
                            Some(HIGH_CONTRAST_DARK_THEME.to_owned()),
                        )
                    } else {
                        (
                            ThemeMode::Light,
                            Some(HIGH_CONTRAST_LIGHT_THEME.to_owned()),
                            None,
                        )
                    };
                    return self.set_theme(Some(mode), light, dark, ctx.now_ms, receipt);
                }
                let previous = key.get(&self.state.settings);
                key.set(&mut self.state.settings, new);
                // A shared setting is stamped in the synced document too (SET-7); the theme
                // mode as the document's `theme`.
                let synced = if key == SettingKey::Theme {
                    Some(self.stamp_theme(ctx.now_ms))
                } else if key.is_shared() {
                    Some(self.stamp_pref(key, new, ctx.now_ms))
                } else {
                    None
                };
                let mut outcome = Outcome::new(receipt.affecting(EntityRef::Settings).with_data(
                    serde_json::json!({
                        "key": key,
                        "value": new,
                        "previous": previous,
                    }),
                ))
                .with_effect(Effect::PersistState {
                    delta: PersistDelta::Settings(self.state.settings.clone()),
                });
                outcome.effects.extend(synced);
                let inverse = Command::SetSetting {
                    key,
                    value: serde_json::Value::from(previous),
                };
                Ok(Applied {
                    outcome,
                    undo: Some((format!("Set {}", key.as_str()), vec![inverse])),
                })
            }
            Command::OpenPalette {} => {
                self.state.view.palette_open = true;
                Ok(Applied::plain(Outcome::new(
                    receipt.affecting(EntityRef::View),
                )))
            }
            Command::ClosePalette {} => {
                self.state.view.palette_open = false;
                Ok(Applied::plain(Outcome::new(
                    receipt.affecting(EntityRef::View),
                )))
            }
            Command::AddAccount {
                preset,
                email,
                display_name,
                password,
                imap,
                smtp,
                login,
            } => self.add_account(
                accounts::NewAccount {
                    preset,
                    email,
                    display_name,
                    password,
                    imap,
                    smtp,
                    login,
                },
                ctx,
                receipt,
            ),
            Command::TestAccount { id } => self.test_account(id, receipt).map(Applied::plain),
            Command::UpdateAccount {
                id,
                display_name,
                imap,
                smtp,
                login,
            } => self.update_account(
                accounts::AccountPatch {
                    id,
                    display_name,
                    imap,
                    smtp,
                    login,
                },
                ctx,
                receipt,
            ),
            Command::SetPassword { id, password } => {
                self.set_password(id, password, receipt).map(Applied::plain)
            }
            Command::SetIdentity {
                account,
                email,
                name,
                signature,
            } => self.set_identity(
                account,
                crate::account::Identity {
                    email,
                    name,
                    signature,
                },
                receipt,
            ),
            Command::RemoveIdentity { account, email } => {
                self.remove_identity(account, &email, receipt)
            }
            Command::TrustCertificate { account, sha256 } => {
                self.trust_certificate(account, &sha256, receipt)
            }
            Command::ForgetCertificate { account, sha256 } => {
                self.forget_certificate(account, &sha256, receipt)
            }
            Command::SetMailboxIdentity { mailbox, email } => {
                self.set_mailbox_identity(mailbox, email, receipt)
            }
            Command::SetDraftFrom { id, email } => self.set_draft_from(id, &email, ctx, receipt),
            Command::RemoveAccount { id, confirm } => self
                .remove_account(id, confirm, receipt)
                .map(Applied::plain),
            Command::CheckForUpdates {} => self.check_for_updates(receipt).map(Applied::plain),
            Command::DownloadUpdate {} => self.download_update(receipt).map(Applied::plain),
            Command::InstallUpdate { confirm } => {
                self.install_update(confirm, receipt).map(Applied::plain)
            }
            Command::SkipUpdateVersion { version } => self.skip_update_version(version, receipt),
            Command::SetUpdatePolicy {
                checks,
                interval_hours,
            } => self.set_update_policy(checks, interval_hours, ctx.now_ms, receipt),
            Command::SyncNow { account } => {
                let carried = self.direct_scope().unwrap_or_else(|| self.carried(ctx));
                self.sync_now(account, &carried, ctx, receipt)
                    .map(Applied::plain)
            }
            Command::PullSettings { account } => {
                self.pull_settings(account, receipt).map(Applied::plain)
            }
            Command::PushSettings {} => self.push_settings(ctx, receipt).map(Applied::plain),
            Command::SetSettingsAccount { account } => self.set_settings_account(account, receipt),
            Command::ListRules {} => Ok(Applied::plain(self.list_rules(receipt))),
            Command::SaveRule { id, rule } => self.save_rule(id, rule, ctx, receipt),
            Command::DeleteRule { id } => self.delete_rule(id, ctx, receipt),
            Command::EnableRule { id, enabled } => self.enable_rule(id, enabled, ctx, receipt),
            Command::ApplyRules { mailbox } => self.apply_rules(mailbox, ctx, receipt),
            Command::ListMailboxes { account } => {
                self.list_mailboxes(account, receipt).map(Applied::plain)
            }
            Command::ListThreads {
                mailbox,
                offset,
                limit,
            } => self
                .list_threads(mailbox, offset, limit, receipt)
                .map(Applied::plain),
            Command::SetSyncWindow { mailbox, window } => {
                self.set_sync_window(mailbox, window, receipt)
            }
            Command::OpenMailbox { id } => self
                .open_mailbox(id, ctx.now_ms, receipt)
                .inspect(|_| self.close_settings())
                .map(Applied::plain),
            Command::OpenUnifiedInbox {} => {
                self.close_settings();
                Ok(Applied::plain(self.open_unified_inbox(receipt)))
            }
            Command::SelectThreads { ids } => self
                .select_threads(ids, receipt)
                .inspect(|_| self.close_settings())
                .map(Applied::plain),
            Command::CheckThreads { ids } => {
                self.check_threads(ids, true, receipt).map(Applied::plain)
            }
            Command::UncheckThreads { ids } => {
                self.check_threads(ids, false, receipt).map(Applied::plain)
            }
            Command::OpenThread { id } => self
                .open_thread(id, receipt)
                .inspect(|_| self.close_settings())
                .map(Applied::plain),
            Command::CloseThread {} => Ok(Applied::plain(self.close_thread(receipt))),
            Command::ExpandMessages { ids } => {
                self.set_expanded(ids, true, receipt).map(Applied::plain)
            }
            Command::CollapseMessages { ids } => {
                self.set_expanded(ids, false, receipt).map(Applied::plain)
            }
            Command::ShowBodyAs { message, format } => self
                .show_body_as(message, format, receipt)
                .map(Applied::plain),
            Command::GetThread {
                id, include_body, ..
            } => {
                let outcome = self.get_thread(id, include_body, receipt)?;
                self.claim_query_bodies(&outcome);
                Ok(Applied::plain(outcome))
            }
            Command::GetMessage { id, include_body } => {
                let outcome = self.get_message(id, include_body, receipt)?;
                self.claim_query_bodies(&outcome);
                Ok(Applied::plain(outcome))
            }
            Command::SaveAttachments {
                message,
                parts,
                dir,
            } => self
                .save_attachments(message, parts, dir, ctx, receipt)
                .map(Applied::plain),
            Command::PinMailbox { id } => self.mailbox_pref(id, MailboxPref::Pin, receipt),
            Command::UnpinMailbox { id } => self.mailbox_pref(id, MailboxPref::Unpin, receipt),
            Command::HideMailbox { id } => self.mailbox_pref(id, MailboxPref::Hide, receipt),
            Command::ShowMailbox { id } => self.mailbox_pref(id, MailboxPref::Show, receipt),
            Command::ShowImagesFrom { sender } => self.images_from(&sender, true, receipt),
            Command::HideImagesFrom { sender } => self.images_from(&sender, false, receipt),
            Command::MarkRead { ids, messages } => self.set_flag(
                flag_change(FlagKind::Seen, true, ids, messages),
                ctx,
                receipt,
            ),
            Command::MarkUnread { ids, messages } => self.set_flag(
                flag_change(FlagKind::Seen, false, ids, messages),
                ctx,
                receipt,
            ),
            Command::PinThreads { ids, messages } => self.set_flag(
                flag_change(FlagKind::Pinned, true, ids, messages),
                ctx,
                receipt,
            ),
            Command::UnpinThreads { ids, messages } => self.set_flag(
                flag_change(FlagKind::Pinned, false, ids, messages),
                ctx,
                receipt,
            ),
            Command::Star { ids, messages } => self.set_flag(
                flag_change(FlagKind::Flagged, true, ids, messages),
                ctx,
                receipt,
            ),
            Command::Unstar { ids, messages } => self.set_flag(
                flag_change(FlagKind::Flagged, false, ids, messages),
                ctx,
                receipt,
            ),
            Command::ArchiveThreads { ids, messages } => self.move_messages(
                moves::MoveRequest {
                    kind: moves::MoveKind::Archive,
                    threads: ids,
                    messages,
                },
                ctx,
                receipt,
            ),
            Command::TrashThreads { ids, messages } => self.move_messages(
                moves::MoveRequest {
                    kind: moves::MoveKind::Trash,
                    threads: ids,
                    messages,
                },
                ctx,
                receipt,
            ),
            Command::MarkJunk { ids, messages } => self.move_messages(
                moves::MoveRequest {
                    kind: moves::MoveKind::Junk,
                    threads: ids,
                    messages,
                },
                ctx,
                receipt,
            ),
            Command::MarkNotJunk { ids, messages } => self.move_messages(
                moves::MoveRequest {
                    kind: moves::MoveKind::NotJunk,
                    threads: ids,
                    messages,
                },
                ctx,
                receipt,
            ),
            Command::ListPendingOps { account } => {
                self.list_pending_ops(account, receipt).map(Applied::plain)
            }
            Command::RetryPendingOps { id } => {
                let carried = self.carried(ctx);
                self.retry_pending_ops(id, &carried, ctx, receipt)
                    .map(Applied::plain)
            }
            Command::DiscardPendingOp { id } => self
                .discard_pending_op(id, ctx, receipt)
                .map(Applied::plain),
            Command::MoveThreads { ids, messages, to } => self.move_messages(
                moves::MoveRequest {
                    kind: moves::MoveKind::To(to),
                    threads: ids,
                    messages,
                },
                ctx,
                receipt,
            ),
            Command::CreateDraft {
                account,
                to,
                cc,
                bcc,
                subject,
                body,
            } => self.create_draft(
                account,
                drafts::DraftFields {
                    to: Some(to),
                    cc: Some(cc),
                    bcc: Some(bcc),
                    subject: Some(subject),
                    body: Some(body),
                },
                ctx,
                receipt,
            ),
            Command::Reply { message, body } => {
                self.answer(message, body, drafts::Answer::Reply, ctx, receipt)
            }
            Command::ReplyAll { message, body } => {
                self.answer(message, body, drafts::Answer::ReplyAll, ctx, receipt)
            }
            Command::Forward { message, body } => {
                self.answer(message, body, drafts::Answer::Forward, ctx, receipt)
            }
            Command::UpdateDraft {
                id,
                to,
                cc,
                bcc,
                subject,
                body,
            } => self.update_draft(
                id,
                drafts::DraftFields {
                    to,
                    cc,
                    bcc,
                    subject,
                    body,
                },
                ctx,
                receipt,
            ),
            Command::DiscardDraft {
                id,
                keep_server_copy,
            } => self.discard_draft(id, keep_server_copy, receipt),
            Command::EditDraft { message } => self.edit_draft(message, ctx, receipt),
            Command::RestoreDraft { draft } => self.restore_draft(*draft, ctx, receipt),
            Command::AttachFile { draft, path, index } => {
                self.attach_file(draft, path, index, ctx, receipt)
            }
            Command::RemoveAttachment { draft, index } => {
                self.remove_attachment(draft, index, ctx, receipt)
            }
            Command::SendDraft { id } => self.send_draft(id, ctx, receipt),
            Command::CancelSend { id } => self.cancel_send(id, ctx, receipt),
            Command::Search {
                query,
                account,
                offset,
                limit,
                server,
                order,
            } => self
                .search(
                    search::SearchRequest {
                        query: &query,
                        account,
                        offset,
                        limit,
                        server,
                        order,
                    },
                    ctx,
                    receipt,
                )
                .map(Applied::plain),
            Command::SetSearch { query } => self
                .set_search(query, ctx, receipt)
                .inspect(|_| self.close_settings())
                .map(Applied::plain),
            Command::ClearSearch {} => Ok(Applied::plain(self.clear_search(receipt))),
            Command::OpenComposer { id } => self.open_composer(id, receipt).map(Applied::plain),
            Command::CloseComposer {} => Ok(Applied::plain(self.close_composer(receipt))),
            Command::OpenSettings { section } => {
                let view = &mut self.state.view;
                let section = section.or(view.settings).unwrap_or_default();
                view.settings = Some(section);
                Ok(Applied::plain(Outcome::new(
                    receipt
                        .affecting(EntityRef::View)
                        .with_data(serde_json::json!({ "settings": section })),
                )))
            }
            Command::CloseSettings {} => {
                let closed = self.state.view.settings.take();
                Ok(Applied::plain(Outcome::new(
                    receipt
                        .affecting(EntityRef::View)
                        .with_data(serde_json::json!({ "closed": closed })),
                )))
            }
            Command::FocusPane { pane } => self.focus_pane(pane, receipt).map(Applied::plain),
            Command::CollapseFolders { keys } => {
                Ok(Applied::plain(self.set_collapsed(keys, true, receipt)?))
            }
            Command::ExpandFolders { keys } => {
                Ok(Applied::plain(self.set_collapsed(keys, false, receipt)?))
            }
            Command::FocusMailbox { id, account } => Ok(Applied::plain(
                self.focus_mailbox(id, account, ctx.now_ms, receipt)?,
            )),
            Command::ClearFocus {} => Ok(Applied::plain(self.clear_focus(receipt))),
            Command::SetListFilter {
                unread,
                starred,
                attachments,
            } => Ok(Applied::plain(self.set_list_filter(
                unread,
                starred,
                attachments,
                receipt,
            ))),
            Command::CreateFolder { account, path } => self
                .create_folder(account, &path, ctx, receipt)
                .map(Applied::plain),
            Command::RenameFolder { id, path } => self.rename_folder(id, &path, receipt),
            Command::DeleteFolder { id, confirm } => {
                self.delete_folder(id, confirm, receipt).map(Applied::plain)
            }
            Command::EmptyTrash { account, confirm } => self
                .empty_folder(account, moves::MoveKind::Trash, confirm, ctx, receipt)
                .map(Applied::plain),
            Command::EmptyJunk { account, confirm } => self
                .empty_folder(account, moves::MoveKind::Junk, confirm, ctx, receipt)
                .map(Applied::plain),
            Command::MarkMailboxRead { id } => self.mark_mailbox_read(id, ctx, receipt),
            Command::ToggleSidebar {} => Ok(Applied::plain(self.toggle_sidebar(receipt))),
            Command::GetView {} => Ok(Applied::plain(self.get_view(receipt))),
            Command::DiscoverServers { email } => {
                self.discover_servers(&email, receipt).map(Applied::plain)
            }
            Command::CompactStore {} => Ok(Applied::plain(self.compact_store(ctx, receipt))),
            Command::ListApprovals {} => Ok(Applied::plain(self.list_approvals(receipt))),
            Command::ListContacts { query, limit } => self
                .list_contacts(&query, limit, receipt)
                .map(Applied::plain),
            Command::ApproveRequest { id } => self.approve_request(id, ctx, receipt),
            Command::RejectRequest { id } => self.reject_request(id, receipt).map(Applied::plain),
            Command::ListDevices {} => Ok(Applied::plain(self.list_devices(receipt))),
            Command::StartPairing {
                role,
                name,
                accounts,
            } => self
                .start_pairing(role, &name, accounts, ctx, receipt)
                .map(Applied::plain),
            Command::RevokeDevice { id, confirm } => {
                self.revoke_device(id, confirm, receipt).map(Applied::plain)
            }
            Command::SetDeviceAccounts { device, accounts } => self
                .set_device_accounts(device, accounts, receipt)
                .map(Applied::plain),
            Command::ConnectServer { host, port } => self
                .connect_server(&host, port, receipt)
                .map(Applied::plain),
            Command::TrustServer { fingerprint, code } => self
                .trust_server(&fingerprint, &code, ctx, receipt)
                .map(Applied::plain),
            Command::DisconnectServer { confirm } => {
                self.disconnect_server(confirm, receipt).map(Applied::plain)
            }
            Command::SetDeviceCredentials {
                account,
                login,
                password,
                servers,
            } => self
                .set_device_credentials(account, login, password, servers, ctx, receipt)
                .map(Applied::plain),
            Command::ForgetDeviceCredentials { account } => self
                .forget_device_credentials(account, ctx, receipt)
                .map(Applied::plain),
            Command::RetryOffline {} => self.retry_offline(ctx, receipt).map(Applied::plain),
            Command::DismissOfflineRejection { id } => self
                .dismiss_offline_rejection(id, receipt)
                .map(Applied::plain),
            // History commands are handled by `dispatch`; nested undo is not a thing.
            Command::Undo {} => Err(CoreError::NothingToUndo),
            Command::Redo {} => Err(CoreError::NothingToRedo),
        }
    }

    /// Applies `commands` in order as one transaction: on error, state is restored.
    fn apply_all(
        &mut self,
        commands: &[Command],
        ctx: &Ctx,
        mut receipt: CommandReceipt,
    ) -> Result<Outcome, CoreError> {
        let snapshot = self.state.clone();
        let mut effects = Vec::new();
        for cmd in commands {
            match self.apply(cmd.clone(), ctx) {
                Ok(applied) => {
                    for entity in applied.outcome.receipt.affected {
                        if !receipt.affected.contains(&entity) {
                            receipt.affected.push(entity);
                        }
                    }
                    effects.extend(applied.outcome.effects);
                }
                Err(err) => {
                    self.state = snapshot;
                    return Err(err);
                }
            }
        }
        Ok(Outcome { receipt, effects })
    }

    fn undo(&mut self, ctx: &Ctx) -> Result<Outcome, CoreError> {
        let entry = self.history.pop_undo().ok_or(CoreError::NothingToUndo)?;
        let receipt = CommandReceipt::command("undo", crate::CommandKind::Mutation)
            .with_data(serde_json::json!({ "undone": entry.label }));
        match self.apply_all(&entry.inverse, ctx, receipt) {
            Ok(outcome) => {
                self.history.push_redo(entry);
                Ok(outcome)
            }
            Err(err) => {
                let cap = self.history_cap();
                self.history.push_undo(entry, cap);
                Err(err)
            }
        }
    }

    fn redo(&mut self, ctx: &Ctx) -> Result<Outcome, CoreError> {
        let entry = self.history.pop_redo().ok_or(CoreError::NothingToRedo)?;
        let receipt = CommandReceipt::command("redo", crate::CommandKind::Mutation)
            .with_data(serde_json::json!({ "redone": entry.label }));
        let ctx = Ctx {
            id_seed: entry.id_seed,
            ..*ctx
        };
        match self.apply_all(std::slice::from_ref(&entry.forward), &ctx, receipt) {
            Ok(mut outcome) => {
                outcome.receipt.undo_label = Some(entry.label.clone());
                let cap = self.history_cap();
                self.history.push_undo(entry, cap);
                Ok(outcome)
            }
            Err(err) => {
                self.history.push_redo(entry);
                Err(err)
            }
        }
    }
}

/// The agent policy (`CommandSpec::agents`): a user-only command is refused from every origin but
/// the user's. Only commands from front-ends get here; `undo`/`redo` apply commands from history,
/// which the engine built itself or which passed this check when they were first dispatched.
///
/// `Origin::Rule` is the engine's own sorting-rule run (ADR 0015): it may run only the rule
/// actions, so a rule can never send, forward, reply or change accounts, whatever its document
/// says.
fn check_origin(cmd: &Command, ctx: &Ctx) -> Result<(), CoreError> {
    let name = cmd.command_name();
    let rule_action = matches!(
        cmd,
        Command::MarkRead { .. }
            | Command::Star { .. }
            | Command::MoveThreads { .. }
            | Command::ArchiveThreads { .. }
    );
    let refused = match ctx.origin {
        Origin::Rule => !rule_action,
        _ => name.agent_access() == AgentAccess::UserOnly && !ctx.origin.is_user(),
    };
    if refused {
        return Err(CoreError::OriginNotAllowed {
            command: name.as_str().to_owned(),
            origin: ctx.origin.as_str().to_owned(),
        });
    }
    Ok(())
}

/// `error_004_not_found` for an `entity` (e.g. `"draft"`) and the ID that was looked up.
fn not_found(entity: &str, id: impl ToString) -> CoreError {
    CoreError::NotFound {
        entity: entity.to_owned(),
        id: id.to_string(),
    }
}

/// `error_002_invalid_argument` for `field`, with the reason and the fix.
fn invalid(field: &str, reason: impl Into<String>) -> CoreError {
    CoreError::InvalidArgument {
        field: field.to_owned(),
        reason: reason.into(),
    }
}

fn flag_change(
    flag: FlagKind,
    value: bool,
    threads: Vec<crate::ids::ThreadId>,
    messages: Vec<crate::ids::MessageId>,
) -> triage::FlagChange {
    triage::FlagChange {
        flag,
        value,
        threads,
        messages,
    }
}

fn validate_setting(key: SettingKey, value: &serde_json::Value) -> Result<u64, CoreError> {
    let number = value.as_u64().ok_or_else(|| {
        invalid(
            "value",
            format!("{} expects a non-negative integer", key.as_str()),
        )
    })?;
    if !key.accepts(number) {
        return Err(invalid(
            "value",
            format!("{} must be {}", key.as_str(), key.allowed()),
        ));
    }
    Ok(number)
}
