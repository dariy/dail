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
                    login: None,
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

/// What a test's thread logs.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// FLOW-2: the user opens a message whose pre-load waits in the lane. The open promotes it, the
/// lane downloads each body once, and `flush` still returns (each dropped duplicate reported an
/// empty result).
#[tokio::test(start_paused = true)]
async fn an_open_promotes_a_queued_pre_load_and_each_body_is_fetched_once() {
    // `time_to_body` (FLOW-21): this test's tasks run on its thread, so it hears them all.
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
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
                login: None,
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
    // The INBOX pre-loads its three unread bodies, newest (UID 3) first, as `maintenance`.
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

    // Only the body the user waits for is timed: it left the lane, and its fetch took the
    // backend's 10 ms.
    let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    let timed: Vec<&str> = log.lines().filter(|l| l.contains("time_to_body")).collect();
    let opened = state.threads[&oldest].messages[0].to_string();
    assert_eq!(timed.len(), 2, "{timed:?}");
    assert!(timed.iter().all(|line| line.contains(&opened)));
    assert!(timed[0].contains("left the lane") && timed[0].contains("waited_ms="));
    assert!(timed[1].contains("fetch ended") && timed[1].contains("took_ms="));

    let fetches: Vec<(u32, bool)> = backend
        .executed()
        .into_iter()
        .filter_map(|effect| match effect {
            Effect::FetchBody { uid, class, .. } => {
                Some((uid, class == app_core::EffectClass::Interactive))
            }
            _ => None,
        })
        .collect();
    let mut uids: Vec<u32> = fetches.iter().map(|(uid, _)| *uid).collect();
    let position = |wanted| uids.iter().position(|uid| *uid == wanted).unwrap();
    assert!(
        fetches.contains(&(1, true)),
        "the open is interactive: {fetches:?}"
    );
    assert!(
        position(1) < position(2),
        "the opened body goes before the other pre-loads: {fetches:?}"
    );
    uids.sort_unstable();
    assert_eq!(uids, vec![1, 2, 3], "one fetch per body: {fetches:?}");
    session.shutdown().await.unwrap();
}

/// Seeds whose next call, once armed, waits for the test: the engine loop asks for a seed on
/// every dispatch and ingest, so the test holds it inside one input while it queues more. Needs
/// the multi-thread runtime.
struct GatedSeeds {
    inner: CounterSeeds,
    armed: std::sync::atomic::AtomicBool,
    entered: tokio::sync::Notify,
    release: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl app_sync::SeedSource for GatedSeeds {
    fn next_seed(&self) -> u128 {
        if self.armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
            self.entered.notify_one();
            // Hand this worker's queue (and the task tokio keeps next in line for it, which no
            // other worker takes) to another thread while the loop waits.
            tokio::task::block_in_place(|| self.release.lock().unwrap().recv().unwrap());
        }
        self.inner.next_seed()
    }
}

/// Stores each `PersistState` once the test gives it a permit, and counts the ones that started.
struct PermitBackend {
    permits: tokio::sync::Semaphore,
    started: std::sync::atomic::AtomicUsize,
}

impl Backend for PermitBackend {
    fn name(&self) -> &'static str {
        "permit"
    }

    fn load_state(&self) -> BoxFuture<'_, Result<Option<AppState>, SyncError>> {
        Box::pin(async { Ok(None) })
    }

    fn execute(&self, effect: Effect) -> BoxFuture<'_, Result<Vec<Event>, SyncError>> {
        Box::pin(async move {
            if let Effect::PersistState { .. } = effect {
                self.started
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                self.permits.acquire().await.unwrap().forget();
            }
            Ok(vec![Event::Persisted {}])
        })
    }
}

/// The engine loop's inputs, in the order its audit log recorded them: `set <poll_secs>`,
/// `get` (`get_settings`), `persisted`, or the name of anything else.
fn audited_order(text: &str) -> Vec<String> {
    app_core::replay::parse_log(text)
        .unwrap()
        .into_iter()
        .map(|(_, record)| match record.input {
            app_core::ReplayInput::Command(Command::SetSetting { value, .. }) => {
                format!("set {value}")
            }
            app_core::ReplayInput::Command(Command::GetSettings {}) => "get".into(),
            app_core::ReplayInput::Command(cmd) => cmd.name().into(),
            app_core::ReplayInput::Event(Event::Persisted {}) => "persisted".into(),
            app_core::ReplayInput::Event(event) => event.name().into(),
        })
        .collect()
}

/// Holds the engine loop inside a `get_settings` while the first three of four store writes
/// complete (their results queue) and `later` more commands are queued, one `set` each from
/// 500 up; then lets the loop go and returns what its audit log recorded from the
/// `get_settings` on.
async fn inputs_racing_results(later: u64, round: u32) -> Vec<String> {
    let dir =
        std::env::temp_dir().join(format!("dail-flow4-{}-{later}-{round}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let log = app_sync::AuditLog::new(dir.join("logs"));
    let backend = Arc::new(PermitBackend {
        permits: tokio::sync::Semaphore::new(0),
        started: std::sync::atomic::AtomicUsize::new(0),
    });
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let seeds = Arc::new(GatedSeeds {
        inner: CounterSeeds::starting_at(1),
        armed: std::sync::atomic::AtomicBool::new(false),
        entered: tokio::sync::Notify::new(),
        release: Mutex::new(release_rx),
    });
    let session = Session::open_audited(
        Arc::clone(&backend) as Arc<dyn Backend>,
        Arc::new(VirtualClock::starting_at(1_700_000_000_000)),
        Arc::clone(&seeds) as Arc<dyn app_sync::SeedSource>,
        Some(log.clone()),
    )
    .await
    .unwrap();
    // Four store writes; the local lane holds the first until the test gives permits.
    for value in 300..304 {
        session
            .submit(set(SettingKey::PollSecs, value), Origin::Cli)
            .await
            .unwrap()
            .unwrap();
    }
    // Hold the engine loop inside the next input.
    seeds.armed.store(true, std::sync::atomic::Ordering::SeqCst);
    let entered = seeds.entered.notified();
    let client = session.client();
    let held =
        tokio::spawn(async move { client.submit(Command::GetSettings {}, Origin::Gui).await });
    entered.await;
    // Three writes complete; when the fourth starts, the lane has reported the three.
    backend.permits.add_permits(3);
    while backend.started.load(std::sync::atomic::Ordering::SeqCst) < 4 {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    // Queue the later commands: a first poll puts each into the input channel.
    let mut queued = Vec::new();
    for value in 500..500 + later {
        let mut submit = Box::pin(session.submit(set(SettingKey::PollSecs, value), Origin::Mcp));
        let polled = std::future::Future::poll(
            submit.as_mut(),
            &mut std::task::Context::from_waker(std::task::Waker::noop()),
        );
        assert!(polled.is_pending(), "the loop is held");
        queued.push(submit);
    }
    release_tx.send(()).unwrap();
    held.await.unwrap().unwrap().unwrap();
    for submit in queued {
        submit.await.unwrap().unwrap();
    }
    backend.permits.add_permits(1_000);
    session.flush().await.unwrap();
    session.shutdown().await.unwrap();

    let text = std::fs::read_to_string(log.file_for(1_700_000_000_000)).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let order = audited_order(&text);
    let from = order.iter().position(|input| input == "get").unwrap();
    order[from..].to_vec()
}

/// FLOW-4: commands submitted while effect results wait are dispatched before them. Ten rounds:
/// a loop that picked at random would put both commands first in one round in about two.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn commands_go_before_queued_effect_results() {
    for round in 0..10 {
        let order = inputs_racing_results(2, round).await;
        assert_eq!(
            order[..6],
            [
                "get",
                "set 500",
                "set 501",
                "persisted",
                "persisted",
                "persisted"
            ],
            "round {round}: {order:?}"
        );
    }
}

/// FLOW-4: a burst of commands does not starve the effect results: after at most eight inputs
/// in a row the loop takes one waiting result.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_burst_of_commands_lets_a_result_in_after_eight() {
    let order = inputs_racing_results(30, 0).await;
    let results: Vec<usize> = order
        .iter()
        .enumerate()
        .filter(|(_, input)| *input == "persisted")
        .map(|(at, _)| at)
        .take(3)
        .collect();
    assert_eq!(results.len(), 3, "{order:?}");
    let mut last = 0;
    for at in results {
        let run = order[last..at]
            .iter()
            .filter(|input| input.starts_with("set") || *input == "get")
            .count();
        assert!(run <= 8, "{run} inputs in a row before a result: {order:?}");
        assert!(run > 0, "inputs still go first: {order:?}");
        last = at + 1;
    }
    let last_set = order
        .iter()
        .rposition(|input| input.starts_with("set"))
        .unwrap();
    assert!(
        last > 0 && last <= last_set,
        "the queued results came in during the burst: {order:?}"
    );
}

/// FLOW-19: an input that changes nothing publishes nothing, so it wakes no front end; one that
/// does publishes once.
#[tokio::test(start_paused = true)]
async fn an_input_that_changes_nothing_wakes_no_subscriber() {
    let session = open(Arc::default()).await;
    let mut published = session.subscribe();
    published.borrow_and_update();
    for _ in 0..3 {
        session
            .submit(Command::GetSettings {}, Origin::Gui)
            .await
            .unwrap()
            .unwrap();
        session
            .ingest(Event::NetworkChanged { metered: false })
            .await
            .unwrap();
    }
    assert!(!published.has_changed().unwrap());
    session
        .ingest(Event::NetworkChanged { metered: true })
        .await
        .unwrap();
    session.flush().await.unwrap();
    assert!(published.has_changed().unwrap());
    assert!(published.borrow_and_update().status.metered);
    assert!(!published.has_changed().unwrap());
    session.shutdown().await.unwrap();
}
