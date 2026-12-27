//! FLOW-18: an account's connection for the user. Interactive effects that pass run on an IMAP
//! connection of their own, beside the shared one, so a step that runs never delays an open;
//! the connection is reused, closed after five idle minutes, and left alone where the server's
//! limit is too low or it refuses the login.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;
use std::time::Duration;

use app_core::{
    AccountId, BodyState, Command, Effect, EffectClass, Event, Origin, Secret, SecretRef,
    SettingKey,
};
use app_io::{ConfigStore, ProfileDirs, ProfileStore};
use app_sync::live::INTERACTIVE_IDLE;
use app_sync::{
    Backend, CounterSeeds, LiveBackend, SecretStore, Session, SystemClock, VirtualClock,
};

use crate::live::{TestSecrets, add, fetch, scratch, sent, verifier};
use crate::support::{FakeFolder, FakeImap};

/// Waits (real time) until `done` holds, at most 5 s.
async fn until(mut done: impl FnMut() -> bool) -> bool {
    for _ in 0..1000 {
        if done() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    done()
}

#[tokio::test]
async fn an_open_during_a_running_backfill_batch_is_answered_before_the_batch_ends() {
    let dir = scratch("user-connection-backfill");
    let dirs = ProfileDirs::at(&dir);
    let mut inbox = FakeFolder::new("INBOX", "\\HasNoChildren");
    for uid in 1..=60 {
        inbox = inbox.with(uid, "\\Seen", &format!("m{uid}@x"), &format!("Mail {uid}"));
    }
    let imap = FakeImap::new("app-password", vec![inbox]);
    imap.server.lock().unwrap().no_idle = true;
    let backend = LiveBackend::new(
        Arc::new(ProfileStore::open(&dirs).unwrap()),
        Arc::new(TestSecrets::default()),
        verifier(),
        Arc::new(imap.clone()),
    );
    let session = Session::open(
        Arc::new(backend),
        Arc::new(SystemClock),
        Arc::new(CounterSeeds::starting_at(1)),
    )
    .await
    .unwrap();
    let submit = async |cmd| session.submit(cmd, Origin::Gui).await.unwrap().unwrap();
    submit(Command::SetSetting {
        key: SettingKey::InitialWindow,
        value: serde_json::json!(5),
    })
    .await;
    let receipt = submit(add("app-password")).await;
    let account: AccountId = serde_json::from_value(receipt.data["id"].clone()).unwrap();
    session.flush().await.unwrap();
    session
        .ingest(Event::MailboxesListed {
            account,
            mailboxes: vec![app_core::RemoteMailbox {
                path: "INBOX".into(),
                delimiter: Some("/".into()),
                special_use: None,
                selectable: true,
            }],
        })
        .await
        .unwrap();
    session.flush().await.unwrap();
    let state = session.state();
    assert_eq!(state.messages.len(), 5, "the initial window");
    let inbox = state.mailboxes.values().next().unwrap().id;
    let newest = state.messages.values().find(|m| m.uid == 60).unwrap();
    let (message, thread) = (newest.id, newest.thread);

    // History backfill: the server holds the batch's FETCH (by sequence number) until released.
    let (reached, release) = imap.hold(|line| line.starts_with("FETCH ") && !line.contains(":*"));
    submit(Command::SetSyncWindow {
        mailbox: inbox,
        window: Some(0),
    })
    .await;
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the backfill batch reaches the server");

    // The open's body arrives while the batch still runs.
    submit(Command::OpenThread { id: thread }).await;
    let fetched = until(|| {
        matches!(
            session.state().messages[&message].body,
            BodyState::Fetched { .. }
        )
    })
    .await;
    assert!(fetched, "the open waited for the backfill batch");
    let state = session.state();
    assert_eq!(state.messages.len(), 5, "the batch has not ended");
    assert!(state.status.backfilling.contains(&inbox));
    // The shared connection, the IDLE watch (refused: no IDLE) and the one for the user.
    assert_eq!(imap.connects(), 3);

    release.notify_one();
    session.flush().await.unwrap();
    // The batch ends after the open, and the next one fetches the rest.
    assert_eq!(session.state().messages.len(), 60);
    session.shutdown().await.unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn through_the_lane_a_refused_connection_for_the_user_fetches_the_body_once_on_the_shared_one()
 {
    let dir = scratch("user-connection-refused-lane");
    let dirs = ProfileDirs::at(&dir);
    let inbox = FakeFolder::new("INBOX", "\\HasNoChildren")
        .with(1, "\\Seen", "a@x", "A")
        .with(2, "\\Seen", "b@x", "B");
    let imap = FakeImap::new("app-password", vec![inbox]);
    {
        let mut server = imap.server.lock().unwrap();
        server.no_idle = true;
        // Only the shared connection: the watch's and the user's logins are refused.
        server.max_open = Some(1);
    }
    let backend = LiveBackend::new(
        Arc::new(ProfileStore::open(&dirs).unwrap()),
        Arc::new(TestSecrets::default()),
        verifier(),
        Arc::new(imap.clone()),
    );
    let session = Session::open(
        Arc::new(backend),
        Arc::new(SystemClock),
        Arc::new(CounterSeeds::starting_at(1)),
    )
    .await
    .unwrap();
    let receipt = session
        .submit(add("app-password"), Origin::Gui)
        .await
        .unwrap()
        .unwrap();
    let account: AccountId = serde_json::from_value(receipt.data["id"].clone()).unwrap();
    session.flush().await.unwrap();
    session
        .ingest(Event::MailboxesListed {
            account,
            mailboxes: vec![app_core::RemoteMailbox {
                path: "INBOX".into(),
                delimiter: Some("/".into()),
                special_use: None,
                selectable: true,
            }],
        })
        .await
        .unwrap();
    session.flush().await.unwrap();
    let newest = session
        .state()
        .messages
        .values()
        .find(|m| m.uid == 2)
        .cloned()
        .unwrap();
    // The IDLE watch's login is refused first (`flush` does not wait for watches): wait for it,
    // so that the logins after `from` are the user connection's only.
    let refused = until(|| {
        matches!(
            session.state().status.sync[&account].watch,
            app_core::WatchState::Retrying { .. }
        )
    })
    .await;
    assert!(refused, "{:?}", session.state().status.sync[&account].watch);
    let from = imap.log().len();
    session
        .submit(Command::OpenThread { id: newest.thread }, Origin::Gui)
        .await
        .unwrap()
        .unwrap();
    // The declined fetch goes back to the lane and runs on the shared connection; it reports
    // once, so `flush` returns.
    tokio::time::timeout(Duration::from_secs(10), session.flush())
        .await
        .expect("flush returns")
        .unwrap();
    assert!(matches!(
        session.state().messages[&newest.id].body,
        BodyState::Fetched { .. }
    ));
    let log = imap.log();
    let is_body = |line: &String| line.starts_with("UID FETCH 2 ") && line.contains("BODY.PEEK[]");
    let bodies = log[from..].iter().filter(|line| is_body(line)).count();
    assert_eq!(bodies, 1, "{log:?}");
    // The user connection's login was tried (and refused) before the body ran on the shared one.
    assert_eq!(sent(&log, from, "LOGIN"), 1, "{log:?}");
    let login = log[from..]
        .iter()
        .position(|line| line.starts_with("LOGIN"))
        .unwrap();
    let body = log[from..].iter().position(is_body).unwrap();
    assert!(login < body, "{log:?}");
    session.shutdown().await.unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

/// A backend on a virtual clock whose keyring holds the password of account 1 (Gmail, whose
/// documented limit of 15 leaves room for the connection for the user).
fn backend(dir: &std::path::Path, imap: &FakeImap) -> LiveBackend {
    let secrets = TestSecrets::default();
    let account = AccountId::from_uuid(uuid::Uuid::from_u128(1));
    secrets
        .set(
            &SecretRef::for_account(account),
            &Secret::new("app-password"),
        )
        .unwrap();
    LiveBackend::new(
        Arc::new(ConfigStore::open(dir.join("config.toml")).unwrap()),
        Arc::new(secrets),
        verifier(),
        Arc::new(imap.clone()),
    )
    .with_clock(Arc::new(VirtualClock::starting_at(1_700_000_000_000)))
}

fn opened() -> Effect {
    let mut effect = fetch("INBOX", None, None, 10);
    effect.raise_class(EffectClass::Interactive);
    effect
}

fn inbox() -> Vec<FakeFolder> {
    vec![FakeFolder::new("INBOX", "\\HasNoChildren").with(1, "\\Seen", "a@x", "A")]
}

async fn beside(backend: &LiveBackend, effect: Effect) -> Vec<Event> {
    backend
        .execute_beside(effect)
        .await
        .unwrap_or_else(|effect| panic!("declined {}", effect.name()))
        .unwrap()
}

/// Lets the runtime run what is due (the idle close and its LOGOUT) under paused time.
async fn settle() {
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

#[tokio::test(start_paused = true)]
async fn the_connection_for_the_user_is_reused_closed_after_five_idle_minutes_and_reopened() {
    let dir = scratch("user-connection-idle");
    let imap = FakeImap::new("app-password", inbox());
    let backend = backend(&dir, &imap);
    let fetched = |events: &[Event]| matches!(events, [Event::EnvelopesFetched { .. }]);
    assert!(backend.runs_beside(&opened()));

    // Opened on first use, beside the shared one.
    assert!(fetched(&beside(&backend, opened()).await));
    assert_eq!(imap.connects(), 1);
    assert!(fetched(&backend.execute(opened()).await.unwrap()));
    assert_eq!(imap.connects(), 2, "the shared connection is another one");

    // Reused within the window, which starts again with each use.
    tokio::time::advance(INTERACTIVE_IDLE - Duration::from_secs(60)).await;
    assert!(fetched(&beside(&backend, opened()).await));
    assert_eq!(imap.connects(), 2);
    tokio::time::advance(INTERACTIVE_IDLE - Duration::from_secs(60)).await;
    settle().await;
    assert_eq!(sent(&imap.log(), 0, "LOGOUT"), 0, "{:?}", imap.log());

    // Five minutes without use: logged out.
    tokio::time::advance(Duration::from_secs(61)).await;
    settle().await;
    assert_eq!(sent(&imap.log(), 0, "LOGOUT"), 1, "{:?}", imap.log());
    assert_eq!(sent(&imap.log(), 0, "LOGIN"), 2);

    // The next use opens it again; the shared one is still the same.
    assert!(fetched(&beside(&backend, opened()).await));
    assert_eq!(imap.connects(), 3);
    assert!(fetched(&backend.execute(opened()).await.unwrap()));
    assert_eq!(imap.connects(), 3);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_known_limit_below_three_keeps_interactive_effects_on_the_shared_connection() {
    let dir = scratch("user-connection-limit");
    let imap = FakeImap::new("app-password", inbox());
    assert!(
        backend(&dir, &imap).runs_beside(&opened()),
        "Gmail allows 15"
    );
    let backend = backend(&dir, &imap).with_connection_limit(2);
    assert!(!backend.runs_beside(&opened()));
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_refused_connection_for_the_user_falls_back_to_the_shared_one_for_five_minutes() {
    let dir = scratch("user-connection-refused");
    let imap = FakeImap::new("app-password", inbox());
    imap.server.lock().unwrap().max_open = Some(1);
    let backend = backend(&dir, &imap);
    // The shared connection takes the server's only one.
    backend.execute(opened()).await.unwrap();
    let declined = backend.execute_beside(opened()).await;
    assert!(matches!(declined, Err(effect) if *effect == opened()));
    assert!(!backend.runs_beside(&opened()), "not asked again at once");
    // The effect runs on the shared connection instead.
    let events = backend.execute(opened()).await.unwrap();
    assert!(matches!(&events[..], [Event::EnvelopesFetched { .. }]));
    tokio::time::advance(INTERACTIVE_IDLE - Duration::from_secs(1)).await;
    assert!(!backend.runs_beside(&opened()));
    tokio::time::advance(Duration::from_secs(1)).await;
    assert!(
        backend.runs_beside(&opened()),
        "asked again after the idle window"
    );
    std::fs::remove_dir_all(dir).unwrap();
}
