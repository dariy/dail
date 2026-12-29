//! The `listing` fixture: the mailboxes the store screenshots show (STORE-18). Each store language has one person with
//! two accounts, their own and a studio's, whose mail is written in that language. The words are in
//! `fixtures/listing.json`; the mail is dated today, so that the screenshots show times and not an old fixture's dates.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::fixture::{FakeAccount, FakeMailbox, Fixture, TestkitError, rfc2822};

/// What the mailboxes of one language say.
#[derive(Debug, Deserialize)]
struct Words {
    /// The person, and their two addresses.
    name: String,
    me: String,
    studio: String,
    /// Two folders of their own.
    folders: [String; 2],
    /// The mail of each account, newest first.
    inbox: [Mail; 8],
    studio_inbox: [Mail; 4],
}

#[derive(Debug, Deserialize)]
struct Mail {
    name: String,
    email: String,
    subject: String,
    /// Plain text, or HTML if it starts with a tag.
    body: String,
    /// The name of an attached file, or of the picture an HTML body shows as `cid:window`.
    file: Option<String>,
}

/// When a message came (days before today, then hours and minutes, UTC) and its flags.
type Came = (i64, i64, i64, &'static [&'static str]);

const UNREAD: &[&str] = &[];
const READ: &[&str] = &["\\Seen"];
const STARRED: &[&str] = &["\\Seen", "\\Flagged"];

const INBOX: [Came; 8] = [
    (0, 9, 32, UNREAD),
    (0, 9, 5, UNREAD),
    (0, 8, 47, UNREAD),
    (0, 8, 10, READ),
    (1, 18, 20, READ),
    (1, 17, 45, STARRED),
    (3, 11, 5, READ),
    (4, 20, 15, READ),
];
/// Between the other account's in the unified inbox.
const STUDIO_INBOX: [Came; 4] = [
    (0, 9, 21, UNREAD),
    (0, 8, 55, READ),
    (0, 8, 31, READ),
    (1, 16, 40, READ),
];

/// The shop's remote picture, a tracking pixel: dail drops it, which is what the reader's screenshot is about.
const PIXEL: &str =
    r#"<img src="https://pixel.example/open.gif?who=reader" width="1" height="1" alt="">"#;

/// The mailboxes, with mail that came on the day of `now_ms` and shortly before.
pub fn listing(now_ms: i64) -> Result<Fixture, TestkitError> {
    let languages: BTreeMap<String, Words> =
        serde_json::from_str(include_str!("../fixtures/listing.json"))?;
    let today = now_ms.div_euclid(86_400_000) * 86_400;
    let mut accounts = Vec::new();
    // English first: the demo opens a fixture's first account.
    let (english, others): (Vec<_>, Vec<_>) =
        languages.iter().partition(|(code, _)| *code == "en-US");
    for (_, words) in english.into_iter().chain(others) {
        accounts.push(account(words, &words.me, &words.inbox, &INBOX, today));
        accounts.push(account(
            words,
            &words.studio,
            &words.studio_inbox,
            &STUDIO_INBOX,
            today,
        ));
    }
    let fixture = Fixture { accounts };
    fixture.validate()?;
    Ok(fixture)
}

fn account(words: &Words, email: &str, mail: &[Mail], came: &[Came], today: i64) -> FakeAccount {
    let mut inbox = role("INBOX", "inbox");
    // UIDs ascend with the dates.
    for (n, (mail, (days, hour, minute, flags))) in mail.iter().zip(came).enumerate().rev() {
        let date = today - days * 86_400 + hour * 3_600 + minute * 60;
        let raw = message(mail, &words.name, email, n, date);
        inbox.append(flags.iter().map(|&flag| flag.to_owned()).collect(), raw);
    }
    let mut mailboxes = vec![
        inbox,
        role("Sent", "sent"),
        role("Drafts", "drafts"),
        role("Archive", "archive"),
        role("Junk", "junk"),
        role("Trash", "trash"),
    ];
    mailboxes.extend(words.folders.iter().map(FakeMailbox::new));
    FakeAccount {
        email: email.to_owned(),
        password: None,
        mailboxes,
        smtp_saves_to: None,
    }
}

fn role(path: &str, special_use: &str) -> FakeMailbox {
    FakeMailbox {
        special_use: Some(special_use.to_owned()),
        ..FakeMailbox::new(path)
    }
}

/// `mail` to `name <email>` as it came over IMAP, UTF-8 throughout.
fn message(mail: &Mail, name: &str, email: &str, n: usize, date: i64) -> String {
    let text = mail.body.replace('\n', "\r\n");
    let html = text.starts_with('<');
    let body = if html {
        format!(
            "Content-Type: text/html; charset=utf-8\r\nContent-Transfer-Encoding: 8bit\r\n\r\n{text}{PIXEL}\r\n"
        )
    } else {
        format!(
            "Content-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: 8bit\r\n\r\n{text}\r\n"
        )
    };
    let content = match &mail.file {
        Some(file) => format!(
            "Content-Type: multipart/{}; boundary=\"cut\"\r\n\r\n--cut\r\n{body}--cut\r\n{}--cut--\r\n",
            if html { "related" } else { "mixed" },
            attached(file, html),
        ),
        None => body,
    };
    format!(
        "Message-ID: <{n}.{email}>\r\nFrom: \"{}\" <{}>\r\nTo: \"{name}\" <{email}>\r\nSubject: {}\r\nDate: {}\r\n\
         MIME-Version: 1.0\r\n{content}",
        mail.name,
        mail.email,
        mail.subject,
        rfc2822(date),
    )
}

/// The part of `file`, the body's own picture (`cid:window`) or an attachment. Its 46 KB are zeros: no screenshot
/// opens it.
fn attached(file: &str, picture: bool) -> String {
    let kind = if file.ends_with(".pdf") {
        "application/pdf"
    } else {
        "image/jpeg"
    };
    let place = if picture { "inline" } else { "attachment" };
    let line = format!("{}\r\n", "A".repeat(76));
    format!(
        "Content-Type: {kind}; name=\"{file}\"\r\nContent-Disposition: {place}; filename=\"{file}\"\r\n\
         {}Content-Transfer-Encoding: base64\r\n\r\n{}",
        if picture {
            "Content-ID: <window>\r\n"
        } else {
            ""
        },
        line.repeat(826),
    )
}
