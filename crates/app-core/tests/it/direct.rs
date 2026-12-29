//! Direct mode (ADR 0017, Amendment 3; RES-3): when an account goes direct, what the device runs
//! then, what stays the dail server's, and what direct mode leaves behind.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::panic)]

use app_core::link::{DIRECT_GRACE_MS, QueuedCommand};
use app_core::{
    AccountId, Addr, AppState, Command, Condition, ConfirmedServers, CoreError, DeviceCredentials,
    DeviceRole, DraftId, Effect, Engine, Event, LinkFailure, LinkState, LinkStatus, MailboxRole,
    MessageId, OfflineQueue, Origin, Outcome, PersistDelta, ProviderPreset, RemoteMailbox, Rule,
    RuleAction, SecretRef, ServerEndpoint, SettingKey, StateDiff, ThreadId,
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
    // Its state is here.
    let mut device = Device::direct();
    let server = Device::new();
    device.m.feed(Event::RemoteSynced {
        revision: 5,
        diff: Box::new(StateDiff::snapshot(server.state())),
        snapshot: true,
    });
    assert!(!device.is_direct());
}

#[test]
fn a_restart_goes_on_where_it_was() {
    let mut device = Device::direct();
    let id = device.draft();
    device.m.run(Command::SendDraft { id }).unwrap();
    let outcome = device.m.run(star(vec![device.thread(1)])).unwrap();
    let queue = persisted(&outcome).unwrap();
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
    let outcome = device.m.feed(Event::DirectAvailable {});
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
