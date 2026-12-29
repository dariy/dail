//! The situations of the server blackout (ADR 0017, Amendment 3: S1 to S14; RES-6), end to end:
//! a dail server, its devices and the one fake mail server they share. ADR 0017 lists which test
//! covers which situation; `direct.rs` holds the return and what a single device does.

// reason: helpers outside `#[test]` fns may panic; clippy.toml only exempts `#[test]` bodies.
#![allow(clippy::unwrap_used, clippy::panic)]

use app_core::{
    AccountId, AppState, Command, Condition, Effect, LinkStatus, Origin, Rule, RuleAction, Secret,
};
use app_testkit::Fixture;

use crate::direct::{ALICE, HOUR, PASSWORD, Pair, is_back, is_direct, tick};
use crate::remote::{starred, status, thread};

/// Half of the grace period.
const HALF: i64 = app_core::link::DIRECT_GRACE_MS / 2;

impl Pair {
    /// Runs `cmd` on the dail server, as its own user does.
    async fn on_server(&self, cmd: Command) -> app_core::CommandReceipt {
        let session = self.server.session().unwrap();
        let receipt = session.submit(cmd, Origin::Cli).await.unwrap().unwrap();
        session.flush().await.unwrap();
        receipt
    }

    /// The device and the dail server each sync at the mail server.
    async fn both_sync(&self) {
        self.on_server(Command::SyncNow { account: None }).await;
        self.run(Command::SyncNow { account: None }).await;
        self.device.session.flush().await.unwrap();
    }

    fn set_credentials(account: AccountId, password: &str) -> Command {
        Command::SetDeviceCredentials {
            account,
            login: None,
            password: Secret::new(password),
            servers: None,
        }
    }

    /// Whether both mail servers' clients see the same mail.
    fn agrees(&self) {
        let subjects = |state: &AppState| {
            let mut out: Vec<_> = state
                .messages
                .values()
                .map(|m| {
                    let path = state.mailboxes[&m.mailbox].path.clone();
                    (path, m.subject.clone(), m.flags.flagged, m.flags.seen)
                })
                .collect();
            out.sort();
            out
        };
        assert_eq!(subjects(&self.state()), subjects(&self.server_state()));
    }
}

/// S3: without credentials nothing changes: cached mail, triage that waits for the dail server, and
/// not a word to the mail server.
#[tokio::test]
async fn without_credentials_the_account_is_only_offline() {
    let mut pair = Pair::new("blackout-none").await;
    let forget = Command::ForgetDeviceCredentials {
        account: pair.account,
    };
    pair.run(forget).await;
    pair.device.session.flush().await.unwrap();
    let before = pair.mail_effects();
    pair.lose().await;
    let q3 = thread(&pair.state(), "Q3 numbers");
    pair.star(q3).await;
    pair.deliver("News");
    tick(&pair.device, HOUR).await;
    let state = pair.state();
    assert!(!is_direct(&state));
    assert_eq!(state.link.as_ref().unwrap().queued.len(), 1);
    assert_eq!(pair.mail_effects(), before);
    pair.server.listen_again().await.unwrap();
    pair.until("the star is the server's", is_back).await;
    assert!(starred(&pair.server_state(), q3));
    assert_eq!(pair.mail_effects(), before);
}

/// S5: the dail server runs, but this device cannot reach it, so both sync the mailbox. The same
/// rule moves the same new mail once, each side's send leaves once, and the draft both changed
/// keeps the device's words, which were saved last.
#[tokio::test]
async fn split_brain_rules_and_sends_do_nothing_twice() {
    let mut pair = Pair::new("blackout-split").await;
    let rule = Rule {
        name: "News".into(),
        enabled: true,
        when: Condition::Subject {
            contains: "News".into(),
        },
        then: vec![
            RuleAction::Star,
            RuleAction::Move {
                to: "Archive".into(),
            },
        ],
    };
    pair.on_server(Command::SaveRule { id: None, rule }).await;
    let known = pair.draft("Known", "Before").await;
    pair.until("the rule and the draft are here", |state| {
        state.synced.settings.live_rules().next().is_some() && state.drafts.contains_key(&known)
    })
    .await;
    pair.lose().await;
    tick(&pair.device, HOUR).await;
    assert!(is_direct(&pair.state()));

    // New mail while both watch the mailbox, once with each side first.
    pair.deliver("News one");
    pair.both_sync().await;
    pair.deliver("News two");
    pair.run(Command::SyncNow { account: None }).await;
    pair.device.session.flush().await.unwrap();
    pair.both_sync().await;
    for news in ["News one", "News two"] {
        assert_eq!(pair.on_mail_server("Archive", news), 1, "{news}");
        assert_eq!(pair.on_mail_server("INBOX", news), 0, "{news}");
    }
    let failed = |state: &AppState| {
        let ops = state.outbox.len();
        ops + usize::from(state.status.sync[&pair.account].last_error.is_some())
    };
    assert_eq!(failed(&pair.state()), 0);
    assert_eq!(failed(&pair.server_state()), 0);

    // A send on each side.
    let ours = pair.draft("Ours", "From the device").await;
    pair.run(Command::SendDraft { id: ours }).await;
    let draft = Command::CreateDraft {
        account: pair.account,
        to: pair.state().drafts[&ours].to.clone(),
        cc: Vec::new(),
        bcc: Vec::new(),
        subject: "Theirs".into(),
        body: "From the server".into(),
    };
    let theirs = pair.on_server(draft).await.data["id"].clone();
    let theirs = serde_json::from_value(theirs).unwrap();
    pair.on_server(Command::SendDraft { id: theirs }).await;
    // The draft both know: the server's change first, then the device's.
    let write = |body: &str| Command::UpdateDraft {
        id: known,
        to: None,
        cc: None,
        bcc: None,
        subject: None,
        body: Some(body.into()),
    };
    pair.on_server(write("The server's words")).await;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    pair.run(write("The device's words")).await;
    tick(&pair.device, HOUR + 11_000).await;
    pair.server_tick(HOUR + 11_000).await;

    pair.server.listen_again().await.unwrap();
    pair.until("the account is the server's", is_back).await;
    pair.server_tick(2 * HOUR).await;
    assert_eq!(pair.device.backend.sent().len(), 1);
    assert_eq!(pair.server.backend().sent().len(), 1);
    for text in ["From the device", "From the server"] {
        assert_eq!(pair.on_mail_server("Sent", text), 1, "{text}");
    }
    let served = pair.server_state();
    assert_eq!(served.drafts[&known].body_text, "The device's words");
    assert!(!served.drafts.contains_key(&ours) && !served.drafts.contains_key(&theirs));
    assert!(pair.state().link.as_ref().unwrap().rejected.is_empty());
    pair.on_server(Command::SyncNow { account: None }).await;
    pair.server.session().unwrap().flush().await.unwrap();
    pair.until("both see the same mail", |state| {
        state.messages.len() == pair.server_state().messages.len()
    })
    .await;
    pair.agrees();
}

/// S6: a link that comes and goes never lasts the grace period: every `hello` starts it over.
#[tokio::test]
async fn a_flapping_link_never_goes_direct() {
    let mut pair = Pair::new("blackout-flapping").await;
    let q3 = thread(&pair.state(), "Q3 numbers");
    let before = pair.mail_effects();
    for round in 0..4 {
        pair.lose().await;
        if round == 0 {
            pair.star(q3).await;
        }
        tick(&pair.device, HALF).await;
        assert!(!is_direct(&pair.state()));
        pair.server.listen_again().await.unwrap();
        pair.until("the link is up", is_back).await;
        let state = pair.state();
        let link = state.link.as_ref().unwrap();
        assert_eq!((link.down_since_ms, link.failed_dials), (None, 0));
    }
    assert!(starred(&pair.server_state(), q3));
    assert_eq!(pair.mail_effects(), before, "all of it was the server's");
}

/// S8: *Remove from this device* while direct: the account stops at once, nothing more is asked of
/// the mail server, and what was not finished waits for the dail server.
#[tokio::test]
async fn credentials_removed_while_direct_leave_the_rest_to_the_server() {
    let mut pair = Pair::direct("blackout-removed").await;
    let q3 = thread(&pair.state(), "Q3 numbers");
    // The mail server does not answer, so the star is not done.
    pair.device.backend.set_offline(true);
    pair.star(q3).await;
    let draft = pair.draft("Notes", "Not saved yet").await;
    pair.device.session.flush().await.unwrap();
    let forget = Command::ForgetDeviceCredentials {
        account: pair.account,
    };
    pair.run(forget).await;
    pair.device.session.flush().await.unwrap();
    pair.device.backend.set_offline(false);
    let state = pair.state();
    let link = state.link.as_ref().unwrap();
    assert!(!is_direct(&state) && link.credentials.is_empty());
    let before = pair.mail_effects();
    tick(&pair.device, HOUR).await;
    tick(&pair.device, 2 * HOUR).await;
    assert!(!is_direct(&pair.state()));
    assert_eq!(pair.mail_effects(), before);
    pair.server.listen_again().await.unwrap();
    pair.until("the server has the rest", is_back).await;
    let served = pair.server_state();
    assert!(starred(&served, q3));
    assert_eq!(served.drafts[&draft].body_text, "Not saved yet");
    assert!(pair.state().link.as_ref().unwrap().rejected.is_empty());
}

/// S9: the password changed at the provider: the account asks for the new one, is not direct until
/// it is typed, and then goes on at once.
#[tokio::test]
async fn a_changed_password_waits_for_the_new_one() {
    let mut pair = Pair::direct("blackout-password").await;
    let change = |password: &str| {
        let password = Some(password.to_owned());
        pair.device
            .backend
            .edit_server(|mail| mail.accounts[0].password = password);
    };
    change("new-pw");
    pair.run(Command::SyncNow { account: None }).await;
    pair.until("the login is refused", |state| !is_direct(state))
        .await;
    let q3 = thread(&pair.state(), "Q3 numbers");
    pair.star(q3).await;
    // The old one again: refused, and nothing changes.
    let kept = |state: &AppState| state.link.as_ref().unwrap().credentials[&pair.account].clone();
    pair.run(Pair::set_credentials(pair.account, PASSWORD))
        .await;
    pair.until("the old password is refused", |state| kept(state).refused)
        .await;
    tick(&pair.device, HOUR).await;
    assert!(!is_direct(&pair.state()) && kept(&pair.state()).stale);
    // The new one.
    pair.run(Pair::set_credentials(pair.account, "new-pw"))
        .await;
    pair.until("the new password is kept", |state| {
        !kept(state).stale && kept(state).testing.is_none()
    })
    .await;
    tick(&pair.device, HOUR).await;
    assert!(is_direct(&pair.state()));
    assert!(pair.state().outbox.is_empty(), "the star was made here");
    // The dail server needs it too, to sync the account.
    pair.on_server(Command::SetPassword {
        id: pair.account,
        password: Secret::new("new-pw"),
    })
    .await;
    pair.server.listen_again().await.unwrap();
    pair.until("the account is the server's", is_back).await;
    assert!(starred(&pair.state(), q3));
}

/// S10: the servers of the account changed at the dail server meanwhile. The device cannot know and
/// works with the ones the user confirmed; once it knows, the next blackout waits for the user.
#[tokio::test]
async fn servers_that_changed_meanwhile_are_confirmed_before_the_next_time() {
    let mut pair = Pair::direct("blackout-servers").await;
    let update = Command::UpdateAccount {
        id: pair.account,
        display_name: None,
        imap: None,
        smtp: Some(app_core::Endpoint::parse("smtp.elsewhere.example:465").unwrap()),
        login: None,
    };
    pair.on_server(update).await;
    let sent = pair.draft("Out", "By the known server").await;
    pair.run(Command::SendDraft { id: sent }).await;
    tick(&pair.device, HOUR + 11_000).await;
    let executed = pair.device.backend.executed();
    let hosts: Vec<_> = executed
        .iter()
        .filter_map(|effect| match effect {
            Effect::SmtpSend { smtp, .. } => Some(smtp.server.host.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(hosts, ["smtp.hostinger.com"]);
    pair.server.listen_again().await.unwrap();
    pair.until("the account is the server's", is_back).await;
    assert_eq!(
        pair.state().accounts[&pair.account].smtp.host,
        "smtp.elsewhere.example"
    );
    pair.lose().await;
    tick(&pair.device, HOUR).await;
    assert!(
        !is_direct(&pair.state()),
        "not for servers nobody confirmed"
    );
    pair.run(Pair::set_credentials(pair.account, PASSWORD))
        .await;
    pair.until("they are confirmed", |state| {
        let account = &state.accounts[&pair.account];
        state.link.as_ref().unwrap().credentials[&pair.account].usable(account)
    })
    .await;
    tick(&pair.device, HOUR).await;
    assert!(is_direct(&pair.state()));
}

/// S11: the account was removed at the dail server while the device worked on it. At the next
/// `hello` the device drops it with its credentials.
#[tokio::test]
async fn an_account_removed_meanwhile_goes_with_its_credentials() {
    let mut pair = Pair::direct("blackout-account").await;
    let entry = pair.state().link.as_ref().unwrap().credentials[&pair.account]
        .secret
        .clone();
    pair.star(thread(&pair.state(), "Q3 numbers")).await;
    pair.on_server(Command::RemoveAccount {
        id: pair.account,
        confirm: true,
    })
    .await;
    pair.server.listen_again().await.unwrap();
    pair.until("the account is gone", |state| {
        state.accounts.is_empty() && is_back(state)
    })
    .await;
    pair.device.session.flush().await.unwrap();
    let state = pair.state();
    assert!(state.link.as_ref().unwrap().credentials.is_empty());
    assert!(state.messages.is_empty() && state.outbox.is_empty());
    assert!(!pair.device.backend.has_secret(&entry));
    let before = pair.mail_effects();
    tick(&pair.device, HOUR).await;
    assert_eq!(pair.mail_effects(), before);
}

/// S12: the device was revoked while it was direct. Once it reaches the server again it wipes
/// itself; until then it goes on, which is why a lost device needs new passwords.
#[tokio::test]
async fn a_device_revoked_while_direct_wipes_itself_when_it_learns_it() {
    let mut pair = Pair::direct("blackout-revoked").await;
    let entry = pair.state().link.as_ref().unwrap().credentials[&pair.account]
        .secret
        .clone();
    let id = pair.state().link.as_ref().unwrap().device.unwrap();
    pair.on_server(Command::RevokeDevice { id, confirm: true })
        .await;
    pair.deliver("News");
    pair.run(Command::SyncNow { account: None }).await;
    pair.device.session.flush().await.unwrap();
    thread(&pair.state(), "News");
    pair.server.listen_again().await.unwrap();
    pair.until("it knows", |state| state.status.revoked_by.is_some())
        .await;
    pair.device.session.flush().await.unwrap();
    let state = pair.state();
    assert!(state.link.is_none() && state.accounts.is_empty() && state.messages.is_empty());
    assert!(!pair.device.backend.has_secret(&entry));
}

/// S13: two devices are direct at once: two clients of one mailbox. What each does reaches the
/// other through the mail server, and both return.
#[tokio::test]
async fn two_devices_direct_at_once_meet_at_the_mail_server() {
    let mut pair = Pair::new("blackout-two").await;
    let second = pair.second_device().await;
    pair.lose().await;
    crate::remote::until(&second.session, "two dials failed", |state| {
        state.link.as_ref().unwrap().failed_dials == 2
    })
    .await;
    tick(&pair.device, HOUR).await;
    tick(&second, HOUR).await;
    assert!(is_direct(&pair.state()) && is_direct(&second.session.state()));
    let q3 = thread(&pair.state(), "Q3 numbers");
    let lunch = thread(&second.session.state(), "Lunch?");
    pair.star(q3).await;
    let conn = second.session.connection();
    let run = async |cmd: Command| conn.submit(cmd, Origin::Gui).await.unwrap().unwrap();
    run(Command::Star {
        ids: vec![lunch],
        messages: Vec::new(),
    })
    .await;
    pair.deliver("News");
    for _ in 0..2 {
        pair.device.session.flush().await.unwrap();
        second.session.flush().await.unwrap();
        run(Command::SyncNow { account: None }).await;
        pair.run(Command::SyncNow { account: None }).await;
    }
    pair.device.session.flush().await.unwrap();
    second.session.flush().await.unwrap();
    for state in [pair.state(), second.session.state()] {
        assert!(starred(&state, q3) && starred(&state, lunch));
        thread(&state, "News");
    }
    pair.server.listen_again().await.unwrap();
    pair.until("the first is back", is_back).await;
    crate::remote::until(&second.session, "the second is back", is_back).await;
    let served = pair.server_state();
    assert!(starred(&served, q3) && starred(&served, lunch));
    for state in [pair.state(), second.session.state()] {
        assert_eq!(thread(&state, "News"), thread(&served, "News"));
        assert!(state.link.as_ref().unwrap().rejected.is_empty());
    }
}

/// S7 with two accounts: both are direct and return at once, each by its own steps, and neither
/// gets the other's work.
#[tokio::test]
async fn two_direct_accounts_return_at_once() {
    const OTHER: &str = "work@example.com";
    let mut fixture = Fixture::builtin("basic").unwrap();
    fixture.accounts[0].password = Some(PASSWORD.to_owned());
    let mut other = fixture.accounts[0].clone();
    OTHER.clone_into(&mut other.email);
    for message in &mut other.mailboxes[0].messages {
        message.raw = message
            .raw
            .replace("@example.org>\r\nFrom", "@work.example>\r\nFrom")
            .replace("Subject: ", "Subject: Work ");
    }
    fixture.accounts.push(other);
    let mut pair = Pair::over("blackout-accounts", fixture).await;
    pair.on_server(Command::AddAccount {
        preset: app_core::ProviderPreset::Hostinger,
        email: OTHER.into(),
        display_name: None,
        password: Some(Secret::new(PASSWORD)),
        imap: None,
        smtp: None,
        login: None,
    })
    .await;
    pair.on_server(Command::SyncNow { account: None }).await;
    pair.until("both accounts are here", |state| {
        state.accounts.len() == 2 && state.threads.len() == 4
    })
    .await;
    let state = pair.state();
    let work = *state
        .accounts
        .keys()
        .find(|id| **id != pair.account)
        .unwrap();
    pair.run(Pair::set_credentials(work, PASSWORD)).await;
    pair.until("its credentials are kept", |state| {
        let kept = &state.link.as_ref().unwrap().credentials;
        kept.get(&work).is_some_and(|c| c.kept())
    })
    .await;
    pair.lose().await;
    tick(&pair.device, HOUR).await;
    assert_eq!(pair.state().link.as_ref().unwrap().direct.len(), 2);

    // Work on both, in one command too, and a draft of each.
    let (q3, work_q3) = (
        thread(&state, "Q3 numbers"),
        thread(&state, "Work Q3 numbers"),
    );
    pair.run(Command::Star {
        ids: vec![q3, work_q3],
        messages: Vec::new(),
    })
    .await;
    let mut drafts = Vec::new();
    for account in [pair.account, work] {
        let made = pair
            .run(Command::CreateDraft {
                account,
                to: Vec::new(),
                cc: Vec::new(),
                bcc: Vec::new(),
                subject: "Of its own".into(),
                body: format!("{account}"),
            })
            .await;
        let id: app_core::DraftId = serde_json::from_value(made.data["id"].clone()).unwrap();
        drafts.push((account, id));
    }
    pair.server.restart().await.unwrap();
    pair.until("both are the server's", is_back).await;
    let served = pair.server_state();
    let state = pair.state();
    assert!(state.link.as_ref().unwrap().rejected.is_empty());
    for id in [q3, work_q3] {
        assert!(starred(&served, id) && starred(&state, id));
    }
    assert_eq!(served.drafts.len(), 2);
    for (account, id) in drafts {
        let draft = &served.drafts[&id];
        assert_eq!(draft.account, account);
        assert_eq!(draft.body_text, format!("{account}"));
    }
    assert_eq!(status(&pair.device.session), Some(LinkStatus::Online));
    // Each account's mail server has its own star only.
    let mail = pair.device.backend.server();
    for email in [ALICE, OTHER] {
        let inbox = mail.mailbox(email, "INBOX").unwrap();
        let stars = inbox
            .messages
            .iter()
            .filter(|m| m.flags.iter().any(|f| f == "\\Flagged"));
        assert_eq!(stars.count(), 1, "{email}");
    }
}
