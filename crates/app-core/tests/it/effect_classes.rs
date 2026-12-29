//! Effect classes (FLOW-17, ADR 0018): the table of `Effect::class` and `Effect::passes`, the
//! class the engine chooses by cause, and `drop_preloads` after a navigation.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeSet;

use app_core::update::{InstallKind, UpdateArtifact};
use app_core::{
    AccountId, AccountScope, Addr, Command, DeviceId, DeviceRole, DraftId, Effect, EffectClass,
    Endpoint, Event, FolderAction, ImapLogin, MailboxId, MessageId, OpId, OutgoingMessage,
    PersistDelta, Query, Secret, SecretRef, Security, SmtpLogin,
};

use crate::support::{Mail, mail, names};

fn id(n: u128) -> uuid::Uuid {
    uuid::Uuid::from_u128(n)
}

fn endpoint() -> Endpoint {
    Endpoint {
        host: "imap.example.com".into(),
        port: 993,
        security: Security::Tls,
    }
}

fn account() -> AccountId {
    AccountId::from_uuid(id(1))
}

fn imap() -> ImapLogin {
    ImapLogin {
        login: "me@example.com".into(),
        server: endpoint(),
        secret: SecretRef::for_account(account()),
        trusted: Vec::new(),
    }
}

fn message() -> Box<OutgoingMessage> {
    Box::new(OutgoingMessage {
        from: Addr {
            name: None,
            email: "me@example.com".into(),
        },
        to: Vec::new(),
        cc: Vec::new(),
        bcc: Vec::new(),
        subject: "S".into(),
        body_text: "B".into(),
        message_id: "m@x".into(),
        in_reply_to: None,
        references: Vec::new(),
        date_ms: 1,
        quote: None,
        attachments: Vec::new(),
    })
}

fn fetch_body(class: EffectClass) -> Effect {
    Effect::FetchBody {
        account: account(),
        message: MessageId::from_uuid(id(2)),
        path: "INBOX".into(),
        imap: imap(),
        uid_validity: 1,
        uid: 1,
        class,
    }
}

fn fetch_envelopes(class: EffectClass) -> Effect {
    Effect::FetchEnvelopes {
        account: account(),
        mailbox: MailboxId::from_uuid(id(3)),
        path: "INBOX".into(),
        imap: imap(),
        uid_validity: None,
        since_uid: None,
        limit: 500,
        class,
    }
}

/// One example of every variant (both classes of the two that carry one).
#[expect(clippy::too_many_lines, reason = "one example per variant")]
fn examples() -> Vec<Effect> {
    let mailbox = MailboxId::from_uuid(id(3));
    let draft = DraftId::from_uuid(id(4));
    let msg = MessageId::from_uuid(id(2));
    let secret = SecretRef::for_account(account());
    vec![
        Effect::PersistState {
            delta: PersistDelta::AccountRemoved(account()),
        },
        Effect::ScheduleTick { at_ms: 1 },
        Effect::StoreSecret {
            account: account(),
            secret: secret.clone(),
            value: Secret::new("pw"),
        },
        Effect::DeleteSecret {
            account: account(),
            secret: secret.clone(),
        },
        Effect::VerifyAccount {
            account: account(),
            login: "me@example.com".into(),
            imap: endpoint(),
            smtp: endpoint(),
            secret: secret.clone(),
            trusted: Vec::new(),
        },
        Effect::ListMailboxes {
            account: account(),
            imap: imap(),
        },
        fetch_envelopes(EffectClass::Maintenance),
        fetch_envelopes(EffectClass::Interactive),
        Effect::ResyncFlags {
            account: account(),
            mailbox,
            path: "INBOX".into(),
            imap: imap(),
            uid_validity: 1,
            from_uid: 1,
            to_uid: 2,
            changed_since: None,
        },
        fetch_body(EffectClass::Interactive),
        fetch_body(EffectClass::Soon),
        fetch_body(EffectClass::Maintenance),
        Effect::SmtpSend {
            draft,
            account: account(),
            smtp: SmtpLogin {
                login: "me@example.com".into(),
                server: endpoint(),
                secret: secret.clone(),
                trusted: Vec::new(),
            },
            message: message(),
            sent_copy: None,
        },
        Effect::SaveDraft {
            draft,
            account: account(),
            imap: imap(),
            path: "Drafts".into(),
            revision: 1,
            message: message(),
        },
        Effect::DeleteDraft {
            draft,
            account: account(),
            imap: imap(),
            path: "Drafts".into(),
            message_id: "m@x".into(),
        },
        Effect::ManageFolder {
            account: account(),
            imap: imap(),
            action: FolderAction::Create { path: "F".into() },
        },
        Effect::ReadSettingsBlob {
            account: account(),
            imap: imap(),
            path: "dail".into(),
            known: None,
        },
        Effect::WriteSettingsBlob {
            account: account(),
            imap: imap(),
            path: "dail".into(),
            document: "{}".into(),
            date_ms: 1,
        },
        Effect::InspectAttachment {
            draft,
            path: "/f".into(),
        },
        Effect::ReadDraft {
            draft,
            message: msg,
            blob: "b".into(),
        },
        Effect::DiscoverServers {
            email: "me@example.com".into(),
            domain: "example.com".into(),
        },
        Effect::SearchIndex {
            search: "w".into(),
            words: vec!["w".into()],
            limit: 1,
        },
        Effect::CompactStore { keep: Vec::new() },
        Effect::FetchOlder {
            account: account(),
            mailbox,
            path: "INBOX".into(),
            imap: imap(),
            uid_validity: 1,
            before_uid: 10,
            limit: 50,
        },
        Effect::WatchMailbox {
            account: account(),
            mailbox,
            path: "INBOX".into(),
            imap: imap(),
        },
        Effect::SaveAttachments {
            message: msg,
            blob: "b".into(),
            parts: Vec::new(),
            dir: "/d".into(),
        },
        Effect::RunRemoteOp {
            op: OpId::from_uuid(id(5)),
            account: account(),
            imap: imap(),
            steps: Vec::new(),
        },
        Effect::SearchMailbox {
            account: account(),
            mailbox,
            path: "INBOX".into(),
            imap: imap(),
            search: "w".into(),
            started_ms: 1,
            mailboxes: 1,
            query: Query::default(),
            gmail_raw: false,
            limit: 1,
        },
        Effect::CheckForUpdates {
            running: "1.0.0".into(),
        },
        Effect::DownloadUpdate {
            version: "1.0.1".into(),
            artifact: UpdateArtifact {
                target: "t".into(),
                kind: "deb".into(),
                url: "https://example.com/d".into(),
                sha256: "0".repeat(64),
                size: 1,
            },
        },
        Effect::InstallUpdate {
            version: "1.0.1".into(),
            install: InstallKind::Binary,
            path: "/u".into(),
        },
        Effect::OpenPairing {
            code: Secret::new("ABCD2345"),
            role: DeviceRole::User,
            name: "Phone".into(),
            expires_at_ms: 1,
            accounts: AccountScope::All,
        },
        Effect::RevokeDevice {
            id: DeviceId::from_uuid(id(6)),
        },
        Effect::SetDeviceAccounts {
            id: DeviceId::from_uuid(id(6)),
            accounts: AccountScope::All,
        },
        Effect::ProbeServer {
            host: "h".into(),
            port: 1,
        },
        Effect::PairWithServer {
            host: "h".into(),
            port: 1,
            fingerprint: "0".repeat(64),
            code: Secret::new("ABCD2345"),
            secret: SecretRef::for_server(id(7)),
        },
        Effect::DisconnectServer { secret: None },
        Effect::StoreDeviceCredentials {
            account: account(),
            attempt: app_core::RequestId::from_uuid(id(8)),
            email: "me@example.com".into(),
            login: Some(Secret::new("u")),
            password: Secret::new("p"),
            imap: endpoint(),
            smtp: endpoint(),
            trusted: Vec::new(),
            secret: SecretRef::for_device(&SecretRef::for_server(id(7)), account()),
        },
        Effect::ForgetDeviceCredentials {
            account: account(),
            secret: SecretRef::for_device(&SecretRef::for_server(id(7)), account()),
        },
        Effect::CloseConnections { account: account() },
        Effect::DropPreloads {
            account: account(),
            messages: vec![msg],
        },
        Effect::PromoteEnvelopes {
            account: account(),
            mailbox,
        },
    ]
}

/// Fails to compile when a variant is added: give it a row in the table below.
const fn covered(effect: &Effect) {
    match effect {
        Effect::PersistState { .. }
        | Effect::ScheduleTick { .. }
        | Effect::StoreSecret { .. }
        | Effect::DeleteSecret { .. }
        | Effect::VerifyAccount { .. }
        | Effect::ListMailboxes { .. }
        | Effect::FetchEnvelopes { .. }
        | Effect::ResyncFlags { .. }
        | Effect::FetchBody { .. }
        | Effect::SmtpSend { .. }
        | Effect::SaveDraft { .. }
        | Effect::DeleteDraft { .. }
        | Effect::ManageFolder { .. }
        | Effect::ReadSettingsBlob { .. }
        | Effect::WriteSettingsBlob { .. }
        | Effect::InspectAttachment { .. }
        | Effect::ReadDraft { .. }
        | Effect::DiscoverServers { .. }
        | Effect::SearchIndex { .. }
        | Effect::CompactStore { .. }
        | Effect::FetchOlder { .. }
        | Effect::WatchMailbox { .. }
        | Effect::SaveAttachments { .. }
        | Effect::RunRemoteOp { .. }
        | Effect::SearchMailbox { .. }
        | Effect::CheckForUpdates { .. }
        | Effect::DownloadUpdate { .. }
        | Effect::InstallUpdate { .. }
        | Effect::OpenPairing { .. }
        | Effect::RevokeDevice { .. }
        | Effect::SetDeviceAccounts { .. }
        | Effect::ProbeServer { .. }
        | Effect::PairWithServer { .. }
        | Effect::DisconnectServer { .. }
        | Effect::StoreDeviceCredentials { .. }
        | Effect::ForgetDeviceCredentials { .. }
        | Effect::CloseConnections { .. }
        | Effect::DropPreloads { .. }
        | Effect::PromoteEnvelopes { .. } => {}
    }
}

#[test]
fn every_effect_has_the_class_and_passing_of_adr_0018() {
    use EffectClass::{Bulk, Interactive, Maintenance, Soon};
    // (name, class, passes), as ADR 0018's table; the two variants with a class field once
    // per class.
    let table: [(&str, EffectClass, bool); 42] = [
        ("persist_state", Soon, false),
        ("schedule_tick", Maintenance, false),
        ("store_secret", Soon, false),
        ("delete_secret", Soon, false),
        ("verify_account", Interactive, false),
        ("list_mailboxes", Maintenance, false),
        ("fetch_envelopes", Maintenance, false),
        ("fetch_envelopes", Interactive, true),
        ("resync_flags", Maintenance, false),
        ("fetch_body", Interactive, true),
        ("fetch_body", Soon, true),
        ("fetch_body", Maintenance, true),
        ("smtp_send", Interactive, false),
        ("save_draft", Soon, false),
        ("delete_draft", Soon, false),
        ("manage_folder", Soon, false),
        ("read_settings_blob", Maintenance, false),
        ("write_settings_blob", Soon, false),
        ("inspect_attachment", Soon, false),
        ("read_draft", Interactive, false),
        ("discover_servers", Interactive, false),
        ("search_index", Interactive, true),
        ("compact_store", Bulk, false),
        ("fetch_older", Bulk, false),
        ("watch_mailbox", Maintenance, false),
        ("save_attachments", Soon, false),
        ("run_remote_op", Soon, false),
        ("search_mailbox", Interactive, true),
        ("check_for_updates", Maintenance, false),
        ("download_update", Bulk, false),
        ("install_update", Soon, false),
        ("open_pairing", Interactive, false),
        ("revoke_device", Soon, false),
        ("set_device_accounts", Soon, false),
        ("probe_server", Interactive, false),
        ("pair_with_server", Interactive, false),
        ("disconnect_server", Soon, false),
        ("store_device_credentials", Interactive, false),
        ("forget_device_credentials", Soon, false),
        ("close_connections", Soon, false),
        ("drop_preloads", Interactive, false),
        ("promote_envelopes", Interactive, false),
    ];
    let examples = examples();
    assert_eq!(examples.len(), table.len());
    for (effect, (name, class, passes)) in examples.iter().zip(table) {
        covered(effect);
        assert_eq!(effect.name(), name);
        assert_eq!(effect.class(), class, "{name}");
        assert_eq!(effect.passes(), passes, "{name} {class:?}");
    }
    let names: BTreeSet<&str> = examples.iter().map(Effect::name).collect();
    assert_eq!(names.len(), 39, "every variant once");
    // `drop_preloads` and `promote_envelopes` never reach a mail server, and a mirror leaves
    // them to its server.
    for effect in &examples[examples.len() - 2..] {
        assert!(!effect.is_device_local(), "{}", effect.name());
    }
}

#[test]
fn classes_are_ordered_and_left_out_when_default() {
    use EffectClass::{Bulk, Interactive, Maintenance, Soon};
    assert!(Bulk < Maintenance && Maintenance < Soon && Soon < Interactive);
    let body = serde_json::to_value(fetch_body(Interactive)).unwrap();
    assert!(
        body["args"].get("class").is_none(),
        "interactive is left out"
    );
    let body = serde_json::to_value(fetch_body(Soon)).unwrap();
    assert_eq!(body["args"]["class"], "soon");
    let envelopes = serde_json::to_value(fetch_envelopes(Maintenance)).unwrap();
    assert!(
        envelopes["args"].get("class").is_none(),
        "maintenance is left out"
    );
    let envelopes = serde_json::to_value(fetch_envelopes(Interactive)).unwrap();
    assert_eq!(envelopes["args"]["class"], "interactive");
    // Read back with the defaults; the old `background` flag is gone and ignored.
    // (Secrets serialize redacted, so the JSON is compared, not the effect.)
    for effect in examples() {
        let json = serde_json::to_value(&effect).unwrap();
        let back: Effect = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(serde_json::to_value(&back).unwrap(), json);
        assert_eq!(back.class(), effect.class());
    }
    let mut old = serde_json::to_value(fetch_body(Interactive)).unwrap();
    old["args"]["background"] = serde_json::Value::Bool(true);
    assert_eq!(
        serde_json::from_value::<Effect>(old).unwrap(),
        fetch_body(Interactive)
    );
}

#[test]
fn raising_a_class_never_lowers_it() {
    let mut effect = fetch_body(EffectClass::Soon);
    effect.raise_class(EffectClass::Maintenance);
    assert_eq!(effect.class(), EffectClass::Soon);
    effect.raise_class(EffectClass::Interactive);
    assert_eq!(effect.class(), EffectClass::Interactive);
    let mut fixed = Effect::CompactStore { keep: Vec::new() };
    fixed.raise_class(EffectClass::Interactive);
    assert_eq!(fixed.class(), EffectClass::Bulk);
}

#[test]
fn the_wire_schema_holds_no_effect() {
    // Effects never cross the profile socket or `dail serve` (ADR 0018): the hash that `hello`
    // compares does not change with them.
    let wire = app_core::registry::wire_schema().to_string();
    for word in [
        "EffectClass",
        "drop_preloads",
        "fetch_body",
        "\"background\"",
    ] {
        assert!(!wire.contains(word), "{word}");
    }
}

/// The classes of the `fetch_body` effects in `effects`, by message.
fn body_classes(effects: &[Effect]) -> Vec<(MessageId, EffectClass)> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::FetchBody { message, class, .. } => Some((*message, *class)),
            _ => None,
        })
        .collect()
}

fn envelope_classes(effects: &[Effect]) -> Vec<(MailboxId, EffectClass)> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::FetchEnvelopes { mailbox, class, .. } => Some((*mailbox, *class)),
            _ => None,
        })
        .collect()
}

#[test]
fn the_engine_chooses_the_class_by_cause() {
    let mut m = Mail::hostinger();
    // The INBOX fetch pre-loads the unread message: maintenance.
    let fetched = m.fetch(
        "INBOX",
        vec![
            mail(1, "a@x", None, "Plans", true),
            mail(2, "b@x", Some("a@x"), "Re: Plans", true),
            mail(3, "c@x", None, "Lunch", false),
        ],
    );
    let [one, two, three] = [1, 2, 3].map(|uid| m.message("INBOX", uid));
    assert_eq!(
        body_classes(&fetched.effects),
        [(three, EffectClass::Maintenance)]
    );
    // Opening the thread: the newest message shows (interactive), the older one is
    // collapsed (soon).
    let thread = m.thread_of(one);
    let opened = m.run(Command::OpenThread { id: thread }).unwrap();
    assert_eq!(
        body_classes(&opened.effects),
        [(two, EffectClass::Interactive), (one, EffectClass::Soon)]
    );
    // Expanding the collapsed one asks for it as interactive; the lane raises its class.
    let expanded = m.run(Command::ExpandMessages { ids: vec![one] }).unwrap();
    assert_eq!(
        body_classes(&expanded.effects),
        [(one, EffectClass::Interactive)]
    );
    // A query's download is interactive.
    m.feed(Event::BodyFetchFailed {
        message: two,
        error: "reset".into(),
    });
    let query = m
        .run(Command::GetMessage {
            id: two,
            include_body: true,
        })
        .unwrap();
    assert_eq!(
        body_classes(&query.effects),
        [(two, EffectClass::Interactive)]
    );
}

#[test]
fn opening_a_stale_mailbox_fetches_it_as_interactive_and_polls_stay_maintenance() {
    let mut m = Mail::hostinger();
    m.fetch("INBOX", vec![mail(1, "a@x", None, "S", true)]);
    // The other first fetches end without mail; Archive was never fetched, so it is stale.
    for path in ["Archive", "Trash", "Sent"] {
        let mailbox = m.mailbox(path);
        m.feed(Event::SyncFailed {
            account: m.account,
            mailbox: Some(mailbox),
            error: "x".into(),
        });
    }
    let archive = m.mailbox("Archive");
    // A round starts (nothing open yet), then the user opens Archive while the listing waits.
    let sync = m.run(Command::SyncNow { account: None }).unwrap();
    assert_eq!(names(&sync.effects), ["list_mailboxes", "schedule_tick"]);
    let opened = m.run(Command::OpenMailbox { id: archive }).unwrap();
    assert_eq!(
        envelope_classes(&opened.effects),
        [(archive, EffectClass::Interactive)]
    );
    // No fetch of it was in flight, so there is nothing to raise (FLOW-18).
    assert!(promoted(&opened.effects).is_empty());
    // The listing's round fetches the other mailboxes as maintenance.
    let roles = [
        ("INBOX", None),
        ("Archive", Some(app_core::MailboxRole::Archive)),
        ("Trash", Some(app_core::MailboxRole::Trash)),
        ("Sent", Some(app_core::MailboxRole::Sent)),
    ];
    let listed = m.feed(Event::MailboxesListed {
        account: m.account,
        mailboxes: roles
            .iter()
            .map(|(path, special_use)| app_core::RemoteMailbox {
                path: (*path).into(),
                delimiter: Some("/".into()),
                special_use: *special_use,
                selectable: true,
            })
            .collect(),
    });
    let round = envelope_classes(&listed.effects);
    assert!(!round.is_empty());
    for (mailbox, class) in round {
        assert_ne!(mailbox, archive, "in flight already");
        assert_eq!(class, EffectClass::Maintenance);
    }
}

#[test]
fn a_navigation_drops_the_preloads_it_moved_away_from() {
    let mut m = Mail::hostinger();
    let inbox: Vec<_> = (1..=6)
        .map(|uid| mail(uid, &format!("m{uid}@x"), None, "S", true))
        .collect();
    m.fetch("INBOX", inbox);
    let inbox_id = m.mailbox("INBOX");
    let opened = m.run(Command::OpenMailbox { id: inbox_id }).unwrap();
    // The first three rows: UIDs 6, 5, 4.
    let [six, five, four, three] = [6, 5, 4, 3].map(|uid| m.message("INBOX", uid));
    assert_eq!(
        body_classes(&opened.effects),
        [
            (six, EffectClass::Soon),
            (five, EffectClass::Soon),
            (four, EffectClass::Soon)
        ]
    );
    // Selecting UID 3 keeps UID 4 (behind) in its new set, pre-loads 3, 2, 1, and drops 6
    // and 5: the user moved away from them.
    let thread = m.thread_of(three);
    let selected = m.run(Command::SelectThreads { ids: vec![thread] }).unwrap();
    let drops: Vec<_> = selected
        .effects
        .iter()
        .filter_map(|e| match e {
            Effect::DropPreloads { account, messages } => Some((*account, messages.clone())),
            _ => None,
        })
        .collect();
    let mut dropped = vec![six, five];
    dropped.sort();
    assert_eq!(drops, [(m.account, dropped)]);
    let in_flight = &m.engine.state().status.bodies_in_flight;
    assert!(!in_flight.contains(&six) && !in_flight.contains(&five));
    assert!(in_flight.contains(&four) && in_flight.contains(&three));
    assert_eq!(names(&selected.effects).last(), Some(&"drop_preloads"));
    // A body that arrived is not dropped; a message the reader shows is not dropped.
    m.feed(Event::BodyFetched {
        message: four,
        blob: "b".repeat(64),
        has_attachments: false,
        snippet: None,
    });
    let opened = m.run(Command::OpenThread { id: thread }).unwrap();
    assert!(!names(&opened.effects).contains(&"drop_preloads"));
    let archive = m.mailbox("Archive");
    let away = m.run(Command::OpenMailbox { id: archive }).unwrap();
    let Some(Effect::DropPreloads { messages, .. }) = away.effects.last() else {
        panic!("no drop: {:?}", names(&away.effects));
    };
    assert!(!messages.contains(&four), "arrived");
    assert!(!messages.contains(&three), "shown: the reader asked for it");
}

#[test]
fn a_reply_keeps_the_preload_of_its_original() {
    let mut m = Mail::hostinger();
    m.fetch(
        "INBOX",
        vec![
            mail(1, "a@x", None, "One", true),
            mail(2, "b@x", None, "Two", true),
        ],
    );
    let inbox = m.mailbox("INBOX");
    m.run(Command::OpenMailbox { id: inbox }).unwrap();
    let older = m.message("INBOX", 1);
    assert!(m.engine.state().status.bodies_in_flight.contains(&older));
    m.run(Command::Reply {
        message: older,
        body: None,
    })
    .unwrap();
    let archive = m.mailbox("Archive");
    let away = m.run(Command::OpenMailbox { id: archive }).unwrap();
    for effect in &away.effects {
        if let Effect::DropPreloads { messages, .. } = effect {
            assert!(!messages.contains(&older), "the quote waits for it");
        }
    }
    assert!(m.engine.state().status.bodies_in_flight.contains(&older));
}

/// The `drop_preloads` messages in `effects`.
fn dropped(effects: &[Effect]) -> Vec<MessageId> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::DropPreloads { messages, .. } => Some(messages.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

#[test]
fn a_query_promotes_a_preload_and_keeps_it_from_being_dropped() {
    let mut m = Mail::hostinger();
    m.fetch("INBOX", vec![mail(1, "a@x", None, "S", true)]);
    let inbox = m.mailbox("INBOX");
    m.run(Command::OpenMailbox { id: inbox }).unwrap();
    let one = m.message("INBOX", 1);
    assert!(m.engine.state().status.bodies_in_flight.contains(&one));
    // An agent asks for the body while its pre-load waits: the query asks again as
    // interactive, so that the lane raises the pre-load in place.
    let query = m
        .run(Command::GetMessage {
            id: one,
            include_body: true,
        })
        .unwrap();
    assert_eq!(
        body_classes(&query.effects),
        [(one, EffectClass::Interactive)]
    );
    // Someone waits for it now: leaving the list does not drop it.
    let archive = m.mailbox("Archive");
    let away = m.run(Command::OpenMailbox { id: archive }).unwrap();
    assert!(!dropped(&away.effects).contains(&one));
    assert!(m.engine.state().status.bodies_in_flight.contains(&one));
}

#[test]
fn edit_draft_promotes_the_preload_of_its_server_draft() {
    let mut m = Mail::new(
        app_core::ProviderPreset::Custom,
        &[
            ("INBOX", None),
            ("Drafts", Some(app_core::MailboxRole::Drafts)),
        ],
    );
    m.fetch("INBOX", vec![mail(1, "a@x", None, "S", true)]);
    let mut draft = mail(1, "d1@example.com", Some("a@x"), "Re: S", true);
    draft.flags.draft = true;
    draft.from = vec![Addr {
        name: None,
        email: "me@example.com".into(),
    }];
    m.fetch("Drafts", vec![draft]);
    let drafts = m.mailbox("Drafts");
    m.run(Command::OpenMailbox { id: drafts }).unwrap();
    let message = m.message("Drafts", 1);
    assert!(m.engine.state().status.bodies_in_flight.contains(&message));
    // The composer waits for the text: the load is interactive although a pre-load waits.
    let edit = m.run(Command::EditDraft { message }).unwrap();
    assert_eq!(
        body_classes(&edit.effects),
        [(message, EffectClass::Interactive)]
    );
    let inbox = m.mailbox("INBOX");
    let away = m.run(Command::OpenMailbox { id: inbox }).unwrap();
    assert!(!dropped(&away.effects).contains(&message));
    assert!(m.engine.state().status.bodies_in_flight.contains(&message));
}

#[test]
fn a_navigation_raises_the_unread_preload_to_soon() {
    let mut m = Mail::hostinger();
    let fetched = m.fetch(
        "INBOX",
        vec![
            mail(1, "a@x", None, "Old", true),
            mail(2, "b@x", None, "New", false),
        ],
    );
    let two = m.message("INBOX", 2);
    assert_eq!(
        body_classes(&fetched.effects),
        [(two, EffectClass::Maintenance)]
    );
    // Opening the list pre-loads its first rows: it asks again as `soon`, and the lane raises
    // the queued fetch in place.
    let inbox = m.mailbox("INBOX");
    let opened = m.run(Command::OpenMailbox { id: inbox }).unwrap();
    assert!(body_classes(&opened.effects).contains(&(two, EffectClass::Soon)));
    let thread = m.thread_of(two);
    // Only once: it is a pre-load of the selection now, carried by the next navigation.
    let again = m.run(Command::SelectThreads { ids: vec![thread] }).unwrap();
    assert!(!body_classes(&again.effects).iter().any(|(m, _)| *m == two));
}

#[test]
fn an_open_during_a_round_raises_its_queued_fetch() {
    // FLOW-18 lifted ADR 0018's known limit: after the listing, the round's fetch of every
    // mailbox is in flight, so the open emits no second fetch but `promote_envelopes`, and the
    // lane raises the queued one to interactive.
    let mut m = Mail::hostinger();
    m.fetch("INBOX", vec![mail(1, "a@x", None, "S", true)]);
    let archive = m.mailbox("Archive");
    assert!(m.engine.state().status.fetching.contains(&archive));
    let pending = m.engine.state().status.sync[&m.account].pending;
    let opened = m.run(Command::OpenMailbox { id: archive }).unwrap();
    assert!(envelope_classes(&opened.effects).is_empty());
    assert_eq!(promoted(&opened.effects), [(m.account, archive)]);
    // It changes no state: the round's fetch is still the one in flight, counted once.
    let state = m.engine.state();
    assert!(state.status.fetching.contains(&archive));
    assert_eq!(state.status.sync[&m.account].pending, pending);
    // A mailbox fetched just now is not stale: the open neither fetches nor raises.
    let inbox = m.mailbox("INBOX");
    let again = m.run(Command::OpenMailbox { id: inbox }).unwrap();
    assert!(envelope_classes(&again.effects).is_empty());
    assert!(promoted(&again.effects).is_empty());
}

fn promoted(effects: &[Effect]) -> Vec<(AccountId, MailboxId)> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::PromoteEnvelopes { account, mailbox } => Some((*account, *mailbox)),
            _ => None,
        })
        .collect()
}
