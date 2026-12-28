//! A device's account scope, enforced by the server (ADR 0017, Amendment 1; SRV-16), through
//! `RemoteSession`: a phone carrying one of two accounts mirrors, stores and pre-loads only it;
//! the server refuses what names the other (ERR015); a change of scope reaches the device at
//! once online, or at its next connection, and it drops the mirror and the cached bodies of an
//! account that left; an account the device adds joins its scope; an agent can't widen its own.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::time::Duration;

use app_core::{
    AccountId, AccountScope, AppState, BodyState, Command, CoreError, DeviceId, DeviceRole,
    LinkStatus, Origin, ProviderPreset, Secret, ThreadId,
};
use app_io::Store as _;
use app_sync::RemoteOptions;
use app_testkit::fixture::{FakeAccount, FakeMailbox};
use app_testkit::{Fixture, MemoryBackend, TestDevice, TestServer};

use crate::remote::{options, preloading, temp_dir, until};

const ALICE: &str = "alice@example.com";
const BRAVO: &str = "bravo@example.net";

/// `basic` (alice) and a second account, bravo, whose only message is unlike any of alice's.
fn two_accounts() -> Fixture {
    let mut fixture = Fixture::builtin("basic").unwrap();
    let mut inbox = FakeMailbox::new("INBOX");
    inbox.special_use = Some("inbox".to_owned());
    inbox.append(
        Vec::new(),
        "Message-ID: <plan@example.net>\r\nFrom: Dan <dan@example.net>\r\nTo: bravo@example.net\r\n\
         Subject: Bravo secret plan\r\nDate: Wed, 15 Nov 2023 10:00:00 +0000\r\n\r\nOnly bravo reads this.\r\n"
            .to_owned(),
    );
    fixture.accounts.push(FakeAccount {
        email: BRAVO.to_owned(),
        password: None,
        mailboxes: vec![inbox],
        smtp_saves_to: None,
    });
    fixture
}

fn add(email: &str) -> Command {
    Command::AddAccount {
        preset: ProviderPreset::Hostinger,
        email: email.to_owned(),
        display_name: None,
        password: Some(Secret::new("fake-password")),
        imap: None,
        smtp: None,
        login: None,
    }
}

/// A server on [`two_accounts`] with the accounts in `emails` added and synced, and the body
/// of every message downloaded.
async fn server(name: &str, emails: &[&str]) -> TestServer {
    let server = TestServer::start(&temp_dir(name), MemoryBackend::from_fixture(two_accounts()))
        .await
        .unwrap();
    let session = server.session().unwrap();
    for email in emails {
        session
            .submit(add(email), Origin::Cli)
            .await
            .unwrap()
            .unwrap();
        session.flush().await.unwrap();
    }
    session
        .submit(Command::SyncNow { account: None }, Origin::Cli)
        .await
        .unwrap()
        .unwrap();
    session.flush().await.unwrap();
    let threads: Vec<ThreadId> = session.state().threads.keys().copied().collect();
    for id in threads {
        session
            .submit(
                Command::GetThread {
                    id,
                    include_body: true,
                    rich_body: false,
                },
                Origin::Cli,
            )
            .await
            .unwrap()
            .unwrap();
    }
    session.flush().await.unwrap();
    server
}

fn account(state: &AppState, email: &str) -> AccountId {
    state
        .accounts
        .values()
        .find(|a| a.email == email)
        .unwrap_or_else(|| panic!("no account {email}"))
        .id
}

fn only(ids: &[AccountId]) -> AccountScope {
    AccountScope::Only(ids.iter().copied().collect())
}

/// The cached bodies of `account`'s messages in `state`.
fn bodies(state: &AppState, account: AccountId) -> Vec<String> {
    state
        .messages
        .values()
        .filter(|m| m.account == account)
        .filter_map(|m| match &m.body {
            BodyState::Fetched { blob } => Some(blob.clone()),
            _ => None,
        })
        .collect()
}

/// An online device of `server` with `role`, carrying `accounts`.
async fn device(
    server: &TestServer,
    role: DeviceRole,
    accounts: AccountScope,
    seed: u64,
    options: RemoteOptions,
) -> TestDevice {
    let device = server
        .device_scoped(role, accounts, seed, options)
        .await
        .unwrap();
    let remote = device.session.remote().unwrap();
    assert_eq!(remote.wait_settled().await, Some(LinkStatus::Online));
    device
}

fn me(device: &TestDevice) -> DeviceId {
    device
        .session
        .state()
        .link
        .as_ref()
        .unwrap()
        .device
        .unwrap()
}

/// The mirror, the device's store and its cached bodies hold nothing of `other`.
fn holds_nothing_of(device: &TestDevice, other: AccountId, other_bodies: &[String]) {
    let state = device.session.state();
    assert!(!state.accounts.contains_key(&other));
    assert!(state.mailboxes.values().all(|m| m.account != other));
    assert!(state.messages.values().all(|m| m.account != other));
    assert!(state.threads.values().all(|t| t.account != other));
    let mirror = serde_json::to_string(state.as_ref()).unwrap();
    assert!(
        !mirror.contains("Bravo") && !mirror.contains(BRAVO),
        "{mirror}"
    );
    assert!(!mirror.contains(&other.to_string()));
    let stored = serde_json::to_string(&device.backend.store().snapshot()).unwrap();
    assert!(!stored.contains("Bravo") && !stored.contains(&other.to_string()));
    for blob in other_bodies {
        assert_eq!(device.backend.store().get_blob(blob).unwrap(), None);
    }
}

/// Waits until the device's store has (or no longer has) `blob`.
async fn until_blob(device: &TestDevice, blob: &str, present: bool) {
    let wait = async {
        while device.backend.store().get_blob(blob).unwrap().is_some() != present {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .unwrap_or_else(|_| panic!("the body {blob} never became present={present}"));
}

async fn set_scope(server: &TestServer, device: DeviceId, accounts: AccountScope) {
    let session = server.session().unwrap();
    session
        .submit(Command::SetDeviceAccounts { device, accounts }, Origin::Cli)
        .await
        .unwrap()
        .unwrap();
    session.flush().await.unwrap();
}

#[tokio::test]
async fn a_phone_scoped_to_one_of_two_accounts_carries_only_it() {
    let server = server("scope-one", &[ALICE, BRAVO]).await;
    let served = server.session().unwrap().state();
    let (alice, bravo) = (account(&served, ALICE), account(&served, BRAVO));
    let (alice_bodies, bravo_bodies) = (bodies(&served, alice), bodies(&served, bravo));
    assert!(!alice_bodies.is_empty() && !bravo_bodies.is_empty());
    let phone = device(
        &server,
        DeviceRole::User,
        only(&[alice]),
        1,
        preloading(200),
    )
    .await;
    let conn = phone.session.connection();
    conn.flush().await.unwrap();
    // Alice's mail, pre-loaded; nothing of bravo.
    for blob in &alice_bodies {
        until_blob(&phone, blob, true).await;
    }
    let mirrored = phone.session.state();
    assert_eq!(
        mirrored.accounts.keys().copied().collect::<Vec<_>>(),
        [alice]
    );
    assert_eq!(
        mirrored.messages.len(),
        served
            .messages
            .values()
            .filter(|m| m.account == alice)
            .count()
    );
    holds_nothing_of(&phone, bravo, &bravo_bodies);
    // A query on bravo goes to the server, which refuses it.
    let bravo_thread = served
        .threads
        .values()
        .find(|t| t.account == bravo)
        .unwrap()
        .id;
    let refused = conn
        .submit(
            Command::GetThread {
                id: bravo_thread,
                include_body: true,
                rich_body: false,
            },
            Origin::Cli,
        )
        .await
        .unwrap()
        .unwrap_err();
    assert!(
        matches!(refused, CoreError::OutsideDeviceScope { .. }),
        "{refused}"
    );
    assert_eq!(refused.code(), "ERR015");
    // A search over every account answers from alice's mail only.
    let found = conn
        .submit(
            Command::Search {
                query: "plan".to_owned(),
                account: None,
                offset: 0,
                limit: 50,
                server: false,
                order: app_core::SearchOrder::Newest,
            },
            Origin::Cli,
        )
        .await
        .unwrap()
        .unwrap();
    let text = serde_json::to_string(&found).unwrap();
    assert!(!text.contains("Bravo"), "{text}");
}

#[tokio::test]
async fn a_scope_change_online_resyncs_and_drops_the_mirror_and_bodies() {
    let server = server("scope-online", &[ALICE, BRAVO]).await;
    let served = server.session().unwrap().state();
    let (alice, bravo) = (account(&served, ALICE), account(&served, BRAVO));
    let bravo_bodies = bodies(&served, bravo);
    let phone = device(
        &server,
        DeviceRole::User,
        AccountScope::All,
        1,
        preloading(200),
    )
    .await;
    for blob in &bravo_bodies {
        until_blob(&phone, blob, true).await;
    }
    set_scope(&server, me(&phone), only(&[alice])).await;
    until(&phone.session, "bravo left the mirror", |state| {
        !state.accounts.contains_key(&bravo)
    })
    .await;
    phone.session.flush().await.unwrap();
    for blob in &bravo_bodies {
        until_blob(&phone, blob, false).await;
    }
    holds_nothing_of(&phone, bravo, &bravo_bodies);
    assert!(phone.session.state().accounts.contains_key(&alice));
    // Every account again: bravo comes back, and its bodies are pre-loaded again.
    set_scope(&server, me(&phone), AccountScope::All).await;
    until(&phone.session, "bravo is back", |state| {
        state.accounts.contains_key(&bravo)
            && state
                .messages
                .values()
                .any(|m| m.subject == "Bravo secret plan")
    })
    .await;
    for blob in &bravo_bodies {
        until_blob(&phone, blob, true).await;
    }
}

#[tokio::test]
async fn a_scope_change_while_offline_applies_at_the_next_connection() {
    let mut server = server("scope-offline", &[ALICE, BRAVO]).await;
    let served = server.session().unwrap().state();
    let bravo = account(&served, BRAVO);
    let alice = account(&served, ALICE);
    let phone = device(&server, DeviceRole::User, AccountScope::All, 1, options()).await;
    let id = me(&phone);
    server.stop_listening();
    until(&phone.session, "the phone is offline", |state| {
        state.link.as_ref().unwrap().status != LinkStatus::Online
    })
    .await;
    set_scope(&server, id, only(&[alice])).await;
    assert!(phone.session.state().accounts.contains_key(&bravo));
    server.listen_again().await.unwrap();
    until(&phone.session, "the scope reached the phone", |state| {
        !state.accounts.contains_key(&bravo)
            && state.link.as_ref().unwrap().status == LinkStatus::Online
    })
    .await;
    phone.session.flush().await.unwrap();
    holds_nothing_of(&phone, bravo, &bodies(&served, bravo));
}

#[tokio::test]
async fn queued_commands_for_an_account_that_left_the_scope_are_refused_on_replay() {
    let mut server = server("scope-queue", &[ALICE, BRAVO]).await;
    let served = server.session().unwrap().state();
    let (alice, bravo) = (account(&served, ALICE), account(&served, BRAVO));
    let phone = device(&server, DeviceRole::User, AccountScope::All, 1, options()).await;
    let id = me(&phone);
    let bravo_thread = served
        .threads
        .values()
        .find(|t| t.account == bravo)
        .unwrap()
        .id;
    server.stop_listening();
    until(&phone.session, "the phone is offline", |state| {
        state.link.as_ref().unwrap().status != LinkStatus::Online
    })
    .await;
    // Queued while bravo was still the phone's.
    phone
        .session
        .connection()
        .submit(
            Command::Star {
                ids: vec![bravo_thread],
                messages: Vec::new(),
            },
            Origin::Cli,
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(phone.session.state().link.as_ref().unwrap().queued.len(), 1);
    set_scope(&server, id, only(&[alice])).await;
    server.listen_again().await.unwrap();
    until(&phone.session, "the replay was refused", |state| {
        state
            .link
            .as_ref()
            .is_some_and(|link| link.queued.is_empty() && link.rejected.len() == 1)
    })
    .await;
    let rejected = phone.session.state().link.clone().unwrap().rejected;
    assert_eq!(rejected[0].code, "ERR015");
    assert!(
        rejected[0].error.starts_with("ERR015: "),
        "{}",
        rejected[0].error
    );
    // The server did not star it, and the phone no longer carries bravo.
    let served = server.session().unwrap().state();
    assert!(
        served.threads[&bravo_thread]
            .messages
            .iter()
            .all(|m| !served.messages[m].flags.flagged)
    );
    until(&phone.session, "bravo left the mirror", |state| {
        !state.accounts.contains_key(&bravo)
    })
    .await;
}

#[tokio::test]
async fn an_account_added_from_a_scoped_device_joins_its_scope_and_appears() {
    let server = server("scope-add", &[ALICE]).await;
    let alice = account(&server.session().unwrap().state(), ALICE);
    let phone = device(&server, DeviceRole::User, only(&[alice]), 1, options()).await;
    let agent = device(
        &server,
        DeviceRole::Agent,
        only(&[alice]),
        1 << 32,
        options(),
    )
    .await;
    let conn = phone.session.connection();
    conn.submit(add(BRAVO), Origin::Cli).await.unwrap().unwrap();
    conn.flush().await.unwrap();
    let served = server.session().unwrap().state();
    let bravo = account(&served, BRAVO);
    assert_eq!(served.devices[&me(&phone)].accounts, only(&[alice, bravo]));
    assert_eq!(served.devices[&me(&agent)].accounts, only(&[alice]));
    server
        .session()
        .unwrap()
        .submit(Command::SyncNow { account: None }, Origin::Cli)
        .await
        .unwrap()
        .unwrap();
    server.session().unwrap().flush().await.unwrap();
    until(&phone.session, "bravo's mail reached the phone", |state| {
        state.accounts.contains_key(&bravo)
            && state
                .messages
                .values()
                .any(|m| m.subject == "Bravo secret plan")
    })
    .await;
    // The agent, scoped to alice, never sees it.
    agent.session.connection().flush().await.unwrap();
    holds_nothing_of(&agent, bravo, &[]);
}

#[tokio::test]
async fn an_agent_device_can_neither_widen_its_scope_nor_read_the_other_account() {
    let server = server("scope-agent", &[ALICE, BRAVO]).await;
    let served = server.session().unwrap().state();
    let (alice, bravo) = (account(&served, ALICE), account(&served, BRAVO));
    let agent = device(&server, DeviceRole::Agent, only(&[alice]), 1, options()).await;
    let conn = agent.session.connection();
    let id = me(&agent);
    for origin in [Origin::Mcp, Origin::Cli] {
        let widened = conn
            .submit(
                Command::SetDeviceAccounts {
                    device: id,
                    accounts: AccountScope::All,
                },
                origin,
            )
            .await;
        assert!(
            !matches!(widened, Ok(Ok(_))),
            "an agent widened its scope as {origin:?}: {widened:?}"
        );
    }
    conn.flush().await.unwrap();
    assert_eq!(
        server.session().unwrap().state().devices[&id].accounts,
        only(&[alice])
    );
    let bravo_inbox = served
        .mailboxes
        .values()
        .find(|m| m.account == bravo)
        .unwrap()
        .id;
    let refused = conn
        .submit(
            Command::ListThreads {
                mailbox: bravo_inbox,
                offset: 0,
                limit: 50,
            },
            Origin::Mcp,
        )
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(refused.code(), "ERR015", "{refused}");
    holds_nothing_of(&agent, bravo, &bodies(&served, bravo));
}
