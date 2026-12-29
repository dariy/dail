//! The dail server (ADR 0017) over TLS on loopback: the certificate, the pinned dialer and the
//! probe, pairing, `hello`, roles, idempotent and seeded `submit`, `watch`, `blob`, `put_file`
//! and revocation.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use app_core::{
    AccountId, AppState, Command, DeviceId, DeviceRole, Effect, Event, Origin, PAIRING_TTL_MS,
    ProviderPreset, RequestId, Secret, SettingKey,
};
use app_io::ConfigStore;
use app_sync::remote::{self, RemoteChange, RemoteClient, RemoteTarget};
use app_sync::rpc::CallError;
use app_sync::serve::{
    self, DailServer, MAX_UPLOAD_BYTES, MAX_WRONG_CODES, ServeHub, ServeOptions, ServerIdentity,
};
use app_sync::{Backend, BoxFuture, Clock, CounterSeeds, Session, SyncError};
use serde_json::json;

/// A clock the test moves by hand.
#[derive(Debug)]
struct ManualClock(AtomicI64);

impl ManualClock {
    fn advance(&self, ms: i64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// Runs the server's effects on the hub, serves blobs from a map, and acknowledges the rest.
struct ServingBackend {
    hub: Arc<ServeHub>,
    blobs: HashMap<String, Vec<u8>>,
    /// The values the server handed to its keyring (`store_secret`).
    stored: Arc<std::sync::Mutex<Vec<String>>>,
    /// While false, a blob read waits (and counts itself in `held`).
    open: Arc<tokio::sync::watch::Sender<bool>>,
    held: Arc<std::sync::atomic::AtomicUsize>,
}

impl Backend for ServingBackend {
    fn name(&self) -> &'static str {
        "serving"
    }

    fn load_state(&self) -> BoxFuture<'_, Result<Option<AppState>, SyncError>> {
        Box::pin(async { Ok(None) })
    }

    fn execute(&self, effect: Effect) -> BoxFuture<'_, Result<Vec<Event>, SyncError>> {
        Box::pin(async move {
            if let Effect::StoreSecret { value, .. } = &effect {
                self.stored.lock().unwrap().push(value.expose().to_owned());
            }
            match self.hub.execute(&effect).await {
                Some(result) => result,
                None => Ok(vec![Event::Persisted {}]),
            }
        })
    }

    fn get_blob<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>, SyncError>> {
        Box::pin(async move {
            if !*self.open.borrow() {
                self.held.fetch_add(1, Ordering::SeqCst);
                let mut open = self.open.subscribe();
                open.wait_for(|open| *open).await.unwrap();
            }
            Ok(self.blobs.get(id).cloned())
        })
    }
}

const BLOB: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
/// The bodies of the two accounts of the scope test.
const BLOB_ALPHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const BLOB_BRAVO: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

struct Fixture {
    dir: PathBuf,
    clock: Arc<ManualClock>,
    hub: Arc<ServeHub>,
    session: Session,
    server: DailServer,
    addr: SocketAddr,
    fingerprint: String,
    stored: Arc<std::sync::Mutex<Vec<String>>>,
    /// The backend's blob gate ([`ServingBackend::open`]) and its count of held reads.
    open: Arc<tokio::sync::watch::Sender<bool>>,
    held: Arc<std::sync::atomic::AtomicUsize>,
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dail-serve-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

async fn serve(name: &str, allow_send: bool) -> Fixture {
    let dir = temp_dir(name);
    let clock = Arc::new(ManualClock(AtomicI64::new(1_700_000_000_000)));
    let config = Arc::new(ConfigStore::open(dir.join("config.toml")).unwrap());
    let hub = Arc::new(ServeHub::new(config, Arc::clone(&clock) as Arc<dyn Clock>));
    let stored = Arc::default();
    let open = Arc::new(tokio::sync::watch::Sender::new(true));
    let held = Arc::default();
    let backend = Arc::new(ServingBackend {
        open: Arc::clone(&open),
        held: Arc::clone(&held),
        hub: Arc::clone(&hub),
        blobs: HashMap::from([
            (BLOB.to_owned(), b"From: a\r\n\r\nbody".to_vec()),
            (
                BLOB_ALPHA.to_owned(),
                b"Subject: Alpha\r\n\r\nalpha".to_vec(),
            ),
            (
                BLOB_BRAVO.to_owned(),
                b"Subject: Bravo\r\n\r\nbravo".to_vec(),
            ),
        ]),
        stored: Arc::clone(&stored),
    });
    let seeds = Arc::new(CounterSeeds::starting_at(1));
    let session = Session::open(backend, Arc::clone(&clock) as Arc<dyn Clock>, seeds.clone())
        .await
        .unwrap();
    let identity =
        ServerIdentity::load_or_create(&dir.join("serve"), &["127.0.0.1".to_owned()]).unwrap();
    let mut options = ServeOptions::new(dir.join("serve").join("uploads"));
    options.allow_send = allow_send;
    let mut server = DailServer::start(
        &identity,
        Arc::clone(&hub),
        session.client(),
        seeds,
        options,
    )
    .unwrap();
    let addr = server.listen("127.0.0.1:0".parse().unwrap()).await.unwrap();
    Fixture {
        dir,
        clock,
        hub,
        session,
        server,
        addr,
        fingerprint: identity.fingerprint().to_owned(),
        stored,
        open,
        held,
    }
}

impl Fixture {
    /// A code of `start_pairing`, open on the hub.
    async fn code(&self, role: DeviceRole) -> Secret {
        let receipt = self
            .session
            .submit(
                Command::StartPairing {
                    role,
                    name: "Phone".to_owned(),
                    accounts: app_core::AccountScope::All,
                },
                Origin::Cli,
            )
            .await
            .unwrap()
            .unwrap();
        self.session.flush().await.unwrap();
        Secret::new(receipt.data["code"].as_str().unwrap())
    }

    async fn pair(&self, code: &Secret) -> Result<remote::Paired, SyncError> {
        remote::pair("127.0.0.1", self.addr.port(), &self.fingerprint, code).await
    }

    fn target(&self, token: &Secret) -> RemoteTarget {
        RemoteTarget {
            host: "127.0.0.1".to_owned(),
            port: self.addr.port(),
            fingerprint: self.fingerprint.clone(),
            token: token.clone(),
        }
    }

    /// A paired device's client.
    async fn device(&self, role: DeviceRole) -> (RemoteClient, DeviceId) {
        let paired = self.pair(&self.code(role).await).await.unwrap();
        let client = RemoteClient::connect(self.target(&paired.token))
            .await
            .unwrap();
        (client, paired.device)
    }

    async fn raw(&self) -> app_sync::rpc::RpcClient {
        remote::open_rpc("127.0.0.1", self.addr.port(), &self.fingerprint)
            .await
            .unwrap()
    }
}

fn poll_secs(value: u64) -> Command {
    Command::SetSetting {
        key: SettingKey::PollSecs,
        value: json!(value),
    }
}

async fn next(watch: &mut remote::RemoteWatch) -> Option<RemoteChange> {
    tokio::time::timeout(Duration::from_secs(5), watch.next())
        .await
        .unwrap()
}

fn request_id(n: u128) -> RequestId {
    RequestId::from_uuid(uuid::Uuid::from_u128(n))
}

#[tokio::test]
async fn the_certificate_is_made_once_and_kept() {
    let dir = temp_dir("cert").join("serve");
    let first = ServerIdentity::load_or_create(&dir, &["home.example.org".to_owned()]).unwrap();
    let again = ServerIdentity::load_or_create(&dir, &["other.example.org".to_owned()]).unwrap();
    assert_eq!(first.fingerprint(), again.fingerprint());
    assert_eq!(first.fingerprint().len(), 64);
    assert_eq!(
        app_sync::trust::fingerprint(first.certificate()),
        first.fingerprint()
    );
    let info = app_sync::trust::describe(first.certificate());
    assert_eq!(info.subject, "CN=dail server");
    assert_eq!(info.issuer, info.subject);
    let years = (info.not_after_ms - info.not_before_ms) / (365 * 86_400_000);
    assert_eq!(years, 20);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |path: PathBuf| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(dir.clone()), 0o700);
        assert_eq!(mode(dir.join("key.p256")), 0o600);
        assert_eq!(mode(dir.join("cert.der")), 0o600);
    }
    // A lost certificate is made again for the same key, with a new fingerprint.
    std::fs::remove_file(dir.join("cert.der")).unwrap();
    let remade = ServerIdentity::load_or_create(&dir, &[]).unwrap();
    assert_ne!(remade.fingerprint(), first.fingerprint());
    let key = std::fs::read(dir.join("key.p256")).unwrap();
    assert_eq!(key.len(), 32);
}

#[tokio::test]
async fn the_dialer_accepts_only_the_pinned_certificate_and_the_probe_reads_it() {
    let fx = serve("pin", false).await;
    let port = fx.addr.port();
    assert_eq!(
        remote::probe("127.0.0.1", port).await.unwrap(),
        fx.fingerprint
    );
    assert!(
        remote::open_rpc("127.0.0.1", port, &fx.fingerprint)
            .await
            .is_ok()
    );
    let other = "00".repeat(32);
    let err = remote::open_rpc("127.0.0.1", port, &other)
        .await
        .unwrap_err();
    assert!(
        matches!(err, SyncError::Remote(ref m) if m.contains("TLS")),
        "{err}"
    );
    // The pinned fingerprint is compared without regard to case.
    assert!(
        remote::open_rpc("127.0.0.1", port, &fx.fingerprint.to_uppercase())
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn a_code_pairs_a_device_once() {
    let fx = serve("pair", false).await;
    let code = fx.code(DeviceRole::User).await;
    assert_eq!(fx.hub.open_codes(), 1);
    // Case and spaces do not matter.
    let typed = Secret::new(format!(" {} ", code.expose().to_lowercase()));
    let paired = fx.pair(&typed).await.unwrap();
    assert_eq!(paired.role, DeviceRole::User);
    assert_eq!(fx.hub.open_codes(), 0);
    // The token is 32 bytes in base64url.
    assert_eq!(paired.token.expose().len(), 43);

    // The device is in the state and in config.toml, with the token's hash only.
    fx.session.flush().await.unwrap();
    let device = fx.session.state().devices[&paired.device].clone();
    assert_eq!(device.name, "Phone");
    assert_eq!(device.paired_at_ms, 1_700_000_000_000);
    let config = std::fs::read_to_string(fx.dir.join("config.toml")).unwrap();
    assert!(config.contains("[[serve.devices]]"), "{config}");
    assert!(config.contains("token_sha256"));
    assert!(!config.contains(paired.token.expose()));
    let reopened = app_io::Config::load(&fx.dir.join("config.toml"))
        .unwrap()
        .unwrap();
    assert_eq!(reopened.serve.devices.len(), 1);
    let mut state = AppState::default();
    reopened.apply_to(&mut state);
    assert!(state.devices.contains_key(&paired.device));

    // Single use.
    let again = fx.pair(&code).await.unwrap_err();
    assert!(
        matches!(again, SyncError::Remote(ref m) if m.contains("refused")),
        "{again}"
    );

    // hello with the token works, and the device is seen.
    let client = RemoteClient::connect(fx.target(&paired.token))
        .await
        .unwrap();
    assert_eq!(client.hello().device.id, paired.device);
    assert_eq!(client.hello().protocol, serve::PROTOCOL);
    assert_eq!(client.hello().instance, fx.server.instance());
    fx.session.flush().await.unwrap();
    assert_eq!(
        fx.session.state().devices[&paired.device].last_seen_ms,
        Some(1_700_000_000_000)
    );
}

#[tokio::test]
async fn wrong_and_expired_codes_are_refused() {
    let fx = serve("expired", false).await;
    let code = fx.code(DeviceRole::User).await;
    assert!(fx.pair(&Secret::new("AAAAAAAA")).await.is_err());
    fx.clock.advance(PAIRING_TTL_MS + 1);
    assert!(fx.pair(&code).await.is_err());
    assert_eq!(fx.hub.open_codes(), 0);
}

#[tokio::test]
async fn five_wrong_codes_in_a_minute_burn_every_code() {
    let fx = serve("burn", false).await;
    let code = fx.code(DeviceRole::User).await;
    let other = fx.code(DeviceRole::Agent).await;
    for attempt in 1..MAX_WRONG_CODES {
        assert!(fx.pair(&Secret::new("AAAAAAAA")).await.is_err());
        fx.clock.advance(1000);
        assert_eq!(fx.hub.open_codes(), 2, "attempt {attempt}");
    }
    assert!(fx.pair(&Secret::new("AAAAAAAA")).await.is_err());
    assert_eq!(fx.hub.open_codes(), 0);
    assert!(fx.pair(&code).await.is_err());
    assert!(fx.pair(&other).await.is_err());

    // Wrong codes spread over more than a minute burn nothing.
    // (The two refusals above count too: a minute later they no longer do.)
    fx.clock.advance(60_000);
    let code = fx.code(DeviceRole::User).await;
    for _ in 0..MAX_WRONG_CODES {
        assert!(fx.pair(&Secret::new("AAAAAAAA")).await.is_err());
        fx.clock.advance(20_000);
    }
    let paired = fx.pair(&code).await;
    assert!(paired.is_ok(), "{paired:?}");
}

#[tokio::test]
async fn a_wrong_token_a_wrong_protocol_or_another_first_request_close_the_connection() {
    let fx = serve("hello", false).await;
    let (_, _) = fx.device(DeviceRole::User).await;

    let rpc = fx.raw().await;
    let token = "A".repeat(43);
    let err = rpc
        .call(
            "hello",
            json!({ "token": token, "protocol": 1, "client_version": "x" }),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            CallError::Refused {
                code: serve::NOT_AUTHORIZED,
                ..
            }
        ),
        "{err:?}"
    );
    assert_eq!(
        rpc.call("state", json!(null)).await.unwrap_err(),
        CallError::Closed
    );

    let paired = fx.pair(&fx.code(DeviceRole::User).await).await.unwrap();
    let rpc = fx.raw().await;
    let err = rpc
        .call(
            "hello",
            json!({ "token": paired.token.expose(), "protocol": 2, "client_version": "x" }),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            CallError::Refused {
                code: serve::PROTOCOL_MISMATCH,
                ..
            }
        ),
        "{err:?}"
    );
    assert_eq!(
        rpc.call("state", json!(null)).await.unwrap_err(),
        CallError::Closed
    );

    let rpc = fx.raw().await;
    let err = rpc.call("state", json!(null)).await.unwrap_err();
    assert!(
        matches!(
            err,
            CallError::Refused {
                code: serve::NOT_AUTHORIZED,
                ..
            }
        ),
        "{err:?}"
    );
    assert_eq!(
        rpc.call("state", json!(null)).await.unwrap_err(),
        CallError::Closed
    );
}

#[tokio::test]
async fn devices_submit_only_as_their_role_allows() {
    let fx = serve("roles", false).await;
    let (agent, _) = fx.device(DeviceRole::Agent).await;
    for origin in [
        Origin::Gui,
        Origin::Cli,
        Origin::McpAllowSend,
        Origin::Runtime,
    ] {
        let err = agent
            .submit(&poll_secs(300), origin, request_id(1), 1)
            .await
            .unwrap_err();
        assert!(
            matches!(err, SyncError::Refused { code: serve::ORIGIN_REFUSED, ref message, .. } if message.contains("can't submit")),
            "{err}"
        );
    }
    assert_eq!(fx.session.state().settings.poll_secs, 120);
    let receipt = agent
        .submit(&Command::ListRules {}, Origin::Mcp, request_id(2), 2)
        .await
        .unwrap();
    assert!(receipt.is_ok(), "{receipt:?}");

    let (user, _) = fx.device(DeviceRole::User).await;
    assert!(
        user.submit(&poll_secs(300), Origin::Mcp, request_id(3), 3)
            .await
            .is_err()
    );
    let receipt = user
        .submit(&poll_secs(300), Origin::Gui, request_id(4), 4)
        .await
        .unwrap();
    assert!(receipt.is_ok(), "{receipt:?}");
    assert_eq!(fx.session.state().settings.poll_secs, 300);

    // With --allow-send an agent may claim mcp_allow_send.
    let fx = serve("roles-send", true).await;
    let (agent, _) = fx.device(DeviceRole::Agent).await;
    let receipt = agent
        .submit(
            &Command::ListRules {},
            Origin::McpAllowSend,
            request_id(5),
            5,
        )
        .await
        .unwrap();
    assert!(receipt.is_ok(), "{receipt:?}");
}

fn add_account() -> Command {
    Command::AddAccount {
        preset: ProviderPreset::Hostinger,
        email: "me@example.org".to_owned(),
        display_name: None,
        password: Some(Secret::new("pw")),
        imap: None,
        smtp: None,
        login: None,
    }
}

#[tokio::test]
async fn a_resent_submission_is_answered_from_memory_with_the_device_seed() {
    let fx = serve("idempotent", false).await;
    let paired = fx.pair(&fx.code(DeviceRole::User).await).await.unwrap();
    let user = RemoteClient::connect(fx.target(&paired.token))
        .await
        .unwrap();
    let seed: u128 = 0xabcd_0000_0000_0000_0000_0000_0000_0001;
    let first = user
        .submit(&add_account(), Origin::Cli, request_id(7), seed)
        .await
        .unwrap()
        .unwrap();
    // The ID derives from the device's seed, not the server's.
    let id = AccountId::from_uuid(uuid::Uuid::from_u128(seed));
    assert!(fx.session.state().accounts.contains_key(&id));
    // A resend on a new connection (after a dropped one): the same answer, and no second
    // dispatch, which would be refused as a duplicate address.
    drop(user);
    let user = RemoteClient::connect(fx.target(&paired.token))
        .await
        .unwrap();
    let again = user
        .submit(&add_account(), Origin::Cli, request_id(7), seed)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(again, first);
    assert_eq!(fx.session.state().accounts.len(), 1);
    // A new request ID dispatches again.
    let other = user
        .submit(&add_account(), Origin::Cli, request_id(8), seed + 1)
        .await
        .unwrap();
    assert!(other.is_err(), "{other:?}");
}

/// FLOW-11: a query runs outside the device's replay memory and its lock, so a body that the
/// server reads (and parses) for the reader never holds up the device's next tap.
#[tokio::test]
async fn a_body_query_never_holds_up_the_devices_commands() {
    let fx = serve("held-body", false).await;
    let (user, _) = fx.device(DeviceRole::User).await;
    let seed: u128 = 0xbeef_0000_0000_0000_0000_0000_0000_0001;
    user.submit(&add_account(), Origin::Gui, request_id(1), seed)
        .await
        .unwrap()
        .unwrap();
    let id = AccountId::from_uuid(uuid::Uuid::from_u128(seed));
    mail_of(&fx, id, "Alpha", BLOB_ALPHA).await;
    let state = fx.session.state();
    let message = state
        .messages
        .values()
        .find(|m| m.account == id && m.uid == 1)
        .unwrap();
    let thread = message.thread;
    // The server's read of the body waits until the test lets it go.
    fx.open.send_replace(false);
    let reader = user.fork().await.unwrap();
    let bodies = tokio::spawn(async move {
        let cmd = Command::GetThread {
            id: thread,
            include_body: true,
            rich_body: true,
        };
        reader
            .submit(&cmd, Origin::Gui, request_id(2), seed + 1)
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while fx.held.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap();
    // The tap is answered while the body is still held.
    let star = Command::Star {
        ids: vec![thread],
        messages: Vec::new(),
    };
    let starred = tokio::time::timeout(
        Duration::from_secs(5),
        user.submit(&star, Origin::Gui, request_id(3), seed + 2),
    )
    .await
    .unwrap();
    assert!(starred.unwrap().is_ok());
    assert!(!bodies.is_finished());
    fx.open.send_replace(true);
    let receipt = bodies.await.unwrap().unwrap().unwrap();
    let texts: Vec<_> = receipt.data["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["untrusted_content"]["body"]["text"].as_str())
        .collect();
    assert!(
        texts.iter().any(|t| t.contains("alpha")),
        "{}",
        receipt.data
    );
}

#[tokio::test]
async fn watch_sends_diffs_and_resyncs() {
    let fx = serve("watch", false).await;
    let (user, _) = fx.device(DeviceRole::User).await;
    // Without a revision: a snapshot first.
    let mut watch = user.watch(None).await.unwrap();
    let Some(RemoteChange::Resync { .. }) = next(&mut watch).await else {
        panic!("a resync first");
    };
    user.submit(&poll_secs(300), Origin::Gui, request_id(1), 1)
        .await
        .unwrap()
        .unwrap();
    let Some(RemoteChange::Changed { revision, diff }) = next(&mut watch).await else {
        panic!("a change");
    };
    assert_eq!(diff.settings.as_ref().unwrap().poll_secs, 300);
    assert!(diff.accounts.is_empty());
    drop(watch);

    // Since a known revision: the change since then, without a snapshot.
    user.submit(&poll_secs(600), Origin::Gui, request_id(2), 2)
        .await
        .unwrap()
        .unwrap();
    let mut watch = user.watch(Some(revision)).await.unwrap();
    let Some(RemoteChange::Changed { diff, .. }) = next(&mut watch).await else {
        panic!("the change since the revision");
    };
    assert_eq!(diff.settings.as_ref().unwrap().poll_secs, 600);
    drop(watch);

    // Since an unknown revision: a snapshot.
    let mut watch = user.watch(Some(u64::MAX)).await.unwrap();
    let Some(RemoteChange::Resync { state, .. }) = next(&mut watch).await else {
        panic!("a resync");
    };
    assert_eq!(state.settings.as_ref().unwrap().poll_secs, 600);

    // `state` is a snapshot with its revision.
    let (revision, snapshot) = user.state().await.unwrap();
    assert!(revision > 0);
    assert_eq!(snapshot.settings.unwrap().poll_secs, 600);
}

#[tokio::test]
async fn blobs_and_uploads() {
    let fx = serve("files", false).await;
    let (user, _) = fx.device(DeviceRole::User).await;
    assert_eq!(
        user.blob(BLOB).await.unwrap().as_deref(),
        Some(&b"From: a\r\n\r\nbody"[..])
    );
    assert_eq!(user.blob(&"f".repeat(64)).await.unwrap(), None);
    assert!(user.blob("../../etc/passwd").await.is_err());

    let path = user
        .put_file("../../.evil\u{202e}fdp.exe", b"hello")
        .await
        .unwrap();
    let path = PathBuf::from(path);
    assert!(
        path.starts_with(fx.dir.join("serve").join("uploads")),
        "{}",
        path.display()
    );
    assert_eq!(path.file_name().unwrap(), "evilfdp.exe");
    assert_eq!(std::fs::read(&path).unwrap(), b"hello");
    let second = PathBuf::from(user.put_file("a.txt", b"1").await.unwrap());
    assert_ne!(second.parent(), path.parent());

    let too_big = vec![0u8; MAX_UPLOAD_BYTES + 1];
    let err = user.put_file("big.bin", &too_big).await.unwrap_err();
    assert!(
        matches!(err, SyncError::Refused { code: serve::TOO_LARGE, ref message, .. } if message.contains("larger")),
        "{err}"
    );
    // The connection survives a refused upload.
    assert!(user.flush().await.is_ok());
}

#[tokio::test]
async fn revoking_a_device_closes_its_connections_at_once() {
    let fx = serve("revoke", false).await;
    let paired = fx.pair(&fx.code(DeviceRole::User).await).await.unwrap();
    let client = RemoteClient::connect(fx.target(&paired.token))
        .await
        .unwrap();
    let mut watch = client.watch(None).await.unwrap();
    assert!(matches!(
        watch.next().await,
        Some(RemoteChange::Resync { .. })
    ));
    assert_eq!(fx.hub.connections(), 2);
    fx.session
        .submit(
            Command::RevokeDevice {
                id: paired.device,
                confirm: true,
            },
            Origin::Cli,
        )
        .await
        .unwrap()
        .unwrap();
    fx.session.flush().await.unwrap();
    // The watch may still carry the device's removal; then it ends.
    for _ in 0..3 {
        if next(&mut watch).await.is_none() {
            break;
        }
    }
    assert_eq!(next(&mut watch).await, None);
    assert!(client.flush().await.is_err());
    assert!(
        RemoteClient::connect(fx.target(&paired.token))
            .await
            .is_err()
    );
    assert!(fx.hub.devices().is_empty());
    let config = app_io::Config::load(&fx.dir.join("config.toml"))
        .unwrap()
        .unwrap();
    assert!(config.serve.devices.is_empty());
}

/// A device's account scope (SRV-15): chosen with the code, kept with the device, named in
/// `hello`, grown by the accounts the device adds, and stored in `config.toml`.
#[tokio::test]
async fn a_device_scope_follows_its_code_and_the_accounts_it_adds() {
    use app_core::AccountScope;
    let fx = serve("scope", false).await;
    let first = fx
        .session
        .submit(add_account(), Origin::Cli)
        .await
        .unwrap()
        .unwrap();
    let a: AccountId = serde_json::from_value(first.data["id"].clone()).unwrap();
    let receipt = fx
        .session
        .submit(
            Command::StartPairing {
                role: DeviceRole::User,
                name: "Phone".to_owned(),
                accounts: AccountScope::Only([a].into_iter().collect()),
            },
            Origin::Cli,
        )
        .await
        .unwrap()
        .unwrap();
    fx.session.flush().await.unwrap();
    let code = Secret::new(receipt.data["code"].as_str().unwrap());
    let paired = fx.pair(&code).await.unwrap();
    fx.session.flush().await.unwrap();
    let only_a = AccountScope::Only([a].into_iter().collect());
    assert_eq!(fx.session.state().devices[&paired.device].accounts, only_a);
    assert_eq!(fx.hub.devices()[0].accounts, Some(vec![a]));
    let client = RemoteClient::connect(fx.target(&paired.token))
        .await
        .unwrap();
    assert_eq!(client.hello().device.accounts, only_a);

    // An account the phone adds joins its scope, in the state and in config.toml.
    let seed: u128 = 0xb0 << 64;
    let mut other = add_account();
    if let Command::AddAccount { email, .. } = &mut other {
        *email = "other@example.org".to_owned();
    }
    client
        .submit(&other, Origin::Gui, request_id(1), seed)
        .await
        .unwrap()
        .unwrap();
    fx.session.flush().await.unwrap();
    let b = AccountId::from_uuid(uuid::Uuid::from_u128(seed));
    let both = AccountScope::Only([a, b].into_iter().collect());
    assert_eq!(fx.session.state().devices[&paired.device].accounts, both);
    let config = app_io::Config::load(&fx.dir.join("config.toml"))
        .unwrap()
        .unwrap();
    assert_eq!(config.serve.devices[0].scope(), both);

    // Every account again: the key leaves config.toml.
    fx.session
        .submit(
            Command::SetDeviceAccounts {
                device: paired.device,
                accounts: AccountScope::All,
            },
            Origin::Cli,
        )
        .await
        .unwrap()
        .unwrap();
    fx.session.flush().await.unwrap();
    assert_eq!(fx.hub.devices()[0].accounts, None);
    let text = std::fs::read_to_string(fx.dir.join("config.toml")).unwrap();
    assert!(!text.contains("accounts ="), "{text}");
    assert!(fx.session.state().devices[&paired.device].accounts.is_all());
}

#[tokio::test]
async fn a_restarted_hub_knows_its_devices() {
    let fx = serve("restart", false).await;
    let paired = fx.pair(&fx.code(DeviceRole::Agent).await).await.unwrap();
    let config = Arc::new(ConfigStore::open(fx.dir.join("config.toml")).unwrap());
    let hub = ServeHub::new(config, Arc::clone(&fx.clock) as Arc<dyn Clock>);
    let devices = hub.devices();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].id, paired.device);
    assert_eq!(devices[0].role, DeviceRole::Agent);
}

#[derive(Default)]
struct MemorySecrets(std::sync::Mutex<HashMap<app_core::SecretRef, Secret>>);

impl app_sync::SecretStore for MemorySecrets {
    fn set(&self, secret: &app_core::SecretRef, value: &Secret) -> Result<(), SyncError> {
        self.0.lock().unwrap().insert(secret.clone(), value.clone());
        Ok(())
    }

    fn get(&self, secret: &app_core::SecretRef) -> Result<Option<Secret>, SyncError> {
        Ok(self.0.lock().unwrap().get(secret).cloned())
    }

    fn delete(&self, secret: &app_core::SecretRef) -> Result<(), SyncError> {
        self.0.lock().unwrap().remove(secret);
        Ok(())
    }
}

struct NoVerifier;

impl app_sync::AccountVerifier for NoVerifier {
    fn verify<'a>(
        &'a self,
        _login: &'a str,
        _password: &'a Secret,
        _imap: &'a app_core::Endpoint,
        _smtp: &'a app_core::Endpoint,
        _trusted: &'a [String],
    ) -> BoxFuture<'a, Result<(), app_sync::LoginError>> {
        Box::pin(async { Err("not used".to_owned().into()) })
    }
}

fn live(dir: &std::path::Path, secrets: Arc<MemorySecrets>) -> app_sync::LiveBackend {
    app_sync::LiveBackend::new(
        Arc::new(ConfigStore::open(dir.join("device.toml")).unwrap()),
        secrets,
        Arc::new(NoVerifier),
        Arc::new(crate::support::FakeImap::default()),
    )
}

#[tokio::test]
async fn the_live_backend_probes_and_pairs_as_a_device() {
    let fx = serve("live-device", false).await;
    let secrets = Arc::new(MemorySecrets::default());
    let backend = live(&fx.dir, Arc::clone(&secrets));
    let port = fx.addr.port();
    let events = backend
        .execute(Effect::ProbeServer {
            host: "127.0.0.1".to_owned(),
            port,
        })
        .await
        .unwrap();
    assert_eq!(
        events,
        [Event::ServerOffered {
            host: "127.0.0.1".to_owned(),
            port,
            fingerprint: fx.fingerprint.clone(),
        }]
    );

    let secret = app_core::SecretRef::for_server(uuid::Uuid::from_u128(9));
    let pair = |fingerprint: String, code: Secret| Effect::PairWithServer {
        host: "127.0.0.1".to_owned(),
        port,
        fingerprint,
        code,
        secret: secret.clone(),
    };
    let code = fx.code(DeviceRole::User).await;
    // Another fingerprint: refused before the code is sent, so the code stays open.
    let err = backend
        .execute(pair("ab".repeat(32), code.clone()))
        .await
        .unwrap_err();
    assert!(matches!(err, SyncError::Remote(_)), "{err}");
    assert_eq!(fx.hub.open_codes(), 1);
    let events = backend
        .execute(pair(fx.fingerprint.clone(), code))
        .await
        .unwrap();
    assert_eq!(
        events,
        [Event::ServerPaired {
            fingerprint: fx.fingerprint.clone(),
        }]
    );
    let token = secrets.0.lock().unwrap().get(&secret).cloned().unwrap();
    assert!(RemoteClient::connect(fx.target(&token)).await.is_ok());
    // Unreachable: a failure (`link_failed` through the executor).
    drop(fx);
    assert!(
        backend
            .execute(Effect::ProbeServer {
                host: "127.0.0.1".to_owned(),
                port,
            })
            .await
            .is_err()
    );
}

#[tokio::test]
async fn only_a_serving_live_backend_opens_codes() {
    let fx = serve("live-server", false).await;
    let open = Effect::OpenPairing {
        code: Secret::new("ABCDEFGH"),
        role: DeviceRole::User,
        name: "Laptop".to_owned(),
        expires_at_ms: i64::MAX,
        accounts: app_core::AccountScope::All,
    };
    let plain = live(&fx.dir, Arc::default());
    let err = plain.execute(open.clone()).await.unwrap_err();
    assert!(matches!(err, SyncError::Serve(_)), "{err}");
    let serving = live(&fx.dir, Arc::default()).with_serve(Arc::clone(&fx.hub));
    assert!(serving.execute(open).await.unwrap().is_empty());
    assert_eq!(fx.hub.open_codes(), 1);
    assert!(fx.pair(&Secret::new("ABCDEFGH")).await.is_ok());
}

#[test]
fn old_uploads_no_draft_names_are_swept() {
    use app_core::draft::{AttachmentRef, AttachmentState, Draft};
    use app_core::{AccountId, DraftId};
    use std::time::SystemTime;

    let dir = temp_dir("sweep").join("uploads");
    for folder in ["named", "stale"] {
        std::fs::create_dir_all(dir.join(folder)).unwrap();
        std::fs::write(dir.join(folder).join("a.pdf"), b"%PDF-").unwrap();
    }
    let draft = DraftId(uuid::Uuid::from_u128(7));
    let mut local: Draft = serde_json::from_value(json!({
        "id": draft, "account": AccountId(uuid::Uuid::from_u128(1)),
        "message_id_hdr": "x@y", "created_ms": 0, "updated_ms": 0
    }))
    .unwrap();
    local.attachments = vec![AttachmentRef {
        path: dir.join("named").join("a.pdf").display().to_string(),
        name: "a.pdf".into(),
        state: AttachmentState::Checking,
    }];
    let mut state = AppState::default();
    state.drafts.insert(draft, local);

    // Fresh folders stay, named or not: a device attaches right after uploading.
    assert_eq!(
        serve::sweep_uploads(&dir, &state, serve::UPLOAD_MAX_AGE, SystemTime::now()),
        0
    );
    // A day later only the folder a draft names stays.
    let later = SystemTime::now() + serve::UPLOAD_MAX_AGE + Duration::from_secs(60);
    assert_eq!(
        serve::sweep_uploads(&dir, &state, serve::UPLOAD_MAX_AGE, later),
        1
    );
    assert!(dir.join("named").exists());
    assert!(!dir.join("stale").exists());
    // A missing folder is nothing to sweep.
    assert_eq!(
        serve::sweep_uploads(&dir.join("none"), &state, serve::UPLOAD_MAX_AGE, later),
        0
    );
    std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
}

/// A raw connection of a paired device after `hello`: the test reads the server's frames as
/// they arrive (a `RemoteClient` parses them into types whose secrets print `<redacted>`).
async fn hello_raw(fx: &Fixture, token: &Secret) -> app_sync::rpc::RpcClient {
    let rpc = fx.raw().await;
    rpc.call(
        "hello",
        json!({ "token": token.expose(), "protocol": serve::PROTOCOL, "client_version": "test" }),
    )
    .await
    .unwrap();
    rpc
}

/// Secrets travel one way only (SRV-14): a device's passwords reach the server's keyring, and no
/// frame the server sends back (answers, a resend's answer from memory, previews, refusals,
/// `state`, `watch`) nor its answers file carries them.
#[tokio::test]
async fn secrets_reach_the_server_and_nothing_it_sends_back_carries_them() {
    // Obviously fake values; no real credential is used in tests.
    const PASSWORD: &str = "fake-password-sent-by-a-device";
    const NEW_PASSWORD: &str = "fake-new-password-sent-by-a-device";
    let fx = serve("one-way", false).await;
    let paired = fx.pair(&fx.code(DeviceRole::User).await).await.unwrap();
    let watcher = hello_raw(&fx, &paired.token).await;
    let (first, mut changes) = watcher
        .into_notifications("watch", json!({}))
        .await
        .unwrap();
    let mut frames = vec![first.to_string()];
    let rpc = hello_raw(&fx, &paired.token).await;
    let submit = |origin: &str, n: u128, command: &serde_json::Value| {
        json!({
            "origin": origin,
            "command": command,
            "request_id": request_id(n),
            "seed": (1000 + n).to_string(),
        })
    };

    let add = json!({ "cmd": "add_account", "args": {
        "preset": "hostinger", "email": "alice@example.com", "password": PASSWORD,
    } });
    let answer = rpc.call("submit", submit("cli", 1, &add)).await.unwrap();
    assert_eq!(answer["ok"]["name"], "add_account", "{answer}");
    frames.push(answer.to_string());
    // A resend is answered from memory.
    frames.push(
        rpc.call("submit", submit("cli", 1, &add))
            .await
            .unwrap()
            .to_string(),
    );
    fx.session.flush().await.unwrap();
    let id = *fx.session.state().accounts.keys().next().unwrap();

    let set = json!({ "cmd": "set_password", "args": { "id": id, "password": NEW_PASSWORD } });
    frames.push(
        rpc.call("preview", json!({ "origin": "cli", "command": set }))
            .await
            .unwrap()
            .to_string(),
    );
    let answer = rpc.call("submit", submit("cli", 2, &set)).await.unwrap();
    assert_eq!(answer["ok"]["name"], "set_password", "{answer}");
    frames.push(answer.to_string());

    // Refusals: an unknown account, a malformed command, an origin a user device can't claim.
    let unknown = json!({ "cmd": "set_password", "args": {
        "id": "00000000-0000-0000-0000-00000000beef", "password": NEW_PASSWORD,
    } });
    let answer = rpc
        .call("submit", submit("cli", 3, &unknown))
        .await
        .unwrap();
    assert!(answer.get("rejected").is_some(), "{answer}");
    frames.push(answer.to_string());
    let malformed = json!({ "cmd": "set_password", "args": {
        "id": "not-an-account", "password": NEW_PASSWORD, "extra": 1,
    } });
    let answer = rpc
        .call("submit", submit("cli", 4, &malformed))
        .await
        .unwrap();
    assert!(answer.get("rejected").is_some(), "{answer}");
    frames.push(answer.to_string());
    let refused = rpc
        .call("submit", submit("mcp", 5, &set))
        .await
        .unwrap_err();
    frames.push(format!("{refused:?}"));

    rpc.call("flush", serde_json::Value::Null).await.unwrap();
    frames.push(
        rpc.call("state", serde_json::Value::Null)
            .await
            .unwrap()
            .to_string(),
    );
    // Every change the watcher was sent, until the server is quiet.
    while let Ok(Some((method, params))) =
        tokio::time::timeout(Duration::from_millis(500), changes.next()).await
    {
        frames.push(format!("{method} {params}"));
    }
    assert!(
        frames
            .iter()
            .filter(|frame| frame.contains("alice@example.com"))
            .count()
            >= 2,
        "the state and the watch carried the account"
    );
    for frame in &frames {
        for secret in [PASSWORD, NEW_PASSWORD] {
            assert!(!frame.contains(secret), "a frame to the device: {frame}");
        }
    }
    for entry in std::fs::read_dir(fx.dir.join("serve").join("answers")).unwrap() {
        let answers = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        assert!(!answers.contains(PASSWORD) && !answers.contains(NEW_PASSWORD));
    }
    // The server's keyring got both, as sent.
    let stored = fx.stored.lock().unwrap().clone();
    assert!(
        stored == [PASSWORD, NEW_PASSWORD],
        "the server stored other values than the device sent"
    );
}

/// An envelope with a subject of its own.
fn envelope(uid: u32, subject: &str) -> app_core::RemoteEnvelope {
    app_core::RemoteEnvelope {
        uid,
        message_id_hdr: Some(format!("<{uid}.{}@example.org>", subject.len())),
        in_reply_to: None,
        references: Vec::new(),
        from: vec![app_core::Addr {
            name: None,
            email: "sender@example.net".to_owned(),
        }],
        to: Vec::new(),
        cc: Vec::new(),
        subject: subject.to_owned(),
        date_ms: 1_700_000_000_000 - i64::from(uid),
        flags: app_core::Flags::default(),
        size: 100,
        has_attachments: false,
        list_id: None,
    }
}

/// Mail for account `id` (named `name`): an INBOX with two messages, the first with `blob`.
async fn mail_of(fx: &Fixture, id: AccountId, name: &str, blob: &str) {
    fx.session
        .ingest(Event::MailboxesListed {
            account: id,
            mailboxes: vec![app_core::RemoteMailbox {
                path: "INBOX".to_owned(),
                delimiter: Some("/".to_owned()),
                special_use: None,
                selectable: true,
            }],
        })
        .await
        .unwrap();
    fx.session.flush().await.unwrap();
    let inbox = fx
        .session
        .state()
        .mailboxes
        .values()
        .find(|m| m.account == id)
        .unwrap()
        .id;
    fx.session
        .ingest(Event::EnvelopesFetched {
            account: id,
            mailbox: inbox,
            uid_validity: 7,
            uid_next: Some(3),
            total: 2,
            unread: 2,
            envelopes: vec![
                envelope(1, &format!("{name} unique subject")),
                envelope(2, &format!("{name} other subject")),
            ],
        })
        .await
        .unwrap();
    fx.session.flush().await.unwrap();
    let first = fx
        .session
        .state()
        .messages
        .values()
        .find(|m| m.account == id && m.uid == 1)
        .unwrap()
        .id;
    fx.session
        .ingest(Event::BodyFetched {
            message: first,
            blob: blob.to_owned(),
            has_attachments: false,
            snippet: None,
        })
        .await
        .unwrap();
    fx.session.flush().await.unwrap();
}

/// Every ID the server holds of account `id`: the account, its mailboxes, messages and
/// threads.
fn ids_of(state: &AppState, id: AccountId) -> Vec<String> {
    let mut ids = vec![id.to_string()];
    ids.extend(
        state
            .mailboxes
            .values()
            .filter(|m| m.account == id)
            .map(|m| m.id.to_string()),
    );
    ids.extend(
        state
            .messages
            .values()
            .filter(|m| m.account == id)
            .map(|m| m.id.to_string()),
    );
    ids.extend(
        state
            .threads
            .values()
            .filter(|t| t.account == id)
            .map(|t| t.id.to_string()),
    );
    ids
}

/// The server enforces a device's account scope (SRV-16): every frame it sends a phone that
/// carries `a` only (`state`, `watch` diffs, `blob`, search answers, refusals) holds nothing of
/// `b`, by ID or by text; a command or preview on `b` is refused with ERR015; a change of the
/// scope is a `resync` on the new scope at once.
#[tokio::test]
async fn a_scoped_device_is_sent_nothing_of_the_other_accounts() {
    use app_core::AccountScope;
    let fx = serve("scoped", false).await;
    let mut ids = Vec::new();
    for email in ["alpha@example.org", "bravo@example.org"] {
        let mut cmd = add_account();
        if let Command::AddAccount { email: e, .. } = &mut cmd {
            *e = email.to_owned();
        }
        let receipt = fx.session.submit(cmd, Origin::Cli).await.unwrap().unwrap();
        ids.push(serde_json::from_value::<AccountId>(receipt.data["id"].clone()).unwrap());
    }
    let (a, b) = (ids[0], ids[1]);
    mail_of(&fx, a, "Alpha", BLOB_ALPHA).await;
    mail_of(&fx, b, "Bravo", BLOB_BRAVO).await;
    let receipt = fx
        .session
        .submit(
            Command::StartPairing {
                role: DeviceRole::User,
                name: "Phone".to_owned(),
                accounts: AccountScope::Only([a].into_iter().collect()),
            },
            Origin::Cli,
        )
        .await
        .unwrap()
        .unwrap();
    fx.session.flush().await.unwrap();
    let paired = fx
        .pair(&Secret::new(receipt.data["code"].as_str().unwrap()))
        .await
        .unwrap();
    fx.session.flush().await.unwrap();
    let state = fx.session.state();
    let bravo_ids = ids_of(&state, b);
    let thread_b = state.threads.values().find(|t| t.account == b).unwrap().id;
    let leaks = |frame: &str| {
        frame.contains("Bravo")
            || frame.contains("bravo@")
            || frame.contains(BLOB_BRAVO)
            || bravo_ids.iter().any(|id| frame.contains(id.as_str()))
    };

    let watcher = hello_raw(&fx, &paired.token).await;
    let (_, mut changes) = watcher
        .into_notifications("watch", json!({}))
        .await
        .unwrap();
    let (method, first) = tokio::time::timeout(Duration::from_secs(5), changes.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(method, "resync");
    let first = first.to_string();
    assert!(
        first.contains("Alpha unique subject") && !leaks(&first),
        "{first}"
    );

    let rpc = hello_raw(&fx, &paired.token).await;
    let state_frame = rpc.call("state", json!(null)).await.unwrap().to_string();
    assert!(state_frame.contains("Alpha unique subject") && !leaks(&state_frame));
    // Bodies: its own account's only; another's is as if it did not exist.
    let own = rpc.call("blob", json!({ "id": BLOB_ALPHA })).await.unwrap();
    assert!(own["bytes"].is_string(), "{own}");
    let other = rpc.call("blob", json!({ "id": BLOB_BRAVO })).await.unwrap();
    assert_eq!(other, json!(null));
    let missing = rpc
        .call("blob", json!({ "id": "c".repeat(64) }))
        .await
        .unwrap();
    assert_eq!(missing, json!(null));
    // A search over every account answers from `a` only.
    let search = json!({ "cmd": "search", "args": { "query": "subject", "server": false } });
    let found = rpc
        .call(
            "submit",
            json!({ "origin": "gui", "command": search, "request_id": request_id(1), "seed": "11" }),
        )
        .await
        .unwrap()
        .to_string();
    assert!(
        found.contains("Alpha unique subject") && !leaks(&found),
        "{found}"
    );
    // A command or a preview on `b` is refused, and the refusal names nothing of it.
    let archive = json!({ "cmd": "archive_threads", "args": { "ids": [thread_b] } });
    let refused = rpc
        .call(
            "submit",
            json!({ "origin": "gui", "command": archive, "request_id": request_id(2), "seed": "12" }),
        )
        .await
        .unwrap();
    assert_eq!(
        refused["rejected"]["error"],
        "error_015_outside_device_scope"
    );
    let preview = rpc
        .call("preview", json!({ "origin": "gui", "command": archive }))
        .await
        .unwrap();
    assert_eq!(
        preview["rejected"]["error"],
        "error_015_outside_device_scope"
    );
    let mut frames = vec![found, refused.to_string(), preview.to_string()];

    // New mail in both accounts: the watch carries `a`'s only.
    for (id, name) in [(b, "Bravo"), (a, "Alpha")] {
        let inbox = fx
            .session
            .state()
            .mailboxes
            .values()
            .find(|m| m.account == id)
            .unwrap()
            .id;
        fx.session
            .ingest(Event::EnvelopesFetched {
                account: id,
                mailbox: inbox,
                uid_validity: 7,
                uid_next: Some(4),
                total: 3,
                unread: 3,
                envelopes: vec![envelope(3, &format!("{name} later news"))],
            })
            .await
            .unwrap();
    }
    fx.session.flush().await.unwrap();
    let mut saw_alpha = false;
    while let Ok(Some((method, params))) =
        tokio::time::timeout(Duration::from_millis(500), changes.next()).await
    {
        let frame = format!("{method} {params}");
        saw_alpha |= frame.contains("Alpha later news");
        frames.push(frame);
    }
    assert!(saw_alpha, "the watch carried a's new mail");
    let bravo_ids = ids_of(&fx.session.state(), b);
    for frame in &frames {
        assert!(!leaks(frame), "a frame to the phone: {frame}");
        for id in &bravo_ids {
            assert!(
                !frame.contains(id.as_str()),
                "a frame to the phone: {frame}"
            );
        }
    }

    // A wider scope: a resync with `b` at once; narrower again: a resync without it.
    for (scope, has_bravo) in [
        (AccountScope::All, true),
        (AccountScope::Only([a].into()), false),
    ] {
        fx.session
            .submit(
                Command::SetDeviceAccounts {
                    device: paired.device,
                    accounts: scope,
                },
                Origin::Cli,
            )
            .await
            .unwrap()
            .unwrap();
        let resync = loop {
            let (method, params) = tokio::time::timeout(Duration::from_secs(5), changes.next())
                .await
                .unwrap()
                .unwrap();
            if method == "resync" {
                break params.to_string();
            }
        };
        assert_eq!(resync.contains("Bravo later news"), has_bravo, "{resync}");
        assert!(resync.contains("Alpha later news"));
    }
}
