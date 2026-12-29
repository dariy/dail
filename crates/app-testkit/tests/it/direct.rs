//! Direct mode (ADR 0017, Amendment 3; RES-3, RES-4) through a device's own session: the dail server
//! goes away, the device works on the mail itself at the same fake mail server, and goes back
//! when the dail server answers.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::panic)]

use app_core::{
    AccountId, AppState, Command, DeviceRole, DraftId, Effect, Event, LinkStatus, MailboxRole,
    Origin, ReturnStep, Secret, ThreadId,
};
use app_sync::Connection;
use app_testkit::{Fixture, TestDevice, TestServer};

use crate::remote::{options, server, starred, thread, until};

pub(crate) const ALICE: &str = "alice@example.com";
pub(crate) const PASSWORD: &str = "pw";
pub(crate) const HOUR: i64 = 3_600_000;

/// The time `ms` from now.
fn from_now(ms: i64) -> i64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    i64::try_from(now.as_millis()).unwrap() + ms
}

/// A tick `ms` from now: the grace period and the draft's idle time without waiting for them.
pub(crate) async fn tick(device: &TestDevice, ms: i64) {
    let now_ms = from_now(ms);
    device.session.ingest(Event::Tick { now_ms }).await.unwrap();
    device.session.flush().await.unwrap();
}

pub(crate) fn is_direct(state: &AppState) -> bool {
    !state.link.as_ref().unwrap().direct.is_empty()
}

/// Online, with no account in direct mode and nothing waiting.
pub(crate) fn is_back(state: &AppState) -> bool {
    let link = state.link.as_ref().unwrap();
    link.status == LinkStatus::Online && link.direct.is_empty() && link.queued.is_empty()
}

/// A dail server and its device, which keeps a login for the server's account.
pub(crate) struct Pair {
    pub(crate) server: TestServer,
    pub(crate) device: TestDevice,
    conn: Connection,
    /// Alice's.
    pub(crate) account: AccountId,
}

impl Pair {
    /// Both reach the same mail server; the link is up.
    pub(crate) async fn new(name: &str) -> Self {
        let mut fixture = Fixture::builtin("basic").unwrap();
        fixture.accounts[0].password = Some(PASSWORD.to_owned());
        Self::over(name, fixture).await
    }

    /// As [`Pair::new`], over the mail server `fixture`; its first account is Alice's.
    pub(crate) async fn over(name: &str, fixture: Fixture) -> Self {
        let server = server(name, fixture).await;
        let device = server.device(DeviceRole::User, 1, options()).await.unwrap();
        device.session.remote().unwrap().wait_settled().await;
        let account = *device.session.state().accounts.keys().next().unwrap();
        let conn = device.session.connection();
        let pair = Self {
            server,
            device,
            conn,
            account,
        };
        pair.run(Command::SetDeviceCredentials {
            account,
            login: None,
            password: Secret::new(PASSWORD),
            servers: None,
        })
        .await;
        pair.until("the credentials are kept", |state| {
            let link = state.link.as_ref().unwrap();
            link.credentials.get(&account).is_some_and(|c| c.kept())
        })
        .await;
        pair
    }

    /// The dail server is away for the grace period: the account is direct and has synced.
    pub(crate) async fn direct(name: &str) -> Self {
        let mut pair = Self::new(name).await;
        pair.lose().await;
        tick(&pair.device, HOUR).await;
        let state = pair.state();
        assert!(is_direct(&state));
        let sync = &state.status.sync[&pair.account];
        assert_eq!((sync.pending, &sync.last_error), (0, &None), "it synced");
        pair
    }

    /// The dail server cannot be reached, and two dials have failed.
    pub(crate) async fn lose(&mut self) {
        self.server.stop_listening();
        self.until("two dials failed", |state| {
            state.link.as_ref().unwrap().failed_dials == 2
        })
        .await;
    }

    /// The device stops and starts again.
    pub(crate) async fn restarted(mut self, options: app_sync::RemoteOptions) -> Self {
        self.device = self.device.restart(1 << 20, options).await.unwrap();
        self.conn = self.device.session.connection();
        self
    }

    pub(crate) fn state(&self) -> std::sync::Arc<AppState> {
        self.device.session.state()
    }

    pub(crate) async fn run(&self, cmd: Command) -> app_core::CommandReceipt {
        self.conn.submit(cmd, Origin::Gui).await.unwrap().unwrap()
    }

    pub(crate) async fn until(&self, what: &str, check: impl Fn(&AppState) -> bool) {
        until(&self.device.session, what, check).await;
    }

    pub(crate) async fn draft(&self, subject: &str, body: &str) -> DraftId {
        let create = Command::CreateDraft {
            account: self.account,
            to: vec![app_core::Addr {
                name: None,
                email: "bob@example.org".into(),
            }],
            cc: Vec::new(),
            bcc: Vec::new(),
            subject: subject.into(),
            body: body.into(),
        };
        let created = self.run(create).await;
        serde_json::from_value(created.data["id"].clone()).unwrap()
    }

    pub(crate) async fn star(&self, id: ThreadId) {
        self.run(Command::Star {
            ids: vec![id],
            messages: Vec::new(),
        })
        .await;
    }

    /// New mail in the INBOX of the mail server.
    pub(crate) fn deliver(&self, subject: &str) {
        self.device.backend.edit_server(|mail| {
            let boxes = &mut mail.accounts[0].mailboxes;
            let inbox = boxes.iter_mut().find(|m| m.path == "INBOX").unwrap();
            let raw = format!(
                "Message-ID: <{}@example.org>\r\nFrom: Bob <bob@example.org>\r\n\
                 To: alice@example.com\r\nSubject: {subject}\r\n\
                 Date: Wed, 15 Nov 2023 09:41:00 +0000\r\n\r\nWords of {subject}\r\n",
                subject.to_lowercase()
            );
            inbox.append(Vec::new(), raw);
        });
    }

    /// What the device asked of the mail servers so far.
    pub(crate) fn mail_effects(&self) -> usize {
        let executed = self.device.backend.executed();
        executed.iter().filter(|e| e.runs_direct()).count()
    }

    /// How many messages of the mailbox at `path` contain `text`.
    pub(crate) fn on_mail_server(&self, path: &str, text: &str) -> usize {
        let mail = self.device.backend.server();
        let messages = &mail.mailbox(ALICE, path).unwrap().messages;
        messages.iter().filter(|m| m.raw.contains(text)).count()
    }

    pub(crate) fn server_state(&self) -> std::sync::Arc<AppState> {
        self.server.session().unwrap().state()
    }

    /// A tick of the dail server's own, `ms` from now.
    pub(crate) async fn server_tick(&self, ms: i64) {
        let session = self.server.session().unwrap();
        let now_ms = from_now(ms);
        session.ingest(Event::Tick { now_ms }).await.unwrap();
        session.flush().await.unwrap();
    }

    /// Another device of the server, with a login for the account too.
    pub(crate) async fn second_device(&self) -> TestDevice {
        let device = self
            .server
            .device(DeviceRole::User, 1 << 30, options())
            .await
            .unwrap();
        device.session.remote().unwrap().wait_settled().await;
        let set = Command::SetDeviceCredentials {
            account: self.account,
            login: None,
            password: Secret::new(PASSWORD),
            servers: None,
        };
        let conn = device.session.connection();
        conn.submit(set, Origin::Gui).await.unwrap().unwrap();
        until(&device.session, "the credentials are kept", |state| {
            let kept = &state.link.as_ref().unwrap().credentials;
            kept.get(&self.account).is_some_and(|c| c.kept())
        })
        .await;
        device
    }
}

/// The whole way: mail that comes in, triage, a reply and a send while the dail server is down;
/// then a new server process, which knows nothing of it. Nothing leaves twice or gets lost.
#[tokio::test]
async fn a_device_goes_back_when_the_server_is_up_again() {
    let mut pair = Pair::direct("return").await;
    pair.deliver("News");
    pair.run(Command::SyncNow { account: None }).await;
    pair.device.session.flush().await.unwrap();
    let state = pair.state();
    let (q3, news) = (thread(&state, "Q3 numbers"), thread(&state, "News"));
    pair.star(q3).await;
    pair.run(Command::OpenThread { id: news }).await;
    let original = state.threads[&news].messages[0];
    let reply = Command::Reply {
        message: original,
        body: Some("Thanks".into()),
    };
    let reply: DraftId = serde_json::from_value(pair.run(reply).await.data["id"].clone()).unwrap();
    let sent = pair.draft("Goodbye", "It left from here").await;
    pair.run(Command::SendDraft { id: sent }).await;
    tick(&pair.device, 11_000).await;
    assert_eq!(pair.device.backend.sent().len(), 1);
    // One that is still in its undo window when the server is back.
    let late = pair.draft("Late", "Sent while returning").await;
    pair.run(Command::SendDraft { id: late }).await;

    pair.server.restart().await.unwrap();
    pair.until("the link is up", |state| {
        state.link.as_ref().unwrap().status == LinkStatus::Online
    })
    .await;
    let state = pair.state();
    let returning = state.link.as_ref().unwrap().direct[&pair.account].returning;
    assert_eq!(returning.unwrap().step, ReturnStep::Finish, "a send waits");
    assert!(
        starred(&state, q3),
        "the server's old state changes nothing"
    );
    tick(&pair.device, 11_000).await;
    pair.until("the account is the server's", is_back).await;

    let (state, served) = (pair.state(), pair.server_state());
    assert!(state.link.as_ref().unwrap().rejected.is_empty());
    assert!(starred(&state, q3) && starred(&served, q3));
    // The open conversation is the same one, under the server's ID.
    let open = state.view.thread.unwrap();
    assert_ne!(open, news);
    assert_eq!(state.threads[&open].subject, "News");
    assert_eq!(open, thread(&served, "News"));
    // The reply has its ID and answers the server's message.
    let draft = &served.drafts[&reply];
    assert_eq!(draft.subject, state.drafts[&reply].subject);
    assert_eq!(draft.reply_to, Some(served.threads[&open].messages[0]));
    // Both sends left once, from the device, whatever the server does later.
    let session = pair.server.session().unwrap();
    let now_ms = state.drafts[&reply].updated_ms + HOUR;
    session.ingest(Event::Tick { now_ms }).await.unwrap();
    session.flush().await.unwrap();
    assert_eq!(pair.device.backend.sent().len(), 2);
    assert!(pair.server.backend().sent().is_empty());
    for id in [sent, late] {
        assert!(!pair.server_state().drafts.contains_key(&id));
    }
    assert_eq!(pair.on_mail_server("Sent", "It left from here"), 1);
    assert_eq!(pair.on_mail_server("Drafts", "Re: News"), 1);
    // From now on the mail servers do not hear from this device.
    let before = pair.mail_effects();
    let lunch = thread(&pair.state(), "Lunch?");
    pair.star(lunch).await;
    tick(&pair.device, HOUR).await;
    pair.until("the server's star arrives", |state| starred(state, lunch))
        .await;
    assert_eq!(pair.mail_effects(), before);
    let executed = pair.device.backend.executed();
    assert!(
        executed
            .iter()
            .any(|e| matches!(e, Effect::CloseConnections { .. }))
    );
}

/// The link breaks while the account returns: it stays direct, works on, and the next `hello`
/// starts the return over.
#[tokio::test]
async fn a_link_that_breaks_during_the_return_goes_back_to_direct() {
    let mut pair = Pair::direct("return-broken").await;
    let q3 = thread(&pair.state(), "Q3 numbers");
    let draft = pair.draft("Notes", "Kept").await;
    // The mail server does not answer, so the return cannot get past its first step.
    pair.device.backend.set_offline(true);
    pair.star(q3).await;
    pair.server.listen_again().await.unwrap();
    pair.until("the return has begun", |state| {
        let link = state.link.as_ref().unwrap();
        link.status == LinkStatus::Online && link.direct.values().all(|d| d.returning.is_some())
    })
    .await;
    pair.lose().await;
    let state = pair.state();
    let direct = &state.link.as_ref().unwrap().direct[&pair.account];
    assert_eq!(direct.returning, None);
    assert_eq!(state.outbox.len(), 1, "the star still waits, here");
    pair.device.backend.set_offline(false);
    tick(&pair.device, HOUR).await;
    assert!(pair.state().outbox.is_empty());
    assert!(is_direct(&pair.state()));
    pair.server.listen_again().await.unwrap();
    pair.until("the account is the server's", is_back).await;
    let served = pair.server_state();
    assert!(starred(&served, q3) && starred(&pair.state(), q3));
    assert_eq!(served.drafts[&draft].body_text, "Kept");
    assert!(pair.state().link.as_ref().unwrap().rejected.is_empty());
}

/// The dail server is back, but cannot sync the account: the device does not wait for it, and the
/// account shows the server's error.
#[tokio::test]
async fn a_server_that_cannot_sync_does_not_hold_the_device() {
    let mut pair = Pair::direct("return-no-sync").await;
    let q3 = thread(&pair.state(), "Q3 numbers");
    let draft = pair.draft("Notes", "Kept").await;
    pair.star(q3).await;
    pair.device.session.flush().await.unwrap();
    pair.server.backend().set_offline(true);
    pair.server.listen_again().await.unwrap();
    pair.until("the account is the server's", is_back).await;
    let state = pair.state();
    assert!(state.status.sync[&pair.account].last_error.is_some());
    assert_eq!(state.drafts[&draft].body_text, "Kept");
    // The mail server has the star: the dail server sees it with its next sync.
    pair.server.backend().set_offline(false);
    pair.run(Command::SyncNow { account: None }).await;
    pair.until("the star is back", |state| starred(state, q3))
        .await;
}

/// A draft made while the server is away has a file: it is uploaded on the way back. What the
/// user types and the draft they discard meanwhile arrive too.
#[tokio::test]
async fn drafts_with_files_go_back_and_a_discarded_one_goes() {
    let mut pair = Pair::new("return-files").await;
    let known = pair.draft("Known", "Before").await;
    let gone = pair.draft("Gone", "Before").await;
    pair.until("the server's drafts arrived", |state| {
        state.drafts.len() == 2
    })
    .await;
    pair.lose().await;
    tick(&pair.device, HOUR).await;
    let file = crate::remote::temp_dir("return-files-local").join("plan.txt");
    std::fs::write(&file, "the plan").unwrap();
    let path = file.to_str().unwrap().to_owned();
    pair.device.backend.add_file(path.clone(), "the plan");
    let made = pair.draft("With a file", "See the plan").await;
    for draft in [made, known] {
        let attach = Command::AttachFile {
            draft,
            path: path.clone(),
            index: None,
        };
        pair.run(attach).await;
    }
    pair.run(Command::DiscardDraft {
        id: gone,
        keep_server_copy: false,
    })
    .await;
    pair.server.listen_again().await.unwrap();
    pair.until("the account is the server's", is_back).await;
    let served = pair.server_state();
    assert!(!served.drafts.contains_key(&gone));
    for draft in [made, known] {
        let files = &served.drafts[&draft].attachments;
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].name, "plan.txt");
    }
    assert!(pair.state().link.as_ref().unwrap().rejected.is_empty());
}

/// The mail server's own refusal ends direct mode, and the login is not tried again. A mail
/// server that is away does not.
#[tokio::test]
async fn only_a_refused_login_ends_direct_mode() {
    let mut pair = Pair::new("return-refused").await;
    pair.device.backend.set_offline(true);
    pair.lose().await;
    tick(&pair.device, HOUR).await;
    assert!(is_direct(&pair.state()), "its mail server is only away");
    pair.device.backend.set_offline(false);
    pair.device
        .backend
        .edit_server(|mail| mail.accounts[0].password = Some("changed".to_owned()));
    pair.run(Command::SyncNow { account: None }).await;
    pair.until("it is offline", |state| !is_direct(state)).await;
    pair.device.session.flush().await.unwrap();
    let state = pair.state();
    let kept = &state.link.as_ref().unwrap().credentials[&pair.account];
    assert!(kept.stale && kept.error.is_some());
    let before = pair.mail_effects();
    tick(&pair.device, 2 * HOUR).await;
    assert_eq!(pair.mail_effects(), before);
}

/// The mirror says that a body is there, but only the dail server has it: the device gets it from
/// the mail server.
#[tokio::test]
async fn a_body_only_the_server_had_comes_from_the_mail_server() {
    let pair = Pair::direct("return-body").await;
    let state = pair.state();
    let lunch = thread(&state, "Lunch?");
    let read = || Command::GetThread {
        id: lunch,
        include_body: true,
        rich_body: false,
    };
    let message = state.threads[&lunch].messages[0];
    let fetched = |state: &AppState| {
        matches!(
            state.messages[&message].body,
            app_core::BodyState::Fetched { .. }
        )
    };
    assert!(fetched(&state), "the server had downloaded it");
    let body = |receipt: &app_core::CommandReceipt| {
        receipt.data["messages"][0]["untrusted_content"]["body"]["text"].clone()
    };
    assert!(body(&pair.run(read()).await).is_null());
    pair.device.session.flush().await.unwrap();
    assert!(fetched(&pair.state()));
    let text = body(&pair.run(read()).await);
    assert!(text.as_str().unwrap().contains("Lunch at noon?"));
}

/// The device restarts in direct mode: it goes on, and still returns.
#[tokio::test]
async fn a_device_restarted_in_direct_mode_still_returns() {
    let pair = Pair::direct("return-restart").await;
    let draft = pair.draft("Notes", "Kept").await;
    let mut pair = pair.restarted(options()).await;
    pair.until("it goes on", |state| {
        state.link.as_ref().unwrap().runs_direct()
    })
    .await;
    assert!(is_direct(&pair.state()));
    pair.server.listen_again().await.unwrap();
    pair.until("the account is the server's", is_back).await;
    assert_eq!(pair.server_state().drafts[&draft].body_text, "Kept");
}

/// The server is back by the time the device starts again: the first dial finds it, so the device
/// asks nothing more of the mail servers than what it had not finished.
#[tokio::test]
async fn a_device_restarted_with_its_server_back_only_finishes() {
    let mut pair = Pair::direct("return-restart-back").await;
    let q3 = thread(&pair.state(), "Q3 numbers");
    pair.device.backend.set_offline(true);
    pair.star(q3).await;
    pair.device.session.flush().await.unwrap();
    assert_eq!(pair.state().outbox.len(), 1);
    pair.device.backend.set_offline(false);
    pair.server.listen_again().await.unwrap();
    let before = pair.device.backend.executed().len();
    let pair = pair.restarted(options()).await;
    pair.until("the link is up", |state| {
        state.link.as_ref().unwrap().status == LinkStatus::Online
    })
    .await;
    // The failed attempt is due again.
    tick(&pair.device, 60_000).await;
    pair.until("the account is the server's", is_back).await;
    let executed = pair.device.backend.executed();
    let kinds: Vec<&str> = executed[before..]
        .iter()
        .filter(|e| e.runs_direct())
        .map(Effect::name)
        .collect();
    assert!(kinds.contains(&"run_remote_op"), "{kinds:?}");
    assert!(!kinds.contains(&"list_mailboxes"), "{kinds:?}");
    assert!(starred(&pair.server_state(), q3));
    assert!(pair.state().link.as_ref().unwrap().rejected.is_empty());
}

/// A server that takes the connection and never answers, and nudges that start the dial over:
/// the first dial still ends, and the account goes on directly. Before that nothing is asked of
/// the mail servers.
#[tokio::test]
async fn a_dial_that_never_ends_does_not_hold_direct_mode() {
    let pair = Pair::direct("first-dial").await;
    let hole = loop {
        match tokio::net::TcpListener::bind(pair.server.addr()).await {
            Ok(hole) => break hole,
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
        }
    };
    let before = pair.mail_effects();
    let pair = pair
        .restarted(app_sync::RemoteOptions {
            first_dial: std::time::Duration::from_millis(600),
            ..options()
        })
        .await;
    for _ in 0..4 {
        tick(&pair.device, HOUR).await;
        assert!(!pair.state().link.as_ref().unwrap().dialed);
        assert_eq!(pair.mail_effects(), before, "no answer yet");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        pair.device.session.remote().unwrap().network_changed();
    }
    pair.until("the first dial ended", |state| {
        state.link.as_ref().unwrap().runs_direct()
    })
    .await;
    pair.device.session.flush().await.unwrap();
    assert!(is_direct(&pair.state()));
    assert!(pair.mail_effects() > before, "it works at the mail server");
    drop(hole);
}

/// The mail server holds the truth, drafts included: what is written in direct mode is in the
/// account's Drafts folder on the mail server at once, by the normal save, and not only handed to
/// the dail server when it is back.
#[tokio::test]
async fn a_draft_written_in_direct_mode_is_in_the_drafts_folder() {
    let pair = Pair::direct("direct-drafts").await;
    let (device, conn, account) = (&pair.device, &pair.conn, pair.account);
    let state = pair.state();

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
    let draft: DraftId = serde_json::from_value(created.data["id"].clone()).unwrap();
    let in_drafts = || {
        let mail = device.backend.server();
        let path = device.session.state();
        let path = path
            .mailboxes
            .values()
            .find(|m| m.role == Some(MailboxRole::Drafts))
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
    tick(device, 3_610_000).await;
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
    tick(device, 3_620_000).await;
    assert_eq!(in_drafts(), (1, false, true), "replaced, not added");
    let state = device.session.state();
    assert!(state.drafts[&draft].save_error.is_none());
    assert!(state.link.as_ref().unwrap().queued.is_empty());
    assert!(state.outbox.is_empty(), "the star is on the mail server");
    let json = serde_json::to_string(&*state).unwrap();
    assert!(!json.contains(PASSWORD));
}
