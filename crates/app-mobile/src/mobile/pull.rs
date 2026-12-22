//! The pull spinner (FLOW-8): it answers the user's pull only, until what the screen shows is
//! fresh or [`CAP_MS`] pass. Background sync shows in the top bar's subtitle, never here.

use std::collections::BTreeSet;

use app_core::{AccountId, AppState, BodyState, MailboxId, MailboxRole, ThreadId};
use app_front::body::Bodies;

/// The longest a pull's spinner turns, in ms: a sync that never starts or never ends (no
/// network) does not leave it on.
pub(super) const CAP_MS: i64 = 15_000;

/// What the pull asked to make fresh.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum On {
    /// The thread list (`UiEvent::Refresh`): the mailboxes it shows.
    List,
    /// The reader's reload (MISC-57): the bodies of the thread.
    Reader(ThreadId),
}

/// A pull, while its spinner turns. The presenter reads only the state it projects: what it saw
/// in flight since the pull, and whether that has ended.
#[derive(Debug, Clone)]
pub(super) struct Pull {
    on: On,
    since_ms: i64,
    /// Shown mailboxes seen in `status.fetching` since the pull.
    fetched: BTreeSet<MailboxId>,
    /// Accounts seen syncing (`pending > 0`) since the pull.
    busy: BTreeSet<AccountId>,
}

impl Pull {
    pub(super) const fn new(on: On, now_ms: i64) -> Self {
        Self {
            on,
            since_ms: now_ms,
            fetched: BTreeSet::new(),
            busy: BTreeSet::new(),
        }
    }

    pub(super) const fn on(&self) -> On {
        self.on
    }

    /// When the spinner stops at the latest.
    pub(super) const fn ends_at(&self) -> i64 {
        self.since_ms.saturating_add(CAP_MS)
    }

    /// Takes in `state` at `now_ms`; whether the spinner still turns.
    pub(super) fn turns(&mut self, state: &AppState, bodies: &Bodies, now_ms: i64) -> bool {
        if now_ms >= self.ends_at() {
            return false;
        }
        match self.on {
            On::List => !self.list_fresh(state),
            On::Reader(thread) => {
                state.view.thread == Some(thread) && !reader_fresh(state, bodies, thread)
            }
        }
    }

    /// The list is fresh once each mailbox it shows was fetched since the pull (the fetch
    /// ended, with or without success), or its account's sync ran and stopped without fetching
    /// it (a failed listing). A list of no mailbox (a search) waits for a round to end.
    ///
    /// Frames are coalesced: a step can start and end between two of them, unseen in flight. So
    /// the times the state keeps count too: the mailbox's `last_fetch_ms`, the account's
    /// `last_error` (for its mailbox, or for the whole account without one) and `last_sync_ms`,
    /// each at or after the pull.
    fn list_fresh(&mut self, state: &AppState) -> bool {
        let since = self.since_ms;
        let syncing = |account: &AccountId| {
            state
                .status
                .sync
                .get(account)
                .is_some_and(app_core::SyncStatus::is_syncing)
        };
        self.busy.extend(
            state
                .status
                .sync
                .iter()
                .filter(|(_, s)| s.is_syncing())
                .map(|(a, _)| *a),
        );
        let shown = shown_mailboxes(state);
        self.fetched.extend(
            shown
                .iter()
                .filter(|m| state.status.fetching.contains(m))
                .copied(),
        );
        if shown.is_empty() {
            let any_syncing = state
                .status
                .sync
                .values()
                .any(app_core::SyncStatus::is_syncing);
            let ended = !self.busy.is_empty()
                || state
                    .status
                    .sync
                    .values()
                    .any(|s| s.last_sync_ms.is_some_and(|at| at >= since));
            return ended && !any_syncing;
        }
        shown.iter().all(|id| {
            if self.fetched.contains(id) && !state.status.fetching.contains(id) {
                return true;
            }
            let Some(mailbox) = state.mailboxes.get(id) else {
                return true;
            };
            if state.status.fetching.contains(id) {
                return false;
            }
            let failed = state
                .status
                .sync
                .get(&mailbox.account)
                .and_then(|s| s.last_error.as_ref())
                .is_some_and(|e| e.at_ms >= since && e.mailbox.is_none_or(|m| m == *id));
            let ran = self.busy.contains(&mailbox.account) && !syncing(&mailbox.account);
            mailbox.last_fetch_ms.is_some_and(|at| at >= since) || failed || ran
        })
    }
}

/// The mailboxes the thread list shows: the open one, or every inbox for the unified inbox;
/// none for a search.
fn shown_mailboxes(state: &AppState) -> Vec<MailboxId> {
    if state.view.search.is_some() {
        return Vec::new();
    }
    if state.view.unified {
        return state
            .mailboxes
            .values()
            .filter(|m| m.role == Some(MailboxRole::Inbox))
            .map(|m| m.id)
            .collect();
    }
    state.view.mailbox.into_iter().collect()
}

/// The reader is fresh once the bodies it shows answer the thread as it is, and none of its
/// messages' bodies is still on its way (each fetched, or failed).
fn reader_fresh(state: &AppState, bodies: &Bodies, thread: ThreadId) -> bool {
    let Some(thread) = state.threads.get(&thread) else {
        return true;
    };
    bodies.fresh(state)
        && thread.messages.iter().all(|id| {
            !state.status.bodies_in_flight.contains(id)
                && state
                    .messages
                    .get(id)
                    .is_none_or(|m| !matches!(m.body, BodyState::NotFetched))
        })
}
