//! The wire form of a command from a client to the process that runs it (ADR 0017, Amendment 1,
//! "Secrets on the wire"; SRV-14): `submit` and `preview` on the profile socket
//! ([`crate::ipc::IpcClient`]) and from a device to its dail server
//! ([`crate::remote::RemoteClient`], the replay of the offline queue included).
//!
//! Secrets travel **one way only**: from a client to the server (or to the owner of a profile
//! socket), which hands them to its keyring and uses them only for its own connections to mail
//! servers. Everything else, and so everything a server sends to a client (receipts, `state`,
//! `watch` diffs, approvals, errors, the offline queue), uses a command's `Serialize` form, which
//! keeps every [`Secret`] as `<redacted>`.

use app_core::{Command, Secret};
use serde_json::Value;

use crate::error::SyncError;

/// The [`Secret`] fields of `cmd` that hold a value, by their name in `args`.
///
/// An exhaustive match with no `_ =>` arm: a new command does not compile until it says here
/// which of its fields are secrets.
pub(crate) fn secrets(cmd: &Command) -> Vec<(&'static str, &Secret)> {
    match cmd {
        Command::AddAccount {
            password, login, ..
        } => {
            let password = password.iter().map(|secret| ("password", secret));
            password
                .chain(login.iter().map(|secret| ("login", secret)))
                .collect()
        }
        Command::UpdateAccount { login, .. } => {
            login.iter().map(|secret| ("login", secret)).collect()
        }
        Command::SetPassword { password, .. } => vec![("password", password)],
        Command::TrustServer { code, .. } => vec![("code", code)],
        Command::SetDeviceCredentials {
            login, password, ..
        } => login
            .iter()
            .map(|secret| ("login", secret))
            .chain([("password", password)])
            .collect(),
        Command::GetSettings { .. }
        | Command::SetKeybinding { .. }
        | Command::SetKeyPreset { .. }
        | Command::SetTheme { .. }
        | Command::SetSetting { .. }
        | Command::Undo { .. }
        | Command::Redo { .. }
        | Command::OpenPalette { .. }
        | Command::ClosePalette { .. }
        | Command::DiscoverServers { .. }
        | Command::TestAccount { .. }
        | Command::SetIdentity { .. }
        | Command::RemoveIdentity { .. }
        | Command::TrustCertificate { .. }
        | Command::ForgetCertificate { .. }
        | Command::SetMailboxIdentity { .. }
        | Command::CreateFolder { .. }
        | Command::RenameFolder { .. }
        | Command::DeleteFolder { .. }
        | Command::EmptyTrash { .. }
        | Command::EmptyJunk { .. }
        | Command::SetDraftFrom { .. }
        | Command::RemoveAccount { .. }
        | Command::SyncNow { .. }
        | Command::PullSettings { .. }
        | Command::PushSettings { .. }
        | Command::SetSettingsAccount { .. }
        | Command::ListRules { .. }
        | Command::SaveRule { .. }
        | Command::DeleteRule { .. }
        | Command::EnableRule { .. }
        | Command::ApplyRules { .. }
        | Command::ListMailboxes { .. }
        | Command::ListThreads { .. }
        | Command::SetSyncWindow { .. }
        | Command::OpenUnifiedInbox { .. }
        | Command::OpenMailbox { .. }
        | Command::SelectThreads { .. }
        | Command::CheckThreads { .. }
        | Command::UncheckThreads { .. }
        | Command::OpenThread { .. }
        | Command::CloseThread { .. }
        | Command::ExpandMessages { .. }
        | Command::CollapseMessages { .. }
        | Command::ShowBodyAs { .. }
        | Command::GetThread { .. }
        | Command::GetMessage { .. }
        | Command::ShowImagesFrom { .. }
        | Command::HideImagesFrom { .. }
        | Command::PinMailbox { .. }
        | Command::UnpinMailbox { .. }
        | Command::HideMailbox { .. }
        | Command::ShowMailbox { .. }
        | Command::SaveAttachments { .. }
        | Command::MarkRead { .. }
        | Command::MarkMailboxRead { .. }
        | Command::MarkUnread { .. }
        | Command::Star { .. }
        | Command::Unstar { .. }
        | Command::PinThreads { .. }
        | Command::UnpinThreads { .. }
        | Command::ArchiveThreads { .. }
        | Command::TrashThreads { .. }
        | Command::MarkJunk { .. }
        | Command::MarkNotJunk { .. }
        | Command::MoveThreads { .. }
        | Command::ListPendingOps { .. }
        | Command::RetryPendingOps { .. }
        | Command::DiscardPendingOp { .. }
        | Command::CreateDraft { .. }
        | Command::Reply { .. }
        | Command::ReplyAll { .. }
        | Command::Forward { .. }
        | Command::UpdateDraft { .. }
        | Command::DiscardDraft { .. }
        | Command::EditDraft { .. }
        | Command::AttachFile { .. }
        | Command::RemoveAttachment { .. }
        | Command::SendDraft { .. }
        | Command::CancelSend { .. }
        | Command::RestoreDraft { .. }
        | Command::ListContacts { .. }
        | Command::Search { .. }
        | Command::SetSearch { .. }
        | Command::ClearSearch { .. }
        | Command::OpenComposer { .. }
        | Command::CloseComposer { .. }
        | Command::OpenSettings { .. }
        | Command::CloseSettings { .. }
        | Command::FocusPane { .. }
        | Command::SetListFilter { .. }
        | Command::FocusMailbox { .. }
        | Command::ClearFocus { .. }
        | Command::CollapseFolders { .. }
        | Command::ExpandFolders { .. }
        | Command::ToggleSidebar { .. }
        | Command::CompactStore { .. }
        | Command::GetView { .. }
        | Command::CheckForUpdates { .. }
        | Command::DownloadUpdate { .. }
        | Command::InstallUpdate { .. }
        | Command::SkipUpdateVersion { .. }
        | Command::SetUpdatePolicy { .. }
        | Command::ListApprovals { .. }
        | Command::ApproveRequest { .. }
        | Command::RejectRequest { .. }
        | Command::ListDevices { .. }
        | Command::StartPairing { .. }
        | Command::RevokeDevice { .. }
        | Command::SetDeviceAccounts { .. }
        | Command::ConnectServer { .. }
        | Command::DisconnectServer { .. }
        | Command::ForgetDeviceCredentials { .. }
        | Command::RetryOffline { .. }
        | Command::DismissOfflineRejection { .. } => Vec::new(),
    }
}

/// The wire form of `cmd`: its `Serialize` form (`{cmd, args}`) with the value of each of its
/// [`secrets`] in place of `<redacted>`. Only a client sends it; never log it, never answer with
/// it.
pub(crate) fn wire_command(cmd: &Command) -> Result<Value, SyncError> {
    let mut value =
        serde_json::to_value(cmd).map_err(|err| SyncError::Ipc(format!("bad command: {err}")))?;
    let secrets = secrets(cmd);
    if secrets.is_empty() {
        return Ok(value);
    }
    let args = value
        .get_mut("args")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| SyncError::Ipc(format!("bad command: `{}` has no args", cmd.name())))?;
    for (field, secret) in secrets {
        args.insert(field.to_owned(), Value::String(secret.expose().to_owned()));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use app_core::{CommandName, OfflinePolicy, Placement};
    use serde_json::json;

    use super::*;

    /// Whether `schema` or a schema inside it is `writeOnly` (what a [`Secret`] is).
    fn write_only(schema: &Value) -> bool {
        match schema {
            Value::Object(map) => {
                map.get("writeOnly") == Some(&Value::Bool(true)) || map.values().any(write_only)
            }
            Value::Array(items) => items.iter().any(write_only),
            _ => false,
        }
    }

    /// The `args` fields of `name` that the command schema marks `writeOnly`: its secrets.
    fn secret_fields(name: CommandName) -> BTreeSet<String> {
        let schema = name.args_schema();
        schema["properties"]
            .as_object()
            .map(|properties| {
                properties
                    .iter()
                    .filter(|(_, schema)| write_only(schema))
                    .map(|(field, _)| field.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The example of `name` with an obviously fake value in each secret field.
    fn with_secrets(name: CommandName) -> Command {
        let mut value = serde_json::to_value(name.example()).unwrap();
        for field in secret_fields(name) {
            value["args"][&field] = json!(format!("fake-{field}-not-real"));
        }
        Command::from_value(value).unwrap()
    }

    #[test]
    fn every_secret_of_every_command_travels_and_nothing_else_changes() {
        let mut holders = BTreeSet::new();
        for &name in CommandName::ALL {
            let fields = secret_fields(name);
            let cmd = with_secrets(name);
            let wire = wire_command(&cmd).unwrap();
            let listed: BTreeSet<String> = secrets(&cmd)
                .into_iter()
                .map(|(field, _)| field.to_owned())
                .collect();
            assert_eq!(
                listed,
                fields,
                "{}: secrets() and the schema disagree",
                name.as_str()
            );
            assert_eq!(
                Command::from_value(wire.clone()).unwrap(),
                cmd,
                "{}",
                name.as_str()
            );
            let mut redacted = serde_json::to_value(&cmd).unwrap();
            for field in &fields {
                assert_eq!(wire["args"][field], json!(format!("fake-{field}-not-real")));
                assert_eq!(redacted["args"][field], json!(Secret::REDACTED));
                redacted["args"][field] = wire["args"][field].clone();
                holders.insert(name.as_str());
            }
            assert_eq!(wire, redacted, "{}: only the secrets differ", name.as_str());
        }
        assert_eq!(
            holders,
            BTreeSet::from([
                "add_account",
                "set_device_credentials",
                "set_password",
                "trust_server",
                "update_account"
            ])
        );
    }

    #[test]
    fn an_add_account_without_a_password_sends_none() {
        let cmd = CommandName::AddAccount.example();
        assert!(secrets(&cmd).is_empty());
        let wire = wire_command(&cmd).unwrap();
        assert!(wire["args"].get("password").is_none(), "{wire}");
    }

    /// The offline queue (`link.queued`) is stored in its `Serialize` form: a command with a
    /// secret that runs on the server and could wait in it would reach the server redacted.
    #[test]
    fn a_command_with_a_secret_never_waits_in_the_offline_queue() {
        for &name in CommandName::ALL {
            if secret_fields(name).is_empty() {
                continue;
            }
            assert!(
                name.placement() == Placement::Client
                    || name.offline_policy() == OfflinePolicy::Refuse,
                "{} holds a secret and could be queued offline",
                name.as_str()
            );
        }
    }
}
