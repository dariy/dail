//! Direct mode (ADR 0017, Amendment 3; RES-3): when an account goes direct, what the device runs
//! then, what stays the dail server's, and what direct mode leaves behind.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::panic)]

use app_core::link::{DIRECT_GRACE_MS, QueuedCommand};
use app_core::{
    AccountId, Addr, AppState, Command, Condition, ConfirmedServers, CoreError, DeviceCredentials,
    DeviceRole, DraftId, Effect, Engine, Event, LinkFailure, LinkState, LinkStatus, MailboxRole,
    MessageId, OfflineQueue, Origin, Outcome, PersistDelta, ProviderPreset, RETURN_STEP_MS,
    RemoteMailbox, ReturnStep, Rule, RuleAction, SecretRef, ServerEndpoint, SettingKey, StateDiff,
    ThreadId,
};

use crate::support::{Mail, T0, ctx, mail, names, of_kind};

const PATHS: &[(&str, Option<MailboxRole>)] = &[
    ("INBOX", None),
    ("Archive", Some(MailboxRole::Archive)),
    ("Drafts", Some(MailboxRole::Drafts)),
    ("Sent", Some(MailboxRole::Sent)),
];

fn token() -> SecretRef {
    SecretRef::for_server(uuid::Uuid::from_u128(0xd))
}

/// The mirror of a server with two accounts, `me` (INBOX with UIDs 1 to 4) and `other` (UID 1),
/// on a user device that keeps credentials for `me`.
struct Device {
    m: Mail,
    other: AccountId,
}

impl Device {
    /// The server is within reach.
    fn new() -> Self {
        Self::mirroring(|_| {})
    }

    /// As [`Device::new`], after `work` on the server.
    fn mirroring(work: impl FnOnce(&mut Mail)) -> Self {
        let mut m = Mail::new(ProviderPreset::Hostinger, PATHS);
        let mails = (1..=4)
            .map(|uid| {
                mail(
                    uid,
                    &format!("<{uid}@x>"),
                    None,
                    &format!("Mail {uid}"),
                    false,
                )
            })
            .collect();
        m.fetch("INBOX", mails);
        let seed = m.seed;
        m.run(Command::AddAccount {
            preset: ProviderPreset::Hostinger,
            email: "other@example.com".into(),
            display_name: None,
            password: None,
            imap: None,
            smtp: None,
            login: None,
        })
        .unwrap();
        let other = AccountId::from_uuid(uuid::Uuid::from_u128(seed << 64));
        m.feed(Event::MailboxesListed {
            account: other,
            mailboxes: PATHS
                .iter()
                .map(|(path, role)| RemoteMailbox {
                    path: (*path).into(),
                    delimiter: Some("/".into()),
                    special_use: *role,
                    selectable: true,
                })
                .collect(),
        });
        let inbox = m.engine.state().mailboxes.values();
        let inbox = inbox
            .filter(|b| b.account == other && b.path == "INBOX")
            .map(|b| b.id)
            .next()
            .unwrap();
        m.feed(Event::EnvelopesFetched {
            account: other,
            mailbox: inbox,
            uid_validity: 9,
            uid_next: Some(2),
            total: 1,
            unread: 1,
            envelopes: vec![mail(1, "<other@x>", None, "Other", false)],
        });
        work(&mut m);
        let mut state = m.engine.state().clone();
        let kept = DeviceCredentials {
            secret: SecretRef::for_device(&token(), m.account),
            confirmed: Some(ConfirmedServers::of(&state.accounts[&m.account])),
            verified_ms: Some(T0),
            testing: None,
            refused: false,
            stale: false,
            error: None,
        };
        state.link = Some(LinkState {
            status: LinkStatus::Online,
            server: Some(ServerEndpoint {
                host: "home.example".into(),
                port: 7443,
                fingerprint: Some("5e".repeat(32)),
                token: Some(token()),
                ..ServerEndpoint::default()
            }),
            role: Some(DeviceRole::User),
            direct_ready: true,
            dialed: true,
            credentials: [(m.account, kept)].into_iter().collect(),
            ..LinkState::default()
        });
        m.engine = Engine::new(state);
        Self { m, other }
    }

    /// A device whose server has been away for the grace period: `me` is direct.
    fn direct() -> Self {
        let mut device = Self::new();
        device.lose(3);
        device.tick_after(DIRECT_GRACE_MS);
        assert!(device.is_direct());
        device
    }

    /// The link breaks: `failures` times, the first one a lost connection.
    fn lose(&mut self, failures: usize) -> Outcome {
        let mut outcome = None;
        for _ in 0..failures {
            outcome = Some(self.m.feed(Event::LinkFailed {
                error: "gone".into(),
                reason: LinkFailure::Unreachable,
            }));
        }
        outcome.unwrap()
    }

    fn link(&self) -> &LinkState {
        self.m.engine.state().link.as_ref().unwrap()
    }

    fn state(&self) -> &AppState {
        self.m.engine.state()
    }

    fn is_direct(&self) -> bool {
        self.link().direct.contains_key(&self.m.account)
    }

    /// A tick `ms` after the link went down.
    fn tick_after(&mut self, ms: i64) -> Outcome {
        let since = self.link().down_since_ms.unwrap();
        self.tick(since + ms)
    }

    fn tick(&mut self, now_ms: i64) -> Outcome {
        let at = ctx(self.m.seed);
        self.m.seed += 1;
        let at = app_core::Ctx { now_ms, ..at };
        self.m.engine.ingest(Event::Tick { now_ms }, &at).unwrap()
    }

    fn message(&self, uid: u32) -> MessageId {
        self.m.message("INBOX", uid)
    }

    fn thread(&self, uid: u32) -> ThreadId {
        self.m.thread_of(self.message(uid))
    }

    fn others_thread(&self) -> ThreadId {
        let mut threads = self.state().threads.values();
        threads.find(|t| t.account == self.other).unwrap().id
    }

    fn draft(&mut self) -> DraftId {
        let seed = self.m.seed;
        self.m.run(draft_to_bob(self.m.account)).unwrap();
        DraftId::from_uuid(uuid::Uuid::from_u128(seed << 64))
    }

    fn queued(&self) -> Vec<&'static str> {
        let queued = self.link().queued.iter();
        queued.map(|q| q.command.name()).collect()
    }
}

/// The dail server answers a dial.
fn hello() -> Event {
    Event::LinkIdentified {
        device: app_core::DeviceId::from_uuid(uuid::Uuid::from_u128(0xdd)),
        role: Some(DeviceRole::User),
    }
}

fn draft_to_bob(account: AccountId) -> Command {
    Command::CreateDraft {
        account,
        to: vec![Addr {
            name: None,
            email: "bob@example.org".into(),
        }],
        cc: Vec::new(),
        bcc: Vec::new(),
        subject: "Lunch".into(),
        body: "Noon?".into(),
    }
}

fn star(ids: Vec<ThreadId>) -> Command {
    Command::Star {
        ids,
        messages: Vec::new(),
    }
}

/// The keyring entry an effect logs in with.
fn entry(effect: &Effect) -> SecretRef {
    let json = serde_json::to_value(effect).unwrap();
    let login = match &json["args"]["smtp"] {
        serde_json::Value::Null => &json["args"]["imap"],
        smtp => smtp,
    };
    serde_json::from_value(login["secret"].clone()).unwrap()
}

/// Every effect that is not the device's own is work on `me`'s mail with the device's entry.
fn only_direct_work(device: &Device, outcome: &Outcome) {
    let own = SecretRef::for_device(&token(), device.m.account);
    for effect in &outcome.effects {
        if !effect.is_device_local() {
            assert!(effect.runs_direct(), "{}", effect.name());
            if let Some(account) = effect.direct_account() {
                assert_eq!(account, device.m.account, "{}", effect.name());
            }
            let json = serde_json::to_string(effect).unwrap();
            assert!(!json.contains("\"account/"), "the server's entry: {json}");
            if json.contains("\"secret\"") {
                assert_eq!(entry(effect), own);
            }
        }
    }
}

fn persisted(outcome: &Outcome) -> Option<OfflineQueue> {
    outcome.effects.iter().find_map(|effect| match effect {
        Effect::PersistState {
            delta: PersistDelta::OfflineQueue(queue),
        } => Some(queue.clone()),
        _ => None,
    })
}

#[test]
fn an_account_goes_direct_after_a_minute_and_two_failed_dials() {
    let mut device = Device::new();
    // A lost connection and one failed dial: not even after an hour.
    assert!(of_kind(&device.lose(2).effects, "schedule_tick").is_empty());
    device.tick_after(3_600_000);
    assert!(!device.is_direct());
    // The second failed dial, within the minute: a tick is due at its end.
    let mut device = Device::new();
    let outcome = device.lose(3);
    let since = device.link().down_since_ms.unwrap();
    assert!(outcome.effects.contains(&Effect::ScheduleTick {
        at_ms: since + DIRECT_GRACE_MS
    }));
    device.m.feed(Event::LinkChanged {
        status: LinkStatus::Connecting,
    });
    device.tick_after(DIRECT_GRACE_MS - 1);
    assert!(!device.is_direct());
    let outcome = device.tick_after(DIRECT_GRACE_MS);
    assert!(device.is_direct());
    only_direct_work(&device, &outcome);
    assert_eq!(of_kind(&outcome.effects, "list_mailboxes").len(), 1);
    assert_eq!(
        device.link().direct.len(),
        1,
        "not the account without credentials"
    );
    // Written down, so that a restart goes on.
    let queue = persisted(&outcome).unwrap();
    assert!(queue.direct.contains_key(&device.m.account));
}

#[test]
fn it_needs_usable_credentials_a_user_device_and_a_runtime_that_can() {
    type Block = fn(&mut AppState, AccountId);
    let blocked: [(&str, Block); 6] = [
        ("no credentials", |s, _| {
            s.link.as_mut().unwrap().credentials.clear();
        }),
        ("another server since", |s, id| {
            s.accounts[&id].imap.host = "imap.attacker.example".into();
        }),
        ("another certificate since", |s, id| {
            s.accounts[&id].trusted_certs.push(app_core::TrustedCert {
                der: "00".into(),
                sha256: "ab".repeat(32),
                subject: String::new(),
                issuer: String::new(),
                not_before_ms: 0,
                not_after_ms: 0,
            });
        }),
        ("refused by the mail server", |s, id| {
            let link = s.link.as_mut().unwrap();
            link.credentials.get_mut(&id).unwrap().stale = true;
        }),
        ("an agent device", |s, _| {
            s.link.as_mut().unwrap().role = Some(DeviceRole::Agent);
        }),
        ("no runtime for it", |s, _| {
            s.link.as_mut().unwrap().direct_ready = false;
        }),
    ];
    for (why, block) in blocked {
        let mut device = Device::new();
        let mut state = device.state().clone();
        block(&mut state, device.m.account);
        device.m.engine = Engine::new(state);
        let outcome = device.lose(3);
        assert!(
            of_kind(&outcome.effects, "schedule_tick").is_empty(),
            "{why}"
        );
        let outcome = device.tick_after(3_600_000);
        assert!(!device.is_direct(), "{why}");
        assert!(
            outcome.effects.iter().all(Effect::is_device_local),
            "{why}: {:?}",
            names(&outcome.effects)
        );
    }
    // A server that answers and refuses is not away.
    let mut device = Device::new();
    device.lose(3);
    device.m.feed(Event::LinkFailed {
        error: "protocol 2".into(),
        reason: LinkFailure::Refused,
    });
    device.tick(T0 + 3_600_000);
    assert!(!device.is_direct());
}

#[test]
fn the_first_sync_goes_on_from_the_mirrored_cursors_and_runs_the_rules() {
    let mut device = Device::mirroring(|m| {
        m.run(Command::SaveRule {
            id: None,
            rule: Rule {
                name: "News".into(),
                enabled: true,
                when: Condition::Subject {
                    contains: "News".into(),
                },
                then: vec![RuleAction::Star],
            },
        })
        .unwrap();
    });
    device.lose(3);
    device.tick_after(DIRECT_GRACE_MS);
    let listed = PATHS
        .iter()
        .map(|(path, role)| RemoteMailbox {
            path: (*path).into(),
            delimiter: Some("/".into()),
            special_use: *role,
            selectable: true,
        })
        .collect();
    let before = device.state().mailboxes.clone();
    let outcome = device.m.feed(Event::MailboxesListed {
        account: device.m.account,
        mailboxes: listed,
    });
    only_direct_work(&device, &outcome);
    assert_eq!(device.state().mailboxes.len(), before.len(), "the same IDs");
    let inbox = device.m.mailbox("INBOX");
    let fetch = outcome.effects.iter().find_map(|effect| match effect {
        Effect::FetchEnvelopes {
            mailbox,
            uid_validity,
            since_uid,
            ..
        } if *mailbox == inbox => Some((*uid_validity, *since_uid)),
        _ => None,
    });
    assert_eq!(fetch, Some((Some(7), Some(5))), "only what is new");
    // The settings stay the server's.
    assert!(of_kind(&outcome.effects, "read_settings_blob").is_empty());
    assert!(!device.state().synced.pulling);
    let outcome = device
        .m
        .fetch("INBOX", vec![mail(5, "<5@x>", None, "News", false)]);
    only_direct_work(&device, &outcome);
    assert!(device.state().messages[&device.message(5)].flags.flagged);
    assert_eq!(of_kind(&outcome.effects, "run_remote_op").len(), 1);
    assert!(device.queued().is_empty(), "the server has the rule too");
}

#[test]
fn offline_work_leaves_the_queue_and_the_servers_work_stays() {
    // An op the server had not run yet when it went away.
    let mut device = Device::mirroring(|m| {
        let id = m.message("INBOX", 4);
        m.run(Command::MarkRead {
            ids: Vec::new(),
            messages: vec![id],
        })
        .unwrap();
    });
    let servers = *device.state().outbox.keys().next().unwrap();
    device.lose(2);
    let account = device.m.account;
    let (one, two, others) = (device.thread(1), device.thread(2), device.others_thread());
    for cmd in [
        star(vec![one]),
        star(vec![two, others]),
        Command::SetSetting {
            key: SettingKey::PollSecs,
            value: 300.into(),
        },
        Command::CreateFolder {
            account,
            path: "Plans".into(),
        },
        Command::CreateFolder {
            account,
            path: "Sent already".into(),
        },
        Command::MarkRead {
            ids: vec![one],
            messages: Vec::new(),
        },
        Command::PinMailbox {
            id: device.m.mailbox("INBOX"),
        },
    ] {
        device.m.run(cmd).unwrap();
    }
    // The connection broke while two of them were on their way.
    for index in [4, 5] {
        let request_id = device.link().queued[index].request_id;
        device.m.feed(Event::QueuedSent { request_id });
    }
    device.lose(1);
    let outcome = device.tick_after(DIRECT_GRACE_MS);
    only_direct_work(&device, &outcome);
    // Left: the other account's half, what only the server can do, and a folder it may have made.
    assert_eq!(
        device.queued(),
        ["star", "set_setting", "create_folder", "pin_mailbox"]
    );
    let half = &device.link().queued[0];
    assert_eq!(half.command, star(vec![others]));
    assert_eq!(half.work.accounts, [device.other]);
    let made: Vec<String> = of_kind(&outcome.effects, "manage_folder")
        .iter()
        .map(|e| serde_json::to_string(e).unwrap())
        .collect();
    assert_eq!(made.len(), 1);
    assert!(made[0].contains("Plans"));
    // The device's ops run one after the other; the server's never does here.
    let direct = &device.link().direct[&account];
    assert_eq!(direct.server_ops.iter().collect::<Vec<_>>(), [&servers]);
    let mut ran = Vec::new();
    let mut effects = outcome.effects;
    while let Some(op) = effects.iter().find_map(|effect| match effect {
        Effect::RunRemoteOp { op, .. } => Some(*op),
        _ => None,
    }) {
        ran.push(op);
        effects = device.m.feed(Event::RemoteOpSucceeded { op }).effects;
    }
    assert_eq!(ran.len(), 3, "two stars and the read mark");
    assert!(!ran.contains(&servers));
    assert!(device.state().outbox.contains_key(&servers), "still shown");
    let running = &device.link().direct[&account].running;
    assert!(
        running.is_empty(),
        "{running:?} {:?}",
        device.state().outbox
    );
}

#[test]
fn commands_run_here_wait_or_are_refused() {
    let mut device = Device::direct();
    let account = device.m.account;
    let (one, others) = (device.thread(1), device.others_thread());
    let outcome = device.m.run(star(vec![one, others])).unwrap();
    only_direct_work(&device, &outcome);
    assert_eq!(of_kind(&outcome.effects, "run_remote_op").len(), 1);
    assert_eq!(device.link().queued.len(), 1);
    assert_eq!(device.link().queued[0].command, star(vec![others]));
    // On the direct account alone nothing waits.
    let outcome = device
        .m
        .run(Command::Unstar {
            ids: vec![one],
            messages: Vec::new(),
        })
        .unwrap();
    assert!(persisted(&outcome).is_some(), "the running commands");
    assert_eq!(device.link().queued.len(), 1);
    // What was refused offline because nothing could run it.
    let outcome = device.m.run(Command::SyncNow { account: None }).unwrap();
    only_direct_work(&device, &outcome);
    let folder = device.m.mailbox("Archive");
    let outcome = device
        .m
        .run(Command::DeleteFolder {
            id: folder,
            confirm: true,
        })
        .unwrap();
    assert_eq!(of_kind(&outcome.effects, "manage_folder").len(), 1);
    for refused in [
        Command::SyncNow {
            account: Some(device.other),
        },
        Command::RemoveAccount {
            id: account,
            confirm: true,
        },
        Command::PushSettings {},
    ] {
        assert!(matches!(
            device.m.run(refused),
            Err(CoreError::RefusedOffline { .. })
        ));
    }
    device
        .m
        .run(Command::DeleteRule {
            id: app_core::IdGen::new(1).next_id(),
        })
        .unwrap_err();
    let rule = Command::SaveRule {
        id: None,
        rule: Rule {
            name: "R".into(),
            enabled: true,
            when: Condition::Subject {
                contains: "x".into(),
            },
            then: vec![RuleAction::Star],
        },
    };
    device.m.run(rule).unwrap();
    assert_eq!(device.queued(), ["star", "save_rule"]);
    // No agent, not even to read.
    for origin in [Origin::Mcp, Origin::McpAllowSend] {
        for cmd in [star(vec![one]), Command::ListRules {}] {
            let at = app_core::Ctx { origin, ..ctx(900) };
            assert!(matches!(
                device.m.engine.dispatch(cmd, &at),
                Err(CoreError::OriginNotAllowed { .. })
            ));
        }
    }
}

/// The mail server holds the truth, drafts included: a draft made or changed in direct mode goes
/// to the account's Drafts mailbox as any draft does, not only to the dail server later.
#[test]
fn a_draft_is_saved_to_the_drafts_mailbox_as_always() {
    let mut device = Device::direct();
    let id = device.draft();
    let mut saved = Vec::new();
    for body in ["Noon?", "One o'clock?"] {
        if body != "Noon?" {
            let edit = Command::UpdateDraft {
                id,
                to: None,
                cc: None,
                bcc: None,
                subject: None,
                body: Some(body.into()),
            };
            device.m.run(edit).unwrap();
        }
        let draft = &device.state().drafts[&id];
        let idle = draft.updated_ms + app_core::draft::DRAFT_SAVE_IDLE_MS;
        assert!(of_kind(&device.tick(idle - 1).effects, "save_draft").is_empty());
        let outcome = device.tick(idle);
        only_direct_work(&device, &outcome);
        let Some(Effect::SaveDraft {
            path,
            revision,
            message,
            ..
        }) = of_kind(&outcome.effects, "save_draft").first()
        else {
            panic!("{:?}", names(&outcome.effects));
        };
        assert_eq!(
            (path.as_str(), message.body_text.as_str()),
            ("Drafts", body)
        );
        saved.push(message.message_id.clone());
        device.m.feed(Event::DraftSaved {
            draft: id,
            revision: *revision,
        });
        assert!(!device.state().drafts[&id].needs_save());
    }
    assert_eq!(saved[0], saved[1], "one message in Drafts, replaced");
    assert!(device.queued().is_empty());
    let discard = Command::DiscardDraft {
        id,
        keep_server_copy: false,
    };
    let outcome = device.m.run(discard).unwrap();
    assert_eq!(of_kind(&outcome.effects, "delete_draft").len(), 1);
}

#[test]
fn each_send_has_one_owner() {
    // The server had scheduled one when it went away.
    let mut servers = None;
    let mut device = Device::mirroring(|m| {
        let seed = m.seed;
        m.run(draft_to_bob(m.account)).unwrap();
        let id = DraftId::from_uuid(uuid::Uuid::from_u128(seed << 64));
        m.run(Command::SendDraft { id }).unwrap();
        servers = Some(id);
    });
    let servers = servers.unwrap();
    device.lose(2);
    // Sent offline: one that waits, and one the server may have got.
    let (waits, maybe) = (device.draft(), device.draft());
    for id in [waits, maybe] {
        device.m.run(Command::SendDraft { id }).unwrap();
    }
    let request_id = device.link().queued.last().unwrap().request_id;
    device.m.feed(Event::QueuedSent { request_id });
    device.lose(1);
    device.tick_after(DIRECT_GRACE_MS);
    assert!(device.is_direct());
    let direct = &device.link().direct[&device.m.account];
    assert!(direct.server_sends.contains(&servers) && direct.server_sends.contains(&maybe));
    assert_eq!(
        device.queued(),
        ["send_draft"],
        "the server knows if it ran"
    );
    // The undo window of the other starts now.
    let since = device.link().direct[&device.m.account].since_ms;
    let window = i64::try_from(device.state().settings.undo_send_ms).unwrap();
    assert_eq!(device.state().drafts[&waits].send_at, Some(since + window));
    assert!(of_kind(&device.tick(since + window - 1).effects, "smtp_send").is_empty());
    let own = device.draft();
    device.m.run(Command::SendDraft { id: own }).unwrap();
    let mut left = Vec::new();
    for hours in [1, 2, 48] {
        let outcome = device.tick(since + hours * 3_600_000);
        only_direct_work(&device, &outcome);
        for effect in of_kind(&outcome.effects, "smtp_send") {
            let Effect::SmtpSend { draft, .. } = effect else {
                unreachable!()
            };
            left.push(*draft);
        }
    }
    assert_eq!(left, [waits, own], "once each, never the server's");
    // The server's draft is as it was, and can't be taken over.
    for id in [servers, maybe] {
        assert!(device.state().drafts[&id].is_outgoing());
        for cmd in [
            Command::CancelSend { id },
            Command::SendDraft { id },
            Command::DiscardDraft {
                id,
                keep_server_copy: false,
            },
        ] {
            assert!(matches!(
                device.m.run(cmd),
                Err(CoreError::NotSendable { .. })
            ));
        }
    }
}

#[test]
fn a_draft_does_not_change_to_an_account_that_is_not_direct() {
    let mut device = Device::direct();
    let id = device.draft();
    let err = device
        .m
        .run(Command::SetDraftFrom {
            id,
            email: "other@example.com".into(),
        })
        .unwrap_err();
    assert!(matches!(err, CoreError::InvalidArgument { ref field, .. } if field == "email"));
}

#[test]
fn a_refused_login_ends_it_and_the_rest_waits_for_the_server() {
    let mut device = Device::mirroring(|m| {
        m.run(draft_to_bob(m.account)).unwrap();
    });
    let known = *device.state().drafts.keys().next().unwrap();
    device.lose(3);
    device.tick_after(DIRECT_GRACE_MS);
    let account = device.m.account;
    let made = device.draft();
    let edit = Command::UpdateDraft {
        id: known,
        to: None,
        cc: None,
        bcc: None,
        subject: Some("Dinner".into()),
        body: None,
    };
    device.m.run(edit).unwrap();
    device.m.run(star(vec![device.thread(1)])).unwrap();
    let outcome = device.m.feed(Event::DeviceLoginRefused {
        account,
        error: "no".into(),
    });
    assert!(outcome.effects.iter().all(Effect::is_device_local));
    assert!(!device.is_direct());
    let kept = &device.link().credentials[&account];
    assert!(kept.stale && kept.kept());
    let queued: Vec<&QueuedCommand> = device.link().queued.iter().collect();
    assert_eq!(queued[0].command.name(), "star");
    assert!(queued.iter().any(|q| matches!(
        &q.command,
        Command::UpdateDraft { id, subject: Some(s), .. } if *id == known && s == "Dinner"
    )));
    assert!(
        queued
            .iter()
            .any(|q| matches!(&q.command, Command::RestoreDraft { draft } if draft.id == made))
    );
    assert_eq!(queued.len(), 3);
    assert_eq!(persisted(&outcome).unwrap().queued.len(), 3);
    // It is not tried again, until other credentials are typed.
    device.tick_after(3_600_000);
    assert!(!device.is_direct());
    let set = Command::SetDeviceCredentials {
        account,
        login: None,
        password: app_core::Secret::new("fake"),
        servers: None,
    };
    let seed = device.m.seed;
    device.m.run(set).unwrap();
    let outcome = device.m.feed(Event::DeviceCredentialsStored {
        account,
        attempt: app_core::RequestId::from_uuid(uuid::Uuid::from_u128(seed << 64)),
        verified: true,
        error: None,
    });
    assert_eq!(of_kind(&outcome.effects, "schedule_tick").len(), 1);
    device.tick_after(3_600_000);
    assert!(device.is_direct());
    assert!(device.queued().is_empty(), "and what waited runs here");
}

#[test]
fn it_ends_with_the_credentials_and_when_the_server_answers() {
    let mut device = Device::direct();
    let account = device.m.account;
    let outcome = device
        .m
        .run(Command::ForgetDeviceCredentials { account })
        .unwrap();
    assert!(!device.is_direct());
    assert_eq!(
        of_kind(&outcome.effects, "forget_device_credentials").len(),
        1
    );
    // The server is back, but refuses this version.
    let mut device = Device::direct();
    device.m.run(star(vec![device.thread(1)])).unwrap();
    device.m.feed(Event::LinkFailed {
        error: "protocol 2".into(),
        reason: LinkFailure::Refused,
    });
    assert!(!device.is_direct());
    assert_eq!(device.queued(), ["star"]);
    // Its state alone does not end it, unless the account is gone.
    let mut device = Device::direct();
    let made = device.draft();
    let mut server = Device::new().state().clone();
    device.snapshot(&server);
    assert!(device.is_direct());
    assert!(device.state().drafts.contains_key(&made));
    server.accounts.shift_remove(&account);
    server.mailboxes.retain(|_, m| m.account != account);
    let outcome = device.snapshot(&server);
    assert!(!device.is_direct());
    assert!(device.state().drafts.is_empty());
    assert_eq!(of_kind(&outcome.effects, "close_connections").len(), 1);
}

#[test]
fn a_restart_goes_on_where_it_was() {
    let mut device = Device::direct();
    let id = device.draft();
    device.m.run(Command::SendDraft { id }).unwrap();
    // It was on its way back when dail stopped.
    device.answered(&Device::new().state().clone());
    let outcome = device.m.run(star(vec![device.thread(1)])).unwrap();
    let queue = persisted(&outcome).unwrap();
    let account = device.m.account;
    assert!(queue.direct[&account].returning.is_some());
    let mut state = device.state().clone();
    let link = state.link.as_mut().unwrap();
    *link = LinkState {
        server: link.server.clone(),
        role: link.role,
        credentials: link.credentials.clone(),
        ..LinkState::default()
    };
    queue.apply_to(&mut state);
    device.m.engine = Engine::new(state);
    assert!(device.is_direct());
    assert_eq!(device.link().direct[&account].returning, None);
    assert!(
        device.state().drafts[&id].send_error.is_some(),
        "this device's send is cancelled by its restart, as always"
    );
    // Nothing runs before the runtime can.
    assert!(
        device
            .tick(T0 + 3_600_000)
            .effects
            .iter()
            .all(Effect::is_device_local)
    );
    device.m.feed(Event::DirectAvailable {});
    // Nor before the first dial is answered.
    let waiting = device.tick(T0 + 3_600_000);
    assert!(waiting.effects.iter().all(Effect::is_device_local));
    let outcome = device.lose(1);
    only_direct_work(&device, &outcome);
    let names = names(&outcome.effects);
    assert!(names.contains(&"list_mailboxes") && names.contains(&"run_remote_op"));
}

#[test]
fn a_body_the_device_lacks_comes_from_the_mail_server() {
    let blob = "ab".repeat(32);
    let mut device = Device::mirroring(|m| {
        let message = m.message("INBOX", 1);
        m.feed(Event::BodyFetched {
            message,
            blob: "ab".repeat(32),
            has_attachments: false,
            snippet: None,
        });
    });
    let message = device.message(1);
    let missing = Event::BodyMissing { message, blob };
    let outcome = device.m.feed(missing.clone());
    assert!(outcome.effects.is_empty(), "the dail server has it");
    device.lose(3);
    device.tick_after(DIRECT_GRACE_MS);
    let outcome = device.m.feed(missing);
    only_direct_work(&device, &outcome);
    assert_eq!(of_kind(&outcome.effects, "fetch_body").len(), 1);
}

impl Device {
    /// The dail server's state arrives as a snapshot.
    fn snapshot(&mut self, server: &AppState) -> Outcome {
        self.m.feed(Event::RemoteSynced {
            revision: 5,
            diff: Box::new(StateDiff::snapshot(server)),
            snapshot: true,
        })
    }

    /// `hello`, the link up, and a first snapshot of what the server had before.
    fn answered(&mut self, server: &AppState) -> Outcome {
        let hello = self.m.feed(Event::LinkIdentified {
            device: app_core::DeviceId::from_uuid(uuid::Uuid::from_u128(0xdd)),
            role: Some(DeviceRole::User),
        });
        self.snapshot(server);
        self.m.feed(Event::LinkChanged {
            status: LinkStatus::Online,
        });
        hello
    }

    fn returning(&self) -> app_core::Returning {
        self.link().direct[&self.m.account].returning.unwrap()
    }

    /// The step that runs has what it waited for, and `server` is the state after that.
    fn step_done(&mut self, server: &AppState) -> Outcome {
        let ready = Event::ReturnReady {
            account: self.m.account,
            round: self.returning().round,
        };
        self.m.feed(ready);
        self.snapshot(server)
    }

    fn deliver_all(&mut self) {
        for entry in self.link().queued.clone() {
            self.m.feed(Event::QueuedDelivered {
                request_id: entry.request_id,
            });
        }
    }

    /// The save of `draft` in the Drafts mailbox is done, of what it was before the last edit.
    fn saved(&mut self, draft: DraftId) {
        self.m.feed(Event::DraftSaved { draft, revision: 1 });
    }

    fn op_done(&mut self) {
        let op = *self.state().outbox.keys().next().unwrap();
        self.m.feed(Event::RemoteOpSucceeded { op });
    }
}

#[test]
fn the_return_finishes_then_waits_for_the_server_and_starts_over_with_new_work() {
    let server = Device::new().state().clone();
    let mut device = Device::direct();
    device.m.run(star(vec![device.thread(1)])).unwrap();
    device.answered(&server);
    assert_eq!(device.returning().step, ReturnStep::Finish);
    let starred = |device: &Device, uid| {
        let id = device.message(uid);
        device.state().messages[&id].flags.flagged
    };
    assert!(
        starred(&device, 1),
        "the server's old state does not undo it"
    );
    device.op_done();
    let first = device.returning();
    assert_eq!(first.step, ReturnStep::Server);
    // New work runs here, and the server has to look again.
    let outcome = device.m.run(star(vec![device.thread(2)])).unwrap();
    only_direct_work(&device, &outcome);
    assert_eq!(of_kind(&outcome.effects, "run_remote_op").len(), 1);
    assert!(device.queued().is_empty());
    device.op_done();
    assert_eq!(device.returning().step, ReturnStep::Server);
    device.m.feed(Event::ReturnReady {
        account: device.m.account,
        round: first.round,
    });
    device.snapshot(&server);
    assert_eq!(device.returning().step, ReturnStep::Server, "an old answer");
    device.step_done(&server);
    assert_eq!(device.returning().step, ReturnStep::Drafts);
    assert!(device.is_direct() && starred(&device, 2));
    let mut caught_up = server;
    for uid in [1, 2] {
        let id = device.message(uid);
        caught_up.messages.get_mut(&id).unwrap().flags.flagged = true;
    }
    let outcome = device.step_done(&caught_up);
    assert!(!device.is_direct());
    assert!(starred(&device, 1) && starred(&device, 2));
    assert_eq!(of_kind(&outcome.effects, "close_connections").len(), 1);
    // The undo steps of the account are gone, and commands are the server's again.
    assert!(device.m.run(Command::Undo {}).is_err());
    let outcome = device.m.run(star(vec![device.thread(3)])).unwrap();
    assert!(outcome.effects.iter().all(Effect::is_device_local));
    // A late answer of the mail server changes nothing.
    let outcome = device.m.feed(Event::SyncFailed {
        account: device.m.account,
        mailbox: None,
        error: "closed".into(),
    });
    assert_eq!(outcome.receipt.data["ignored"], true);
}

#[test]
fn a_link_that_breaks_leaves_it_direct() {
    let server = Device::new().state().clone();
    let mut device = Device::direct();
    let made = device.draft();
    device.answered(&server);
    device.step_done(&server);
    assert_eq!(device.queued(), ["restore_draft"]);
    device.lose(1);
    assert!(device.is_direct());
    assert_eq!(device.link().direct[&device.m.account].returning, None);
    let outcome = device.m.run(star(vec![device.thread(1)])).unwrap();
    only_direct_work(&device, &outcome);
    // The draft waits for the server once, whatever happens to the link.
    device.op_done();
    device.answered(&server);
    device.step_done(&server);
    assert_eq!(device.queued(), ["restore_draft"]);
    assert!(device.state().drafts.contains_key(&made));
}

#[test]
fn each_step_is_waited_for_two_minutes() {
    let server = Device::new().state().clone();
    let mut device = Device::direct();
    device.m.run(star(vec![device.thread(1)])).unwrap();
    device.answered(&server);
    let since = device.returning().since_ms;
    device.tick(since + RETURN_STEP_MS - 1);
    assert_eq!(device.returning().step, ReturnStep::Finish);
    device.tick(since + RETURN_STEP_MS);
    assert!(device.state().outbox.is_empty());
    let rejected = &device.link().rejected;
    assert_eq!(rejected.len(), 1);
    assert_eq!(
        (rejected[0].command.name(), rejected[0].code.as_str()),
        ("star", "ERR016")
    );
    let step = device.returning();
    assert_eq!((step.step, step.overdue), (ReturnStep::Server, false));
    device.tick(step.since_ms + RETURN_STEP_MS);
    assert!(
        device.returning().overdue,
        "the runtime goes on without the server"
    );
}

#[test]
fn a_send_is_always_finished_here() {
    let server = Device::new().state().clone();
    let mut device = Device::direct();
    let id = device.draft();
    device.m.run(Command::SendDraft { id }).unwrap();
    device.answered(&server);
    let since = device.returning().since_ms;
    device.tick(since + RETURN_STEP_MS);
    assert!(device.state().drafts[&id].sending);
    device.tick(since + 3 * RETURN_STEP_MS);
    assert_eq!(
        device.returning().step,
        ReturnStep::Finish,
        "it may have left"
    );
    device.m.feed(Event::MessageSent {
        draft: id,
        sent_copy_error: None,
    });
    device.step_done(&server);
    assert!(device.queued().is_empty(), "the server never hears of it");
    // One that starts during the last step holds the switch.
    let id = device.draft();
    device.m.run(Command::SendDraft { id }).unwrap();
    assert_eq!(device.returning().step, ReturnStep::Finish);
}

#[test]
fn drafts_go_to_the_server_as_they_are_at_the_switch() {
    let mut on_server = Device::mirroring(|m| {
        m.run(draft_to_bob(m.account)).unwrap();
    });
    let mut server = on_server.state().clone();
    let known = *server.drafts.keys().next().unwrap();
    server.link = None;
    let mut device = Device::mirroring(|m| {
        m.run(draft_to_bob(m.account)).unwrap();
    });
    device.lose(3);
    device.tick_after(DIRECT_GRACE_MS);
    let edit = |id, body: &str| Command::UpdateDraft {
        id,
        to: None,
        cc: None,
        bcc: None,
        subject: None,
        body: Some(body.into()),
    };
    device.m.run(edit(known, "one")).unwrap();
    device.answered(&server);
    assert_eq!(
        device.returning().step,
        ReturnStep::Finish,
        "it is being saved"
    );
    device.saved(known);
    device.step_done(&server);
    assert_eq!(device.queued(), ["update_draft"]);
    device.deliver_all();
    server.drafts[&known].body_text = "one".into();
    // Typing goes on: it does not hold the switch, and is not lost.
    device.m.run(edit(known, "two")).unwrap();
    let made = device.draft();
    assert_eq!(device.returning().step, ReturnStep::Drafts);
    device.step_done(&server);
    assert!(!device.is_direct());
    assert_eq!(device.state().drafts[&known].body_text, "two");
    assert!(device.state().drafts.contains_key(&made));
    assert_eq!(device.queued(), ["update_draft", "restore_draft"]);
    let batch = |q: &QueuedCommand| q.origin == Origin::Batch;
    assert!(
        device.link().queued.iter().all(batch),
        "a device may send it"
    );
    // A draft that the server lost meanwhile comes back whole.
    on_server
        .m
        .run(Command::DiscardDraft {
            id: known,
            keep_server_copy: false,
        })
        .unwrap();
    let mut device = Device::mirroring(|m| {
        m.run(draft_to_bob(m.account)).unwrap();
    });
    device.lose(3);
    device.tick_after(DIRECT_GRACE_MS);
    device.m.run(edit(known, "kept")).unwrap();
    device.saved(known);
    let server = on_server.state().clone();
    device.answered(&server);
    device.step_done(&server);
    assert_eq!(device.queued(), ["restore_draft"]);
}

#[test]
fn while_it_returns_a_command_is_split_between_the_device_and_the_server() {
    let server = Device::new().state().clone();
    let mut device = Device::direct();
    let both = star(vec![device.thread(1), device.others_thread()]);
    let mine = star(vec![device.thread(2)]);
    let others = star(vec![device.others_thread()]);
    let ctx = ctx(1);
    device.answered(&server);
    for (cmd, here) in [(&both, true), (&mine, true), (&others, false)] {
        assert_eq!(device.m.engine.runs_here(cmd, &ctx), here, "{cmd:?}");
    }
    device.m.run(both).unwrap();
    assert_eq!(device.queued(), ["star"]);
    assert_eq!(device.link().queued[0].work.accounts, [device.other]);
    device.deliver_all();
    device.m.run(others).unwrap();
    assert!(device.queued().is_empty(), "the runtime forwards it");
}

#[test]
fn an_undo_made_here_is_handed_over_as_what_it_did() {
    let mut device = Device::direct();
    device.m.run(star(vec![device.thread(1)])).unwrap();
    device.op_done();
    device.m.run(Command::Undo {}).unwrap();
    device.m.feed(Event::LinkFailed {
        error: "protocol 2".into(),
        reason: LinkFailure::Refused,
    });
    assert_eq!(
        device.queued(),
        ["unstar"],
        "the server knows no star to undo"
    );
}

/// `device` after dail stopped and started again an hour later, before its first dial is
/// answered. The runtime says it can work directly.
fn restarted(device: &mut Device) -> Outcome {
    let mut state = device.state().clone();
    let link = state.link.as_mut().unwrap();
    link.direct_ready = false;
    link.dialed = false;
    link.status = LinkStatus::Connecting;
    device.m.engine = Engine::new(state);
    device.m.seed += 3_600;
    device.m.feed(Event::DirectAvailable {})
}

/// The grace period counts across restarts (answer 1 of the amendment), but the first dial of the
/// new run is answered first (decided on 2026-12-29): one that fails makes the account direct at
/// once, and a server that is back keeps it.
#[test]
fn after_a_restart_the_old_outage_still_counts() {
    let mut device = Device::new();
    device.lose(3);
    let outcome = restarted(&mut device);
    assert!(of_kind(&outcome.effects, "schedule_tick").is_empty());
    device.tick_after(3_600_000);
    assert!(!device.is_direct(), "no answer yet");
    let mut back = Device::new();
    back.m.engine = Engine::new(device.state().clone());
    // One failed dial is enough: the earlier ones count.
    let outcome = device.lose(1);
    assert_eq!(of_kind(&outcome.effects, "schedule_tick").len(), 1);
    let outcome = device.tick_after(DIRECT_GRACE_MS);
    assert!(device.is_direct());
    only_direct_work(&device, &outcome);
    // The server answers the first dial.
    back.m.feed(hello());
    back.m.feed(Event::LinkFailed {
        error: "gone".into(),
        reason: LinkFailure::Unreachable,
    });
    back.tick_after(3_600_000);
    assert!(!back.is_direct(), "a new outage starts from nothing");
}

/// An account that was direct when dail stopped waits for that answer too. What is done meanwhile
/// is kept, and the device finishes it, whatever the answer is.
#[test]
fn a_direct_account_waits_for_the_first_dial_after_a_restart() {
    for back in [false, true] {
        let mut device = Device::direct();
        device.m.run(star(vec![device.thread(1)])).unwrap();
        let outcome = restarted(&mut device);
        assert!(outcome.effects.iter().all(Effect::is_device_local));
        // Typed while it waits: a change and a send.
        let flagged = device.m.run(star(vec![device.thread(2)])).unwrap();
        assert!(flagged.effects.iter().all(Effect::is_device_local));
        let draft = device.draft();
        device.m.run(Command::SendDraft { id: draft }).unwrap();
        let outcome = device.tick(T0 + 7_200_000);
        assert!(outcome.effects.iter().all(Effect::is_device_local));
        assert!(!device.state().drafts[&draft].sending, "not before");
        let outcome = if back {
            device.m.feed(hello())
        } else {
            device.lose(1)
        };
        only_direct_work(&device, &outcome);
        let names = names(&outcome.effects);
        assert!(names.contains(&"run_remote_op"), "{names:?}");
        // With the server back only the rest is finished; it syncs the account itself.
        assert_eq!(names.contains(&"list_mailboxes"), !back);
        let returning = device.link().direct[&device.m.account].returning;
        assert_eq!(returning.is_some(), back);
        let outcome = device.tick(T0 + 7_200_001);
        assert_eq!(of_kind(&outcome.effects, "smtp_send").len(), 1);
    }
}

/// A server that answers the first dial and refuses this device ends direct mode: nothing ran, and
/// what was not finished waits in the queue.
#[test]
fn a_first_dial_that_is_refused_ends_direct_mode() {
    let mut device = Device::direct();
    device.m.run(star(vec![device.thread(1)])).unwrap();
    restarted(&mut device);
    let outcome = device.m.feed(Event::LinkFailed {
        error: "another version".into(),
        reason: LinkFailure::Refused,
    });
    assert!(!device.is_direct());
    let local = |e: &Effect| e.is_device_local() || e.name() == "close_connections";
    assert!(outcome.effects.iter().all(local));
    assert_eq!(device.queued(), ["star"]);
}
