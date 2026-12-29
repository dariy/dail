//! Message bodies in query receipts.
//!
//! The core can't read blobs, so `get_thread` / `get_message` with `include_body` return cached
//! bodies as references (`body: {state: "fetched", blob}`). [`attach_bodies`] reads each blob,
//! parses it with `app_io::mime::parse_message` and puts the readable text and the attachment
//! list into the message's `untrusted_content.body`; the blob reference is dropped. With
//! `rich_body`, a body also comes as `document` (`app_core::document`), for display: the HTML's, or the plain text read as
//! paragraphs and Markdown, links numbered (MISC-28); a message sent in both versions also has its plain text as
//! `plain_document` (MISC-59).
//!
//! The parse runs on a blocking thread, never on an async worker (FLOW-11). Its result is kept
//! in the session's [`BodyCache`] by blob ID and `rich`: blobs are content-addressed, so an entry
//! never goes stale, and a thread whose bodies arrive one by one parses each body once. The
//! parse reads nothing but the blob, so no setting (remote images, the theme) is part of the key.

use std::collections::HashMap;
use std::sync::Arc;

use app_core::{Command, MessageId};
use parking_lot::Mutex;
use serde_json::{Value, json};

use crate::backend::Backend;

/// How many bytes of parsed bodies (their JSON) a session keeps: the open thread's and the
/// last few the user read.
pub const BODY_CACHE_BYTES: usize = 4 * 1024 * 1024;

/// Whether `cmd` asks for message bodies, and if so whether rich (`rich_body`): the receipts
/// [`attach_bodies`] fills, the reader's requests (`Bridge` runs them on a queue of their own).
pub const fn wants_bodies(cmd: &Command) -> Option<bool> {
    match cmd {
        Command::GetThread {
            include_body: true,
            rich_body,
            ..
        } => Some(*rich_body),
        Command::GetMessage {
            include_body: true, ..
        } => Some(false),
        _ => None,
    }
}

/// Parsed bodies by blob ID and `rich`, least recently used first out, bounded by bytes.
#[derive(Debug)]
pub struct BodyCache {
    limit: usize,
    inner: Mutex<Lru>,
}

#[derive(Debug, Default)]
struct Lru {
    entries: HashMap<(String, bool), Entry>,
    bytes: usize,
    /// A counter that dates each use, for the eviction.
    clock: u64,
}

#[derive(Debug)]
struct Entry {
    body: Arc<Value>,
    bytes: usize,
    used: u64,
}

impl Default for BodyCache {
    fn default() -> Self {
        Self::new(BODY_CACHE_BYTES)
    }
}

impl BodyCache {
    /// A cache that keeps at most `limit` bytes of bodies (a body larger than that is not kept).
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            inner: Mutex::new(Lru::default()),
        }
    }

    /// The bytes kept now.
    pub fn bytes(&self) -> usize {
        self.inner.lock().bytes
    }

    /// How many bodies are kept now.
    pub fn len(&self) -> usize {
        self.inner.lock().entries.len()
    }

    /// Whether no body is kept.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The parsed body of blob `blob`, if kept; it becomes the most recently used.
    pub fn get(&self, blob: &str, rich: bool) -> Option<Arc<Value>> {
        let mut lru = self.inner.lock();
        lru.clock += 1;
        let now = lru.clock;
        let entry = lru.entries.get_mut(&(blob.to_owned(), rich))?;
        entry.used = now;
        Some(Arc::clone(&entry.body))
    }

    /// Keeps `body` (`bytes` long as JSON) for blob `blob`, dropping the least recently used
    /// bodies to stay within the limit.
    pub fn put(&self, blob: &str, rich: bool, body: Arc<Value>, bytes: usize) {
        if bytes > self.limit {
            return;
        }
        let mut lru = self.inner.lock();
        lru.clock += 1;
        let used = lru.clock;
        if let Some(old) = lru
            .entries
            .insert((blob.to_owned(), rich), Entry { body, bytes, used })
        {
            lru.bytes -= old.bytes;
        }
        lru.bytes += bytes;
        while lru.bytes > self.limit {
            let Some(oldest) = lru
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            if let Some(entry) = lru.entries.remove(&oldest) {
                lru.bytes -= entry.bytes;
            }
        }
    }
}

/// Replaces the body references in a `get_thread` / `get_message` receipt's `data` with parsed
/// bodies (with the `document` of HTML bodies if `rich`), from `cache` or parsed on a blocking
/// thread and kept there. A blob that is missing or unreadable yields
/// `untrusted_content.body: null` and an `error` in `body`. Returns the messages whose blob
/// is missing, with it.
pub async fn attach_bodies(
    backend: &dyn Backend,
    cache: &BodyCache,
    data: &mut Value,
    rich: bool,
) -> Vec<(MessageId, String)> {
    let mut missing = Vec::new();
    if let Some(messages) = data.get_mut("messages").and_then(Value::as_array_mut) {
        for message in messages {
            attach(backend, cache, message, rich, &mut missing).await;
        }
    }
    if let Some(message) = data.get_mut("message") {
        attach(backend, cache, message, rich, &mut missing).await;
    }
    missing
}

async fn attach(
    backend: &dyn Backend,
    cache: &BodyCache,
    message: &mut Value,
    rich: bool,
    missing: &mut Vec<(MessageId, String)>,
) {
    let Some(blob) = message
        .pointer("/body/blob")
        .and_then(Value::as_str)
        .map(str::to_owned)
    else {
        return;
    };
    let (parsed, error) = match parsed(backend, cache, &blob, rich).await {
        Ok(Some(body)) => (body, None),
        Ok(None) => {
            if let Ok(id) = serde_json::from_value(message["id"].clone()) {
                missing.push((id, blob));
            }
            let error = "body is not in the local store".to_owned();
            (Value::Null, Some(error))
        }
        Err(error) => (Value::Null, Some(error)),
    };
    message["body"] = match error {
        Some(error) => json!({ "state": "fetched", "error": error }),
        None => json!({ "state": "fetched" }),
    };
    if let Some(untrusted) = message.get_mut("untrusted_content")
        && let Some(object) = untrusted.as_object_mut()
    {
        object.insert("body".to_owned(), parsed);
    }
}

/// Whether `cache` has the parsed body of blob `blob` or `store` holds the blob, so that a
/// receipt gets its body without asking anyone: a paired phone answers a body query from its
/// mirror then (FLOW-14). Nothing is parsed here: [`attach_bodies`] parses the body once.
pub async fn held(store: &dyn Backend, cache: &BodyCache, blob: &str, rich: bool) -> bool {
    cache.get(blob, rich).is_some() || matches!(store.get_blob(blob).await, Ok(Some(_)))
}

/// The parsed body of blob `blob`, from `cache` or read from `backend` and parsed on a blocking
/// thread (then kept in `cache`). `None`: `backend` does not have it; the error is for people.
async fn parsed(
    backend: &dyn Backend,
    cache: &BodyCache,
    blob: &str,
    rich: bool,
) -> Result<Option<Value>, String> {
    if let Some(body) = cache.get(blob, rich) {
        return Ok(Some(Value::clone(&body)));
    }
    let raw = match backend.get_blob(blob).await {
        Ok(Some(raw)) => raw,
        Ok(None) => return Ok(None),
        Err(err) => return Err(err.to_string()),
    };
    match tokio::task::spawn_blocking(move || parse(&raw, rich)).await {
        Ok((body, bytes)) => {
            cache.put(blob, rich, Arc::new(body.clone()), bytes);
            Ok(Some(body))
        }
        Err(err) => {
            tracing::warn!(error = %err, "a body parse failed");
            Err("the body could not be parsed".to_owned())
        }
    }
}

/// The receipt's body of the raw message `raw`, and its length as JSON (what the cache counts).
fn parse(raw: &[u8], rich: bool) -> (Value, usize) {
    let (parsed, documents) = if rich {
        app_io::mime::parse_message_with_documents(raw)
    } else {
        (
            app_io::mime::parse_message(raw),
            app_io::mime::Documents::default(),
        )
    };
    let mut body = json!({
        "text": parsed.text,
        "text_source": parsed.text_source,
        "attachments": parsed.attachments,
    });
    if let Some(document) = documents.shown {
        body["document"] = json!(document);
    }
    if let Some(document) = documents.plain {
        body["plain_document"] = json!(document);
    }
    let mut counted = Counted(0);
    let bytes = match serde_json::to_writer(&mut counted, &body) {
        Ok(()) => counted.0,
        // Not kept: `put` refuses anything above the limit.
        Err(_) => usize::MAX,
    };
    (body, bytes)
}

/// A writer that only counts.
struct Counted(usize);

impl std::io::Write for Counted {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cache_is_bounded_by_bytes_and_drops_the_least_recently_used() {
        let cache = BodyCache::new(100);
        let body = |n: u64| Arc::new(json!(n));
        cache.put("a", true, body(1), 40);
        cache.put("b", true, body(2), 40);
        // `a` is used again: `b` is now the oldest.
        assert_eq!(cache.get("a", true).as_deref(), Some(&json!(1)));
        cache.put("c", true, body(3), 40);
        assert!(cache.get("b", true).is_none(), "the oldest went");
        assert!(cache.get("a", true).is_some() && cache.get("c", true).is_some());
        assert_eq!(cache.bytes(), 80);
        // `rich` is part of the key.
        assert!(cache.get("a", false).is_none());
        // Too large for the cache: not kept, nothing dropped for it.
        cache.put("d", false, body(4), 101);
        assert!(cache.get("d", false).is_none());
        assert_eq!(cache.len(), 2);
        // The same key again replaces the entry and its size.
        cache.put("a", true, body(5), 10);
        assert_eq!(cache.bytes(), 50);
        assert_eq!(cache.get("a", true).as_deref(), Some(&json!(5)));
    }
}
