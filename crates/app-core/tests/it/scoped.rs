//! The server enforces each device's account scope (ADR 0017, Amendment 1; SRV-16): the
//! projection of the state on a scope (`scope_state`), which accounts a command reaches
//! (`Command::account_reach`), and the engine refusing a scoped device's command outside its
//! scope (`error_015_outside_device_scope`) and answering its queries from what it carries.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeSet;

use app_core::{
    AccountId, AccountScope, Addr, AppState, Command, CommandName, CoreError, Ctx, Device,
    DeviceId, DeviceRole, Effect, Engine, Event, LinkState, LinkStatus, MailboxId, MailboxRole,
    MessageId, Origin, PersistDelta, ProviderPreset, RemoteMailbox, Rule, RuleAction, StateDiff,
    ThreadId, carries_blob, device_scope, scope_state,
};

use crate::support::{T0, ctx, mail};

const PHONE: u128 = 1;
const LAPTOP: u128 = 2;
const AGENT: u128 = 3;
const DESKTOP: u128 = 4;

/// The bodies of the first message of each account.
const BLOB_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const BLOB_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn device_id(n: u128) -> DeviceId {
    DeviceId::from_uuid(uuid::Uuid::from_u128(n))
}

fn only(ids: &[AccountId]) -> AccountScope {
    AccountScope::Only(ids.iter().copied().collect())
}

/// A dail server with two accounts, `a` (Alpha) and `b` (Bravo): mailboxes, mail with a body,
/// a draft, a pending op, a server search and an agent's approval request in each; a phone
/// carrying `a`, a laptop carrying everything, an agent carrying `a` and a desktop carrying
/// both by name.
struct Server {
    engine: Engine,
    a: AccountId,
    b: AccountId,
    seed: u128,
}

impl Server {
    fn new() -> Self {
        let mut server = Self {
            engine: Engine::default(),
            a: AccountId::from_uuid(uuid::Uuid::from_u128(1 << 64)),
            b: AccountId::from_uuid(uuid::Uuid::from_u128(2 << 64)),
            seed: 1,
        };
        for (name, email) in [
            ("Alpha", "alpha@example.org"),
            ("Bravo", "bravo@example.org"),
        ] {
            server
                .local(Command::AddAccount {
                    preset: ProviderPreset::Hostinger,
                    email: email.to_owned(),
                    display_name: Some(name.to_owned()),
                    password: None,
                    imap: None,
                    smtp: None,
                    login: None,
                })
                .unwrap();
        }
        for (account, name, blob) in [(server.a, "Alpha", BLOB_A), (server.b, "Bravo", BLOB_B)] {
            server.feed(Event::MailboxesListed {
                account,
                mailboxes: [
                    ("INBOX", None),
                    ("Archive", Some(MailboxRole::Archive)),
                    ("Trash", Some(MailboxRole::Trash)),
                    ("Sent", Some(MailboxRole::Sent)),
                ]
                .into_iter()
                .map(|(path, special_use)| RemoteMailbox {
                    path: path.to_owned(),
                    delimiter: Some("/".to_owned()),
                    special_use,
                    selectable: true,
                })
                .collect(),
            });
            let inbox = server.mailbox(account, "INBOX");
            server.feed(Event::EnvelopesFetched {
                account,
                mailbox: inbox,
                uid_validity: 7,
                uid_next: Some(3),
                total: 2,
                unread: 2,
                envelopes: vec![
                    mail(
                        1,
                        &format!("<1@{name}>"),
                        None,
                        &format!("{name} first"),
                        false,
                    ),
                    mail(
                        2,
                        &format!("<2@{name}>"),
                        None,
                        &format!("{name} second"),
                        false,
                    ),
                ],
            });
            let first = server.message(account, 1);
            server.feed(Event::BodyFetched {
                message: first,
                blob: blob.to_owned(),
                has_attachments: false,
                snippet: Some(format!("{name} body")),
            });
            server
                .local(Command::CreateDraft {
                    account,
                    to: vec![Addr {
                        name: None,
                        email: "carol@example.net".to_owned(),
                    }],
                    cc: Vec::new(),
                    bcc: Vec::new(),
                    subject: format!("{name} draft"),
                    body: format!("{name} text"),
                })
                .unwrap();
            let draft = server.draft(account);
            // An agent's send waits for the user's approval.
            server
                .run(Origin::Mcp, None, Command::SendDraft { id: draft })
                .unwrap();
            // A pending op: the second message archived.
            let second = server.message(account, 2);
            server
                .local(Command::ArchiveThreads {
                    ids: Vec::new(),
                    messages: vec![second],
                })
                .unwrap();
        }
        // A server search over both accounts.
        server
            .local(Command::SetSearch {
                query: "first".to_owned(),
            })
            .unwrap();
        let (a, b) = (server.a, server.b);
        for (n, name, role, scope) in [
            (PHONE, "Phone", DeviceRole::User, only(&[a])),
            (LAPTOP, "Laptop", DeviceRole::User, AccountScope::All),
            (AGENT, "Agent", DeviceRole::Agent, only(&[a])),
            (DESKTOP, "Desktop", DeviceRole::User, only(&[a, b])),
        ] {
            server.feed(Event::DevicePaired {
                device: Device {
                    id: device_id(n),
                    name: name.to_owned(),
                    role,
                    paired_at_ms: T0,
                    last_seen_ms: None,
                    accounts: scope,
                },
            });
        }
        server
    }

    fn next_ctx(&mut self, origin: Origin, device: Option<u128>) -> Ctx {
        let ctx = Ctx {
            origin,
            device: device.map(device_id),
            ..ctx(self.seed)
        };
        self.seed += 1;
        ctx
    }

    fn feed(&mut self, event: Event) {
        let ctx = self.next_ctx(Origin::Runtime, None);
        self.engine.ingest(event, &ctx).unwrap();
    }

    fn run(
        &mut self,
        origin: Origin,
        device: Option<u128>,
        cmd: Command,
    ) -> Result<app_core::Outcome, CoreError> {
        let ctx = self.next_ctx(origin, device);
        self.engine.dispatch(cmd, &ctx)
    }

    /// A command of the server's own user.
    fn local(&mut self, cmd: Command) -> Result<app_core::Outcome, CoreError> {
        self.run(Origin::Cli, None, cmd)
    }

    /// A command of device `n`, as the user.
    fn from(&mut self, n: u128, cmd: Command) -> Result<app_core::Outcome, CoreError> {
        self.run(Origin::Cli, Some(n), cmd)
    }

    fn state(&self) -> &AppState {
        self.engine.state()
    }

    fn mailbox(&self, account: AccountId, path: &str) -> MailboxId {
        self.state()
            .mailboxes
            .values()
            .find(|m| m.account == account && m.path == path)
            .unwrap()
            .id
    }

    fn message(&self, account: AccountId, uid: u32) -> MessageId {
        let inbox = self.mailbox(account, "INBOX");
        self.state()
            .messages
            .values()
            .find(|m| m.account == account && m.uid == uid && m.mailbox == inbox)
            .unwrap()
            .id
    }

    fn thread(&self, account: AccountId) -> ThreadId {
        self.state().messages[&self.message(account, 1)].thread
    }

    fn draft(&self, account: AccountId) -> app_core::DraftId {
        *self
            .state()
            .drafts
            .iter()
            .find(|(_, d)| d.account == account)
            .unwrap()
            .0
    }

    /// Every ID of account `b` and what belongs to it, as JSON text.
    fn ids_of(&self, account: AccountId) -> Vec<String> {
        let state = self.state();
        let mut ids = vec![account.to_string()];
        ids.extend(
            state
                .mailboxes
                .values()
                .filter(|m| m.account == account)
                .map(|m| m.id.to_string()),
        );
        ids.extend(
            state
                .messages
                .values()
                .filter(|m| m.account == account)
                .map(|m| m.id.to_string()),
        );
        ids.extend(
            state
                .threads
                .values()
                .filter(|t| t.account == account)
                .map(|t| t.id.to_string()),
        );
        ids.extend(
            state
                .drafts
                .values()
                .filter(|d| d.account == account)
                .map(|d| d.id.to_string()),
        );
        ids.extend(
            state
                .outbox
                .values()
                .filter(|o| o.account == account)
                .map(|o| o.id.to_string()),
        );
        ids.extend(
            state
                .approvals
                .values()
                .filter(|o| o.account == account)
                .map(|o| o.id.to_string()),
        );
        ids
    }
}

/// `text` holds nothing of account `b`: none of its IDs, none of its text ("Bravo").
fn holds_nothing_of(server: &Server, b: AccountId, text: &str) {
    assert!(!text.contains("Bravo"), "Bravo's text leaked: {text}");
    assert!(!text.contains("bravo@"), "Bravo's address leaked");
    assert!(!text.contains(BLOB_B), "Bravo's body leaked");
    for id in server.ids_of(b) {
        assert!(!text.contains(&id), "an ID of Bravo leaked: {id}");
    }
}

fn outside(result: Result<app_core::Outcome, CoreError>) -> CoreError {
    match result {
        Err(err @ CoreError::OutsideDeviceScope { .. }) => err,
        Err(other) => panic!("expected ERR015, got {other}"),
        Ok(outcome) => panic!("expected ERR015, got {:?}", outcome.receipt),
    }
}

fn not_outside(result: &Result<app_core::Outcome, CoreError>) {
    assert!(
        !matches!(result, Err(CoreError::OutsideDeviceScope { .. })),
        "refused as outside the scope: {result:?}"
    );
}

#[test]
fn the_fixture_has_everything_in_both_accounts() {
    let server = Server::new();
    let state = server.state();
    for account in [server.a, server.b] {
        assert!(state.mailboxes.values().any(|m| m.account == account));
        assert!(state.messages.values().any(|m| m.account == account));
        assert!(state.threads.values().any(|t| t.account == account));
        assert!(state.drafts.values().any(|d| d.account == account));
        assert!(state.outbox.values().any(|o| o.account == account));
        assert!(state.approvals.values().any(|o| o.account == account));
        assert!(state.status.sync.contains_key(&account));
        assert!(state.status.searches.iter().any(|s| s.account == account));
    }
    assert_eq!(state.devices.len(), 4);
}

#[test]
fn the_projection_keeps_only_the_carried_accounts() {
    let mut server = Server::new();
    let (a, b) = (server.a, server.b);
    let inbox_b = server.mailbox(b, "INBOX");
    let first_b = server.message(b, 1);
    // Per-account settings and status that name `b`.
    server.local(Command::PinMailbox { id: inbox_b }).unwrap();
    server
        .local(Command::SetSettingsAccount { account: b })
        .unwrap();
    server.feed(Event::IndexSearched {
        search: "first".to_owned(),
        hits: vec![server.message(a, 1), first_b],
    });
    let state = server.state().clone();
    let scoped = scope_state(&state, &only(&[a]));
    holds_nothing_of(&server, b, &serde_json::to_string(&scoped).unwrap());
    // Everything of `a` is still there.
    for (id, mailbox) in &state.mailboxes {
        assert_eq!(scoped.mailboxes.contains_key(id), mailbox.account == a);
    }
    for (id, message) in &state.messages {
        assert_eq!(scoped.messages.contains_key(id), message.account == a);
    }
    assert_eq!(scoped.accounts.keys().copied().collect::<Vec<_>>(), [a]);
    assert!(scoped.drafts.values().all(|d| d.account == a) && !scoped.drafts.is_empty());
    assert!(scoped.outbox.values().all(|o| o.account == a) && !scoped.outbox.is_empty());
    assert!(scoped.approvals.values().all(|o| o.account == a) && !scoped.approvals.is_empty());
    assert_eq!(
        scoped.status.index_searches[0].hits,
        [server.message(a, 1)],
        "the full-text hits of b are left out"
    );
    assert_eq!(scoped.settings.settings_account, None);
    assert!(scoped.settings.pinned_mailboxes.is_empty());
    // Every device is listed; the desktop's scope shows only `a`.
    assert_eq!(scoped.devices.len(), 4);
    assert_eq!(scoped.devices[&device_id(DESKTOP)].accounts, only(&[a]));
    assert_eq!(
        scoped.devices[&device_id(LAPTOP)].accounts,
        AccountScope::All
    );
    // The server-wide parts stay.
    assert_eq!(scoped.settings.poll_secs, state.settings.poll_secs);
    assert_eq!(scoped.synced.settings, state.synced.settings);
    assert_eq!(scoped.revision, state.revision);
    // Every account: the state itself; none: no mail at all.
    assert_eq!(scope_state(&state, &AccountScope::All), state);
    let none = scope_state(&state, &only(&[]));
    assert!(none.accounts.is_empty() && none.messages.is_empty() && none.outbox.is_empty());
    assert!(none.status.sync.is_empty() && none.status.searches.is_empty());
    // Each scope's projection is what a diff from the full state would leave: the same keys
    // for every subset.
    for scope in [only(&[]), only(&[a]), only(&[b]), only(&[a, b])] {
        let scoped = scope_state(&state, &scope);
        for message in scoped.messages.values() {
            assert!(scope.includes(message.account));
        }
        for thread in scoped.threads.values() {
            assert!(scope.includes(thread.account));
        }
    }
    assert!(
        StateDiff::diff(&scope_state(&state, &only(&[a, b])), &state).is_empty(),
        "a scope naming every account sees all the mail"
    );
}

#[test]
fn a_device_sees_only_the_bodies_of_its_accounts() {
    let server = Server::new();
    let (a, b) = (server.a, server.b);
    let state = server.state();
    assert!(carries_blob(state, &only(&[a]), BLOB_A));
    assert!(!carries_blob(state, &only(&[a]), BLOB_B));
    assert!(carries_blob(state, &only(&[b]), BLOB_B));
    assert!(carries_blob(state, &AccountScope::All, BLOB_B));
    // A body no message names, like an unknown one, is not carried.
    assert!(!carries_blob(state, &only(&[a, b]), &"c".repeat(64)));
    // The scope of a device; an unknown device carries nothing.
    assert_eq!(device_scope(state, device_id(PHONE)), only(&[a]));
    assert_eq!(device_scope(state, device_id(99)), only(&[]));
}

/// Every command, by what its example (with IDs the state does not hold) reaches: tied to an
/// account (the example names one, through some ID), on every account, or not tied at all.
#[test]
fn every_command_has_a_decided_reach() {
    let server = Server::new();
    let state = server.state();
    let mut untied = BTreeSet::new();
    let mut every = BTreeSet::new();
    for &name in CommandName::ALL {
        let reach = name.example().account_reach(state);
        if reach.every {
            every.insert(name.as_str());
        } else if !reach.unknown && reach.accounts.is_empty() {
            untied.insert(name.as_str());
        }
    }
    let expected_every: BTreeSet<&str> = ["save_rule", "delete_rule", "enable_rule"].into();
    assert_eq!(every, expected_every);
    let expected_untied: BTreeSet<&str> = [
        // Examples without an ID: an empty list or no account filter.
        "check_threads",
        "uncheck_threads",
        "collapse_messages",
        "expand_folders",
        "list_mailboxes",
        "list_pending_ops",
        "pull_settings",
        "retry_pending_ops",
        "search",
        "sync_now",
        "get_settings",
        "set_keybinding",
        "set_key_preset",
        "set_theme",
        "set_setting",
        "undo",
        "redo",
        "open_palette",
        "close_palette",
        "add_account",
        "discover_servers",
        "push_settings",
        "list_rules",
        "open_unified_inbox",
        "close_thread",
        "show_images_from",
        "hide_images_from",
        "list_contacts",
        "set_search",
        "clear_search",
        "close_composer",
        "open_settings",
        "close_settings",
        "focus_pane",
        "set_list_filter",
        "clear_focus",
        "toggle_sidebar",
        "compact_store",
        "get_view",
        "check_for_updates",
        "download_update",
        "install_update",
        "skip_update_version",
        "set_update_policy",
        "list_approvals",
        "list_devices",
        "start_pairing",
        "revoke_device",
        "set_device_accounts",
        "connect_server",
        "trust_server",
        "disconnect_server",
        "retry_offline",
        "dismiss_offline_rejection",
    ]
    .into();
    let extra: Vec<_> = untied.difference(&expected_untied).collect();
    let missing: Vec<_> = expected_untied.difference(&untied).collect();
    assert!(
        extra.is_empty() && missing.is_empty(),
        "untied commands changed: new {extra:?}, gone {missing:?}"
    );
    // The rest name an account through their IDs: from a scoped device the example's unknown
    // IDs are refused like IDs of another account.
    // Without history, so that `undo` and `redo` have nothing to reach (see
    // `undo_and_redo_reach_what_they_would_apply`).
    let mut engine = Engine::new(server.state().clone());
    for &name in CommandName::ALL {
        let example = name.example();
        let tied = !untied.contains(name.as_str()) && !every.contains(name.as_str());
        let ctx = Ctx {
            device: Some(device_id(PHONE)),
            ..ctx(9_000)
        };
        let result = engine.clone().dispatch(example, &ctx);
        if tied || every.contains(name.as_str()) {
            outside(result);
        } else {
            not_outside(&result);
        }
    }
    // A device that carries every account is never refused for its scope.
    for &name in CommandName::ALL {
        let ctx = Ctx {
            device: Some(device_id(LAPTOP)),
            ..ctx(9_001)
        };
        not_outside(&engine.dispatch(name.example(), &ctx));
    }
}

#[test]
fn a_command_naming_another_account_is_refused_and_changes_nothing() {
    let mut server = Server::new();
    let (a, b) = (server.a, server.b);
    let named = |server: &Server, account: AccountId| {
        let op = *server
            .state()
            .outbox
            .iter()
            .find(|(_, o)| o.account == account)
            .unwrap()
            .0;
        let approval = *server
            .state()
            .approvals
            .iter()
            .find(|(_, o)| o.account == account)
            .unwrap()
            .0;
        vec![
            Command::SyncNow {
                account: Some(account),
            },
            Command::ListThreads {
                mailbox: server.mailbox(account, "INBOX"),
                offset: 0,
                limit: 10,
            },
            Command::GetThread {
                id: server.thread(account),
                include_body: true,
                rich_body: false,
            },
            Command::GetMessage {
                id: server.message(account, 1),
                include_body: false,
            },
            Command::Star {
                ids: Vec::new(),
                messages: vec![server.message(account, 1)],
            },
            Command::ArchiveThreads {
                ids: vec![server.thread(account)],
                messages: Vec::new(),
            },
            Command::UpdateDraft {
                id: server.draft(account),
                to: None,
                cc: None,
                bcc: None,
                subject: Some("changed".to_owned()),
                body: None,
            },
            Command::DiscardPendingOp { id: op },
            Command::RejectRequest { id: approval },
            Command::CreateFolder {
                account,
                path: "Projects".to_owned(),
            },
            Command::CollapseFolders {
                keys: vec![app_core::FolderKey {
                    account,
                    path: "INBOX".to_owned(),
                }],
            },
            Command::RemoveAccount {
                id: account,
                confirm: true,
            },
        ]
    };
    for cmd in named(&server, b) {
        let before = server.state().clone();
        let err = outside(server.from(PHONE, cmd.clone()));
        assert!(err.to_string().starts_with("ERR015: "));
        assert_eq!(
            serde_json::to_value(&err).unwrap()["error"],
            "error_015_outside_device_scope"
        );
        holds_nothing_of(&server, b, &err.to_string());
        let after = server.state();
        assert!(
            StateDiff::diff(&before, after).is_empty() && before.view == after.view,
            "{} changed the state",
            cmd.name()
        );
        // The device carrying everything may.
        not_outside(&server.engine.clone().dispatch(
            cmd,
            &Ctx {
                device: Some(device_id(LAPTOP)),
                ..ctx(9_100)
            },
        ));
    }
    // The same commands on `a` are the phone's to run.
    for cmd in named(&server, a) {
        not_outside(&server.engine.clone().dispatch(
            cmd,
            &Ctx {
                device: Some(device_id(PHONE)),
                ..ctx(9_200)
            },
        ));
    }
}

#[test]
fn an_unknown_id_is_refused_like_one_of_another_account() {
    let mut server = Server::new();
    let unknown = ThreadId::from_uuid(uuid::Uuid::from_u128(77));
    let b_thread = server.thread(server.b);
    let refused_unknown = outside(server.from(PHONE, Command::OpenThread { id: unknown }));
    let refused_other = outside(server.from(PHONE, Command::OpenThread { id: b_thread }));
    // The same answer: it tells nothing about whether the thread exists.
    assert_eq!(refused_unknown, refused_other);
    // Without a scope the usual "not found".
    assert!(matches!(
        server.from(LAPTOP, Command::OpenThread { id: unknown }),
        Err(CoreError::NotFound { .. })
    ));
}

#[test]
fn queries_and_views_of_a_scoped_device_answer_from_what_it_carries() {
    let mut server = Server::new();
    let b = server.b;
    let before = server.state().clone();
    for cmd in [
        Command::Search {
            query: "first".to_owned(),
            account: None,
            offset: 0,
            limit: 50,
            server: true,
            order: app_core::SearchOrder::Newest,
        },
        Command::ListMailboxes { account: None },
        Command::ListContacts {
            query: String::new(),
            limit: 50,
        },
        Command::ListApprovals {},
        Command::ListPendingOps { account: None },
        Command::ListDevices {},
        Command::GetView {},
        Command::OpenUnifiedInbox {},
        Command::SetSearch {
            query: "second".to_owned(),
        },
    ] {
        let name = cmd.name();
        let outcome = server.from(PHONE, cmd).unwrap();
        let text = serde_json::to_string(&outcome.receipt).unwrap();
        holds_nothing_of(&server, b, &text);
        let effects = serde_json::to_string(&outcome.effects).unwrap();
        holds_nothing_of(&server, b, &effects);
        if name == "list_mailboxes" {
            assert!(text.contains(&server.a.to_string()), "{text}");
        }
    }
    // A view of the device changes nothing on the server.
    assert_eq!(server.state().view, before.view);
    // The search reached `a`'s server only.
    let outcome = server
        .from(
            PHONE,
            Command::Search {
                query: "Bravo".to_owned(),
                account: None,
                offset: 0,
                limit: 50,
                server: true,
                order: app_core::SearchOrder::Newest,
            },
        )
        .unwrap();
    assert!(outcome.effects.iter().all(|effect| match effect {
        Effect::SearchMailbox { account, .. } => *account == server.a,
        _ => true,
    }));
    // The server's own user still sees both.
    let all = server
        .local(Command::ListMailboxes { account: None })
        .unwrap();
    assert!(
        serde_json::to_string(&all.receipt)
            .unwrap()
            .contains(&b.to_string())
    );
}

#[test]
fn sync_now_and_retry_without_an_account_stay_within_the_scope() {
    let mut server = Server::new();
    let (a, b) = (server.a, server.b);
    let outcome = server
        .from(PHONE, Command::SyncNow { account: None })
        .unwrap();
    let text = outcome.receipt.data.to_string();
    assert!(text.contains(&a.to_string()) && !text.contains(&b.to_string()));
    assert!(outcome.effects.iter().all(|effect| match effect {
        Effect::ListMailboxes { account, .. } => *account == a,
        _ => true,
    }));
    // Failed ops of both accounts; the phone retries only `a`'s.
    let ops: Vec<_> = server
        .state()
        .outbox
        .values()
        .map(|o| (o.id, o.account))
        .collect();
    for (op, _) in &ops {
        server.feed(Event::RemoteOpFailed {
            op: *op,
            error: "down".to_owned(),
            permanent: true,
        });
    }
    let outcome = server
        .from(PHONE, Command::RetryPendingOps { id: None })
        .unwrap();
    let retried = outcome.receipt.data["retried"].to_string();
    for (op, account) in ops {
        assert_eq!(retried.contains(&op.to_string()), account == a, "{retried}");
    }
}

#[test]
fn undo_and_redo_reach_what_they_would_apply() {
    let mut server = Server::new();
    let (a, b) = (server.a, server.b);
    // The laptop stars a message of `b`: the phone may not undo it.
    let star_b = Command::Star {
        ids: Vec::new(),
        messages: vec![server.message(b, 1)],
    };
    server.from(LAPTOP, star_b).unwrap();
    outside(server.from(PHONE, Command::Undo {}));
    assert!(server.state().messages[&server.message(b, 1)].flags.flagged);
    // The laptop may; then the phone may not redo it.
    server.from(LAPTOP, Command::Undo {}).unwrap();
    outside(server.from(PHONE, Command::Redo {}));
    server.from(LAPTOP, Command::Redo {}).unwrap();
    server.from(LAPTOP, Command::Undo {}).unwrap();
    // A change of `a` is the phone's to undo and redo.
    let star_a = Command::Star {
        ids: Vec::new(),
        messages: vec![server.message(a, 1)],
    };
    server.from(PHONE, star_a).unwrap();
    server.from(PHONE, Command::Undo {}).unwrap();
    assert!(!server.state().messages[&server.message(a, 1)].flags.flagged);
    server.from(PHONE, Command::Redo {}).unwrap();
    assert!(server.state().messages[&server.message(a, 1)].flags.flagged);
}

#[test]
fn a_rule_needs_a_device_with_every_account() {
    let mut server = Server::new();
    let rule = Command::SaveRule {
        id: None,
        rule: Rule {
            name: "Read the lists".to_owned(),
            enabled: true,
            when: app_core::Condition::ListId {
                contains: "list".to_owned(),
            },
            then: vec![RuleAction::MarkRead],
        },
    };
    outside(server.from(PHONE, rule.clone()));
    outside(server.run(Origin::Mcp, Some(AGENT), rule.clone()));
    // Every account by name, or all of them.
    server.from(DESKTOP, rule.clone()).unwrap();
    server.from(LAPTOP, rule).unwrap();
    // Listing the rules is not acting on an account.
    server.from(PHONE, Command::ListRules {}).unwrap();
}

#[test]
fn an_agent_scoped_to_one_account_can_neither_read_nor_act_on_the_other() {
    let mut server = Server::new();
    let (a, b) = (server.a, server.b);
    let agent = |server: &mut Server, cmd: Command| server.run(Origin::Mcp, Some(AGENT), cmd);
    // Reading.
    let thread_b = server.thread(b);
    outside(agent(
        &mut server,
        Command::GetThread {
            id: thread_b,
            include_body: true,
            rich_body: false,
        },
    ));
    let inbox_b = server.mailbox(b, "INBOX");
    outside(agent(
        &mut server,
        Command::ListThreads {
            mailbox: inbox_b,
            offset: 0,
            limit: 50,
        },
    ));
    let found = agent(
        &mut server,
        Command::Search {
            query: "second".to_owned(),
            account: None,
            offset: 0,
            limit: 50,
            server: false,
            order: app_core::SearchOrder::Newest,
        },
    )
    .unwrap();
    let text = serde_json::to_string(&found.receipt).unwrap();
    assert!(text.contains("Alpha second"), "{text}");
    holds_nothing_of(&server, b, &text);
    // Acting.
    outside(agent(
        &mut server,
        Command::ArchiveThreads {
            ids: vec![thread_b],
            messages: Vec::new(),
        },
    ));
    let draft_b = server.draft(b);
    outside(agent(&mut server, Command::SendDraft { id: draft_b }));
    // Its own account is its to work on.
    let thread_a = server.thread(a);
    agent(
        &mut server,
        Command::ArchiveThreads {
            ids: vec![thread_a],
            messages: Vec::new(),
        },
    )
    .unwrap();
    // It can't widen its scope: the command is the user's.
    for scope in [AccountScope::All, only(&[a, b])] {
        let widened = agent(
            &mut server,
            Command::SetDeviceAccounts {
                device: device_id(AGENT),
                accounts: scope,
            },
        );
        assert!(
            matches!(widened, Err(CoreError::OriginNotAllowed { .. })),
            "{widened:?}"
        );
    }
    assert_eq!(device_scope(server.state(), device_id(AGENT)), only(&[a]));
}

#[test]
fn a_user_device_may_widen_its_own_scope() {
    let mut server = Server::new();
    let b = server.b;
    let star_b = Command::Star {
        ids: Vec::new(),
        messages: vec![server.message(b, 1)],
    };
    outside(server.from(PHONE, star_b.clone()));
    server
        .from(
            PHONE,
            Command::SetDeviceAccounts {
                device: device_id(PHONE),
                accounts: AccountScope::All,
            },
        )
        .unwrap();
    server.from(PHONE, star_b).unwrap();
}

#[test]
fn an_account_added_from_a_scoped_device_is_its_own() {
    let mut server = Server::new();
    let outcome = server
        .from(
            PHONE,
            Command::AddAccount {
                preset: ProviderPreset::Hostinger,
                email: "charlie@example.org".to_owned(),
                display_name: None,
                password: None,
                imap: None,
                smtp: None,
                login: None,
            },
        )
        .unwrap();
    let id = AccountId::from_uuid(
        uuid::Uuid::parse_str(outcome.receipt.data["id"].as_str().unwrap()).unwrap(),
    );
    assert!(device_scope(server.state(), device_id(PHONE)).includes(id));
    not_outside(&server.from(PHONE, Command::SyncNow { account: Some(id) }));
    // The agent carrying `a` does not get it.
    outside(server.run(
        Origin::Mcp,
        Some(AGENT),
        Command::SyncNow { account: Some(id) },
    ));
}

#[test]
fn a_preview_applies_the_scope() {
    let server = Server::new();
    let cmd = Command::ArchiveThreads {
        ids: vec![server.thread(server.b)],
        messages: Vec::new(),
    };
    let phone = Ctx {
        device: Some(device_id(PHONE)),
        ..ctx(9_300)
    };
    assert!(matches!(
        server.engine.preview(cmd.clone(), &phone),
        Err(CoreError::OutsideDeviceScope { .. })
    ));
    assert!(server.engine.preview(cmd, &ctx(9_301)).is_ok());
}

#[test]
fn a_device_the_server_does_not_know_carries_nothing() {
    let mut server = Server::new();
    let listed = server
        .from(99, Command::ListMailboxes { account: None })
        .unwrap();
    assert_eq!(listed.receipt.data["mailboxes"], serde_json::json!([]));
    let thread_a = server.thread(server.a);
    outside(server.from(
        99,
        Command::ArchiveThreads {
            ids: vec![thread_a],
            messages: Vec::new(),
        },
    ));
}

/// A device mirroring the server: an account that leaves its mirror (out of its scope, or
/// removed) leaves no cached body behind, in a snapshot and in a diff.
#[test]
fn an_account_leaving_the_mirror_drops_its_cached_bodies() {
    let server = Server::new();
    let (a, b) = (server.a, server.b);
    let full = server.state().clone();
    let carried = scope_state(&full, &only(&[a]));
    for snapshot in [true, false] {
        let mut device = Engine::new(AppState {
            link: Some(LinkState {
                status: LinkStatus::Online,
                ..LinkState::default()
            }),
            ..AppState::default()
        });
        device
            .ingest(
                Event::RemoteSynced {
                    revision: 1,
                    diff: Box::new(StateDiff::snapshot(&full)),
                    snapshot: true,
                },
                &ctx(1),
            )
            .unwrap();
        assert!(device.state().accounts.contains_key(&b));
        let diff = if snapshot {
            StateDiff::snapshot(&carried)
        } else {
            StateDiff::diff(&full, &carried)
        };
        let outcome = device
            .ingest(
                Event::RemoteSynced {
                    revision: 2,
                    diff: Box::new(diff),
                    snapshot,
                },
                &ctx(2),
            )
            .unwrap();
        let state = device.state();
        assert!(!state.accounts.contains_key(&b));
        assert!(state.messages.values().all(|m| m.account == a));
        let dropped: Vec<_> = outcome
            .effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::PersistState {
                    delta: PersistDelta::BlobsDropped(ids),
                } => Some(ids.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(dropped, [vec![BLOB_B.to_owned()]], "snapshot: {snapshot}");
        assert!(outcome.effects.iter().any(|effect| matches!(
            effect,
            Effect::PersistState {
                delta: PersistDelta::AccountRemoved(id)
            } if *id == b
        )));
        // Nothing to drop when no account leaves.
        let again = device
            .ingest(
                Event::RemoteSynced {
                    revision: 3,
                    diff: Box::new(StateDiff::snapshot(&carried)),
                    snapshot: true,
                },
                &ctx(3),
            )
            .unwrap();
        assert!(!again.effects.iter().any(|effect| matches!(
            effect,
            Effect::PersistState {
                delta: PersistDelta::BlobsDropped(_)
            }
        )));
    }
}

/// RES-1 (ADR 0017, Amendment 3): no device gets a username, whatever its scope: not in the
/// projection, a receipt, a dry run or a failure text. What the server runs for a device's
/// query still logs in with it.
#[test]
fn no_device_gets_a_username() {
    const LOGIN: &str = "u1042-alpha";
    let mut server = Server::new();
    let a = server.a;
    let update = |login: &str| Command::UpdateAccount {
        id: a,
        display_name: None,
        imap: None,
        smtp: None,
        login: Some(app_core::Secret::new(login)),
    };
    let local = server.local(update(LOGIN)).unwrap();
    assert_eq!(
        local.receipt.data["login"], LOGIN,
        "the server's own user sees it"
    );
    server.feed(Event::AccountVerifyFailed {
        account: a,
        error: format!("IMAP LOGIN failed: no such user {LOGIN} for alpha@example.org"),
    });
    let inbox = server.mailbox(a, "INBOX");
    server.feed(Event::SyncFailed {
        account: a,
        mailbox: Some(inbox),
        error: format!("[AUTHENTICATIONFAILED] {}", LOGIN.to_uppercase()),
    });
    assert_eq!(server.state().accounts[&a].username(), LOGIN);
    let failed = serde_json::to_string(&server.state().accounts[&a].status).unwrap();
    assert!(
        failed.contains("no such user <username> for alpha@example.org"),
        "{failed}"
    );
    for scope in [
        AccountScope::All,
        only(&[a]),
        only(&[a, server.b]),
        only(&[]),
    ] {
        let seen = scope_state(server.state(), &scope);
        assert!(
            seen.accounts
                .values()
                .all(|account| account.login.is_none())
        );
        let json = serde_json::to_string(&seen).unwrap().to_lowercase();
        assert!(!json.contains(LOGIN), "{scope:?}");
        let diff = StateDiff::snapshot(&seen);
        let json = serde_json::to_string(&diff).unwrap().to_lowercase();
        assert!(!json.contains(LOGIN), "{scope:?}");
    }
    for device in [PHONE, LAPTOP, DESKTOP] {
        let tested = server.from(device, Command::TestAccount { id: a }).unwrap();
        assert!(
            matches!(&tested.effects[..], [Effect::VerifyAccount { login, .. }] if login == LOGIN),
            "{device}: {:?}",
            tested.effects
        );
        let renamed = Command::UpdateAccount {
            id: a,
            display_name: Some(format!("Alpha {device}")),
            imap: None,
            smtp: None,
            login: None,
        };
        let ctx = server.next_ctx(Origin::Cli, Some(device));
        for cmd in [renamed.clone(), update("u1042-alpha-new")] {
            let preview = server.engine.preview(cmd, &ctx).unwrap();
            let json = serde_json::to_string(&preview).unwrap();
            assert!(!json.contains(LOGIN), "{device}: {json}");
        }
        let receipt = server.from(device, renamed).unwrap().receipt;
        let undone = server.from(device, Command::Undo {}).unwrap().receipt;
        for receipt in [receipt, undone] {
            let json = serde_json::to_string(&receipt).unwrap();
            assert!(!json.contains(LOGIN), "{device}: {json}");
        }
    }
}

/// RES-1: a mirror checks a username the user types there but keeps none; the command that
/// carries it is refused offline, so it never waits in the queue either.
#[test]
fn a_mirror_keeps_no_username() {
    let mut mirror = Server::new();
    let a = mirror.a;
    mirror.feed(Event::LinkChanged {
        status: LinkStatus::Online,
    });
    let update = Command::UpdateAccount {
        id: a,
        display_name: None,
        imap: None,
        smtp: None,
        login: Some(app_core::Secret::new("u1042-alpha")),
    };
    mirror.local(update.clone()).unwrap();
    let json = serde_json::to_string(mirror.state()).unwrap();
    assert!(!json.contains("u1042-alpha"));
    mirror.feed(Event::LinkChanged {
        status: LinkStatus::Offline,
    });
    assert!(matches!(
        mirror.local(update),
        Err(CoreError::RefusedOffline { .. })
    ));
    let json = serde_json::to_string(mirror.state()).unwrap();
    assert!(!json.contains("u1042-alpha"));
}
