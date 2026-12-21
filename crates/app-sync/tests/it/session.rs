//! Session and executor tests against a recording in-test backend (no network).

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_core::{AppState, Command, CoreError, Effect, Event, Origin, PersistDelta, SettingKey};
use app_sync::executor::run_effect;
use app_sync::{Backend, BoxFuture, Clock, CounterSeeds, Session, SyncError, VirtualClock};
use serde_json::json;

#[derive(Default)]
struct RecordingBackend {
    initial: Option<AppState>,
    fail_with: Option<String>,
    panics: bool,
    executed: Mutex<Vec<Effect>>,
}

impl RecordingBackend {
    fn executed(&self) -> Vec<Effect> {
        self.executed.lock().unwrap().clone()
    }
}

impl Backend for RecordingBackend {
    fn name(&self) -> &'static str {
        "recording"
    }

    fn load_state(&self) -> BoxFuture<'_, Result<Option<AppState>, SyncError>> {
        Box::pin(async move { Ok(self.initial.clone()) })
    }

    fn execute(&self, effect: Effect) -> BoxFuture<'_, Result<Vec<Event>, SyncError>> {
        Box::pin(async move {
            // Make ordering bugs visible: later effects would overtake earlier ones.
            tokio::time::sleep(Duration::from_millis(10)).await;
            let name = effect.name();
            self.executed.lock().unwrap().push(effect);
            assert!(!self.panics, "backend bug");
            match &self.fail_with {
                Some(reason) => Err(SyncError::Effect {
                    effect: name,
                    reason: reason.clone(),
                }),
                None => Ok(vec![Event::Persisted {}]),
            }
        })
    }
}

async fn open(backend: Arc<RecordingBackend>) -> Session {
    Session::open(
        backend,
        Arc::new(VirtualClock::starting_at(1_700_000_000_000)),
        Arc::new(CounterSeeds::starting_at(1)),
    )
    .await
    .unwrap()
}

fn set(key: SettingKey, value: u64) -> Command {
    Command::SetSetting {
        key,
        value: json!(value),
    }
}

#[tokio::test(start_paused = true)]
async fn submit_dispatches_and_runs_effects_in_order() {
    let backend = Arc::new(RecordingBackend::default());
    let session = open(Arc::clone(&backend)).await;
    let receipt = session
        .submit(set(SettingKey::PollSecs, 300), Origin::Cli)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(receipt.name, "set_setting");
    session
        .submit(Command::Undo {}, Origin::Cli)
        .await
        .unwrap()
        .unwrap();
    session.flush().await.unwrap();

    let persisted: Vec<Option<u64>> = backend
        .executed()
        .into_iter()
        .map(|effect| match effect {
            Effect::PersistState {
                delta: PersistDelta::Settings(settings),
            } => Some(settings.poll_secs),
            _ => None,
        })
        .collect();
    assert_eq!(
        persisted,
        vec![Some(300), Some(120)],
        "store writes must keep order"
    );
    assert_eq!(session.state().settings.poll_secs, 120);
    session.shutdown().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn rejected_command_returns_core_error() {
    let session = open(Arc::new(RecordingBackend::default())).await;
    let result = session.submit(Command::Undo {}, Origin::Mcp).await.unwrap();
    assert_eq!(result, Err(CoreError::NothingToUndo));
}

#[tokio::test(start_paused = true)]
async fn failed_effect_surfaces_in_state() {
    let backend = Arc::new(RecordingBackend {
        fail_with: Some("disk full".into()),
        ..RecordingBackend::default()
    });
    let session = open(backend).await;
    let changes = session.subscribe();
    session
        .submit(set(SettingKey::PollSecs, 60), Origin::Gui)
        .await
        .unwrap()
        .unwrap();
    session.flush().await.unwrap();
    let error = session.state().status.persist_error.clone().unwrap();
    assert!(error.contains("disk full"), "{error}");
    assert!(changes.has_changed().unwrap());
}

/// STORE-4: a panicking effect becomes its failure event, and its lane's worker keeps running.
#[tokio::test(start_paused = true)]
async fn panicking_effect_fails_and_the_worker_survives() {
    let backend = Arc::new(RecordingBackend {
        panics: true,
        ..RecordingBackend::default()
    });
    let session = open(Arc::clone(&backend)).await;
    for value in [60, 90] {
        session
            .submit(set(SettingKey::PollSecs, value), Origin::Gui)
            .await
            .unwrap()
            .unwrap();
        session.flush().await.unwrap();
    }
    let error = session.state().status.persist_error.clone().unwrap();
    assert!(error.contains(app_sync::executor::PANICKED), "{error}");
    assert!(
        !error.contains("backend bug"),
        "the panic text stays in the log: {error}"
    );
    assert_eq!(backend.executed().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn open_loads_persisted_state() {
    let mut initial = AppState::default();
    initial.settings.poll_secs = 999;
    let backend = Arc::new(RecordingBackend {
        initial: Some(initial),
        ..RecordingBackend::default()
    });
    let session = open(backend).await;
    assert_eq!(session.state().settings.poll_secs, 999);
}

#[tokio::test(start_paused = true)]
async fn shutdown_waits_for_in_flight_effects() {
    let backend = Arc::new(RecordingBackend::default());
    let session = open(Arc::clone(&backend)).await;
    session
        .submit(set(SettingKey::InitialWindow, 50), Origin::Batch)
        .await
        .unwrap()
        .unwrap();
    session.shutdown().await.unwrap();
    assert_eq!(backend.executed().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn schedule_tick_fires_on_the_virtual_clock() {
    let backend = RecordingBackend::default();
    let clock = VirtualClock::starting_at(1_000);
    let at_ms = 11_000;
    let events = run_effect(&backend, &clock, Effect::ScheduleTick { at_ms }).await;
    assert_eq!(events, vec![Event::Tick { now_ms: at_ms }]);
    assert_eq!(clock.now_ms(), at_ms);
    assert!(
        backend.executed().is_empty(),
        "timers never reach the backend"
    );
}

#[tokio::test(start_paused = true)]
async fn ingested_events_change_state() {
    let session = open(Arc::new(RecordingBackend::default())).await;
    session
        .ingest(Event::PersistFailed {
            error: "boom".into(),
        })
        .await
        .unwrap();
    session.flush().await.unwrap();
    assert_eq!(
        session.state().status.persist_error.as_deref(),
        Some("boom")
    );
}

/// Verifies accounts; the one whose login is `slow@example.org` hangs until released.
#[derive(Default)]
struct GatedBackend {
    release: tokio::sync::Notify,
}

impl Backend for GatedBackend {
    fn name(&self) -> &'static str {
        "gated"
    }

    fn load_state(&self) -> BoxFuture<'_, Result<Option<AppState>, SyncError>> {
        Box::pin(async { Ok(None) })
    }

    fn execute(&self, effect: Effect) -> BoxFuture<'_, Result<Vec<Event>, SyncError>> {
        Box::pin(async move {
            match effect {
                Effect::VerifyAccount { account, login, .. } => {
                    if login == "slow@example.org" {
                        self.release.notified().await;
                    }
                    Ok(vec![Event::AccountVerified { account }])
                }
                _ => Ok(vec![Event::Persisted {}]),
            }
        })
    }
}

#[tokio::test]
async fn a_slow_server_delays_only_its_own_account() {
    let backend = Arc::new(GatedBackend::default());
    let session = Session::open(
        Arc::clone(&backend) as Arc<dyn Backend>,
        Arc::new(app_sync::SystemClock),
        Arc::new(CounterSeeds::starting_at(1)),
    )
    .await
    .unwrap();
    let mut ids = Vec::new();
    for email in ["slow@example.org", "fast@example.org"] {
        let receipt = session
            .submit(
                Command::AddAccount {
                    preset: app_core::ProviderPreset::Custom,
                    email: email.into(),
                    display_name: None,
                    password: None,
                    imap: Some(app_core::Endpoint::parse("imap.example.org:993").unwrap()),
                    smtp: Some(app_core::Endpoint::parse("smtp.example.org:465").unwrap()),
                },
                Origin::Cli,
            )
            .await
            .unwrap()
            .unwrap();
        ids.push(
            serde_json::from_value::<app_core::AccountId>(receipt.data["id"].clone()).unwrap(),
        );
    }
    for id in &ids {
        session
            .submit(Command::TestAccount { id: *id }, Origin::Cli)
            .await
            .unwrap()
            .unwrap();
    }
    let verified = |session: &Session, id| {
        matches!(
            session.state().accounts[&id].status,
            app_core::AccountStatus::Verified { .. }
        )
    };
    // The fast account is verified although the slow one's server has not answered.
    let mut fast = false;
    for _ in 0..200 {
        if verified(&session, ids[1]) {
            fast = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(fast, "the fast account waited for the slow one");
    assert!(!verified(&session, ids[0]));
    backend.release.notify_one();
    session.flush().await.unwrap();
    assert!(verified(&session, ids[0]));
    session.shutdown().await.unwrap();
}

/// FLOW-2: the user opens a message whose pre-load waits in the lane. The open promotes it, the
/// lane downloads each body once, and `flush` still returns (each dropped duplicate reported an
/// empty result).
#[tokio::test(start_paused = true)]
async fn an_open_promotes_a_queued_pre_load_and_each_body_is_fetched_once() {
    let backend = Arc::new(RecordingBackend::default());
    let session = open(Arc::clone(&backend)).await;
    let receipt = session
        .submit(
            Command::AddAccount {
                preset: app_core::ProviderPreset::Custom,
                email: "me@example.org".into(),
                display_name: None,
                password: None,
                imap: Some(app_core::Endpoint::parse("imap.example.org:993").unwrap()),
                smtp: Some(app_core::Endpoint::parse("smtp.example.org:465").unwrap()),
            },
            Origin::Cli,
        )
        .await
        .unwrap()
        .unwrap();
    let account: app_core::AccountId = serde_json::from_value(receipt.data["id"].clone()).unwrap();
    session.flush().await.unwrap();
    let event = |value: serde_json::Value| serde_json::from_value::<Event>(value).unwrap();
    session
        .ingest(event(
            json!({"event": "mailboxes_listed", "args": {"account": account,
            "mailboxes": [{"path": "INBOX", "delimiter": "/", "selectable": true}]}}),
        ))
        .await
        .unwrap();
    session.flush().await.unwrap();
    let inbox = session.state().mailboxes.values().next().unwrap().id;
    let envelopes: Vec<_> = (1..=3)
        .map(|uid| {
            json!({"uid": uid, "message_id_hdr": format!("{uid}@x"), "subject": format!("M{uid}"),
                "date_ms": 1_699_000_000_000_i64 + i64::from(uid)})
        })
        .collect();
    // The INBOX pre-loads its three unread bodies, newest (UID 3) first, in the background.
    session
        .ingest(event(
            json!({"event": "envelopes_fetched", "args": {"account": account,
            "mailbox": inbox, "uid_validity": 1, "uid_next": 4, "total": 3, "unread": 3,
            "envelopes": envelopes}}),
        ))
        .await
        .unwrap();
    // A query: once it is answered, the engine has taken the envelopes.
    session
        .submit(Command::GetSettings {}, Origin::Gui)
        .await
        .unwrap()
        .unwrap();
    // Before the lane gets to it, the user opens the oldest.
    let state = session.state();
    let oldest = state.messages.values().find(|m| m.uid == 1).unwrap().thread;
    session
        .submit(Command::OpenThread { id: oldest }, Origin::Gui)
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(60), session.flush())
        .await
        .expect("flush waits for a dropped duplicate")
        .unwrap();

    let fetches: Vec<(u32, bool)> = backend
        .executed()
        .into_iter()
        .filter_map(|effect| match effect {
            Effect::FetchBody {
                uid, background, ..
            } => Some((uid, background)),
            _ => None,
        })
        .collect();
    let mut uids: Vec<u32> = fetches.iter().map(|(uid, _)| *uid).collect();
    let position = |wanted| uids.iter().position(|uid| *uid == wanted).unwrap();
    assert!(
        fetches.contains(&(1, false)),
        "the open is in the foreground: {fetches:?}"
    );
    assert!(
        position(1) < position(2),
        "the opened body goes before the other pre-loads: {fetches:?}"
    );
    uids.sort_unstable();
    assert_eq!(uids, vec![1, 2, 3], "one fetch per body: {fetches:?}");
    session.shutdown().await.unwrap();
}
