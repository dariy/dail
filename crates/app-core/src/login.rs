//! Usernames in failure texts (ADR 0017, Amendment 3): a mail server may quote the username it
//! refused, and failure texts are part of the state a dail server sends to its devices. The
//! engine takes the usernames out of every event before it is applied.

use crate::event::Event;
use crate::state::AppState;

/// What stands for a username in a failure text.
const HIDDEN: &str = "<username>";

/// Replaces the username of every account that has one of its own ([`crate::Account::login`])
/// in the failure texts of `event`. The email address is no secret to a device and stays.
pub(crate) fn hide_logins(event: &mut Event, state: &AppState) {
    if state.accounts.values().all(|a| a.login.is_none()) {
        return;
    }
    let Some(text) = failure_text(event) else {
        return;
    };
    for login in state.accounts.values().filter_map(|a| a.login.as_deref()) {
        *text = hide_login(text, login);
    }
}

/// `text` with `login` (in any ASCII case) replaced by `<username>` where it stands as a word of
/// its own.
pub fn hide_login(text: &str, login: &str) -> String {
    let (lower, needle) = (text.to_ascii_lowercase(), login.to_ascii_lowercase());
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    if !needle.is_empty() {
        while let Some(at) = lower[from..].find(&needle).map(|at| from + at) {
            let end = at + needle.len();
            let inside = text[..at]
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric)
                || text[end..]
                    .chars()
                    .next()
                    .is_some_and(char::is_alphanumeric);
            out.push_str(&text[from..at]);
            out.push_str(if inside { &text[at..end] } else { HIDDEN });
            from = end;
        }
    }
    out.push_str(&text[from..]);
    out
}

/// The text of `event` that may quote a mail server's answer. Exhaustive: a new event is decided
/// here.
pub fn failure_text(event: &mut Event) -> Option<&mut String> {
    match event {
        Event::AccountVerifyFailed { error, .. }
        | Event::SecretFailed { error, .. }
        | Event::BodyFetchFailed { error, .. }
        | Event::RemoteOpFailed { error, .. }
        | Event::DraftSaveFailed { error, .. }
        | Event::SettingsFailed { error, .. }
        | Event::FolderFailed { error, .. }
        | Event::DraftDeleteFailed { error, .. }
        | Event::SendFailed { error, .. }
        | Event::BackfillFailed { error, .. }
        | Event::WatchFailed { error, .. }
        | Event::SyncFailed { error, .. }
        | Event::SearchFailed { error, .. }
        | Event::DeviceLoginRefused { error, .. }
        | Event::DeviceCredentialsFailed { error, .. } => Some(error),
        Event::DeviceCredentialsStored { error, .. } => error.as_mut(),
        Event::MessageSent {
            sent_copy_error, ..
        } => sent_copy_error.as_mut(),
        Event::Tick { .. }
        | Event::NetworkChanged { .. }
        | Event::CertificateOffered { .. }
        | Event::UpdateHostDetected { .. }
        | Event::UpdateChecked { .. }
        | Event::UpdateDownloaded { .. }
        | Event::UpdateInstalled { .. }
        | Event::UpdateFailed { .. }
        | Event::Persisted {}
        | Event::PersistFailed { .. }
        | Event::AccountVerified { .. }
        | Event::SecretStored { .. }
        | Event::SecretDeleted { .. }
        | Event::MailboxesListed { .. }
        | Event::EnvelopesFetched { .. }
        | Event::FlagsChanged { .. }
        | Event::BodyFetched { .. }
        | Event::RemoteOpSucceeded { .. }
        | Event::FolderManaged { .. }
        | Event::SettingsRead { .. }
        | Event::SettingsWritten { .. }
        | Event::KeywordsRefused { .. }
        | Event::AttachmentInspected { .. }
        | Event::AttachmentFailed { .. }
        | Event::DraftRead { .. }
        | Event::DraftReadFailed { .. }
        | Event::AttachmentsSaved { .. }
        | Event::AttachmentsSaveFailed { .. }
        | Event::MailboxWatched { .. }
        | Event::OlderFetched { .. }
        | Event::StoreCompacted { .. }
        | Event::CompactFailed { .. }
        | Event::IndexSearched { .. }
        | Event::IndexSearchFailed { .. }
        | Event::ServersDiscovered { .. }
        | Event::DiscoveryFailed { .. }
        | Event::Closing {}
        | Event::DraftSaved { .. }
        | Event::DraftDeleted { .. }
        | Event::SearchResults { .. }
        | Event::LinkChanged { .. }
        | Event::RemoteSynced { .. }
        | Event::DevicePaired { .. }
        | Event::DeviceSeen { .. }
        | Event::LinkIdentified { .. }
        | Event::LinkFailed { .. }
        | Event::DirectAvailable {}
        | Event::ReturnReady { .. }
        | Event::BodyMissing { .. }
        | Event::ServerPaired { .. }
        | Event::ServeFailed { .. }
        | Event::ServeListening { .. }
        | Event::ServerOffered { .. }
        | Event::QueuedDelivered { .. }
        | Event::QueuedRejected { .. }
        | Event::QueuedSent { .. }
        | Event::Requeued { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::hide_login;

    #[test]
    fn a_username_is_hidden_as_a_word_only() {
        for (text, want) in [
            ("LOGIN failed for u1042", "LOGIN failed for <username>"),
            ("[AUTH] U1042: no", "[AUTH] <username>: no"),
            ("u1042 and 'u1042'", "<username> and '<username>'"),
            ("u10421 and xu1042", "u10421 and xu1042"),
            ("é u1042 é", "é <username> é"),
            ("nothing here", "nothing here"),
        ] {
            assert_eq!(hide_login(text, "u1042"), want);
        }
        assert_eq!(hide_login("text", ""), "text");
    }
}
