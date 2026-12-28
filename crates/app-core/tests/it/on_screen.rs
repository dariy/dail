//! FLOW-9: `sync_now` fetches the mailbox on screen before its account's listing, and the
//! round does not fetch it a second time. Events come in the lane's order: an account's effects
//! run one after the other, each result ingested before the next starts.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::panic)]

use crate::support::{Mail, names};
use app_core::{
    AccountId, Command, Effect, Event, MailboxId, MailboxRole, Outcome, ProviderPreset,
    RemoteMailbox,
};

const PATHS: [&str; 4] = ["INBOX", "Archive", "Trash", "Sent"];

/// Hostinger with every mailbox fetched once and nothing in flight.
fn fetched() -> Mail {
    let mut m = Mail::hostinger();
    for path in PATHS {
        m.fetch(path, Vec::new());
    }
    assert!(m.engine.state().status.fetching.is_empty());
    m
}

fn listed(m: &mut Mail) -> Outcome {
    m.feed(Event::MailboxesListed {
        account: m.account,
        mailboxes: PATHS
            .iter()
            .map(|p| RemoteMailbox {
                path: (*p).into(),
                delimiter: Some("/".into()),
                special_use: None,
                selectable: true,
            })
            .collect(),
    })
}

/// The mailboxes `effects` fetch, in order.
fn fetches(effects: &[Effect]) -> Vec<MailboxId> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::FetchEnvelopes { mailbox, .. } => Some(*mailbox),
            _ => None,
        })
        .collect()
}

/// A second account (Gmail) with its INBOX listed and fetched: its ID and the INBOX's.
fn second_account(m: &mut Mail) -> (AccountId, MailboxId) {
    let added = m
        .run(Command::AddAccount {
            preset: ProviderPreset::Gmail,
            email: "two@gmail.com".into(),
            display_name: None,
            password: None,
            imap: None,
            smtp: None,
            login: None,
        })
        .unwrap();
    let second: AccountId = serde_json::from_value(added.receipt.data["id"].clone()).unwrap();
    m.feed(Event::MailboxesListed {
        account: second,
        mailboxes: vec![RemoteMailbox {
            path: "INBOX".into(),
            delimiter: Some("/".into()),
            special_use: None,
            selectable: true,
        }],
    });
    let inbox = m
        .engine
        .state()
        .mailboxes
        .values()
        .find(|mb| mb.account == second && mb.role == Some(MailboxRole::Inbox))
        .unwrap()
        .id;
    m.feed(Event::EnvelopesFetched {
        account: second,
        mailbox: inbox,
        uid_validity: 3,
        uid_next: Some(1),
        total: 0,
        unread: 0,
        envelopes: Vec::new(),
    });
    assert!(m.engine.state().status.fetching.is_empty());
    (second, inbox)
}

#[test]
fn sync_now_fetches_the_open_mailbox_before_the_listing_and_the_round_skips_it() {
    let mut m = fetched();
    let archive = m.mailbox("Archive");
    let opened = m.run(Command::OpenMailbox { id: archive }).unwrap();
    assert!(fetches(&opened.effects).is_empty(), "fetched just now");

    let out = m.run(Command::SyncNow { account: None }).unwrap();
    assert_eq!(fetches(&out.effects), [archive]);
    let order = names(&out.effects);
    let fetch = order.iter().position(|n| *n == "fetch_envelopes").unwrap();
    let listing = order.iter().position(|n| *n == "list_mailboxes").unwrap();
    assert!(fetch < listing, "{order:?}");
    assert_eq!(m.engine.state().status.sync[&m.account].pending, 2);

    assert_eq!(
        m.engine.state().status.sync[&m.account].early,
        [archive].into()
    );

    // The early fetch ends first, then the round fetches every other mailbox, the open one
    // not again.
    m.fetch("Archive", Vec::new());
    let round = listed(&mut m);
    let mut fetched = fetches(&round.effects);
    fetched.sort();
    let mut others: Vec<MailboxId> = ["INBOX", "Trash", "Sent"]
        .iter()
        .map(|p| m.mailbox(p))
        .collect();
    others.sort();
    assert_eq!(fetched, others);

    assert!(m.engine.state().status.sync[&m.account].early.is_empty());

    // Every fetch answered: the round is over.
    for path in ["INBOX", "Trash", "Sent"] {
        m.fetch(path, Vec::new());
    }
    let status = &m.engine.state().status;
    assert!(status.fetching.is_empty());
    assert!(!status.sync[&m.account].is_syncing());
}

#[test]
fn a_failed_early_fetch_is_fetched_by_the_round() {
    let mut m = fetched();
    let archive = m.mailbox("Archive");
    m.run(Command::OpenMailbox { id: archive }).unwrap();
    m.run(Command::SyncNow { account: None }).unwrap();
    m.feed(Event::SyncFailed {
        account: m.account,
        mailbox: Some(archive),
        error: "IMAP EXAMINE Archive failed: timeout".into(),
    });
    assert!(m.engine.state().status.sync[&m.account].early.is_empty());
    let round = listed(&mut m);
    assert_eq!(
        fetches(&round.effects)
            .iter()
            .filter(|id| **id == archive)
            .count(),
        1
    );
}

#[test]
fn a_failed_listing_forgets_the_early_fetches() {
    let mut m = fetched();
    let archive = m.mailbox("Archive");
    m.run(Command::OpenMailbox { id: archive }).unwrap();
    m.run(Command::SyncNow { account: None }).unwrap();
    m.fetch("Archive", Vec::new());
    m.feed(Event::SyncFailed {
        account: m.account,
        mailbox: None,
        error: "IMAP imap.example.com:993: connect failed".into(),
    });
    let status = &m.engine.state().status.sync[&m.account];
    assert!(status.early.is_empty());
    assert!(!status.is_syncing());
    // A later round without `sync_now` (a poll's full round) fetches it as usual.
    m.run(Command::OpenUnifiedInbox {}).unwrap();
    let round = listed(&mut m);
    assert!(fetches(&round.effects).contains(&archive));
}

#[test]
fn a_shown_mailbox_queued_after_the_listing_is_not_fetched_twice() {
    let mut m = fetched();
    let archive = m.mailbox("Archive");
    // Nothing open: `sync_now` fetches nothing early.
    let out = m.run(Command::SyncNow { account: None }).unwrap();
    assert!(fetches(&out.effects).is_empty());
    // Two minutes on, the user opens Archive: its refresh on open queues behind the listing.
    m.seed += 120;
    let opened = m.run(Command::OpenMailbox { id: archive }).unwrap();
    assert_eq!(fetches(&opened.effects), [archive]);
    let round = listed(&mut m);
    assert!(!fetches(&round.effects).contains(&archive));
}

#[test]
fn an_open_during_the_round_does_not_fetch_the_open_mailbox_again() {
    let mut m = fetched();
    let archive = m.mailbox("Archive");
    m.run(Command::OpenMailbox { id: archive }).unwrap();
    assert_eq!(
        fetches(&m.run(Command::SyncNow { account: None }).unwrap().effects),
        [archive]
    );
    // Two minutes on, the last fetch is stale, but the early fetch is still in flight: the
    // refresh on open and the round's listing leave it alone.
    m.seed += 120;
    let opened = m.run(Command::OpenMailbox { id: archive }).unwrap();
    assert!(fetches(&opened.effects).is_empty());
    m.fetch("Archive", Vec::new());
    let round = listed(&mut m);
    assert!(!fetches(&round.effects).contains(&archive));
    assert_eq!(m.engine.state().status.sync[&m.account].pending, 3);
}

#[test]
fn the_unified_inbox_fetches_each_inbox_before_its_listing() {
    let mut m = fetched();
    let (second, inbox2) = second_account(&mut m);
    let inbox = m.mailbox("INBOX");
    m.run(Command::OpenUnifiedInbox {}).unwrap();

    let out = m.run(Command::SyncNow { account: None }).unwrap();
    let mut early = fetches(&out.effects);
    early.sort();
    let mut inboxes = vec![inbox, inbox2];
    inboxes.sort();
    assert_eq!(early, inboxes);
    // Each inbox's fetch comes before its own account's listing.
    for (account, mailbox) in [(m.account, inbox), (second, inbox2)] {
        let fetch = out
            .effects
            .iter()
            .position(|e| matches!(e, Effect::FetchEnvelopes { mailbox: id, .. } if *id == mailbox))
            .unwrap();
        let listing = out
            .effects
            .iter()
            .position(|e| matches!(e, Effect::ListMailboxes { account: id, .. } if *id == account))
            .unwrap();
        assert!(fetch < listing);
    }
    m.fetch("INBOX", Vec::new());
    let round = listed(&mut m);
    assert!(!fetches(&round.effects).contains(&inbox));
}

#[test]
fn sync_now_of_another_account_fetches_nothing_early() {
    let mut m = fetched();
    let (second, _) = second_account(&mut m);
    let archive = m.mailbox("Archive");
    m.run(Command::OpenMailbox { id: archive }).unwrap();

    let out = m
        .run(Command::SyncNow {
            account: Some(second),
        })
        .unwrap();
    assert!(fetches(&out.effects).is_empty());
    assert!(matches!(
        out.effects.first(),
        Some(Effect::ListMailboxes { account, .. }) if *account == second
    ));
    assert!(!m.engine.state().status.fetching.contains(&archive));
}

#[test]
fn a_mailbox_never_fetched_waits_for_the_listing() {
    let mut m = Mail::hostinger();
    let archive = m.mailbox("Archive");
    // The first round: Archive's fetch fails, so no UIDVALIDITY is known; the rest arrive.
    m.feed(Event::SyncFailed {
        account: m.account,
        mailbox: Some(archive),
        error: "IMAP EXAMINE Archive failed: timeout".into(),
    });
    for path in ["INBOX", "Trash", "Sent"] {
        m.fetch(path, Vec::new());
    }
    assert!(m.engine.state().status.fetching.is_empty());
    assert_eq!(m.engine.state().mailboxes[&archive].uid_validity, None);
    m.run(Command::OpenMailbox { id: archive }).unwrap();
    // The refresh on open's fetch fails too.
    m.feed(Event::SyncFailed {
        account: m.account,
        mailbox: Some(archive),
        error: "IMAP EXAMINE Archive failed: timeout".into(),
    });
    assert!(!m.engine.state().status.sync[&m.account].is_syncing());

    let out = m.run(Command::SyncNow { account: None }).unwrap();
    assert!(fetches(&out.effects).is_empty());
    assert!(names(&out.effects).contains(&"list_mailboxes"));
    let round = listed(&mut m);
    assert!(fetches(&round.effects).contains(&archive));
}
