//! Integration tests of `app-testkit`, built as one binary: a crate links one test executable
//! instead of one per file.

mod blackout;
mod compose;
mod device_credentials;
mod direct;
mod edit_draft;
mod error_codes;
mod folders;
mod media;
mod offline;
mod original;
mod pairing;
mod pins;
mod remote;
mod remote_accounts;
mod remote_offline;
mod remote_scope;
mod search;
mod settings_sync;
mod testkit;
mod triage;
mod undo_send;
mod updates;
