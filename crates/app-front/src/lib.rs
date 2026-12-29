//! The toolkit-free half of dail's front-ends (ADR 0004): rules that the GUI (`app-gui`) and the
//! terminal UI (`app-tui`) share, so that neither re-derives the other's.
//!
//! Everything here reads `&AppState` (or a receipt) and returns values or `Command`s; nothing
//! draws, and nothing talks to a session.

pub mod a11y;
pub mod actions;
pub mod advance;
pub mod alerts;
pub mod approvals;
pub mod autoread;
pub mod body;
pub mod certs;
pub mod compose;
pub mod connect;
pub mod device_login;
pub mod fold;
pub mod format;
pub mod highlight;
pub mod i18n;
pub mod identities;
pub mod keymap;
pub mod mailbox;
pub mod mailto;
pub mod message_actions;
pub mod notice;
pub mod pairing;
pub mod palette;
pub mod panes;
pub mod providers;
pub mod qr;
pub mod reach;
pub mod result;
pub mod rules;
pub mod sample;
pub mod scope;
pub mod server;
pub mod servers;
pub mod status;
pub mod synced;
pub mod text;
pub mod updates;
