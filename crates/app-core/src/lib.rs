//! dail core: the pure, deterministic state machine.
//!
//! `app-core` never touches the network, disk, clocks or RNG. It *describes* side effects
//! ([`Effect`]) and *ingests* their results ([`Event`]). See `ARCHITECTURE.md §4`.

pub mod account;
pub mod approval;
pub mod command;
pub mod ctx;
pub mod date;
pub mod diff;
pub mod document;
pub mod draft;
pub mod engine;
pub mod error;
pub mod event;
pub mod fold;
pub mod history;
pub mod ids;
pub mod link;
pub mod listing;
mod login;
pub mod mailbox;
pub mod message;
pub mod ops;
pub mod receipt;
pub mod registry;
pub mod replay;
pub mod rules;
pub mod scoping;
pub mod search;
pub mod shared;
pub mod state;
pub mod synced;
pub mod threading;
pub mod update;

pub use account::{
    Account, AccountStatus, Endpoint, Identity, ImapLogin, PresetProfile, ProviderPreset, Secret,
    SecretRef, Security, ServerDefault, SmtpLogin, TrustedCert,
};
pub use approval::ApprovalRequest;
pub use command::{Command, CommandKind, SettingKey, ThemeMode};
pub use ctx::{Ctx, Origin};
pub use diff::{MapDiff, StateDiff};
pub use draft::{
    AttachmentRef, AttachmentState, Draft, OutgoingMessage, Quote, QuoteSource, QuoteStyle,
};
pub use engine::{Change, Diff, Engine, PREFETCH_MAX_BYTES, Preview};
pub use error::CoreError;
pub use event::{Effect, EffectClass, Event, FolderAction, MailDelta, PersistDelta, SentCopy};
pub use history::{History, HistoryEntry};
pub use ids::{
    AccountId, ApprovalId, DeviceId, DraftId, IdGen, MailboxId, MessageId, OpId, RequestId, RuleId,
    ThreadId,
};
pub use link::{
    AccountScope, ConfirmedServers, CredentialRow, CredentialTest, Device, DeviceCredentials,
    DeviceRole, DirectAccount, LinkDevice, LinkFailure, LinkState, LinkStatus, OfflinePolicy,
    OfflineQueue, OfflineRejection, PAIRING_CODE_LEN, PAIRING_TTL_MS, Placement, QueuedCommand,
    QueuedWork, RETURN_STEP_MS, ReturnStep, Returning, ServeInfo, ServerEndpoint,
};
pub use listing::ThreadSummary;
pub use login::{failure_text, hide_login};
pub use mailbox::{FolderKey, Mailbox, MailboxRole, RemoteMailbox};
pub use message::{
    Addr, BodyState, Envelope, Flags, RemoteEnvelope, SNIPPET_CHARS, Thread, UidFlags, UidRange,
    snippet,
};
pub use ops::{CopyRef, FlagKind, OpState, PendingOp, RemoteOp, RemoteStep};
pub use receipt::{CommandReceipt, EntityRef, Outcome};
pub use registry::{AgentAccess, Category, CommandName, CommandSpec};
pub use replay::{ReplayInput, ReplayRecord, ReplayStep, StepResult};
pub use rules::{Placement as RulePlacement, RulePlan, Scope};
pub use scoping::{AccountReach, carries_blob, device_scope, scope_state};
pub use search::{Query, SearchOrder};
pub use shared::SharedMap;
pub use state::{
    AppState, AttachmentSave, BodyFormat, CertOffer, Compaction, DiscoveredServers, Discovery,
    FocusTarget, IndexSearch, KeyPreset, ListFilter, Pane, QuarantinedRow, Revision, SaveState,
    ServerSearch, Settings, SettingsSection, StatusState, SyncIssue, SyncStatus, ViewPrefs,
    ViewState, WatchState,
};
pub use synced::{
    Condition, LocalSettings, Rule, RuleAction, RuleEntry, SETTINGS_MAX_BYTES, SETTINGS_SCHEMA,
    SettingsCopy, SettingsError, Stamped, SyncedSettings, SyncedState, SyncedTheme,
    settings_folder,
};
pub use update::{
    InstallKind, UpdateArtifact, UpdateChecks, UpdateHost, UpdateManifest, UpdatePolicy,
    UpdateRelease, UpdateState, UpdateStatus,
};
