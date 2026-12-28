//! Body pre-load around the selection (MISC-29): after a `View` navigation, the bodies of the
//! threads next to the selection (more of them in the direction of travel) or the first rows
//! of a newly opened list are fetched in the background, so that moving through the list does
//! not wait on the server. Bounded, none while metered, none over [`PREFETCH_MAX_BYTES`].
//!
//! Pre-loads are of class `soon` (ADR 0018). The engine keeps the messages it pre-loaded at the
//! last navigation ([`Engine::preloaded`]); a navigation drops those the user moved away from
//! with `DropPreloads`, before their fetches start.

use std::collections::{BTreeMap, BTreeSet};

use crate::command::Command;
use crate::event::{Effect, EffectClass, Event};
use crate::ids::{AccountId, MailboxId, MessageId, ThreadId};
use crate::message::BodyState;
use crate::state::{ListFilter, ViewState};

use super::{Engine, PREFETCH_MAX_BYTES};

/// Threads pre-loaded ahead of the selection, in the direction of travel.
pub(super) const PRELOAD_AHEAD: usize = 3;
/// Threads pre-loaded behind it.
pub(super) const PRELOAD_BEHIND: usize = 1;
/// Messages one navigation pre-loads at most.
pub(super) const PRELOAD_MESSAGES: usize = 8;

/// The thread list's rows ([`crate::listing::visible_threads`]) kept between navigations
/// (FLOW-20): listing every thread costs ~4 ms at 20k threads, and every `open_thread` and
/// `select_threads` needs the rows. Derived from the state, never serialized.
///
/// The rows depend on the cache (messages, threads, mailboxes, search hits) and on the view's
/// `mailbox`, `unified`, `search` and `filter`. The view fields are part of the key. The rest
/// is covered by [`Engine::listing_epoch`], bumped by one rule in `dispatch` and `ingest`
/// themselves: every input is taken to change the cache, before it runs and again after, except
/// the few that [`keeps_listing`] or [`event_keeps_listing`] name. A new command or event
/// therefore drops the rows unless it is added there.
#[derive(Debug, Clone)]
pub(super) struct KeptListing {
    epoch: u64,
    mailbox: Option<MailboxId>,
    unified: bool,
    search: Option<String>,
    filter: ListFilter,
    rows: Vec<ThreadId>,
}

impl KeptListing {
    /// The rows, in list order.
    pub(super) fn rows(&self) -> &[ThreadId] {
        &self.rows
    }

    fn holds(&self, epoch: u64, view: &ViewState) -> bool {
        self.epoch == epoch
            && self.mailbox == view.mailbox
            && self.unified == view.unified
            && self.search == view.search
            && self.filter == view.filter
    }
}

/// The commands that change none of the rows' inputs but the view fields in the key: the
/// navigation inside one list, and opening a list (`open_mailbox` and `open_unified_inbox`
/// change `view.mailbox` and `view.unified`, in the key, and start a fetch, which changes only
/// `status.fetching` and `status.sync`), so that the rows its pre-load lists serve the next
/// navigation. Every other command drops the kept rows.
pub(super) fn keeps_listing(cmd: &Command) -> bool {
    matches!(
        cmd,
        Command::OpenMailbox { .. }
            | Command::OpenUnifiedInbox {}
            | Command::SelectThreads { .. }
            | Command::CheckThreads { .. }
            | Command::UncheckThreads { .. }
            | Command::OpenThread { .. }
            | Command::CloseThread {}
            | Command::ExpandMessages { .. }
            | Command::CollapseMessages { .. }
            | Command::ShowBodyAs { .. }
            | Command::FocusPane { .. }
    )
}

/// The events that change none of the rows' inputs while `view` is shown: a body that failed,
/// and a body that arrived unless the rows may depend on `has_attachments` (the attachments
/// filter, or a search, which can ask `has:attachment`); the store's answer to a
/// `PersistState` (only `status.persist_error`), a change of the network (only
/// `status.metered`) and a paired device seen (only its `last_seen_ms`). Every other event
/// drops the rows.
pub(super) fn event_keeps_listing(event: &Event, view: &ViewState) -> bool {
    match event {
        Event::BodyFetchFailed { .. }
        | Event::Persisted {}
        | Event::PersistFailed { .. }
        | Event::NetworkChanged { .. }
        | Event::DeviceSeen { .. } => true,
        Event::BodyFetched { .. } => view.search.is_none() && !view.filter.attachments,
        _ => false,
    }
}

impl Engine {
    /// An input that may change what the rows depend on runs (see [`KeptListing`]).
    pub(super) fn listing_changed(&mut self) {
        self.listing_epoch = self.listing_epoch.wrapping_add(1);
        self.listing = None;
    }

    /// The rows of the thread list: the kept ones if their inputs did not change, else listed
    /// again and kept. In debug builds a kept list is checked against a fresh one.
    pub(super) fn visible_rows(&mut self) -> &[ThreadId] {
        let epoch = self.listing_epoch;
        let held = self
            .listing
            .as_ref()
            .is_some_and(|kept| kept.holds(epoch, &self.state.view));
        if held {
            #[cfg(debug_assertions)]
            if let Some(kept) = &self.listing {
                debug_assert_eq!(
                    kept.rows,
                    crate::listing::visible_threads(&self.state),
                    "the kept thread list went stale (FLOW-20)"
                );
            }
        } else {
            self.listing_builds = self.listing_builds.wrapping_add(1);
            let view = &self.state.view;
            self.listing = Some(KeptListing {
                epoch,
                mailbox: view.mailbox,
                unified: view.unified,
                search: view.search.clone(),
                filter: view.filter,
                rows: crate::listing::visible_threads(&self.state),
            });
        }
        self.listing.as_ref().map_or(&[], KeptListing::rows)
    }

    /// The pre-loads of a navigation: `FetchBody` effects of class `soon` for the current
    /// selection and around it, and `DropPreloads` for the pre-loads of the last navigation the
    /// user moved away from. `previous` is the selection before the navigation.
    pub(super) fn preload_around(&mut self, previous: Option<ThreadId>) -> Vec<Effect> {
        let before = self.take_preloads();
        self.preload_around_after(previous, before)
    }

    /// Starts a navigation's pre-loads: the set of the last navigation, now empty.
    pub(super) fn take_preloads(&mut self) -> BTreeSet<MessageId> {
        std::mem::take(&mut self.preloaded)
    }

    /// The pre-load of `message` (class `soon`), unless it is in flight. A download the unread
    /// pre-load started (`maintenance`) is asked for again as `soon`, so that the lane raises it
    /// in place (ADR 0018). It joins the new set when emitted, or when the last navigation
    /// pre-loaded it and it is still in flight.
    pub(super) fn preload(
        &mut self,
        message: MessageId,
        before: &BTreeSet<MessageId>,
    ) -> Option<Effect> {
        let effect = if self.prefetched.remove(&message)
            && self.state.status.bodies_in_flight.contains(&message)
        {
            self.body_fetch_effect(message, EffectClass::Soon)
        } else {
            self.start_body_fetch(message, EffectClass::Soon)
        };
        if effect.is_some()
            || (before.contains(&message) && self.state.status.bodies_in_flight.contains(&message))
        {
            self.preloaded.insert(message);
        }
        effect
    }

    /// As [`Self::preload_around`], with the last navigation's set taken already (`open_thread`
    /// pre-loads its collapsed messages first).
    pub(super) fn preload_around_after(
        &mut self,
        previous: Option<ThreadId>,
        before: BTreeSet<MessageId>,
    ) -> Vec<Effect> {
        let mut effects = self.preloads_around(previous, &before);
        effects.extend(self.drop_left_preloads(before));
        effects
    }

    /// `DropPreloads`, one per account, for the messages of `before` that are still in flight
    /// and that this navigation neither pre-loads nor shows (the open thread). They leave
    /// `status.bodies_in_flight` now: the lane sends no answer for a dropped fetch.
    fn drop_left_preloads(&mut self, before: BTreeSet<MessageId>) -> Vec<Effect> {
        let open: Vec<MessageId> = self
            .state
            .view
            .thread
            .and_then(|t| self.state.threads.get(&t))
            .map(|t| t.messages.clone())
            .unwrap_or_default();
        let mut left: BTreeMap<AccountId, Vec<MessageId>> = BTreeMap::new();
        for message in before {
            if self.preloaded.contains(&message)
                || open.contains(&message)
                || !self.state.status.bodies_in_flight.contains(&message)
            {
                continue;
            }
            let Some(envelope) = self.state.messages.get(&message) else {
                continue;
            };
            left.entry(envelope.account).or_default().push(message);
        }
        left.into_iter()
            .map(|(account, messages)| {
                for message in &messages {
                    self.state.status.bodies_in_flight.remove(message);
                }
                Effect::DropPreloads { account, messages }
            })
            .collect()
    }

    /// The `FetchBody` effects of [`Self::preload_around`]. Without a selection, the first
    /// [`PRELOAD_AHEAD`] rows of the list.
    fn preloads_around(
        &mut self,
        previous: Option<ThreadId>,
        before: &BTreeSet<MessageId>,
    ) -> Vec<Effect> {
        if self.state.status.metered {
            return Vec::new();
        }
        let current = self
            .state
            .view
            .thread
            .or_else(|| self.state.view.selected.first().copied());
        let rows = self.visible_rows();
        let threads: Vec<ThreadId> = match current.and_then(|c| rows.iter().position(|r| *r == c)) {
            None => rows.iter().take(PRELOAD_AHEAD).copied().collect(),
            Some(at) => {
                let was = previous.and_then(|p| rows.iter().position(|r| *r == p));
                let upwards = was.is_some_and(|was| was > at);
                let below = rows.iter().skip(at + 1);
                let above = rows[..at].iter().rev();
                let (ahead, behind): (Vec<_>, Vec<_>) = if upwards {
                    (
                        above.take(PRELOAD_AHEAD).collect(),
                        below.take(PRELOAD_BEHIND).collect(),
                    )
                } else {
                    (
                        below.take(PRELOAD_AHEAD).collect(),
                        above.take(PRELOAD_BEHIND).collect(),
                    )
                };
                // The selected row itself, then the nearest rows first, whichever side.
                let mut order = vec![rows[at]];
                let mut behind = behind.into_iter();
                for (i, t) in ahead.into_iter().enumerate() {
                    order.push(*t);
                    if i == 0
                        && let Some(b) = behind.next()
                    {
                        order.push(*b);
                    }
                }
                order.extend(behind.copied());
                order
            }
        };
        let mut effects = Vec::new();
        for thread in threads {
            let messages = self
                .state
                .threads
                .get(&thread)
                .map(|t| t.messages.clone())
                .unwrap_or_default();
            // Newest first: that is the message the reader shows open.
            for message in messages.into_iter().rev() {
                if effects.len() >= PRELOAD_MESSAGES {
                    return effects;
                }
                let wanted = self.state.messages.get(&message).is_some_and(|m| {
                    m.body == BodyState::NotFetched && m.size <= PREFETCH_MAX_BYTES
                });
                if wanted && let Some(fetch) = self.preload(message, before) {
                    effects.push(fetch);
                }
            }
        }
        effects
    }
}
