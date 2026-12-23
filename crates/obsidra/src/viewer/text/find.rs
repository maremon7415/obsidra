//! Looking for words in a text, and putting others in their place.

use obsidra_core::t;
use crate::viewer::How;
use regex::{Captures, Regex, RegexBuilder};

/// More are neither marked nor counted.
pub const MOST: usize = 1_000_000;

pub fn pattern(how: &How) -> Result<Regex, String> {
    let words = if how.regex { how.words.clone() } else { regex::escape(&how.words) };
    let made = RegexBuilder::new(&words).case_insensitive(!how.case).multi_line(true).crlf(true).size_limit(4 << 20).build();
    made.map_err(|e| match e {
        regex::Error::CompiledTooBig(_) => t!("Too complex").into(),
        _ => t!("Not a valid expression").into(),
    })
}

/// Whether a match stands by itself. Not "\b", which would never fit words that begin with a sign.
fn stands_alone(text: &str, from: usize, to: usize) -> bool {
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    let inside = |edge: Option<char>, beyond: Option<char>| word(edge) && word(beyond);
    !inside(text[from..].chars().next(), text[..from].chars().next_back()) && !inside(text[..to].chars().next_back(), text[to..].chars().next())
}

fn fits(text: &str, how: &How, from: usize, to: usize) -> bool {
    to > from && (!how.whole || stands_alone(text, from, to))
}

/// Counts characters while it goes from one byte to a later one.
struct Count<'a> {
    text: &'a str,
    byte: usize,
    chars: i32,
}

impl Count<'_> {
    fn to(&mut self, byte: usize) -> i32 {
        self.chars += self.text[self.byte..byte].chars().count() as i32;
        self.byte = byte;
        self.chars
    }
}

/// Every match, as characters from and to.
pub fn all(text: &str, how: &How) -> Result<Vec<(i32, i32)>, String> {
    let mut count = Count { text, byte: 0, chars: 0 };
    Ok(pattern(how)?.find_iter(text).filter(|m| fits(text, how, m.start(), m.end())).take(MOST).map(|m| (count.to(m.start()), count.to(m.end()))).collect())
}

/// The text to put in place of the characters from and to, and how many matches that replaces.
pub struct Swap {
    pub from: i32,
    pub to: i32,
    pub text: String,
    pub count: usize,
}

/// `only` is the character at which the one match begins that is meant.
pub fn swap(text: &str, how: &How, with: &str, only: Option<i32>) -> Result<Option<Swap>, String> {
    let pattern = pattern(how)?;
    let with = if how.regex { with.replace("\\n", "\n").replace("\\t", "\t") } else { with.to_owned() };
    let mut count = Count { text, byte: 0, chars: 0 };
    let mut done: Option<(Swap, usize)> = None;
    let put = |out: &mut String, caps: &Captures| if how.regex { caps.expand(&with, out) } else { out.push_str(&with) };
    for caps in pattern.captures_iter(text) {
        let m = caps.get(0).expect("the match itself");
        if !fits(text, how, m.start(), m.end()) {
            continue;
        }
        let from = count.to(m.start());
        if only.is_some_and(|o| o != from) {
            continue;
        }
        let to = count.to(m.end());
        let (swap, last) = done.get_or_insert_with(|| (Swap { from, to, text: String::new(), count: 0 }, m.start()));
        swap.text.push_str(&text[*last..m.start()]);
        put(&mut swap.text, &caps);
        (swap.to, swap.count, *last) = (to, swap.count + 1, m.end());
        if only.is_some() {
            break;
        }
    }
    Ok(done.map(|d| d.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn how(words: &str, flags: &str) -> How {
        How { words: words.into(), case: flags.contains('c'), whole: flags.contains('w'), regex: flags.contains('r') }
    }

    #[test]
    fn finds_what_was_meant() {
        assert_eq!(all("é Tea tea teapot", &how("tea", "")).unwrap(), [(2, 5), (6, 9), (10, 13)]);
        assert_eq!(all("é Tea tea teapot", &how("tea", "cw")).unwrap(), [(6, 9)]);
        assert_eq!(all("a.b axb", &how("a.b", "")).unwrap().len(), 1);
        assert_eq!(all("a.b axb", &how("a.b", "r")).unwrap().len(), 2);
        assert_eq!(all("$x $xy", &how("$x", "w")).unwrap(), [(0, 2)]);
        assert_eq!(all("a\r\nb\r\n", &how("^.$", "r")).unwrap(), [(0, 1), (3, 4)]);
        assert!(all("aaa", &how("x*", "r")).unwrap().is_empty());
        assert!(all("a", &how("(", "r")).is_err());
        assert!(all("a", &how("(a{1000}){1000}", "r")).is_err());
    }

    #[test]
    fn puts_others_in_their_place() {
        let s = swap("é one two one.", &how("one", ""), "$1", None).unwrap().unwrap();
        assert_eq!((s.from, s.to, s.text.as_str(), s.count), (2, 13, "$1 two $1", 2));
        let s = swap("a=1, b=2", &how(r"(\w)=(\d)", "r"), "$2=${1}\\n", Some(5)).unwrap().unwrap();
        assert_eq!((s.from, s.to, s.text.as_str(), s.count), (5, 8, "2=b\n", 1));
        assert!(swap("abc", &how("x", ""), "y", None).unwrap().is_none());
    }
}
