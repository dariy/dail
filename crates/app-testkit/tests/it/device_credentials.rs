//! The credentials a device of a dail server keeps itself (ADR 0017, Amendment 3; RES-2), over a
//! real server on loopback and, for the device, a real profile directory with its audit log:
//! neither the username nor the password reaches the server, the state, a receipt or a file.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use app_core::{
    AccountId, AppState, Command, DeviceCredentials, DeviceRole, Endpoint, LinkStatus, Origin,
    PersistDelta, Secret, SecretRef,
};
use app_io::{ProfileDirs, ProfileStore, Store as _};
use app_sync::{
    AccountVerifier, AuditLog, BoxFuture, CounterSeeds, DeviceLogin, LiveBackend, LoginError,
    NetImap, SecretStore, Session, SystemClock,
};
use app_testkit::{Fixture, MemorySecrets, TestServer};
use parking_lot::Mutex;

use crate::remote::{options, server, temp_dir, until};

/// Obviously fake; no real credential is ever used in tests.
const LOGIN: &str = "u1042-device-login";
const PASSWORD: &str = "fake-password-of-the-device";
const NEXT_PASSWORD: &str = "fake-next-password-of-the-device";
const WRONG_PASSWORD: &str = "fake-wrong-password-of-the-device";
const SERVERS_PASSWORD: &str = "fake-password-of-the-server";
const TYPED: [&str; 4] = [LOGIN, PASSWORD, NEXT_PASSWORD, WRONG_PASSWORD];

/// A mail server that quotes what it was sent, and can be away.
#[derive(Default)]
struct Verifier {
    away: Mutex<bool>,
    logins: Mutex<Vec<String>>,
}

impl AccountVerifier for Verifier {
    fn verify<'a>(
        &'a self,
        login: &'a str,
        password: &'a Secret,
        _imap: &'a Endpoint,
        _smtp: &'a Endpoint,
        _trusted: &'a [String],
    ) -> BoxFuture<'a, Result<(), LoginError>> {
        Box::pin(async move {
            self.logins.lock().push(login.to_owned());
            let text = format!("LOGIN {login} {} failed", password.expose());
            if *self.away.lock() {
                return Err(LoginError {
                    refused: false,
                    text,
                });
            }
            if password.expose() == WRONG_PASSWORD {
                return Err(LoginError {
                    refused: true,
                    text,
                });
            }
            Ok(())
        })
    }
}

/// Everything `tracing` prints on this thread.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A device profile on disk, linked to `server`.
struct Device {
    dirs: ProfileDirs,
    secrets: Arc<MemorySecrets>,
    verifier: Arc<Verifier>,
    token: SecretRef,
}

impl Device {
    async fn pair(server: &TestServer, name: &str) -> Self {
        let token = SecretRef::for_server(uuid::Uuid::from_u128(77));
        let secrets = Arc::new(MemorySecrets::new());
        let value = server.pair(DeviceRole::User).await.unwrap();
        secrets.set(&token, &value).unwrap();
        let dirs = ProfileDirs::at(temp_dir(name));
        dirs.ensure().unwrap();
        let link = server.device_state(token.clone()).link.unwrap();
        ProfileStore::open(&dirs)
            .unwrap()
            .apply(&PersistDelta::Remote(link.server))
            .unwrap();
        Self {
            dirs,
            secrets,
            verifier: Arc::default(),
            token,
        }
    }

    async fn open(&self, seed: u64) -> Session {
        let secrets = Arc::clone(&self.secrets) as Arc<dyn SecretStore>;
        let backend = LiveBackend::new(
            Arc::new(ProfileStore::open(&self.dirs).unwrap()),
            Arc::clone(&secrets),
            Arc::clone(&self.verifier) as Arc<dyn AccountVerifier>,
            Arc::new(NetImap::new().unwrap()),
        );
        Session::open_remote(
            Arc::new(backend),
            secrets,
            Arc::new(SystemClock),
            Arc::new(CounterSeeds::starting_at(seed * 1_000)),
            Some(AuditLog::new(self.dirs.logs_dir())),
            options(),
        )
        .await
        .unwrap()
    }

    fn entry(&self, account: AccountId) -> Option<DeviceLogin> {
        let entry = SecretRef::for_device(&self.token, account);
        DeviceLogin::from_secret(&self.secrets.get(&entry).unwrap()?)
    }
}

async fn online(session: &Session) {
    let remote = session.remote().unwrap();
    assert_eq!(remote.wait_settled().await, Some(LinkStatus::Online));
}

fn credentials(state: &AppState, account: AccountId) -> Option<&DeviceCredentials> {
    state.link.as_ref()?.credentials.get(&account)
}

/// Submits `cmd` as the user and waits until the login test is over; the receipt as JSON.
async fn submit(session: &Session, account: AccountId, cmd: Command) -> String {
    let conn = session.connection();
    let receipt = conn.submit(cmd, Origin::Gui).await.unwrap().unwrap();
    until(session, "the test is over", |state| {
        credentials(state, account).is_none_or(|c| c.testing.is_none())
    })
    .await;
    serde_json::to_string(&receipt).unwrap()
}

/// Every file under `dir`, with its bytes.
fn files(dir: &Path, out: &mut Vec<(std::path::PathBuf, Vec<u8>)>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files(&path, out);
        } else if let Ok(bytes) = std::fs::read(&path) {
            out.push((path, bytes));
        }
    }
}

fn holds(bytes: &[u8], text: &str) -> bool {
    bytes.windows(text.len()).any(|w| w == text.as_bytes())
}

/// The server's account, with a password of its own in its keyring.
fn alice(server: &TestServer) -> app_core::Account {
    let state = server.session().unwrap().state();
    state.accounts.values().next().unwrap().clone()
}

#[tokio::test]
async fn what_the_user_types_on_a_device_stays_in_its_keyring() {
    let captured = Captured::default();
    let writer = captured.clone();
    let _logs = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(move || writer.clone())
            .finish(),
    );
    let server = server("creds-stay", Fixture::builtin("basic").unwrap()).await;
    let account = alice(&server);
    let id = account.id;
    let device = Device::pair(&server, "creds-stay-device").await;
    // The server runs on the same machine, with the same keyring.
    let servers = Secret::new(SERVERS_PASSWORD);
    device.secrets.set(&account.secret, &servers).unwrap();
    let session = device.open(1).await;
    online(&session).await;
    let set = |login: Option<&str>, password: &str| Command::SetDeviceCredentials {
        account: id,
        login: login.map(Secret::new),
        password: Secret::new(password),
        servers: None,
    };

    let mut shown = vec![submit(&session, id, set(Some(LOGIN), WRONG_PASSWORD)).await];
    let state = session.state();
    let refused = credentials(&state, id).unwrap();
    assert!(refused.refused && !refused.kept());
    assert_eq!(
        refused.error.as_deref(),
        Some("LOGIN <username> <redacted> failed")
    );
    assert_eq!(device.entry(id), None, "a refused login keeps nothing");

    shown.push(submit(&session, id, set(Some(LOGIN), PASSWORD)).await);
    let kept = device.entry(id).unwrap();
    assert_eq!(
        (kept.login.as_str(), kept.password.expose()),
        (LOGIN, PASSWORD)
    );
    // The next password alone keeps the username; the mail server is away.
    *device.verifier.away.lock() = true;
    shown.push(submit(&session, id, set(None, NEXT_PASSWORD)).await);
    let kept = device.entry(id).unwrap();
    assert_eq!(
        (kept.login.as_str(), kept.password.expose()),
        (LOGIN, NEXT_PASSWORD)
    );
    assert_eq!(*device.verifier.logins.lock(), [LOGIN, LOGIN, LOGIN]);
    let state = session.state();
    let untested = credentials(&state, id).unwrap();
    assert!(untested.kept() && untested.verified_ms.is_none());
    shown.push(serde_json::to_string(state.as_ref()).unwrap());

    // The link refuses to carry the command, however it is asked.
    let client = session.remote().unwrap().link().client().unwrap();
    let cmd = set(Some(LOGIN), PASSWORD);
    let request = app_core::RequestId::from_uuid(uuid::Uuid::from_u128(5));
    let sent = client.submit(&cmd, Origin::Gui, request, 5).await;
    assert!(sent.unwrap_err().to_string().starts_with("ERR215: "));
    let sent = client.preview(&cmd, Origin::Gui).await;
    assert!(sent.unwrap_err().to_string().starts_with("ERR215: "));

    // A restart, offline: the profile still knows them.
    session.shutdown().await.unwrap();
    let session = device.open(2).await;
    let state = session.state();
    assert!(credentials(&state, id).unwrap().kept());
    assert_eq!(
        state.link.as_ref().unwrap().role,
        Some(DeviceRole::User),
        "known before the server answers"
    );
    online(&session).await;
    shown.push(serde_json::to_string(session.state().as_ref()).unwrap());
    let served = server.session().unwrap().state();
    shown.push(serde_json::to_string(served.as_ref()).unwrap());
    shown.push(serde_json::to_string(&server.backend().executed()).unwrap());
    shown.push(String::from_utf8_lossy(&captured.0.lock()).into_owned());

    session.shutdown().await.unwrap();
    let mut found = Vec::new();
    files(device.dirs.root(), &mut found);
    files(server.dir(), &mut found);
    let names: Vec<String> = found
        .iter()
        .map(|(path, _)| path.display().to_string())
        .collect();
    for wanted in ["config.toml", "state.redb", "replay-"] {
        assert!(
            names.iter().any(|n| n.contains(wanted)),
            "{wanted}: {names:?}"
        );
    }
    let log = found
        .iter()
        .find(|(p, _)| p.display().to_string().contains("replay-"));
    assert!(holds(&log.unwrap().1, "set_device_credentials"));
    for typed in TYPED {
        for text in &shown {
            assert!(!text.contains(typed), "{typed} is shown: {text}");
        }
        for (path, bytes) in &found {
            assert!(!holds(bytes, typed), "{typed} is in {}", path.display());
        }
        assert!(!server.backend().holds_secret_value(typed));
    }

    // Forgotten: only this device's entry goes, not the server's.
    let session = device.open(3).await;
    online(&session).await;
    submit(
        &session,
        id,
        Command::ForgetDeviceCredentials { account: id },
    )
    .await;
    session.flush().await.unwrap();
    assert_eq!(device.entry(id), None);
    let servers = device.secrets.get(&account.secret).unwrap();
    assert_eq!(servers.unwrap().expose(), SERVERS_PASSWORD);
    assert!(device.secrets.contains(&device.token));
}

/// Waits until `gone` holds for the keyring (its deletions follow the state).
async fn wait_keyring(gone: impl Fn() -> bool) {
    for _ in 0..500 {
        if gone() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("the keyring still holds it");
}

#[tokio::test]
async fn leaving_the_scope_and_a_revocation_delete_them() {
    let server = server("creds-gone", Fixture::builtin("basic").unwrap()).await;
    let account = alice(&server);
    let id = account.id;
    let device = Device::pair(&server, "creds-gone-device").await;
    let session = device.open(1).await;
    online(&session).await;
    let set = Command::SetDeviceCredentials {
        account: id,
        login: None,
        password: Secret::new(PASSWORD),
        servers: None,
    };
    submit(&session, id, set.clone()).await;
    let entry = device.entry(id).unwrap();
    assert_eq!(entry.login, account.email, "no username: the address");

    let served = server.session().unwrap();
    let paired = session.state().link.as_ref().unwrap().device.unwrap();
    let scope = |accounts| Command::SetDeviceAccounts {
        device: paired,
        accounts,
    };
    let none = app_core::AccountScope::Only(std::collections::BTreeSet::new());
    served
        .submit(scope(none), Origin::Cli)
        .await
        .unwrap()
        .unwrap();
    until(&session, "the account left", |state| {
        state.accounts.is_empty() && credentials(state, id).is_none()
    })
    .await;
    wait_keyring(|| device.entry(id).is_none()).await;
    let all = scope(app_core::AccountScope::All);
    served.submit(all, Origin::Cli).await.unwrap().unwrap();
    until(&session, "the account is back", |state| {
        state.accounts.contains_key(&id)
    })
    .await;
    assert!(credentials(&session.state(), id).is_none());

    // Revoked while connected: the next `hello` says so.
    submit(&session, id, set).await;
    assert!(device.entry(id).is_some());
    let revoke = Command::RevokeDevice {
        id: paired,
        confirm: true,
    };
    served.submit(revoke, Origin::Cli).await.unwrap().unwrap();
    until(&session, "the device knows", |state| {
        state.status.revoked_by.is_some()
    })
    .await;
    let state = session.state();
    assert!(state.link.is_none() && state.accounts.is_empty() && state.messages.is_empty());
    let token = device.token.clone();
    wait_keyring(|| device.entry(id).is_none() && !device.secrets.contains(&token)).await;
    session.shutdown().await.unwrap();
    let config = std::fs::read_to_string(device.dirs.root().join("config.toml")).unwrap();
    assert!(
        !config.contains("[remote]") && !config.contains("credentials"),
        "{config}"
    );
}
