//! What a `text/calendar` part says about its event (RFC 5545), as [`Block`]s to read: the title, the time, the
//! place, the organizer and the repeat rule, as written. Only the first event is read, nothing is computed (a time
//! keeps the zone it names), and no label is added, so there is nothing to translate. The content is untrusted.

use app_core::document::{Block, Span};

/// The first event of a calendar. `None` if there is none, or it says nothing.
pub fn event_blocks(ics: &str) -> Option<Vec<Block>> {
    let event = Event::parse(ics);
    let mut lines: Vec<Vec<Span>> = Vec::new();
    let cancelled = event.status.eq_ignore_ascii_case("CANCELLED");
    if !event.summary.is_empty() {
        lines.push(vec![Span {
            text: event.summary,
            bold: true,
            strike: cancelled,
            ..Span::default()
        }]);
    }
    if cancelled {
        lines.push(vec![plain(event.status)]);
    }
    for text in [when(&event.start, &event.end), event.rule, event.location] {
        if text.contains("://") {
            lines.push(crate::plain::inline(&text));
        } else if !text.is_empty() {
            lines.push(vec![plain(text)]);
        }
    }
    let (name, address) = event.organizer;
    if !address.is_empty() {
        let mut line = Vec::new();
        if !name.is_empty() && name != address {
            line.push(plain(format!("{name} ")));
        }
        line.push(Span {
            link: crate::document::safe_link(&format!("mailto:{address}")),
            ..plain(address)
        });
        lines.push(line);
    }
    let mut spans: Vec<Span> = Vec::new();
    for line in lines {
        if !spans.is_empty() {
            spans.push(plain("\n".to_owned()));
        }
        spans.extend(line);
    }
    (!spans.is_empty()).then(|| vec![Block::Paragraph { spans }])
}

/// A time as (`2027-01-07`, `17:00`, zone); the last two may be empty.
type Time = (String, String, String);

fn when(start: &Time, end: &Time) -> String {
    let join = |parts: &[&str]| {
        let parts: Vec<&str> = parts.iter().copied().filter(|p| !p.is_empty()).collect();
        parts.join(" ")
    };
    let (date, clock, zone) = start;
    if end.0.is_empty() || start == end {
        return join(&[date, clock, zone]);
    }
    // What both ends share is said once.
    let first = join(&[date, clock, if *zone == end.2 { "" } else { zone }]);
    let last = join(&[if *date == end.0 { "" } else { &end.0 }, &end.1, &end.2]);
    format!("{first} – {last}")
}

fn plain(text: String) -> Span {
    Span {
        text,
        ..Span::default()
    }
}

#[derive(Default)]
struct Event {
    summary: String,
    status: String,
    start: Time,
    end: Time,
    rule: String,
    location: String,
    /// Name and address.
    organizer: (String, String),
}

impl Event {
    fn parse(ics: &str) -> Self {
        // A line that starts with white space continues the one before it.
        let ics = ics
            .replace("\r\n", "\n")
            .replace("\n ", "")
            .replace("\n\t", "");
        let mut event = Self::default();
        // Components inside the event (alarms) have properties of the same names.
        let mut inner = 0_usize;
        let lines = ics
            .lines()
            .skip_while(|l| !l.trim().eq_ignore_ascii_case("BEGIN:VEVENT"));
        for line in lines.skip(1) {
            let Some((name, params, value)) = property(line) else {
                continue;
            };
            match name.as_str() {
                "BEGIN" => inner += 1,
                "END" if inner == 0 => break,
                "END" => inner -= 1,
                _ if inner > 0 => {}
                "SUMMARY" => event.summary = unescape(value),
                "STATUS" => event.status = unescape(value),
                "LOCATION" => event.location = unescape(value),
                "DTSTART" => event.start = time(params, value),
                "DTEND" => event.end = time(params, value),
                "RRULE" => event.rule = unescape(value),
                "ORGANIZER" => {
                    let address = value
                        .get(..7)
                        .filter(|scheme| scheme.eq_ignore_ascii_case("mailto:"))
                        .map_or(value, |_| &value[7..]);
                    let name = param(params, "CN").unwrap_or_default();
                    event.organizer = (name.to_owned(), address.to_owned());
                }
                _ => {}
            }
        }
        event
    }
}

/// `NAME;PARAM=…:value`. A quoted parameter may hold colons.
fn property(line: &str) -> Option<(String, &str, &str)> {
    let mut quoted = false;
    let colon = line.find(|c| {
        quoted ^= c == '"';
        c == ':' && !quoted
    })?;
    let (head, value) = (&line[..colon], &line[colon + 1..]);
    let (name, params) = head.split_once(';').unwrap_or((head, ""));
    Some((name.trim().to_ascii_uppercase(), params, value.trim()))
}

fn param<'a>(params: &'a str, wanted: &str) -> Option<&'a str> {
    params
        .split(';')
        .filter_map(|p| p.split_once('='))
        .find(|(name, _)| name.eq_ignore_ascii_case(wanted))
        .map(|(_, value)| value.trim_matches('"'))
}

fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('n' | 'N') => out.push(' '),
                Some(c) => out.push(c),
                None => {}
            },
            c => out.push(c),
        }
    }
    out.trim().to_owned()
}

/// `20270107T170000` as `2027-01-07`, `17:00` and its zone; anything else as it is.
fn time(params: &str, value: &str) -> Time {
    let (stamp, utc) = match value.strip_suffix(['Z', 'z']) {
        Some(stamp) => (stamp, true),
        None => (value, false),
    };
    let (date, clock) = stamp.split_once(['T', 't']).unwrap_or((stamp, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if date.len() != 8 || !digits(date) || !(clock.is_empty() || clock.len() == 6 && digits(clock))
    {
        return (unescape(value), String::new(), String::new());
    }
    let day = format!("{}-{}-{}", &date[..4], &date[4..6], &date[6..]);
    if clock.is_empty() {
        return (day, String::new(), String::new());
    }
    let zone = if utc {
        "UTC".to_owned()
    } else {
        param(params, "TZID").map_or_else(String::new, |zone| format!("({zone})"))
    };
    (day, format!("{}:{}", &clock[..2], &clock[2..4]), zone)
}

#[cfg(test)]
mod tests {
    use crate::markdown::message_markdown;

    fn read(event: &str) -> String {
        message_markdown(
            format!("Content-Type: text/calendar\r\n\r\nBEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\n{event}END:VEVENT\r\n")
                .as_bytes(),
        )
    }

    #[test]
    fn a_cancellation_without_a_body_says_what_and_when() {
        assert_eq!(
            read(
                "ORGANIZER;CN=\"Doe: Jane\":mailto:jane@a.example\r\nSUMMARY;LANGUAGE=en-US:Canceled: 1\\, 2 \r\n  and 3\r\n\
                 DTSTART;TZID=GTB Standard Time:20270107T170000\r\nDTEND;TZID=GTB Standard Time:20270107T175000\r\n\
                 STATUS:CANCELLED\r\nBEGIN:VALARM\r\nSUMMARY:no\r\nEND:VALARM\r\nLOCATION:Room *1*\r\n"
            ),
            "**~~Canceled: 1, 2  and 3~~**  \nCANCELLED  \n2027-01-07 17:00 – 17:50 (GTB Standard Time)  \n\
             Room \\*1\\*  \nDoe: Jane <jane@a.example>\n"
                .replace("2  and", "2 and")
        );
    }

    #[test]
    fn days_and_odd_times() {
        assert_eq!(read("DTSTART;VALUE=DATE:20270107\r\n"), "2027-01-07\n");
        assert_eq!(
            read("DTSTART:20270107T230000Z\r\nDTEND:20270108T010000Z\r\n"),
            "2027-01-07 23:00 – 2027-01-08 01:00 UTC\n"
        );
        assert_eq!(read("DTSTART:soon é\r\n"), "soon é\n");
    }
}
