//! A message body as Markdown (MISC-58): the readable, standard form of an email, with no HTML or CSS in it.
//!
//! [`message_markdown`] takes a raw message, [`document_markdown`] a [`Document`]. The output is CommonMark plus
//! GitHub's tables and `~~strike~~`:
//!
//! - The sender's text is always escaped: it can't add markup, raw HTML, an image or a link of its own.
//! - Links are references (`[text][1]`) and their targets are listed at the end (`[1]: <https://…>`), so long
//!   tracking URLs stay out of the text and every real target can be read. Only `http`, `https` and `mailto`.
//! - Images are only named by their alt text. No `![…](…)` is ever written, so a viewer has nothing to load.
//! - Invisible and direction-changing characters, which can disguise text, are removed.

use app_core::document::{Block, Cell, Document, FoldKind, Span};

/// A bare URL longer than this is shown as a reference named by its host.
const MAX_BARE_URL: usize = 80;
/// A table with a cell longer than this is written as paragraphs.
const MAX_CELL: usize = 200;

/// The body of a raw message as Markdown, from its HTML part if it has one with content, else its plain text.
/// Empty if the message has no text. Never fails.
pub fn message_markdown(raw: &[u8]) -> String {
    crate::mime::readable_document(raw)
        .map(|document| document_markdown(&document))
        .unwrap_or_default()
}

/// `document` as Markdown, ending in a line break unless it is empty.
pub fn document_markdown(document: &Document) -> String {
    let mut links = Links::default();
    let mut out = blocks(&document.blocks, &mut links);
    if out.is_empty() {
        return out;
    }
    out.push('\n');
    if !links.0.is_empty() {
        out.push('\n');
        for (i, url) in links.0.iter().enumerate() {
            out.push_str(&format!("[{}]: <{url}>\n", i + 1));
        }
    }
    out
}

/// The targets of the reference links, in order of appearance.
#[derive(Default)]
struct Links(Vec<String>);

impl Links {
    fn number(&mut self, url: String) -> usize {
        match self.0.iter().position(|u| *u == url) {
            Some(at) => at + 1,
            None => {
                self.0.push(url);
                self.0.len()
            }
        }
    }
}

fn blocks(blocks: &[Block], links: &mut Links) -> String {
    let parts: Vec<String> = blocks
        // A row of icons or banners, one block each, takes one line.
        .chunk_by(|a, b| is_picture(a) && is_picture(b))
        .map(|run| {
            let texts: Vec<String> = run.iter().map(|b| block(b, links)).collect();
            texts.join(SEPARATOR)
        })
        .filter(|s| !s.is_empty())
        .collect();
    parts.join("\n\n")
}

/// Between things the sender put side by side.
const SEPARATOR: &str = " · ";

/// A paragraph of nothing but linked images.
fn is_picture(block: &Block) -> bool {
    match block {
        Block::Paragraph { spans } => {
            spans
                .iter()
                .all(|s| s.text.trim().is_empty() || (s.link.is_some() && picture(s).is_some()))
                && spans.iter().any(|s| picture(s).is_some())
        }
        _ => false,
    }
}

/// The name of the image a span stands for (`[alt]` in italics, as `app_io::document` writes it).
fn picture(span: &Span) -> Option<&str> {
    let text = span.text.trim();
    (span.italic || span.image.is_some())
        .then(|| text.strip_prefix('[')?.strip_suffix(']'))
        .flatten()
}

fn block(block: &Block, links: &mut Links) -> String {
    match block {
        Block::Paragraph { spans } => paragraph(&inline(spans, links)),
        Block::Heading { level, spans } => {
            // A heading is bold as it is.
            let plain: Vec<Span> = spans
                .iter()
                .map(|s| Span {
                    bold: false,
                    ..s.clone()
                })
                .collect();
            let text = one_line(&inline(&plain, links));
            if text.is_empty() {
                return text;
            }
            format!("{} {text}", "#".repeat(usize::from((*level).clamp(1, 6))))
        }
        Block::List {
            ordered,
            start,
            items,
        } => list(*ordered, *start, items, links),
        Block::Quote { blocks: inner } => prefixed(&blocks(inner, links), "> ", "> "),
        Block::Fold {
            kind,
            blocks: inner,
        } => {
            let inner = blocks(inner, links);
            match kind {
                FoldKind::Quote => prefixed(&inner, "> ", "> "),
                FoldKind::Signature => inner,
            }
        }
        Block::Preformatted { text } => fenced(text),
        Block::Table { rows } => table(rows, links),
        Block::Rule => "---".to_owned(),
    }
}

/// The lines of a paragraph, joined with hard line breaks, each kept from starting a block.
fn paragraph(text: &str) -> String {
    text.lines()
        .map(one_line)
        .filter(|line| !line.is_empty())
        .map(|line| escape_line_start(&line))
        .collect::<Vec<_>>()
        .join("  \n")
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn list(ordered: bool, start: u32, items: &[Vec<Block>], links: &mut Links) -> String {
    let mut loose = false;
    let mut out = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let text = blocks(item, links);
        if text.is_empty() {
            continue;
        }
        loose |= item
            .iter()
            .filter(|b| !matches!(b, Block::List { .. }))
            .count()
            > 1;
        let marker = if ordered {
            // CommonMark allows nine digits.
            let n = usize::try_from(start).unwrap_or(1).saturating_add(i);
            format!("{}. ", n.min(999_999_999))
        } else {
            "- ".to_owned()
        };
        out.push(prefixed(&text, &marker, &" ".repeat(marker.len())));
    }
    out.join(if loose { "\n\n" } else { "\n" })
}

/// `text` with `first` before its first line and `rest` before the others.
fn prefixed(text: &str, first: &str, rest: &str) -> String {
    let mut out = String::new();
    for (i, line) in text.lines().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let prefix = if i == 0 { first } else { rest };
        // No trailing spaces on blank lines.
        out.push_str(if line.is_empty() {
            prefix.trim_end()
        } else {
            prefix
        });
        out.push_str(line);
    }
    out
}

/// A code block whose fence is longer than any run of backticks in it.
fn fenced(text: &str) -> String {
    let text = clean(text);
    let longest = text
        .split(|c| c != '`')
        .map(str::len)
        .max()
        .unwrap_or_default();
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}\n{}\n{fence}", text.trim_end())
}

fn table(rows: &[Vec<Cell>], links: &mut Links) -> String {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    if columns == 0 {
        return String::new();
    }
    // Markdown can't wrap a cell: long text, and a lone row, read better outside a table.
    let long = |cell: &Cell| {
        cell.spans
            .iter()
            .map(|s| s.text.chars().count())
            .sum::<usize>()
            > MAX_CELL
    };
    if rows.len() == 1 || rows.iter().flatten().any(long) {
        let lines: Vec<String> = rows
            .iter()
            .map(|cells| {
                let separator = if cells.iter().any(long) {
                    "\n\n"
                } else {
                    SEPARATOR
                };
                let cells: Vec<String> = cells
                    .iter()
                    .map(|cell| paragraph(&inline(&cell.spans, links)))
                    .filter(|text| !text.is_empty())
                    .collect();
                cells
                    .join(separator)
                    .replace(&format!(":{SEPARATOR}"), ": ")
            })
            .filter(|line| !line.is_empty())
            .collect();
        return lines.join("\n\n");
    }
    let line = |cells: Vec<String>| format!("| {} |", cells.join(" | "));
    let mut row = |cells: &[Cell]| {
        let mut out: Vec<String> = cells
            .iter()
            .map(|cell| one_line(&inline(&cell.spans, links)).replace('|', "\\|"))
            .collect();
        out.resize(columns, String::new());
        line(out)
    };
    // Markdown tables always have a header row: an empty one if the sender marked none.
    let (header, body) = match rows.split_first() {
        Some((first, rest)) if first.iter().any(|c| c.header) && !rest.is_empty() => {
            (row(first), rest)
        }
        _ => (row(&[]), rows),
    };
    let mut out = vec![header, line(vec!["---".to_owned(); columns])];
    out.extend(body.iter().map(|cells| row(cells)));
    out.join("\n")
}

// --- Inline --------------------------------------------------------------------------------

/// Spans as inline Markdown: links outermost, then bold, strike-through, italic and code.
fn inline(spans: &[Span], links: &mut Links) -> String {
    let mut out = String::new();
    for run in spans.chunk_by(|a, b| a.link == b.link) {
        let Some(url) = run[0].link.as_deref().and_then(safe_url) else {
            out.push_str(&styled(run, 0));
            continue;
        };
        let text: String = run.iter().map(|s| clean(&s.text)).collect();
        let shown = text.trim();
        let address = url.strip_prefix("mailto:");
        if shown.is_empty() || run[0].link.as_deref() == Some(shown) || address == Some(shown) {
            // A bare URL or address, or one whose text its note replaced (`Document::number_links`).
            pad(&mut out, &text, true);
            if url.len() <= MAX_BARE_URL {
                out.push_str(&format!("<{}>", address.unwrap_or(&url)));
            } else {
                let host = escape(host(&url));
                out.push_str(&format!("[{host}][{}]", links.number(url)));
            }
            pad(&mut out, &text, false);
            continue;
        }
        let number = links.number(url);
        let label = match run {
            [span] if picture(span).is_some() => escape(&clean(picture(span).unwrap_or_default())),
            _ => styled(run, 0),
        };
        let label = one_line(&label);
        pad(&mut out, &text, true);
        out.push_str(&format!("[{label}][{number}]"));
        pad(&mut out, &text, false);
    }
    out
}

/// Keeps the white space at the start (or end) of `text` outside the markup made from it.
fn pad(out: &mut String, text: &str, start: bool) {
    let trimmed = if start {
        &text[..text.len() - text.trim_start().len()]
    } else {
        &text[text.trim_end().len()..]
    };
    if trimmed.contains('\n') {
        out.push('\n');
    } else if !trimmed.is_empty() {
        out.push(' ');
    }
}

type Style = (fn(&Span) -> bool, &'static str);
/// Outermost first.
const STYLES: [Style; 3] = [
    (|s| s.bold, "**"),
    (|s| s.strike, "~~"),
    (|s| s.italic, "_"),
];

fn styled(spans: &[Span], level: usize) -> String {
    let Some((has, mark)) = STYLES.get(level) else {
        return spans.iter().map(leaf).collect();
    };
    let runs: Vec<(bool, String)> = spans
        .chunk_by(|a, b| has(a) == has(b))
        .map(|run| (has(&run[0]), styled(run, level + 1)))
        .collect();
    let mut out = String::new();
    for (i, (on, text)) in runs.iter().enumerate() {
        let next = runs.get(i + 1).and_then(|(_, t)| t.chars().next());
        if *on {
            emphasize(&mut out, text, mark, next);
        } else {
            out.push_str(text);
        }
    }
    out
}

/// Adds `text` between `mark`s, line by line. Left unmarked where Markdown would not read the marks as
/// emphasis (inside a word, or next to punctuation) and would show them.
fn emphasize(out: &mut String, text: &str, mark: &str, next: Option<char>) {
    let lines: Vec<&str> = text.split('\n').collect();
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let inner = line.trim();
        if inner.is_empty() {
            out.push_str(line);
            continue;
        }
        let start = line.len() - line.trim_start().len();
        out.push_str(&line[..start]);
        let tail = &line[start + inner.len()..];
        let before = out.chars().next_back();
        let after = match tail.chars().next() {
            Some(c) => Some(c),
            None if i + 1 < lines.len() => None,
            None => next,
        };
        let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
        let opens = !word(before) || (mark != "_" && word(inner.chars().next()));
        let closes = !word(after) || (mark != "_" && word(inner.chars().next_back()));
        if opens && closes {
            out.push_str(&format!("{mark}{inner}{mark}"));
        } else {
            out.push_str(inner);
        }
        out.push_str(tail);
    }
}

fn leaf(span: &Span) -> String {
    let text = clean(&span.text);
    if !span.code || text.contains('`') || text.trim().is_empty() {
        return escape(&text);
    }
    text.split('\n')
        .map(|line| {
            let inner = line.trim();
            if inner.is_empty() {
                line.to_owned()
            } else {
                line.replacen(inner, &format!("`{inner}`"), 1)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Escapes what Markdown would read as inline markup.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut before: Option<char> = None;
    while let Some(c) = chars.next() {
        let next = chars.peek().copied();
        let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
        let special = match c {
            '\\' | '`' | '*' | '[' | ']' | '~' => true,
            // A tag, or the end of this span: the next one may go on with a tag's name.
            '<' => next.is_none_or(|n| n.is_ascii_alphabetic() || matches!(n, '/' | '!' | '?')),
            // `snake_case` is text to Markdown too.
            '_' => !(word(before) && word(next)),
            // An entity (`&lt;`) would be decoded.
            '&' => {
                let mut rest = chars
                    .clone()
                    .skip_while(|c| *c == '#' || c.is_ascii_alphanumeric());
                rest.next().is_none_or(|c| c == ';')
            }
            _ => false,
        };
        if special {
            out.push('\\');
        }
        out.push(c);
        before = Some(c);
    }
    out
}

/// Escapes a line start that Markdown would read as a heading, list, rule or setext underline.
fn escape_line_start(line: &str) -> String {
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    let rest = &line[digits..];
    let ends_marker = |s: &str| s.is_empty() || s.starts_with([' ', '\t']);
    if digits > 0 {
        if rest.starts_with(['.', ')']) && ends_marker(&rest[1..]) {
            return format!("{}\\{rest}", &line[..digits]);
        }
        return line.to_owned();
    }
    let marker = match line.chars().next() {
        Some('#') => ends_marker(line.trim_start_matches('#')),
        Some('+') => ends_marker(&line[1..]),
        Some('-') => ends_marker(&line[1..]) || line.chars().all(|c| c == '-' || c == ' '),
        Some('=') => line.chars().all(|c| c == '='),
        // A quote, a table row.
        Some('>' | '|') => true,
        _ => false,
    };
    if marker {
        format!("\\{line}")
    } else {
        line.to_owned()
    }
}

/// Text without invisible and direction-changing characters, no-break spaces as spaces.
fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| {
            !matches!(c,
                '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{200b}' | '\u{200e}' | '\u{200f}'
                | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}'
                | '\u{e0000}'..='\u{e007f}')
                && (!c.is_control() || matches!(c, '\n' | '\t'))
        })
        .map(|c| match c {
            '\u{a0}' | '\u{2007}' | '\u{202f}' => ' ',
            c => c,
        })
        .collect()
}

/// A target that can stand between `<` and `>`: `http`, `https` or `mailto`, with the characters that would end
/// it percent-encoded.
fn safe_url(url: &str) -> Option<String> {
    let url = crate::document::safe_link(url)?;
    let mut out = String::with_capacity(url.len());
    for c in clean(&url).chars() {
        match c {
            ' ' => out.push_str("%20"),
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            '\\' => out.push_str("%5C"),
            c => out.push(c),
        }
    }
    Some(out)
}

fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    authority.rsplit('@').next().unwrap_or(authority)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::html_document;

    fn md(html: &str) -> String {
        document_markdown(&html_document(html))
    }

    #[test]
    fn a_newsletter_keeps_its_structure() {
        assert_eq!(
            md(
                "<h1><b>Hello</b></h1><p>One <b>two </b><i>three</i><br>four <s>five</s> <code>six</code></p>\
                <ul><li>a<ul><li>b</li></ul></li><li>c</li></ul><ol start=3><li>d</li></ol>\
                <blockquote><p>q</p><p>r</p></blockquote><hr><pre>x\n  ``` y</pre>"
            ),
            "# Hello\n\nOne **two** _three_  \nfour ~~five~~ `six`\n\n- a\n\n  - b\n- c\n\n3. d\n\n\
             > q\n>\n> r\n\n---\n\n````\nx\n  ``` y\n````\n"
        );
    }

    #[test]
    fn links_are_references_with_their_real_targets() {
        assert_eq!(
            md(
                "<p><a href='https://a.example/x?a=1&amp;b=(2)'>Pay <b>now</b></a>, <a href='https://b.example/'>\
                https://b.example/</a> or <a href='mailto:c@d.example'>c@d.example</a>, \
                <a href='https://a.example/x?a=1&amp;b=(2)'>again</a></p>"
            ),
            "[Pay **now**][1], <https://b.example/> or <c@d.example>, [again][1]\n\n\
             [1]: <https://a.example/x?a=1&b=(2)>\n"
        );
        let long = format!("https://long.example/{}", "x".repeat(100));
        assert_eq!(
            md(&format!("<a href='{long}'>{long}</a>")),
            format!("[long.example][1]\n\n[1]: <{long}>\n")
        );
        // Without a safe scheme only the text is left.
        assert_eq!(
            md("<a href='javascript:alert(1)'>x</a> <a href='data:text/html,y'>y</a>"),
            "x y\n"
        );
    }

    #[test]
    fn the_senders_text_cannot_add_markup() {
        for (text, expected) in [
            (
                "[a](https://evil.example)",
                "\\[a\\](https://evil.example)\n",
            ),
            (
                "[1]: https://evil.example",
                "\\[1\\]: https://evil.example\n",
            ),
            ("![a][1]", "!\\[a\\]\\[1\\]\n"),
            ("&lt;img src=x&gt; 1 &lt; 2", "\\<img src=x> 1 < 2\n"),
            ("&amp;lt;b&amp;gt; Q&amp;A.", "\\&lt;b\\&gt; Q&A.\n"),
            ("# x", "\\# x\n"),
            ("&gt; x", "\\> x\n"),
            ("- x", "\\- x\n"),
            ("12. x", "12\\. x\n"),
            ("===", "\\===\n"),
            (
                "*x* _y_ `z` snake_case",
                "\\*x\\* \\_y\\_ \\`z\\` snake_case\n",
            ),
            ("a\u{202e}b\u{200b}c\u{a0}d", "abc d\n"),
        ] {
            assert_eq!(md(&format!("<p>{text}</p>")), expected);
        }
        // A tag split over two spans.
        assert_eq!(md("<p>&lt;<b></b><i>script&gt;</i></p>"), "\\<_script>_\n");
    }

    #[test]
    fn receipts_read_as_rows() {
        let line = |a: &str, b: &str| {
            format!(
                "<table role=presentation><tr><td><td>{a}</td><td><img src=x></td><td>{b}</td></tr></table>"
            )
        };
        assert_eq!(md(&line("Total", "$5.00")), "Total · $5.00\n");
        assert_eq!(md(&line("Payment:", "Visa")), "Payment: Visa\n");
        assert_eq!(
            md(&format!(
                "{}{}",
                line("Tax", "$1|2"),
                line("Total", "$5.00")
            )),
            "|  |  |\n| --- | --- |\n| Tax | $1\\|2 |\n| Total | $5.00 |\n"
        );
        assert_eq!(
            md("<table><tr><th>Item<th>Price</tr><tr><td>Tea<td>$3</tr></table>"),
            "| **Item** | **Price** |\n| --- | --- |\n| Tea | $3 |\n"
        );
    }

    #[test]
    fn images_are_named_and_never_embedded() {
        assert_eq!(
            md("<p><img src='https://t.example/p.gif' alt='Logo'></p>\
                <div><a href='https://f.example'><img src=f alt=Facebook></a></div>\
                <div><a href='https://x.example'><img src=x></a></div>"),
            "_\\[Logo\\]_\n\n[Facebook][1] · [image][2]\n\n\
             [1]: <https://f.example>\n[2]: <https://x.example>\n"
        );
    }

    #[test]
    fn a_message_is_read_from_its_html_then_its_text() {
        let both = "Content-Type: multipart/alternative; boundary=b\r\n\r\n--b\r\n\r\nSee online\r\n\
                    --b\r\nContent-Type: text/html\r\n\r\nHTML\r\n--b--\r\n";
        let html = both.replace("HTML", "<p>Total: <b>$5</b></p>");
        assert_eq!(message_markdown(html.as_bytes()), "Total: **$5**\n");
        let empty = both.replace("HTML", "<img src=x>");
        assert_eq!(message_markdown(empty.as_bytes()), "See online\n");
        assert_eq!(message_markdown(b""), "");
    }
}
