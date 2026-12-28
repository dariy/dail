//! ADR 0019 (FLOW-19): a clone of the state shares `messages` and `threads` until one side
//! writes, and `AppState::changed_since` tells a session whether there is something to publish.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::panic)]

use app_core::{Command, Engine, Event, ReplayInput, UidFlags, replay};

use crate::support::{Mail, ctx, mail};

fn two_messages() -> Mail {
    let mut m = Mail::hostinger();
    m.fetch(
        "INBOX",
        vec![
            mail(1, "a@x", None, "Lunch", false),
            mail(2, "b@x", None, "Plans", false),
        ],
    );
    m
}

#[test]
fn a_body_copies_one_entry_and_the_published_state_stays() {
    let mut m = two_messages();
    let (one, two) = (m.message("INBOX", 1), m.message("INBOX", 2));
    let published = m.engine.state().clone();
    let before = serde_json::to_value(&published).unwrap();
    assert!(!m.engine.state().changed_since(&published));

    m.feed(Event::BodyFetched {
        message: one,
        blob: "ab".repeat(32),
        has_attachments: false,
        snippet: Some("At noon?".to_owned()),
    });
    let state = m.engine.state();
    assert!(state.changed_since(&published));
    assert_eq!(serde_json::to_value(&published).unwrap(), before);
    assert!(!std::ptr::eq(
        &state.messages[&one],
        &published.messages[&one]
    ));
    assert!(std::ptr::eq(
        &state.messages[&two],
        &published.messages[&two]
    ));
    assert!(
        state.threads.ptr_eq(&published.threads),
        "a body leaves the thread as it is"
    );
}

#[test]
fn an_input_that_changes_nothing_is_nothing_to_publish() {
    let mut m = two_messages();
    let thread = m.thread_of(m.message("INBOX", 1));
    m.run(Command::OpenThread { id: thread }).unwrap();
    let published = m.engine.state().clone();
    m.run(Command::GetThread {
        id: thread,
        include_body: false,
        rich_body: false,
    })
    .unwrap();
    m.run(Command::GetSettings {}).unwrap();
    m.feed(Event::Persisted {});
    m.feed(Event::NetworkChanged { metered: false });
    assert!(!m.engine.state().changed_since(&published));
}

/// A resync that finds every flag as cached writes no message.
#[test]
fn a_resync_without_a_change_copies_no_message() {
    let mut m = two_messages();
    let published = m.engine.state().clone();
    let flags = published
        .messages
        .values()
        .map(|e| UidFlags {
            uid: e.uid,
            flags: e.flags,
        })
        .collect();
    let resync = |flags| Event::FlagsChanged {
        account: published.messages.values().next().unwrap().account,
        mailbox: published.messages.values().next().unwrap().mailbox,
        uid_validity: 7,
        from_uid: 1,
        to_uid: 2,
        flags,
        existing: None,
        vanished: None,
        highest_modseq: None,
    };
    m.feed(resync(flags));
    assert!(m.engine.state().messages.ptr_eq(&published.messages));
    // One of the two is gone: that is a write.
    m.feed(resync(Vec::new()));
    assert!(!m.engine.state().messages.ptr_eq(&published.messages));
}

/// Over every replay log: a state that differs from the published one is never missed.
#[test]
fn every_change_of_the_replay_logs_is_seen() {
    let dir = std::env::var_os("CARGO_MANIFEST_DIR")
        .map_or_else(
            || std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
            std::path::PathBuf::from,
        )
        .join("tests/replay");
    let (mut changed, mut quiet) = (0, 0);
    for entry in std::fs::read_dir(dir).unwrap() {
        let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        let mut engine = Engine::default();
        for (line, record) in replay::parse_log(&text).unwrap() {
            let published = engine.state().clone();
            let ctx = record.ctx(line);
            // A refused input is in the logs on purpose.
            let _ = match record.input {
                ReplayInput::Command(cmd) => engine.dispatch(cmd, &ctx),
                ReplayInput::Event(event) => engine.ingest(event, &ctx),
            };
            let seen = engine.state().changed_since(&published);
            if *engine.state() == published {
                quiet += usize::from(!seen);
            } else {
                assert!(seen, "line {line} changed the state");
                changed += 1;
            }
        }
    }
    assert!(
        changed > 100 && quiet > 10,
        "{changed} changed, {quiet} quiet"
    );
}

/// A preview runs on a clone, which shares the mail with the engine: the engine keeps its own.
#[test]
fn a_preview_does_not_write_through() {
    let m = two_messages();
    let thread = m.thread_of(m.message("INBOX", 1));
    let before = m.engine.state().clone();
    let preview = m
        .engine
        .preview(
            Command::Star {
                ids: vec![thread],
                messages: Vec::new(),
            },
            &ctx(99),
        )
        .unwrap();
    assert!(!preview.changes.is_empty());
    assert!(!m.engine.state().changed_since(&before));
}
