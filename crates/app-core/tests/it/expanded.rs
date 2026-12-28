//! `expand_messages` / `collapse_messages`: which messages of the open thread the reader shows
//! expanded.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used)]

use crate::support::{Mail, mail};
use app_core::{Command, CoreError, Effect, Event, listing};
use serde_json::json;

/// INBOX: a read message and its unread reply (one thread), and a read single.
fn opened() -> (Mail, [app_core::MessageId; 2]) {
    let mut m = Mail::hostinger();
    m.fetch(
        "INBOX",
        vec![
            mail(1, "a@x", None, "Plans", true),
            mail(2, "b@x", Some("a@x"), "Re: Plans", true),
            mail(3, "c@x", None, "Lunch", true),
        ],
    );
    let (first, reply) = (m.message("INBOX", 1), m.message("INBOX", 2));
    m.run(Command::OpenThread {
        id: m.thread_of(first),
    })
    .unwrap();
    (m, [first, reply])
}

/// The `FetchBody` effects: message, and whether it is a pre-load (not interactive).
fn fetches(effects: &[Effect]) -> Vec<(app_core::MessageId, bool)> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::FetchBody { message, class, .. } => {
                Some((*message, *class != app_core::EffectClass::Interactive))
            }
            _ => None,
        })
        .collect()
}

fn expanded(m: &Mail, message: app_core::MessageId) -> bool {
    let state = m.engine.state();
    let envelope = &state.messages[&message];
    listing::is_expanded(state, &state.threads[&envelope.thread], envelope)
}

#[test]
fn by_default_unread_messages_and_the_newest_are_expanded() {
    let (mut m, [first, reply]) = opened();
    assert!(!expanded(&m, first), "read and older");
    assert!(expanded(&m, reply), "newest");
    m.run(Command::MarkUnread {
        ids: vec![],
        messages: vec![first],
    })
    .unwrap();
    assert!(expanded(&m, first), "unread");
}

#[test]
fn messages_expand_and_collapse_one_by_one_or_all_at_once() {
    let (mut m, [first, reply]) = opened();
    let outcome = m.run(Command::ExpandMessages { ids: vec![first] }).unwrap();
    assert_eq!(
        outcome.receipt.data,
        json!({"messages": [first], "expanded": true})
    );
    // Its body, pre-loaded by the open, is now wanted in the foreground (FLOW-3).
    assert_eq!(fetches(&outcome.effects), [(first, false)]);
    assert!(expanded(&m, first));
    let collapsed = m.run(Command::CollapseMessages { ids: vec![] }).unwrap();
    assert!(collapsed.effects.is_empty(), "collapsing fetches nothing");
    assert!(
        !expanded(&m, first) && !expanded(&m, reply),
        "all collapsed"
    );
    let all = m.run(Command::ExpandMessages { ids: vec![] }).unwrap();
    assert!(expanded(&m, first) && expanded(&m, reply));
    // Every missing body, newest first.
    assert_eq!(fetches(&all.effects), [(reply, false), (first, false)]);
    // View commands: not recorded in history.
    assert_eq!(
        app_core::CommandName::ExpandMessages.kind(),
        app_core::CommandKind::View
    );
    assert!(outcome.receipt.undo_label.is_none());
}

#[test]
fn expanding_a_message_with_its_body_fetches_nothing() {
    let (mut m, [first, _]) = opened();
    m.feed(Event::BodyFetched {
        message: first,
        blob: "b".repeat(64),
        has_attachments: false,
        snippet: None,
    });
    let outcome = m.run(Command::ExpandMessages { ids: vec![first] }).unwrap();
    assert!(outcome.effects.is_empty());
    assert!(expanded(&m, first));
}

#[test]
fn another_thread_or_closing_starts_over() {
    let (mut m, [first, _]) = opened();
    m.run(Command::ExpandMessages { ids: vec![first] }).unwrap();
    // Opening the same thread again keeps it.
    m.run(Command::OpenThread {
        id: m.thread_of(first),
    })
    .unwrap();
    assert!(expanded(&m, first));
    let lunch = m.message("INBOX", 3);
    m.run(Command::OpenThread {
        id: m.thread_of(lunch),
    })
    .unwrap();
    assert!(m.engine.state().view.expanded.is_empty());
    m.run(Command::OpenThread {
        id: m.thread_of(first),
    })
    .unwrap();
    m.run(Command::ExpandMessages { ids: vec![first] }).unwrap();
    m.run(Command::CloseThread {}).unwrap();
    assert!(m.engine.state().view.expanded.is_empty());
}

#[test]
fn only_messages_of_the_open_thread() {
    let (mut m, [first, _]) = opened();
    let lunch = m.message("INBOX", 3);
    let err = m
        .run(Command::CollapseMessages { ids: vec![lunch] })
        .unwrap_err();
    assert!(matches!(err, CoreError::InvalidArgument { ref field, .. } if field == "ids"));
    m.run(Command::CloseThread {}).unwrap();
    let err = m
        .run(Command::ExpandMessages { ids: vec![first] })
        .unwrap_err();
    assert!(
        matches!(&err, CoreError::InvalidArgument { reason, .. } if reason.contains("no conversation")),
        "{err:?}"
    );
}

#[test]
fn a_message_shows_its_html_until_the_plain_text_is_asked_for() {
    use app_core::BodyFormat::{Html, Plain};
    let (mut m, [first, reply]) = opened();
    let plain = |m: &Mail| m.engine.state().view.plain_text.clone();
    let show = |message, format| Command::ShowBodyAs { message, format };
    assert!(plain(&m).is_empty());
    let outcome = m.run(show(first, Plain)).unwrap();
    assert_eq!(
        outcome.receipt.data,
        json!({"message": first, "format": "plain"})
    );
    assert!(outcome.effects.is_empty() && outcome.receipt.undo_label.is_none());
    assert_eq!(plain(&m), [first].into());
    m.run(show(reply, Plain)).unwrap();
    m.run(show(first, Html)).unwrap();
    assert_eq!(plain(&m), [reply].into());

    // Another thread, or closing, starts over.
    let lunch = m.message("INBOX", 3);
    let err = m.run(show(lunch, Plain)).unwrap_err();
    assert!(matches!(err, CoreError::InvalidArgument { ref field, .. } if field == "message"));
    m.run(Command::OpenThread {
        id: m.thread_of(lunch),
    })
    .unwrap();
    assert!(plain(&m).is_empty());
    m.run(show(lunch, Plain)).unwrap();
    m.run(Command::CloseThread {}).unwrap();
    assert!(plain(&m).is_empty());
    let err = m.run(show(lunch, Plain)).unwrap_err();
    assert!(matches!(err, CoreError::InvalidArgument { ref field, .. } if field == "message"));
}
