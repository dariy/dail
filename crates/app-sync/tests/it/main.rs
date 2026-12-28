//! Integration tests of `app-sync`, built as one binary: a crate links one test executable
//! instead of one per file.

mod support;

mod audit;
mod bodies;
mod draft_files;
mod ipc;
mod live;
mod live_it;
mod saves;
mod serve;
mod session;
mod user_connection;
mod zone;
