//! Data with names in it, such as JSON, YAML, TOML, XML and property lists, as a tree whose parts know where in the
//! text they stand.

pub mod ini;
mod markup;
pub mod plist;
mod toml;
mod yaml;

use super::json::{self, Place};
use crate::t;
use std::fmt::Write;
use std::ops::Range;
use std::sync::Arc;

/// Larger text is not made into a tree. JSON is only read where it is unfolded; the others as a whole.
const LARGEST_JSON: u64 = 512 << 20;
const LARGEST: u64 = 48 << 20;
/// Parts of a tree that is read as a whole. Each takes about 120 bytes.
const MOST: usize = 2_000_000;
/// Characters of a value in its row.
const ROW: usize = 200;

/// A mistake in the text.
#[derive(Clone, Debug, PartialEq)]
pub struct Flaw {
    pub at: usize,
    pub what: String,
}

impl Flaw {
    /// Line and column, counted from 1.
    pub fn place(&self, text: &[u8]) -> (usize, usize) {
        let before = &text[..self.at.min(text.len())];
        let start = memchr::memrchr(b'\n', before).map_or(0, |n| n + 1);
        (memchr::memchr_iter(b'\n', before).count() + 1, String::from_utf8_lossy(&before[start..]).chars().count() + 1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Object,
    List,
    Text,
    Number,
    /// true, false, null.
    Word,
    /// A name and what it stands for, as an attribute of XML.
    Side,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    /// The flag: with comments and what else people allow themselves.
    Json(bool),
    /// A value on each line.
    Lines,
    Yaml,
    Toml,
    Xml,
    Plist,
    /// Groups of settings.
    Ini,
}

impl Form {
    /// By the name of the file, in any case.
    pub fn of(name: &str) -> Option<Form> {
        let name = name.to_lowercase();
        Some(match name.rsplit_once('.').map_or("", |(_, e)| e) {
            // Tools that read these take comments, and people write them.
            "json" if name.starts_with("tsconfig") || name.starts_with("jsconfig") || name.starts_with('.') => Form::Json(true),
            "json" | "geojson" | "webmanifest" | "ipynb" | "har" | "topojson" | "avsc" => Form::Json(false),
            "jsonc" | "json5" | "code-workspace" => Form::Json(true),
            "jsonl" | "ndjson" => Form::Lines,
            "yaml" | "yml" => Form::Yaml,
            "toml" => Form::Toml,
            "plist" => Form::Plist,
            "xml" | "xsd" | "xsl" | "xslt" | "rss" | "atom" | "opml" | "kml" | "gpx" | "wsdl" | "csproj" | "ui" | "resx" | "xliff" | "dae" => Form::Xml,
            "ini" | "desktop" | "directory" | "service" | "socket" | "timer" | "mount" | "automount" | "target" | "path" | "slice" | "container" | "nmconnection" | "gitconfig" | "editorconfig" | "properties" | "flatpakrepo" => Form::Ini,
            _ if matches!(name.as_str(), "cargo.lock" | "poetry.lock" | "uv.lock" | "pipfile") => Form::Toml,
            _ if matches!(name.as_str(), ".prettierrc" | ".babelrc" | ".eslintrc") => Form::Json(true),
            _ => return None,
        })
    }

    pub fn largest(self) -> u64 {
        if matches!(self, Form::Json(_) | Form::Lines) { LARGEST_JSON } else { LARGEST }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Key {
    Name(String),
    /// Counted from 0.
    Number(usize),
}

/// One part of the tree, for its row.
#[derive(Clone, Debug)]
pub struct Item {
    pub key: Key,
    pub what: What,
    /// The value, or the beginning of it.
    pub text: String,
    /// There may be more inside.
    pub folds: bool,
    pub id: u32,
    /// Where it stands in the text, with its name.
    pub at: Range<usize>,
}

struct Node {
    key: Key,
    what: What,
    text: String,
    at: Range<usize>,
    kids: Vec<u32>,
    above: u32,
}

/// Builds the trees that are read as a whole.
struct Nodes {
    all: Vec<Node>,
    /// Some were left out.
    full: bool,
}

impl Nodes {
    fn new() -> Self {
        Nodes { all: vec![Node { key: Key::Number(0), what: What::Object, text: String::new(), at: 0..0, kids: vec![], above: 0 }], full: false }
    }

    fn add(&mut self, above: u32, key: Key, what: What, text: String, at: Range<usize>) -> Option<u32> {
        if self.all.len() >= MOST {
            self.full = true;
            return None;
        }
        let id = self.all.len() as u32;
        self.all.push(Node { key, what, text, at, kids: vec![], above });
        self.all[above as usize].kids.push(id);
        Some(id)
    }
}

enum Inner {
    Json { text: Arc<[u8]>, loose: bool, lines: bool },
    Nodes(Nodes),
}

pub struct Tree {
    form: Form,
    inner: Inner,
    pub flaw: Option<Flaw>,
}

/// The parts right inside of another one.
pub struct Kids {
    /// JSON only: they are read out of the text when they are shown.
    places: Vec<Place>,
    ids: Vec<u32>,
    named: bool,
}

impl Kids {
    pub fn len(&self) -> usize {
        self.places.len() + self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The root of a tree.
pub const TOP: u32 = u32::MAX;

fn short(text: &str) -> String {
    let mut out = String::new();
    let mut space = false;
    let mut count = 0;
    for c in text.chars() {
        if count >= ROW {
            out.push('…');
            break;
        }
        if c.is_whitespace() || c.is_control() {
            space = !out.is_empty();
            continue;
        }
        if std::mem::take(&mut space) {
            out.push(' ');
        }
        out.push(c);
        count += 1;
    }
    out
}

impl Tree {
    /// Blocks for as long as it takes to look at all of the text.
    pub fn read(text: Arc<[u8]>, form: Form) -> Tree {
        let (inner, flaw) = match form {
            Form::Json(loose) => {
                let flaw = json::check(&text, loose);
                (Inner::Json { text, loose, lines: false }, flaw)
            }
            Form::Lines => {
                let mut flaw = None;
                json::lines(&text, &mut |p| {
                    flaw = json::check(&text[p.start as usize..p.end as usize], false).map(|f| Flaw { at: f.at + p.start as usize, ..f });
                    flaw.is_none()
                });
                (Inner::Json { text, loose: false, lines: true }, flaw)
            }
            _ => {
                let text = String::from_utf8_lossy(&text);
                let (nodes, flaw) = match form {
                    Form::Yaml => yaml::read(&text),
                    Form::Toml => toml::read(&text),
                    Form::Ini => (ini::read(&text), None),
                    Form::Plist => markup::read(&text, true),
                    _ => markup::read(&text, false),
                };
                let full = nodes.full.then(|| Flaw { at: 0, what: t!("This is too large to be shown whole").into() });
                (Inner::Nodes(nodes), flaw.or(full))
            }
        };
        Tree { form, inner, flaw }
    }

    /// Blocks: for JSON it goes through all of the text of that part.
    pub fn kids(&self, of: u32) -> Kids {
        match &self.inner {
            Inner::Nodes(nodes) => Kids { places: vec![], ids: nodes.all.get(if of == TOP { 0 } else { of as usize }).map_or(vec![], |n| n.kids.clone()), named: true },
            Inner::Json { text, loose, lines } => {
                let mut places = vec![];
                let mut add = |p| {
                    places.push(p);
                    true
                };
                if of != TOP {
                    json::inside(text, of as usize, *loose, &mut add);
                    return Kids { places, ids: vec![], named: text.get(of as usize) == Some(&b'{') };
                }
                if *lines {
                    json::lines(text, &mut add);
                } else {
                    let start = self.first();
                    // One plain value is the only thing there is.
                    if matches!(json::what(text, start), What::Object | What::List) {
                        return self.kids(start as u32);
                    }
                    if start < text.len() {
                        add(Place { from: start as u32, named: start as u32, start: start as u32, end: text.len() as u32 });
                    }
                }
                Kids { places, ids: vec![], named: false }
            }
        }
    }

    /// Where the value of a JSON text begins.
    fn first(&self) -> usize {
        let Inner::Json { text, loose, .. } = &self.inner else { return 0 };
        let begin = if text.starts_with(b"\xef\xbb\xbf") { 3 } else { 0 };
        json::over_space(text, begin, *loose)
    }

    /// One of the parts, for its row. Cheap.
    pub fn item(&self, kids: &Kids, i: usize) -> Option<Item> {
        match &self.inner {
            Inner::Nodes(nodes) => {
                let id = *kids.ids.get(i)?;
                let n = nodes.all.get(id as usize)?;
                Some(Item { key: n.key.clone(), what: n.what, text: short(&n.text), folds: !n.kids.is_empty(), id, at: n.at.clone() })
            }
            Inner::Json { text, .. } => {
                let p = kids.places.get(i)?;
                let key = if kids.named { Key::Name(json::plain(&String::from_utf8_lossy(&text[json::within(p.from..p.named, text)]))) } else { Key::Number(i) };
                let value = json::within(p.start..p.end, text);
                let what = json::what(text, value.start);
                let head = String::from_utf8_lossy(&text[value.start..value.end.min(value.start + 4 * ROW)]);
                let shown = if what == What::Text { short(&json::plain(&head)) } else { short(&head) };
                Some(Item { key, what, text: shown, folds: matches!(what, What::Object | What::List) && value.len() > 2, id: p.start, at: p.from as usize..value.end })
            }
        }
    }

    /// All of a value: a text without quotes, anything else as it is written.
    pub fn value(&self, item: &Item, source: &[u8]) -> String {
        match &self.inner {
            Inner::Nodes(nodes) => match nodes.all.get(item.id as usize) {
                Some(n) if n.kids.is_empty() => n.text.clone(),
                _ => String::from_utf8_lossy(&source[item.at.start.min(source.len())..item.at.end.min(source.len())]).into(),
            },
            Inner::Json { text, .. } => {
                let raw = String::from_utf8_lossy(&text[item.id as usize..item.at.end]);
                if item.what == What::Text { json::plain(&raw) } else { raw.into() }
            }
        }
    }

    /// The parts that hold this place of the text, from the outside in: the number of each in the one around it, and
    /// itself. Blocks.
    pub fn at(&self, place: usize) -> Vec<(usize, Item)> {
        let mut out: Vec<(usize, Item)> = vec![];
        let mut of = TOP;
        loop {
            let kids = self.kids(of);
            let i = match &self.inner {
                Inner::Json { .. } => kids.places.partition_point(|p| p.end as usize <= place),
                // The tables of TOML and the text of XML come in any order.
                Inner::Nodes(nodes) => {
                    let holds = |id: &u32| nodes.all.get(*id as usize).is_some_and(|n| n.at.contains(&place));
                    kids.ids.iter().rposition(holds).unwrap_or(usize::MAX)
                }
            };
            let Some(item) = self.item(&kids, i).filter(|item| item.at.start <= place) else { return out };
            of = item.id;
            let folds = item.folds;
            out.push((i, item));
            if !folds || out.len() > 1000 {
                return out;
            }
        }
    }

    /// `$.a[3].b`, or `/a/b[2]/@c` for XML.
    pub fn path<'a>(&self, keys: impl Iterator<Item = &'a Item>) -> String {
        if self.form == Form::Xml {
            let mut out = String::new();
            for item in keys {
                match &item.key {
                    Key::Name(name) if item.what == What::Side => _ = write!(out, "/@{name}"),
                    Key::Name(name) => _ = write!(out, "/{name}{}", self.nth(item)),
                    Key::Number(_) => out.push_str("/text()"),
                }
            }
            return out;
        }
        let mut out = String::from("$");
        for item in keys {
            match &item.key {
                Key::Number(n) => _ = write!(out, "[{n}]"),
                Key::Name(name) if !name.is_empty() && !name.starts_with(|c: char| c.is_numeric()) && name.chars().all(|c| c.is_alphanumeric() || c == '_') => _ = write!(out, ".{name}"),
                Key::Name(name) => _ = write!(out, "[{}]", json::quoted(name)),
            }
        }
        // Nobody asks for a setting of a unit with a sign for the root.
        if self.form == Form::Ini { out.trim_start_matches("$.").into() } else { out }
    }

    /// "[2]" for the second of several elements with one name.
    fn nth(&self, item: &Item) -> String {
        let Inner::Nodes(nodes) = &self.inner else { return String::new() };
        let Some(node) = nodes.all.get(item.id as usize) else { return String::new() };
        let same: Vec<u32> = nodes.all[node.above as usize].kids.iter().copied().filter(|k| nodes.all[*k as usize].key == node.key && nodes.all[*k as usize].what != What::Side).collect();
        if same.len() < 2 { String::new() } else { format!("[{}]", same.iter().position(|k| *k == item.id).map_or(1, |i| i + 1)) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tree as text: two spaces for each step in.
    fn drawn(text: &str, form: Form) -> (String, Option<Flaw>) {
        fn go(tree: &Tree, of: u32, depth: usize, out: &mut String) {
            let kids = tree.kids(of);
            for i in 0..kids.len() {
                let item = tree.item(&kids, i).unwrap();
                let key = match &item.key { Key::Name(n) => n.clone(), Key::Number(n) => n.to_string() };
                let _ = writeln!(out, "{}{key}{}", "  ".repeat(depth), if item.folds { String::new() } else { format!("={}", item.text) });
                if item.folds {
                    go(tree, item.id, depth + 1, out);
                }
            }
        }
        let tree = Tree::read(text.as_bytes().into(), form);
        let mut out = String::new();
        go(&tree, TOP, 0, &mut out);
        (out, tree.flaw)
    }

    fn path_at(text: &str, form: Form, of: &str) -> String {
        let tree = Tree::read(text.as_bytes().into(), form);
        let found = tree.at(text.find(of).unwrap());
        tree.path(found.iter().map(|f| &f.1))
    }

    #[test]
    fn json() {
        let text = r#" {"a": [1, {"b c": "x\ny", "d": {}}], "e": null}"#;
        assert_eq!(drawn(text, Form::Json(false)), ("a\n  0=1\n  1\n    b c=x y\n    d={}\ne=null\n".into(), None));
        assert_eq!(path_at(text, Form::Json(false), "x\\n"), r#"$.a[1]["b c"]"#);
        assert_eq!(path_at(text, Form::Json(false), "null"), "$.e");
        let lines = "{\"a\":1}\n\n[2]\n{\"a\":}\n";
        let (tree, flaw) = drawn(lines, Form::Lines);
        assert_eq!(tree.lines().take(4).collect::<Vec<_>>(), ["0", "  a=1", "1", "  0=2"]);
        assert_eq!(flaw.unwrap().place(lines.as_bytes()), (4, 6));
        assert_eq!(drawn("5", Form::Json(false)).0, "0=5\n");
        let tree = Tree::read(text.as_bytes().into(), Form::Json(false));
        let at = tree.at(text.find("x\\n").unwrap());
        assert_eq!(tree.value(&at[2].1, text.as_bytes()), "x\ny");
        assert_eq!(tree.value(&at[1].1, text.as_bytes()), r#"{"b c": "x\ny", "d": {}}"#);
    }

    #[test]
    fn settings() {
        let text = "# x\n[Unit]\nAfter=a.target \\\n  b.target\n\n[Service]\nExecStart = /bin/x -a=b\nPrivateTmp=yes\nLast=\\";
        assert_eq!(drawn(text, Form::Ini), ("Unit\n  After=a.target b.target\nService\n  ExecStart=/bin/x -a=b\n  PrivateTmp=yes\n  Last=\n".into(), None));
        assert_eq!(path_at(text, Form::Ini, "yes"), "Service.PrivateTmp");
        assert!(ini::meaning("ExecStart").is_some() && ini::meaning("Name[de]").is_none());
    }

    #[test]
    fn yaml() {
        let text = "# hi\nname: é app\non:\n  push: [main, dev]\nsteps:\n  - run: |\n      a\n      b\n  - uses: \"x\"\nempty:\nref: &r {k: 1}\nagain: *r\n";
        assert_eq!(drawn(text, Form::Yaml).0, "name=é app\non\n  push\n    0=main\n    1=dev\nsteps\n  0\n    run=a b\n  1\n    uses=x\nempty=\nref\n  k=1\nagain=*r\n");
        assert_eq!(path_at(text, Form::Yaml, "dev]"), "$.on.push[1]");
        assert_eq!(path_at(text, Form::Yaml, "\"x\""), "$.steps[1].uses");
        assert_eq!(drawn("a: 1\n---\nb: 2\n", Form::Yaml).0, "0\n  a=1\n1\n  b=2\n");
        let (_, flaw) = drawn("a: 1\nb: [1, 2\nc: 3\n", Form::Yaml);
        assert!(flaw.unwrap().place(b"a: 1\nb: [1, 2\nc: 3\n").0 >= 2);
    }

    #[test]
    fn toml() {
        let text = "z = 1\n[b.c]\nx = \"y\" # no\n[[p]]\nn = 1.5\n[[p]]\nn = 1979-05-27\n";
        assert_eq!(drawn(text, Form::Toml).0, "z=1\nb\n  c\n    x=y\np\n  0\n    n=1.5\n  1\n    n=1979-05-27\n");
        assert_eq!(path_at(text, Form::Toml, "1979"), "$.p[1].n");
        assert_eq!(path_at(text, Form::Toml, "\"y\""), "$.b.c.x");
        assert_eq!(drawn("a = 1\nb = \n", Form::Toml).1.unwrap().place(b"a = 1\nb = \n").0, 2);
    }

    #[test]
    fn xml() {
        let text = "<?xml version=\"1.0\"?>\n<!-- <x> -->\n<a k=\"1 &amp; 2\"><b>é</b><b/><c><![CDATA[<]]></c>tail</a>\n";
        assert_eq!(drawn(text, Form::Xml), ("a\n  k=1 & 2\n  b=é\n  b=\n  c=<\n  0=tail\n".into(), None));
        assert_eq!(path_at(text, Form::Xml, "é"), "/a/b[1]");
        assert_eq!(path_at(text, Form::Xml, "1 &"), "/a/@k");
        for (bad, line) in [("<a>\n<b></a>", 2), ("<a>", 1), ("<a>\n</a>\n<", 3), ("x", 1), ("<a b=c/>", 1), ("<a></a></a>", 1)] {
            assert_eq!(drawn(bad, Form::Xml).1.unwrap_or_else(|| panic!("{bad}")).place(bad.as_bytes()).0, line, "{bad}");
        }
        let list = "<plist version=\"1.0\"><dict><key>A</key><array><integer>5</integer><true/></array><key>B</key><string>x</string></dict></plist>";
        assert_eq!(drawn(list, Form::Plist), ("A\n  0=5\n  1=true\nB=x\n".into(), None));
        assert_eq!(path_at(list, Form::Plist, "5<"), "$.A[0]");
    }

    #[test]
    fn broken_text_breaks_nothing() {
        let samples = [
            (Form::Json(true), r#"{"a":[1,{"b":"\u00e9"}],c:'x',/*y*/}"#), (Form::Lines, "{\"a\":1}\n[1,2]\n"), (Form::Yaml, "a: &x\n - {b: [1, 'é']}\n - |\n  t\n? k\n: *x\n--- !t\n"),
            (Form::Toml, "a.b=[1,{c='é'}]\n[[d]]\ne=\"\"\"x\"\"\"\n"), (Form::Xml, "<!DOCTYPE a [<!ENTITY x \"y\">]><a b='é'>&x;<![CDATA[z]]><c/></a>"), (Form::Plist, "<plist><dict><key>é</key><array><date>x</date></array></dict></plist>"),
        ];
        let mut seed = 3u32;
        for (form, text) in samples {
            for cut in (0..=text.len()).filter(|i| text.is_char_boundary(*i)) {
                drawn(&text[..cut], form);
                drawn(&text[cut..], form);
                let mut noise = text.as_bytes().to_vec();
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                let at = (seed >> 8) as usize % noise.len();
                noise[at] = b"<>{}[]\"':,&\n-"[(seed >> 20) as usize % 13];
                let tree = Tree::read(noise.clone().into(), form);
                (0..noise.len()).step_by(3).for_each(|p| _ = tree.path(tree.at(p).iter().map(|i| &i.1)));
            }
        }
        let deep = "[".repeat(200_000);
        for form in [Form::Json(false), Form::Yaml, Form::Toml] {
            assert!(Tree::read(deep.as_bytes().into(), form).flaw.is_some(), "{form:?}");
        }
        Tree::read("<a>".repeat(200_000).as_bytes().into(), Form::Xml);
    }
}
