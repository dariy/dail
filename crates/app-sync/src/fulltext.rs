//! Keeping the full-text index (ADR 0005, `app_io::fulltext`) complete: bodies stored before
//! the index existed (or before a crash lost uncommitted ones) are indexed in the background
//! when a backend starts; and [`IndexQueue`], the thread that indexes the bodies fetched
//! since, after they are reported (FLOW-10).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;

use app_core::{AppState, BodyState, MessageId};
use app_io::Store;
use app_io::fulltext::FullText;
use app_io::mime::ParsedMessage;
use parking_lot::{Condvar, Mutex};

/// Bodies that may wait for the index thread. A body past this is not indexed now: the next
/// start's [`index_missing`] indexes it.
pub const QUEUE_BOUND: usize = 256;

/// A change for the index thread, in the order it was asked for.
enum Job {
    Add(MessageId, Box<ParsedMessage>),
    Remove(Vec<MessageId>),
    /// Answered when every job before it is done.
    Settle(mpsc::SyncSender<()>),
}

/// The full-text index and the thread (`dail-index-queue`) that applies changes to it, so
/// that an effect never waits for the index: a fetched body is reported first and indexed
/// from its parse (`FullText::add_parsed`). Adds past [`QUEUE_BOUND`] are left to
/// [`index_missing`]; removals are never dropped. When the queue is dropped, the thread
/// finishes the jobs queued, commits and ends; a process that exits first loses them, and
/// [`index_missing`] indexes those bodies at the next start. Without a thread (it could not
/// start), changes are applied by the caller.
pub struct IndexQueue {
    index: Arc<FullText>,
    jobs: Option<mpsc::Sender<Job>>,
    /// Adds sent and not taken by the thread yet.
    queued: Arc<AtomicUsize>,
    /// Whether the thread may take its next job; [`IndexQueue::hold`].
    gate: Arc<Gate>,
}

impl std::fmt::Debug for IndexQueue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IndexQueue")
            .field("queued", &self.queued.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl IndexQueue {
    /// Starts the thread over `index`.
    pub fn start(index: Arc<FullText>) -> Self {
        let queued = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new(Gate::default());
        let (send, jobs) = mpsc::channel();
        let thread = {
            let (index, queued, gate) =
                (Arc::clone(&index), Arc::clone(&queued), Arc::clone(&gate));
            std::thread::Builder::new()
                .name("dail-index-queue".to_owned())
                .spawn(move || run(&index, &jobs, &queued, &gate))
        };
        let jobs = match thread {
            Ok(_) => Some(send),
            Err(err) => {
                tracing::warn!(error = %err, "could not start the index thread; indexing inline");
                None
            }
        };
        Self {
            index,
            jobs,
            queued,
            gate,
        }
    }

    /// The index.
    pub fn index(&self) -> &Arc<FullText> {
        &self.index
    }

    /// Queues `parsed` to be indexed as `message`. Never blocks on the index: past
    /// [`QUEUE_BOUND`] waiting bodies, the body is left for [`index_missing`].
    pub fn add(&self, message: MessageId, parsed: ParsedMessage) {
        let Some(jobs) = &self.jobs else {
            if let Err(err) = self.index.add_parsed(message, &parsed) {
                tracing::warn!(error = %err, "could not index a body");
            }
            return;
        };
        if self.queued.fetch_add(1, Ordering::AcqRel) >= QUEUE_BOUND {
            self.queued.fetch_sub(1, Ordering::AcqRel);
            tracing::debug!("index queue full; the body is indexed at the next start");
            return;
        }
        if jobs.send(Job::Add(message, Box::new(parsed))).is_err() {
            self.queued.fetch_sub(1, Ordering::AcqRel);
            tracing::warn!("the index thread has ended; the body is indexed at the next start");
        }
    }

    /// Queues the removal of `messages`, after the changes queued before it.
    pub fn remove(&self, messages: &[MessageId]) {
        if messages.is_empty() {
            return;
        }
        let sent = self
            .jobs
            .as_ref()
            .is_some_and(|jobs| jobs.send(Job::Remove(messages.to_vec())).is_ok());
        if !sent {
            self.index.remove(messages);
        }
    }

    /// Blocks until the changes queued so far are applied (a search that follows sees them).
    pub fn settle(&self) {
        let Some(jobs) = &self.jobs else {
            return;
        };
        let (reply, done) = mpsc::sync_channel(1);
        if jobs.send(Job::Settle(reply)).is_ok() {
            // An error: the thread ended, nothing is left to wait for.
            let _ = done.recv();
        }
    }

    /// Keeps the thread from starting its next job until the hold is dropped (tests: an index
    /// that does not keep up). [`IndexQueue::settle`] waits for it to go.
    pub fn hold(&self) -> IndexHold {
        *self.gate.held.lock() += 1;
        IndexHold {
            gate: Arc::clone(&self.gate),
        }
    }
}

/// Holds of the index thread ([`IndexQueue::hold`]).
#[derive(Default)]
struct Gate {
    held: Mutex<usize>,
    released: Condvar,
}

impl Gate {
    /// Waits while the thread is held.
    fn pass(&self) {
        let mut held = self.held.lock();
        while *held > 0 {
            self.released.wait(&mut held);
        }
    }
}

/// See [`IndexQueue::hold`].
#[must_use = "the index thread is held only while this lives"]
pub struct IndexHold {
    gate: Arc<Gate>,
}

impl std::fmt::Debug for IndexHold {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IndexHold").finish_non_exhaustive()
    }
}

impl Drop for IndexHold {
    fn drop(&mut self) {
        let mut held = self.gate.held.lock();
        *held = held.saturating_sub(1);
        self.gate.released.notify_all();
    }
}

/// The index thread: applies the jobs until every sender is gone, then commits.
fn run(index: &FullText, jobs: &mpsc::Receiver<Job>, queued: &AtomicUsize, gate: &Gate) {
    while let Ok(job) = jobs.recv() {
        gate.pass();
        match job {
            Job::Add(message, parsed) => {
                queued.fetch_sub(1, Ordering::AcqRel);
                if let Err(err) = index.add_parsed(message, &parsed) {
                    tracing::warn!(error = %err, "could not index a body");
                }
            }
            Job::Remove(messages) => index.remove(&messages),
            Job::Settle(reply) => {
                // An error: the caller stopped waiting.
                let _ = reply.send(());
            }
        }
    }
    if let Err(err) = index.commit() {
        tracing::warn!(error = %err, "could not commit the full-text index");
    }
}

/// Commit after this many bodies, so that a long re-index shows progress to searches.
const BATCH: usize = 500;

/// Indexes, on a blocking thread, the downloaded bodies of `state` that `index` lacks.
pub fn index_missing(index: Arc<FullText>, store: Arc<dyn Store>, state: &AppState) {
    let bodies: Vec<(MessageId, String)> = state
        .messages
        .values()
        .filter_map(|m| match &m.body {
            BodyState::Fetched { blob } => Some((m.id, blob.clone())),
            _ => None,
        })
        .collect();
    if bodies.is_empty() {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("dail-index".to_owned())
        .spawn(move || {
            let mut added = 0_usize;
            for (message, blob) in bodies {
                if index.contains(message) {
                    continue;
                }
                let Ok(Some(raw)) = store.get_blob(&blob) else {
                    continue;
                };
                if let Err(err) = index.add(message, &raw) {
                    tracing::warn!(error = %err, "could not index a body");
                    return;
                }
                added += 1;
                if added.is_multiple_of(BATCH)
                    && let Err(err) = index.commit()
                {
                    tracing::warn!(error = %err, "could not commit the full-text index");
                    return;
                }
            }
            if let Err(err) = index.commit() {
                tracing::warn!(error = %err, "could not commit the full-text index");
            }
            tracing::debug!(added, "full-text index completed");
        });
    if let Err(err) = spawned {
        tracing::warn!(error = %err, "could not start indexing");
    }
}
