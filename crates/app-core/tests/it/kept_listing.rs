//! The thread list's rows kept between navigations (FLOW-20): `open_thread` and
//! `select_threads` reuse them, and every input that changes what they depend on (new mail, a
//! flag under a filter, a body under the attachments filter, a search, a filter, another
//! mailbox) lists them again. In debug builds the engine checks every reuse against a fresh
//! listing, so these tests also catch a stale reuse in the steps between.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::panic)]

use crate::support::{Mail, T0, mail};
use app_core::{Command, Effect, Event, MailboxId, ThreadId, listing};

/// Ten read INBOX threads, UIDs 1 to 10 (newest first in the list), and the mailbox open.
fn inbox() -> (Mail, MailboxId) {
    let mut m = Mail::hostinger();
    let inbox = m.mailbox("INBOX");
    m.fetch(
        "INBOX",
        (1..=10)
            .map(|uid| mail(uid, &format!("m{uid}@x"), None, &format!("S{uid}"), true))
            .collect(),
    );
    m.run(Command::OpenMailbox { id: inbox }).unwrap();
    (m, inbox)
}

fn thread(m: &Mail, path: &str, uid: u32) -> ThreadId {
    m.thread_of(m.message(path, uid))
}

/// The UIDs of the pre-loads (class `soon`) in `effects`, in order.
fn preloaded(effects: &[Effect]) -> Vec<u32> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::FetchBody {
                uid,
                class: app_core::EffectClass::Soon,
                ..
            } => Some(*uid),
            _ => None,
        })
        .collect()
}

fn select(m: &mut Mail, thread: ThreadId) -> Vec<u32> {
    let out = m.run(Command::SelectThreads { ids: vec![thread] }).unwrap();
    preloaded(&out.effects)
}

fn open_thread(m: &mut Mail, thread: ThreadId) -> Vec<u32> {
    let out = m.run(Command::OpenThread { id: thread }).unwrap();
    preloaded(&out.effects)
}

fn select_uid(m: &mut Mail, path: &str, uid: u32) -> Vec<u32> {
    let thread = thread(m, path, uid);
    select(m, thread)
}

fn open_uid(m: &mut Mail, path: &str, uid: u32) -> Vec<u32> {
    let thread = thread(m, path, uid);
    open_thread(m, thread)
}

#[test]
fn navigating_one_list_preloads_as_before() {
    let (mut m, _) = inbox();
    // Opening the mailbox pre-loaded UIDs 10, 9, 8. UID 6 is row 4.
    assert_eq!(select_uid(&mut m, "INBOX", 6), vec![6, 5, 7, 4, 3]);
    // UID 2 opens in front; UID 1 below is the one new pre-load (3 is in flight).
    assert_eq!(open_uid(&mut m, "INBOX", 2), vec![1]);
    m.run(Command::CloseThread {}).unwrap();
    // Moving to UID 2 dropped the pre-loads of UIDs 7 to 4 (ADR 0018); going up to UID 3 asks
    // again for those ahead of it. UID 2 is in flight, UID 3 still pre-loading.
    assert_eq!(select_uid(&mut m, "INBOX", 3), vec![4, 5, 6]);
}

#[test]
fn new_mail_is_in_the_next_navigation() {
    let (mut m, inbox) = inbox();
    // The last row, UID 1: nothing below it, UID 2 behind.
    let last = thread(&m, "INBOX", 1);
    assert_eq!(select(&mut m, last), vec![1, 2]);
    // A message dated before UID 1 arrives: it is the new last row.
    let mut older = mail(11, "m11@x", None, "S11", true);
    older.date_ms = T0 - 86_400_000 + 500;
    m.feed(Event::EnvelopesFetched {
        account: m.account,
        mailbox: inbox,
        uid_validity: 7,
        uid_next: Some(12),
        total: 11,
        unread: 0,
        envelopes: vec![older],
    });
    assert_eq!(listing::visible_threads(m.engine.state()).len(), 11);
    assert_eq!(select(&mut m, last), vec![11]);
}

#[test]
fn a_flag_change_under_the_unread_filter_is_in_the_next_navigation() {
    let (mut m, _) = inbox();
    let (t3, t5, t7) = (
        thread(&m, "INBOX", 3),
        thread(&m, "INBOX", 5),
        thread(&m, "INBOX", 7),
    );
    m.run(Command::MarkUnread {
        ids: vec![t3, t7],
        messages: Vec::new(),
    })
    .unwrap();
    m.run(Command::SetListFilter {
        unread: Some(true),
        starred: None,
        attachments: None,
    })
    .unwrap();
    assert_eq!(listing::visible_threads(m.engine.state()), vec![t7, t3]);
    assert_eq!(select(&mut m, t7), vec![7, 3]);
    // UID 5 becomes unread: it is listed between them now.
    m.run(Command::MarkUnread {
        ids: vec![t5],
        messages: Vec::new(),
    })
    .unwrap();
    assert_eq!(select(&mut m, t7), vec![5]);
    // Read again, it leaves the list: below UID 7 is UID 3 again (in flight already).
    m.run(Command::MarkRead {
        ids: vec![t5],
        messages: Vec::new(),
    })
    .unwrap();
    assert_eq!(listing::visible_threads(m.engine.state()), vec![t7, t3]);
    assert!(select(&mut m, t3).is_empty());
}

#[test]
fn a_body_under_the_attachments_filter_is_in_the_next_navigation() {
    let mut m = Mail::hostinger();
    let inbox = m.mailbox("INBOX");
    m.fetch(
        "INBOX",
        (1..=10)
            .map(|uid| {
                let mut envelope = mail(uid, &format!("m{uid}@x"), None, &format!("S{uid}"), true);
                envelope.has_attachments = uid == 3;
                envelope
            })
            .collect(),
    );
    m.run(Command::SetListFilter {
        unread: None,
        starred: None,
        attachments: Some(true),
    })
    .unwrap();
    m.run(Command::OpenMailbox { id: inbox }).unwrap();
    let t3 = thread(&m, "INBOX", 3);
    assert_eq!(listing::visible_threads(m.engine.state()), vec![t3]);
    // Opening the mailbox pre-loaded UID 3.
    assert!(select(&mut m, t3).is_empty());
    // UID 7's body turns out to have an attachment: it is listed above UID 3.
    m.feed(Event::BodyFetched {
        message: m.message("INBOX", 7),
        blob: "ab".repeat(32),
        has_attachments: true,
        snippet: None,
    });
    let t7 = thread(&m, "INBOX", 7);
    assert_eq!(listing::visible_threads(m.engine.state()), vec![t7, t3]);
    // Its body is fetched, so nothing is left to pre-load; checking every row sees both.
    assert!(select(&mut m, t3).is_empty());
    m.run(Command::CheckThreads { ids: Vec::new() }).unwrap();
    assert_eq!(m.engine.state().view.checked, vec![t7, t3]);
}

#[test]
fn a_body_without_the_attachments_filter_keeps_the_rows() {
    let (mut m, _) = inbox();
    assert_eq!(select_uid(&mut m, "INBOX", 6), vec![6, 5, 7, 4, 3]);
    m.feed(Event::BodyFetched {
        message: m.message("INBOX", 6),
        blob: "ab".repeat(32),
        has_attachments: true,
        snippet: None,
    });
    m.feed(Event::BodyFetchFailed {
        message: m.message("INBOX", 5),
        error: "gone".into(),
    });
    // The rows are the same; below UID 4, UID 3 is in flight and UIDs 2 and 1 are new.
    assert_eq!(select_uid(&mut m, "INBOX", 4), vec![2, 1]);
}

#[test]
fn a_search_a_filter_and_another_mailbox_list_their_own_rows() {
    let (mut m, _) = inbox();
    m.fetch(
        "Archive",
        (21..=25)
            .map(|uid| mail(uid, &format!("m{uid}@x"), None, &format!("A{uid}"), true))
            .collect(),
    );
    assert_eq!(select_uid(&mut m, "INBOX", 6), vec![6, 5, 7, 4, 3]);
    // A search for one subject: its only row.
    m.run(Command::SetSearch {
        query: "subject:S2".into(),
    })
    .unwrap();
    let t2 = thread(&m, "INBOX", 2);
    assert_eq!(listing::visible_threads(m.engine.state()), vec![t2]);
    assert_eq!(select(&mut m, t2), vec![2]);
    m.run(Command::ClearSearch {}).unwrap();
    // The starred filter: no rows, nothing to pre-load around.
    m.run(Command::SetListFilter {
        unread: None,
        starred: Some(true),
        attachments: None,
    })
    .unwrap();
    assert!(listing::visible_threads(m.engine.state()).is_empty());
    assert!(select_uid(&mut m, "INBOX", 1).is_empty());
    m.run(Command::SetListFilter {
        unread: None,
        starred: Some(false),
        attachments: None,
    })
    .unwrap();
    // Archive: UID 23 is its row 2, between 24 above and 22, 21 below.
    let archive = m.mailbox("Archive");
    let opened = m.run(Command::OpenMailbox { id: archive }).unwrap();
    assert_eq!(preloaded(&opened.effects), vec![25, 24, 23]);
    assert_eq!(select_uid(&mut m, "Archive", 22), vec![22, 21]);
}

#[test]
fn opening_a_list_lists_it_once_for_the_navigation_after() {
    let mut m = Mail::hostinger();
    let inbox = m.mailbox("INBOX");
    m.fetch(
        "INBOX",
        (1..=10)
            .map(|uid| mail(uid, &format!("m{uid}@x"), None, &format!("S{uid}"), true))
            .collect(),
    );
    let before = m.engine.listing_builds();
    m.run(Command::OpenMailbox { id: inbox }).unwrap();
    assert_eq!(m.engine.listing_builds(), before + 1);
    // The open's pre-load listed the rows: the navigation after it reuses them.
    open_uid(&mut m, "INBOX", 6);
    select_uid(&mut m, "INBOX", 5);
    assert_eq!(m.engine.listing_builds(), before + 1);
    // The unified inbox is another list (another key), then kept the same way.
    m.run(Command::OpenUnifiedInbox {}).unwrap();
    assert_eq!(m.engine.listing_builds(), before + 2);
    select_uid(&mut m, "INBOX", 4);
    assert_eq!(m.engine.listing_builds(), before + 2);
}

#[test]
fn a_body_and_its_persistence_keep_the_rows() {
    let (mut m, _) = inbox();
    select_uid(&mut m, "INBOX", 6);
    let built = m.engine.listing_builds();
    // What the runtime sends back after a pre-load: the body, then the store's answer to its
    // `persist_state`; and other bookkeeping that cannot change a row.
    m.feed(Event::BodyFetched {
        message: m.message("INBOX", 6),
        blob: "ab".repeat(32),
        has_attachments: false,
        snippet: Some("Hello".into()),
    });
    m.feed(Event::Persisted {});
    m.feed(Event::PersistFailed {
        error: "disk full".into(),
    });
    m.feed(Event::Persisted {});
    m.feed(Event::NetworkChanged { metered: false });
    assert_eq!(select_uid(&mut m, "INBOX", 4), vec![2, 1]);
    assert_eq!(m.engine.listing_builds(), built);
    // New mail is not bookkeeping: the next navigation lists again.
    m.fetch("INBOX", vec![mail(11, "m11@x", None, "S11", true)]);
    select_uid(&mut m, "INBOX", 3);
    assert_eq!(m.engine.listing_builds(), built + 1);
}
