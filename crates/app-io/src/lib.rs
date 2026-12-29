//! dail I/O: MIME parse/build, HTML→text, config (TOML), profile directories and the local `Store`.

pub mod autoconfig;
pub mod breaker;
pub mod calendar;
pub mod compose;
pub mod config;
pub mod document;
mod footnotes;
pub mod fulltext;
pub mod images;
pub mod markdown;
pub mod mime;
pub mod original;
pub mod pdf;
pub mod plain;
pub mod profile;
pub mod settings_blob;
pub mod store;
pub mod update;

pub use config::{AccountConfig, Config, ConfigStore, RemoteConfig, ServeConfig, ServeDevice};
pub use profile::ProfileDirs;
pub use store::{BlobDir, Compacted, IoError, ProfileStore, RedbStore, Store, blob_id};
