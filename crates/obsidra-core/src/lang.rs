//! Texts in the language of the user. The English text in the source is the key, the catalogues are the `.po` files of
//! the app, and only the one in use is read. In English `t!` gives back the text it was given.
//!
//! - `t!("Moved {name} to {place}", name, place = to)`: a text, with values for the names in it
//! - `tn!("{n} item", "{n} items", n = count)`: a text that depends on a number
//! - `tc!("month", "May")`: a text that means one thing here and another elsewhere
//! - `mark!("Undo")`: a text in a table, translated by `tr` where it is shown

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::OnceLock;

pub struct Language {
    /// As in the name of its catalogue: "pt_BR".
    pub code: &'static str,
    /// In its own words.
    pub name: &'static str,
    /// The header line of the catalogue, and the same rule for us: which form belongs to a number.
    pub plural: &'static str,
    form: fn(u64) -> usize,
    /// Between thousands, and before decimals.
    marks: [&'static str; 2],
    pub right_to_left: bool,
}

const fn language(code: &'static str, name: &'static str, plural: &'static str, form: fn(u64) -> usize, marks: [&'static str; 2]) -> Language {
    Language { code, name, plural, form, marks, right_to_left: false }
}

fn slavic(n: u64) -> usize {
    match (n % 10, n % 100) {
        (1, r) if r != 11 => 0,
        (2..=4, r) if !(12..=14).contains(&r) => 1,
        _ => 2,
    }
}

fn arabic(n: u64) -> usize {
    match (n, n % 100) {
        (0..=2, _) => n as usize,
        (_, 3..=10) => 3,
        (_, 11..) => 4,
        _ => 5,
    }
}

const ONE_OR_MORE: &str = "nplurals=2; plural=(n != 1);";
const UP_TO_ONE: &str = "nplurals=2; plural=(n > 1);";
const ALWAYS_ONE: &str = "nplurals=1; plural=0;";
const SPACE: &str = "\u{a0}";

pub const LANGUAGES: [Language; 13] = [
    language("en", "English", ONE_OR_MORE, |n| usize::from(n != 1), [",", "."]),
    language("bn", "বাংলা", UP_TO_ONE, |n| usize::from(n > 1), [",", "."]),
    language("es", "Español", ONE_OR_MORE, |n| usize::from(n != 1), [".", ","]),
    language("fr", "Français", UP_TO_ONE, |n| usize::from(n > 1), ["\u{202f}", ","]),
    language("de", "Deutsch", ONE_OR_MORE, |n| usize::from(n != 1), [".", ","]),
    language("pt_BR", "Português (Brasil)", UP_TO_ONE, |n| usize::from(n > 1), [".", ","]),
    language("ru", "Русский", "nplurals=3; plural=(n%10==1 && n%100!=11 ? 0 : n%10>=2 && n%10<=4 && (n%100<12 || n%100>14) ? 1 : 2);", slavic, [SPACE, ","]),
    language("tr", "Türkçe", ONE_OR_MORE, |n| usize::from(n != 1), [".", ","]),
    Language { right_to_left: true, ..language("ar", "العربية", "nplurals=6; plural=(n==0 ? 0 : n==1 ? 1 : n==2 ? 2 : n%100>=3 && n%100<=10 ? 3 : n%100>=11 ? 4 : 5);", arabic, [",", "."]) },
    language("hi", "हिन्दी", UP_TO_ONE, |n| usize::from(n > 1), [",", "."]),
    language("zh_CN", "简体中文", ALWAYS_ONE, |_| 0, [",", "."]),
    language("ja", "日本語", ALWAYS_ONE, |_| 0, [",", "."]),
    language("id", "Bahasa Indonesia", ALWAYS_ONE, |_| 0, [".", ","]),
];

/// The language for a locale such as "bn_BD.UTF-8".
pub fn for_locale(locale: &str) -> Option<&'static Language> {
    let name = locale.split(['.', '@']).next().unwrap_or_default().replace('-', "_");
    let (short, land) = name.split_once('_').unwrap_or((&name, ""));
    // The Chinese of Taiwan and Hong Kong has signs of its own.
    if short == "zh" && !["", "CN", "SG", "Hans"].contains(&land) {
        return None;
    }
    LANGUAGES.iter().find(|l| l.code == name).or_else(|| LANGUAGES.iter().find(|l| l.code.split('_').next() == Some(short)))
}

struct Catalogue {
    language: &'static Language,
    texts: Texts,
}

/// By the English text; more than one where the text depends on a number.
type Texts = HashMap<&'static str, Vec<&'static str>>;

static NOW: OnceLock<Catalogue> = OnceLock::new();

/// Speaks `language` from now on, with the texts of its catalogue. Once, before the first text is asked for.
pub fn speak(language: &'static Language, catalogue: &'static str) {
    let _ = NOW.set(Catalogue { language, texts: read(catalogue) });
}

/// None in English.
pub fn now() -> Option<&'static Language> {
    NOW.get().map(|c| c.language)
}

/// For the first tag of a web page: ` lang="ar" dir="rtl"`.
pub fn html() -> String {
    let code = now().map_or("en".into(), |l| l.code.replace('_', "-"));
    format!(" lang=\"{code}\"{}", if now().is_some_and(|l| l.right_to_left) { " dir=\"rtl\"" } else { "" })
}

/// What stands between the quotation marks of a `.po` line.
fn quoted(line: &'static str) -> &'static str {
    let inner = line.trim_end().strip_prefix('"').and_then(|l| l.strip_suffix('"')).unwrap_or_default();
    if !inner.contains('\\') {
        return inner;
    }
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        out.push(match c {
            '\\' => match chars.next() {
                Some('n') => '\n',
                Some('t') => '\t',
                Some(c) => c,
                None => break,
            },
            c => c,
        });
    }
    out.leak()
}

/// Reads a `.po` file. Texts without a translation, and those marked as in doubt, are left out.
fn read(po: &'static str) -> Texts {
    enum At {
        Context,
        Key,
        Plural,
        Text,
    }
    let mut all = HashMap::with_capacity(po.len() / 150);
    // Two entries always have an empty line between them.
    for entry in po.split("\n\n") {
        let (mut context, mut key, mut texts, mut at, mut doubt) = ("", "", vec![], At::Key, false);
        let joined = |a: &'static str, b: &'static str| if a.is_empty() { b } else if b.is_empty() { a } else { &*format!("{a}{b}").leak() };
        for line in entry.lines() {
            let rest = if line.starts_with('#') {
                doubt |= line.starts_with("#,") && line.contains("fuzzy");
                continue;
            } else if let Some(rest) = line.strip_prefix("msgctxt ") {
                at = At::Context;
                rest
            } else if let Some(rest) = line.strip_prefix("msgid ") {
                at = At::Key;
                rest
            } else if let Some(rest) = line.strip_prefix("msgid_plural ") {
                at = At::Plural;
                rest
            } else if line.starts_with("msgstr") {
                at = At::Text;
                texts.push("");
                line.split_once(' ').map_or("", |l| l.1)
            } else {
                line
            };
            let rest = quoted(rest);
            match at {
                At::Context => context = joined(context, rest),
                At::Key => key = joined(key, rest),
                At::Plural => {}
                At::Text => if let Some(last) = texts.last_mut() {
                    *last = joined(last, rest);
                },
            }
        }
        if !doubt && !key.is_empty() && !texts.is_empty() && texts.iter().all(|t| !t.is_empty()) {
            all.insert(if context.is_empty() { key } else { &*format!("{context}\u{4}{key}").leak() }, texts);
        }
    }
    all
}

/// The text in the user's language, or itself.
pub fn tr(text: &str) -> &str {
    NOW.get().and_then(|c| c.texts.get(text)?.first().copied()).unwrap_or(text)
}

/// For `tc!`: the text comes after a sign that no text has.
pub fn tr_in(key: &'static str) -> &'static str {
    let text = tr(key);
    text.split_once('\u{4}').map_or(text, |t| t.1)
}

/// For `tn!`.
pub fn tr_many(one: &'static str, many: &'static str, n: u64) -> &'static str {
    let found = NOW.get().and_then(|c| {
        let forms = c.texts.get(one)?;
        forms.get((c.language.form)(n)).or(forms.last()).copied()
    });
    found.unwrap_or(if n == 1 { one } else { many })
}

/// Puts the values in place of their names. A name without a value stays, so that it is noticed.
pub fn fill(text: &str, values: &[(&str, &dyn Display)]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(text.len() + 32);
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        rest = &rest[open..];
        let found = rest.find('}').and_then(|end| values.iter().find(|v| v.0 == &rest[1..end]).map(|v| (end, v.1)));
        match found {
            Some((end, value)) => {
                let _ = write!(out, "{value}");
                rest = &rest[end + 1..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

/// 1234567 -> "1,234,567", as the language writes it.
pub fn number(n: u64) -> String {
    let digits = n.to_string();
    let language = now();
    let mark = language.map_or(",", |l| l.marks[0]);
    // Lakh and crore: 12,34,567.
    let pairs = language.is_some_and(|l| matches!(l.code, "bn" | "hi"));
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        let left = digits.len() - i;
        if i > 0 && (left == 3 || left > 3 && if pairs { left % 2 == 1 } else { left.is_multiple_of(3) }) {
            out.push_str(mark);
        }
        out.push(c);
    }
    out
}

/// With so many digits after the decimal mark of the language.
pub fn decimal(value: f64, digits: usize) -> String {
    let text = format!("{value:.digits$}");
    match now() {
        Some(l) if l.marks[1] != "." => text.replace('.', l.marks[1]),
        _ => text,
    }
}

#[macro_export]
macro_rules! t {
    ($text:literal) => {
        $crate::lang::tr($text)
    };
    ($text:literal, $($name:ident $(= $value:expr)?),+ $(,)?) => {
        $crate::lang::fill($crate::lang::tr($text), &[$((stringify!($name), &$crate::value!($name $(= $value)?))),+])
    };
}

#[macro_export]
macro_rules! tn {
    ($one:literal, $many:literal, n = $n:expr $(, $name:ident $(= $value:expr)?)* $(,)?) => {{
        let n = $n as u64;
        $crate::lang::fill($crate::lang::tr_many($one, $many, n), &[("n", &$crate::lang::number(n)) $(, (stringify!($name), &$crate::value!($name $(= $value)?)))*])
    }};
}

#[macro_export]
macro_rules! tc {
    ($context:literal, $text:literal) => {
        $crate::lang::tr_in(concat!($context, "\u{4}", $text))
    };
}

#[macro_export]
macro_rules! mark {
    ($text:literal) => {
        $text
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! value {
    ($name:ident) => {
        $name
    };
    ($name:ident = $value:expr) => {
        $value
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_go_where_the_translation_wants_them() {
        let (name, place) = ("a{b}", 7);
        assert_eq!(t!("Moved {name} to {place}", name, place), "Moved a{b} to 7");
        assert_eq!(fill("{place}: {name} {other} {", &[("name", &name), ("place", &place)]), "7: a{b} {other} {");
        assert_eq!([1, 2, 1234567].map(|n| tn!("{n} item", "{n} items", n = n)), ["1 item", "2 items", "1,234,567 items"]);
        assert_eq!(tc!("month", "May"), "May");
    }

    #[test]
    fn a_catalogue() {
        let texts = read("# Head\nmsgid \"\"\nmsgstr \"\"\n\"Language: bn\\n\"\n\n#: a.rs\nmsgid \"Say \\\"hi\\\"\\n\"\nmsgstr \"\"\n\"ক\"\n\"খ\"\n\nmsgid \"{n} item\"\nmsgid_plural \"{n} items\"\nmsgstr[0] \"x\"\nmsgstr[1] \"y\"\n\nmsgctxt \"month\"\nmsgid \"May\"\nmsgstr \"মে\"\n\n#, fuzzy\nmsgid \"No\"\nmsgstr \"z\"\n\nmsgid \"Open\"\nmsgstr \"\"\n");
        assert_eq!(texts.len(), 3, "{texts:?}");
        assert_eq!((&*texts["Say \"hi\"\n"], &*texts["{n} item"], &*texts["month\u{4}May"]), (&["কখ"][..], &["x", "y"][..], &["মে"][..]));
    }

    #[test]
    fn locales() {
        let code = |l| for_locale(l).map(|l| l.code);
        assert_eq!(["bn_BD.UTF-8", "bn", "pt_PT", "zh_TW", "zh-Hans", "en_US.UTF-8", "ar_EG@x", "C", "sv_SE"].map(code), [Some("bn"), Some("bn"), Some("pt_BR"), None, Some("zh_CN"), Some("en"), Some("ar"), None, None]);
    }

    #[test]
    fn forms() {
        assert_eq!([1, 2, 5, 11, 21, 22, 112].map(slavic), [0, 1, 2, 2, 0, 1, 2]);
        assert_eq!([0, 1, 2, 3, 11, 100, 103].map(arabic), [0, 1, 2, 3, 4, 5, 3]);
        for l in &LANGUAGES {
            let forms = (0..200).map(l.form).max().unwrap() + 1;
            assert!(l.plural.starts_with(&format!("nplurals={forms};")), "{}", l.code);
        }
    }
}
