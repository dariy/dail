//! Events → requests, dispatched with `Origin::Gui`.

use app_core::{Command, Pane};
use app_mobile::{External, UiEvent};

use crate::support::{Phone, inbox_of, requests_of};

#[test]
fn a_tap_on_a_row_opens_its_thread() {
    let mut phone = Phone::inbox(360, 800);
    let (_, threads) = inbox_of(phone.state());
    let frame = phone.frame();
    let row = &frame.list.unwrap().rows[0];
    assert_eq!(row.thread, threads[0]);
    assert_eq!(
        phone.tap(row.action),
        [Command::OpenThread { id: threads[0] }]
    );
    let frame = phone.frame();
    assert_eq!(frame.reader.unwrap().thread, threads[0]);
    assert!(frame.back, "Back closes the thread");
    // On a phone the message is a page over the list, which stays (MISC-18).
    assert!(frame.list.is_some(), "the list under the page");
}

/// A tick or a reply makes a frame the host has not drawn yet: a tap on the one on screen counts.
#[test]
fn a_tap_on_the_frame_before_still_runs() {
    let mut phone = Phone::inbox(360, 800);
    let (_, threads) = inbox_of(phone.state());
    let drawn = phone.frame().list.unwrap().rows[0].action;
    for _ in 0..3 {
        let _ = phone.frame();
    }
    assert_eq!(phone.tap(drawn), [Command::OpenThread { id: threads[0] }]);
}

/// A palette row of the frame before runs while the palette shows the same step and rows, and
/// not once the step has changed: there it means something else.
#[test]
fn a_palette_row_of_the_frame_before_runs_only_in_its_step() {
    let mut phone = Phone::inbox(360, 800);
    phone.dispatch(Command::OpenPalette {});
    let prompt = |phone: &mut Phone| phone.frame().palette.unwrap().prompt;
    let row = phone.frame().palette.unwrap().sections[0].rows[0].clone();
    // A tick drew the same palette again: the row on screen still chooses.
    let root = prompt(&mut phone);
    phone.event(UiEvent::Tap { action: row.action });
    let step = prompt(&mut phone);
    assert_ne!(step, root, "the row chose its step");
    // The same ID again, now from a frame of another step: nothing.
    phone.event(UiEvent::Tap { action: row.action });
    assert_eq!(prompt(&mut phone), step);
    assert!(phone.frame().palette.is_some());
}

/// FLOW-6: a row keeps its ID while it stays on screen, so a tap on a frame many builds old (a
/// sync burst queued frames before it) still opens the thread.
#[test]
fn a_tap_ten_frames_later_opens_the_thread() {
    let mut phone = Phone::inbox(360, 800);
    let (_, threads) = inbox_of(phone.state());
    let drawn = phone.frame().list.unwrap().rows[0].action;
    for _ in 0..10 {
        let _ = phone.frame();
    }
    assert_eq!(phone.tap(drawn), [Command::OpenThread { id: threads[0] }]);
}

/// FLOW-6: frames over one state are equal but for `revision`, so the apps can skip what did not
/// change: the inbox, an open thread, the drawer, the palette at its root and at a step.
#[test]
fn two_frames_over_one_state_are_equal_but_for_revision() {
    fn same(phone: &mut Phone, what: &str) {
        // The frame after a change (the first one carries the theme, too).
        let _ = phone.frame();
        let first = phone.frame();
        let second = phone.frame();
        assert_eq!(second.revision, first.revision + 1, "{what}");
        let mut first = serde_json::to_value(first).unwrap();
        let mut second = serde_json::to_value(second).unwrap();
        first["revision"] = serde_json::Value::Null;
        second["revision"] = serde_json::Value::Null;
        assert_eq!(first, second, "{what}");
    }
    let mut phone = Phone::inbox(360, 800);
    let (_, threads) = inbox_of(phone.state());
    same(&mut phone, "the inbox");
    phone.dispatch(Command::OpenThread { id: threads[0] });
    same(&mut phone, "an open thread");
    phone.dispatch(Command::FocusPane {
        pane: Pane::Sidebar,
    });
    same(&mut phone, "the drawer");
    // A body with links, a quote and a signature fold.
    let mut phone = Phone::inbox(360, 800);
    phone.bodies = Some(vec![crate::support::html_body(
        "Q3 numbers See the report",
        &crate::support::sample_document(),
    )]);
    phone.dispatch(Command::OpenThread { id: threads[0] });
    assert!(!phone.frame().reader.unwrap().messages[0].links.is_empty());
    same(&mut phone, "a rich body");
    let mut phone = crate::support::rich_phone();
    same(&mut phone, "drafts, a send and an approval");
    // The setup, at its first step and at the next.
    let mut phone = Phone::new(app_core::AppState::default(), 360, 800);
    same(&mut phone, "the setup");
    let setup = phone.frame().setup.unwrap();
    phone.tap(setup.presets[0].action);
    let next = phone.frame().setup.unwrap().actions[0].clone();
    assert_eq!(next.label, "Next");
    phone.tap(next.action);
    assert_ne!(phone.frame().setup.unwrap().step, setup.step);
    same(&mut phone, "a step of the setup");
    let mut phone = Phone::inbox(1280, 800);
    same(&mut phone, "three panes");
    phone.dispatch(Command::OpenPalette {});
    same(&mut phone, "the palette");
    let row = phone.frame().palette.unwrap().sections[0].rows[0].action;
    phone.tap(row);
    assert!(phone.frame().palette.unwrap().prompt.is_some(), "a step");
    same(&mut phone, "a step of the palette");
}

/// FLOW-6: the snackbar's Undo names the step it offered. A tap on a frame that offered an
/// earlier step does nothing once a later one is offered, and a double tap undoes once.
#[test]
fn an_undo_tap_undoes_the_step_it_offered() {
    let mut phone = Phone::inbox(360, 800);
    let undo = |phone: &mut Phone| phone.frame().snackbar.unwrap().action.unwrap().action;
    let rows = phone.frame().list.unwrap().rows;
    phone.event(UiEvent::Swipe {
        action: rows[0].swipe_start,
    });
    let first = undo(&mut phone);
    let rows = phone.frame().list.unwrap().rows;
    phone.event(UiEvent::Swipe {
        action: rows[0].swipe_start,
    });
    let second = undo(&mut phone);
    assert_ne!(first, second);
    assert!(phone.tap(first).is_empty(), "an earlier step's offer");
    let state = phone.state().clone();
    let tap = UiEvent::Tap { action: second };
    assert_eq!(
        requests_of(&phone.mobile.event(tap.clone(), &state)),
        [Command::Undo {}]
    );
    assert!(phone.mobile.event(tap, &state).is_empty(), "once");
    // A frame drawn before the answer (the host draws one at once) offers no Undo.
    let frame = phone.mobile.frame(&state);
    assert!(
        frame.snackbar.and_then(|s| s.action).is_none(),
        "no Undo of the step before"
    );
}

/// FLOW-6: the reader's close button closes its thread, not one opened since.
#[test]
fn a_close_tap_closes_only_its_thread() {
    let mut phone = Phone::inbox(1280, 800);
    let (_, threads) = inbox_of(phone.state());
    phone.dispatch(Command::OpenThread { id: threads[0] });
    let close = phone.frame().reader.unwrap().close.action;
    phone.dispatch(Command::OpenThread { id: threads[1] });
    let now = phone.frame().reader.unwrap().close.action;
    assert_ne!(now, close);
    assert!(phone.tap(close).is_empty());
    assert_eq!(phone.tap(now), [Command::CloseThread {}]);
}

/// FLOW-6: a body with thousands of links to one target gives each its own ID, the same in
/// every frame, without a lookup per pair (`Table::give` walks a bucket once a frame).
#[test]
fn many_equal_links_keep_their_ids() {
    use app_core::document::{Block, Document, Span};
    let mut phone = Phone::inbox(360, 800);
    let (_, threads) = inbox_of(phone.state());
    let link = Span {
        text: "x ".to_owned(),
        link: Some("https://example.org/".to_owned()),
        ..Span::default()
    };
    let document = Document {
        blocks: vec![Block::Paragraph {
            spans: vec![link; 5_000],
        }],
    };
    phone.bodies = Some(vec![crate::support::html_body("x", &document)]);
    phone.dispatch(Command::OpenThread { id: threads[0] });
    // The spans' `link` IDs, in order.
    fn links(value: &serde_json::Value, out: &mut Vec<u64>) {
        match value {
            serde_json::Value::Object(map) => {
                for (key, value) in map {
                    match (key.as_str(), value.as_u64()) {
                        ("link", Some(id)) => out.push(id),
                        _ => links(value, out),
                    }
                }
            }
            serde_json::Value::Array(items) => items.iter().for_each(|v| links(v, out)),
            _ => {}
        }
    }
    let ids = |phone: &mut Phone| {
        let reader = serde_json::to_value(phone.frame().reader.unwrap()).unwrap();
        let mut out = Vec::new();
        links(&reader["messages"][0]["body"], &mut out);
        out
    };
    let first = ids(&mut phone);
    assert_eq!(first.len(), 5_000);
    let unique: std::collections::HashSet<_> = first.iter().collect();
    assert_eq!(unique.len(), first.len(), "unique within a frame");
    assert_eq!(ids(&mut phone), first);
}

#[test]
fn stale_actions_are_ignored() {
    let mut phone = Phone::inbox(360, 800);
    let (_, threads) = inbox_of(phone.state());
    let old = phone.frame().list.unwrap().rows[0].action;
    // The row leaves the list. Its ID works while one of the four newest frames showed it (this
    // one and the three before it), and is never given to another action.
    phone.dispatch(Command::ArchiveThreads {
        ids: vec![threads[0]],
        messages: Vec::new(),
    });
    for _ in 0..4 {
        let rows = phone.frame().list.unwrap().rows;
        assert!(rows.iter().all(|r| r.thread != threads[0]));
        assert!(rows.iter().all(|r| r.action != old && r.long_press != old));
    }
    assert!(phone.tap(old).is_empty());
    assert!(phone.tap(0).is_empty());
    assert!(phone.tap(u32::MAX).is_empty());
}

#[test]
fn swipes_archive_and_trash_with_a_haptic() {
    let mut phone = Phone::inbox(360, 800);
    let (_, threads) = inbox_of(phone.state());
    let rows = phone.frame().list.unwrap().rows;
    phone.event(UiEvent::Swipe {
        action: rows[0].swipe_start,
    });
    let sent = requests_of(&phone.take());
    assert_eq!(
        sent,
        [Command::ArchiveThreads {
            ids: vec![threads[0]],
            messages: Vec::new()
        }]
    );
    assert_eq!(phone.externals(), [External::Haptic]);
    let frame = phone.frame();
    let snackbar = frame.snackbar.unwrap();
    assert_eq!(snackbar.action.as_ref().unwrap().label, "Undo");
    assert_eq!(
        phone.tap(snackbar.action.unwrap().action),
        [Command::Undo {}]
    );
    let rows = phone.frame().list.unwrap().rows;
    assert_eq!(rows[0].thread, threads[0], "undo brought it back");
    phone.event(UiEvent::Swipe {
        action: rows[0].swipe_end,
    });
    assert_eq!(
        requests_of(&phone.take()),
        [Command::TrashThreads {
            ids: vec![threads[0]],
            messages: Vec::new()
        }]
    );
}

#[test]
fn a_long_press_checks_and_taps_then_toggle() {
    let mut phone = Phone::inbox(360, 800);
    let (_, threads) = inbox_of(phone.state());
    let rows = phone.frame().list.unwrap().rows;
    phone.event(UiEvent::LongPress {
        action: rows[1].long_press,
    });
    assert_eq!(phone.state().view.checked, [threads[1]]);
    let frame = phone.frame();
    let list = frame.list.unwrap();
    assert_eq!(list.checked, 1);
    assert!(list.rows[1].checked);
    assert!(frame.back, "Back unchecks");
    assert_eq!(
        phone.tap(list.rows[0].action),
        [Command::CheckThreads {
            ids: vec![threads[0]]
        }]
    );
    let rows = phone.frame().list.unwrap().rows;
    phone.tap(rows[0].action);
    let second = phone.frame().list.unwrap().rows[1].action;
    phone.tap(second);
    assert!(phone.state().view.checked.is_empty());
}

#[test]
fn back_closes_the_thread_then_leaves_the_app() {
    let mut phone = Phone::inbox(360, 800);
    let (_, threads) = inbox_of(phone.state());
    phone.dispatch(Command::OpenThread { id: threads[0] });
    assert!(phone.frame().back);
    phone.event(UiEvent::Back);
    assert_eq!(phone.state().view.thread, None);
    assert!(!phone.frame().back, "Android takes Back now");
    phone.take();
    phone.event(UiEvent::Back);
    assert!(phone.take().is_empty());
}

#[test]
fn the_drawer_opens_from_the_menu_and_back_closes_it() {
    let mut phone = Phone::inbox(360, 800);
    let nav = phone.frame().top_bar.navigation.unwrap();
    assert_eq!(nav.icon.as_deref(), Some("menu"));
    assert_eq!(
        phone.tap(nav.action),
        [Command::FocusPane {
            pane: Pane::Sidebar
        }]
    );
    let frame = phone.frame();
    assert!(frame.back);
    let drawer = frame.drawer.unwrap();
    let sent = drawer.accounts[0]
        .mailboxes
        .iter()
        .find(|m| m.icon == "send")
        .unwrap()
        .action;
    phone.event(UiEvent::Back);
    assert_eq!(phone.state().view.focus, Pane::List);
    // The drawer's IDs die a few frames after it (the table keeps four frames).
    for _ in 0..4 {
        let _ = phone.frame();
    }
    assert!(phone.tap(sent).is_empty());
}

#[test]
fn compose_opens_a_new_draft() {
    let mut phone = Phone::inbox(360, 800);
    let fab = phone.frame().fab.unwrap();
    let sent = phone.tap(fab.action);
    assert!(matches!(sent[0], Command::CreateDraft { .. }));
    assert!(matches!(sent[1], Command::OpenComposer { .. }));
    let frame = phone.frame();
    assert!(frame.composer.is_some());
    assert!(frame.fab.is_none());
}

#[test]
fn refresh_and_keys() {
    let mut phone = Phone::inbox(360, 800);
    let _ = phone.frame();
    phone.event(UiEvent::Refresh);
    assert_eq!(
        requests_of(&phone.take()),
        [Command::SyncNow { account: None }]
    );
    let (_, threads) = inbox_of(phone.state());
    phone.dispatch(Command::OpenThread { id: threads[0] });
    phone.event(UiEvent::Key {
        chord: "Escape".to_owned(),
    });
    assert_eq!(phone.state().view.thread, None);
    phone.take();
    phone.event(UiEvent::Key {
        chord: "not a chord".to_owned(),
    });
    assert!(phone.take().is_empty());
}

#[test]
fn bodies_load_for_the_open_thread() {
    let mut phone = Phone::inbox(700, 1000);
    let (_, threads) = inbox_of(phone.state());
    phone.dispatch(Command::OpenThread { id: threads[0] });
    let _ = phone.frame();
    let frame = phone.frame();
    let reader = frame.reader.unwrap();
    let expanded = reader.messages.iter().find(|m| m.expanded).unwrap();
    // FLOW-16: a body not read yet holds its place, and says nothing for its first 300 ms.
    assert!(expanded.body.is_some() || expanded.placeholder);
}

#[test]
fn the_bulk_bar_acts_on_the_checked_threads() {
    let mut phone = Phone::inbox(360, 800);
    let (_, threads) = inbox_of(phone.state());
    assert!(phone.frame().bulk.is_none());
    let rows = phone.frame().list.unwrap().rows;
    phone.event(UiEvent::LongPress {
        action: rows[0].long_press,
    });
    assert_eq!(phone.externals(), [External::Haptic]);
    let rows = phone.frame().list.unwrap().rows;
    phone.tap(rows[1].action);
    let bulk = phone.frame().bulk.unwrap();
    assert_eq!(bulk.title, "2 selected");
    let labels: Vec<_> = bulk.actions.iter().map(|b| b.label.as_str()).collect();
    assert_eq!(labels, ["Archive", "Trash", "Mark read", "Move…"]);
    // TCH-2: the rest is in the ⋯ menu of a phone.
    let more: Vec<_> = bulk.overflow.iter().map(|b| b.label.as_str()).collect();
    assert_eq!(more, ["Junk", "Star", "Pin", "Search or run a command"]);
    // PAR-1: *Move…* of the checked threads asks for the folder in the palette.
    assert_eq!(phone.tap(bulk.actions[3].action), [Command::OpenPalette {}]);
    let bulk = phone.frame().bulk.unwrap();
    let sent = phone.tap(bulk.overflow[1].action);
    let ids = match &sent[0] {
        Command::Star { ids, .. } => ids.clone(),
        _ => Vec::new(),
    };
    assert_eq!(ids.len(), 2);
    assert!(ids.contains(&threads[0]) && ids.contains(&threads[1]));
    let close = phone.frame().bulk.unwrap().close;
    assert_eq!(
        phone.tap(close.action),
        [Command::UncheckThreads { ids: Vec::new() }]
    );
    assert!(phone.frame().bulk.is_none());
}

#[test]
fn the_open_message_has_a_close_button() {
    // MISC-7: the × beside the subject closes the message.
    let mut phone = Phone::inbox(360, 800);
    let (_, threads) = inbox_of(phone.state());
    phone.dispatch(Command::OpenThread { id: threads[0] });
    let close = phone.frame().reader.unwrap().close;
    assert_eq!(
        (close.icon.as_deref(), close.label.as_str()),
        (Some("close"), "Close message")
    );
    assert_eq!(phone.tap(close.action), [Command::CloseThread {}]);
}
