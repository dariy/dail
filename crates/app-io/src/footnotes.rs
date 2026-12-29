//! The link footnotes of a text rendered from HTML: `[1]: https://…`, with the real targets.
//!
//! html2text 0.17.5 percent-encodes the targets, all but letters, digits and `_-.~:/`, because a
//! target can hold terminal control sequences (RUSTSEC-2026-0736). That also changes every link with
//! a query (`?id=1` becomes `%3Fid%3D1`). [`Footnotes`] undoes the encoding, which is reversible
//! (a `%` is encoded too), and leaves out control characters instead.

use html2text::render::{PlainDecorator, TaggedLine, TextDecorator};

/// [`PlainDecorator`] with the targets as the message has them.
#[derive(Clone, Debug)]
pub struct Footnotes(PlainDecorator);

impl Footnotes {
    pub fn new() -> Self {
        Self(PlainDecorator::new())
    }
}

/// The target that html2text encoded as `encoded`, without control characters.
fn target(encoded: &str) -> String {
    let digit = |byte: Option<&u8>| {
        let digit = char::from(*byte?).to_digit(16)?;
        u8::try_from(digit).ok()
    };
    let bytes = encoded.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        let pair = (digit(bytes.get(at + 1)), digit(bytes.get(at + 2)));
        if let (b'%', (Some(high), Some(low))) = (byte, pair) {
            out.push(high << 4 | low);
            at += 3;
        } else {
            out.push(byte);
            at += 1;
        }
    }
    String::from_utf8_lossy(&out)
        .chars()
        .filter(|c| !c.is_control())
        .collect()
}

impl TextDecorator for Footnotes {
    type Annotation = ();

    fn decorate_link_start(&mut self, url: &str) -> (String, ()) {
        self.0.decorate_link_start(url)
    }

    fn decorate_link_end(&mut self) -> String {
        self.0.decorate_link_end()
    }

    fn decorate_em_start(&self) -> (String, ()) {
        self.0.decorate_em_start()
    }

    fn decorate_em_end(&self) -> String {
        self.0.decorate_em_end()
    }

    fn decorate_strong_start(&self) -> (String, ()) {
        self.0.decorate_strong_start()
    }

    fn decorate_strong_end(&self) -> String {
        self.0.decorate_strong_end()
    }

    fn decorate_strikeout_start(&self) -> (String, ()) {
        self.0.decorate_strikeout_start()
    }

    fn decorate_strikeout_end(&self) -> String {
        self.0.decorate_strikeout_end()
    }

    fn decorate_code_start(&self) -> (String, ()) {
        self.0.decorate_code_start()
    }

    fn decorate_code_end(&self) -> String {
        self.0.decorate_code_end()
    }

    fn decorate_preformat_first(&self) {}

    fn decorate_preformat_cont(&self) {}

    fn decorate_image(&mut self, src: &str, title: &str) -> (String, ()) {
        self.0.decorate_image(src, title)
    }

    fn header_prefix(&self, level: usize) -> String {
        self.0.header_prefix(level)
    }

    fn quote_prefix(&self) -> String {
        self.0.quote_prefix()
    }

    fn unordered_item_prefix(&self) -> String {
        self.0.unordered_item_prefix()
    }

    fn ordered_item_prefix(&self, i: i64) -> String {
        self.0.ordered_item_prefix(i)
    }

    fn make_subblock_decorator(&self) -> Self {
        self.clone()
    }

    fn finalise(&mut self, urls: Vec<String>) -> Vec<TaggedLine<()>> {
        self.0
            .finalise(urls.iter().map(|url| target(url)).collect())
    }
}

#[cfg(test)]
mod tests {
    use crate::mime::html_to_text;

    fn footnote(href: &str) -> String {
        let text = html_to_text(&format!("<p><a href=\"{href}\">x</a></p>"));
        assert!(!text.contains(|c: char| c.is_control() && c != '\n'));
        let (body, notes) = text.split_once("[1]: ").unwrap();
        assert_eq!(body.trim(), "[x][1]");
        notes.trim_end().to_owned()
    }

    #[test]
    fn targets_are_the_messages_own() {
        for url in [
            "https://example.org/track?id=1&x=a+b#top",
            "https://example.org/100%25/a%20b?next=https%3A%2F%2Fother.example",
            "https://bücher.example/größe?q=会議",
            "mailto:me@example.org?subject=Hi",
            "https://example.org/%zz%",
        ] {
            assert_eq!(footnote(&url.replace('&', "&amp;")), url);
        }
    }

    /// RUSTSEC-2026-0736: an `href` can neither reach the terminal nor forge a footnote.
    #[test]
    fn targets_hold_no_control_characters() {
        assert_eq!(
            footnote("https://a.example/&#27;]0;title&#7;\u{9b}31m"),
            "https://a.example/]0;title31m"
        );
        assert_eq!(
            footnote("https://a.example/&#10;[2]: https://bank.example"),
            "https://a.example/[2]: https://bank.example"
        );
    }
}
