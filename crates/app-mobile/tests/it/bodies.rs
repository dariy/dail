//! Bodies cross once (FLOW-15): an expanded body's blocks travel in the first frame that names
//! their key, and later frames name the key only. A key names one exact list of blocks, action
//! IDs included; the app keeps the blocks by key and asks again (`missing_bodies`) when it lacks
//! them.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::panic)]

use app_core::Command;
use app_mobile::frame::{DocBlock, ReaderMessage};
use app_mobile::{Frame, UiEvent};

use crate::support::{Phone, html_body, inbox_of, plain_body, sample_document};

fn first(frame: &Frame) -> &ReaderMessage {
    &frame.reader.as_ref().unwrap().messages[0]
}

/// The inbox's first thread open, its first message answered with `body`.
fn open(body: serde_json::Value) -> Phone {
    let mut phone = Phone::inbox(360, 800);
    let (_, threads) = inbox_of(phone.state());
    phone.bodies = Some(vec![body]);
    phone.dispatch(Command::OpenThread { id: threads[0] });
    phone
}

/// A long plain body: 2 000 paragraphs, about 230 KB.
fn long_text() -> String {
    (0..2000)
        .map(|n| format!("Paragraph {n}: the quarterly numbers, line after line, as promised.\n\n"))
        .collect::<String>()
        + "-- \nBob\n"
}

/// The fold's toggle among `blocks`.
fn fold(blocks: &[DocBlock]) -> u32 {
    blocks
        .iter()
        .find_map(|b| match b {
            DocBlock::Fold { toggle, .. } => Some(*toggle),
            _ => None,
        })
        .unwrap()
}

/// The first link among `blocks`' paragraphs.
fn link(blocks: &[DocBlock]) -> u32 {
    blocks
        .iter()
        .find_map(|b| match b {
            DocBlock::Paragraph { spans } => spans.iter().find_map(|s| s.link),
            _ => None,
        })
        .unwrap()
}

/// FLOW-21's bound: the frame of an unchanged open message is small, however long its body.
#[test]
fn an_unchanged_long_message_crosses_once() {
    let mut phone = open(plain_body(&long_text()));
    let wire = phone.wire();
    let sent = serde_json::to_string(&wire).unwrap().len();
    let key = first(&wire).body_key.clone().unwrap();
    assert!(first(&wire).body.is_some());
    assert!(
        sent > 200_000,
        "the first frame carries the body: {sent} bytes"
    );
    let held = phone.resolve(wire);
    for _ in 0..3 {
        let wire = phone.wire();
        assert_eq!(first(&wire).body_key.as_deref(), Some(&*key));
        assert!(first(&wire).body.is_none(), "the app holds it");
        let size = serde_json::to_string(&wire).unwrap().len();
        assert!(size < 30_000, "an unchanged frame is small: {size} bytes");
        // What the app draws is what the first frame carried.
        let drawn = phone.resolve(wire);
        assert_eq!(first(&drawn).body, first(&held).body);
    }
}

/// A key names its blocks exactly: opening a fold changes them, so they cross again under a new
/// key; closing it gives yet another key, never an old one.
#[test]
fn a_fold_gives_a_new_key() {
    let mut phone = open(plain_body(&long_text()));
    let frame = phone.frame();
    let before = first(&frame).body_key.clone().unwrap();
    let toggle = fold(first(&frame).body.as_ref().unwrap());
    assert!(phone.tap(toggle).is_empty());
    let wire = phone.wire();
    let open = first(&wire).body_key.clone().unwrap();
    assert_ne!(open, before);
    let blocks = first(&wire).body.clone().unwrap();
    assert!(matches!(
        blocks.last(),
        Some(DocBlock::Fold { expanded: true, .. })
    ));
    phone.resolve(wire);
    // The fold's toggle in the held blocks still works after many frames.
    for _ in 0..10 {
        assert!(first(&phone.wire()).body.is_none());
    }
    assert!(phone.tap(fold(&blocks)).is_empty());
    let wire = phone.wire();
    let closed = first(&wire).body_key.clone().unwrap();
    assert!(
        closed != before && closed != open,
        "a key is never given again"
    );
    assert!(matches!(
        first(&wire).body.as_ref().unwrap().last(),
        Some(DocBlock::Fold {
            expanded: false,
            ..
        })
    ));
}

/// The action IDs inside held blocks stay valid while a frame names their key: a link in the
/// blocks of the first frame opens its sheet ten frames later.
#[test]
fn a_link_in_held_blocks_works_frames_later() {
    let mut phone = open(html_body("Q3 numbers See the report", &sample_document()));
    let frame = phone.frame();
    let action = link(first(&frame).body.as_ref().unwrap());
    for _ in 0..10 {
        let _ = phone.frame();
    }
    assert!(phone.tap(action).is_empty());
    assert!(phone.frame().link.is_some());
}

/// A message that leaves the screen loses its key: collapsed and expanded again, its blocks cross
/// again under a new key (their action IDs may be new).
#[test]
fn a_body_back_on_screen_crosses_again() {
    let mut phone = open(plain_body("Lunch at noon?"));
    let frame = phone.frame();
    let before = first(&frame).body_key.clone().unwrap();
    let toggle = first(&frame).toggle;
    phone.tap(toggle);
    let frame = phone.frame();
    assert!(first(&frame).body_key.is_none() && first(&frame).body.is_none());
    phone.tap(first(&frame).toggle);
    let wire = phone.wire();
    assert_ne!(first(&wire).body_key.as_deref(), Some(&*before));
    assert!(first(&wire).body.is_some());
}

/// A frame the app never decoded (an error, a lost frame) leaves it without the blocks a later
/// frame names: it says so, and the next frame carries them under the same key.
#[test]
fn a_missing_body_heals_in_one_frame() {
    let mut phone = open(plain_body("Lunch at noon?"));
    let lost = phone.wire();
    let key = first(&lost).body_key.clone().unwrap();
    let frame = phone.frame();
    assert_eq!(first(&frame).body_key.as_deref(), Some(&*key));
    assert!(first(&frame).body.is_none(), "the app does not hold it");
    assert!(phone.event(UiEvent::MissingBodies).is_empty());
    let frame = phone.frame();
    assert_eq!(first(&frame).body_key.as_deref(), Some(&*key));
    assert!(first(&frame).body.is_some());
    // Once only.
    assert!(first(&phone.wire()).body.is_none());
}

/// Anything the blocks show changes the key: the sender's pictures shown in them.
#[test]
fn pictures_give_a_new_key() {
    let mut phone = crate::support::with_files();
    let frame = phone.frame();
    let before = first(&frame).body_key.clone().unwrap();
    phone.tap(first(&frame).images.as_ref().unwrap().toggle.action);
    let wire = phone.wire();
    assert_ne!(first(&wire).body_key.as_deref(), Some(&*before));
    assert!(first(&wire).body.is_some());
}

/// Keys of another presenter never match: a key starts with the presenter's first moment.
#[test]
fn keys_start_with_the_presenter() {
    let mut phone = open(plain_body("Lunch at noon?"));
    let key = first(&phone.frame()).body_key.clone().unwrap();
    assert!(
        key.starts_with(&format!("{}-", crate::support::NOW)),
        "{key}"
    );
}
