//! Scale: a 100k-message mailbox through the engine. Ignored by default (it is a measurement,
//! not a check of behaviour); run it in release mode:
//! `cargo test -p app-core --release --test it scale -- --ignored --nocapture`. Each step must
//! stay within a generous budget, so that a regression of an order of magnitude fails.

// reason: helpers outside `#[test]` fns may panic, and a measurement prints its results.
#![allow(clippy::unwrap_used, clippy::print_stderr)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::support::{Mail, mail};
use app_core::{Command, Event, listing};

const MESSAGES: u32 = 100_000;

fn timed<T>(what: &str, budget: Duration, f: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let value = std::hint::black_box(f());
    let took = start.elapsed();
    eprintln!("{what}: {took:?} (budget {budget:?})");
    assert!(took <= budget, "{what} took {took:?}, budget {budget:?}");
    value
}

#[test]
#[ignore = "a measurement: run with --release --ignored"]
fn a_100k_mailbox() {
    let mut m = Mail::hostinger();
    let inbox = m.mailbox("INBOX");
    // Every 4th message is a reply to the one before it.
    let envelopes = |uids: std::ops::RangeInclusive<u32>| {
        uids.map(|uid| {
            let parent = (uid % 4 == 0).then(|| format!("m{}@x", uid - 1));
            mail(
                uid,
                &format!("m{uid}@x"),
                parent.as_deref(),
                &format!("Subject {}", uid / 4),
                true,
            )
        })
        .collect::<Vec<_>>()
    };
    let newest = envelopes(MESSAGES / 2 + 1..=MESSAGES);
    timed("first fetch of 50k", Duration::from_secs(2), || {
        m.feed(Event::EnvelopesFetched {
            account: m.account,
            mailbox: inbox,
            uid_validity: 7,
            uid_next: Some(MESSAGES + 1),
            total: MESSAGES,
            unread: 0,
            envelopes: newest,
        })
    });
    timed(
        "1000 backfill batches of 50",
        Duration::from_secs(40),
        || {
            for batch in 0..1000_u32 {
                let high = MESSAGES / 2 - batch * 50;
                m.feed(Event::OlderFetched {
                    account: m.account,
                    mailbox: inbox,
                    uid_validity: 7,
                    envelopes: envelopes(high - 49..=high),
                    complete: high == 50,
                });
            }
        },
    );
    assert_eq!(
        listing::history(m.engine.state(), inbox).unwrap().cached,
        MESSAGES
    );
    let account = m.account;
    timed(
        "indexing 100k messages for threading",
        Duration::from_secs(2),
        || app_core::threading::Threader::new(account, m.engine.state().messages.values()),
    );
    timed(
        "the history of the mailbox",
        Duration::from_millis(500),
        || listing::history(m.engine.state(), inbox),
    );
    m.run(Command::OpenMailbox { id: inbox }).unwrap();
    let threads = timed("visible threads", Duration::from_millis(500), || {
        listing::visible_threads(m.engine.state())
    });
    assert!(threads.len() > MESSAGES as usize / 2);
    timed("summaries of one screen", Duration::from_millis(50), || {
        threads
            .iter()
            .take(50)
            .map(|t| {
                listing::ThreadSummary::of(m.engine.state(), &m.engine.state().threads[t]).unread
            })
            .sum::<usize>()
    });
    timed(
        "an incremental fetch of 10",
        Duration::from_millis(500),
        || {
            m.feed(Event::EnvelopesFetched {
                account: m.account,
                mailbox: inbox,
                uid_validity: 7,
                uid_next: Some(MESSAGES + 11),
                total: MESSAGES + 10,
                unread: 0,
                envelopes: envelopes(MESSAGES + 1..=MESSAGES + 10),
            })
        },
    );
}

/// FLOW-20: the rows of a 20k-thread list are listed once, not on every `open_thread`.
#[test]
#[ignore = "a measurement: run with --release --ignored"]
fn opens_in_a_20k_thread_list() {
    const THREADS: u32 = 20_000;
    let mut m = Mail::hostinger();
    let inbox = m.mailbox("INBOX");
    m.feed(Event::EnvelopesFetched {
        account: m.account,
        mailbox: inbox,
        uid_validity: 7,
        uid_next: Some(THREADS + 1),
        total: THREADS,
        unread: 0,
        envelopes: (1..=THREADS)
            .map(|uid| mail(uid, &format!("m{uid}@x"), None, &format!("S{uid}"), true))
            .collect(),
    });
    timed("open_mailbox at 20k", Duration::from_millis(100), || {
        m.run(Command::OpenMailbox { id: inbox }).unwrap()
    });
    let rows = timed("visible threads at 20k", Duration::from_millis(100), || {
        listing::visible_threads(m.engine.state())
    });
    assert_eq!(rows.len(), THREADS as usize);
    // The open's listing is kept: the first open_thread reuses it too.
    timed(
        "the first open_thread (1 ms)",
        Duration::from_millis(1),
        || m.run(Command::OpenThread { id: rows[0] }).unwrap(),
    );
    const OPENS: u32 = 200;
    timed(
        "200 open_thread down the list (1 ms each)",
        Duration::from_millis(u64::from(OPENS)),
        || {
            for row in rows.iter().skip(1).take(OPENS as usize) {
                m.run(Command::OpenThread { id: *row }).unwrap();
            }
        },
    );
    // What the runtime answers between opens: each body, then the store's `persisted`.
    let thread_messages: Vec<_> = rows
        .iter()
        .skip(OPENS as usize + 1)
        .take(OPENS as usize)
        .map(|row| (*row, m.engine.state().threads[row].messages[0]))
        .collect();
    timed(
        "200 × (open_thread, body_fetched, persisted) (1 ms each)",
        Duration::from_millis(u64::from(OPENS)),
        || {
            for (row, message) in &thread_messages {
                m.run(Command::OpenThread { id: *row }).unwrap();
                m.feed(Event::BodyFetched {
                    message: *message,
                    blob: "ab".repeat(32),
                    has_attachments: false,
                    snippet: None,
                });
                m.feed(Event::Persisted {});
            }
        },
    );
    timed(
        "200 select_threads up the list (1 ms each)",
        Duration::from_millis(u64::from(OPENS)),
        || {
            for row in rows.iter().take(OPENS as usize).rev() {
                m.run(Command::SelectThreads { ids: vec![*row] }).unwrap();
            }
        },
    );
}

/// FLOW-19 (ADR 0019): publishing a state of 20k messages after one body arrived. The published
/// state shares everything but the entry the input wrote.
#[test]
#[ignore = "a measurement: run with --release --ignored"]
fn a_20k_publication() {
    const COUNT: u32 = 20_000;
    const BODIES: usize = 200;
    let mut m = Mail::hostinger();
    let inbox = m.mailbox("INBOX");
    m.feed(Event::EnvelopesFetched {
        account: m.account,
        mailbox: inbox,
        uid_validity: 7,
        uid_next: Some(COUNT + 1),
        total: COUNT,
        unread: 0,
        envelopes: (1..=COUNT)
            .map(|uid| mail(uid, &format!("m{uid}@x"), None, &format!("S{uid}"), true))
            .collect(),
    });
    let ids: Vec<_> = m.engine.state().messages.keys().copied().collect();
    let mut published = Arc::new(m.engine.state().clone());
    timed(
        "200 × (body_fetched, publish) (1 ms each)",
        Duration::from_millis(BODIES as u64),
        || {
            for id in ids.iter().step_by(COUNT as usize / BODIES) {
                m.feed(Event::BodyFetched {
                    message: *id,
                    blob: "ab".repeat(32),
                    has_attachments: false,
                    snippet: None,
                });
                if m.engine.state().changed_since(&published) {
                    published = Arc::new(m.engine.state().clone());
                }
            }
        },
    );
}
