//! When the frame asks for a tick (FLOW-7): `next_tick_ms` is the time until something on screen
//! changes with the clock alone, one cause at a time, and `null` when nothing does.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::panic)]

use app_core::{Addr, Command, SettingsSection};
use app_mobile::UiEvent;
use app_mobile::event::Field;

use std::cell::Cell;

use app_mobile::Mobile;

use crate::support::{NOW, Phone, advance, configure, inbox_of, plain_body};

/// The fixture's last sync (`support::synced_state`): `synced 9h ago` at [`NOW`].
const SYNCED: i64 = app_testkit::synced::START_MS;

/// When `synced 9h ago` reads `synced 10h ago`, from [`NOW`].
const TEN_HOURS: u64 = (SYNCED + 10 * 3_600_000 - NOW).unsigned_abs();

fn subtitle(phone: &mut Phone) -> String {
    phone.frame().top_bar.subtitle.unwrap()
}

#[test]
fn a_quiet_inbox_ticks_when_its_age_moves_on_not_every_second() {
    let mut phone = Phone::inbox(360, 800);
    assert_eq!(subtitle(&mut phone), "synced 9h ago");
    assert_eq!(phone.frame().next_tick_ms, Some(TEN_HOURS));
    advance(i64::try_from(TEN_HOURS).unwrap() - 1);
    assert_eq!(subtitle(&mut phone), "synced 9h ago", "nothing changed yet");
    assert_eq!(phone.frame().next_tick_ms, Some(50), "at least 50 ms");
    advance(1);
    assert_eq!(subtitle(&mut phone), "synced 10h ago");
    assert_eq!(phone.frame().next_tick_ms, Some(3_600_000), "the next hour");
}

#[test]
fn the_next_poll_counts_down_by_the_minute_then_by_the_second() {
    let mut phone = Phone::inbox(360, 800);
    let mut state = phone.state().clone();
    state.status.next_poll_ms = Some(NOW + 90_500);
    phone.engine = app_core::Engine::new(state);
    assert_eq!(subtitle(&mut phone), "synced 9h ago · next in 1m");
    assert_eq!(phone.frame().next_tick_ms, Some(30_501));
    advance(30_501);
    assert_eq!(subtitle(&mut phone), "synced 9h ago · next in 59s");
    assert_eq!(phone.frame().next_tick_ms, Some(1000));
}

#[test]
fn the_list_dates_change_at_midnight() {
    let mut phone = Phone::inbox(360, 800);
    let mut state = phone.state().clone();
    // Never synced: the top bar shows no age, so only the dates change with the clock.
    for sync in state.status.sync.values_mut() {
        sync.last_sync_ms = None;
    }
    phone.engine = app_core::Engine::new(state);
    assert_eq!(subtitle(&mut phone), "not synced");
    // NOW is 08:00 UTC: midnight is 16 hours away.
    assert_eq!(phone.frame().next_tick_ms, Some(16 * 3_600_000));
}

#[test]
fn an_open_message_ticks_for_its_timer_and_not_after_it_is_marked_read() {
    let mut phone = Phone::inbox(360, 800);
    let (_, threads) = inbox_of(phone.state());
    let thread = threads
        .iter()
        .copied()
        .find(|t| {
            let state = phone.state();
            state.threads[t]
                .messages
                .iter()
                .any(|m| !state.messages[m].flags.seen)
        })
        .unwrap();
    // Its bodies are read: a missing one ticks of its own (FLOW-16, `loading.rs`).
    let count = phone.state().threads[&thread].messages.len();
    phone.bodies = Some(vec![plain_body("Lunch at noon?"); count]);
    phone.dispatch(Command::OpenThread { id: thread });
    phone.frame();
    let delay = phone.state().settings.mark_read_after_ms;
    assert_eq!(phone.frame().next_tick_ms, Some(delay));
    advance(500);
    assert_eq!(phone.frame().next_tick_ms, Some(delay - 500));
    advance(i64::try_from(delay).unwrap() - 500);
    phone.event(UiEvent::Tick);
    assert!(
        phone
            .take()
            .iter()
            .any(|r| matches!(r.cmd, Command::MarkRead { .. }))
    );
    // Read: the snackbar offers to undo it for a while, then only the age is left.
    assert_eq!(phone.frame().next_tick_ms, Some(6_000));
    advance(6_000);
    assert_eq!(phone.frame().next_tick_ms, Some(TEN_HOURS - delay - 6_000));
}

#[test]
fn a_scheduled_send_counts_down_by_the_second() {
    let mut phone = Phone::inbox(360, 800);
    let account = *phone.state().accounts.keys().next().unwrap();
    phone.dispatch(Command::CreateDraft {
        account,
        to: vec![Addr {
            name: None,
            email: "bob@example.org".to_owned(),
        }],
        cc: Vec::new(),
        bcc: Vec::new(),
        subject: "Hi".into(),
        body: String::new(),
    });
    let id = *phone.state().drafts.keys().next().unwrap();
    phone.dispatch(Command::SendDraft { id });
    assert!(phone.state().drafts[&id].send_at.is_some());
    assert_eq!(phone.frame().next_tick_ms, Some(1000));
    advance(300);
    assert_eq!(phone.frame().next_tick_ms, Some(700));
    phone.dispatch(Command::CancelSend { id });
    assert_eq!(
        phone.frame().next_tick_ms,
        Some(TEN_HOURS - 300),
        "cancelled: only the age is left"
    );
}

#[test]
fn the_snackbar_ticks_at_its_end() {
    let mut phone = Phone::inbox(360, 800);
    phone.mobile.notify("Could not copy the file");
    let frame = phone.frame();
    assert!(frame.snackbar.is_some());
    assert_eq!(frame.next_tick_ms, Some(6_000));
    advance(6_000);
    let frame = phone.frame();
    assert!(frame.snackbar.is_none(), "gone at its end");
    assert_eq!(frame.next_tick_ms, Some(TEN_HOURS - 6_000));
}

#[test]
fn the_undo_window_ticks_at_its_end() {
    let mut phone = Phone::inbox(360, 800);
    let rows = phone.frame().list.unwrap().rows;
    phone.event(UiEvent::Swipe {
        action: rows[0].swipe_start,
    });
    let frame = phone.frame();
    assert_eq!(
        frame.snackbar.unwrap().action.unwrap().label,
        "Undo",
        "the undo offer"
    );
    assert_eq!(frame.next_tick_ms, Some(6_000));
    advance(6_000);
    let frame = phone.frame();
    assert!(frame.snackbar.is_none());
    assert_eq!(frame.next_tick_ms, Some(TEN_HOURS - 6_000));
}

#[test]
fn typed_text_ticks_once_typing_pauses_and_a_past_due_time_does_not_spin() {
    let mut phone = Phone::inbox(360, 800);
    let fab = phone.frame().fab.unwrap();
    phone.tap(fab.action);
    phone.event(UiEvent::Text {
        field: Field::Subject,
        text: "Lunch?".to_owned(),
    });
    assert_eq!(phone.frame().next_tick_ms, Some(1_000));
    // No tick came (a busy main thread): the wait is short, never zero.
    advance(5_000);
    assert_eq!(phone.frame().next_tick_ms, Some(50));
    phone.event(UiEvent::Tick);
    assert!(
        phone
            .take()
            .iter()
            .any(|r| matches!(r.cmd, Command::UpdateDraft { .. }))
    );
    // Written back: the snackbar's undo offer, then only the age.
    assert_eq!(phone.frame().next_tick_ms, Some(6_000));
    advance(6_000);
    assert_eq!(phone.frame().next_tick_ms, Some(TEN_HOURS - 11_000));
}

#[test]
fn the_settings_tick_at_the_next_minute_of_the_clock() {
    let mut phone = Phone::inbox(360, 800);
    phone.dispatch(Command::OpenSettings {
        section: Some(SettingsSection::General),
    });
    // NOW is a whole minute: its ages and the Appearance preview move on at the next one.
    assert_eq!(phone.frame().next_tick_ms, Some(60_000));
    advance(25_000);
    assert_eq!(phone.frame().next_tick_ms, Some(35_000));
}

#[test]
fn nothing_ticks_without_accounts() {
    let mut phone = Phone::new(app_core::AppState::default(), 360, 800);
    assert_eq!(phone.frame().next_tick_ms, None);
}

thread_local! {
    /// The next time [`stepping`] reads.
    static STEP: Cell<i64> = const { Cell::new(NOW) };
}

/// A clock a second later at every read.
fn stepping() -> i64 {
    STEP.with(|at| at.replace(at.get() + 1_000))
}

#[test]
fn a_frame_reads_the_clock_once() {
    let mut phone = Phone::inbox(360, 800);
    phone.mobile = Mobile::with_clock(stepping);
    configure(&mut phone, 360, 800, false);
    STEP.with(|at| at.set(NOW));
    phone.mobile.notify("Could not copy the file");
    // The frame's one read is a millisecond before the notice ends: it shows the notice, and its
    // tick, due at once, takes it away. Later reads within the frame would have lost it.
    STEP.with(|at| at.set(NOW + 6_000 - 1));
    let state = phone.state().clone();
    let frame = phone.mobile.frame(&state);
    assert!(frame.snackbar.is_some());
    assert_eq!(frame.next_tick_ms, Some(50));
    let frame = phone.mobile.frame(&state);
    assert!(frame.snackbar.is_none(), "the next frame is later");
}
