//! `Backend`: the outside world as seen by the effect executor.

use std::future::Future;
use std::pin::Pin;

use app_core::{AppState, Effect, Event};

use crate::error::SyncError;

/// A boxed, `Send` future (object-safe async trait methods without extra dependencies).
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// What [`Backend::execute_beside`] gives: the effect's result, or the effect back when the
/// connection for the user could not be opened (FLOW-18).
pub type Beside = Result<Result<Vec<Event>, SyncError>, Box<Effect>>;

/// Performs effects against real or fake servers and storage.
///
/// Implementations: `Live` (IMAP/SMTP + redb, M1/M2) and `app_testkit::MemoryBackend`.
/// `Effect::ScheduleTick` is handled by the executor and never reaches a backend.
pub trait Backend: Send + Sync + 'static {
    /// Short name for diagnostics, e.g. `"memory"`.
    fn name(&self) -> &'static str;
    /// The persisted state to start a session from (`None` for a fresh profile).
    fn load_state(&self) -> BoxFuture<'_, Result<Option<AppState>, SyncError>>;
    /// Performs one effect and reports what happened as events.
    fn execute(&self, effect: Effect) -> BoxFuture<'_, Result<Vec<Event>, SyncError>>;
    /// Whether `effect` may run now on its account's connection for the user, beside the
    /// shared one (FLOW-18). An account's lane asks only for the effects that are interactive
    /// and pass ([`Effect::class`], [`Effect::passes`]); the backend says whether it keeps
    /// such a connection and the server allows it. Default: no such connection.
    fn runs_beside(&self, effect: &Effect) -> bool {
        let _ = effect;
        false
    }
    /// Performs `effect` on its account's connection for the user ([`Self::runs_beside`]).
    /// `Err(effect)`: that connection could not be opened, and the lane runs the effect on the
    /// shared connection in its order instead. The default declines.
    fn execute_beside(&self, effect: Effect) -> BoxFuture<'_, Beside> {
        Box::pin(async move { Err(Box::new(effect)) })
    }
    /// Reads a stored raw message by content address (`None`: not stored). Backends without a
    /// blob store return `None`.
    fn get_blob<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>, SyncError>> {
        let _ = id;
        Box::pin(async { Ok(None) })
    }
    /// Stores `bytes` as a blob and returns its content address (`None`: backends without a
    /// blob store keep nothing). A remote profile caches the server's bodies with it (SRV-5b).
    fn put_blob(&self, bytes: Vec<u8>) -> BoxFuture<'_, Result<Option<String>, SyncError>> {
        drop(bytes);
        Box::pin(async { Ok(None) })
    }
}
