//! The link of a device to a dail server (ADR 0017): where each command runs, and the state of
//! a mirror (`AppState::link`).
//!
//! A device with a remote profile runs its own engine over a *mirror* of the server's state.
//! While [`crate::AppState::link`] is set the engine is in **mirror mode**:
//!
//! - every command still applies locally at once (optimistic), but the engine emits only the
//!   effects that stay on the device ([`crate::Effect::is_device_local`]): the server is the only
//!   one that talks to mail servers, runs rules, polls and sends;
//! - while the link is not [`LinkStatus::Online`], a command's [`OfflinePolicy`] decides: a
//!   [`OfflinePolicy::Queue`] command that succeeds is appended to [`LinkState::queued`], to be
//!   replayed in order on reconnect; a [`OfflinePolicy::Refuse`] command is refused
//!   (`error_014_refused_offline`) and changes nothing. While the link is online nothing is
//!   queued here: the runtime forwards the command itself (SRV-5);
//! - the runtime reports each replayed command's fate as [`crate::Event::QueuedDelivered`] or
//!   [`crate::Event::QueuedRejected`] (moved to [`LinkState::rejected`]), and a forwarded command
//!   whose answer was lost with the connection as [`crate::Event::Requeued`];
//! - every change of the queue or the rejections goes to the device's store
//!   ([`crate::PersistDelta::OfflineQueue`]), so they survive a restart;
//! - the server's changes arrive as [`crate::Event::RemoteSynced`], whose
//!   [`StateDiff`](crate::diff::StateDiff) overwrites the optimistic result.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use std::collections::{BTreeMap, BTreeSet};

use crate::account::{Account, Endpoint, SecretRef};
use crate::command::Command;
use crate::ctx::Origin;
use crate::event::FolderAction;
use crate::ids::{AccountId, DeviceId, DraftId, OpId, RequestId};

/// Where a command runs when the profile is linked to a dail server (ADR 0017). Without a link
/// every command runs here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Placement {
    /// On the server, which owns the accounts and the mail: mutations, sends, destructive and
    /// account commands, rules and queries over mail. The device applies it to its mirror at
    /// once and forwards (or queues) it.
    Server,
    /// On the device only: what the user looks at (every `View` command), the device's own
    /// appearance and store, and updates of the device's own dail.
    Client,
    /// On the server, after the device uploads the local file the command names
    /// (`attach_file`).
    ServerWithUpload,
    /// On the device, with a body the device fetches from the server (`save_attachments`
    /// writes files into a local folder).
    ClientWithBlob,
}

impl Placement {
    /// Whether the server runs the command.
    pub const fn on_server(self) -> bool {
        match self {
            Self::Server | Self::ServerWithUpload => true,
            Self::Client | Self::ClientWithBlob => false,
        }
    }
}

/// What a command does while a mirror is not connected to its server (ADR 0017, SRV-5b):
/// [`crate::registry::CommandName::offline_policy`], refined by [`crate::Command::offline_policy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OfflinePolicy {
    /// Applied to the mirror at once and queued for the server (`link.queued`), which runs it
    /// on reconnect: mutations of mail, drafts, folders and rules, undo/redo, and sends (the
    /// server starts their undo window when they arrive).
    Queue,
    /// Refused while offline (`error_014_refused_offline`), nothing applied or queued: what is
    /// irreversible (destructive commands), what manages accounts, certificates, devices or
    /// approvals on the server, and what only makes sense now (`sync_now`, `pull_settings`,
    /// `push_settings`).
    Refuse,
    /// Not affected by the link: commands that run on the device, and queries, answered from
    /// the mirror.
    Local,
}

/// The persisted part of a link (`PersistDelta::OfflineQueue`): what waits for the server and
/// what it refused. The rest of `link` comes from `[remote]` or the server.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OfflineQueue {
    /// `LinkState::queued`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queued: Vec<QueuedCommand>,
    /// `LinkState::rejected`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rejected: Vec<OfflineRejection>,
    /// `LinkState::down_since_ms`: how long the server has been away counts across restarts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub down_since_ms: Option<i64>,
    /// `LinkState::failed_dials`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub failed_dials: u32,
    /// `LinkState::direct`: a restart does not end it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub direct: BTreeMap<AccountId, DirectAccount>,
}

const fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl OfflineQueue {
    /// The queue and rejections of `link`.
    pub fn of(link: &LinkState) -> Self {
        Self {
            queued: link.queued.clone(),
            rejected: link.rejected.clone(),
            down_since_ms: link.down_since_ms,
            failed_dials: link.failed_dials,
            direct: link.direct.clone(),
        }
    }

    /// Whether there is nothing to restore: nothing waits, nothing was refused and the server was
    /// not away.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Puts the queue and rejections into `state.link`; without a link (the profile is no
    /// longer remote) there is nothing to restore.
    pub fn apply_to(&self, state: &mut crate::AppState) {
        if let Some(link) = state.link.as_mut() {
            link.queued.clone_from(&self.queued);
            link.rejected.clone_from(&self.rejected);
            link.down_since_ms = self.down_since_ms;
            link.failed_dials = self.failed_dials;
            link.direct.clone_from(&self.direct);
        }
    }
}

/// The connection of a mirror to its server.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LinkStatus {
    /// Dialing the server, or waiting for its first snapshot.
    #[default]
    Connecting,
    /// Connected: commands for the server are forwarded as they are submitted.
    Online,
    /// Not connected: commands for the server are queued (`LinkState::queued`).
    Offline,
}

/// The state of a device linked to a dail server: present only in mirror mode. Device-local:
/// never part of a [`crate::diff::StateDiff`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LinkState {
    /// The connection.
    pub status: LinkStatus,
    /// The server revision the mirror is at (the last `remote_synced`); 0 before the first.
    pub revision: u64,
    /// Commands for the server submitted while not online, oldest first; replayed in order on
    /// reconnect.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queued: Vec<QueuedCommand>,
    /// Queued commands the server refused on replay, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rejected: Vec<OfflineRejection>,
    /// Since when the server has been out of reach, in Unix milliseconds: from the first failure
    /// to the next `hello` it answers, whatever `status` says in between (ADR 0017, Amendment 3).
    /// A server that answers and refuses is not out of reach.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub down_since_ms: Option<i64>,
    /// How many dials failed since then, counted up to [`DIRECT_FAILED_DIALS`].
    #[serde(default, skip_serializing_if = "is_zero")]
    pub failed_dials: u32,
    /// The accounts in direct mode (ADR 0017, Amendment 3): this device works on their mail at
    /// the mail servers itself, with the credentials it keeps, while the dail server is away.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub direct: BTreeMap<AccountId, DirectAccount>,
    /// Whether the runtime can reach mail servers with this device's credentials
    /// (`Event::DirectAvailable`). Without it no account goes direct. Not stored.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub direct_ready: bool,
    /// Whether a dial of this run has had an answer: the server's, or that none came. Before
    /// that no account is worked on directly, whatever an earlier run left ([`Self::runs_direct`]).
    /// Not stored.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dialed: bool,
    /// The server this device connects to (`connect_server`), with the certificate fingerprint
    /// it offered and the one the user trusted (`trust_server`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<ServerEndpoint>,
    /// Why the last probe, pairing or connection failed (`Event::LinkFailed`); cleared when the
    /// server answers again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// This device's ID on the server, from the server's answer to `hello`
    /// (`Event::LinkIdentified`): its entry in the mirrored `devices` holds its account scope.
    /// `None` until the first connection of this run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<DeviceId>,
    /// What this device may do on the server, from the last answer to `hello`; kept across
    /// restarts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<DeviceRole>,
    /// The accounts this device keeps a username and a password for (`set_device_credentials`,
    /// ADR 0017 Amendment 3), or is testing. Neither is ever in the state: the keyring holds
    /// them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub credentials: BTreeMap<AccountId, DeviceCredentials>,
}

impl LinkState {
    /// Whether the accounts in [`Self::direct`] are worked on: the runtime can reach the mail
    /// servers, and a dial of this run was answered. After a restart they wait for that.
    pub const fn runs_direct(&self) -> bool {
        self.direct_ready && self.dialed
    }
}

/// What a device remembers in the clear of the credentials it keeps for an account (ADR 0017,
/// Amendment 3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DeviceCredentials {
    /// The keyring entry ([`SecretRef::for_device`]).
    pub secret: SecretRef,
    /// The servers they were typed for: they are used for no others. `None` while nothing is
    /// kept (the first login test runs, or was refused).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed: Option<ConfirmedServers>,
    /// When the login test succeeded, in Unix milliseconds; `None`: the mail server could not be
    /// reached then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_ms: Option<i64>,
    /// The login test that runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub testing: Option<CredentialTest>,
    /// The mail server refused what was typed last (or the keyring failed): it is not kept, and
    /// what was kept before stays.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refused: bool,
    /// The mail server refused what is kept while the account was direct: the account does not
    /// go direct again until other credentials are typed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stale: bool,
    /// Why the last login failed, without the username.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl DeviceCredentials {
    /// Whether the keyring holds credentials for the account.
    pub const fn kept(&self) -> bool {
        self.confirmed.is_some()
    }

    /// Whether the device may log in to `account`'s servers with them: they were typed for these
    /// servers and certificates, and the mail server did not refuse them since.
    pub fn usable(&self, account: &Account) -> bool {
        !self.stale && self.confirmed.as_ref() == Some(&ConfirmedServers::of(account))
    }
}

/// An account in direct mode (ADR 0017, Amendment 3): what is the dail server's in the mirror the
/// device started from, so that neither does the other's work.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DirectAccount {
    /// Since when, in Unix milliseconds.
    pub since_ms: i64,
    /// Pending ops that only the dail server runs. Every other op of the account is the device's.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub server_ops: BTreeSet<OpId>,
    /// Drafts whose send is the dail server's: they stay as they are.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub server_sends: BTreeSet<DraftId>,
    /// The drafts the dail server knows, with the `updated_ms` it knows, or `null` if they were
    /// changed (or discarded) here since. A draft that is not listed was made here.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub drafts: BTreeMap<DraftId, Option<i64>>,
    /// The commands whose ops still run, for the offline queue should direct mode end before.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub running: Vec<QueuedCommand>,
    /// The way back to the dail server, which answers again (RES-4); the account stays direct
    /// until the last step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub returning: Option<Returning>,
}

/// Where the return of an account in direct mode is (ADR 0017, Amendment 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Returning {
    /// What it waits for.
    pub step: ReturnStep,
    /// When the step began, in Unix milliseconds.
    pub since_ms: i64,
    /// Counts the steps, so that an answer to an earlier one is told apart.
    pub round: u32,
    /// The step took longer than [`RETURN_STEP_MS`]: it is not waited for any more.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub overdue: bool,
    /// What the step waited for is done: the next snapshot ends it (`Event::ReturnReady`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ready: bool,
}

/// The steps of a return, in order. The fourth, the switch, is the snapshot that ends `drafts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReturnStep {
    /// This device finishes its ops and sends at the mail servers.
    Finish,
    /// The dail server syncs the account (`sync_now`).
    Server,
    /// The dail server gets the drafts (they are in the offline queue).
    Drafts,
}

/// How long a step of a return is waited for (2 minutes).
pub const RETURN_STEP_MS: i64 = 120_000;

/// A login test of `set_device_credentials`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CredentialTest {
    /// Tells its answer from one of an earlier test.
    pub attempt: RequestId,
    /// The servers it logs in to.
    pub servers: ConfirmedServers,
}

/// The servers of an account as they were when the user typed its credentials on a device: a dail
/// server that later names others does not get the password sent there (ADR 0017, Amendment 3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ConfirmedServers {
    /// SHA-256 fingerprints of the certificates trusted besides the usual roots
    /// ([`Account::trusted_certs`]), sorted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub certs: Vec<String>,
    /// The IMAP server.
    pub imap: Endpoint,
    /// The SMTP server.
    pub smtp: Endpoint,
}

impl ConfirmedServers {
    /// The servers of `account` now.
    pub fn of(account: &Account) -> Self {
        let mut certs: Vec<String> = account
            .trusted_certs
            .iter()
            .map(|cert| cert.sha256.clone())
            .collect();
        certs.sort_unstable();
        Self {
            certs,
            imap: account.imap.clone(),
            smtp: account.smtp.clone(),
        }
    }

    /// Whether `other` names the same servers and certificates, in any order and case of the
    /// fingerprints (a client may have typed them).
    pub fn same(&self, other: &Self) -> bool {
        let set = |servers: &Self| -> BTreeSet<String> {
            let certs = servers.certs.iter();
            certs.map(|cert| cert.to_ascii_lowercase()).collect()
        };
        self.imap == other.imap && self.smtp == other.smtp && set(self) == set(other)
    }
}

/// What the device itself knows about its link, in `config.toml` under `[remote]`
/// (`PersistDelta::LinkDevice`): not in `state.redb`, so that a rebuilt store still knows which
/// keyring entries to delete.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LinkDevice {
    /// [`LinkState::role`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<DeviceRole>,
    /// The keyring entries that exist, or may once the running test ends.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub credentials: Vec<CredentialRow>,
}

/// One entry of [`LinkDevice::credentials`] (`[[remote.credentials]]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CredentialRow {
    /// The account.
    pub account: AccountId,
    /// [`DeviceCredentials::verified_ms`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_ms: Option<i64>,
    /// [`DeviceCredentials::stale`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stale: bool,
    /// [`DeviceCredentials::secret`].
    pub secret: SecretRef,
    /// [`DeviceCredentials::confirmed`]; missing: a first login test ran when dail stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed: Option<ConfirmedServers>,
}

impl LinkDevice {
    /// The stored part of `link`.
    pub fn of(link: &LinkState) -> Self {
        Self {
            role: link.role,
            credentials: link
                .credentials
                .iter()
                .filter(|(_, c)| c.kept() || c.testing.is_some())
                .map(|(account, c)| CredentialRow {
                    account: *account,
                    verified_ms: c.verified_ms,
                    stale: c.stale,
                    secret: c.secret.clone(),
                    confirmed: c.confirmed.clone(),
                })
                .collect(),
        }
    }

    /// Puts it into `state.link`; without a link there is nothing to restore.
    pub fn apply_to(&self, state: &mut crate::AppState) {
        if let Some(link) = state.link.as_mut() {
            link.role = self.role;
            link.credentials = self
                .credentials
                .iter()
                .map(|row| {
                    let kept = DeviceCredentials {
                        secret: row.secret.clone(),
                        confirmed: row.confirmed.clone(),
                        verified_ms: row.verified_ms,
                        testing: None,
                        refused: false,
                        stale: row.stale,
                        error: None,
                    };
                    (row.account, kept)
                })
                .collect();
        }
    }
}

/// How long the dail server must be away before an account goes direct, in milliseconds (ADR
/// 0017, Amendment 3).
pub const DIRECT_GRACE_MS: i64 = 60_000;

/// How many dials must fail before an account goes direct (ADR 0017, Amendment 3).
pub const DIRECT_FAILED_DIALS: u32 = 2;

/// Why the link to the dail server failed (`Event::LinkFailed`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LinkFailure {
    /// It could not be reached, or anything else that may pass.
    #[default]
    Unreachable,
    /// The server with the pinned certificate answered, and refuses this device for now: it
    /// speaks another protocol version. Update dail.
    Refused,
    /// It answered that it does not know this device (any more): the device was revoked.
    Revoked,
}

impl LinkFailure {
    /// Whether it is the default (left out when serialized).
    pub const fn is_unreachable(&self) -> bool {
        matches!(self, Self::Unreachable)
    }
}

impl LinkState {
    /// Whether commands for the server are forwarded now rather than queued.
    pub fn is_online(&self) -> bool {
        self.status == LinkStatus::Online
    }
}

/// The dail server a device connects to (`connect_server`, ADR 0017).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ServerEndpoint {
    /// Host name or IP address.
    pub host: String,
    /// TCP port.
    pub port: u16,
    /// SHA-256 fingerprint of the certificate the server presented on the last probe
    /// (lower-case hex), for the user to compare with the one the server shows. Not trusted
    /// until `trust_server` pins it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offered: Option<String>,
    /// The fingerprint `trust_server` is pairing with (lower-case hex), until the server
    /// accepts the code (`Event::ServerPaired` pins it) or the pairing fails (`link_failed`
    /// clears it, so `trust_server` can be run again with a new code).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pairing: Option<String>,
    /// The pinned fingerprint (lower-case hex), set once pairing succeeded
    /// (`Event::ServerPaired`). The device accepts only this certificate from the server; web
    /// roots are never consulted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    /// Where the device token lives in the OS keyring (set by `trust_server`). The token
    /// itself never enters the state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<crate::account::SecretRef>,
}

impl ServerEndpoint {
    /// Whether the device is paired: the server accepted the code and its certificate is
    /// pinned.
    pub const fn is_pinned(&self) -> bool {
        self.fingerprint.is_some()
    }
}

/// What a paired device may do on the server (ADR 0017).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DeviceRole {
    /// A device of the user: it may submit as the GUI, the TUI, the CLI or a batch, so it can
    /// approve agents' sends.
    User,
    /// An agent: it may submit only as MCP, under the agent policy and approvals.
    Agent,
}

impl DeviceRole {
    /// The role's `snake_case` name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Agent => "agent",
        }
    }
}

/// A device paired with this dail server (ADR 0017). Its token is never here: the server
/// keeps only the token's SHA-256, in `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Device {
    /// The device.
    pub id: DeviceId,
    /// The name given when pairing (`start_pairing`), e.g. `Phone`.
    pub name: String,
    /// What it may do.
    pub role: DeviceRole,
    /// When it was paired, in Unix milliseconds.
    pub paired_at_ms: i64,
    /// When it last connected, in Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_ms: Option<i64>,
    /// The accounts it carries (`set_device_accounts`, ADR 0017 Amendment 1): `all` (the
    /// default, left out when serialized) or `{"only": [account IDs]}`.
    #[serde(default, skip_serializing_if = "AccountScope::is_all")]
    pub accounts: AccountScope,
}

/// Which of the server's accounts a paired device carries (ADR 0017, Amendment 1). In JSON
/// `"all"` or `{"only": [account IDs]}`; the IDs are kept sorted, so the same scope always
/// serializes the same way. In `config.toml` a `[[serve.devices]]` row without `accounts` is
/// `All`, and `accounts = [..]` is `Only`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AccountScope {
    /// Every account of the server, the ones added later included.
    #[default]
    All,
    /// Only these accounts (possibly none).
    Only(BTreeSet<AccountId>),
}

impl AccountScope {
    /// Whether the scope is every account.
    pub const fn is_all(&self) -> bool {
        matches!(self, Self::All)
    }

    /// Whether the scope includes `account`.
    pub fn includes(&self, account: AccountId) -> bool {
        match self {
            Self::All => true,
            Self::Only(accounts) => accounts.contains(&account),
        }
    }

    /// The account IDs of an `Only` scope, in order; `None` for `All`.
    pub fn only(&self) -> Option<Vec<AccountId>> {
        match self {
            Self::All => None,
            Self::Only(accounts) => Some(accounts.iter().copied().collect()),
        }
    }

    /// The scope from `config.toml`'s optional `accounts` list: missing is `All`.
    pub fn from_list(accounts: Option<Vec<AccountId>>) -> Self {
        accounts.map_or(Self::All, |list| Self::Only(list.into_iter().collect()))
    }
}

/// Where a running `dail serve` listens (ADR 0017, SRV-QR1): what a front end attached to it
/// puts into the `dail://pair` URI of its QR code. Set by `Event::ServeListening` when the
/// server starts listening; never stored, and shared with the mirrors (a device sees its
/// server's).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ServeInfo {
    /// The bound addresses (`ip:port`), in `--listen` order.
    pub addresses: Vec<String>,
    /// The hosts devices reach the server by (`--advertise`), in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub advertise: Vec<String>,
    /// SHA-256 fingerprint of the server's certificate, 64 lower-case hex digits.
    pub fingerprint: String,
}

/// Characters of a pairing code (`start_pairing`): RFC 4648 base32, 5 bits each.
pub const PAIRING_CODE_LEN: usize = 8;

/// How long a pairing code is valid, in milliseconds (10 minutes).
pub const PAIRING_TTL_MS: i64 = 10 * 60 * 1000;

/// The RFC 4648 base32 alphabet.
const BASE32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// The single-use pairing code of a `start_pairing` dispatched with `seed`: 40 bits of the seed
/// (its 40-bit chunks folded with XOR, so that a random seed and a counter in the high bits both
/// give distinct codes) as 8 base32 characters. The core has no RNG: the runtime's seeds are
/// random, so the code is too. Whoever knows the seed knows the code, which is why the audit log
/// leaves out the seed of `start_pairing` ([`crate::ReplayRecord::redacted_line`]).
pub fn pairing_code(seed: u128) -> String {
    const MASK: u128 = (1 << 40) - 1;
    let bits = (seed ^ (seed >> 40) ^ (seed >> 80) ^ (seed >> 120)) & MASK;
    (0..PAIRING_CODE_LEN)
        .rev()
        .map(|i| {
            let index = (bits >> (i * 5)) & 0x1f;
            BASE32
                .get(usize::try_from(index).unwrap_or_default())
                .map_or('A', |b| char::from(*b))
        })
        .collect()
}

/// Whether `code` is a pairing code: 8 base32 characters (upper-case, `2`–`7`).
pub fn is_pairing_code(code: &str) -> bool {
    code.len() == PAIRING_CODE_LEN && code.bytes().all(|b| BASE32.contains(&b))
}

/// A command for the server, applied to the mirror while offline and waiting to be sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct QueuedCommand {
    /// Identifies the submission, so that a resend is harmless: the call's `id_seed` as a UUID.
    pub request_id: RequestId,
    /// The `Ctx::id_seed` the command was dispatched with here. The server dispatches it with the
    /// same seed, so the IDs it creates (a draft) are the ones the device already uses. Written
    /// as a decimal string: a JSON number can't hold every `u128`.
    #[serde(with = "seed_text")]
    #[schemars(with = "String")]
    pub seed: u128,
    /// Where the command came from.
    pub origin: Origin,
    /// The command.
    pub command: Command,
    /// When it was queued, in Unix milliseconds.
    pub queued_at_ms: i64,
    /// What it did here (ADR 0017, Amendment 3).
    #[serde(default, skip_serializing_if = "QueuedWork::is_empty")]
    pub work: QueuedWork,
}

/// What a queued command did on the device, for an account that goes direct before the server
/// got the command (ADR 0017, Amendment 3). The IDs it created need no list: they come from its
/// seed ([`QueuedCommand::created`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct QueuedWork {
    /// The accounts whose mail it changes; empty for a command that only the server can run
    /// (settings, rules) and for one queued by an older version.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<AccountId>,
    /// The folder changes it wants on the mail server.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<FolderAction>,
    /// For a `redo`: the submission it did again, whose IDs it used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redone: Option<RequestId>,
    /// The dail server may have run it: it was sent, and no answer came.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sent: bool,
}

impl QueuedWork {
    /// Whether there is nothing to tell (left out when serialized).
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl QueuedCommand {
    /// Whether the command created the entity with `id` (an op, a draft): its IDs count up from
    /// its seed (a `redo`'s from that of the command it did again).
    pub fn created(&self, id: uuid::Uuid) -> bool {
        let seed = self
            .work
            .redone
            .map_or(self.seed, |redone| redone.as_uuid().as_u128());
        id.as_u128().wrapping_sub(seed) < 1 << 32
    }
}

/// A queued command the server refused when it was replayed. `retry_offline` queues it again
/// with its seed and origin, under a new request ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OfflineRejection {
    /// The refused submission.
    pub request_id: RequestId,
    /// The `Ctx::id_seed` it was queued with ([`QueuedCommand::seed`]), as a decimal string.
    #[serde(with = "seed_text")]
    #[schemars(with = "String")]
    pub seed: u128,
    /// Where the command came from: a retry keeps it, so that an agent's command never comes
    /// back as the user's.
    pub origin: Origin,
    /// The command.
    pub command: Command,
    /// The error code (`ERR…`).
    pub code: String,
    /// The error message.
    pub error: String,
    /// When the server refused it, in Unix milliseconds.
    pub at_ms: i64,
}

/// A `u128` as a decimal string (`serde_json::Value` holds at most 64-bit numbers); a number is
/// read too.
mod seed_text {
    use std::fmt;

    use serde::de::{self, Visitor};
    use serde::{Deserializer, Serializer};

    pub(super) fn serialize<S: Serializer>(seed: &u128, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(seed)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<u128, D::Error> {
        struct Seed;

        impl Visitor<'_> for Seed {
            type Value = u128;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a u128 as a decimal string")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<u128, E> {
                value.parse().map_err(E::custom)
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> Result<u128, E> {
                Ok(u128::from(value))
            }

            fn visit_u128<E: de::Error>(self, value: u128) -> Result<u128, E> {
                Ok(value)
            }
        }

        deserializer.deserialize_any(Seed)
    }
}
