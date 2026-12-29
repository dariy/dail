//! `config.toml`, `ConfigStore` and profile directories.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used)]

use std::path::PathBuf;

use app_core::{
    Account, AccountId, AccountStatus, AppState, Endpoint, PersistDelta, ProviderPreset, SecretRef,
    Security, Settings, UpdateChecks, ViewPrefs,
};
use app_io::{Config, ConfigStore, IoError, ProfileDirs, Store};

/// A fresh, empty directory under the system temp dir, unique per test.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dail-io-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn account(n: u128, email: &str) -> Account {
    let id = AccountId::from_uuid(uuid::Uuid::from_u128(n));
    Account {
        id,
        display_name: format!("Account {n}"),
        email: email.to_owned(),
        login: None,
        preset: ProviderPreset::Custom,
        imap: Endpoint {
            host: "mail.example.org".into(),
            port: 143,
            security: Security::StartTls,
        },
        smtp: Endpoint {
            host: "mail.example.org".into(),
            port: 465,
            security: Security::Tls,
        },
        secret: SecretRef::for_account(id),
        status: AccountStatus::Verified { at_ms: 5 },
        identities: Vec::new(),
        managesieve: None,
        trusted_certs: Vec::new(),
    }
}

fn state_with_accounts() -> AppState {
    let mut state = AppState::default();
    state.settings.poll_secs = 300;
    state
        .settings
        .images_from
        .insert("news@example.org".to_owned());
    state.settings.key_preset = app_core::KeyPreset::Vim;
    state
        .settings
        .keys
        .insert("archive_threads".to_owned(), vec!["y".to_owned()]);
    for mut account in [account(1, "a@example.org"), account(2, "b@example.org")] {
        if account.email == "a@example.org" {
            account.identities.push(app_core::Identity {
                email: "sales@example.org".into(),
                name: Some("Sales".into()),
                signature: Some("Sales team\nExample".into()),
            });
        }
        state.accounts.insert(account.id, account);
    }
    state
}

#[test]
fn config_round_trips_and_drops_runtime_status() {
    let state = state_with_accounts();
    let config = Config::from_state(&state);
    let text = config.to_toml().unwrap();
    insta::assert_snapshot!("config_toml", text);
    assert!(!text.to_lowercase().contains("password ="));

    let parsed = Config::parse(&text, "config.toml".as_ref()).unwrap();
    assert_eq!(parsed, config);
    let mut restored = AppState::default();
    parsed.apply_to(&mut restored);
    assert_eq!(restored.settings, state.settings);
    let ids: Vec<_> = restored.accounts.keys().collect();
    assert_eq!(ids, state.accounts.keys().collect::<Vec<_>>(), "order kept");
    assert!(
        restored
            .accounts
            .values()
            .all(|a| a.status == AccountStatus::Unverified)
    );
}

#[test]
fn partial_and_empty_configs_take_defaults() {
    let config = Config::parse("", "c.toml".as_ref()).unwrap();
    assert_eq!(config, Config::default());
    let config = Config::parse("[settings]\npoll_secs = 60\n", "c.toml".as_ref()).unwrap();
    assert_eq!(
        config.settings,
        Settings {
            poll_secs: 60,
            ..Settings::default()
        }
    );
}

/// Wave 7 F3: the update policy is `[settings.updates]`; the first-run answer survives a restart.
#[test]
fn the_update_policy_is_saved_in_settings_updates() {
    let mut state = AppState::default();
    state.settings.updates.checks = UpdateChecks::On;
    state.settings.updates.interval_hours = 168;
    state.settings.updates.skipped_version = Some("1.2.3".to_owned());
    let text = Config::from_state(&state).to_toml().unwrap();
    assert!(text.contains("[settings.updates]"), "{text}");
    assert!(text.contains("checks = \"on\""), "{text}");
    let config = Config::parse(&text, "c.toml".as_ref()).unwrap();
    assert_eq!(config.settings.updates, state.settings.updates);

    let text = "[settings.updates]\nchecks = \"off\"\n";
    let config = Config::parse(text, "c.toml".as_ref()).unwrap();
    assert_eq!(config.settings.updates.checks, UpdateChecks::Off);
    assert_eq!(config.settings.updates.interval_hours, 24);
    // Not asked yet unless the file says otherwise.
    let config = Config::parse("", "c.toml".as_ref()).unwrap();
    assert_eq!(config.settings.updates.checks, UpdateChecks::Unset);
}

#[test]
fn invalid_configs_are_rejected_with_the_path() {
    let bad = [
        "settings = [",
        "[settings]\npoll_secs = 1\n",
        "[settings]\npoll_secs = -5\n",
        "[settings.updates]\ninterval_hours = 0\n",
        "[settings.updates]\ninterval_hours = 721\n",
        "[settings.updates]\nchecks = \"sometimes\"\n",
    ];
    for text in bad {
        let err = Config::parse(text, "/x/config.toml".as_ref()).unwrap_err();
        assert!(
            matches!(err, IoError::Config { ref path, .. } if path == "/x/config.toml"),
            "{text}: {err}"
        );
    }

    let mut config = Config::from_state(&state_with_accounts());
    config.accounts[1].email = "A@example.org".into();
    let err = Config::parse(&config.to_toml().unwrap(), "c.toml".as_ref()).unwrap_err();
    assert!(err.to_string().contains("duplicate account email"), "{err}");

    let mut config = Config::from_state(&state_with_accounts());
    config.accounts[1].id = config.accounts[0].id;
    let err = Config::parse(&config.to_toml().unwrap(), "c.toml".as_ref()).unwrap_err();
    assert!(err.to_string().contains("duplicate account id"), "{err}");
}

#[test]
fn load_missing_is_none_and_save_is_atomic() {
    let dir = scratch("save");
    let path = dir.join("config.toml");
    assert_eq!(Config::load(&path).unwrap(), None);
    let config = Config::from_state(&state_with_accounts());
    config.save(&path).unwrap();
    assert!(!dir.join("config.toml.tmp").exists());
    assert_eq!(Config::load(&path).unwrap(), Some(config));

    let err = Config::default()
        .save(&dir.join("missing-dir/config.toml"))
        .unwrap_err();
    assert!(matches!(err, IoError::Fs { .. }), "{err}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn config_store_applies_deltas_and_reloads() {
    let dir = scratch("store");
    let path = dir.join("config.toml");
    let store = ConfigStore::open(&path).unwrap();
    assert_eq!(store.load_snapshot().unwrap(), None);

    let a = account(1, "a@example.org");
    let b = account(2, "b@example.org");
    store.apply(&PersistDelta::Account(a.clone())).unwrap();
    store.apply(&PersistDelta::Account(b.clone())).unwrap();
    let renamed = Account {
        display_name: "Renamed".into(),
        ..a.clone()
    };
    store.apply(&PersistDelta::Account(renamed)).unwrap();
    store.apply(&PersistDelta::AccountRemoved(b.id)).unwrap();
    store
        .apply(&PersistDelta::Settings(Settings {
            history_cap: 50,
            ..Settings::default()
        }))
        .unwrap();

    let reopened = ConfigStore::open(&path).unwrap();
    let state = reopened.load_snapshot().unwrap().unwrap();
    assert_eq!(state.settings.history_cap, 50);
    assert_eq!(state.accounts.len(), 1);
    assert_eq!(state.accounts[&a.id].display_name, "Renamed");
    assert_eq!(state, store.load_snapshot().unwrap().unwrap());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn view_preferences_are_saved_in_a_view_table() {
    let dir = scratch("view");
    let path = dir.join("config.toml");
    let store = ConfigStore::open(&path).unwrap();
    store
        .apply(&PersistDelta::Account(account(1, "a@example.org")))
        .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        !text.contains("[view]"),
        "defaults are not written:\n{text}"
    );

    let prefs = ViewPrefs {
        sidebar_collapsed: true,
        ..ViewPrefs::default()
    };
    store.apply(&PersistDelta::View(prefs.clone())).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("[view]\nsidebar_collapsed = true"), "{text}");

    let state = ConfigStore::open(&path)
        .unwrap()
        .load_snapshot()
        .unwrap()
        .unwrap();
    assert_eq!(state.view.prefs(), prefs);
    assert!(state.view.sidebar_collapsed);
    assert_eq!(Config::from_state(&state).view, prefs);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn config_store_open_fails_on_invalid_file() {
    let dir = scratch("invalid");
    let path = dir.join("config.toml");
    std::fs::write(&path, "not = [valid").unwrap();
    assert!(matches!(
        ConfigStore::open(&path),
        Err(IoError::Config { .. })
    ));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn profile_dirs_layout_and_names() {
    let profile = ProfileDirs::at("/p");
    assert_eq!(profile.config_file(), PathBuf::from("/p/config.toml"));
    assert_eq!(profile.state_db(), PathBuf::from("/p/state.redb"));
    assert_eq!(profile.blobs_dir(), PathBuf::from("/p/blobs"));
    assert_eq!(profile.logs_dir(), PathBuf::from("/p/logs"));
    assert_eq!(profile.lock_file(), PathBuf::from("/p/lock"));

    for bad in ["", "../etc", "a/b", "white space", "ü"] {
        assert!(
            matches!(ProfileDirs::named(bad), Err(IoError::InvalidProfile(_))),
            "{bad:?}"
        );
    }
    if let Ok(named) = ProfileDirs::named("work_2") {
        assert!(named.root().ends_with("profiles/work_2"));
    }
}

#[test]
fn ensure_creates_a_private_directory() {
    let dir = scratch("ensure");
    let profile = ProfileDirs::at(dir.join("profiles/default"));
    profile.ensure().unwrap();
    profile.ensure().unwrap();
    assert!(profile.root().is_dir());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(profile.root())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn legacy_high_contrast_themes_map_onto_names() {
    let config = Config::parse("[settings]\ntheme = 3\n", "c.toml".as_ref()).unwrap();
    assert_eq!(config.settings.theme, 2);
    assert_eq!(config.settings.theme_dark, "dail-dark-hc");
    assert_eq!(config.settings.theme_light, "dail-light");
    let config = Config::parse("[settings]\ntheme = 4\n", "c.toml".as_ref()).unwrap();
    assert_eq!(config.settings.theme, 1);
    assert_eq!(config.settings.theme_light, "dail-light-hc");
    let config = Config::parse(
        "[settings]\ntheme = 0\ntheme_dark = \"midnight\"\nlist_density = 1\n",
        "c.toml".as_ref(),
    )
    .unwrap();
    assert_eq!(
        (
            config.settings.theme,
            config.settings.theme_dark.as_str(),
            config.settings.list_density
        ),
        (0, "midnight", 1)
    );
}

#[test]
fn a_managesieve_server_round_trips_and_old_configs_have_none() {
    let mut state = AppState::default();
    let mut dovecot = account(7, "me@self.example");
    let sieve = Endpoint {
        host: "mail.self.example".into(),
        port: 4190,
        security: Security::StartTls,
    };
    dovecot.managesieve = Some(sieve.clone());
    state.accounts.insert(dovecot.id, dovecot);
    let text = Config::from_state(&state).to_toml().unwrap();
    assert!(text.contains("[account.managesieve]"), "{text}");
    let parsed = Config::parse(&text, "config.toml".as_ref()).unwrap();
    let mut restored = AppState::default();
    parsed.apply_to(&mut restored);
    let account = restored.accounts.values().next().unwrap();
    assert_eq!(account.managesieve, Some(sieve.clone()));
    assert_eq!(account.managesieve(), Some(sieve));

    // A config written before SET-8 has no `managesieve`: it loads, and none is configured.
    let old = text
        .split("[account.managesieve]")
        .next()
        .unwrap()
        .to_owned();
    let parsed = Config::parse(&old, "config.toml".as_ref()).unwrap();
    assert_eq!(parsed.accounts[0].managesieve, None);
    assert_eq!(parsed.accounts[0].to_account().managesieve(), None);
    assert!(
        !Config::from_state(&state_with_accounts())
            .to_toml()
            .unwrap()
            .contains("managesieve")
    );
}

fn pinned_server() -> app_core::ServerEndpoint {
    app_core::ServerEndpoint {
        host: "home.tail1234.ts.net".into(),
        port: 7443,
        offered: Some("ab".repeat(32)),
        pairing: None,
        fingerprint: Some("ab".repeat(32)),
        token: Some(SecretRef::for_server(uuid::Uuid::from_u128(9))),
    }
}

#[test]
fn a_remote_profile_round_trips_and_opens_in_mirror_mode() {
    let dir = scratch("remote");
    let path = dir.join("config.toml");
    let store = ConfigStore::open(&path).unwrap();
    store
        .apply(&PersistDelta::Remote(Some(pinned_server())))
        .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("[remote]"), "{text}");
    assert!(text.contains("host = \"home.tail1234.ts.net\""), "{text}");
    assert!(text.contains("[remote.token]"), "{text}");
    assert!(text.contains("user = \"server/"), "{text}");
    // Only the pinned fingerprint is kept, never an offer.
    assert_eq!(text.matches(&"ab".repeat(32)).count(), 1, "{text}");

    let state = ConfigStore::open(&path)
        .unwrap()
        .load_snapshot()
        .unwrap()
        .unwrap();
    let link = state.link.as_ref().unwrap();
    assert_eq!(link.status, app_core::LinkStatus::Connecting);
    let server = link.server.as_ref().unwrap();
    assert_eq!(
        server,
        &app_core::ServerEndpoint {
            offered: None,
            ..pinned_server()
        }
    );
    assert_eq!(
        Config::from_state(&state).remote,
        Config::parse(&text, &path).unwrap().remote
    );

    // The mirror's accounts are the server's: they never reach the config.
    store
        .apply(&PersistDelta::Account(account(1, "a@example.org")))
        .unwrap();
    store
        .apply(&PersistDelta::AccountRemoved(AccountId::from_uuid(
            uuid::Uuid::from_u128(1),
        )))
        .unwrap();
    assert!(Config::load(&path).unwrap().unwrap().accounts.is_empty());

    // `disconnect_server` removes the table: a plain profile again.
    store.apply(&PersistDelta::Remote(None)).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains("remote"), "{text}");
    let state = ConfigStore::open(&path)
        .unwrap()
        .load_snapshot()
        .unwrap()
        .unwrap();
    assert!(state.link.is_none());
}

#[test]
fn a_config_with_remote_and_accounts_is_refused() {
    let dir = scratch("remote-accounts");
    let path = dir.join("config.toml");
    let mut config = Config::from_state(&state_with_accounts());
    config.remote = app_io::RemoteConfig::from_endpoint(&pinned_server());
    std::fs::write(&path, config.to_toml().unwrap()).unwrap();
    let err = ConfigStore::open(&path).unwrap_err();
    assert!(
        matches!(err, IoError::RemoteWithAccounts { accounts: 2, .. }),
        "{err}"
    );
    assert!(err.to_string().starts_with("ERR108: "), "{err}");
    assert!(err.to_string().contains("[remote]"), "{err}");

    // A store never writes such a file.
    let plain = scratch("remote-accounts-store").join("config.toml");
    let store = ConfigStore::open(&plain).unwrap();
    store
        .apply(&PersistDelta::Account(account(1, "a@example.org")))
        .unwrap();
    let refused = store
        .apply(&PersistDelta::Remote(Some(pinned_server())))
        .unwrap_err();
    assert!(
        matches!(refused, IoError::RemoteWithAccounts { .. }),
        "{refused}"
    );
    assert!(Config::load(&plain).unwrap().unwrap().remote.is_none());

    // An unpinned server (a pairing) is not a remote profile; a bad fingerprint is refused.
    let unpinned = app_core::ServerEndpoint {
        fingerprint: None,
        ..pinned_server()
    };
    assert!(app_io::RemoteConfig::from_endpoint(&unpinned).is_none());
    let bad = "[remote]\nhost = \"h\"\nport = 7443\nfingerprint = \"AB\"\n\n[remote.token]\nservice = \"dail\"\nuser = \"server/x\"\n";
    assert!(matches!(
        Config::parse(bad, &path),
        Err(IoError::Config { .. })
    ));
}

/// A `[[serve.devices]]` row written before SRV-15 has no `accounts`: the device carries every
/// account, and writing it back adds nothing. A scope round-trips sorted; an empty list stays
/// "no account", not "every account".
#[test]
fn a_device_row_without_accounts_carries_every_account() {
    use app_core::AccountScope;
    let device = "00000000-0000-0000-0000-0000000000d1";
    let old = format!(
        "[[serve.devices]]\nid = \"{device}\"\nname = \"Phone\"\nrole = \"user\"\ntoken_sha256 = \"{}\"\npaired_at_ms = 5\n",
        "ab".repeat(32)
    );
    let parsed = Config::parse(&old, "config.toml".as_ref()).unwrap();
    let row = &parsed.serve.devices[0];
    assert_eq!(row.accounts, None);
    assert_eq!(row.scope(), AccountScope::All);
    let mut state = AppState::default();
    parsed.apply_to(&mut state);
    assert_eq!(
        state.devices.values().next().unwrap().accounts,
        AccountScope::All
    );
    assert!(!parsed.to_toml().unwrap().contains("accounts"));

    let (a, b) = (
        AccountId::from_uuid(uuid::Uuid::from_u128(0xa1)),
        AccountId::from_uuid(uuid::Uuid::from_u128(0xa2)),
    );
    let mut scoped = parsed.clone();
    scoped.serve.devices[0].set_scope(&AccountScope::Only([b, a].into_iter().collect()));
    let text = scoped.to_toml().unwrap();
    assert!(text.contains("accounts = ["), "{text}");
    assert!(
        text.find(&a.to_string()) < text.find(&b.to_string()),
        "sorted: {text}"
    );
    let back = Config::parse(&text, "config.toml".as_ref()).unwrap();
    assert_eq!(
        back.serve.devices[0].to_device().accounts,
        AccountScope::Only([a, b].into_iter().collect())
    );

    let mut none = parsed.clone();
    none.serve.devices[0].set_scope(&AccountScope::Only(std::collections::BTreeSet::new()));
    let text = none.to_toml().unwrap();
    assert!(text.contains("accounts = []"), "{text}");
    let back = Config::parse(&text, "config.toml".as_ref()).unwrap();
    assert_eq!(
        back.serve.devices[0].scope(),
        AccountScope::Only(std::collections::BTreeSet::new())
    );
    // Back to every account: the key goes away.
    none.serve.devices[0].set_scope(&AccountScope::All);
    assert!(!none.to_toml().unwrap().contains("accounts"));
}

/// RES-2: `[remote]` keeps this device's role and which accounts it holds credentials for, and
/// drops them with the link. No username and no password is part of it.
#[test]
fn a_remote_profile_remembers_its_credentials_without_their_values() {
    let path = scratch("remote-credentials").join("config.toml");
    let store = ConfigStore::open(&path).unwrap();
    let token = pinned_server().token.unwrap();
    let mail = account(1, "a@example.org");
    let row = |account, confirmed| app_core::CredentialRow {
        account,
        verified_ms: Some(5),
        stale: false,
        secret: SecretRef::for_device(&token, account),
        confirmed,
    };
    let device = app_core::LinkDevice {
        role: Some(app_core::DeviceRole::User),
        credentials: vec![
            row(mail.id, Some(app_core::ConfirmedServers::of(&mail))),
            // A first login test ran when dail stopped.
            row(AccountId::from_uuid(uuid::Uuid::from_u128(2)), None),
        ],
    };
    // Without a link there is nothing to hold them.
    let delta = PersistDelta::LinkDevice(device.clone());
    store.apply(&delta).unwrap();
    assert!(Config::load(&path).unwrap().unwrap().remote.is_none());
    let pin = PersistDelta::Remote(Some(pinned_server()));
    store.apply(&pin).unwrap();
    store.apply(&delta).unwrap();
    // Written again, the server's row keeps the device's part.
    store.apply(&pin).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("role = \"user\""), "{text}");
    assert!(text.contains("[[remote.credentials]]"), "{text}");
    assert!(
        !text.contains("login") && !text.contains("password ="),
        "{text}"
    );
    let state = ConfigStore::open(&path)
        .unwrap()
        .load_snapshot()
        .unwrap()
        .unwrap();
    let link = state.link.as_ref().unwrap();
    assert_eq!(link.role, device.role);
    assert!(link.credentials[&mail.id].kept());
    assert_eq!(link.credentials.len(), 2);
    let config = Config::load(&path).unwrap().unwrap();
    assert_eq!(config.remote.unwrap().device(), device);
    store.apply(&PersistDelta::Remote(None)).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains("remote"), "{text}");
}
