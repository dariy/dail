//! dail's Android host (ADR 0009, `ARCHITECTURE.md §7.5`), built as `libdail.so`.
//!
//! The session, the presenter and the six calls are `app-host`'s (ADR 0010). This crate adds what
//! is Android's: the JNI exports (`jni.rs`), keyring's Keystore store (`secrets`) and logcat
//! (`logging`), passed to the host as [`PLATFORM`].

mod jni;
pub mod logging;
pub mod secrets;

/// Android's credential store and logs, for `app_host::calls::open`, and the `Android` install kind: notify only,
/// the banner opens the release page. An install by an app store or Obtainium (`Config::installer`, from Kotlin)
/// checks nothing: they update the app, and Play bans updating outside its own mechanism (STORE-15, MISC-55; ADR
/// 0011 amended).
pub const PLATFORM: app_host::Platform = app_host::Platform {
    secrets: secrets::store,
    logging: logging::init,
    install: Some(app_core::InstallKind::Android),
};
