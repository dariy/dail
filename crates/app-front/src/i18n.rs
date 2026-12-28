//! The UI strings table: every text the front-ends share is a [`Key`] with a template per
//! language, `{name}` placeholders filled by [`tr`].
//!
//! The real languages are English, French, Spanish, Romanian, Brazilian and European Portuguese,
//! Latin and Italian. [`Lang::Pseudo`] is a pseudo-locale for
//! developers (`DAIL_LANG=pseudo`): every template accented, a third longer and bracketed, the
//! placeholders kept, so hard-coded strings (plain ASCII) and clipped ones (no closing bracket)
//! stand out. Adding a language: a variant of [`Lang`] and a column in `table.rs`.
//!
//! Command titles have their own table (`commands.rs`). The language of the running app is
//! [`current`]: the front-ends set it from the `language` setting ([`Lang::resolve`]), and code
//! with no [`Lang`] at hand reads it through [`s`], [`f`] and [`title`].

mod commands;
mod engine;
mod table;

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

use app_core::{Category, CommandName};

pub use engine::{error_in, help_in, label_in, message_in};
pub use table::{
    Key, english, french, italian, latin, portuguese_brazil, portuguese_portugal, romanian, spanish,
};

/// A UI language.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Lang {
    /// English.
    #[default]
    English,
    /// French.
    French,
    /// The pseudo-locale: English, accented, longer, bracketed.
    Pseudo,
    /// Spanish.
    Spanish,
    /// Romanian.
    Romanian,
    /// Brazilian Portuguese.
    PortugueseBrazil,
    /// European Portuguese.
    PortuguesePortugal,
    /// Latin.
    Latin,
    /// Italian.
    Italian,
}

impl Lang {
    /// The language of the `language` setting (`0`: `system`, the language of the system;
    /// `1` English, `2` French, `3` Spanish, `4` Romanian, `5` Brazilian Portuguese, `6` European
    /// Portuguese, `7` Latin, `8` Italian).
    pub const fn resolve(setting: u64, system: Self) -> Self {
        match setting {
            1 => Self::English,
            2 => Self::French,
            3 => Self::Spanish,
            4 => Self::Romanian,
            5 => Self::PortugueseBrazil,
            6 => Self::PortuguesePortugal,
            7 => Self::Latin,
            8 => Self::Italian,
            _ => system,
        }
    }

    /// The language of a tag such as `$DAIL_LANG` (`fr`, `fr-CA`, `fr_FR.UTF-8`: French; `es…`:
    /// Spanish; `ro…`: Romanian; `pt-PT`: European Portuguese, any other `pt…`: Brazilian; `la…`:
    /// Latin; `it…`: Italian; `pseudo` or `en-XA`: the pseudo-locale; anything else, or nothing: English).
    pub fn from_tag(tag: Option<&str>) -> Self {
        let tag = tag.map(|t| t.trim().to_ascii_lowercase());
        match tag.as_deref() {
            Some("pseudo" | "en-xa") => Self::Pseudo,
            Some(t) => {
                let mut parts = t.split(['-', '_', '.']);
                match (parts.next(), parts.next()) {
                    (Some("fr"), _) => Self::French,
                    (Some("es"), _) => Self::Spanish,
                    (Some("ro"), _) => Self::Romanian,
                    (Some("pt"), Some("pt")) => Self::PortuguesePortugal,
                    (Some("pt"), _) => Self::PortugueseBrazil,
                    (Some("la"), _) => Self::Latin,
                    (Some("it"), _) => Self::Italian,
                    _ => Self::English,
                }
            }
            None => Self::English,
        }
    }
}

/// The choices of the `language` setting in `lang`: each value and its name. A language is
/// named in its own tongue, so that a reader can find it whatever the UI's language is.
pub fn languages(lang: Lang) -> [(u64, &'static str); 9] {
    [
        (0, text(lang, Key::System)),
        (1, "English"),
        (2, "Français"),
        (3, "Español"),
        (4, "Română"),
        (5, "Português (Brasil)"),
        (6, "Português (Portugal)"),
        (7, "Latina"),
        (8, "Italiano"),
    ]
}

/// The name in `lang` of a value of the `language` setting.
pub fn language_name(lang: Lang, value: u64) -> &'static str {
    languages(lang)
        .iter()
        .find(|(v, _)| *v == value)
        .map_or_else(|| text(lang, Key::System), |(_, name)| *name)
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

/// The language of the system: `$DAIL_LANG`, else the POSIX locale variables.
pub fn system_lang() -> Lang {
    let tag = ["DAIL_LANG", "LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty()));
    Lang::from_tag(tag.as_deref())
}

/// Makes `lang` the language of the running app.
pub fn set_current(lang: Lang) {
    CURRENT.store(lang as u8, Ordering::Relaxed);
}

/// The language of the running app.
pub fn current() -> Lang {
    match CURRENT.load(Ordering::Relaxed) {
        1 => Lang::French,
        2 => Lang::Pseudo,
        3 => Lang::Spanish,
        4 => Lang::Romanian,
        5 => Lang::PortugueseBrazil,
        6 => Lang::PortuguesePortugal,
        7 => Lang::Latin,
        8 => Lang::Italian,
        _ => Lang::English,
    }
}

/// `key` in the current language.
pub fn s(key: Key) -> &'static str {
    text(current(), key)
}

/// `key` in the current language with its placeholders filled.
pub fn f(key: Key, args: &[(&str, &str)]) -> String {
    tr(current(), key, args)
}

/// The engine error `err` in the current language.
pub fn error(err: &app_core::CoreError) -> String {
    error_in(current(), err)
}

/// The error text `text` in the current language. See [`message_in`].
pub fn message(text: &str) -> String {
    message_in(current(), text)
}

/// The undo label `label` in the current language.
pub fn label(label: &str) -> String {
    label_in(current(), label)
}

/// The one-sentence help of `name` in the current language.
pub fn help(name: CommandName) -> String {
    help_in(current(), name)
}

/// The title of `name` in `lang`.
pub fn title_in(lang: Lang, name: CommandName) -> &'static str {
    static PSEUDO: OnceLock<Vec<String>> = OnceLock::new();
    match lang {
        Lang::English => name.spec().title,
        Lang::French => commands::french(name),
        Lang::Spanish => commands::spanish(name),
        Lang::Romanian => commands::romanian(name),
        Lang::PortugueseBrazil => commands::portuguese_brazil(name),
        Lang::PortuguesePortugal => commands::portuguese_portugal(name),
        Lang::Latin => commands::latin(name),
        Lang::Italian => commands::italian(name),
        Lang::Pseudo => CommandName::ALL
            .iter()
            .position(|&n| n == name)
            .and_then(|at| {
                PSEUDO
                    .get_or_init(|| {
                        CommandName::ALL
                            .iter()
                            .map(|n| pseudo(n.spec().title))
                            .collect()
                    })
                    .get(at)
            })
            .map_or_else(|| name.spec().title, String::as_str),
    }
}

/// The title of `name` in the current language.
pub fn title(name: CommandName) -> &'static str {
    title_in(current(), name)
}

/// The label of a palette category in the current language.
pub const fn category_key(category: Category) -> Key {
    match category {
        Category::Mail => Key::Mail,
        Category::Navigation => Key::Navigation,
        Category::Compose => Key::Compose,
        Category::Account => Key::Account,
        Category::App => Key::App,
    }
}

/// The template of `key` in `lang`.
pub fn text(lang: Lang, key: Key) -> &'static str {
    static PSEUDO: OnceLock<Vec<String>> = OnceLock::new();
    match lang {
        Lang::English => english(key),
        Lang::French => french(key),
        Lang::Spanish => spanish(key),
        Lang::Romanian => romanian(key),
        Lang::PortugueseBrazil => portuguese_brazil(key),
        Lang::PortuguesePortugal => portuguese_portugal(key),
        Lang::Latin => latin(key),
        Lang::Italian => italian(key),
        Lang::Pseudo => PSEUDO
            .get_or_init(|| Key::ALL.iter().map(|&k| pseudo(english(k))).collect())
            .get(key as usize)
            .map_or_else(|| english(key), String::as_str),
    }
}

/// `key` in `lang` with its placeholders filled from `args` (`(name, value)`; unknown
/// placeholders stay as they are). One pass over the template: a value is never scanned
/// again, so untrusted text such as `{then}` in a value stays literal.
pub fn tr(lang: Lang, key: Key, args: &[(&str, &str)]) -> String {
    fill(self::text(lang, key), args)
}

/// `template` with its `{name}` placeholders filled from `args` in a single pass.
pub fn fill(template: &str, args: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let value = after.find('}').and_then(|close| {
            let name = &after[..close];
            args.iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| (*v, close))
        });
        match value {
            Some((value, close)) => {
                out.push_str(value);
                rest = &after[close + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The pseudo-locale of an English template: letters accented outside placeholders, a third
/// longer, in brackets.
fn pseudo(english: &str) -> String {
    let mut out = String::from("[");
    let mut in_placeholder = false;
    let mut letters = 0_usize;
    for c in english.chars() {
        match c {
            '{' => in_placeholder = true,
            '}' => in_placeholder = false,
            _ => {}
        }
        if in_placeholder || c == '}' {
            out.push(c);
            continue;
        }
        if c.is_ascii_alphabetic() {
            letters += 1;
        }
        out.push(accented(c));
    }
    out.push(' ');
    out.extend(std::iter::repeat_n('·', letters.div_ceil(3)));
    out.push(']');
    out
}

const fn accented(c: char) -> char {
    match c {
        'a' => 'á',
        'e' => 'é',
        'i' => 'í',
        'o' => 'ö',
        'u' => 'ü',
        'c' => 'ç',
        'n' => 'ñ',
        's' => 'š',
        'y' => 'ý',
        'A' => 'Å',
        'E' => 'É',
        'I' => 'Î',
        'O' => 'Ø',
        'U' => 'Ü',
        'C' => 'Ç',
        'N' => 'Ñ',
        'S' => 'Š',
        c => c,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placeholders(text: &str) -> Vec<&str> {
        text.split('{')
            .skip(1)
            .filter_map(|rest| rest.split_once('}').map(|(name, _)| name))
            .collect()
    }

    #[test]
    fn every_key_has_the_same_placeholders_in_every_language() {
        for &key in Key::ALL {
            let english = text(Lang::English, key);
            let pseudo = text(Lang::Pseudo, key);
            assert_eq!(placeholders(english), placeholders(pseudo), "{key:?}");
            assert_eq!(placeholders(english), placeholders(french(key)), "{key:?}");
            assert_eq!(placeholders(english), placeholders(spanish(key)), "{key:?}");
            assert_eq!(
                placeholders(english),
                placeholders(romanian(key)),
                "{key:?}"
            );
            for table in [portuguese_brazil, portuguese_portugal, latin, italian] {
                assert_eq!(placeholders(english), placeholders(table(key)), "{key:?}");
                assert!(!table(key).is_empty(), "{key:?}");
            }
            assert!(pseudo.starts_with('[') && pseudo.ends_with(']'), "{key:?}");
            assert!(pseudo.chars().count() > english.chars().count(), "{key:?}");
            assert!(!english.is_empty());
        }
    }

    #[test]
    fn french_is_a_real_table() {
        assert_eq!(text(Lang::French, Key::Compose), "Rédiger");
        assert_eq!(
            tr(Lang::French, Key::SearchTitle, &[("query", "dail")]),
            "Recherche : dail"
        );
        assert!(Key::ALL.iter().all(|&key| !french(key).is_empty()));
    }

    #[test]
    fn spanish_and_romanian_are_real_tables() {
        assert_eq!(text(Lang::Spanish, Key::Compose), "Redactar");
        assert_eq!(text(Lang::Romanian, Key::Compose), "Scrieți");
        assert_eq!(
            tr(Lang::Spanish, Key::SearchTitle, &[("query", "dail")]),
            "Búsqueda: dail"
        );
        assert!(
            Key::ALL
                .iter()
                .all(|&key| !spanish(key).is_empty() && !romanian(key).is_empty())
        );
        // Romanian is written with the comma below (ș ț), never the cedilla (ş ţ).
        assert!(
            Key::ALL
                .iter()
                .all(|&key| !romanian(key).contains(['ş', 'ţ', 'Ş', 'Ţ']))
        );
        assert_eq!(Lang::resolve(3, Lang::English), Lang::Spanish);
        assert_eq!(Lang::resolve(4, Lang::English), Lang::Romanian);
        assert_eq!(languages(Lang::Romanian)[4], (4, "Română"));
        assert_eq!(text(Lang::PortugueseBrazil, Key::Password), "Senha");
        assert_eq!(
            text(Lang::PortuguesePortugal, Key::Password),
            "Palavra-passe"
        );
        assert_eq!(text(Lang::Latin, Key::Inbox), "Accepta");
        assert_eq!(Lang::resolve(7, Lang::English), Lang::Latin);
        assert_eq!(text(Lang::Italian, Key::Inbox), "Posta in arrivo");
        assert_eq!(Lang::resolve(8, Lang::English), Lang::Italian);
    }

    #[test]
    fn placeholders_are_filled() {
        assert_eq!(
            tr(
                Lang::English,
                Key::PendingFailed,
                &[("pending", "3"), ("failed", "1")]
            ),
            "3 pending · 1 failed"
        );
        assert_eq!(
            tr(
                Lang::Pseudo,
                Key::LoginFailed,
                &[("email", "me@example.org")]
            ),
            "[me@example.org: lögíñ fáíléd ····]"
        );
        assert_eq!(Lang::from_tag(Some(" en-XA ")), Lang::Pseudo);
        assert_eq!(Lang::from_tag(Some("fr_CA.UTF-8")), Lang::French);
        assert_eq!(Lang::from_tag(Some("fr")), Lang::French);
        assert_eq!(Lang::from_tag(Some("es_MX.UTF-8")), Lang::Spanish);
        assert_eq!(Lang::from_tag(Some("ro-RO")), Lang::Romanian);
        assert_eq!(
            Lang::from_tag(Some("pt_PT.UTF-8")),
            Lang::PortuguesePortugal
        );
        assert_eq!(Lang::from_tag(Some("pt-BR")), Lang::PortugueseBrazil);
        assert_eq!(Lang::from_tag(Some("pt")), Lang::PortugueseBrazil);
        assert_eq!(Lang::from_tag(Some("la")), Lang::Latin);
        assert_eq!(Lang::from_tag(Some("it_CH.UTF-8")), Lang::Italian);
        assert_eq!(Lang::from_tag(Some("fy")), Lang::English);
        assert_eq!(Lang::from_tag(Some("de_DE.UTF-8")), Lang::English);
        assert_eq!(Lang::from_tag(None), Lang::English);
    }
}
