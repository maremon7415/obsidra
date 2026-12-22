//! Reads XML and HTML the forgiving way: a token at a time from any stream, or as a small tree.
//! Broken markup gives what stands before and after the break.

use std::borrow::Cow;
use std::io::Read;

/// The longest tag or piece of text; pictures written into web pages are the long ones.
const LONGEST: usize = 48 << 20;
const DEEP: usize = 160;
/// Nodes of one tree. Each takes about a hundred bytes.
const MOST_NODES: usize = 3_000_000;

pub struct Markup<'a> {
    from: Box<dyn Read + 'a>,
    buf: Vec<u8>,
    at: usize,
    ended: bool,
    html: bool,
    /// Inside a script or a style: nothing is markup until its end tag.
    raw: Option<&'static str>,
}

pub enum Token<'a> {
    Open(Tag<'a>),
    Close(Cow<'a, str>),
    Text(Cow<'a, str>),
}

pub struct Tag<'a> {
    /// Without its prefix.
    pub name: Cow<'a, str>,
    rest: Cow<'a, str>,
    pub empty: bool,
}

fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

impl<'a> Tag<'a> {
    pub fn attributes(&self) -> impl Iterator<Item = (&str, &str)> {
        let mut rest = &*self.rest;
        std::iter::from_fn(move || {
            rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
            let end = rest.find(|c: char| c == '=' || c.is_whitespace()).unwrap_or(rest.len());
            if rest.is_empty() {
                return None;
            }
            if end == 0 {
                // A stray "=": skip it.
                rest = &rest[1..];
                return Some(("", ""));
            }
            let name = &rest[..end];
            let after = rest[end..].trim_start();
            let Some(value) = after.strip_prefix('=').map(str::trim_start) else {
                rest = &rest[end..];
                return Some((name, ""));
            };
            let (value, after) = match value.chars().next() {
                Some(q @ ('"' | '\'')) => value[1..].split_once(q).unwrap_or((&value[1..], "")),
                _ => value.split_at(value.find(char::is_whitespace).unwrap_or(value.len())),
            };
            rest = after;
            Some((name, value))
        })
    }

    pub fn attr(&self, wanted: &str) -> Option<Cow<'_, str>> {
        let found = self.attributes().find(|a| a.0 == wanted).or_else(|| self.attributes().find(|a| local(a.0) == wanted))?;
        Some(unescape(found.1))
    }
}

/// Resolves entities; the common ones of HTML too.
pub fn unescape(text: &str) -> Cow<'_, str> {
    if !text.contains('&') {
        return text.into();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.bytes().take(12).position(|b| b == b';');
        match end.and_then(|end| Some((entity(&rest[1..end])?, end + 1))) {
            Some((c, used)) => {
                out.push(c);
                rest = &rest[used..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out.into()
}

fn entity(name: &str) -> Option<char> {
    if let Some(n) = name.strip_prefix('#') {
        let n = n.strip_prefix(['x', 'X']).map_or_else(|| n.parse().ok(), |h| u32::from_str_radix(h, 16).ok())?;
        // Web pages name the characters of Windows this way.
        if (0x80..0xA0).contains(&n) {
            return encoding_rs::WINDOWS_1252.decode(&[n as u8]).0.chars().next();
        }
        return char::from_u32(n);
    }
    const LATIN: &str = "nbsp iexcl cent pound curren yen brvbar sect uml copy ordf laquo not shy reg macr deg plusmn sup2 sup3 acute micro para middot cedil sup1 ordm raquo frac14 frac12 frac34 iquest Agrave Aacute Acirc Atilde Auml Aring AElig Ccedil Egrave Eacute Ecirc Euml Igrave Iacute Icirc Iuml ETH Ntilde Ograve Oacute Ocirc Otilde Ouml times Oslash Ugrave Uacute Ucirc Uuml Yacute THORN szlig agrave aacute acirc atilde auml aring aelig ccedil egrave eacute ecirc euml igrave iacute icirc iuml eth ntilde ograve oacute ocirc otilde ouml divide oslash ugrave uacute ucirc uuml yacute thorn yuml";
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "mdash" => '—',
        "ndash" => '–',
        "hellip" => '…',
        "lsquo" => '‘',
        "rsquo" => '’',
        "sbquo" => '‚',
        "ldquo" => '“',
        "rdquo" => '”',
        "bdquo" => '„',
        "bull" => '•',
        "dagger" => '†',
        "Dagger" => '‡',
        "permil" => '‰',
        "prime" => '′',
        "Prime" => '″',
        "lsaquo" => '‹',
        "rsaquo" => '›',
        "euro" => '€',
        "trade" => '™',
        "larr" => '←',
        "uarr" => '↑',
        "rarr" => '→',
        "darr" => '↓',
        "harr" => '↔',
        "rArr" => '⇒',
        "minus" => '−',
        "le" => '≤',
        "ge" => '≥',
        "ne" => '≠',
        "asymp" => '≈',
        "infin" => '∞',
        "sum" => '∑',
        "radic" => '√',
        "alpha" => 'α',
        "beta" => 'β',
        "gamma" => 'γ',
        "delta" => 'δ',
        "lambda" => 'λ',
        "mu" => 'μ',
        "pi" => 'π',
        "sigma" => 'σ',
        "omega" => 'ω',
        "Delta" => 'Δ',
        "Omega" => 'Ω',
        "check" => '✓',
        "ensp" => '\u{2002}',
        "emsp" => '\u{2003}',
        "thinsp" => '\u{2009}',
        "zwnj" => '\u{200c}',
        "zwj" => '\u{200d}',
        "oelig" => 'œ',
        "OElig" => 'Œ',
        _ => char::from_u32(0xA0 + LATIN.split(' ').position(|n| n == name)? as u32)?,
    })
}

impl<'a> Markup<'a> {
    pub fn new(from: impl Read + 'a) -> Self {
        Markup { from: Box::new(from), buf: vec![], at: 0, ended: false, html: false, raw: None }
    }

    pub fn html(from: impl Read + 'a) -> Self {
        Markup { html: true, ..Markup::new(from) }
    }

    /// Reads some more. Damage in the stream is its end.
    fn fill(&mut self) -> bool {
        let old = self.buf.len();
        if self.ended || old - self.at > LONGEST {
            return false;
        }
        self.buf.resize(old + (64 << 10), 0);
        let n = loop {
            match self.from.read(&mut self.buf[old..]) {
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                n => break n.unwrap_or(0),
            }
        };
        self.buf.truncate(old + n);
        self.ended = n == 0;
        n > 0
    }

    /// Where `mark` begins, looking from `from` on.
    fn seek(&mut self, mut from: usize, mark: &[u8]) -> Option<usize> {
        loop {
            if let Some(i) = memchr::memmem::find(&self.buf[from.min(self.buf.len())..], mark) {
                return Some(from + i);
            }
            from = self.buf.len().saturating_sub(mark.len() - 1).max(from);
            if !self.fill() {
                return None;
            }
        }
    }

    /// The ">" that ends the tag at `at`, past those in quotes.
    fn tag_end(&mut self) -> Option<usize> {
        let mut i = self.at + 1;
        let mut quote = 0u8;
        loop {
            while let Some(&b) = self.buf.get(i) {
                match b {
                    b'>' if quote == 0 => return Some(i),
                    b'"' | b'\'' if quote == 0 && self.buf[i - 1] == b'=' => quote = b,
                    b if b == quote => quote = 0,
                    _ => {}
                }
                i += 1;
            }
            if !self.fill() {
                // A quote that never closes: the first ">" will do.
                return self.seek(self.at + 1, b">");
            }
        }
    }

    pub fn next(&mut self) -> Option<Token<'_>> {
        if self.at > 256 << 10 {
            self.buf.drain(..self.at);
            self.at = 0;
        }
        loop {
            while self.buf.len() - self.at < 12 && self.fill() {}
            let start = self.at;
            if start >= self.buf.len() {
                return None;
            }
            if let Some(until) = self.raw.take() {
                let end = self.raw_end(until);
                self.at = end;
                if end > start {
                    return Some(Token::Text(String::from_utf8_lossy(&self.buf[start..end])));
                }
                continue;
            }
            let rest = &self.buf[start..];
            if rest[0] != b'<' || self.html && !rest.get(1).is_some_and(|b| b.is_ascii_alphabetic() || matches!(b, b'/' | b'!' | b'?')) {
                let end = self.seek(start + 1, b"<").unwrap_or(self.buf.len());
                self.at = end;
                let text = match String::from_utf8_lossy(&self.buf[start..end]) {
                    Cow::Borrowed(s) => unescape(s),
                    Cow::Owned(s) => unescape(&s).into_owned().into(),
                };
                return Some(Token::Text(text));
            }
            if rest.starts_with(b"<!--") {
                self.at = self.seek(start + 4, b"-->").map_or(self.buf.len(), |i| i + 3);
                continue;
            }
            if rest.starts_with(b"<![CDATA[") {
                let end = self.seek(start + 9, b"]]>");
                self.at = end.map_or(self.buf.len(), |i| i + 3);
                return Some(Token::Text(String::from_utf8_lossy(&self.buf[start + 9..end.unwrap_or(self.buf.len())])));
            }
            let end = self.tag_end();
            self.at = end.map_or(self.buf.len(), |i| i + 1);
            let end = end.unwrap_or(self.buf.len());
            if matches!(self.buf[start + 1..].first(), Some(b'!' | b'?') | None) {
                continue;
            }
            let html = self.html;
            if html {
                let name = &self.buf[start + 1..end];
                self.raw = ["script", "style", "textarea", "noscript", "template"].into_iter().find(|r| name.len() >= r.len() && name[..r.len()].eq_ignore_ascii_case(r.as_bytes()) && !name.get(r.len()).is_some_and(u8::is_ascii_alphanumeric));
            }
            return Some(token(String::from_utf8_lossy(&self.buf[start + 1..end]), html));
        }
    }

    fn raw_end(&mut self, until: &str) -> usize {
        let mut from = self.at;
        while let Some(i) = self.seek(from, b"</") {
            while self.buf.len() < i + 2 + until.len() && self.fill() {}
            if self.buf.get(i + 2..i + 2 + until.len()).is_some_and(|n| n.eq_ignore_ascii_case(until.as_bytes())) {
                return i;
            }
            from = i + 2;
        }
        self.buf.len()
    }

    /// The element whose start was just read, with all that is in it.
    pub fn tree(&mut self, first: Node, empty: bool) -> Node {
        let mut open = vec![first];
        if empty {
            return open.remove(0);
        }
        let (mut left, mut too_deep) = (MOST_NODES, 0);
        while let Some(token) = self.next() {
            match token {
                Token::Open(tag) if tag.empty => {
                    let node = Node::of(&tag);
                    if too_deep == 0 && left > 0 {
                        left -= 1;
                        open.last_mut().expect("the first").kids.push(node);
                    }
                }
                Token::Open(_) if too_deep > 0 || open.len() >= DEEP => too_deep += 1,
                Token::Open(tag) => open.push(Node::of(&tag)),
                Token::Close(_) if too_deep > 0 => too_deep -= 1,
                Token::Close(name) => {
                    // An end without a start is ignored; a missing end is made up for.
                    let Some(at) = open.iter().rposition(|n| *n.name == *name) else { continue };
                    while open.len() > at.max(1) {
                        let done = open.pop().expect("more than one");
                        if left > 0 {
                            left -= 1;
                            open.last_mut().expect("the first").kids.push(done);
                        }
                    }
                    if at == 0 {
                        break;
                    }
                }
                Token::Text(t) => if too_deep == 0 && left > 0 {
                    left -= 1;
                    open.last_mut().expect("the first").kids.push(Node::text(&t));
                }
            }
        }
        while open.len() > 1 {
            let done = open.pop().expect("more than one");
            open.last_mut().expect("the first").kids.push(done);
        }
        open.remove(0)
    }

    /// The whole document as a tree, from its first element on.
    pub fn root(mut self) -> Node {
        while let Some(token) = self.next() {
            if let Token::Open(tag) = token {
                let (node, empty) = (Node::of(&tag), tag.empty);
                return self.tree(node, empty);
            }
        }
        Node::default()
    }
}

fn token(inside: Cow<'_, str>, html: bool) -> Token<'_> {
    // Owned text is only met in damaged files, so copying there costs nothing that matters.
    let cut = |from: usize, to: usize| match &inside {
        Cow::Borrowed(s) => Cow::Borrowed(&s[from..to]),
        Cow::Owned(s) => Cow::Owned(s[from..to].to_owned()),
    };
    let closing = inside.starts_with('/');
    let from = usize::from(closing);
    let end = inside[from..].find(|c: char| c.is_whitespace() || c == '/').map_or(inside.len(), |i| i + from);
    let start = from + inside[from..end].rfind(':').map_or(0, |i| i + 1);
    let mut name = cut(start, end);
    if html && name.bytes().any(|b| b.is_ascii_uppercase()) {
        name = name.to_ascii_lowercase().into();
    }
    if closing { Token::Close(name) } else { Token::Open(Tag { name, empty: inside.ends_with('/'), rest: cut(end, inside.len()) }) }
}

#[derive(Clone, Debug, Default)]
pub struct Node {
    /// Without its prefix; empty for text.
    pub name: Box<str>,
    pub attrs: Vec<(Box<str>, Box<str>)>,
    pub kids: Vec<Node>,
    pub said: Box<str>,
}

impl Node {
    pub fn of(tag: &Tag) -> Node {
        let attrs = tag.attributes().filter(|a| !a.0.is_empty() && !a.0.starts_with("xmlns")).take(500).map(|(n, v)| (n.into(), unescape(v).into())).collect();
        Node { name: (*tag.name).into(), attrs, ..Node::default() }
    }

    pub fn text(text: &str) -> Node {
        Node { said: text.into(), ..Node::default() }
    }

    pub fn is_text(&self) -> bool {
        self.name.is_empty()
    }

    /// By its full name, or else by its name without the prefix.
    pub fn attr(&self, name: &str) -> Option<&str> {
        let found = self.attrs.iter().find(|a| *a.0 == *name).or_else(|| self.attrs.iter().find(|a| local(&a.0) == name));
        found.map(|a| &*a.1)
    }

    pub fn num(&self, name: &str) -> Option<f32> {
        self.attr(name)?.trim().parse::<f32>().ok().filter(|n| n.is_finite())
    }

    pub fn int(&self, name: &str) -> Option<i64> {
        self.attr(name)?.trim().parse().ok()
    }

    pub fn kid(&self, name: &str) -> Option<&Node> {
        self.kids.iter().find(|k| *k.name == *name)
    }

    /// Down a path of names.
    pub fn at(&self, path: &[&str]) -> Option<&Node> {
        path.iter().try_fold(self, |node, name| node.kid(name))
    }

    pub fn each<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> {
        self.kids.iter().filter(move |k| *k.name == *name)
    }

    /// "val" of a child.
    pub fn val(&self, name: &str) -> Option<&str> {
        self.kid(name)?.attr("val")
    }

    /// The first of this name anywhere below.
    pub fn find(&self, name: &str) -> Option<&Node> {
        self.kids.iter().find_map(|k| if *k.name == *name { Some(k) } else { k.find(name) })
    }

    /// Everything written below.
    pub fn all_text(&self) -> String {
        fn walk(node: &Node, out: &mut String) {
            out.push_str(&node.said);
            node.kids.iter().for_each(|k| walk(k, out));
        }
        let mut out = String::new();
        walk(self, &mut out);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trees_from_good_and_bad_markup() {
        let read = |s: &str| Markup::new(s.as_bytes()).root();
        let n = read("<?xml version='1.0'?><!-- a > b --><w:a w:x=\"1 > 0\" y='&lt;&#65;'><w:b/>t&amp;u<![CDATA[<raw>]]></w:a>");
        assert_eq!((&*n.name, n.attr("x"), n.attr("y"), n.all_text()), ("a", Some("1 > 0"), Some("<A"), "t&u<raw>".into()));
        let n = read("<a><b><c>one</b>two</a>");
        assert_eq!((n.all_text().as_str(), n.kids.len()), ("onetwo", 2));
        for odd in ["", "<", "<a", "<a b", "<a b='", "<a><", "</a>", "<a></b></a>", "<!--", "<![CDATA[x", "<a =b ==>", "<a/ >", "\u{0}<a>\u{fffd}", "<:>"] {
            read(odd);
        }
        let deep = "<a>".repeat(100_000);
        read(&deep);
    }

    #[test]
    fn scripts_are_not_markup() {
        let mut m = Markup::html("<P CLASS=x>a<script>if (a<b) '</p>'</script >b".as_bytes());
        let mut seen = vec![];
        while let Some(t) = m.next() {
            seen.push(match t {
                Token::Open(t) => format!("+{}", t.name),
                Token::Close(n) => format!("-{n}"),
                Token::Text(t) => t.into_owned(),
            });
        }
        assert_eq!(seen, ["+p", "a", "+script", "if (a<b) '</p>'", "-script", "b"]);
    }
}
