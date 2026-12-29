//! The `listing` fixture: the store screenshots' mailboxes (STORE-18).

// reason: test helpers build fixtures; a failure is the test failing.
#![allow(clippy::unwrap_used)]

use std::path::Path;

use app_io::mime;
use app_testkit::{FakeMessage, Fixture, listing::listing};

/// 2026-12-01 09:41 UTC, and its midnight.
const NOW_MS: i64 = 1_796_118_060_000;
const MIDNIGHT_MS: i64 = 1_796_083_200_000;

fn inboxes() -> Vec<(String, Vec<FakeMessage>)> {
    let fixture = listing(NOW_MS).unwrap();
    fixture
        .accounts
        .into_iter()
        .map(|account| {
            let inbox = account.mailboxes.into_iter().find(|m| m.path == "INBOX");
            (account.email, inbox.unwrap().messages)
        })
        .collect()
}

#[test]
fn every_store_language_has_a_person_with_two_accounts() {
    assert!(Fixture::builtin("listing").is_ok());
    let listings = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fastlane/metadata/android");
    let languages = std::fs::read_dir(listings).unwrap().count();
    let inboxes = inboxes();
    assert_eq!(inboxes.len(), 2 * languages);
    assert_eq!(inboxes[0].0, "nora@hale.example", "the demo opens English");
    for pair in inboxes.chunks(2) {
        assert_eq!((pair[0].1.len(), pair[1].1.len()), (8, 4), "{}", pair[0].0);
    }
}

#[test]
fn the_mail_is_readable_and_came_today() {
    for (email, messages) in inboxes() {
        for message in &messages {
            let header = mime::summarize_headers(message.raw.as_bytes());
            let from = header.from[0].name.clone().unwrap();
            for text in [&from, &header.subject] {
                assert!(
                    !text.is_empty() && !text.contains(['\u{fffd}', '?']),
                    "{text}"
                );
            }
            assert_eq!(header.to[0].email, email);
        }
        // The newest four of the person's own, three of the studio's: this morning.
        let today = if messages.len() == 8 { 4 } else { 3 };
        for message in messages.iter().rev().take(today) {
            let date = mime::summarize_headers(message.raw.as_bytes()).date_ms;
            assert!((MIDNIGHT_MS..NOW_MS).contains(&date), "{email}: {date}");
        }
    }
}

/// The reader's screenshot says that nothing tracks it: the message does try.
#[test]
fn the_shop_s_tracking_pixel_is_dropped_and_its_own_picture_kept() {
    let mut shops = 0;
    for (email, messages) in inboxes() {
        for message in messages.iter().filter(|m| m.raw.contains("open.gif")) {
            shops += 1;
            let document = mime::readable_document(message.raw.as_bytes()).unwrap();
            assert_eq!(document.images(), ["window"], "{email}");
            let shown = format!("{document:?}");
            assert!(!shown.contains("pixel.example"), "{email}: {shown}");
            let files = mime::parse_message(message.raw.as_bytes()).attachments;
            assert_eq!(files.len(), 1, "{email}: the picture alone");
            assert!(files[0].inline && files[0].filename.is_some(), "{email}");
        }
    }
    assert_eq!(shops, inboxes().len() / 2);
}
