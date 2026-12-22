//! The pull spinner (FLOW-8): it answers the user's pull only, until what the screen shows is
//! fresh or 15 s pass. Background sync shows in the top bar's subtitle only.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used)]

use app_core::{AccountId, BodyState, Command, Event, MailboxId, RemoteMailbox, ThreadId};
use app_mobile::UiEvent;

use crate::support::{Phone, advance, inbox_of, synced_state};

fn list_spins(phone: &mut Phone) -> bool {
    phone.frame().list.unwrap().refreshing
}

fn account(phone: &Phone) -> AccountId {
    *phone.state().accounts.keys().next().unwrap()
}

/// The account's listing answers with its mailboxes: the round fetches each.
fn listed(phone: &mut Phone) {
    let account = account(phone);
    let mailboxes = phone
        .state()
        .mailboxes
        .values()
        .map(|m| RemoteMailbox {
            path: m.path.clone(),
            delimiter: Some("/".into()),
            special_use: m.role,
            selectable: true,
        })
        .collect();
    phone.ingest(Event::MailboxesListed { account, mailboxes });
}

fn fetched(phone: &mut Phone, mailbox: MailboxId) {
    let account = account(phone);
    let m = &phone.state().mailboxes[&mailbox];
    let (uid_validity, uid_next, total, unread) =
        (m.uid_validity.unwrap_or(1), m.uid_next, m.total, m.unread);
    phone.ingest(Event::EnvelopesFetched {
        account,
        mailbox,
        uid_validity,
        uid_next,
        total,
        unread,
        envelopes: Vec::new(),
    });
}

fn syncing(phone: &Phone) -> bool {
    phone.state().status.sync.values().any(|s| s.is_syncing())
}

#[test]
fn a_poll_does_not_turn_the_spinner() {
    let mut phone = Phone::inbox(360, 800);
    let due = phone.state().status.next_poll_ms.unwrap();
    phone.ingest(Event::Tick { now_ms: due });
    assert!(syncing(&phone), "the poll has a step pending");
    let frame = phone.frame();
    assert!(!frame.list.unwrap().refreshing);
    assert_eq!(
        frame.top_bar.subtitle.as_deref(),
        Some("⟳ loading new mail · Inbox"),
        "the subtitle shows it"
    );
}

#[test]
fn a_sync_the_user_did_not_pull_does_not_turn_the_spinner() {
    let mut phone = Phone::inbox(360, 800);
    phone.dispatch(Command::SyncNow { account: None });
    assert!(syncing(&phone));
    assert!(!list_spins(&mut phone));
}

#[test]
fn a_pull_turns_the_spinner_until_the_open_mailbox_is_fetched() {
    let mut phone = Phone::inbox(360, 800);
    let (inbox, _) = inbox_of(phone.state());
    phone.event(UiEvent::Refresh);
    // FLOW-9: the inbox's fetch runs first, then the listing (the lane's order).
    assert!(phone.state().status.fetching.contains(&inbox));
    assert!(list_spins(&mut phone), "the inbox is being fetched");
    fetched(&mut phone, inbox);
    assert!(syncing(&phone), "the listing is still on its way");
    assert!(!list_spins(&mut phone), "the inbox on screen is fresh");
    listed(&mut phone);
    assert!(
        !phone.state().status.fetching.is_empty(),
        "other mailboxes are being fetched"
    );
    assert!(!list_spins(&mut phone), "and it stays off");
}

#[test]
fn a_failed_fetch_of_the_open_mailbox_stops_the_spinner() {
    let mut phone = Phone::inbox(360, 800);
    let (inbox, _) = inbox_of(phone.state());
    let account = account(&phone);
    phone.event(UiEvent::Refresh);
    assert!(list_spins(&mut phone));
    phone.ingest(Event::SyncFailed {
        account,
        mailbox: Some(inbox),
        error: "connection reset".into(),
    });
    assert!(!list_spins(&mut phone));
}

/// Offline: each sync step in flight fails, in the lane's order (FLOW-9: the open mailbox's
/// fetch, then the listing).
fn offline(phone: &mut Phone, error: &str) {
    let account = account(phone);
    let fetching: Vec<MailboxId> = phone.state().status.fetching.iter().copied().collect();
    for mailbox in fetching {
        phone.ingest(Event::SyncFailed {
            account,
            mailbox: Some(mailbox),
            error: error.into(),
        });
    }
    phone.ingest(Event::SyncFailed {
        account,
        mailbox: None,
        error: error.into(),
    });
}

#[test]
fn a_failed_listing_stops_the_spinner() {
    let mut phone = Phone::inbox(360, 800);
    phone.event(UiEvent::Refresh);
    assert!(list_spins(&mut phone));
    offline(&mut phone, "connection reset");
    assert!(!syncing(&phone));
    assert!(!list_spins(&mut phone), "the round ended without a fetch");
}

#[test]
fn the_unified_inbox_spins_until_its_inboxes_are_fetched() {
    let mut phone = Phone::inbox(360, 800);
    let (inbox, _) = inbox_of(phone.state());
    phone.dispatch(Command::OpenUnifiedInbox {});
    phone.event(UiEvent::Refresh);
    assert!(list_spins(&mut phone));
    fetched(&mut phone, inbox);
    assert!(!list_spins(&mut phone));
    listed(&mut phone);
    assert!(!list_spins(&mut phone));
}

#[test]
fn the_spinner_stops_after_15_seconds() {
    let mut phone = Phone::inbox(360, 800);
    phone.event(UiEvent::Refresh);
    let frame = phone.frame();
    assert!(frame.list.unwrap().refreshing);
    assert_eq!(frame.next_tick_ms, Some(15_000), "a tick at the cap");
    advance(14_999);
    assert!(list_spins(&mut phone));
    advance(1);
    let frame = phone.frame();
    assert!(!frame.list.unwrap().refreshing, "nothing came: the cap");
    assert_ne!(
        frame.next_tick_ms,
        Some(50),
        "no tick for a spinner that stopped"
    );
}

/// A tablet with the newest thread open, none of its bodies downloaded yet.
fn reading() -> (Phone, ThreadId) {
    let mut state = synced_state();
    state.settings.stale_secs = 86_400;
    let (inbox, threads) = inbox_of(&state);
    for id in state.threads[&threads[0]].messages.clone() {
        state.messages.get_mut(&id).unwrap().body = BodyState::NotFetched;
    }
    let mut phone = Phone::new(state, 1280, 800);
    phone.dispatch(Command::OpenMailbox { id: inbox });
    phone.dispatch(Command::OpenThread { id: threads[0] });
    (phone, threads[0])
}

#[test]
fn a_reload_turns_the_reader_spinner_until_its_bodies_end() {
    let (mut phone, thread) = reading();
    let reader = phone.frame().reader.unwrap();
    assert!(!reader.refreshing, "opening a message is no pull");
    assert!(
        !phone.frame().list.unwrap().refreshing,
        "nor does the list spin"
    );
    phone.tap(reader.refresh.action);
    let frame = phone.frame();
    assert!(
        frame.reader.unwrap().refreshing,
        "its bodies are on their way"
    );
    assert!(!frame.list.unwrap().refreshing, "the list was not pulled");
    let messages = phone.state().threads[&thread].messages.clone();
    for message in messages {
        phone.ingest(Event::BodyFetchFailed {
            message,
            error: "connection reset".into(),
        });
    }
    assert!(
        !phone.frame().reader.unwrap().refreshing,
        "each body's fetch ended (failed)"
    );
}

#[test]
fn the_reader_spinner_goes_with_its_thread() {
    let (mut phone, _) = reading();
    let (_, threads) = inbox_of(phone.state());
    let reader = phone.frame().reader.unwrap();
    phone.tap(reader.refresh.action);
    assert!(phone.frame().reader.unwrap().refreshing);
    phone.dispatch(Command::OpenThread { id: threads[1] });
    assert!(!phone.frame().reader.unwrap().refreshing);
}

/// The tablet of [`reading`], each body's first download failed.
fn failed_bodies() -> (Phone, ThreadId) {
    let (mut phone, thread) = reading();
    for message in phone.state().threads[&thread].messages.clone() {
        phone.ingest(Event::BodyFetchFailed {
            message,
            error: "connection reset".into(),
        });
    }
    let state = phone.state();
    assert!(
        state.threads[&thread]
            .messages
            .iter()
            .all(|m| !state.status.bodies_in_flight.contains(m))
    );
    (phone, thread)
}

/// Reloads the open message `thread`; returns its bodies that `open_thread` fetches again.
fn reload(phone: &mut Phone, thread: ThreadId) -> Vec<app_core::MessageId> {
    let reader = phone.frame().reader.unwrap();
    assert!(!reader.refreshing);
    phone.tap(reader.refresh.action);
    let state = phone.state();
    let again: Vec<_> = state.threads[&thread]
        .messages
        .iter()
        .filter(|m| state.status.bodies_in_flight.contains(m))
        .copied()
        .collect();
    assert!(!again.is_empty(), "the failed bodies are fetched again");
    again
}

#[test]
fn a_reload_spins_until_the_retry_of_a_failed_body_fails_again() {
    let (mut phone, thread) = failed_bodies();
    let again = reload(&mut phone, thread);
    assert!(
        phone.frame().reader.unwrap().refreshing,
        "the bodies are still failed, but their retry is on its way"
    );
    for message in again {
        phone.ingest(Event::BodyFetchFailed {
            message,
            error: "connection reset".into(),
        });
    }
    assert!(!phone.frame().reader.unwrap().refreshing);
}

#[test]
fn a_reload_spins_until_the_retry_of_a_failed_body_arrives() {
    let (mut phone, thread) = failed_bodies();
    let again = reload(&mut phone, thread);
    assert!(phone.frame().reader.unwrap().refreshing);
    for message in again {
        phone.ingest(Event::BodyFetched {
            message,
            blob: "b0".into(),
            has_attachments: false,
            snippet: None,
        });
    }
    assert!(!phone.frame().reader.unwrap().refreshing);
}

#[test]
fn a_reload_of_fetched_bodies_spins_until_they_are_read_again() {
    let mut phone = Phone::inbox(1280, 800);
    let (_, threads) = inbox_of(phone.state());
    phone.dispatch(Command::OpenThread { id: threads[0] });
    let reader = phone.frame().reader.unwrap();
    phone.tap(reader.refresh.action);
    // A frame before the host asked for the bodies again (`Mobile::refresh`).
    let state = phone.state().clone();
    assert!(phone.mobile.frame(&state).reader.unwrap().refreshing);
    assert!(
        !phone.frame().reader.unwrap().refreshing,
        "the shown bodies are current"
    );
}

#[test]
fn a_fetch_that_starts_and_ends_between_two_frames_stops_the_spinner() {
    let mut phone = Phone::inbox(360, 800);
    let (inbox, _) = inbox_of(phone.state());
    phone.event(UiEvent::Refresh);
    fetched(&mut phone, inbox);
    listed(&mut phone);
    assert!(syncing(&phone), "the round goes on with other mailboxes");
    assert!(
        !list_spins(&mut phone),
        "the inbox's `last_fetch_ms` is newer"
    );
}

#[test]
fn a_fetch_that_fails_between_two_frames_stops_the_spinner() {
    let mut phone = Phone::inbox(360, 800);
    let (inbox, _) = inbox_of(phone.state());
    let account = account(&phone);
    phone.event(UiEvent::Refresh);
    phone.ingest(Event::SyncFailed {
        account,
        mailbox: Some(inbox),
        error: "connection reset".into(),
    });
    assert!(!list_spins(&mut phone), "the inbox's failure is newer");
}

#[test]
fn a_failure_of_another_mailbox_does_not_stop_the_spinner() {
    // An inbox never fetched (no UIDVALIDITY) gets no early fetch (FLOW-9): the round's
    // listing fetches it with the other mailboxes.
    let mut state = synced_state();
    let (inbox, _) = inbox_of(&state);
    state.mailboxes.get_mut(&inbox).unwrap().uid_validity = None;
    state.settings.stale_secs = 86_400;
    let mut phone = Phone::new(state, 360, 800);
    phone.dispatch(Command::OpenMailbox { id: inbox });
    let account = account(&phone);
    phone.event(UiEvent::Refresh);
    assert!(phone.state().status.fetching.is_empty());
    listed(&mut phone);
    let other = *phone
        .state()
        .status
        .fetching
        .iter()
        .find(|m| **m != inbox)
        .unwrap();
    phone.ingest(Event::SyncFailed {
        account,
        mailbox: Some(other),
        error: "connection reset".into(),
    });
    assert!(list_spins(&mut phone), "the inbox is still being fetched");
}

#[test]
fn a_listing_that_fails_between_two_frames_stops_the_spinner() {
    let mut phone = Phone::inbox(360, 800);
    phone.event(UiEvent::Refresh);
    offline(&mut phone, "network unreachable");
    assert!(
        !list_spins(&mut phone),
        "offline: the account's failure is newer"
    );
}

#[test]
fn a_search_spins_until_a_round_ends_even_between_two_frames() {
    let mut phone = Phone::inbox(360, 800);
    let account = account(&phone);
    phone.dispatch(Command::SetSearch {
        query: "lunch".to_owned(),
    });
    phone.event(UiEvent::Refresh);
    // The open mailbox's early fetch fails first: the round still runs (its listing).
    let (inbox, _) = inbox_of(phone.state());
    assert!(phone.state().status.fetching.contains(&inbox));
    phone.ingest(Event::SyncFailed {
        account,
        mailbox: Some(inbox),
        error: "network unreachable".into(),
    });
    assert!(syncing(&phone), "the listing is still on its way");
    phone.ingest(Event::SyncFailed {
        account,
        mailbox: None,
        error: "network unreachable".into(),
    });
    assert!(!syncing(&phone));
    assert!(!list_spins(&mut phone), "the round ended (`last_sync_ms`)");
}

#[test]
fn a_network_that_comes_back_refreshes_like_a_pull_but_spins_nothing() {
    let (mut phone, thread) = reading();
    let _ = phone.frame();
    phone.take();
    phone.event(UiEvent::Online);
    // The reader's pull: its bodies again (in the foreground), then every account's sync.
    assert_eq!(
        crate::support::requests_of(&phone.take()),
        [
            Command::OpenThread { id: thread },
            Command::SyncNow { account: None }
        ]
    );
    let frame = phone.frame();
    assert!(!frame.reader.unwrap().refreshing, "the user did not pull");
    assert!(!frame.list.unwrap().refreshing);
}
