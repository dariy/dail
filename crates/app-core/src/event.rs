//! `Event` (facts from the outside world) and `Effect` (requests to the outside world).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::account::{Account, Endpoint, ImapLogin, Secret, SecretRef, SmtpLogin};
use crate::approval::ApprovalRequest;
use crate::draft::{Draft, OutgoingMessage};
use crate::ids::{AccountId, ApprovalId, DeviceId, DraftId, MailboxId, MessageId, OpId, ThreadId};
use crate::mailbox::{Mailbox, RemoteMailbox};
use crate::message::{Addr, Envelope, RemoteEnvelope, Thread, UidFlags, UidRange};
use crate::ops::{PendingOp, RemoteStep};
use crate::search::Query;
use crate::state::ViewPrefs;
use crate::state::{AppState, Settings};

/// A fact reported by the runtime, usually the result of an [`Effect`]. Events are never recorded
/// in undo history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "event", content = "args", rename_all = "snake_case")]
pub enum Event {
    /// A timer fired (see [`Effect::ScheduleTick`]).
    Tick {
        /// Time the timer fired, in Unix milliseconds.
        now_ms: i64,
    },
    /// A [`Effect::PersistState`] completed.
    Persisted {},
    /// A [`Effect::PersistState`] failed.
    PersistFailed {
        /// Diagnostic from the store.
        error: String,
    },
    /// An [`Effect::VerifyAccount`] succeeded: IMAP LOGIN and SMTP AUTH both worked.
    AccountVerified {
        /// The tested account.
        account: AccountId,
    },
    /// An [`Effect::VerifyAccount`] failed.
    AccountVerifyFailed {
        /// The tested account.
        account: AccountId,
        /// Diagnostic, e.g. `IMAP LOGIN failed: …`.
        error: String,
    },
    /// An [`Effect::StoreSecret`] completed.
    SecretStored {
        /// The account the secret belongs to.
        account: AccountId,
    },
    /// An [`Effect::DeleteSecret`] completed (also when there was nothing to delete).
    SecretDeleted {
        /// The account the secret belonged to.
        account: AccountId,
    },
    /// An [`Effect::StoreSecret`] or [`Effect::DeleteSecret`] failed.
    SecretFailed {
        /// The account the secret belongs to.
        account: AccountId,
        /// Diagnostic from the keyring.
        error: String,
    },
    /// An [`Effect::ListMailboxes`] completed: the account's mailboxes as the server lists them.
    MailboxesListed {
        /// The listed account.
        account: AccountId,
        /// Every mailbox, in server order.
        mailboxes: Vec<RemoteMailbox>,
    },
    /// An [`Effect::FetchEnvelopes`] completed.
    EnvelopesFetched {
        /// The account.
        account: AccountId,
        /// The fetched mailbox.
        mailbox: MailboxId,
        /// The mailbox's UIDVALIDITY on the server. If it differs from the cached one, the cached
        /// messages of the mailbox are dropped before `envelopes` are added.
        uid_validity: u32,
        /// The server's UIDNEXT, if reported.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        uid_next: Option<u32>,
        /// Messages in the mailbox on the server.
        total: u32,
        /// Unread messages in the mailbox on the server.
        unread: u32,
        /// New messages (and flag updates of known UIDs), ascending by UID.
        envelopes: Vec<RemoteEnvelope>,
    },
    /// An [`Effect::ResyncFlags`] completed: the flags of the UIDs in the range, and which of
    /// them were expunged. Without `existing` and `vanished`, `flags` lists every UID that still
    /// exists, and cached UIDs in the range that are missing were expunged.
    FlagsChanged {
        /// The account.
        account: AccountId,
        /// The resynced mailbox.
        mailbox: MailboxId,
        /// UIDVALIDITY on the server; the event is ignored if it no longer matches the cache.
        uid_validity: u32,
        /// First UID of the range.
        from_uid: u32,
        /// Last UID of the range.
        to_uid: u32,
        /// Flags of the UIDs that exist (only of those that changed, when `existing` is given).
        flags: Vec<UidFlags>,
        /// With CONDSTORE: every UID of the range that still exists (`flags` then lists only
        /// the changed ones). Without, `flags` lists every existing UID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        existing: Option<Vec<u32>>,
        /// With QRESYNC, instead of `existing`: the UIDs of the range expunged since the
        /// resync's `changed_since` (`VANISHED`). `flags` lists only the changed messages;
        /// cached UIDs that are neither listed nor vanished still exist.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        vanished: Option<Vec<UidRange>>,
        /// The server's HIGHESTMODSEQ (CONDSTORE) at the resync.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        highest_modseq: Option<u64>,
    },
    /// An [`Effect::FetchBody`] completed: the raw message is in the store.
    BodyFetched {
        /// The message.
        message: MessageId,
        /// Content address of the stored raw message.
        blob: String,
        /// Whether the parsed message has attachments.
        has_attachments: bool,
        /// The start of the parsed text ([`crate::message::snippet`]). Untrusted; the engine
        /// cleans and cuts it again.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        snippet: Option<String>,
    },
    /// An [`Effect::FetchBody`] failed.
    BodyFetchFailed {
        /// The message.
        message: MessageId,
        /// Diagnostic.
        error: String,
    },
    /// An [`Effect::RunRemoteOp`] completed: every step was applied on the server.
    RemoteOpSucceeded {
        /// The op.
        op: OpId,
    },
    /// An [`Effect::RunRemoteOp`] failed. Steps before the failing one may have been applied;
    /// every step is safe to repeat.
    RemoteOpFailed {
        /// The op.
        op: OpId,
        /// Diagnostic from the server or the connection.
        error: String,
        /// The server rejected the op (a `NO`/`BAD` answer, changed UIDVALIDITY). `false`: the
        /// server could not be reached or the connection broke, so retrying later may work.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        permanent: bool,
    },
    /// The front-end is shutting down: drafts with unsaved changes are saved now instead of
    /// after the idle delay.
    Closing {},
    /// An [`Effect::SaveDraft`] stored the draft in the Drafts mailbox (and removed older
    /// copies).
    DraftSaved {
        /// The draft.
        draft: DraftId,
        /// The `revision` of the effect.
        revision: i64,
    },
    /// An [`Effect::SaveDraft`] failed. The draft stays local and is saved again later.
    DraftSaveFailed {
        /// The draft.
        draft: DraftId,
        /// Diagnostic.
        error: String,
    },
    /// An [`Effect::DeleteDraft`] removed the server copies of a discarded or sent draft.
    DraftDeleted {
        /// The draft.
        draft: DraftId,
    },
    /// A remote op's `STORE` of a keyword (`$Pinned`) was skipped because the mailbox at `path`
    /// keeps none (`PERMANENTFLAGS` without `\*`): pins there stay on the device (MISC-4).
    /// Reported before the op's `RemoteOpSucceeded`.
    KeywordsRefused {
        /// The account.
        account: AccountId,
        /// The mailbox's IMAP path.
        path: String,
    },
    /// An [`Effect::ReadSettingsBlob`] looked at the settings folder. `document` is the newest
    /// copy's JSON, or `None` if the folder is missing or empty, or its newest copy is `known`.
    /// Untrusted: anyone with the password can write the folder.
    SettingsRead {
        /// The account.
        account: AccountId,
        /// The newest copy, if the folder has one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        copy: Option<crate::synced::SettingsCopy>,
        /// The copy's JSON, if it was downloaded.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        document: Option<String>,
    },
    /// An [`Effect::WriteSettingsBlob`] stored the document; older copies are expunged.
    SettingsWritten {
        /// The account.
        account: AccountId,
    },
    /// An [`Effect::ReadSettingsBlob`] or [`Effect::WriteSettingsBlob`] failed. The error lands
    /// in `synced.error`.
    SettingsFailed {
        /// The account.
        account: AccountId,
        /// `true`: the write failed; otherwise the read.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        write: bool,
        /// Diagnostic.
        error: String,
    },
    /// An [`Effect::ManageFolder`] succeeded: the account's folders are listed again.
    FolderManaged {
        /// The account.
        account: AccountId,
        /// What was done.
        action: FolderAction,
    },
    /// An [`Effect::ManageFolder`] failed: the error lands in the account's sync status and
    /// the folders are listed again, which undoes the local change.
    FolderFailed {
        /// The account.
        account: AccountId,
        /// What was tried.
        action: FolderAction,
        /// Diagnostic.
        error: String,
    },
    /// An [`Effect::DeleteDraft`] failed; the server copy stays in the Drafts mailbox.
    DraftDeleteFailed {
        /// The account.
        account: AccountId,
        /// The draft.
        draft: DraftId,
        /// Diagnostic.
        error: String,
    },
    /// An [`Effect::SmtpSend`] delivered the message to the SMTP server.
    MessageSent {
        /// The draft that was sent.
        draft: DraftId,
        /// Storing the copy in Sent failed (the message was sent nevertheless).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sent_copy_error: Option<String>,
    },
    /// An [`Effect::SmtpSend`] failed: nothing was sent and the draft is editable again.
    SendFailed {
        /// The draft.
        draft: DraftId,
        /// Diagnostic from the SMTP server or the connection.
        error: String,
    },
    /// An [`Effect::InspectAttachment`] found the file.
    AttachmentInspected {
        /// The draft.
        draft: DraftId,
        /// The file's path, as recorded in the draft.
        path: String,
        /// Size in bytes.
        size: u64,
        /// MIME type guessed from the file name.
        content_type: String,
    },
    /// An [`Effect::InspectAttachment`] failed: the file is missing, not a regular file or not
    /// readable.
    AttachmentFailed {
        /// The draft.
        draft: DraftId,
        /// The file's path, as recorded in the draft.
        path: String,
        /// Diagnostic.
        error: String,
    },
    /// An [`Effect::ReadDraft`] read a server draft's text (MISC-44). Email content.
    DraftRead {
        /// The local draft that receives the text.
        draft: DraftId,
        /// The server draft it was read from.
        message: MessageId,
        /// Plain-text body (the HTML's text if the draft has no plain part).
        body: String,
        /// `Bcc` recipients (only the stored draft knows them).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        bcc: Vec<Addr>,
        /// Its attachments, written to files by the runtime (MISC-44d), in order.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<crate::draft::CarriedAttachment>,
    },
    /// An [`Effect::ReadDraft`] failed: the stored message is missing or unreadable.
    DraftReadFailed {
        /// The local draft.
        draft: DraftId,
        /// The server draft.
        message: MessageId,
        /// Diagnostic.
        error: String,
    },
    /// An [`Effect::DiscoverServers`] found the servers of a domain.
    ServersDiscovered {
        /// The address looked up.
        email: String,
        /// Its IMAP server.
        imap: Endpoint,
        /// Its SMTP submission server.
        smtp: Endpoint,
        /// Where they were found (the URL).
        source: String,
    },
    /// An [`Effect::DiscoverServers`] found nothing usable.
    DiscoveryFailed {
        /// The address looked up.
        email: String,
        /// Why (the last place asked and its answer).
        error: String,
    },
    /// An [`Effect::SearchIndex`] completed.
    IndexSearched {
        /// The search key (the canonical query, lower-cased).
        search: String,
        /// The messages found, best first.
        hits: Vec<MessageId>,
    },
    /// An [`Effect::SearchIndex`] failed.
    IndexSearchFailed {
        /// The search key.
        search: String,
        /// Diagnostic.
        error: String,
    },
    /// An [`Effect::CompactStore`] completed.
    StoreCompacted {
        /// Bodies deleted.
        removed_blobs: u64,
        /// Bytes freed by them.
        freed_bytes: u64,
    },
    /// An [`Effect::CompactStore`] failed.
    CompactFailed {
        /// Diagnostic.
        error: String,
    },
    /// An [`Effect::FetchOlder`] completed: envelopes of messages older than the cached ones.
    OlderFetched {
        /// The account.
        account: AccountId,
        /// The mailbox.
        mailbox: MailboxId,
        /// UIDVALIDITY on the server; the event is ignored if it no longer matches the cache.
        uid_validity: u32,
        /// The envelopes, ascending by UID.
        envelopes: Vec<RemoteEnvelope>,
        /// The oldest message of the mailbox is among them (or there was nothing older).
        complete: bool,
    },
    /// An [`Effect::FetchOlder`] failed; the next fetch of the mailbox tries again.
    BackfillFailed {
        /// The account.
        account: AccountId,
        /// The mailbox.
        mailbox: MailboxId,
        /// Diagnostic.
        error: String,
    },
    /// An [`Effect::WatchMailbox`] ended normally: the server reported a change (new mail,
    /// flags, an expunge) or the wait timed out quietly.
    MailboxWatched {
        /// The account.
        account: AccountId,
        /// The watched mailbox.
        mailbox: MailboxId,
        /// Whether the server reported a change.
        changed: bool,
    },
    /// An [`Effect::WatchMailbox`] failed (or the server has no IDLE).
    WatchFailed {
        /// The account.
        account: AccountId,
        /// The watched mailbox.
        mailbox: MailboxId,
        /// Diagnostic.
        error: String,
        /// The server does not support IDLE: don't try again.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        unsupported: bool,
    },
    /// An [`Effect::SaveAttachments`] wrote every requested attachment.
    AttachmentsSaved {
        /// The message.
        message: MessageId,
        /// The files written, as absolute paths.
        files: Vec<String>,
    },
    /// An [`Effect::SaveAttachments`] failed (the files written before the failure are listed).
    AttachmentsSaveFailed {
        /// The message.
        message: MessageId,
        /// The files written before the failure.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<String>,
        /// Diagnostic.
        error: String,
    },
    /// A TLS handshake with `host:port` failed because no trusted root vouches for the server's
    /// chain; `cert` is the top of the chain it sent (a self-signed certificate or a private CA),
    /// which the user may trust for the accounts on that server (`trust_certificate`, ADR 0016).
    CertificateOffered {
        /// The server's host name.
        host: String,
        /// The server's port.
        port: u16,
        /// The certificate.
        cert: crate::account::TrustedCert,
    },
    /// A sync effect (listing, fetching) failed.
    SyncFailed {
        /// The account being synced.
        account: AccountId,
        /// The mailbox being synced, if any.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mailbox: Option<MailboxId>,
        /// Diagnostic from the server or the connection.
        error: String,
    },
    /// An [`Effect::SearchMailbox`] completed: the newest messages of the mailbox that match.
    SearchResults {
        /// The account.
        account: AccountId,
        /// The searched mailbox.
        mailbox: MailboxId,
        /// The mailbox's UIDVALIDITY on the server; results are not merged if it no longer
        /// matches the cache.
        uid_validity: u32,
        /// The search key (the canonical query, lower-cased) the results belong to.
        search: String,
        /// When the search round started, in Unix milliseconds (from the effect).
        started_ms: i64,
        /// Mailboxes searched in that round (from the effect).
        mailboxes: u32,
        /// The matching messages, ascending by UID.
        envelopes: Vec<RemoteEnvelope>,
    },
    /// An [`Effect::SearchMailbox`] failed.
    SearchFailed {
        /// The account.
        account: AccountId,
        /// The mailbox that could not be searched.
        mailbox: MailboxId,
        /// The search key (the canonical query, lower-cased).
        search: String,
        /// When the search round started, in Unix milliseconds (from the effect).
        started_ms: i64,
        /// Mailboxes searched in that round (from the effect).
        mailboxes: u32,
        /// Diagnostic from the server or the connection.
        error: String,
    },
    /// The runtime reports the running build at start (Wave 7): its version, target and install
    /// kind. A periodic update check that is due starts now.
    UpdateHostDetected {
        /// The running build.
        host: crate::update::UpdateHost,
    },
    /// An [`Effect::CheckForUpdates`] fetched the manifest and verified its signature.
    UpdateChecked {
        /// The verified manifest.
        manifest: crate::update::UpdateManifest,
    },
    /// An [`Effect::DownloadUpdate`] completed: the file's size and SHA-256 matched.
    UpdateDownloaded {
        /// The release version.
        version: String,
        /// The downloaded file.
        path: String,
    },
    /// An [`Effect::InstallUpdate`] completed; the new version runs after a restart.
    UpdateInstalled {
        /// The installed version.
        version: String,
    },
    /// An update check, download or install failed (a bad signature, a checksum mismatch, a
    /// network or installer error).
    UpdateFailed {
        /// Diagnostic.
        reason: String,
    },
    /// The device's default network changed (STORE-8): `metered` while it is billed by use
    /// (mobile data, a hotspot). Body prefetch and history backfill pause while metered.
    NetworkChanged {
        /// Whether the network is metered.
        metered: bool,
    },
    /// The connection to the dail server changed (ADR 0017). Turns mirror mode on
    /// (`AppState::link`) if it was off.
    LinkChanged {
        /// The connection now.
        status: crate::link::LinkStatus,
    },
    /// The dail server's state changed (ADR 0017): `diff` is applied to the mirror, overwriting
    /// what the device applied optimistically, and `revision` is recorded in `link.revision`.
    /// Turns mirror mode on if it was off. A diff whose revision is not newer than the mirror's
    /// is ignored, unless it is a `snapshot`.
    RemoteSynced {
        /// The server's revision after the change.
        revision: u64,
        /// The change since the mirror's revision (or, for a snapshot, since an empty state).
        diff: Box<crate::diff::StateDiff>,
        /// The diff is a whole snapshot (a `resync`): the mirror's shared state is cleared before
        /// it is applied.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        snapshot: bool,
    },
    /// The dail server paired a device (ADR 0017): it exchanged a code of `start_pairing` for a
    /// token. The device joins `AppState::devices` (an existing entry with its ID is replaced).
    DevicePaired {
        /// The device.
        device: crate::link::Device,
    },
    /// The dail server answered this device's `hello` (ADR 0017, Amendment 1): `device` is the
    /// ID it knows this device by, recorded in `link.device`. Ignored without a link.
    LinkIdentified {
        /// This device's ID on the server.
        device: DeviceId,
        /// What it may do there, recorded in `link.role`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role: Option<crate::link::DeviceRole>,
    },
    /// A paired device connected to the dail server (ADR 0017). An unknown device is ignored.
    DeviceSeen {
        /// The device.
        id: DeviceId,
        /// When it connected, in Unix milliseconds.
        at_ms: i64,
    },
    /// The dail server accepted the pairing code of `trust_server` (`Effect::PairWithServer`)
    /// and the device token is in the keyring (ADR 0017): `fingerprint` becomes the pinned one
    /// (`link.server.fingerprint`). Ignored unless it is the fingerprint being paired with.
    ServerPaired {
        /// The pinned SHA-256 fingerprint, hex.
        fingerprint: String,
    },
    /// Probing, pairing with or disconnecting from the dail server failed (ADR 0017): the link
    /// goes offline with the error in `link.error`, and a pairing in progress ends (the
    /// fingerprint stays offered, so `trust_server` can be run again). Without a link (after
    /// `disconnect_server`) it is the keyring's error. With the reason `revoked` the device
    /// deletes the mirror, the offline queue, its token and every credential it keeps
    /// (`status.revoked_by`).
    LinkFailed {
        /// Diagnostic.
        error: String,
        /// Whether the server refused the device itself.
        #[serde(
            default,
            skip_serializing_if = "crate::link::LinkFailure::is_unreachable"
        )]
        reason: crate::link::LinkFailure,
    },
    /// The runtime can reach mail servers with the credentials this device keeps
    /// (`link.direct_ready`, ADR 0017 Amendment 3): reported once per run. Accounts that were
    /// direct when dail stopped go on once a dial of this run is answered. Ignored without a link.
    DirectAvailable {},
    /// What the return of a direct account waited for is done (ADR 0017, Amendment 3): the dail
    /// server has synced the account, or has its drafts. The next snapshot was taken after that
    /// and carries the return one step on. Ignored unless `round` is the step that runs.
    ReturnReady {
        /// The account.
        account: AccountId,
        /// The step (`link.direct.<account>.returning.round`).
        round: u32,
    },
    /// A mail server refused the credentials this device keeps while the account was direct: it
    /// is offline again, and stays so until other credentials are typed (`stale`).
    DeviceLoginRefused {
        /// The account.
        account: AccountId,
        /// Diagnostic, without the username.
        error: String,
    },
    /// The body of a message that the mirror calls `fetched` is not in this device's store: of a
    /// direct account it is downloaded from the mail server. Ignored otherwise, and if the
    /// message has another body by now.
    BodyMissing {
        /// The message.
        message: MessageId,
        /// The body that is missing.
        blob: String,
    },
    /// An [`Effect::StoreDeviceCredentials`] put the credentials into the keyring: the login
    /// worked (`verified`), or the mail server could not be reached (`error` says why). Ignored
    /// unless `attempt` is the test that runs.
    DeviceCredentialsStored {
        /// The account.
        account: AccountId,
        /// The effect's.
        attempt: crate::ids::RequestId,
        /// Whether the login test succeeded.
        verified: bool,
        /// Why the login could not be tested, without the username.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// An [`Effect::StoreDeviceCredentials`] kept nothing: the mail server refused the login, or
    /// the keyring failed. Without an `attempt`, an [`Effect::ForgetDeviceCredentials`] could not
    /// delete the entry (`status.keyring_error`).
    DeviceCredentialsFailed {
        /// The account.
        account: AccountId,
        /// The effect's.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempt: Option<crate::ids::RequestId>,
        /// Diagnostic, without the username.
        error: String,
    },
    /// The dail server could not open a pairing code or revoke a device (ADR 0017), e.g.
    /// because this profile is not running `dail serve`: recorded in `status.serve_error`.
    ServeFailed {
        /// Diagnostic.
        error: String,
    },
    /// `dail serve` listens (ADR 0017, SRV-QR1): recorded in `status.serve`, for the QR code
    /// of *Pair a device…*. A fingerprint that is not 64 hex digits is ignored.
    ServeListening {
        /// The bound addresses (`ip:port`).
        addresses: Vec<String>,
        /// The advertised hosts (`--advertise`).
        #[serde(default)]
        advertise: Vec<String>,
        /// SHA-256 fingerprint of the server's certificate, hex.
        fingerprint: String,
    },
    /// A dail server answered `connect_server` (`Effect::ProbeServer`): the SHA-256
    /// fingerprint of its certificate is recorded in `link.server.offered`, for the user to
    /// compare before `trust_server`. Ignored if the link is to another server or gone.
    ServerOffered {
        /// The server's host, as given to `connect_server`.
        host: String,
        /// The server's port.
        port: u16,
        /// SHA-256 fingerprint of its certificate, hex.
        fingerprint: String,
    },
    /// A command of `link.queued` reached the dail server on replay and ran there (ADR 0017,
    /// SRV-5b): it leaves the queue. An unknown request ID is ignored.
    QueuedDelivered {
        /// The queued submission.
        request_id: crate::ids::RequestId,
    },
    /// The dail server refused a command of `link.queued` on replay (ADR 0017, SRV-5b): it
    /// moves to `link.rejected` with the error, for `retry_offline` or
    /// `dismiss_offline_rejection`. An unknown request ID is ignored.
    QueuedRejected {
        /// The queued submission.
        request_id: crate::ids::RequestId,
        /// The error code (`ERR…`).
        code: String,
        /// The error message.
        error: String,
        /// When the server refused it, in Unix milliseconds (the runtime's clock).
        at_ms: i64,
    },
    /// A command of `link.queued` is about to be sent to the dail server: should the connection
    /// break now, the server may have run it (`QueuedWork::sent`; ADR 0017, Amendment 3). An
    /// unknown request ID is ignored.
    QueuedSent {
        /// The queued submission.
        request_id: crate::ids::RequestId,
    },
    /// A command forwarded to the dail server while online whose answer was lost with the
    /// connection, or that came while older commands still waited (ADR 0017, SRV-5b): appended
    /// to `link.queued` with its request ID, seed and origin, so that the next connection sends
    /// it again after them. The server answers a request ID it knows from memory, so the
    /// command runs once. Ignored without a link, if the request ID is queued already, and for
    /// a command that is never queued (`offline_policy` not `queue`).
    Requeued {
        /// The submission, as the queue keeps it.
        entry: Box<crate::link::QueuedCommand>,
    },
}

impl Event {
    /// The event's `snake_case` name, equal to its serde tag.
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Tick { .. } => "tick",
            Self::NetworkChanged { .. } => "network_changed",
            Self::LinkChanged { .. } => "link_changed",
            Self::RemoteSynced { .. } => "remote_synced",
            Self::DevicePaired { .. } => "device_paired",
            Self::DeviceSeen { .. } => "device_seen",
            Self::LinkIdentified { .. } => "link_identified",
            Self::ServerOffered { .. } => "server_offered",
            Self::QueuedDelivered { .. } => "queued_delivered",
            Self::QueuedRejected { .. } => "queued_rejected",
            Self::QueuedSent { .. } => "queued_sent",
            Self::Requeued { .. } => "requeued",
            Self::ServerPaired { .. } => "server_paired",
            Self::LinkFailed { .. } => "link_failed",
            Self::DirectAvailable {} => "direct_available",
            Self::DeviceLoginRefused { .. } => "device_login_refused",
            Self::BodyMissing { .. } => "body_missing",
            Self::ReturnReady { .. } => "return_ready",
            Self::DeviceCredentialsStored { .. } => "device_credentials_stored",
            Self::DeviceCredentialsFailed { .. } => "device_credentials_failed",
            Self::ServeFailed { .. } => "serve_failed",
            Self::ServeListening { .. } => "serve_listening",
            Self::CertificateOffered { .. } => "certificate_offered",
            Self::Persisted {} => "persisted",
            Self::PersistFailed { .. } => "persist_failed",
            Self::AccountVerified { .. } => "account_verified",
            Self::AccountVerifyFailed { .. } => "account_verify_failed",
            Self::SecretStored { .. } => "secret_stored",
            Self::SecretDeleted { .. } => "secret_deleted",
            Self::SecretFailed { .. } => "secret_failed",
            Self::MailboxesListed { .. } => "mailboxes_listed",
            Self::EnvelopesFetched { .. } => "envelopes_fetched",
            Self::FlagsChanged { .. } => "flags_changed",
            Self::BodyFetched { .. } => "body_fetched",
            Self::BodyFetchFailed { .. } => "body_fetch_failed",
            Self::RemoteOpSucceeded { .. } => "remote_op_succeeded",
            Self::RemoteOpFailed { .. } => "remote_op_failed",
            Self::SyncFailed { .. } => "sync_failed",
            Self::Closing {} => "closing",
            Self::DraftSaved { .. } => "draft_saved",
            Self::DraftSaveFailed { .. } => "draft_save_failed",
            Self::DraftDeleted { .. } => "draft_deleted",
            Self::DraftDeleteFailed { .. } => "draft_delete_failed",
            Self::FolderManaged { .. } => "folder_managed",
            Self::SettingsRead { .. } => "settings_read",
            Self::SettingsWritten { .. } => "settings_written",
            Self::SettingsFailed { .. } => "settings_failed",
            Self::KeywordsRefused { .. } => "keywords_refused",
            Self::FolderFailed { .. } => "folder_failed",
            Self::MessageSent { .. } => "message_sent",
            Self::SendFailed { .. } => "send_failed",
            Self::AttachmentInspected { .. } => "attachment_inspected",
            Self::AttachmentFailed { .. } => "attachment_failed",
            Self::DraftRead { .. } => "draft_read",
            Self::DraftReadFailed { .. } => "draft_read_failed",
            Self::AttachmentsSaved { .. } => "attachments_saved",
            Self::MailboxWatched { .. } => "mailbox_watched",
            Self::OlderFetched { .. } => "older_fetched",
            Self::StoreCompacted { .. } => "store_compacted",
            Self::IndexSearched { .. } => "index_searched",
            Self::ServersDiscovered { .. } => "servers_discovered",
            Self::DiscoveryFailed { .. } => "discovery_failed",
            Self::IndexSearchFailed { .. } => "index_search_failed",
            Self::CompactFailed { .. } => "compact_failed",
            Self::BackfillFailed { .. } => "backfill_failed",
            Self::WatchFailed { .. } => "watch_failed",
            Self::AttachmentsSaveFailed { .. } => "attachments_save_failed",
            Self::SearchResults { .. } => "search_results",
            Self::SearchFailed { .. } => "search_failed",
            Self::UpdateHostDetected { .. } => "update_host_detected",
            Self::UpdateChecked { .. } => "update_checked",
            Self::UpdateDownloaded { .. } => "update_downloaded",
            Self::UpdateInstalled { .. } => "update_installed",
            Self::UpdateFailed { .. } => "update_failed",
        }
    }
}

/// A side effect the runtime must perform on the engine's behalf.
///
/// Effects may carry a [`Secret`]; its `Serialize` and `Debug` output is redacted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "effect", content = "args", rename_all = "snake_case")]
pub enum Effect {
    /// Write a change of durable state to the local store.
    PersistState {
        /// What changed.
        delta: PersistDelta,
    },
    /// Deliver an [`Event::Tick`] at the given time.
    ScheduleTick {
        /// When to fire, in Unix milliseconds.
        at_ms: i64,
    },
    /// Store a password in the OS keyring (overwriting any previous one).
    StoreSecret {
        /// The account the secret belongs to.
        account: AccountId,
        /// Keyring entry.
        secret: SecretRef,
        /// The password.
        value: Secret,
    },
    /// Delete a password from the OS keyring. Deleting a missing entry succeeds.
    DeleteSecret {
        /// The account the secret belonged to.
        account: AccountId,
        /// Keyring entry.
        secret: SecretRef,
    },
    /// Log in to the IMAP server and authenticate to the SMTP server, then disconnect. The
    /// password is read from the keyring.
    VerifyAccount {
        /// The account under test.
        account: AccountId,
        /// IMAP/SMTP login (the email address).
        login: String,
        /// IMAP server.
        imap: Endpoint,
        /// SMTP server.
        smtp: Endpoint,
        /// Keyring entry of the password.
        secret: SecretRef,
        /// Certificates trusted for this account besides the usual roots, DER as hex (ADR 0016).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        trusted: Vec<String>,
    },
    /// List the account's mailboxes (IMAP `LIST` with SPECIAL-USE attributes).
    ListMailboxes {
        /// The account to list.
        account: AccountId,
        /// How to reach its IMAP server.
        imap: ImapLogin,
    },
    /// Fetch envelopes of a mailbox: `SELECT`, then the newest `limit` messages if nothing is
    /// cached (or UIDVALIDITY changed), else every message with a UID of at least `since_uid`
    /// (at most the newest `limit`).
    FetchEnvelopes {
        /// The account.
        account: AccountId,
        /// The mailbox to fetch.
        mailbox: MailboxId,
        /// Its IMAP path.
        path: String,
        /// How to reach the IMAP server.
        imap: ImapLogin,
        /// UIDVALIDITY of the cached messages (`None`: nothing cached).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        uid_validity: Option<u32>,
        /// First UID to fetch (`None`: initial window).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since_uid: Option<u32>,
        /// Maximum number of envelopes (`settings.initial_window`).
        limit: u32,
        /// Who waits for it (ADR 0018): `maintenance` (left out) for polls and rounds,
        /// `interactive` for the mailbox just opened, which then runs before the work queued
        /// ahead of it on the account's lane.
        #[serde(
            default = "EffectClass::maintenance",
            skip_serializing_if = "EffectClass::is_maintenance"
        )]
        class: EffectClass,
    },
    /// Re-read the flags of the cached UIDs `from_uid..=to_uid` (`UID FETCH from:to (FLAGS)`);
    /// UIDs that no longer exist were expunged.
    ResyncFlags {
        /// The account.
        account: AccountId,
        /// The mailbox.
        mailbox: MailboxId,
        /// Its IMAP path.
        path: String,
        /// How to reach the IMAP server.
        imap: ImapLogin,
        /// UIDVALIDITY of the cached messages.
        uid_validity: u32,
        /// First UID.
        from_uid: u32,
        /// Last UID.
        to_uid: u32,
        /// The mailbox's HIGHESTMODSEQ at the last resync: a CONDSTORE server then sends only
        /// the flags that changed since (`CHANGEDSINCE`), a QRESYNC one also the UIDs expunged
        /// since (`VANISHED`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        changed_since: Option<u64>,
    },
    /// Download one raw message (`UID FETCH uid (BODY.PEEK[])`) into the blob store.
    FetchBody {
        /// The account.
        account: AccountId,
        /// The message.
        message: MessageId,
        /// IMAP path of its mailbox.
        path: String,
        /// How to reach the IMAP server.
        imap: ImapLogin,
        /// UIDVALIDITY the UID belongs to.
        uid_validity: u32,
        /// The message's UID.
        uid: u32,
        /// Who waits for it (ADR 0018): `interactive` (left out) for a body the reader shows,
        /// `soon` for a pre-load around the selection or a reply's original, `maintenance`
        /// for the unread INBOX pre-load. The account's lane runs higher classes first.
        #[serde(
            default = "EffectClass::interactive",
            skip_serializing_if = "EffectClass::is_interactive"
        )]
        class: EffectClass,
    },
    /// Send a draft: render `message` (Bcc only in the envelope), submit it over SMTP to every
    /// `To`/`Cc`/`Bcc` recipient, then `APPEND` the copy (with Bcc) to `sent_copy` if given.
    /// Reports `MessageSent` or `SendFailed`.
    SmtpSend {
        /// The draft.
        draft: DraftId,
        /// The account.
        account: AccountId,
        /// How to reach the SMTP server.
        smtp: SmtpLogin,
        /// The message to render and send.
        message: Box<OutgoingMessage>,
        /// Where to store the sent copy (`None`: the server does it itself, as Gmail does, or
        /// the account has no Sent mailbox).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sent_copy: Option<SentCopy>,
    },
    /// Store a draft in the account's Drafts mailbox: render `message` (reading the quoted blob
    /// and the attached files), `APPEND` it with `\Seen \Draft`, then delete the older copies
    /// (same `Message-ID`). Reports `DraftSaved` or `DraftSaveFailed`.
    SaveDraft {
        /// The draft.
        draft: DraftId,
        /// The account.
        account: AccountId,
        /// How to reach the IMAP server.
        imap: ImapLogin,
        /// IMAP path of the Drafts mailbox.
        path: String,
        /// `updated_ms` of the draft version being saved.
        revision: i64,
        /// The draft to render.
        message: Box<OutgoingMessage>,
    },
    /// Delete every copy of a draft (by `Message-ID`) from the Drafts mailbox. Reports
    /// `DraftDeleted` or `DraftDeleteFailed`.
    DeleteDraft {
        /// The draft.
        draft: DraftId,
        /// The account.
        account: AccountId,
        /// How to reach the IMAP server.
        imap: ImapLogin,
        /// IMAP path of the Drafts mailbox.
        path: String,
        /// The draft's `Message-ID`, without angle brackets.
        message_id: String,
    },
    /// Create, rename or delete a folder on the server (IMAP `CREATE` / `RENAME` / `DELETE`;
    /// UX-14). Reports `FolderManaged` or `FolderFailed`.
    ManageFolder {
        /// The account.
        account: AccountId,
        /// How to reach the IMAP server.
        imap: ImapLogin,
        /// What to do.
        action: FolderAction,
    },
    /// Read the newest copy of the settings document (ADR 0015): the message with the highest
    /// UID in the settings folder, its single `application/json` part decoded. A copy larger
    /// than [`crate::SETTINGS_MAX_BYTES`] is refused before it is downloaded. Reports
    /// `SettingsRead` or `SettingsFailed`.
    ReadSettingsBlob {
        /// The account.
        account: AccountId,
        /// How to reach the IMAP server.
        imap: ImapLogin,
        /// IMAP path of the settings folder.
        path: String,
        /// The copy read last: if it is still the newest, it is not downloaded again.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        known: Option<crate::synced::SettingsCopy>,
    },
    /// Store the settings document (ADR 0015): `APPEND` a message whose single part is
    /// `application/json` to the settings folder (created if missing), then mark the older
    /// copies `\Deleted` and expunge them, in that folder only. Reports `SettingsWritten` or
    /// `SettingsFailed`.
    WriteSettingsBlob {
        /// The account.
        account: AccountId,
        /// How to reach the IMAP server.
        imap: ImapLogin,
        /// IMAP path of the settings folder.
        path: String,
        /// The document's JSON.
        document: String,
        /// The message's `Date`, in Unix milliseconds.
        date_ms: i64,
    },
    /// Check a local file attached to a draft: that it is a readable regular file, its size and
    /// MIME type. Reports `AttachmentInspected` or `AttachmentFailed`.
    InspectAttachment {
        /// The draft.
        draft: DraftId,
        /// Absolute path of the file.
        path: String,
    },
    /// Read the text, `Bcc` and attachments of a stored server draft (blob `blob`) into local
    /// draft `draft` (`edit_draft`, MISC-44). The runtime writes each attachment to a file and
    /// reports only its path, name, size and type. Reports `DraftRead` or `DraftReadFailed`.
    ReadDraft {
        /// The local draft.
        draft: DraftId,
        /// The server draft.
        message: MessageId,
        /// Content address of its raw message in the store.
        blob: String,
    },
    /// Look up a domain's mail servers over HTTPS (ADR 0006). Reports `ServersDiscovered` or
    /// `DiscoveryFailed`.
    DiscoverServers {
        /// The address (reported back).
        email: String,
        /// Its domain, the only part sent.
        domain: String,
    },
    /// Search the local full-text index of downloaded bodies (ADR 0005) for messages that
    /// contain every word of `words`. Reports `IndexSearched` or `IndexSearchFailed`.
    SearchIndex {
        /// The search key (the canonical query, lower-cased).
        search: String,
        /// The text terms of the query.
        words: Vec<String>,
        /// At most this many hits.
        limit: u32,
    },
    /// Compact the local store and delete the bodies not in `keep` that were written more than
    /// an hour ago. Reports `StoreCompacted` or `CompactFailed`.
    CompactStore {
        /// The bodies cached messages refer to.
        keep: Vec<String>,
    },
    /// Fetch the envelopes of up to `limit` messages older than `before_uid` (the oldest cached
    /// one), the newest of them first in line: the history backfill. Reports `OlderFetched` or
    /// `BackfillFailed`.
    FetchOlder {
        /// The account.
        account: AccountId,
        /// The mailbox.
        mailbox: MailboxId,
        /// Its server path.
        path: String,
        /// How to log in.
        imap: ImapLogin,
        /// UIDVALIDITY of the cached messages.
        uid_validity: u32,
        /// The oldest cached UID.
        before_uid: u32,
        /// At most this many envelopes.
        limit: u32,
    },
    /// Wait on the server (IMAP IDLE, on a connection of its own) until `path` changes or a
    /// quiet timeout passes. Reports `MailboxWatched` or `WatchFailed`. Runs beside the other
    /// effects; it does not hold them up.
    WatchMailbox {
        /// The account.
        account: AccountId,
        /// The mailbox (the INBOX).
        mailbox: MailboxId,
        /// Its server path.
        path: String,
        /// How to log in.
        imap: ImapLogin,
    },
    /// Write attachments of a stored message body into a local folder, under their (made safe)
    /// file names, never overwriting a file. Reports `AttachmentsSaved` or
    /// `AttachmentsSaveFailed`.
    SaveAttachments {
        /// The message.
        message: MessageId,
        /// Its stored body (`BodyState::Fetched`).
        blob: String,
        /// MIME part numbers of the attachments; empty means every attachment.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        parts: Vec<usize>,
        /// Absolute path of an existing folder.
        dir: String,
    },
    /// Apply a pending op on the server: run `steps` in order on one IMAP connection.
    RunRemoteOp {
        /// The op (reported back in `RemoteOpSucceeded` / `RemoteOpFailed`).
        op: OpId,
        /// The account.
        account: AccountId,
        /// How to reach the IMAP server.
        imap: ImapLogin,
        /// What to do, mailbox by mailbox.
        steps: Vec<RemoteStep>,
    },
    /// Search one mailbox on the server (`EXAMINE`, then `UID SEARCH` with the query's
    /// criteria, or Gmail's `X-GM-RAW`) and fetch the envelopes of the newest `limit` hits.
    SearchMailbox {
        /// The account.
        account: AccountId,
        /// The mailbox to search.
        mailbox: MailboxId,
        /// Its IMAP path.
        path: String,
        /// How to reach the IMAP server.
        imap: ImapLogin,
        /// The search key (the canonical query, lower-cased) the results are reported for.
        search: String,
        /// When the search round started (`Ctx::now_ms`); identifies the round.
        started_ms: i64,
        /// Mailboxes searched in this round, so the engine knows when the round is complete.
        mailboxes: u32,
        /// What to search for in this mailbox (the search without its `in:` terms).
        query: Query,
        /// Send the query in Gmail's syntax (`X-GM-RAW`) instead of IMAP criteria.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        gmail_raw: bool,
        /// Maximum number of hits returned (the newest).
        limit: u32,
    },
    /// Fetch `manifest.json` and its signature from the latest GitHub release, verify the
    /// signature with the built-in key and check that its version is newer than `running`.
    /// Reports `UpdateChecked` or `UpdateFailed`.
    CheckForUpdates {
        /// The running version.
        running: String,
    },
    /// Download `artifact` to the profile's `updates/` (only the newest download is kept) and
    /// check its size and SHA-256. Reports `UpdateDownloaded` or `UpdateFailed`.
    DownloadUpdate {
        /// The release version.
        version: String,
        /// The file to download.
        artifact: crate::update::UpdateArtifact,
    },
    /// Install the downloaded file the way `install` needs. Reports `UpdateInstalled` or
    /// `UpdateFailed`.
    InstallUpdate {
        /// The release version.
        version: String,
        /// How the running dail was installed.
        install: crate::update::InstallKind,
        /// The downloaded file.
        path: String,
    },
    /// On a dail server (ADR 0017): accept `code` once, until `expires_at_ms`, in exchange for
    /// a device token of a new device with `role` and `name`; report `DevicePaired` when a
    /// device uses it. Five wrong attempts a minute from one peer burn it.
    OpenPairing {
        /// The single-use code (redacted in logs).
        code: Secret,
        /// What the device may do.
        role: crate::link::DeviceRole,
        /// The device's name.
        name: String,
        /// When the code expires, in Unix milliseconds.
        expires_at_ms: i64,
        /// The accounts the device will carry (`all` is left out).
        #[serde(default, skip_serializing_if = "crate::link::AccountScope::is_all")]
        accounts: crate::link::AccountScope,
    },
    /// On a dail server (ADR 0017): forget the device's token hash and close its connections.
    RevokeDevice {
        /// The device.
        id: DeviceId,
    },
    /// On a dail server (ADR 0017, Amendment 1): store the device's account scope with its
    /// `[[serve.devices]]` row (`accounts`).
    SetDeviceAccounts {
        /// The device.
        id: DeviceId,
        /// The accounts it carries now.
        accounts: crate::link::AccountScope,
    },
    /// On a device (ADR 0017): connect to the dail server at `host:port` without trusting it
    /// and report the fingerprint of its certificate (`ServerOffered`), or `LinkChanged` to
    /// `offline` if it cannot be reached.
    ProbeServer {
        /// The server's host.
        host: String,
        /// The server's port.
        port: u16,
    },
    /// On a device (ADR 0017): connect to the server, accepting only the certificate with
    /// `fingerprint`, exchange `code` for a device token and keep the token in the OS keyring
    /// under `secret`; then report `ServerPaired` and `LinkChanged`, or `LinkFailed`. The token
    /// never enters the engine.
    PairWithServer {
        /// The server's host.
        host: String,
        /// The server's port.
        port: u16,
        /// The pinned SHA-256 fingerprint of the server's certificate, lower-case hex.
        fingerprint: String,
        /// The pairing code (redacted in logs).
        code: Secret,
        /// Where the device token goes in the keyring.
        secret: SecretRef,
    },
    /// On a device (ADR 0017): close the connection to the dail server, delete the device
    /// token from the keyring and drop the mirror's local copy of the server's mail.
    DisconnectServer {
        /// The keyring entry of the device token; `None` if the device never paired.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        secret: Option<SecretRef>,
    },
    /// On a device of a dail server (ADR 0017, Amendment 3): log in once to the account's servers
    /// and, unless the login is refused, keep the username and the password together in the
    /// keyring entry `secret`; then report `DeviceCredentialsStored` or
    /// `DeviceCredentialsFailed`. A failure text never holds the username.
    StoreDeviceCredentials {
        /// The account.
        account: AccountId,
        /// Goes back in the event.
        attempt: crate::ids::RequestId,
        /// The account's address: the username if `login` is missing and the entry holds none.
        email: String,
        /// The username (redacted in logs).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        login: Option<Secret>,
        /// The password (redacted in logs).
        password: Secret,
        /// IMAP server.
        imap: Endpoint,
        /// SMTP server.
        smtp: Endpoint,
        /// Certificates trusted for the account besides the usual roots, DER as hex.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        trusted: Vec<String>,
        /// The device's own keyring entry.
        secret: SecretRef,
    },
    /// On a device of a dail server: delete the keyring entry of an account's credentials.
    /// Deleting a missing entry succeeds.
    ForgetDeviceCredentials {
        /// The account.
        account: AccountId,
        /// The device's own keyring entry.
        secret: SecretRef,
    },
    /// Close this device's connections to the mail servers of `account`, whose direct mode ended
    /// (ADR 0017, Amendment 3): the dail server works on it again, or nobody may. Runs after
    /// the account's work that was queued before it.
    CloseConnections {
        /// The account.
        account: AccountId,
    },
    /// Forget the pre-loads of `messages` that have not started (ADR 0018): the user moved away
    /// from them. The account's lane removes every queued `FetchBody` of them of class `soon`
    /// or lower when this effect reaches it; it never runs on the server, and a fetch that runs
    /// already is not stopped. The engine has taken the messages out of
    /// `status.bodies_in_flight`.
    DropPreloads {
        /// The account.
        account: AccountId,
        /// The messages whose pre-loads are no longer wanted.
        messages: Vec<MessageId>,
    },
    /// Raise the queued fetch of `mailbox` to `interactive` (FLOW-18, ADR 0018): the user
    /// opened the mailbox while a round's fetch of it waits. The account's lane raises the
    /// queued `FetchEnvelopes` of the mailbox when this effect reaches it, so the fetch passes
    /// the round's work and runs on the account's connection for the user; a fetch that runs
    /// already is left alone. It never runs on the server and reports no event.
    PromoteEnvelopes {
        /// The account.
        account: AccountId,
        /// The mailbox just opened.
        mailbox: MailboxId,
    },
}

/// Who waits for an effect (ADR 0018), chosen by the engine. An account's lane runs the
/// higher classes first; ordered from low (`Bulk`) to high (`Interactive`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum EffectClass {
    /// Long work in small steps: history backfill, compaction, update downloads.
    Bulk,
    /// Nobody asked just now: polls, full rounds, resyncs, IDLE wakes, the unread pre-load.
    Maintenance,
    /// The user caused it but does not watch it: triage reaching the server, draft saves,
    /// pre-loads around the selection, the quoted original of a reply.
    Soon,
    /// The user or an agent waits to see the result: the bodies the reader shows, the mailbox
    /// just opened, the active search, a send, a test of an account.
    Interactive,
}

impl EffectClass {
    /// The default class of `FetchBody`.
    pub const fn interactive() -> Self {
        Self::Interactive
    }

    /// The default class of `FetchEnvelopes`.
    pub const fn maintenance() -> Self {
        Self::Maintenance
    }

    /// Whether this is `Interactive` (left out of `FetchBody`'s JSON).
    pub const fn is_interactive(&self) -> bool {
        matches!(self, Self::Interactive)
    }

    /// Whether this is `Maintenance` (left out of `FetchEnvelopes`'s JSON).
    pub const fn is_maintenance(&self) -> bool {
        matches!(self, Self::Maintenance)
    }
}

impl Effect {
    /// The effect's `snake_case` name, equal to its serde tag.
    pub const fn name(&self) -> &'static str {
        match self {
            Self::PersistState { .. } => "persist_state",
            Self::ScheduleTick { .. } => "schedule_tick",
            Self::StoreSecret { .. } => "store_secret",
            Self::DeleteSecret { .. } => "delete_secret",
            Self::VerifyAccount { .. } => "verify_account",
            Self::ListMailboxes { .. } => "list_mailboxes",
            Self::FetchEnvelopes { .. } => "fetch_envelopes",
            Self::ResyncFlags { .. } => "resync_flags",
            Self::FetchBody { .. } => "fetch_body",
            Self::RunRemoteOp { .. } => "run_remote_op",
            Self::InspectAttachment { .. } => "inspect_attachment",
            Self::ReadDraft { .. } => "read_draft",
            Self::SaveAttachments { .. } => "save_attachments",
            Self::WatchMailbox { .. } => "watch_mailbox",
            Self::FetchOlder { .. } => "fetch_older",
            Self::CompactStore { .. } => "compact_store",
            Self::SearchIndex { .. } => "search_index",
            Self::DiscoverServers { .. } => "discover_servers",
            Self::SaveDraft { .. } => "save_draft",
            Self::SmtpSend { .. } => "smtp_send",
            Self::DeleteDraft { .. } => "delete_draft",
            Self::ManageFolder { .. } => "manage_folder",
            Self::ReadSettingsBlob { .. } => "read_settings_blob",
            Self::WriteSettingsBlob { .. } => "write_settings_blob",
            Self::SearchMailbox { .. } => "search_mailbox",
            Self::CheckForUpdates { .. } => "check_for_updates",
            Self::DownloadUpdate { .. } => "download_update",
            Self::InstallUpdate { .. } => "install_update",
            Self::OpenPairing { .. } => "open_pairing",
            Self::RevokeDevice { .. } => "revoke_device",
            Self::SetDeviceAccounts { .. } => "set_device_accounts",
            Self::ProbeServer { .. } => "probe_server",
            Self::PairWithServer { .. } => "pair_with_server",
            Self::DisconnectServer { .. } => "disconnect_server",
            Self::StoreDeviceCredentials { .. } => "store_device_credentials",
            Self::ForgetDeviceCredentials { .. } => "forget_device_credentials",
            Self::CloseConnections { .. } => "close_connections",
            Self::DropPreloads { .. } => "drop_preloads",
            Self::PromoteEnvelopes { .. } => "promote_envelopes",
        }
    }

    /// Who waits for the effect (ADR 0018): an account's lane runs higher classes first, among
    /// the effects that may run ([`Self::passes`]). `FetchBody` and `FetchEnvelopes` carry
    /// the class the engine chose by cause; every other variant has one class. On the lookup
    /// and update lanes nothing passes, so the class only documents intent there; timers and
    /// watches run beside the lanes.
    pub const fn class(&self) -> EffectClass {
        match self {
            Self::FetchBody { class, .. } | Self::FetchEnvelopes { class, .. } => *class,
            Self::VerifyAccount { .. }
            | Self::SmtpSend { .. }
            | Self::ReadDraft { .. }
            | Self::DiscoverServers { .. }
            | Self::SearchIndex { .. }
            | Self::SearchMailbox { .. }
            | Self::OpenPairing { .. }
            | Self::ProbeServer { .. }
            | Self::PairWithServer { .. }
            | Self::StoreDeviceCredentials { .. }
            | Self::DropPreloads { .. }
            | Self::PromoteEnvelopes { .. } => EffectClass::Interactive,
            Self::PersistState { .. }
            | Self::StoreSecret { .. }
            | Self::DeleteSecret { .. }
            | Self::SaveDraft { .. }
            | Self::DeleteDraft { .. }
            | Self::ManageFolder { .. }
            | Self::WriteSettingsBlob { .. }
            | Self::InspectAttachment { .. }
            | Self::SaveAttachments { .. }
            | Self::RunRemoteOp { .. }
            | Self::InstallUpdate { .. }
            | Self::RevokeDevice { .. }
            | Self::SetDeviceAccounts { .. }
            | Self::ForgetDeviceCredentials { .. }
            | Self::CloseConnections { .. }
            | Self::DisconnectServer { .. } => EffectClass::Soon,
            Self::ScheduleTick { .. }
            | Self::ListMailboxes { .. }
            | Self::ResyncFlags { .. }
            | Self::ReadSettingsBlob { .. }
            | Self::WatchMailbox { .. }
            | Self::CheckForUpdates { .. } => EffectClass::Maintenance,
            Self::CompactStore { .. } | Self::FetchOlder { .. } | Self::DownloadUpdate { .. } => {
                EffectClass::Bulk
            }
        }
    }

    /// Whether the effect may run before effects queued on its lane earlier (ADR 0018): only
    /// effects that are read-only on the server and whose results merge the same in any order.
    /// Every other effect keeps the lane's order, which the modseq rule (`resync_flags`), draft
    /// deletes after saves and the op queue rely on. `FetchEnvelopes` passes only when
    /// interactive (the mailbox just opened). `DropPreloads` and `PromoteEnvelopes` are handled
    /// when they reach the lane and never queued; timers and watches run beside the lanes.
    pub const fn passes(&self) -> bool {
        match self {
            Self::FetchBody { .. } | Self::SearchIndex { .. } | Self::SearchMailbox { .. } => true,
            Self::FetchEnvelopes { class, .. } => matches!(class, EffectClass::Interactive),
            Self::PersistState { .. }
            | Self::ScheduleTick { .. }
            | Self::StoreSecret { .. }
            | Self::DeleteSecret { .. }
            | Self::VerifyAccount { .. }
            | Self::ListMailboxes { .. }
            | Self::ResyncFlags { .. }
            | Self::SmtpSend { .. }
            | Self::SaveDraft { .. }
            | Self::DeleteDraft { .. }
            | Self::ManageFolder { .. }
            | Self::ReadSettingsBlob { .. }
            | Self::WriteSettingsBlob { .. }
            | Self::InspectAttachment { .. }
            | Self::ReadDraft { .. }
            | Self::DiscoverServers { .. }
            | Self::CompactStore { .. }
            | Self::FetchOlder { .. }
            | Self::WatchMailbox { .. }
            | Self::SaveAttachments { .. }
            | Self::RunRemoteOp { .. }
            | Self::CheckForUpdates { .. }
            | Self::DownloadUpdate { .. }
            | Self::InstallUpdate { .. }
            | Self::OpenPairing { .. }
            | Self::RevokeDevice { .. }
            | Self::SetDeviceAccounts { .. }
            | Self::ProbeServer { .. }
            | Self::PairWithServer { .. }
            | Self::DisconnectServer { .. }
            | Self::StoreDeviceCredentials { .. }
            | Self::ForgetDeviceCredentials { .. }
            | Self::CloseConnections { .. }
            | Self::DropPreloads { .. }
            | Self::PromoteEnvelopes { .. } => false,
        }
    }

    /// Raises the class of a `FetchBody` or `FetchEnvelopes` to `class` if it is higher (a
    /// lane's promotion, ADR 0018); the class of every other variant is fixed.
    pub fn raise_class(&mut self, class: EffectClass) {
        if let Self::FetchBody { class: own, .. } | Self::FetchEnvelopes { class: own, .. } = self {
            *own = (*own).max(class);
        }
    }

    /// Whether the effect stays on the device, so that a mirror of a dail server still runs it
    /// (mirror mode, ADR 0017): writing the mirror to the local store, timers, inspecting a
    /// file to upload, writing attachments into a local folder, compacting the local store and
    /// updating the device's own dail, and the device's own link to the dail server (probing,
    /// pairing with and disconnecting from it: the device's work, not the mail servers') and
    /// the credentials it keeps itself, and closing its own connections.
    /// Everything else talks to mail servers, the keyring of account passwords, or works on
    /// mail the server owns (its full-text index, reading a server draft) or its paired devices
    /// (opening a pairing code, revoking a device, storing its account scope), and only the server
    /// runs it.
    pub const fn is_device_local(&self) -> bool {
        match self {
            Self::PersistState { .. }
            | Self::ScheduleTick { .. }
            | Self::InspectAttachment { .. }
            | Self::SaveAttachments { .. }
            | Self::CompactStore { .. }
            | Self::CheckForUpdates { .. }
            | Self::DownloadUpdate { .. }
            | Self::InstallUpdate { .. }
            | Self::ProbeServer { .. }
            | Self::PairWithServer { .. }
            | Self::StoreDeviceCredentials { .. }
            | Self::ForgetDeviceCredentials { .. }
            | Self::CloseConnections { .. }
            | Self::DisconnectServer { .. } => true,
            Self::StoreSecret { .. }
            | Self::DeleteSecret { .. }
            | Self::VerifyAccount { .. }
            | Self::ListMailboxes { .. }
            | Self::FetchEnvelopes { .. }
            | Self::ResyncFlags { .. }
            | Self::FetchBody { .. }
            | Self::SmtpSend { .. }
            | Self::SaveDraft { .. }
            | Self::DeleteDraft { .. }
            | Self::ManageFolder { .. }
            | Self::ReadSettingsBlob { .. }
            | Self::WriteSettingsBlob { .. }
            | Self::ReadDraft { .. }
            | Self::DiscoverServers { .. }
            | Self::SearchIndex { .. }
            | Self::FetchOlder { .. }
            | Self::WatchMailbox { .. }
            | Self::RunRemoteOp { .. }
            | Self::SearchMailbox { .. }
            | Self::OpenPairing { .. }
            | Self::RevokeDevice { .. }
            | Self::SetDeviceAccounts { .. }
            | Self::DropPreloads { .. }
            | Self::PromoteEnvelopes { .. } => false,
        }
    }

    /// Whether a device runs the effect itself for an account in direct mode (ADR 0017, Amendment
    /// 3), besides those that are always its own ([`Effect::is_device_local`]): the work on mail
    /// at the mail servers. Not the server's password entries, its settings blob, its index, its
    /// devices or a lookup of other servers.
    pub const fn runs_direct(&self) -> bool {
        match self {
            Self::ListMailboxes { .. }
            | Self::FetchEnvelopes { .. }
            | Self::ResyncFlags { .. }
            | Self::FetchBody { .. }
            | Self::SmtpSend { .. }
            | Self::SaveDraft { .. }
            | Self::DeleteDraft { .. }
            | Self::ManageFolder { .. }
            | Self::ReadDraft { .. }
            | Self::FetchOlder { .. }
            | Self::WatchMailbox { .. }
            | Self::RunRemoteOp { .. }
            | Self::SearchMailbox { .. }
            | Self::DropPreloads { .. }
            | Self::PromoteEnvelopes { .. } => true,
            Self::PersistState { .. }
            | Self::ScheduleTick { .. }
            | Self::InspectAttachment { .. }
            | Self::SaveAttachments { .. }
            | Self::CompactStore { .. }
            | Self::CheckForUpdates { .. }
            | Self::DownloadUpdate { .. }
            | Self::InstallUpdate { .. }
            | Self::ProbeServer { .. }
            | Self::PairWithServer { .. }
            | Self::StoreDeviceCredentials { .. }
            | Self::ForgetDeviceCredentials { .. }
            | Self::CloseConnections { .. }
            | Self::DisconnectServer { .. }
            | Self::StoreSecret { .. }
            | Self::DeleteSecret { .. }
            | Self::VerifyAccount { .. }
            | Self::ReadSettingsBlob { .. }
            | Self::WriteSettingsBlob { .. }
            | Self::DiscoverServers { .. }
            | Self::SearchIndex { .. }
            | Self::OpenPairing { .. }
            | Self::RevokeDevice { .. }
            | Self::SetDeviceAccounts { .. } => false,
        }
    }

    /// The account of an effect that [`Effect::runs_direct`], but of `ReadDraft`, which names only
    /// its draft; `None` for every other.
    pub const fn direct_account(&self) -> Option<AccountId> {
        match self {
            Self::ListMailboxes { account, .. }
            | Self::FetchEnvelopes { account, .. }
            | Self::ResyncFlags { account, .. }
            | Self::FetchBody { account, .. }
            | Self::SmtpSend { account, .. }
            | Self::SaveDraft { account, .. }
            | Self::DeleteDraft { account, .. }
            | Self::ManageFolder { account, .. }
            | Self::FetchOlder { account, .. }
            | Self::WatchMailbox { account, .. }
            | Self::RunRemoteOp { account, .. }
            | Self::SearchMailbox { account, .. }
            | Self::DropPreloads { account, .. }
            | Self::PromoteEnvelopes { account, .. } => Some(*account),
            _ => None,
        }
    }

    /// Makes the effect log in with the device's own keyring entry instead of the dail server's,
    /// which the mirrored account names. The entry holds the username too; the `login` here is
    /// the email address and is not used then ([`SecretRef::is_device`]).
    pub fn log_in_with(&mut self, entry: &SecretRef) {
        match self {
            Self::ListMailboxes { imap, .. }
            | Self::FetchEnvelopes { imap, .. }
            | Self::ResyncFlags { imap, .. }
            | Self::FetchBody { imap, .. }
            | Self::SaveDraft { imap, .. }
            | Self::DeleteDraft { imap, .. }
            | Self::ManageFolder { imap, .. }
            | Self::FetchOlder { imap, .. }
            | Self::WatchMailbox { imap, .. }
            | Self::RunRemoteOp { imap, .. }
            | Self::SearchMailbox { imap, .. } => imap.secret = entry.clone(),
            Self::SmtpSend {
                smtp, sent_copy, ..
            } => {
                smtp.secret = entry.clone();
                if let Some(copy) = sent_copy {
                    copy.imap.secret = entry.clone();
                }
            }
            _ => {}
        }
    }

    /// The event that reports this effect's failure, so that failures surface in state.
    pub fn failure_event(&self, error: String) -> Event {
        match self {
            Self::PersistState { .. } => Event::PersistFailed { error },
            Self::ProbeServer { .. }
            | Self::PairWithServer { .. }
            | Self::DisconnectServer { .. } => Event::LinkFailed {
                error,
                reason: crate::link::LinkFailure::Unreachable,
            },
            Self::StoreDeviceCredentials {
                account, attempt, ..
            } => Event::DeviceCredentialsFailed {
                account: *account,
                attempt: Some(*attempt),
                error,
            },
            Self::ForgetDeviceCredentials { account, .. } => Event::DeviceCredentialsFailed {
                account: *account,
                attempt: None,
                error,
            },
            Self::OpenPairing { .. }
            | Self::RevokeDevice { .. }
            | Self::SetDeviceAccounts { .. } => Event::ServeFailed { error },
            Self::CheckForUpdates { .. }
            | Self::DownloadUpdate { .. }
            | Self::InstallUpdate { .. } => Event::UpdateFailed { reason: error },
            // A timer cannot fail meaningfully; deliver the tick so scheduled work still runs.
            Self::ScheduleTick { at_ms } => Event::Tick { now_ms: *at_ms },
            // Never runs (the lane handles it when queued, a backend does nothing): a tick from
            // before every due time, which changes nothing.
            // Nor does closing connections.
            Self::DropPreloads { .. }
            | Self::PromoteEnvelopes { .. }
            | Self::CloseConnections { .. } => Event::Tick { now_ms: 0 },
            Self::StoreSecret { account, .. } | Self::DeleteSecret { account, .. } => {
                Event::SecretFailed {
                    account: *account,
                    error,
                }
            }
            Self::VerifyAccount { account, .. } => Event::AccountVerifyFailed {
                account: *account,
                error,
            },
            Self::ListMailboxes { account, .. } => Event::SyncFailed {
                account: *account,
                mailbox: None,
                error,
            },
            Self::FetchEnvelopes {
                account, mailbox, ..
            }
            | Self::ResyncFlags {
                account, mailbox, ..
            } => Event::SyncFailed {
                account: *account,
                mailbox: Some(*mailbox),
                error,
            },
            Self::FetchBody { message, .. } => Event::BodyFetchFailed {
                message: *message,
                error,
            },
            Self::RunRemoteOp { op, .. } => Event::RemoteOpFailed {
                op: *op,
                error,
                permanent: false,
            },
            Self::InspectAttachment { draft, path } => Event::AttachmentFailed {
                draft: *draft,
                path: path.clone(),
                error,
            },
            Self::ReadDraft { draft, message, .. } => Event::DraftReadFailed {
                draft: *draft,
                message: *message,
                error,
            },
            Self::CompactStore { .. } => Event::CompactFailed { error },
            Self::DiscoverServers { email, .. } => Event::DiscoveryFailed {
                email: email.clone(),
                error,
            },
            Self::SearchIndex { search, .. } => Event::IndexSearchFailed {
                search: search.clone(),
                error,
            },
            Self::FetchOlder {
                account, mailbox, ..
            } => Event::BackfillFailed {
                account: *account,
                mailbox: *mailbox,
                error,
            },
            Self::WatchMailbox {
                account, mailbox, ..
            } => Event::WatchFailed {
                account: *account,
                mailbox: *mailbox,
                error,
                unsupported: false,
            },
            Self::SaveAttachments { message, .. } => Event::AttachmentsSaveFailed {
                message: *message,
                files: Vec::new(),
                error,
            },
            Self::SmtpSend { draft, .. } => Event::SendFailed {
                draft: *draft,
                error,
            },
            Self::SaveDraft { draft, .. } => Event::DraftSaveFailed {
                draft: *draft,
                error,
            },
            Self::DeleteDraft { draft, account, .. } => Event::DraftDeleteFailed {
                account: *account,
                draft: *draft,
                error,
            },
            Self::ManageFolder {
                account, action, ..
            } => Event::FolderFailed {
                account: *account,
                action: action.clone(),
                error,
            },
            Self::ReadSettingsBlob { account, .. } => Event::SettingsFailed {
                account: *account,
                write: false,
                error,
            },
            Self::WriteSettingsBlob { account, .. } => Event::SettingsFailed {
                account: *account,
                write: true,
                error,
            },
            Self::SearchMailbox {
                account,
                mailbox,
                search,
                started_ms,
                mailboxes,
                ..
            } => Event::SearchFailed {
                account: *account,
                mailbox: *mailbox,
                search: search.clone(),
                started_ms: *started_ms,
                mailboxes: *mailboxes,
                error,
            },
        }
    }
}

/// Where `SmtpSend` stores the sent message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SentCopy {
    /// How to reach the IMAP server.
    pub imap: ImapLogin,
    /// IMAP path of the Sent mailbox.
    pub path: String,
}

/// A folder change on the server (`Effect::ManageFolder`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum FolderAction {
    /// `CREATE path`.
    Create {
        /// The new folder's full path.
        path: String,
    },
    /// `RENAME from to` (subfolders move with it).
    Rename {
        /// The current path.
        from: String,
        /// The new path.
        to: String,
    },
    /// `DELETE path`.
    Delete {
        /// The folder's path.
        path: String,
    },
}

/// A change to durable state. Variants grow with the entities that the store persists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "table", content = "value", rename_all = "snake_case")]
pub enum PersistDelta {
    /// The full settings record.
    Settings(Settings),
    /// One account, inserted or replaced.
    Account(Account),
    /// An account was removed.
    AccountRemoved(AccountId),
    /// A change to the local mail cache.
    Mail(MailDelta),
    /// The saved view preferences (`[view]` in `config.toml`, UX-1).
    View(ViewPrefs),
    /// The synced settings document as this device knows it, with its unpushed-changes flag
    /// (the `synced` table of `state.redb`, SET-4).
    Synced(crate::synced::LocalSettings),
    /// The dail server this device is paired with (`[remote]` in `config.toml`, ADR 0017): its
    /// host, port, pinned fingerprint and the keyring entry of the device token, written when
    /// pairing completes (`server_paired`); `None` when the link is removed
    /// (`disconnect_server`).
    Remote(Option<crate::link::ServerEndpoint>),
    /// The commands a mirror queued for its dail server and those the server refused on
    /// replay (`link.queued`, `link.rejected`; the `link` table of `state.redb`, SRV-5b),
    /// written whenever either changes.
    OfflineQueue(crate::link::OfflineQueue),
    /// What the device knows about itself as a device of its dail server: its role and which
    /// accounts it keeps credentials for, never a username or a password (`[remote]` in
    /// `config.toml`, ADR 0017 Amendment 3).
    LinkDevice(crate::link::LinkDevice),
    /// Raw message bodies (blob IDs) a mirror no longer carries: an account left it (its scope
    /// on the dail server changed, or the server removed the account; ADR 0017, Amendment 1).
    /// The store deletes them from its blobs; a snapshot store has nothing to do.
    BlobsDropped(Vec<String>),
}

/// Upserts and removals in the local mail cache. Removals are applied before upserts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MailDelta {
    /// Mailboxes inserted or replaced.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mailboxes: Vec<Mailbox>,
    /// Mailboxes removed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_mailboxes: Vec<MailboxId>,
    /// Envelopes inserted or replaced.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<Envelope>,
    /// Envelopes removed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_messages: Vec<MessageId>,
    /// Threads inserted or replaced.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub threads: Vec<Thread>,
    /// Threads removed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_threads: Vec<ThreadId>,
    /// Pending ops inserted or replaced.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ops: Vec<PendingOp>,
    /// Pending ops removed (done or discarded).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_ops: Vec<OpId>,
    /// Drafts inserted or replaced.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drafts: Vec<Draft>,
    /// Drafts removed (discarded or sent).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_drafts: Vec<DraftId>,
    /// Approval requests inserted or replaced.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approvals: Vec<ApprovalRequest>,
    /// Approval requests removed (decided, withdrawn or gone with their draft).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_approvals: Vec<ApprovalId>,
}

impl MailDelta {
    /// Whether the delta changes nothing.
    pub fn is_empty(&self) -> bool {
        self.mailboxes.is_empty()
            && self.removed_mailboxes.is_empty()
            && self.messages.is_empty()
            && self.removed_messages.is_empty()
            && self.threads.is_empty()
            && self.removed_threads.is_empty()
            && self.ops.is_empty()
            && self.removed_ops.is_empty()
            && self.drafts.is_empty()
            && self.removed_drafts.is_empty()
            && self.approvals.is_empty()
            && self.removed_approvals.is_empty()
    }

    /// Applies the delta to `state`.
    pub fn apply_to(&self, state: &mut AppState) {
        for id in &self.removed_mailboxes {
            state.mailboxes.shift_remove(id);
        }
        for id in &self.removed_messages {
            state.messages.shift_remove(id);
        }
        for id in &self.removed_threads {
            state.threads.shift_remove(id);
        }
        for id in &self.removed_ops {
            state.outbox.shift_remove(id);
        }
        for id in &self.removed_drafts {
            state.drafts.shift_remove(id);
        }
        for id in &self.removed_approvals {
            state.approvals.shift_remove(id);
        }
        for mailbox in &self.mailboxes {
            state.mailboxes.insert(mailbox.id, mailbox.clone());
        }
        for message in &self.messages {
            state.messages.insert(message.id, message.clone());
        }
        for thread in &self.threads {
            state.threads.insert(thread.id, thread.clone());
        }
        for op in &self.ops {
            state.outbox.insert(op.id, op.clone());
        }
        for draft in &self.drafts {
            state.drafts.insert(draft.id, draft.clone());
        }
        for approval in &self.approvals {
            state.approvals.insert(approval.id, approval.clone());
        }
    }
}

impl PersistDelta {
    /// Applies the delta to a persisted snapshot. Used by stores that keep whole snapshots.
    pub fn apply_to(&self, state: &mut AppState) {
        match self {
            Self::Settings(settings) => state.settings = settings.clone(),
            Self::Account(account) => {
                state.accounts.insert(account.id, account.clone());
            }
            Self::AccountRemoved(id) => {
                state.accounts.shift_remove(id);
            }
            Self::Mail(delta) => delta.apply_to(state),
            Self::View(prefs) => state.view.apply_prefs(prefs),
            Self::Synced(local) => local.apply_to(state),
            Self::Remote(Some(server)) => {
                state.link.get_or_insert_with(Default::default).server = Some(server.clone());
            }
            Self::Remote(None) => state.link = None,
            Self::OfflineQueue(queue) => queue.apply_to(state),
            Self::LinkDevice(device) => device.apply_to(state),
            Self::BlobsDropped(_) => {}
        }
    }
}
