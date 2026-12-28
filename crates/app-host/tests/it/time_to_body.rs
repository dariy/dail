//! FLOW-21: a debug build logs how long an open took, from the tap to the body on screen.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used)]

use std::io::Write;
use std::sync::{Arc, Mutex};

use app_mobile::UiEvent;

use crate::host::{configure, frame_until, synced_host};

/// What this thread logs.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Log {
    fn opens(&self) -> Vec<String> {
        String::from_utf8(self.0.lock().unwrap().clone())
            .unwrap()
            .lines()
            .filter(|line| line.contains("time_to_body"))
            .map(str::to_owned)
            .collect()
    }
}

#[test]
fn an_open_logs_its_time_once_and_a_reload_does_not() {
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let (host, _) = synced_host();
    let out = host.event(configure(360));
    let row = out.frame.list.unwrap().rows[0].clone();
    assert!(log.opens().is_empty());
    host.event(UiEvent::Tap { action: row.action });
    let shows_a_body = |out: &app_host::Output| {
        let reader = out.frame.reader.as_ref();
        reader.is_some_and(|r| r.messages.iter().any(|m| m.body_key.is_some()))
    };
    let out = frame_until(&host, shows_a_body);
    let opens = log.opens();
    assert_eq!(opens.len(), 1, "{opens:?}");
    for part in [
        "on screen",
        "fetched_ms=",
        "parsed_and_drawn_ms=",
        "total_ms=",
    ] {
        assert!(opens[0].contains(part), "{part}: {}", opens[0]);
    }
    assert!(opens[0].contains(&row.thread.to_string()));
    let subject = out.frame.reader.unwrap().subject;
    assert!(!opens[0].contains(&subject), "no content in the log");

    // The reader's reload opens the same thread again: not an open.
    host.event(UiEvent::Refresh);
    frame_until(&host, shows_a_body);
    assert_eq!(log.opens().len(), 1);
    host.close();
}
