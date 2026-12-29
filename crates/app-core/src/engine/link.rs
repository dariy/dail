//! Mirror mode (ADR 0017): the engine of a device linked to a dail server, and the device's
//! link commands (`connect_server`, `trust_server`, `disconnect_server`, `retry_offline`,
//! `dismiss_offline_rejection`) with the runtime's `server_offered` and `link_failed`.

use std::collections::BTreeMap;

use serde_json::json;

use super::certificates::sha256_hex;
use super::{Engine, invalid, not_found};
use crate::account::{Secret, SecretRef};
use crate::command::Command;
use crate::ctx::Ctx;
use crate::diff::{MapDiff, StateDiff};
use crate::error::CoreError;
use crate::event::{Effect, MailDelta, PersistDelta};
use crate::history::History;
use crate::ids::{AccountId, IdGen, RequestId};
use crate::link::{
    DIRECT_FAILED_DIALS, DirectAccount, LinkFailure, LinkState, LinkStatus, OfflinePolicy,
    OfflineQueue, OfflineRejection, QueuedCommand, QueuedWork, ServerEndpoint, is_pairing_code,
};
use crate::receipt::{CommandReceipt, EntityRef, Outcome};
use crate::synced::LocalSettings;

/// The size and ends of the queue and the rejections, and since when the server is away, before
/// an input (`Engine::queue_mark`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct QueueMark {
    direct: BTreeMap<AccountId, DirectAccount>,
    down: (Option<i64>, u32),
    queued: usize,
    sent: usize,
    rejected: usize,
    first: Option<RequestId>,
    last: Option<RequestId>,
}

/// What becomes of a command while the dail server is away.
#[derive(Debug, Default)]
pub(super) struct Plan {
    /// For the server: the command, or what it asks of accounts that are not direct.
    queue: Option<QueuedCommand>,
    /// What it does to each account in direct mode.
    direct: Vec<(AccountId, QueuedCommand)>,
}

impl Plan {
    /// Whether this device does something of it at the mail servers.
    pub(super) const fn is_direct(&self) -> bool {
        !self.direct.is_empty()
    }
}

/// The trimmed host of `connect_server`, or `error_002_invalid_argument`.
fn server_host(host: &str) -> Result<String, CoreError> {
    let host = host.trim();
    let valid = !host.is_empty()
        && host.len() <= 253
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '[' | ']'));
    if valid {
        Ok(host.to_owned())
    } else {
        Err(invalid("host", "host must be a DNS name or IP address"))
    }
}

impl Engine {
    /// Refuses a command that is not queued while the link is down
    /// ([`OfflinePolicy::Refuse`]), in mirror mode while the link is not online.
    /// Work on the mail of an account in direct mode runs.
    pub(super) fn refuse_offline(&self, cmd: &Command, plan: &Plan) -> Result<(), CoreError> {
        let offline = self
            .state
            .link
            .as_ref()
            .is_some_and(|link| !link.is_online());
        let direct = !plan.direct.is_empty()
            || (matches!(cmd, Command::SyncNow { account: None }) && self.direct_scope().is_some());
        if offline && !direct && cmd.offline_policy() == OfflinePolicy::Refuse {
            return Err(CoreError::RefusedOffline {
                command: cmd.name().to_owned(),
            });
        }
        Ok(())
    }

    /// What becomes of `cmd` if it succeeds: in mirror mode, while the link is not online, a
    /// command whose offline policy is [`OfflinePolicy::Queue`] waits for the server, but for its
    /// work on accounts in direct mode, which this device does. While online the runtime forwards
    /// the command, unless accounts that are still direct (they return, RES-4) have a part in it:
    /// then the rest is queued here, and the runtime sends it at once.
    pub(super) fn plan(&self, cmd: &Command, ctx: &Ctx) -> Plan {
        let policy = cmd.offline_policy();
        let Some(link) = self
            .state
            .link
            .as_ref()
            .filter(|link| !link.is_online() || !link.direct.is_empty())
            .filter(|_| policy != OfflinePolicy::Local)
        else {
            return Plan::default();
        };
        let accounts = self.mail_accounts(cmd);
        // An op of the server's is retried or given up there.
        let servers = match cmd {
            Command::DiscardPendingOp { id } | Command::RetryPendingOps { id: Some(id) } => {
                link.direct.values().any(|d| d.server_ops.contains(id))
            }
            _ => false,
        };
        let is_direct = |id: &AccountId| !servers && link.direct.contains_key(id);
        let redone = match cmd {
            Command::Redo {} => self
                .history
                .peek_redo()
                .map(|entry| RequestId::from_uuid(uuid::Uuid::from_u128(entry.id_seed))),
            _ => None,
        };
        let entry = |accounts: Vec<AccountId>, cmd: &Command| QueuedCommand {
            request_id: RequestId::from_uuid(uuid::Uuid::from_u128(ctx.id_seed)),
            seed: ctx.id_seed,
            origin: ctx.origin,
            command: cmd.for_accounts(&self.state, &|id| accounts.contains(&id)),
            queued_at_ms: ctx.now_ms,
            work: QueuedWork {
                accounts,
                redone,
                ..QueuedWork::default()
            },
        };
        // The dail server never sees what direct mode did, so an `undo` or a `redo` of it means
        // nothing there: what it does here is kept instead.
        let steps: Vec<Command> = match cmd {
            Command::Undo {} => self.history.peek_undo().map(|e| e.inverse.clone()),
            Command::Redo {} => self.history.peek_redo().map(|e| vec![e.forward.clone()]),
            _ => None,
        }
        .unwrap_or_else(|| vec![cmd.clone()]);
        let (direct, rest): (Vec<AccountId>, Vec<AccountId>) =
            accounts.into_iter().partition(is_direct);
        if link.is_online() && direct.is_empty() {
            return Plan::default();
        }
        let queue = (policy == OfflinePolicy::Queue && (direct.is_empty() || !rest.is_empty()))
            .then(|| {
                let mut queued = entry(rest, cmd);
                if direct.is_empty() {
                    queued.command = cmd.clone();
                }
                queued
            });
        Plan {
            queue,
            direct: direct
                .into_iter()
                .flat_map(|id| steps.iter().map(move |step| (id, step)))
                .zip(0_u128..)
                .map(|((id, step), n)| {
                    let mut entry = entry(vec![id], step);
                    // Told apart in the lists; the first keeps the submission's own.
                    let request = ctx.id_seed.wrapping_add(n << 48);
                    entry.request_id = RequestId::from_uuid(uuid::Uuid::from_u128(request));
                    (id, entry)
                })
                .collect(),
        }
    }

    /// The accounts whose mail `cmd` changes ([`crate::CommandName::changes_mail`]), `undo` and
    /// `redo` through the step they would apply; none if only the dail server can run it or if
    /// it names something unknown.
    pub(super) fn mail_accounts(&self, cmd: &Command) -> Vec<AccountId> {
        let mail = |cmd: &Command| cmd.command_name().changes_mail();
        let mail = match cmd {
            Command::Undo {} => self
                .history
                .peek_undo()
                .is_some_and(|entry| entry.inverse.iter().all(mail)),
            Command::Redo {} => self
                .history
                .peek_redo()
                .is_some_and(|entry| mail(&entry.forward)),
            cmd => mail(cmd),
        };
        let reach = self.reach(cmd);
        if !mail || reach.unknown || reach.every {
            return Vec::new();
        }
        reach.accounts.into_iter().collect()
    }

    /// [`Engine::mail_accounts`] of a command that ran before: the step an `undo` or a `redo`
    /// applied is not known any more.
    fn queued_accounts(&self, cmd: &Command) -> Vec<AccountId> {
        match cmd {
            Command::Undo {} | Command::Redo {} => Vec::new(),
            cmd => self.mail_accounts(cmd),
        }
    }

    /// What tells whether an input changed the queue or the rejections: every change adds or
    /// removes entries. No link counts as an empty queue.
    pub(super) fn queue_mark(&self) -> QueueMark {
        self.state
            .link
            .as_ref()
            .map_or_else(QueueMark::default, |link| QueueMark {
                direct: link.direct.clone(),
                down: (link.down_since_ms, link.failed_dials),
                queued: link.queued.len(),
                sent: link.queued.iter().filter(|q| q.work.sent).count(),
                rejected: link.rejected.len(),
                first: link.queued.first().map(|q| q.request_id),
                last: link.queued.last().map(|q| q.request_id),
            })
    }

    /// Writes the queue and the rejections to the store if the input changed them, so that
    /// they survive a restart (`persist_state` is device-local).
    pub(super) fn persist_queue(&self, before: QueueMark, outcome: &mut Outcome) {
        if self.queue_mark() != before {
            let queue = self
                .state
                .link
                .as_ref()
                .map(OfflineQueue::of)
                .unwrap_or_default();
            outcome.effects.push(Effect::PersistState {
                delta: PersistDelta::OfflineQueue(queue),
            });
        }
    }

    /// `queued_delivered`: the server ran a queued command; it leaves the queue.
    pub(super) fn ingest_queued_delivered(
        &mut self,
        request_id: RequestId,
        receipt: CommandReceipt,
    ) -> Outcome {
        let Some(link) = self.state.link.as_mut() else {
            return Outcome::new(receipt.with_data(json!({ "ignored": true })));
        };
        match link.queued.iter().position(|q| q.request_id == request_id) {
            Some(index) => {
                link.queued.remove(index);
                Outcome::new(receipt.affecting(EntityRef::Link))
            }
            None => Outcome::new(receipt.with_data(json!({ "ignored": true }))),
        }
    }

    /// `queued_rejected`: the server refused a queued command; it moves to the rejections.
    pub(super) fn ingest_queued_rejected(
        &mut self,
        request_id: RequestId,
        code: String,
        error: String,
        at_ms: i64,
        receipt: CommandReceipt,
    ) -> Outcome {
        let Some(link) = self.state.link.as_mut() else {
            return Outcome::new(receipt.with_data(json!({ "ignored": true })));
        };
        match link.queued.iter().position(|q| q.request_id == request_id) {
            Some(index) => {
                let queued = link.queued.remove(index);
                link.rejected.push(OfflineRejection {
                    request_id,
                    seed: queued.seed,
                    origin: queued.origin,
                    command: queued.command,
                    code,
                    error,
                    at_ms,
                });
                Outcome::new(receipt.affecting(EntityRef::Link))
            }
            None => Outcome::new(receipt.with_data(json!({ "ignored": true }))),
        }
    }

    /// `requeued`: a forwarded command whose answer was lost goes to the end of the queue, to
    /// be sent again with its request ID.
    pub(super) fn ingest_requeued(
        &mut self,
        mut entry: QueuedCommand,
        receipt: CommandReceipt,
    ) -> Outcome {
        // The server may have run it; what an `undo` reached is not known any more.
        entry.work.sent = true;
        entry.work.accounts = self.queued_accounts(&entry.command);
        let ignored =
            |receipt: CommandReceipt| Outcome::new(receipt.with_data(json!({ "ignored": true })));
        if entry.command.offline_policy() != OfflinePolicy::Queue {
            return ignored(receipt);
        }
        let Some(link) = self.state.link.as_mut() else {
            return ignored(receipt);
        };
        if link.queued.iter().any(|q| q.request_id == entry.request_id) {
            return ignored(receipt);
        }
        link.queued.push(entry);
        Outcome::new(receipt.affecting(EntityRef::Link))
    }

    /// `queued_sent`: the server may run the command from now on.
    pub(super) fn ingest_queued_sent(
        &mut self,
        request_id: RequestId,
        receipt: CommandReceipt,
    ) -> Outcome {
        let entry = self
            .state
            .link
            .as_mut()
            .and_then(|link| link.queued.iter_mut().find(|q| q.request_id == request_id));
        match entry {
            Some(entry) => {
                entry.work.sent = true;
                Outcome::new(receipt.affecting(EntityRef::Link))
            }
            None => Outcome::new(receipt.with_data(json!({ "ignored": true }))),
        }
    }

    /// Mirror mode's last step of every input: drops the effects that only the server runs,
    /// but for the work on accounts in direct mode, which logs in with this device's
    /// credentials, and puts the command just applied where `plan` says.
    pub(super) fn mirror(&mut self, outcome: &mut Outcome, plan: Plan) {
        let Some(link) = self.state.link.as_mut() else {
            return;
        };
        let (drafts, outbox) = (&self.state.drafts, &self.state.outbox);
        let entry = |link: &LinkState, effect: &Effect| {
            let account = match effect {
                Effect::ReadDraft { draft, .. } => drafts.get(draft).map(|d| d.account),
                effect => effect.direct_account(),
            }?;
            let direct = link.runs_direct() && link.direct.contains_key(&account);
            let kept = link.credentials.get(&account).filter(|_| direct)?;
            Some(kept.secret.clone())
        };
        let mut folders = Vec::new();
        outcome.effects.retain_mut(|effect| {
            if effect.is_device_local() {
                return true;
            }
            if effect.runs_direct()
                && let Some(entry) = entry(link, effect)
            {
                effect.log_in_with(&entry);
                return true;
            }
            if let Effect::ManageFolder { action, .. } = effect {
                folders.push(action.clone());
            }
            false
        });
        if let Some(mut queued) = plan.queue {
            queued.work.folders = folders;
            link.queued.push(queued);
            outcome.receipt.affected.push(EntityRef::Link);
        }
        for (account, entry) in plan.direct {
            if let Some(direct) = link.direct.get_mut(&account) {
                direct.running.push(entry);
            }
        }
        // Only while an op of theirs is still to be done.
        for (account, direct) in &mut link.direct {
            direct.running.retain(|entry| {
                outbox
                    .values()
                    .any(|op| op.account == *account && entry.created(op.id.as_uuid()))
            });
        }
    }

    /// `link_changed`: records the connection, turning mirror mode on. Online clears the last
    /// error.
    pub(super) fn ingest_link_changed(
        &mut self,
        status: LinkStatus,
        receipt: CommandReceipt,
    ) -> Outcome {
        let link = self.state.link.get_or_insert_with(Default::default);
        link.status = status;
        if status == LinkStatus::Online {
            link.error = None;
        } else {
            self.stop_returns();
        }
        Outcome::new(receipt.affecting(EntityRef::Link))
    }

    /// `server_paired`: the server accepted the code; the fingerprint being paired with is
    /// pinned. Any other fingerprint (or no pairing in progress) is ignored.
    pub(super) fn ingest_server_paired(
        &mut self,
        fingerprint: &str,
        receipt: CommandReceipt,
    ) -> Outcome {
        let fingerprint = sha256_hex("fingerprint", fingerprint).ok();
        let server = self
            .state
            .link
            .as_mut()
            .and_then(|link| link.server.as_mut())
            .filter(|server| server.pairing.is_some() && server.pairing == fingerprint);
        match server {
            Some(server) => {
                server.fingerprint = server.pairing.take();
                // The remote profile (`[remote]` in `config.toml`): what the device needs to
                // connect again after a restart.
                let pinned = ServerEndpoint {
                    offered: None,
                    pairing: None,
                    ..server.clone()
                };
                Outcome::new(receipt.affecting(EntityRef::Link)).with_effect(Effect::PersistState {
                    delta: PersistDelta::Remote(Some(pinned)),
                })
            }
            None => Outcome::new(receipt.with_data(json!({ "ignored": true }))),
        }
    }

    /// `link_failed`: the link goes offline with the error, ending a pairing in progress (the
    /// offer stays, so `trust_server` can be retried). Without a link (after
    /// `disconnect_server`, whose only remaining work is deleting the device token) the error
    /// is the keyring's. A pinned server that does not know the device any more revoked it: the
    /// device forgets the link, the mirror and every credential it keeps, as
    /// `disconnect_server` does (ADR 0017, Amendment 3).
    pub(super) fn ingest_link_failed(
        &mut self,
        error: String,
        reason: LinkFailure,
        ctx: &Ctx,
        receipt: CommandReceipt,
    ) -> Outcome {
        let pinned = |link: &LinkState| {
            let server = link.server.as_ref().filter(|s| s.is_pinned())?;
            Some(format!("{}:{}", server.host, server.port))
        };
        if reason == LinkFailure::Revoked
            && let Some(server) = self.state.link.as_ref().and_then(pinned)
            && let Some(link) = self.state.link.take()
        {
            let outcome = self.unlink(&link, receipt.affecting(EntityRef::Status));
            self.state.status.revoked_by = Some(server);
            return outcome;
        }
        match self.state.link.as_mut() {
            Some(link) => {
                if reason == LinkFailure::Unreachable && pinned(link).is_some() {
                    link.down_since_ms.get_or_insert(ctx.now_ms);
                    // A connection that was up and broke is not a failed dial.
                    if !link.is_online() {
                        link.failed_dials = (link.failed_dials + 1).min(DIRECT_FAILED_DIALS);
                    }
                } else {
                    link.down_since_ms = None;
                    link.failed_dials = 0;
                }
                link.status = LinkStatus::Offline;
                link.error = Some(error);
                if let Some(server) = link.server.as_mut() {
                    server.pairing = None;
                }
                self.stop_returns();
                let mut outcome = Outcome::new(receipt.affecting(EntityRef::Link));
                // A server that answers ends direct mode, whatever it answers.
                if reason == LinkFailure::Refused {
                    outcome.effects.extend(self.leave_direct(None, ctx));
                }
                outcome.effects.extend(self.first_dial_answered(false, ctx));
                outcome.effects.extend(self.direct_tick(ctx.now_ms));
                outcome
            }
            None => {
                self.state.status.keyring_error = Some(error);
                Outcome::new(receipt.affecting(EntityRef::Status))
            }
        }
    }

    /// `server_offered`: records the fingerprint the server of `connect_server` presented, for
    /// the user to compare. An offer from another server (or without a link) is ignored.
    pub(super) fn ingest_server_offered(
        &mut self,
        host: &str,
        port: u16,
        fingerprint: &str,
        receipt: CommandReceipt,
    ) -> Outcome {
        let ignored = || Outcome::new(receipt.clone().with_data(json!({ "ignored": true })));
        let Ok(fingerprint) = sha256_hex("fingerprint", fingerprint) else {
            return ignored();
        };
        let Some(link) = self.state.link.as_mut() else {
            return ignored();
        };
        let Some(server) = link
            .server
            .as_mut()
            .filter(|s| s.port == port && s.host.eq_ignore_ascii_case(host))
        else {
            return ignored();
        };
        server.offered = Some(fingerprint);
        link.error = None;
        Outcome::new(receipt.affecting(EntityRef::Link))
    }

    /// `connect_server`: a link to `host:port`, still untrusted, and a probe of its
    /// certificate.
    pub(super) fn connect_server(
        &mut self,
        host: &str,
        port: u16,
        receipt: CommandReceipt,
    ) -> Result<Outcome, CoreError> {
        if !self.state.accounts.is_empty() {
            return Err(CoreError::ProfileHasAccounts {
                accounts: self.state.accounts.len(),
            });
        }
        let host = server_host(host)?;
        if port == 0 {
            return Err(invalid("port", "port must be between 1 and 65535"));
        }
        if let Some(server) = self
            .state
            .link
            .as_ref()
            .and_then(|link| link.server.as_ref())
            .filter(|server| server.is_pinned())
        {
            return Err(CoreError::AlreadyExists {
                entity: "server link".to_owned(),
                key: format!("{}:{}", server.host, server.port),
            });
        }
        let link = self.state.link.get_or_insert_with(Default::default);
        link.status = LinkStatus::Connecting;
        link.error = None;
        self.state.status.revoked_by = None;
        link.server = Some(ServerEndpoint {
            host: host.clone(),
            port,
            ..ServerEndpoint::default()
        });
        Ok(Outcome::new(
            receipt
                .affecting(EntityRef::Link)
                .with_data(json!({ "host": host, "port": port, "undoable": false })),
        )
        .with_effect(Effect::ProbeServer { host, port }))
    }

    /// `trust_server`: pairs with the code, accepting only the offered certificate. The
    /// fingerprint is pinned when the server accepts the code (`server_paired`); until then it
    /// is `pairing`, and a failed pairing can be retried with a new code.
    pub(super) fn trust_server(
        &mut self,
        fingerprint: &str,
        code: &Secret,
        ctx: &Ctx,
        receipt: CommandReceipt,
    ) -> Result<Outcome, CoreError> {
        let server = self
            .state
            .link
            .as_ref()
            .and_then(|link| link.server.as_ref())
            .ok_or(CoreError::NotLinked)?;
        if server.is_pinned() {
            return Err(CoreError::AlreadyExists {
                entity: "server link".to_owned(),
                key: format!("{}:{}", server.host, server.port),
            });
        }
        let Some(offered) = server.offered.as_deref() else {
            return Err(invalid(
                "fingerprint",
                "the server has not shown a certificate yet; wait for it after connect_server",
            ));
        };
        let fingerprint = sha256_hex("fingerprint", fingerprint)?;
        if fingerprint != offered {
            return Err(invalid(
                "fingerprint",
                "does not match the certificate the server presented; do not pair",
            ));
        }
        let code = code.expose().trim().to_ascii_uppercase();
        if !is_pairing_code(&code) {
            return Err(invalid(
                "code",
                "expected the 8-character pairing code from start_pairing (A-Z, 2-7)",
            ));
        }
        let Some(server) = self.state.link.as_mut().and_then(|link| {
            link.status = LinkStatus::Connecting;
            link.server.as_mut()
        }) else {
            return Err(CoreError::NotLinked);
        };
        // A retry keeps the keyring entry of the first attempt.
        let token = server
            .token
            .clone()
            .unwrap_or_else(|| SecretRef::for_server(uuid::Uuid::from_u128(ctx.id_seed)));
        server.pairing = Some(fingerprint.clone());
        server.token = Some(token.clone());
        let (host, port) = (server.host.clone(), server.port);
        Ok(
            Outcome::new(receipt.affecting(EntityRef::Link).with_data(json!({
                "host": host,
                "port": port,
                "fingerprint": fingerprint,
                "undoable": false,
            })))
            .with_effect(Effect::PairWithServer {
                host,
                port,
                fingerprint,
                code: Secret::new(code),
                secret: token,
            }),
        )
    }

    /// `disconnect_server`: forgets the link, its queue and the mirrored state (the profile is
    /// a plain one again), and the history of commands applied to the mirror.
    pub(super) fn disconnect_server(
        &mut self,
        confirm: bool,
        receipt: CommandReceipt,
    ) -> Result<Outcome, CoreError> {
        if !confirm {
            return Err(CoreError::ConfirmationRequired {
                command: "disconnect_server".to_owned(),
            });
        }
        let link = self.state.link.take().ok_or(CoreError::NotLinked)?;
        Ok(self.unlink(&link, receipt))
    }

    /// Forgets everything that came with `link`, which was just taken out of the state: the
    /// mirror with its cached bodies, the history, the device token and the credentials.
    fn unlink(&mut self, link: &LinkState, receipt: CommandReceipt) -> Outcome {
        let wipe = self.mirror_wipe();
        let settings_before = self.state.settings.clone();
        let synced_before = self.state.synced.clone();
        StateDiff::clear(&mut self.state);
        self.messages_changed();
        self.history = History::default();
        let server = link.server.as_ref();
        let data = json!({
            "disconnected": server.map(|s| format!("{}:{}", s.host, s.port)),
            "lost": link.queued.len(),
            "undoable": false,
        });
        let mut outcome = Outcome::new(receipt.affecting(EntityRef::Link).with_data(data));
        // The mirror's optimistic changes went to the local store (`persist_state` is
        // device-local): remove what was cleared, so it does not come back after a restart.
        for delta in wipe {
            outcome = outcome.with_effect(Effect::PersistState { delta });
        }
        if self.state.settings != settings_before {
            outcome = outcome.with_effect(Effect::PersistState {
                delta: PersistDelta::Settings(self.state.settings.clone()),
            });
        }
        if self.state.synced != synced_before {
            outcome = outcome.with_effect(Effect::PersistState {
                delta: PersistDelta::Synced(LocalSettings::of(&self.state.synced)),
            });
        }
        if server.is_some_and(ServerEndpoint::is_pinned) {
            outcome = outcome.with_effect(Effect::PersistState {
                delta: PersistDelta::Remote(None),
            });
        }
        outcome = outcome.with_effect(Effect::DisconnectServer {
            secret: server.and_then(|s| s.token.clone()),
        });
        outcome.effects.extend(
            link.direct
                .keys()
                .map(|account| Effect::CloseConnections { account: *account }),
        );
        outcome
            .effects
            .extend(link.credentials.iter().map(|(account, kept)| {
                Effect::ForgetDeviceCredentials {
                    account: *account,
                    secret: kept.secret.clone(),
                }
            }));
        outcome
    }

    /// The store changes that remove the mirrored mail, its bodies and the accounts
    /// (`disconnect_server`, a revocation).
    fn mirror_wipe(&self) -> Vec<PersistDelta> {
        let state = &self.state;
        let mut deltas: Vec<PersistDelta> = state
            .accounts
            .keys()
            .map(|id| PersistDelta::AccountRemoved(*id))
            .collect();
        let mail = MailDelta {
            removed_mailboxes: state.mailboxes.keys().copied().collect(),
            removed_messages: state.messages.keys().copied().collect(),
            removed_threads: state.threads.keys().copied().collect(),
            removed_ops: state.outbox.keys().copied().collect(),
            removed_drafts: state.drafts.keys().copied().collect(),
            removed_approvals: state.approvals.keys().copied().collect(),
            ..MailDelta::default()
        };
        if !mail.is_empty() {
            deltas.push(PersistDelta::Mail(mail));
        }
        let bodies: std::collections::BTreeSet<String> = state
            .messages
            .values()
            .filter_map(|message| match &message.body {
                crate::message::BodyState::Fetched { blob } => Some(blob.clone()),
                _ => None,
            })
            .collect();
        if !bodies.is_empty() {
            deltas.push(PersistDelta::BlobsDropped(bodies.into_iter().collect()));
        }
        deltas
    }

    /// `retry_offline`: every refused command goes back to the end of the queue, with its seed
    /// and origin and a new request ID (the server answers a known request ID from memory, so
    /// the old one would only bring back the refusal).
    pub(super) fn retry_offline(
        &mut self,
        ctx: &Ctx,
        receipt: CommandReceipt,
    ) -> Result<Outcome, CoreError> {
        let link = self.state.link.as_mut().ok_or(CoreError::NotLinked)?;
        let rejected = std::mem::take(&mut link.rejected);
        let mut ids = IdGen::new(ctx.id_seed);
        let mut retried = Vec::new();
        let mut again = Vec::new();
        for rejection in rejected {
            let request_id: RequestId = ids.next_id();
            retried.push(request_id);
            again.push(QueuedCommand {
                request_id,
                seed: rejection.seed,
                origin: rejection.origin,
                work: QueuedWork {
                    accounts: self.queued_accounts(&rejection.command),
                    ..QueuedWork::default()
                },
                command: rejection.command,
                queued_at_ms: ctx.now_ms,
            });
        }
        if let Some(link) = self.state.link.as_mut() {
            link.queued.extend(again);
        }
        Ok(Outcome::new(receipt.affecting(EntityRef::Link).with_data(
            json!({ "retried": retried, "undoable": false }),
        )))
    }

    /// `dismiss_offline_rejection`: drops one refused command.
    pub(super) fn dismiss_offline_rejection(
        &mut self,
        id: RequestId,
        receipt: CommandReceipt,
    ) -> Result<Outcome, CoreError> {
        let link = self.state.link.as_mut().ok_or(CoreError::NotLinked)?;
        let index = link
            .rejected
            .iter()
            .position(|r| r.request_id == id)
            .ok_or_else(|| not_found("offline rejection", id))?;
        let rejection = link.rejected.remove(index);
        Ok(Outcome::new(receipt.affecting(EntityRef::Link).with_data(
            json!({
                "dismissed": id,
                "command": rejection.command.name(),
                "undoable": false,
            }),
        )))
    }

    /// `remote_synced`: applies the server's diff to the mirror (a snapshot over a cleared
    /// state) and records its revision. A diff not newer than the mirror is ignored. The mirror's
    /// mail as it is now goes to the local store (`persist_state`, device-local), so a change
    /// applied optimistically and then overwritten (or cleared by a snapshot) does not come back
    /// after a restart. An account in direct mode is left as it is here, but if the server does
    /// not have it any more; a snapshot can carry its return one step on (RES-4).
    pub(super) fn ingest_remote_synced(
        &mut self,
        revision: u64,
        diff: &StateDiff,
        snapshot: bool,
        ctx: &Ctx,
        receipt: CommandReceipt,
    ) -> Outcome {
        let link = self.state.link.get_or_insert_with(Default::default);
        if !snapshot && revision <= link.revision {
            return Outcome::new(receipt.with_data(serde_json::json!({ "stale": true })));
        }
        link.revision = revision;
        let direct = !link.direct.is_empty();
        let mut returns = Vec::new();
        let mut newer = Vec::new();
        if snapshot && direct {
            let mut server = crate::state::AppState::default();
            diff.apply(&mut server);
            let (drafts, switch, again) = self.ready_returns(&server, ctx.now_ms);
            returns.extend(again);
            let mut ids = super::returning::entry_ids(ctx);
            for account in drafts {
                self.hand_over(account, &server, &mut ids, ctx.now_ms);
                self.wait_for_drafts(account, ctx.now_ms);
            }
            for account in switch {
                newer.extend(self.switch_back(account, &server, &mut ids, ctx.now_ms));
                returns.push(Effect::CloseConnections { account });
            }
        }
        // What the server says about an account in direct mode does not count, and what it leaves
        // out neither, but if it says that the account is gone.
        let kept = self.direct_mail(|id| {
            if snapshot {
                !diff.accounts.upsert.contains_key(&id)
            } else {
                diff.accounts.remove.contains(&id)
            }
        });
        let (mail, accounts, dropped) = if snapshot || direct {
            let old_accounts = self.state.accounts.clone();
            let old = if snapshot {
                let old = MirroredMail::take(&mut self.state);
                StateDiff::clear(&mut self.state);
                old
            } else {
                MirroredMail::of(&self.state)
            };
            diff.apply(&mut self.state);
            for gone in &diff.accounts.remove {
                // With the mail only this device knew.
                self.forget_direct_mail(*gone);
            }
            self.keep_direct(kept);
            for (id, draft) in newer {
                match draft {
                    Some(draft) => {
                        self.state.drafts.insert(id, draft);
                    }
                    None => {
                        self.state.drafts.shift_remove(&id);
                    }
                }
            }
            let (upsert, removed) = split(MapDiff::diff(&old_accounts, &self.state.accounts));
            let dropped = dropped_bodies(old.messages.values(), &removed, &self.state);
            (
                old.delta_to(&self.state),
                account_deltas(upsert, removed),
                dropped,
            )
        } else {
            let removed = &diff.accounts.remove;
            // The bodies of the accounts the diff takes away, read before it applies.
            let before: Vec<crate::message::Envelope> = if removed.is_empty() {
                Vec::new()
            } else {
                self.state
                    .messages
                    .values()
                    .filter(|message| removed.contains(&message.account))
                    .cloned()
                    .collect()
            };
            diff.apply(&mut self.state);
            let dropped = dropped_bodies(before.iter(), removed, &self.state);
            let upsert = diff.accounts.upsert.values().cloned().collect();
            (
                mail_delta(diff),
                account_deltas(upsert, removed.clone()),
                dropped,
            )
        };
        if snapshot || diff.touches_messages() {
            self.messages_changed();
        }
        // An account that left the mirror takes the credentials kept here for it along.
        let forgotten = self.drop_stale_credentials();
        // The mirrored accounts go to the local store too (not to `config.toml`: a remote
        // profile has no accounts of its own), so the cached mail opens after a restart offline.
        let mut outcome = Outcome::new(receipt.affecting(EntityRef::Link));
        for delta in accounts {
            outcome = outcome.with_effect(Effect::PersistState { delta });
        }
        if !mail.is_empty() {
            outcome = outcome.with_effect(Effect::PersistState {
                delta: PersistDelta::Mail(mail),
            });
        }
        // An account that left the mirror (out of this device's scope, or removed on the
        // server) leaves no cached body behind (ADR 0017, Amendment 1).
        if !dropped.is_empty() {
            outcome = outcome.with_effect(Effect::PersistState {
                delta: PersistDelta::BlobsDropped(dropped),
            });
        }
        outcome.effects.extend(forgotten);
        outcome.effects.extend(returns);
        outcome
    }

    /// Takes the mail of an account in direct mode that the server removed out of the mirror: the
    /// server's diff names only what the server knew.
    fn forget_direct_mail(&mut self, account: AccountId) {
        if self.direct_account(account).is_none() {
            return;
        }
        let state = &mut self.state;
        state.mailboxes.retain(|_, m| m.account != account);
        state.drafts.retain(|_, d| d.account != account);
        state.outbox.retain(|_, op| op.account != account);
        state.messages = state.messages.filtered(|m| m.account != account);
        state.threads = state.threads.filtered(|t| t.account != account);
    }
}

/// The cached bodies of `messages` of the `removed` accounts that no message left in `state`
/// still names, sorted.
fn dropped_bodies<'a>(
    messages: impl Iterator<Item = &'a crate::message::Envelope>,
    removed: &[crate::ids::AccountId],
    state: &crate::state::AppState,
) -> Vec<String> {
    if removed.is_empty() {
        return Vec::new();
    }
    let body = |message: &crate::message::Envelope| match &message.body {
        crate::message::BodyState::Fetched { blob } => Some(blob.clone()),
        _ => None,
    };
    let mut dropped: std::collections::BTreeSet<String> = messages
        .filter(|message| removed.contains(&message.account))
        .filter_map(body)
        .collect();
    if !dropped.is_empty() {
        for blob in state.messages.values().filter_map(body) {
            dropped.remove(&blob);
        }
    }
    dropped.into_iter().collect()
}

/// The store changes of the mirrored accounts: removals, then upserts.
fn account_deltas(
    upsert: Vec<crate::account::Account>,
    removed: Vec<crate::ids::AccountId>,
) -> Vec<PersistDelta> {
    removed
        .into_iter()
        .map(PersistDelta::AccountRemoved)
        .chain(upsert.into_iter().map(PersistDelta::Account))
        .collect()
}

/// The mail of a diff, as the store keeps it.
fn mail_delta(diff: &StateDiff) -> MailDelta {
    MailDelta {
        mailboxes: diff.mailboxes.upsert.values().cloned().collect(),
        removed_mailboxes: diff.mailboxes.remove.clone(),
        messages: diff.messages.upsert.values().cloned().collect(),
        removed_messages: diff.messages.remove.clone(),
        threads: diff.threads.upsert.values().cloned().collect(),
        removed_threads: diff.threads.remove.clone(),
        ops: diff.outbox.upsert.values().cloned().collect(),
        removed_ops: diff.outbox.remove.clone(),
        drafts: diff.drafts.upsert.values().cloned().collect(),
        removed_drafts: diff.drafts.remove.clone(),
        approvals: diff.approvals.upsert.values().cloned().collect(),
        removed_approvals: diff.approvals.remove.clone(),
    }
}

/// The mirror's mail before a snapshot, to persist only what the snapshot changed.
struct MirroredMail {
    mailboxes: indexmap::IndexMap<crate::ids::MailboxId, crate::mailbox::Mailbox>,
    messages: crate::SharedMap<crate::ids::MessageId, crate::message::Envelope>,
    threads: crate::SharedMap<crate::ids::ThreadId, crate::message::Thread>,
    outbox: indexmap::IndexMap<crate::ids::OpId, crate::ops::PendingOp>,
    drafts: indexmap::IndexMap<crate::ids::DraftId, crate::draft::Draft>,
    approvals: indexmap::IndexMap<crate::ids::ApprovalId, crate::approval::ApprovalRequest>,
}

/// What a collection's change upserts and removes.
fn split<K: std::hash::Hash + Eq, V>(diff: MapDiff<K, V>) -> (Vec<V>, Vec<K>) {
    (diff.upsert.into_values().collect(), diff.remove)
}

impl MirroredMail {
    fn take(state: &mut crate::state::AppState) -> Self {
        Self {
            mailboxes: std::mem::take(&mut state.mailboxes),
            messages: std::mem::take(&mut state.messages),
            threads: std::mem::take(&mut state.threads),
            outbox: std::mem::take(&mut state.outbox),
            drafts: std::mem::take(&mut state.drafts),
            approvals: std::mem::take(&mut state.approvals),
        }
    }

    fn of(state: &crate::state::AppState) -> Self {
        Self {
            mailboxes: state.mailboxes.clone(),
            messages: state.messages.clone(),
            threads: state.threads.clone(),
            outbox: state.outbox.clone(),
            drafts: state.drafts.clone(),
            approvals: state.approvals.clone(),
        }
    }

    fn delta_to(&self, state: &crate::state::AppState) -> MailDelta {
        let (mailboxes, removed_mailboxes) =
            split(MapDiff::diff(&self.mailboxes, &state.mailboxes));
        let (messages, removed_messages) =
            split(MapDiff::diff_shared(&self.messages, &state.messages));
        let (threads, removed_threads) = split(MapDiff::diff_shared(&self.threads, &state.threads));
        let (ops, removed_ops) = split(MapDiff::diff(&self.outbox, &state.outbox));
        let (drafts, removed_drafts) = split(MapDiff::diff(&self.drafts, &state.drafts));
        let (approvals, removed_approvals) =
            split(MapDiff::diff(&self.approvals, &state.approvals));
        MailDelta {
            mailboxes,
            removed_mailboxes,
            messages,
            removed_messages,
            threads,
            removed_threads,
            ops,
            removed_ops,
            drafts,
            removed_drafts,
            approvals,
            removed_approvals,
        }
    }
}
