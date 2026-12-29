//! Shared helpers: a synced state of the `basic` fixture.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used)]

use app_core::{AppState, MailboxId, MailboxRole, ThreadId, listing};
use app_testkit::Fixture;

/// A fixed "now": 2023-11-15 08:00 UTC, the day after the fixture's mail.
pub const NOW: i64 = 1_700_035_200_000;

/// alice@example.com's account, added and synced.
pub fn synced_state() -> AppState {
    app_testkit::synced_state(Fixture::builtin("basic").unwrap()).unwrap()
}

/// The inbox and its threads, newest first.
pub fn inbox_of(state: &AppState) -> (MailboxId, Vec<ThreadId>) {
    let inbox = state
        .mailboxes
        .values()
        .find(|m| m.role == Some(MailboxRole::Inbox))
        .unwrap()
        .id;
    let threads = listing::threads_in(state, inbox)
        .iter()
        .map(|t| t.id)
        .collect();
    (inbox, threads)
}

/// `state` as a paired device of a dail server that keeps a password for its first account.
pub(crate) fn keeps_credentials(mut state: app_core::AppState) -> app_core::AppState {
    let account = state.accounts.values().next().unwrap();
    let token = app_core::SecretRef::for_server(
        app_core::IdGen::new(70)
            .next_id::<app_core::RequestId>()
            .as_uuid(),
    );
    let kept = app_core::DeviceCredentials {
        secret: app_core::SecretRef::for_device(&token, account.id),
        confirmed: Some(app_core::ConfirmedServers::of(account)),
        verified_ms: Some(1),
        testing: None,
        refused: false,
        stale: false,
        error: None,
    };
    state.link = Some(app_core::LinkState {
        status: app_core::LinkStatus::Online,
        server: Some(app_core::ServerEndpoint {
            host: "home.example".into(),
            port: 7443,
            fingerprint: Some("ab".repeat(32)),
            token: Some(token),
            ..app_core::ServerEndpoint::default()
        }),
        role: Some(app_core::DeviceRole::User),
        direct_ready: true,
        dialed: true,
        credentials: [(account.id, kept)].into_iter().collect(),
        ..app_core::LinkState::default()
    });
    state
}
