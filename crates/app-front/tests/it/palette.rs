//! The palette's logic: registry parity (every command reachable through its flow), arguments
//! from the view, fuzzy ranking and the palette state.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::panic)]

use app_core::{
    Addr, AppState, Command, CommandName, Ctx, Engine, MailboxRole, Origin, Pane, SettingKey,
};
use app_front::palette::{self, AskKind, Choice, Flow, Palette, Target};

use crate::support::{self, inbox_of, synced_state};

fn dispatch(engine: &mut Engine, seed: u128, cmd: Command) -> app_core::CommandReceipt {
    let ctx = Ctx {
        now_ms: support::NOW,
        id_seed: seed << 64,
        origin: Origin::Cli,
        device: None,
    };
    engine.dispatch(cmd, &ctx).unwrap().receipt
}

/// A state where every command has something to act on: an open thread, a pending op, an open
/// draft with an attachment, a scheduled send and an agent's send request.
pub(crate) fn rich_state() -> AppState {
    let state = synced_state();
    let (inbox, threads) = inbox_of(&state);
    let account = *state.accounts.keys().next().unwrap();
    let mut engine = Engine::new(state);
    dispatch(&mut engine, 501, Command::OpenMailbox { id: inbox });
    dispatch(&mut engine, 502, Command::OpenThread { id: threads[0] });
    dispatch(
        &mut engine,
        503,
        Command::MarkRead {
            ids: vec![threads[0]],
            messages: Vec::new(),
        },
    );
    let draft = |engine: &mut Engine, seed, to: Vec<Addr>| {
        let receipt = dispatch(
            engine,
            seed,
            Command::CreateDraft {
                account,
                to,
                cc: Vec::new(),
                bcc: Vec::new(),
                subject: "Hi".into(),
                body: String::new(),
            },
        );
        serde_json::from_value(receipt.data["id"].clone()).unwrap()
    };
    let scheduled = draft(
        &mut engine,
        504,
        vec![Addr {
            name: None,
            email: "bob@example.org".into(),
        }],
    );
    dispatch(&mut engine, 505, Command::SendDraft { id: scheduled });
    let asked = draft(
        &mut engine,
        510,
        vec![Addr {
            name: None,
            email: "carol@example.org".into(),
        }],
    );
    let agent = Ctx {
        now_ms: support::NOW,
        id_seed: 511 << 64,
        origin: Origin::Mcp,
        device: None,
    };
    engine
        .dispatch(Command::SendDraft { id: asked }, &agent)
        .unwrap();
    let open = draft(&mut engine, 506, Vec::new());
    dispatch(
        &mut engine,
        507,
        Command::AttachFile {
            draft: open,
            path: "/tmp/a.txt".into(),
            index: None,
        },
    );
    dispatch(&mut engine, 508, Command::OpenComposer { id: open });
    dispatch(&mut engine, 509, Command::FocusPane { pane: Pane::List });
    // Two certificates offered by the account's server; one of them trusted (ADR 0016).
    let imap = engine.state().accounts[&account].imap.clone();
    for (seed, sha) in [(513u128, "a"), (514, "b")] {
        let event = app_core::Event::CertificateOffered {
            host: imap.host.clone(),
            port: imap.port,
            cert: app_core::TrustedCert {
                der: "3082".into(),
                sha256: sha.repeat(64),
                subject: "CN=mail.example.org".into(),
                issuer: "CN=mail.example.org".into(),
                not_before_ms: 0,
                not_after_ms: 1,
            },
        };
        let ctx = Ctx {
            now_ms: support::NOW,
            id_seed: seed << 64,
            origin: Origin::Runtime,
            device: None,
        };
        engine.ingest(event, &ctx).unwrap();
    }
    dispatch(
        &mut engine,
        515,
        Command::TrustCertificate {
            account,
            sha256: "a".repeat(64),
        },
    );
    dispatch(
        &mut engine,
        512,
        Command::SaveRule {
            id: None,
            rule: app_core::Rule {
                name: "News".into(),
                enabled: true,
                when: app_core::Condition::From {
                    contains: "news@".into(),
                },
                then: vec![app_core::RuleAction::Star],
            },
        },
    );
    dispatch(
        &mut engine,
        516,
        Command::SetIdentity {
            account,
            email: "sales@example.org".into(),
            name: Some("Sales".into()),
            signature: None,
        },
    );
    engine.state().clone()
}

/// [`rich_state`] with a draft in the open conversation, older than its other message, for
/// `edit_draft` (MISC-44): the last inbox thread's message becomes it.
fn with_thread_draft(mut state: AppState) -> AppState {
    let (_, threads) = inbox_of(&state);
    let open = state.view.thread.unwrap();
    let last = *threads.iter().rfind(|t| **t != open).unwrap();
    let message = state.threads.shift_remove(&last).unwrap().messages[0];
    let envelope = &mut state.messages[&message];
    envelope.flags.draft = true;
    envelope.thread = open;
    state.threads[&open].messages.insert(0, message);
    state
}

/// Follows a flow, answering every step with its first choice (`text` for free text).
fn walk(state: &AppState, mut flow: Flow, text: &str) -> Flow {
    for _ in 0..5 {
        let Flow::Ask(step) = &flow else {
            return flow;
        };
        let choice = match &step.kind {
            AskKind::Text(_) => Choice::Text(text.to_owned()),
            kind => match palette::ask_rows(state, kind, "")
                .first()
                .map(|r| r.target.clone())
            {
                Some(Target::Choice(choice)) => choice,
                other => panic!("{kind:?} offered {other:?}"),
            },
        };
        flow = step.answer(state, choice);
    }
    flow
}

#[test]
fn the_language_setting_offers_names_and_submits_the_value() {
    let state = rich_state();
    let Flow::Ask(step) = palette::set_setting(&state, SettingKey::Language) else {
        panic!("no step");
    };
    assert_eq!(step.kind, AskKind::Languages);
    let rows = palette::ask_rows(&state, &step.kind, "");
    let titles: Vec<&str> = rows.iter().map(|r| r.title.as_str()).collect();
    assert_eq!(
        titles,
        [
            "System",
            "English",
            "Français",
            "Español",
            "Română",
            "Português (Brasil)",
            "Português (Portugal)",
            "Latina",
            "Italiano"
        ]
    );
    let Some(Target::Choice(choice)) = rows.last().map(|r| r.target.clone()) else {
        panic!("no choice");
    };
    assert!(matches!(
        step.answer(&state, choice),
        Flow::Run(Command::SetSetting { key: SettingKey::Language, value }) if value == 8
    ));
}

/// `state` as a dail server's mirror (ADR 0017): a paired device, a server whose certificate
/// was offered, and a command the server refused.
fn with_server(mut state: AppState) -> AppState {
    let device = app_core::Device {
        id: serde_json::from_value(serde_json::json!("00000000-0000-0000-0000-000000000077"))
            .unwrap(),
        name: "Phone".into(),
        role: app_core::DeviceRole::User,
        paired_at_ms: support::NOW,
        last_seen_ms: None,
        accounts: app_core::AccountScope::All,
    };
    state.devices.insert(device.id, device);
    // This device keeps a password for the first account (RES-2).
    let credentials = support::keeps_credentials(state.clone())
        .link
        .unwrap()
        .credentials;
    state.link = Some(app_core::LinkState {
        credentials,
        server: Some(app_core::ServerEndpoint {
            host: "home.example".into(),
            port: 7443,
            offered: Some("ab".repeat(32)),
            ..app_core::ServerEndpoint::default()
        }),
        rejected: vec![app_core::OfflineRejection {
            request_id: serde_json::from_value(serde_json::json!(
                "00000000-0000-0000-0000-000000000078"
            ))
            .unwrap(),
            seed: 78,
            origin: Origin::Gui,
            command: Command::SyncNow { account: None },
            code: "ERR004".into(),
            error: "ERR004: account x not found".into(),
            at_ms: support::NOW,
        }],
        ..app_core::LinkState::default()
    });
    state
}

#[test]
fn every_registry_command_is_reachable_from_the_palette() {
    let state = with_server(with_thread_draft(rich_state()));
    let roots: Vec<Target> = palette::root_rows(&state)
        .into_iter()
        .map(|r| r.target)
        .collect();
    for &name in CommandName::ALL {
        if !palette::offered(name) {
            assert!(
                matches!(palette::flow(name, &state), Flow::Hidden),
                "{name:?}"
            );
            continue;
        }
        if (name.spec().available)(&state) {
            assert!(
                roots.contains(&Target::Command(name)),
                "{name:?} is not listed"
            );
        }
        let text = match name {
            CommandName::SetSetting | CommandName::SetSyncWindow => "300",
            CommandName::ConnectServer => "home.example:7443",
            _ => "plans",
        };
        match walk(&state, palette::flow(name, &state), text) {
            Flow::Run(cmd) => {
                let expected = match name {
                    // Drafts are edited in the composer.
                    CommandName::UpdateDraft => CommandName::OpenComposer,
                    name => name,
                };
                assert_eq!(cmd.command_name(), expected, "{name:?} built {cmd:?}");
            }
            Flow::Wizard => assert_eq!(name, CommandName::AddAccount),
            Flow::Password(_) => assert_eq!(name, CommandName::SetPassword),
            Flow::DeviceLogin(_) => assert_eq!(name, CommandName::SetDeviceCredentials),
            other => panic!("{name:?} ended in {other:?}"),
        }
    }
}

#[test]
fn arguments_come_from_the_view_before_any_picker() {
    let state = rich_state();
    let thread = state.view.thread.unwrap();
    let Flow::Run(cmd) = palette::flow(CommandName::ArchiveThreads, &state) else {
        panic!("asked although a thread is open");
    };
    assert_eq!(
        cmd,
        Command::ArchiveThreads {
            ids: vec![thread],
            messages: Vec::new()
        }
    );
    let Flow::Ask(step) = palette::flow(CommandName::MoveThreads, &state) else {
        panic!("move needs a target mailbox");
    };
    let account = state.threads[&thread].account;
    assert_eq!(step.kind, AskKind::Mailboxes(Some(account)));
    let Flow::Ask(confirm) = walk_one(&state, CommandName::RemoveAccount) else {
        panic!("removal must be confirmed");
    };
    assert!(matches!(confirm.kind, AskKind::Confirm(_)));
    assert!(matches!(
        confirm.answer(&state, Choice::Text(String::new())),
        Flow::Hidden
    ));
}

fn walk_one(state: &AppState, name: CommandName) -> Flow {
    let Flow::Ask(step) = palette::flow(name, state) else {
        panic!("{name:?} asks nothing");
    };
    let rows = palette::ask_rows(state, &step.kind, "");
    let Some(Target::Choice(choice)) = rows.first().map(|r| r.target.clone()) else {
        panic!("no choices");
    };
    step.answer(state, choice)
}

#[test]
fn fuzzy_filtering_ranks_the_best_match_first() {
    let state = rich_state();
    let mut matcher = nucleo_matcher::Matcher::new(nucleo_matcher::Config::DEFAULT);
    let rows = palette::filter(palette::root_rows(&state), "arch", &mut matcher);
    assert_eq!(rows[0].target, Target::Command(CommandName::ArchiveThreads));
    let rows = palette::filter(palette::root_rows(&state), "go sent", &mut matcher);
    let sent = state
        .mailboxes
        .values()
        .find(|m| m.role == Some(MailboxRole::Sent))
        .unwrap()
        .id;
    assert_eq!(rows[0].target, Target::Mailbox(sent));
    assert!(palette::filter(palette::root_rows(&state), "zzqqxx", &mut matcher).is_empty());
    // "Send" matches "compose" only through its category: the command titled Compose wins.
    let rows = palette::filter(palette::root_rows(&state), "compose", &mut matcher);
    assert_eq!(rows[0].target, Target::Command(CommandName::CreateDraft));
}

#[test]
fn choosing_runs_the_command_then_closes_and_a_second_step_waits() {
    let state = rich_state();
    let mut p = Palette::default();
    p.set_query("archive");
    let rows = p.rows(&state);
    let chosen = p.choose(&state, rows[0].target.clone());
    assert_eq!(
        chosen.commands,
        [
            Command::ArchiveThreads {
                ids: vec![state.view.thread.unwrap()],
                messages: Vec::new()
            },
            Command::ClosePalette {}
        ]
    );
    assert_eq!(p.query(), "");
    let chosen = p.choose(&state, Target::Command(CommandName::MoveThreads));
    assert!(chosen.commands.is_empty(), "asks for the mailbox first");
    assert_eq!(p.step().unwrap().prompt, "Move to…");
    assert!(p.back(), "Escape leaves the second step");
    assert!(!p.back(), "at the top level Escape closes the palette");
    let chosen = p.choose(&state, Target::Command(CommandName::AddAccount));
    assert!(chosen.wizard);
    assert_eq!(chosen.commands, [Command::ClosePalette {}]);
}

#[test]
fn typed_text_offers_a_search_and_the_cursor_stays_in_range() {
    let state = rich_state();
    let mut p = Palette::default();
    p.set_query("from:carol");
    let rows = p.rows(&state);
    assert_eq!(
        rows.last().unwrap().target,
        Target::Search("from:carol".into())
    );
    p.move_by(50, rows.len());
    assert_eq!(p.selected(), rows.len() - 1);
    p.move_by(-100, rows.len());
    assert_eq!(p.selected(), 0);
}

#[test]
fn commands_used_lately_come_first_and_show_their_help() {
    let state = rich_state();
    let mut palette = palette::Palette::default();
    let first = palette.rows(&state);
    let position = |rows: &[palette::Row], name: CommandName| {
        rows.iter()
            .position(|r| r.target == Target::Command(name))
            .unwrap()
    };
    let before = position(&first, CommandName::GetSettings);
    assert!(before > 0);
    palette.choose(&state, Target::Command(CommandName::GetSettings));
    let rows = palette.rows(&state);
    assert_eq!(position(&rows, CommandName::GetSettings), 0, "used: first");
    // A typed query that names a command exactly still finds that command first.
    palette.set_query("archive");
    let rows = palette.rows(&state);
    assert_eq!(rows[0].target, Target::Command(CommandName::ArchiveThreads));
    let help = palette::Palette::help(&rows, 0).unwrap();
    assert!(help.starts_with("Archive"), "{help}");
    assert!(!help.contains(". "), "one sentence: {help}");
}

#[test]
fn an_empty_query_groups_the_rows_under_captions() {
    let state = rich_state();
    let mut palette = palette::Palette::default();
    let rows = palette.rows(&state);
    let sections = palette.sections(&rows);
    let titles: Vec<&str> = sections.iter().map(|s| s.title).collect();
    assert_eq!(titles.first(), Some(&"Mail"));
    assert!(
        titles.contains(&"Mailboxes") && titles.contains(&"Threads"),
        "{titles:?}"
    );
    // The sections cover every row once, in order.
    assert_eq!(sections.first().map(|s| s.start), Some(0));
    assert_eq!(sections.last().map(|s| s.end), Some(rows.len()));
    for pair in sections.windows(2) {
        assert_eq!(pair[0].end, pair[1].start);
        assert_ne!(pair[0].title, pair[1].title);
    }
    // A command used before heads a *Recent* section.
    palette.choose(&state, Target::Command(CommandName::GetSettings));
    let rows = palette.rows(&state);
    let sections = palette.sections(&rows);
    assert_eq!(sections[0].title, "Recent");
    assert_eq!((sections[0].start, sections[0].end), (0, 1));
    // With a query the rows are one ranked list.
    palette.set_query("arch");
    let rows = palette.rows(&state);
    assert!(palette.sections(&rows).is_empty());
}

/// Answers `flow`'s steps with the option titled `title`, one title per step.
fn choose(state: &AppState, mut flow: Flow, titles: &[&str]) -> Flow {
    for title in titles {
        let Flow::Ask(step) = &flow else {
            panic!("no step for {title}: {flow:?}");
        };
        let rows = palette::ask_rows(state, &step.kind, "");
        let Some(Target::Choice(choice)) = rows
            .iter()
            .find(|r| r.title == *title)
            .map(|r| r.target.clone())
        else {
            let titles: Vec<&str> = rows.iter().map(|r| r.title.as_str()).collect();
            panic!("{title} not in {titles:?}");
        };
        flow = step.answer(state, choice);
    }
    flow
}

/// PAR-3: a theme is the mode, then a built-in theme of that mode, picked from lists.
#[test]
fn themes_are_picked_by_mode_then_name() {
    use app_core::ThemeMode;
    let state = rich_state();
    let run = |titles: &[&str]| match choose(
        &state,
        palette::flow(CommandName::SetTheme, &state),
        titles,
    ) {
        Flow::Run(cmd) => cmd,
        other => panic!("{titles:?} ended in {other:?}"),
    };
    assert_eq!(
        run(&["System"]),
        Command::SetTheme {
            mode: Some(ThemeMode::System),
            light: None,
            dark: None
        }
    );
    assert_eq!(
        run(&["Dark", "Dail Dark (high contrast)"]),
        Command::SetTheme {
            mode: Some(ThemeMode::Dark),
            light: None,
            dark: Some("dail-dark-hc".into())
        }
    );
    assert_eq!(
        run(&["Light", "Dail Light"]),
        Command::SetTheme {
            mode: Some(ThemeMode::Light),
            light: Some("dail-light".into()),
            dark: None
        }
    );
}

/// PAR-3: the account's addresses, the key presets, the update intervals and the offline
/// windows are lists; the current one says so.
#[test]
fn closed_sets_are_lists_with_the_current_value_marked() {
    let state = rich_state();
    let run = |name, titles: &[&str]| match choose(&state, palette::flow(name, &state), titles) {
        Flow::Run(cmd) => cmd,
        other => panic!("{name:?} {titles:?} ended in {other:?}"),
    };
    let account = *state.accounts.keys().next().unwrap();
    let own = state.accounts[&account].email.clone();
    assert_eq!(
        run(
            CommandName::RemoveIdentity,
            &[own.as_str(), "sales@example.org"]
        ),
        Command::RemoveIdentity {
            account,
            email: "sales@example.org".into()
        }
    );
    let mailbox = state.view.mailbox.unwrap();
    assert_eq!(
        run(CommandName::SetMailboxIdentity, &[own.as_str()]),
        Command::SetMailboxIdentity {
            mailbox,
            email: None
        }
    );
    assert_eq!(
        run(CommandName::SetMailboxIdentity, &["sales@example.org"]),
        Command::SetMailboxIdentity {
            mailbox,
            email: Some("sales@example.org".into())
        }
    );
    // PAR-6: the address the folder sends from is marked, its own by default.
    let marked = |state: &AppState| {
        let Flow::Ask(step) = palette::mailbox_identity(state, mailbox) else {
            panic!("asks for an address");
        };
        palette::ask_rows(state, &step.kind, "")
            .into_iter()
            .filter(|row| row.detail.ends_with("current"))
            .map(|row| row.title)
            .collect::<Vec<_>>()
    };
    assert_eq!(marked(&state), std::slice::from_ref(&own));
    let mut moved = state.clone();
    moved.mailboxes[&mailbox].identity = Some("Sales@example.org".into());
    assert_eq!(marked(&moved), ["sales@example.org"]);
    // The palette's two questions keep the name the address has (`rich_state`'s *Sales*).
    let Flow::Ask(step) = palette::flow(CommandName::SetIdentity, &state) else {
        panic!("asks for the account");
    };
    let Flow::Ask(step) = step.answer(&state, Choice::Account(account)) else {
        panic!("asks for the address");
    };
    let Flow::Ask(step) = step.answer(&state, Choice::Text("sales@example.org".into())) else {
        panic!("asks for the signature");
    };
    assert!(matches!(
        step.answer(&state, Choice::Text("Bye".into())),
        Flow::Run(Command::SetIdentity { name: Some(name), .. }) if name == "Sales"
    ));
    let draft = state.view.composer.unwrap();
    assert_eq!(
        run(CommandName::SetDraftFrom, &["sales@example.org"]),
        Command::SetDraftFrom {
            id: draft,
            email: "sales@example.org".into()
        }
    );
    assert_eq!(
        run(CommandName::SetKeyPreset, &["Vim"]),
        Command::SetKeyPreset {
            preset: app_core::KeyPreset::Vim
        }
    );
    assert_eq!(
        run(CommandName::SetUpdatePolicy, &["Weekly"]),
        Command::SetUpdatePolicy {
            checks: Some(app_core::UpdateChecks::On),
            interval_hours: Some(168)
        }
    );
    assert_eq!(
        run(CommandName::SetUpdatePolicy, &["Off"]),
        Command::SetUpdatePolicy {
            checks: Some(app_core::UpdateChecks::Off),
            interval_hours: None
        }
    );
    for (title, window) in [
        ("Default (500)", None),
        ("1000 messages", Some(1000)),
        ("All messages", Some(0)),
    ] {
        assert_eq!(
            run(CommandName::SetSyncWindow, &[title]),
            Command::SetSyncWindow { mailbox, window }
        );
    }
    // The current value is marked: Gmail's keys and the default window.
    for (name, title) in [
        (CommandName::SetKeyPreset, "Gmail"),
        (CommandName::SetSyncWindow, "Default (500)"),
    ] {
        let Flow::Ask(step) = palette::flow(name, &state) else {
            panic!("{name:?} asks nothing");
        };
        let rows = palette::ask_rows(&state, &step.kind, "");
        let row = rows.iter().find(|r| r.title == title).unwrap();
        assert_eq!(row.detail, "current", "{name:?}");
        assert!(
            rows.iter().filter(|r| r.detail == "current").count() == 1,
            "{name:?}"
        );
    }
}

/// PAR-3: free text only where the answer is open (a name, an address, a query, a number of a
/// setting). A new text step fails here until it is listed with its reason or made a list.
#[test]
fn text_is_asked_only_for_open_answers() {
    let state = with_server(with_thread_draft(rich_state()));
    let mut texts = Vec::new();
    for &name in CommandName::ALL {
        let mut flow = palette::flow(name, &state);
        for _ in 0..5 {
            let Flow::Ask(step) = &flow else { break };
            let choice = match &step.kind {
                AskKind::Text(_) => {
                    texts.push(name);
                    Choice::Text("plans".into())
                }
                kind => match palette::ask_rows(&state, kind, "")
                    .first()
                    .map(|r| r.target.clone())
                {
                    Some(Target::Choice(choice)) => choice,
                    _ => break,
                },
            };
            flow = step.answer(&state, choice);
        }
    }
    texts.dedup();
    use CommandName as N;
    let open = [
        // A number of a setting without fixed values (below: those with them are lists).
        N::SetSetting,
        // The key sequence; the command is a list.
        N::SetKeybinding,
        // An address not known yet.
        N::DiscoverServers,
        // A display name.
        N::UpdateAccount,
        // A new sending address and its signature.
        N::SetIdentity,
        // A folder name.
        N::CreateFolder,
        N::RenameFolder,
        // A rule's text to look for and its name (PAR-7 makes it a form).
        N::SaveRule,
        // A sender's address or domain.
        N::HideImagesFrom,
        // A path on the desktop (PAR-4: the phone's pickers).
        N::SaveAttachments,
        N::AttachFile,
        // Queries.
        N::Search,
        N::ListContacts,
        N::SetSearch,
        // A device name.
        N::StartPairing,
        // A host and port.
        N::ConnectServer,
        // The pairing code the server shows.
        N::TrustServer,
    ];
    assert_eq!(texts, open);
    for &key in SettingKey::ALL {
        let Flow::Ask(step) = palette::set_setting(&state, key) else {
            panic!("{key:?} asks nothing");
        };
        let typed = matches!(step.kind, AskKind::Text(_));
        assert_eq!(
            typed,
            palette::setting_choices(key).is_empty() && key != SettingKey::Language,
            "{key:?}"
        );
    }
}

/// MISC-41: "Empty Trash" in the open Trash confirms with the number of messages first.
#[test]
fn empty_trash_confirms_with_the_count() {
    let mut state = synced_state();
    let (inbox, _) = inbox_of(&state);
    let mut trash = state.mailboxes[&inbox].clone();
    trash.id = app_core::IdGen::new(77).next_id();
    trash.path = "Trash".into();
    trash.role = Some(MailboxRole::Trash);
    trash.total = 7;
    let (id, account) = (trash.id, trash.account);
    state.mailboxes.insert(id, trash);
    state.view.mailbox = Some(id);
    assert_eq!(palette::trash_of(&state, account), Some((id, 7)));
    let Flow::Ask(step) = palette::flow(CommandName::EmptyTrash, &state) else {
        panic!("emptying must be confirmed");
    };
    assert!(step.prompt.contains('7'), "{}", step.prompt);
    assert!(matches!(step.kind, AskKind::Confirm(ref label) if label.contains('7')));
    assert!(matches!(
        step.answer(&state, Choice::Yes),
        Flow::Run(Command::EmptyTrash { account: a, confirm: true }) if a == account
    ));
    assert!(matches!(
        step.answer(&state, Choice::Text(String::new())),
        Flow::Hidden
    ));
}

/// MISC-43: "Empty Junk" in the open Junk folder confirms with the count and runs `empty_junk`.
#[test]
fn empty_junk_confirms_with_the_count() {
    let mut state = synced_state();
    let (inbox, _) = inbox_of(&state);
    let mut junk = state.mailboxes[&inbox].clone();
    junk.id = app_core::IdGen::new(78).next_id();
    junk.path = "Junk".into();
    junk.role = Some(MailboxRole::Junk);
    junk.total = 4;
    let (id, account) = (junk.id, junk.account);
    state.mailboxes.insert(id, junk);
    state.view.mailbox = Some(id);
    assert_eq!(
        palette::folder_of(&state, account, MailboxRole::Junk),
        Some((id, 4))
    );
    let Flow::Ask(step) = palette::flow(CommandName::EmptyJunk, &state) else {
        panic!("emptying must be confirmed");
    };
    assert!(
        step.prompt.contains("Junk") && step.prompt.contains('4'),
        "{}",
        step.prompt
    );
    assert!(matches!(step.kind, AskKind::Confirm(ref label) if label == "Empty Junk (4)"));
    assert!(matches!(
        step.answer(&state, Choice::Yes),
        Flow::Run(Command::EmptyJunk { account: a, confirm: true }) if a == account
    ));
}

#[test]
fn the_command_rows_are_in_the_language_of_the_session() {
    use app_core::CommandName;
    use app_front::i18n::Lang;
    let state = rich_state();
    let rows = palette::root_rows_in(&state, Lang::French);
    let sync = rows
        .iter()
        .find(|r| r.target == Target::Command(CommandName::SyncNow))
        .expect("sync_now is offered");
    assert_eq!(sync.title, "Synchroniser");
    assert_eq!(sync.detail, "Courrier");
    // No row keeps the registry's English title, and every command row names its category in French.
    let categories: Vec<&str> = [
        app_core::Category::Mail,
        app_core::Category::Navigation,
        app_core::Category::Compose,
        app_core::Category::Account,
        app_core::Category::App,
    ]
    .into_iter()
    .map(|c| app_front::i18n::text(Lang::French, app_front::i18n::category_key(c)))
    .collect();
    for row in &rows {
        if let Target::Command(name) = row.target {
            assert_eq!(row.title, app_front::i18n::title_in(Lang::French, name));
            assert!(categories.contains(&row.detail.as_str()), "{row:?}");
        }
    }
}

/// PAR-4: the path steps of `attach_file` and `save_attachments` say which files they stand
/// for, so that touch opens the system's pickers; the desktop still types a path.
#[test]
fn path_steps_name_their_files() {
    let state = rich_state();
    let draft = state.view.composer.unwrap();
    let message = palette::newest_message(&state, state.view.thread.unwrap()).unwrap();
    for (name, files) in [
        (CommandName::AttachFile, palette::Files::Attach(draft)),
        (CommandName::SaveAttachments, palette::Files::Save(message)),
    ] {
        let Flow::Ask(step) = palette::flow(name, &state) else {
            panic!("{name:?} asks nothing");
        };
        assert!(matches!(step.kind, AskKind::Text(_)), "{name:?}");
        assert_eq!(step.files, Some(files), "{name:?}");
    }
    let Flow::Ask(step) = palette::flow(CommandName::ListContacts, &state) else {
        panic!("no step");
    };
    assert_eq!(step.files, None);
}
