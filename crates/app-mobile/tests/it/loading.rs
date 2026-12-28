//! The open message while its body loads (FLOW-16): the card keeps its place (`placeholder`),
//! shows nothing for 300 ms, then *Loading…* for at least 400 ms; it says *Waiting for the
//! connection* while its account cannot reach the server, and a failure says that a pull down
//! tries again.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::panic)]

use app_core::{BodyState, Command, Event, MessageId, SyncIssue};
use app_mobile::frame::ReaderMessage;

use crate::support::{Phone, advance, inbox_of, plain_body, synced_state};

/// A phone with the newest thread open, its bodies not downloaded; `offline` makes its account's
/// last sync step one that could not connect.
fn reading(offline: bool) -> Phone {
    let mut state = synced_state();
    state.settings.stale_secs = 86_400;
    // No mark-as-read timer: only the body's moments tick.
    state.settings.mark_read_after_ms = 0;
    let (inbox, threads) = inbox_of(&state);
    let messages = state.threads[&threads[0]].messages.clone();
    for id in &messages {
        state.messages.get_mut(id).unwrap().body = BodyState::NotFetched;
    }
    if offline {
        let account = state.threads[&threads[0]].account;
        state.status.sync.get_mut(&account).unwrap().last_error = Some(SyncIssue {
            error: "IMAP imap.example.com:993: connect failed: Connection refused".into(),
            mailbox: None,
            at_ms: 1,
        });
    }
    let mut phone = Phone::new(state, 360, 800);
    phone.dispatch(Command::OpenMailbox { id: inbox });
    phone.dispatch(Command::OpenThread { id: threads[0] });
    phone
}

/// The expanded message of the frame.
fn expanded(phone: &mut Phone) -> (ReaderMessage, Option<u64>) {
    let frame = phone.frame();
    let message = frame
        .reader
        .unwrap()
        .messages
        .into_iter()
        .find(|m| m.expanded)
        .unwrap();
    (message, frame.next_tick_ms)
}

/// The body of `message` arrives.
fn arrives(phone: &mut Phone, message: MessageId) {
    let thread = phone.state().view.thread.unwrap();
    let count = phone.state().threads[&thread].messages.len();
    let mut body = plain_body("Lunch at noon?");
    body["attachments"] = serde_json::json!([
        {"part": 2, "filename": "q3.pdf", "content_type": "application/pdf", "size": 120_000},
        {"part": 3, "filename": "notes.txt", "content_type": "text/plain", "size": 12},
    ]);
    phone.bodies = Some(vec![body; count]);
    phone.ingest(Event::BodyFetched {
        message,
        blob: "b0".into(),
        has_attachments: false,
        snippet: None,
    });
}

#[test]
fn loading_shows_after_300_ms_and_stays_400_ms() {
    let mut phone = reading(false);
    let (message, tick) = expanded(&mut phone);
    assert!(message.placeholder, "the card keeps its place");
    assert_eq!(message.status, None, "nothing for the first 300 ms");
    assert!(message.body.is_none());
    assert_eq!(tick, Some(300), "a tick when Loading… is due");
    advance(300);
    let (message, tick) = expanded(&mut phone);
    assert_eq!(message.status.as_deref(), Some("Loading…"));
    assert!(message.placeholder);
    assert_eq!(tick, Some(400), "a tick when Loading… may end");
    advance(100);
    arrives(&mut phone, message.message);
    advance(100);
    let (message, tick) = expanded(&mut phone);
    assert_eq!(
        message.status.as_deref(),
        Some("Loading…"),
        "the body came at 400 ms: Loading… stays its 400 ms"
    );
    assert!(message.body.is_none() && message.placeholder);
    assert!(message.links.is_empty() && message.images.is_none());
    assert!(
        message.attachments.is_empty() && message.save_all.is_none(),
        "the attachments wait with the body"
    );
    assert_eq!(tick, Some(200), "its end, at 700 ms");
    advance(200);
    let (message, _) = expanded(&mut phone);
    assert_eq!(message.status, None);
    assert!(!message.placeholder);
    assert!(message.body.is_some(), "the body, at 700 ms");
    assert_eq!(message.attachments.len(), 2, "its attachments with it");
    assert!(message.save_all.is_some());
}

#[test]
fn a_body_within_300_ms_shows_without_loading() {
    let mut phone = reading(false);
    let (message, _) = expanded(&mut phone);
    advance(200);
    arrives(&mut phone, message.message);
    let (message, tick) = expanded(&mut phone);
    assert_eq!(message.status, None, "no flash of Loading…");
    assert!(!message.placeholder);
    assert!(message.body.is_some());
    assert_ne!(tick, Some(100), "no tick left for the body");
}

#[test]
fn an_unreachable_account_says_it_waits_for_the_connection() {
    let mut phone = reading(true);
    let (message, _) = expanded(&mut phone);
    assert!(message.placeholder);
    assert_eq!(
        message.status.as_deref(),
        Some("Waiting for the connection"),
        "at once: no spinner to hold back"
    );
    advance(300);
    let (message, _) = expanded(&mut phone);
    assert_eq!(
        message.status.as_deref(),
        Some("Waiting for the connection")
    );
}

#[test]
fn a_failed_body_says_a_pull_down_tries_again() {
    let mut phone = reading(false);
    let (message, _) = expanded(&mut phone);
    phone.ingest(Event::BodyFetchFailed {
        message: message.message,
        error: "connection reset.".into(),
    });
    let (message, _) = expanded(&mut phone);
    assert!(message.placeholder, "the card keeps its place");
    assert_eq!(
        message.status.as_deref(),
        Some("The body could not be downloaded: connection reset. Pull down to try again.")
    );
}

#[test]
fn a_collapsed_message_has_no_placeholder() {
    let mut phone = reading(false);
    let frame = phone.frame();
    for message in frame.reader.unwrap().messages {
        assert_eq!(message.placeholder, message.expanded);
    }
}
