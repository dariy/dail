//! The reader's bodies (FLOW-11): parsed once per blob and kept by the session, and asked for on
//! a bridge queue of their own, so a slow body never delays the reply to a later command.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_core::{AccountId, AppState, Command, Effect, Event, Origin, ThreadId};
use app_sync::{Backend, BoxFuture, Bridge, CounterSeeds, Reply, Session, SyncError, VirtualClock};
use serde_json::json;
use tokio::sync::watch;

/// A backend that runs no effect and serves three bodies (`blob-1` to `blob-3`), counting the
/// reads of each; while `open` is false a read waits.
struct Blobs {
    reads: Mutex<HashMap<String, usize>>,
    open: watch::Sender<bool>,
}

impl Blobs {
    fn new() -> Self {
        Self {
            reads: Mutex::default(),
            open: watch::Sender::new(true),
        }
    }

    fn reads(&self) -> HashMap<String, usize> {
        self.reads.lock().unwrap().clone()
    }
}

impl Backend for Blobs {
    fn name(&self) -> &'static str {
        "blobs"
    }

    fn load_state(&self) -> BoxFuture<'_, Result<Option<AppState>, SyncError>> {
        Box::pin(async { Ok(None) })
    }

    fn execute(&self, effect: Effect) -> BoxFuture<'_, Result<Vec<Event>, SyncError>> {
        drop(effect);
        Box::pin(async { Ok(Vec::new()) })
    }

    fn get_blob<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>, SyncError>> {
        Box::pin(async move {
            let mut open = self.open.subscribe();
            open.wait_for(|open| *open).await.unwrap();
            *self.reads.lock().unwrap().entry(id.to_owned()).or_default() += 1;
            let n = id.strip_prefix("blob-").unwrap();
            Ok(Some(
                format!(
                    "From: a@example.org\r\nSubject: M\r\nContent-Type: text/html\r\n\r\n\
                     <p>Body {n}</p>\r\n"
                )
                .into_bytes(),
            ))
        })
    }
}

/// A session over `backend` with one account whose INBOX holds a thread of three messages
/// without bodies; their IDs, oldest first.
async fn thread_of_three(backend: Arc<Blobs>) -> (Session, ThreadId, Vec<app_core::MessageId>) {
    let session = Session::open(
        backend,
        Arc::new(VirtualClock::starting_at(1_700_000_000_000)),
        Arc::new(CounterSeeds::starting_at(1)),
    )
    .await
    .unwrap();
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
    let account: AccountId = serde_json::from_value(receipt.data["id"].clone()).unwrap();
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
    let envelopes: Vec<_> = (1..=3_u32)
        .map(|uid| {
            json!({"uid": uid, "message_id_hdr": format!("{uid}@x"),
                "in_reply_to": (uid > 1).then_some("1@x"),
                "references": if uid > 1 { vec!["1@x"] } else { Vec::new() },
                "subject": if uid > 1 { "Re: M" } else { "M" },
                "flags": {"seen": true},
                "date_ms": 1_699_000_000_000_i64 + i64::from(uid)})
        })
        .collect();
    session
        .ingest(event(
            json!({"event": "envelopes_fetched", "args": {"account": account,
            "mailbox": inbox, "uid_validity": 1, "uid_next": 4, "total": 3, "unread": 0,
            "envelopes": envelopes}}),
        ))
        .await
        .unwrap();
    session.flush().await.unwrap();
    let state = session.state();
    let mut messages: Vec<_> = state.messages.values().collect();
    messages.sort_by_key(|m| m.uid);
    let thread = messages[0].thread;
    assert!(messages.iter().all(|m| m.thread == thread), "one thread");
    let ids = messages.iter().map(|m| m.id).collect();
    (session, thread, ids)
}

fn body_fetched(message: app_core::MessageId, n: usize) -> Event {
    serde_json::from_value(json!({"event": "body_fetched", "args": {"message": message,
        "blob": format!("blob-{n}"), "has_attachments": false}}))
    .unwrap()
}

fn get_thread(id: ThreadId) -> Command {
    Command::GetThread {
        id,
        include_body: true,
        rich_body: true,
    }
}

/// The texts of the bodies in a `get_thread` receipt, oldest first (`None`: no body yet).
fn texts(data: &serde_json::Value) -> Vec<Option<String>> {
    data["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            m["untrusted_content"]["body"]["text"]
                .as_str()
                .map(|text| text.trim().to_owned())
        })
        .collect()
}

#[tokio::test]
async fn a_thread_whose_bodies_arrive_one_by_one_parses_each_body_once() {
    let backend = Arc::new(Blobs::new());
    let (session, thread, messages) = thread_of_three(Arc::clone(&backend)).await;
    // The reader asks for the thread's bodies after each arrival, as the front ends do.
    for (n, message) in messages.iter().enumerate() {
        session.ingest(body_fetched(*message, n + 1)).await.unwrap();
        let receipt = session
            .submit(get_thread(thread), Origin::Gui)
            .await
            .unwrap()
            .unwrap();
        let shown: Vec<_> = texts(&receipt.data);
        let mut expected: Vec<Option<String>> = (1..=3)
            .map(|k| (k <= n + 1).then(|| format!("Body {k}")))
            .collect();
        expected.sort_by_key(Option::is_none);
        let mut sorted = shown.clone();
        sorted.sort_by_key(Option::is_none);
        assert_eq!(sorted, expected, "{}", receipt.data);
        // A body comes with its document, also from the cache.
        assert!(
            receipt.data["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["untrusted_content"]["body"].is_object())
                .all(|m| m["untrusted_content"]["body"]["document"].is_object()),
            "{}",
            receipt.data
        );
    }
    let reads = backend.reads();
    assert_eq!(
        reads,
        (1..=3).map(|n| (format!("blob-{n}"), 1)).collect(),
        "each body read and parsed once"
    );
    // A plain request is another parse (the document is part of what is kept).
    session
        .submit(
            Command::GetThread {
                id: thread,
                include_body: true,
                rich_body: false,
            },
            Origin::Gui,
        )
        .await
        .unwrap()
        .unwrap();
    assert!(backend.reads().values().all(|reads| *reads == 2));
    session.shutdown().await.unwrap();
}

async fn replies_until<T>(
    bridge: &Bridge<T>,
    out: &mut Vec<Reply<T>>,
    done: impl Fn(&[Reply<T>]) -> bool,
) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !done(out) {
            out.extend(bridge.replies());
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("the replies arrived");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_body_does_not_delay_the_reply_to_a_later_command() {
    let backend = Arc::new(Blobs::new());
    let (session, thread, messages) = thread_of_three(Arc::clone(&backend)).await;
    session.ingest(body_fetched(messages[0], 1)).await.unwrap();
    session.flush().await.unwrap();
    // The body's read (and so its parse) waits until the test lets it go.
    backend.open.send_replace(false);
    let (mut bridge, task) = Bridge::own(
        &tokio::runtime::Handle::current(),
        session,
        Origin::Gui,
        Arc::new(|| {}),
    );
    bridge.submit("bodies", get_thread(thread));
    bridge.submit("settings", Command::GetSettings {});
    bridge.submit(
        "star",
        Command::Star {
            ids: vec![thread],
            messages: Vec::new(),
        },
    );
    let mut replies = Vec::new();
    replies_until(&bridge, &mut replies, |r| r.len() == 2).await;
    let tags: Vec<_> = replies.iter().map(|r| r.tag).collect();
    assert_eq!(
        tags,
        ["settings", "star"],
        "the commands do not wait for the body"
    );
    backend.open.send_replace(true);
    replies_until(&bridge, &mut replies, |r| r.len() == 3).await;
    let body = replies.pop().unwrap();
    assert_eq!(body.tag, "bodies");
    let receipt = body.result.unwrap().unwrap();
    assert_eq!(texts(&receipt.data)[0].as_deref(), Some("Body 1"));
    bridge.close();
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
}
