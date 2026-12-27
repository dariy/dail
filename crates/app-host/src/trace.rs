//! `time_to_body` (FLOW-21): in debug builds, how long an open took from the tap to the first
//! frame that shows the body. The effect lane logs its part under the same name (how long the
//! fetch waited, and how long it ran; `app_sync::session`), so `grep time_to_body android.log`
//! gives an open and what it waited for. IDs and times only, never content.

use std::time::{Duration, Instant};

use app_core::{AppState, BodyState, Command, ThreadId, listing};
use app_mobile::{Frame, Request};

/// The open under way, if one is.
#[derive(Debug, Default)]
pub(crate) struct TimeToBody(Option<Opening>);

#[derive(Debug)]
struct Opening {
    thread: ThreadId,
    tapped: Instant,
    /// The state showed the thread open.
    open: bool,
    /// From the tap to the first frame over a state that has a body to show.
    fetched: Option<Duration>,
}

impl TimeToBody {
    /// An event asked for `requests` over `state`: an `open_thread` among them starts the clock,
    /// but not a reload of the thread that is open.
    pub(crate) fn asked(&mut self, requests: &[Request], state: &AppState) {
        if !cfg!(debug_assertions) {
            return;
        }
        for request in requests {
            if let Command::OpenThread { id } = request.cmd
                && state.view.thread != Some(id)
            {
                self.0 = Some(Opening {
                    thread: id,
                    tapped: Instant::now(),
                    open: false,
                    fetched: None,
                });
            }
        }
    }

    /// `frame` was drawn over `state`: logs the open once its thread shows a body, and forgets it
    /// when the user left the thread first.
    pub(crate) fn drawn(&mut self, state: &AppState, frame: &Frame) {
        let Some(opening) = &mut self.0 else {
            return;
        };
        if state.view.thread != Some(opening.thread) {
            if opening.open {
                self.0 = None;
            }
            return;
        }
        opening.open = true;
        let took = opening.tapped.elapsed();
        if opening.fetched.is_none() && has_body(state, opening.thread) {
            opening.fetched = Some(took);
        }
        let shown = frame.reader.as_ref().is_some_and(|reader| {
            reader.thread == opening.thread && reader.messages.iter().any(|m| m.body_key.is_some())
        });
        if shown {
            let fetched = opening.fetched.unwrap_or(took);
            tracing::info!(
                thread = %opening.thread,
                fetched_ms = fetched.as_millis(),
                parsed_and_drawn_ms = took.saturating_sub(fetched).as_millis(),
                total_ms = took.as_millis(),
                "time_to_body: on screen"
            );
            self.0 = None;
        }
    }
}

/// Whether an expanded message of `thread` has its body.
fn has_body(state: &AppState, thread: ThreadId) -> bool {
    state.threads.get(&thread).is_some_and(|thread| {
        thread
            .messages
            .iter()
            .filter_map(|id| state.messages.get(id))
            .any(|m| {
                matches!(m.body, BodyState::Fetched { .. })
                    && listing::is_expanded(state, thread, m)
            })
    })
}
