//! Direct mode (ADR 0017, Amendment 3; RES-3) through a device's own session, over the fake mail
//! server: the dail server goes away, and the device works on the mail itself. The runtime does
//! not report `direct_available` yet (RES-4 makes the connections); the test does.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::panic)]

use app_core::{Command, DeviceRole, Event, Origin, Secret};
use app_testkit::{Fixture, TestDevice};

use crate::remote::{options, server, thread, until};

/// A tick `ms` from now: the grace period and the draft's idle time without waiting for them.
async fn tick(device: &TestDevice, ms: i64) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let now_ms = i64::try_from(now.as_millis()).unwrap() + ms;
    device.session.ingest(Event::Tick { now_ms }).await.unwrap();
    device.session.flush().await.unwrap();
}

/// The mail server holds the truth, drafts included: what is written in direct mode is in the
/// account's Drafts folder on the mail server at once, by the normal save, and not only handed to
/// the dail server when it is back.
#[tokio::test]
async fn a_draft_written_in_direct_mode_is_in_the_drafts_folder() {
    const ALICE: &str = "alice@example.com";
    const PASSWORD: &str = "fake-password";
    let fixture = Fixture::builtin("basic").unwrap();
    let mut server = server("direct-drafts", fixture.clone()).await;
    let device = server.device(DeviceRole::User, 1, options()).await.unwrap();
    let remote = device.session.remote().unwrap();
    remote.wait_settled().await;
    let conn = device.session.connection();
    let state = device.session.state();
    let account = *state.accounts.keys().next().unwrap();
    // The same mailbox, as the device reaches it itself.
    device.backend.edit_server(|mail| {
        *mail = fixture.clone();
        for account in &mut mail.accounts {
            account.password = Some(PASSWORD.to_owned());
        }
    });
    let set = Command::SetDeviceCredentials {
        account,
        login: None,
        password: Secret::new(PASSWORD),
    };
    conn.submit(set, Origin::Gui).await.unwrap().unwrap();
    until(&device.session, "the credentials are kept", |state| {
        let link = state.link.as_ref().unwrap();
        link.credentials.get(&account).is_some_and(|c| c.kept())
    })
    .await;
    device
        .session
        .ingest(Event::DirectAvailable {})
        .await
        .unwrap();
    server.stop_listening();
    until(&device.session, "two dials failed", |state| {
        state.link.as_ref().unwrap().failed_dials == 2
    })
    .await;
    tick(&device, 3_600_000).await;
    let state = device.session.state();
    assert!(state.link.as_ref().unwrap().direct.contains_key(&account));
    let sync = &state.status.sync[&account];
    assert_eq!((sync.pending, &sync.last_error), (0, &None), "it synced");

    // Triage and a draft: neither waits for the dail server.
    let q3 = thread(&state, "Q3 numbers");
    let star = Command::Star {
        ids: vec![q3],
        messages: Vec::new(),
    };
    conn.submit(star, Origin::Gui).await.unwrap().unwrap();
    let create = Command::CreateDraft {
        account,
        to: Vec::new(),
        cc: Vec::new(),
        bcc: Vec::new(),
        subject: "Written on the train".into(),
        body: "First words".into(),
    };
    let created = conn.submit(create, Origin::Gui).await.unwrap().unwrap();
    let draft = serde_json::from_value(created.data["id"].clone()).unwrap();
    let in_drafts = || {
        let mail = device.backend.server();
        let path = device.session.state();
        let path = path
            .mailboxes
            .values()
            .find(|m| m.role == Some(app_core::MailboxRole::Drafts))
            .map(|m| m.path.clone())
            .unwrap();
        let folder = mail.mailbox(ALICE, &path).unwrap().clone();
        let folder = serde_json::to_string(&folder).unwrap();
        (
            folder.matches("Written on the train").count(),
            folder.contains("First words"),
            folder.contains("More words"),
        )
    };
    tick(&device, 3_610_000).await;
    assert_eq!(in_drafts(), (1, true, false));
    // A draft's revision is the millisecond of its last change. Edits are at least the idle time
    // after the saved one, but `tick` skips that wait: let the clock move on.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let edit = Command::UpdateDraft {
        id: draft,
        to: None,
        cc: None,
        bcc: None,
        subject: None,
        body: Some("More words".into()),
    };
    conn.submit(edit, Origin::Gui).await.unwrap().unwrap();
    tick(&device, 3_620_000).await;
    assert_eq!(in_drafts(), (1, false, true), "replaced, not added");
    let state = device.session.state();
    assert!(state.drafts[&draft].save_error.is_none());
    assert!(state.link.as_ref().unwrap().queued.is_empty());
    assert!(state.outbox.is_empty(), "the star is on the mail server");
    let json = serde_json::to_string(&*state).unwrap();
    assert!(!json.contains(PASSWORD));
}
