//! Web pages, the chapters of books, and markdown on its way through HTML. Only what the page itself
//! holds or what lies beside it on the disk is shown: nothing comes from the network, no script runs.

use super::css::{self, Sheet};
use super::markup::{Markup, Node, Token};
use super::shape::Shape;
use super::*;

const VOID: [&str; 14] = ["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];
const BLOCKS: [&str; 41] = [
    "html", "body", "p", "div", "section", "article", "header", "footer", "main", "nav", "aside", "h1", "h2", "h3", "h4", "h5", "h6", "ul", "ol", "li", "dl", "dt", "dd", "blockquote", "pre", "table", "hr", "figure", "figcaption", "form", "address", "details", "summary",
    "center", "caption", "fieldset", "legend", "hgroup", "menu", "dir", "noscript",
];

/// The tree of a page, with the ends that HTML lets one leave out.
pub fn tree(text: &[u8], xml: bool) -> Node {
    let mut markup = Markup::html(text);
    let mut open = vec![Node { name: "html".into(), ..Node::default() }];
    let mut left = 2_000_000usize;
    fn shut(open: &mut Vec<Node>, to: usize) {
        while open.len() > to.max(1) {
            let done = open.pop().expect("more than one");
            open.last_mut().expect("the root").kids.push(done);
        }
    }
    while let Some(token) = markup.next() {
        left = left.saturating_sub(1);
        if left == 0 {
            break;
        }
        match token {
            Token::Text(t) => open.last_mut().expect("the root").kids.push(Node::text(&t)),
            Token::Open(tag) => {
                let name = &*tag.name;
                if matches!(name, "html" | "body") && open.iter().any(|n| *n.name == *name) {
                    let attrs = Node::of(&tag).attrs;
                    open.iter_mut().filter(|n| *n.name == *name).for_each(|n| n.attrs.extend(attrs.iter().cloned()));
                    continue;
                }
                // An open one of these ends where the next begins, but not beyond the box around it.
                let (ends, wall): (&[&str], &[&str]) = match name {
                    "li" => (&["li"], &["ul", "ol", "menu", "dir"]),
                    "dt" | "dd" => (&["dt", "dd"], &["dl"]),
                    "tr" => (&["tr", "td", "th"], &["table"]),
                    "td" | "th" => (&["td", "th"], &["tr", "table"]),
                    "tbody" | "thead" | "tfoot" => (&["tbody", "thead", "tfoot", "tr", "td", "th", "caption", "colgroup"], &["table"]),
                    "option" => (&["option"], &["select"]),
                    "body" => (&["head"], &[]),
                    n if BLOCKS.contains(&n) => (&["p"], &["td", "th", "li", "div", "table", "blockquote", "section", "article", "figure", "dd"]),
                    _ => (&[], &[]),
                };
                if !ends.is_empty() && !xml {
                    let floor = open.iter().rposition(|n| wall.contains(&&*n.name)).map_or(1, |i| i + 1);
                    if let Some(at) = open[floor.min(open.len())..].iter().position(|n| ends.contains(&&*n.name)) {
                        shut(&mut open, floor + at);
                    }
                }
                let node = Node::of(&tag);
                if VOID.contains(&&*node.name) || xml && tag.empty || open.len() >= 160 {
                    open.last_mut().expect("the root").kids.push(node);
                } else {
                    open.push(node);
                }
            }
            Token::Close(name) => {
                if name == "p" && !open.iter().any(|n| &*n.name == "p") {
                    continue;
                }
                if let Some(at) = open.iter().rposition(|n| *n.name == *name) {
                    // A stray "</b>" does not end the table it stands in.
                    let wall = open.iter().rposition(|n| matches!(&*n.name, "table" | "td" | "th")).unwrap_or(0);
                    if at >= wall || matches!(&*name, "table" | "tr" | "tbody" | "thead" | "tfoot" | "body" | "html" | "div") {
                        shut(&mut open, at);
                    }
                }
            }
        }
    }
    shut(&mut open, 1);
    open.remove(0)
}

/// Text in whatever encoding the page says or seems to have.
pub fn decode(bytes: &[u8]) -> String {
    if let Some((e, _)) = encoding_rs::Encoding::for_bom(bytes) {
        return e.decode(bytes).0.into_owned();
    }
    let head = &bytes[..bytes.len().min(4096)];
    let named = memchr::memmem::find(head, b"charset=").map(|i| &head[i + 8..]).and_then(|r| {
        let r = r.strip_prefix(b"\"").unwrap_or(r);
        encoding_rs::Encoding::for_label(&r[..r.iter().position(|b| matches!(b, b'"' | b'\'' | b'>' | b' ' | b';' | b'/')).unwrap_or(r.len())])
    });
    match std::str::from_utf8(bytes) {
        Ok(text) => text.into(),
        Err(_) => named.filter(|e| *e != encoding_rs::UTF_8).unwrap_or(encoding_rs::WINDOWS_1252).decode(bytes).0.into_owned(),
    }
}

/// The whole file, if it is not too long for a page.
pub fn load(path: &Path, most: u64) -> Read<Vec<u8>> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).map_err(|_| Trouble::Missing)?;
    if file.metadata().map_err(|_| Trouble::Missing)?.len() > most {
        return Err(Trouble::TooLarge);
    }
    let mut out = vec![];
    file.take(most).read_to_end(&mut out).map_err(|_| Trouble::Missing)?;
    Ok(out)
}

pub fn page(path: &Path) -> Read<Doc> {
    let text = decode(&load(path, 64 << 20)?);
    let root = tree(text.as_bytes(), text.trim_start().starts_with("<?xml"));
    let mut writer = Writer::new("sans-serif", Files::Beside(path.parent().unwrap_or(Path::new("/")).into()));
    writer.styles(&root, "");
    writer.page(&root, "");
    let mut doc = writer.doc;
    doc.title = root.find("title").map(|t| t.all_text().trim().to_owned()).filter(|t| !t.is_empty());
    Ok(doc.finish(path))
}

pub fn markdown(path: &Path) -> Read<Doc> {
    let text = decode(&load(path, 32 << 20)?);
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let mut writer = Writer::new("sans-serif", Files::Beside(path.parent().unwrap_or(Path::new("/")).into()));
    writer.sheet.add(MARKDOWN);
    writer.slugs = true;
    let (front, body) = front_matter(&text);
    if !front.is_empty() {
        let rows: String = front.iter().map(|(k, v)| format!("<tr><th>{}</th><td>{}</td></tr>", escape(k), escape(v))).collect();
        writer.page(&tree(format!("<table class='front'>{rows}</table>").as_bytes(), false), "");
    }
    writer.page(&tree(flowing(body).as_bytes(), false), "");
    Ok(writer.doc.finish(path))
}

/// Markdown as a page.
pub fn flowing(body: &str) -> String {
    use pulldown_cmark::Options as O;
    let how = O::ENABLE_TABLES | O::ENABLE_FOOTNOTES | O::ENABLE_STRIKETHROUGH | O::ENABLE_TASKLISTS | O::ENABLE_GFM | O::ENABLE_HEADING_ATTRIBUTES;
    let mut html = String::with_capacity(body.len() * 3 / 2);
    pulldown_cmark::html::push_html(&mut html, pulldown_cmark::Parser::new_ext(body, how));
    // The number of a footnote stands in the line of its text.
    html.replace("</sup>\n<p>", "</sup> ")
}

pub const MARKDOWN: &str = "
    h1, h2 { border-bottom: 1px solid #d8dcde } table, th, td { border: 1px solid #d0d5d8; padding: 5px 11px } th { background: #f1f4f4 }
    .front th { text-align: left; background: #f1f4f4 } .front { font-size: 90% }
    .markdown-alert-note { border-left: 3px solid #2f76ba } .markdown-alert-tip { border-left: 3px solid #3f8a38 } .markdown-alert-important { border-left: 3px solid #7a4aa3 }
    .markdown-alert-warning { border-left: 3px solid #a0720f } .markdown-alert-caution { border-left: 3px solid #b23b2a }";

pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;")
}

/// The block of settings that some programs put above the text.
fn front_matter(text: &str) -> (Vec<(String, String)>, &str) {
    let Some((front, body)) = text.strip_prefix("---\n").and_then(|t| t.split_once("\n---\n")) else { return (vec![], text) };
    let mut out: Vec<(String, String)> = vec![];
    for line in front.lines().take(200) {
        match line.split_once(':') {
            Some((k, v)) if !k.starts_with([' ', '-', '#']) && !k.contains(' ') => out.push((k.into(), v.trim().trim_matches(['"', '\'']).into())),
            // Lists and longer values go on under their name.
            _ if line.starts_with([' ', '-']) && !out.is_empty() => {
                let value = &mut out.last_mut().expect("not empty").1;
                if !value.is_empty() {
                    value.push_str(", ");
                }
                value.push_str(line.trim().trim_start_matches("- "));
            }
            _ if line.trim().is_empty() || line.starts_with('#') => {}
            // A rule and a paragraph, not settings.
            _ => return (vec![], text),
        }
    }
    (out, body)
}

/// Where the pictures and styles of a page are.
pub enum Files {
    Beside(PathBuf),
    Book(Box<pack::Pack>),
    /// By the names in "cid:name". Nothing on the disk belongs to a letter, whatever it says.
    Parts(HashMap<String, Arc<[u8]>>),
}

#[derive(Clone)]
struct State {
    look: Look,
    para: ParaLook,
    pre: bool,
    /// How lists number their items; None for bullets.
    list: Vec<(Option<Numbers>, u32)>,
    code: Option<Arc<str>>,
    level: u8,
}

pub struct Writer {
    pub doc: Doc,
    pub files: Files,
    pub sheet: Sheet,
    /// Headings can be linked to by their words, as on GitHub.
    slugs: bool,
    used: HashMap<String, usize>,
    looks: Looks,
    base: State,
    now: Para,
    blocks: Vec<Block>,
    /// Space is waiting for a word to follow it.
    gap: bool,
    /// The margin that the next paragraph starts with.
    margin: f32,
    marker: Option<(String, bool)>,
    names: Vec<String>,
    /// Pictures that are only on the internet.
    pub missing: usize,
}

impl Writer {
    pub fn new(font: &str, files: Files) -> Self {
        let look = Look { font: font.into(), size: 12.0, ..Look::default() };
        let para = ParaLook { line: Spacing::Times(1.25), ..ParaLook::default() };
        Writer {
            doc: Doc { flowing: true, sections: vec![Section { margin: [54.0; 4], ..Section::default() }], ..Doc::default() },
            files,
            sheet: Sheet::default(),
            slugs: false,
            used: HashMap::new(),
            looks: Looks::default(),
            base: State { look, para, pre: false, list: vec![], code: None, level: 0 },
            now: Para::default(),
            blocks: vec![],
            gap: false,
            margin: 0.0,
            marker: None,
            names: vec![],
            missing: 0,
        }
    }

    /// The styles in a page and those it links to.
    pub fn styles(&mut self, root: &Node, part: &str) {
        fn walk<'a>(node: &'a Node, found: &mut Vec<&'a Node>) {
            for k in &node.kids {
                if &*k.name == "style" || &*k.name == "link" && k.attr("rel").is_some_and(|r| r.eq_ignore_ascii_case("stylesheet")) {
                    found.push(k);
                } else if !k.is_text() && &*k.name != "p" {
                    walk(k, found);
                }
            }
        }
        let mut found = vec![];
        walk(root, &mut found);
        for node in found.into_iter().take(40) {
            let text = match node.attr("href") {
                Some(link) => self.beside(part, link, 1 << 20, &["css"]).map(|b| decode(&b)),
                None => Some(node.all_text()),
            };
            self.sheet.add(&text.unwrap_or_default());
        }
    }

    fn local(&self, link: &str) -> Option<PathBuf> {
        let Files::Beside(dir) = &self.files else { return None };
        let link = link.split(['?', '#']).next()?;
        let link = String::from_utf8_lossy(&crate::wire::decode(link.as_bytes())).into_owned();
        let path = match link.split_once(':') {
            Some(("file", rest)) => PathBuf::from(rest.trim_start_matches("//")),
            Some(_) => return None,
            None if link.starts_with("//") => return None,
            None => dir.join(link),
        };
        path.metadata().ok().filter(|m| m.is_file()).map(|_| path)
    }

    fn beside(&mut self, part: &str, link: &str, most: u64, ends: &[&str]) -> Option<Vec<u8>> {
        if !ends.iter().any(|e| link.split(['?', '#']).next().is_some_and(|l| l.to_lowercase().ends_with(e))) {
            return None;
        }
        if let Some(path) = self.local(link) {
            return load(&path, most).ok();
        }
        let name = book_link(part, link);
        if let Files::Book(pack) = &mut self.files { pack.read(&name, most) } else { None }
    }

    /// Writes one page. `part` is its name in a book; links between pages start with it.
    pub fn page(&mut self, root: &Node, part: &str) {
        self.names.push(part.to_owned());
        let state = self.base.clone();
        self.walk(root, &state, &mut vec![], part);
        self.flush(&state);
        let blocks = std::mem::take(&mut self.blocks);
        self.doc.blocks.extend(blocks);
        // Places at the very end of a page lead to its last paragraph.
        let last = self.doc.paras.len().saturating_sub(1) as u32;
        for name in std::mem::take(&mut self.names) {
            self.doc.names.entry(name).or_insert(last);
        }
        self.margin = 0.0;
    }

    fn flush(&mut self, state: &State) {
        self.gap = false;
        let empty = self.now.text.trim_matches([LINE, ' ', '\n']).is_empty() && self.now.things.is_empty();
        if empty && self.marker.is_none() {
            self.now = Para::default();
            return;
        }
        let mut para = std::mem::take(&mut self.now);
        while para.text.ends_with(LINE) {
            // A break at the end of a paragraph breaks nothing.
            para.text.truncate(para.text.len() - LINE.len_utf8());
            let end = para.text.len() as u32;
            para.spans.iter_mut().for_each(|s| s.0 = s.0.min(end));
        }
        let mut look = state.para.clone();
        look.before = std::mem::take(&mut self.margin);
        if let Some((text, right)) = self.marker.take() {
            let look = self.looks.letters(Look { under: Under::None, back: None, link: None, ..state.look.clone() });
            para.marker = Some(Marker { text, look, right });
        }
        para.look = self.looks.para(look);
        para.level = state.level;
        para.code = state.code.clone();
        if para.spans.is_empty() {
            let look = self.looks.letters(state.look.clone());
            para.push("", &look);
        }
        self.place(para);
    }

    fn place(&mut self, para: Para) {
        let at = self.doc.paras.len() as u32;
        if self.slugs && para.level > 0 {
            let slug: String = para.text.trim().to_lowercase().chars().filter_map(|c| if c == ' ' { Some('-') } else { Some(c).filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_')) }).collect();
            let seen = self.used.entry(slug.clone()).or_insert(0);
            self.names.push(if *seen == 0 { format!("#{slug}") } else { format!("#{slug}-{seen}") });
            *seen += 1;
        }
        for name in std::mem::take(&mut self.names) {
            self.doc.names.entry(name).or_insert(at);
        }
        let block = self.doc.add(para);
        self.blocks.push(block);
    }

    fn words(&mut self, text: &str, state: &State) {
        let look = self.looks.letters(state.look.clone());
        if state.pre {
            for (i, line) in text.split('\n').enumerate() {
                if i > 0 {
                    self.now.push("\u{2028}", &look);
                }
                self.now.push(&line.replace('\t', "    "), &look);
            }
            return;
        }
        let mut out = String::with_capacity(text.len());
        let mut fresh = self.now.text.is_empty() || self.now.text.ends_with(LINE);
        for c in text.chars() {
            if c.is_ascii_whitespace() {
                self.gap = true;
            } else {
                if std::mem::take(&mut self.gap) && !fresh {
                    out.push(' ');
                }
                fresh = false;
                out.push(c);
            }
        }
        self.now.push(&out, &look);
        // Space at the end of a stretch stays with it, so that it is not underlined with the next.
        if self.gap && !fresh && !out.is_empty() {
            self.now.push(" ", &look);
            self.gap = false;
        }
    }

    fn walk<'n>(&mut self, node: &'n Node, state: &State, above: &mut Vec<&'n Node>, part: &str) {
        if above.len() > 200 {
            return;
        }
        above.push(node);
        for kid in &node.kids {
            if kid.is_text() {
                if self.gap && self.now.text.ends_with(' ') {
                    self.gap = false;
                }
                self.words(&kid.said, state);
            } else {
                self.element(kid, state, above, part);
            }
        }
        above.pop();
    }

    fn element<'n>(&mut self, node: &'n Node, around: &State, above: &mut Vec<&'n Node>, part: &str) {
        let name = &*node.name;
        if matches!(name, "head" | "script" | "style" | "template" | "title" | "select" | "textarea" | "video" | "audio" | "iframe" | "object" | "canvas" | "map" | "rp" | "rt") {
            return;
        }
        let mut state = around.clone();
        let size = around.look.size;
        let block = BLOCKS.contains(&name);
        // Top and bottom margins.
        let mut edge = (0.0, 0.0);
        let mut border: [Option<Border>; 4] = [None; 4];
        if block {
            // The fill of a box is not the fill of the boxes around it, but it does show through.
            state.para.first = 0.0;
        }
        match name {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let n = name.as_bytes()[1] - b'0';
                state.level = n;
                state.look.bold = true;
                state.look.size = 12.0 * [2.0, 1.5, 1.25, 1.1, 1.0, 0.9][n as usize - 1];
                state.para.keep_next = true;
                state.para.line = Spacing::Times(1.15);
                edge = (state.look.size * if n == 1 { 0.7 } else { 0.95 }, state.look.size * 0.45);
            }
            "p" | "dl" | "figure" | "address" => edge = (size * 0.85, size * 0.85),
            "ul" | "ol" | "menu" | "dir" => {
                if around.list.is_empty() {
                    edge = (size * 0.7, size * 0.7);
                }
                let numbers = (name == "ol").then(|| match node.attr("type") { Some("a") => Numbers::Lower, Some("A") => Numbers::Upper, Some("i") => Numbers::SmallRoman, Some("I") => Numbers::Roman, _ => Numbers::Plain });
                state.list.push((numbers, node.int("start").unwrap_or(1).clamp(0, 1 << 30) as u32));
                state.para.left += 24.0;
            }
            "blockquote" => {
                edge = (size * 0.85, size * 0.85);
                state.para.left += 18.0;
                border[3] = Some(Border { width: 2.5, colour: Some([200, 206, 204]), kind: Under::Single });
                state.look.colour = state.look.colour.or(Some([95, 107, 105]));
            }
            "dd" => state.para.left += 30.0,
            "dt" | "th" | "b" | "strong" | "summary" | "legend" => state.look.bold = true,
            "i" | "em" | "cite" | "var" | "dfn" => state.look.italic = true,
            "u" | "ins" => state.look.under = Under::Single,
            "s" | "del" | "strike" => state.look.strike = true,
            "sub" => state.look.rise = Rise::Sub,
            "sup" => state.look.rise = Rise::Super,
            "small" | "figcaption" => state.look.size *= 0.85,
            "big" => state.look.size *= 1.2,
            "mark" => state.look.back = Some([255, 236, 150]),
            "center" => state.para.align = Align::Centre,
            "code" | "kbd" | "samp" | "tt" => {
                state.look.font = "monospace".into();
                if !state.pre {
                    state.look.size *= 0.9;
                    state.look.back = Some([236, 240, 239]);
                }
            }
            "pre" => {
                edge = (size * 0.85, size * 0.85);
                state.pre = true;
                state.look.font = "monospace".into();
                state.look.size *= 0.88;
                state.para.fill = Some([243, 245, 245]);
                state.para.line = Spacing::Times(1.2);
                let class = node.kid("code").and_then(|c| c.attr("class")).unwrap_or_default();
                state.code = Some(class.split_whitespace().find_map(|c| c.strip_prefix("language-").or(c.strip_prefix("lang-"))).unwrap_or_default().into());
            }
            "font" => {
                state.look.colour = node.attr("color").and_then(css::colour).or(state.look.colour);
                if let Some(face) = node.attr("face") {
                    state.look.font = first_font(face);
                }
                if let Some(n) = node.int("size") {
                    state.look.size = 12.0 * [0.63, 0.82, 1.0, 1.13, 1.5, 2.0, 3.0][n.clamp(1, 7) as usize - 1];
                }
            }
            "a" => if let Some(link) = node.attr("href").map(str::trim).filter(|l| !l.is_empty() && !l.to_ascii_lowercase().starts_with("javascript:")) {
                state.look.link = Some(match (&self.files, link.strip_prefix('#')) {
                    (_, Some(place)) => format!("#{part}#{place}").into(),
                    (Files::Book(_), _) if !link.contains(':') => format!("#{}", book_link(part, link)).into(),
                    _ => link.into(),
                });
            },
            _ => {}
        }
        if let Some(a) = node.attr("align").filter(|_| block || matches!(name, "td" | "th")) {
            state.para.align = align(&a.to_lowercase()).unwrap_or(state.para.align);
        }
        let mut hidden = node.attr("hidden").is_some();
        let own = node.attr("style").unwrap_or_default();
        let ruled = self.sheet.says(node, above);
        for (key, value) in ruled.iter().flat_map(|r| css::pairs(r)).chain(css::pairs(own)) {
            style(key, value, &mut state, size, &mut edge, &mut border, block, &mut hidden);
        }
        if hidden {
            return;
        }
        for id in [node.attr("id"), node.attr("name").filter(|_| name == "a")].into_iter().flatten() {
            self.names.push(format!("{part}#{id}"));
        }
        match name {
            "br" => {
                self.gap = false;
                let look = self.looks.letters(state.look.clone());
                self.now.push("\u{2028}", &look);
                return;
            }
            "wbr" => return,
            "hr" => {
                self.flush(around);
                self.margin = 0.0;
                self.blocks.push(Block::Rule);
                return;
            }
            "img" | "image" => return self.picture(node, &state, part),
            "svg" => {
                // Covers of books are often a picture inside a drawing.
                if let Some(image) = node.find("image") {
                    self.picture(image, &state, part);
                }
                return;
            }
            "input" => {
                if node.attr("type") == Some("checkbox") {
                    let mark = if node.attr("checked").is_some() { "\u{2611}" } else { "\u{2610}" };
                    if self.marker.is_some() && self.now.text.is_empty() { self.marker = Some((mark.into(), false)) } else { self.words(mark, &state) }
                }
                return;
            }
            "table" => {
                self.flush(around);
                self.margin = self.margin.max(size * 0.85);
                let table = self.table(node, &state, above, part);
                if !table.rows.is_empty() {
                    self.space();
                    self.blocks.push(Block::Table(table.into()));
                }
                self.margin = size * 0.85;
                return;
            }
            _ => {}
        }
        if !block {
            return self.walk(node, &state, above, part);
        }
        self.flush(around);
        self.margin = self.margin.max(edge.0);
        if state.para.fill != around.para.fill || border.iter().any(Option::is_some) {
            state.para.within = Some((state.para.left, state.para.right));
        }
        for (slot, b) in state.para.borders.iter_mut().zip(border) {
            *slot = b.or(*slot);
        }
        if name == "li" {
            let (numbers, count) = around.list.last().copied().unwrap_or((None, 1));
            let at = node.int("value").map_or(count, |v| v.clamp(0, 1 << 30) as u32);
            let text = match numbers {
                Some(n) => format!("{}.", n.write(at)),
                None => ["•", "◦", "▪"][around.list.len().saturating_sub(1) % 3].to_owned(),
            };
            self.marker = Some((text, numbers.is_some()));
            state.para.first = if numbers.is_some() { -6.0 } else { -14.0 };
        }
        if matches!(name, "ol" | "ul" | "menu" | "dir") {
            above.push(node);
            for kid in &node.kids {
                if !kid.is_text() {
                    self.element(kid, &state, above, part);
                    if &*kid.name == "li" {
                        let last = state.list.last_mut().expect("just pushed");
                        last.1 = kid.int("value").map_or(last.1, |v| v.clamp(0, 1 << 30) as u32).saturating_add(1);
                    }
                }
            }
            above.pop();
        } else if name == "pre" {
            self.walk(node, &state, above, part);
            self.program(&state);
        } else {
            self.walk(node, &state, above, part);
            self.flush(&state);
        }
        // An item whose first child was a list still owns its bullet.
        if name == "li" {
            self.marker = None;
        }
        self.margin = self.margin.max(edge.1);
    }

    /// Program text gets a paragraph for each line, so that a long listing is not one long piece.
    fn program(&mut self, state: &State) {
        let para = std::mem::take(&mut self.now);
        let mut from = usize::from(para.text.starts_with(LINE)) * LINE.len_utf8();
        let end = para.text.trim_end_matches([LINE, ' ']).len();
        if end <= from {
            return;
        }
        let first = std::mem::take(&mut self.margin);
        let fill = self.looks.para(ParaLook { before: 0.0, ..state.para.clone() });
        let top = self.looks.para(ParaLook { before: first, ..state.para.clone() });
        let mut span = 0;
        for (i, line) in para.text[from..end].split(LINE).enumerate() {
            let to = from + line.len();
            let mut one = Para { look: if i == 0 { top.clone() } else { fill.clone() }, code: state.code.clone(), ..Para::default() };
            let mut at = from;
            while at < to {
                let (stop, look) = &para.spans[span.min(para.spans.len() - 1)];
                let cut = (*stop as usize).clamp(at, to);
                one.push(&para.text[at..cut], look);
                at = cut;
                if at < to {
                    if span + 1 >= para.spans.len() {
                        break;
                    }
                    span += 1;
                }
            }
            if one.spans.is_empty() {
                one.push("", para.look_at(from.min(para.text.len())));
            }
            from = to + LINE.len_utf8();
            self.place(one);
        }
    }

    /// The margin waiting above something that has none of its own.
    fn space(&mut self) {
        let height = std::mem::take(&mut self.margin);
        if height > 1.0 && !self.blocks.is_empty() {
            let look = self.looks.letters(Look { size: 1.0, ..self.base.look.clone() });
            let mut para = Para { look: self.looks.para(ParaLook { line: Spacing::Exact(height), ..ParaLook::default() }), ..Para::default() };
            para.push("", &look);
            let block = self.doc.add(para);
            self.blocks.push(block);
        }
    }

    fn picture(&mut self, node: &Node, state: &State, part: &str) {
        let look = self.looks.letters(state.look.clone());
        let alt = node.attr("alt").unwrap_or_default().trim().to_owned();
        let link = node.attr("src").or(node.attr("href")).unwrap_or_default().trim();
        let found: Option<(Source, Option<(f32, f32)>)> = if let Some(data) = link.strip_prefix("data:") {
            data.split_once("base64,").map(|(_, b)| crate::covers::base64(b.as_bytes()).unwrap_or_default()).filter(|b| b.len() > 16).map(|b| {
                let size = picture_size(&b);
                (Source::Bytes(b.into()), size)
            })
        } else if let (Files::Parts(parts), Some(id)) = (&self.files, link.strip_prefix("cid:")) {
            let id = String::from_utf8_lossy(&crate::wire::decode(id.as_bytes())).into_owned();
            parts.get(&id).map(|b| (Source::Bytes(b.clone()), picture_size(b)))
        } else if let Some(path) = self.local(link) {
            let size = imagesize::size(&path).ok().map(|s| (s.width as f32, s.height as f32)).or_else(|| picture_size(&load(&path, 4 << 20).ok()?));
            Some((Source::File(path), size))
        } else if let Files::Book(pack) = &mut self.files {
            let name = book_link(part, link);
            // The size stands near the start of every format.
            let mut head = vec![];
            pack.stream(&name, 256 << 10).map(|mut s| std::io::Read::read_to_end(&mut s, &mut head)).map(|_| (Source::Zip(name), picture_size(&head)))
        } else {
            None
        };
        let Some((source, real)) = found else {
            let dot = |name: &str| node.attr(name).is_some_and(|v| matches!(v.trim(), "0" | "1" | "0px" | "1px"));
            if ["http:", "https:", "//"].iter().any(|s| link.get(..s.len()).is_some_and(|l| l.eq_ignore_ascii_case(s))) && !(dot("width") && dot("height")) {
                self.missing += 1;
            }
            if !alt.is_empty() {
                let quiet = self.looks.letters(Look { italic: true, colour: Some([110, 120, 118]), ..state.look.clone() });
                self.now.push(&format!("[{alt}]"), &quiet);
            }
            return;
        };
        let real = real.filter(|r| r.0 > 0.0 && r.1 > 0.0).map(|r| (r.0 * 0.75, r.1 * 0.75));
        let styles = css::pairs(node.attr("style").unwrap_or_default());
        let said = |name: &str| styles.iter().find(|p| p.0 == name).map(|p| p.1).or(node.attr(name)).and_then(|v| css::length(v, state.look.size, 480.0)).filter(|v| *v > 0.0);
        let (w, h) = match (said("width"), said("height"), real) {
            (Some(w), Some(h), _) => (w, h),
            (Some(w), None, Some(r)) => (w, w * r.1 / r.0),
            (None, Some(h), Some(r)) => (h * r.0 / r.1, h),
            (_, _, Some(r)) => r,
            (w, h, None) => (w.unwrap_or(300.0), h.unwrap_or(200.0)),
        };
        if w < 2.0 && h < 2.0 {
            // A picture of one point tells a server that the page was read.
            return;
        }
        if std::mem::take(&mut self.gap) && !self.now.text.is_empty() {
            self.now.push(" ", &look);
        }
        let id = self.doc.picture(source);
        let shape = Shape { w: w.min(5000.0), h: h.min(5000.0), picture: Some(id), alt, link: state.look.link.clone(), ..Shape::default() };
        self.now.put(Thing::Shape(shape.into()), &look);
    }

    fn table<'n>(&mut self, node: &'n Node, state: &State, above: &mut Vec<&'n Node>, part: &str) -> Table {
        let mut out = Table { full: node.attr("width").is_some_and(|w| w.trim() == "100%"), indent: state.para.left, ..Table::default() };
        let line = node.int("border").filter(|b| *b > 0).map(|b| Border { width: (b as f32 * 0.75).min(4.0), colour: Some([150, 156, 154]), kind: Under::Single });
        let pad = node.num("cellpadding").map_or(3.0, |p| (p * 0.75).clamp(0.0, 40.0));
        let mut rows: Vec<(&Node, Option<&Node>)> = vec![];
        for k in &node.kids {
            match &*k.name {
                "tr" => rows.push((k, None)),
                "thead" | "tbody" | "tfoot" => rows.extend(k.each("tr").map(|r| (r, Some(k)))),
                "caption" => {
                    let state = State { para: ParaLook { align: Align::Centre, ..state.para.clone() }, ..state.clone() };
                    above.push(node);
                    self.walk(k, &state, above, part);
                    above.pop();
                    self.flush(&state);
                }
                _ => {}
            }
        }
        // How many more rows each column is taken by a cell from above.
        let mut taken: Vec<usize> = vec![];
        above.push(node);
        let plain = ParaLook { line: state.para.line, align: state.para.align, ..ParaLook::default() };
        for (row, group) in rows.into_iter().take(50_000) {
            let head = group.is_some_and(|g| &*g.name == "thead");
            let mut made = Row { head: head && out.rows.iter().all(|r| r.head), ..Row::default() };
            above.extend(group);
            above.push(row);
            let mut row_fill = None;
            for (key, value) in self.sheet.says(row, &above[..above.len() - 1]).iter().flat_map(|r| css::pairs(r)).chain(css::pairs(row.attr("style").unwrap_or_default())) {
                if key.starts_with("background") {
                    row_fill = css::colour(value).or(row_fill);
                }
            }
            row_fill = row.attr("bgcolor").and_then(css::colour).or(row_fill);
            let mut column = 0;
            for cell in row.kids.iter().filter(|k| matches!(&*k.name, "td" | "th")).take(256) {
                while taken.get(column).is_some_and(|t| *t > 0) {
                    column += 1;
                }
                let wide = cell.int("colspan").unwrap_or(1).clamp(1, 256) as usize;
                let tall = cell.int("rowspan").unwrap_or(1).clamp(1, 5000) as usize;
                let mut inner = State { para: plain.clone(), list: vec![], ..state.clone() };
                inner.para.left = 0.0;
                if &*cell.name == "th" {
                    inner.look.bold = true;
                    inner.para.align = Align::Centre;
                }
                inner.para.align = cell.attr("align").or(row.attr("align")).and_then(|a| align(&a.to_lowercase())).unwrap_or(inner.para.align);
                let mut edges = (0.0, 0.0);
                let mut borders = [line; 4];
                let mut hidden = false;
                let mut pads = [pad, pad.max(4.0), pad, pad.max(4.0)];
                let mut stand = match cell.attr("valign").or(row.attr("valign")) { Some("top") => Stand::Top, Some("bottom") => Stand::Bottom, _ => Stand::Middle };
                let size = inner.look.size;
                for (key, value) in self.sheet.says(cell, above).iter().flat_map(|r| css::pairs(r)).chain(css::pairs(cell.attr("style").unwrap_or_default())) {
                    match key {
                        "vertical-align" => stand = match value { "top" => Stand::Top, "bottom" => Stand::Bottom, _ => Stand::Middle },
                        "padding" => pads = sides(value, size).unwrap_or(pads),
                        _ => style(key, value, &mut inner, size, &mut edges, &mut borders, true, &mut hidden),
                    }
                }
                let fill = inner.para.fill.take().or(cell.attr("bgcolor").and_then(css::colour)).or(row_fill);
                inner.para.borders = [None; 4];
                let outside = (std::mem::take(&mut self.blocks), std::mem::take(&mut self.now), std::mem::take(&mut self.margin));
                self.gap = false;
                self.walk(cell, &inner, above, part);
                self.flush(&inner);
                let blocks = std::mem::replace(&mut self.blocks, outside.0);
                (self.now, self.margin) = (outside.1, outside.2);
                made.cells.push(TableCell { column, wide, tall, blocks, fill, borders, pad: pads.map(|p| p.clamp(0.0, 60.0)), stand });
                if taken.len() < column + wide {
                    taken.resize(column + wide, 0);
                }
                taken[column..column + wide].fill(tall);
                column += wide;
            }
            taken.iter_mut().for_each(|t| *t = t.saturating_sub(1));
            above.pop();
            if group.is_some() {
                above.pop();
            }
            out.rows.push(made);
        }
        above.pop();
        let rows = out.rows.len();
        for (i, row) in out.rows.iter_mut().enumerate() {
            row.cells.iter_mut().for_each(|c| c.tall = c.tall.min(rows - i));
        }
        let widest = out.rows.iter().flat_map(|r| &r.cells).map(|c| c.column + c.wide).max().unwrap_or(0).min(512);
        out.columns = vec![0.0; widest];
        out
    }
}

/// A link inside a book: the path of the part, "#" and the place in it.
pub fn book_link(part: &str, link: &str) -> String {
    let link = String::from_utf8_lossy(&crate::wire::decode(link.as_bytes())).into_owned();
    let (file, place) = link.split_once('#').map_or((link.as_str(), None), |(f, p)| (f, Some(p)));
    let file = if file.is_empty() { part.to_owned() } else { pack::beside(part, file) };
    place.map_or(file.clone(), |p| format!("{file}#{p}"))
}

fn first_font(list: &str) -> Arc<str> {
    list.split(',').next().unwrap_or_default().trim().trim_matches(['"', '\'']).into()
}

fn align(value: &str) -> Option<Align> {
    Some(match value { "left" | "start" => Align::Left, "center" => Align::Centre, "right" | "end" => Align::Right, "justify" => Align::Justify, _ => return None })
}

/// "1px 2px" as top, right, bottom and left.
fn sides(value: &str, em: f32) -> Option<[f32; 4]> {
    let all: Vec<f32> = value.split_whitespace().take(4).map(|v| css::length(v, em, 0.0)).collect::<Option<_>>()?;
    Some(match all[..] { [a] => [a; 4], [a, b] => [a, b, a, b], [a, b, c] => [a, b, c, b], [a, b, c, d] => [a, b, c, d], _ => return None })
}

fn border(value: &str) -> Option<Border> {
    let mut out = Border { width: 1.5, colour: None, kind: Under::Single };
    for word in value.split_whitespace() {
        match word {
            "none" | "hidden" | "0" | "0px" => return None,
            "thin" => out.width = 0.75,
            "dotted" | "dashed" => out.kind = Under::Dotted,
            "double" => out.kind = Under::Double,
            w => if let Some(l) = css::length(w, 12.0, 0.0) { out.width = l.clamp(0.0, 12.0) } else { out.colour = css::colour(w).or(out.colour) },
        }
    }
    (out.width > 0.0).then_some(out)
}

#[allow(clippy::too_many_arguments)]
fn style(key: &str, value: &str, state: &mut State, parent: f32, edge: &mut (f32, f32), borders: &mut [Option<Border>; 4], block: bool, hidden: &mut bool) {
    let em = state.look.size;
    let near = |v: f32| v.clamp(0.0, 72.0);
    match key {
        "color" => state.look.colour = css::colour(value).or(state.look.colour),
        "background" | "background-color" => {
            let colour = value.split_whitespace().next().and_then(css::colour);
            if block { state.para.fill = colour.or(state.para.fill) } else { state.look.back = colour }
        }
        "font-weight" => state.look.bold = matches!(value, "bold" | "bolder") || value.parse::<u32>().is_ok_and(|w| w >= 600),
        "font-style" => state.look.italic = matches!(value, "italic" | "oblique"),
        "font-family" => state.look.font = first_font(value),
        "font-variant" => state.look.caps = if value.contains("small-caps") { Caps::Small } else { state.look.caps },
        "text-transform" => state.look.caps = if value == "uppercase" { Caps::All } else { Caps::None },
        "font-size" => {
            let named = match value { "xx-small" => Some(7.0), "x-small" => Some(7.5), "small" => Some(10.0), "medium" => Some(12.0), "large" => Some(13.5), "x-large" => Some(18.0), "xx-large" => Some(24.0), "smaller" => Some(parent / 1.2), "larger" => Some(parent * 1.2), _ => None };
            state.look.size = named.or_else(|| css::length(value, parent, parent)).unwrap_or(em).clamp(5.0, 200.0);
        }
        "text-decoration" | "text-decoration-line" => {
            state.look.under = if value.contains("underline") { Under::Single } else { Under::None };
            state.look.strike = value.contains("line-through");
        }
        "vertical-align" => state.look.rise = match value { "super" => Rise::Super, "sub" => Rise::Sub, _ => state.look.rise },
        "letter-spacing" => state.look.spacing = css::length(value, em, 0.0).unwrap_or(0.0).clamp(-5.0, 40.0),
        "text-align" => state.para.align = align(value).unwrap_or(state.para.align),
        "text-indent" => state.para.first = css::length(value, em, 400.0).unwrap_or(0.0).clamp(-100.0, 200.0),
        "line-height" => if let Some(k) = value.parse::<f32>().ok().or_else(|| Some(css::length(value, em, em)? / em)) {
            state.para.line = Spacing::Times((k / 1.17).clamp(0.8, 3.0));
        },
        "margin" => if let Some(s) = sides(&value.replace("auto", "0"), em) {
            *edge = (near(s[0]), near(s[2]));
            state.para.left += near(s[3]);
            state.para.right += near(s[1]);
        },
        "margin-top" => edge.0 = css::length(value, em, 0.0).map_or(edge.0, near),
        "margin-bottom" => edge.1 = css::length(value, em, 0.0).map_or(edge.1, near),
        "margin-left" | "padding-left" if block => state.para.left += css::length(value, em, 400.0).map_or(0.0, near),
        "margin-right" | "padding-right" if block => state.para.right += css::length(value, em, 400.0).map_or(0.0, near),
        "border" => *borders = [border(value); 4],
        "border-top" => borders[0] = border(value),
        "border-right" => borders[1] = border(value),
        "border-bottom" => borders[2] = border(value),
        "border-left" => borders[3] = border(value),
        "white-space" => state.pre = value.starts_with("pre") && value != "pre-line",
        "display" => *hidden |= value == "none",
        "visibility" => *hidden |= value == "hidden",
        "list-style-type" | "list-style" => if let Some(last) = state.list.last_mut() {
            last.0 = match value.split_whitespace().next().unwrap_or_default() { "decimal" => Some(Numbers::Plain), "lower-alpha" | "lower-latin" => Some(Numbers::Lower), "upper-alpha" | "upper-latin" => Some(Numbers::Upper), "lower-roman" => Some(Numbers::SmallRoman), "upper-roman" => Some(Numbers::Roman), "none" => Some(Numbers::None), _ => None };
        },
        _ => {}
    }
}

/// The size a picture says it has, in pixels. Drawings say it in words.
pub fn picture_size(bytes: &[u8]) -> Option<(f32, f32)> {
    if let Ok(size) = imagesize::blob_size(bytes) {
        return Some((size.width as f32, size.height as f32));
    }
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(8192)]);
    let at = head.find("<svg")?;
    let mut markup = Markup::new(head[at..].as_bytes());
    let Some(Token::Open(tag)) = markup.next() else { return None };
    let get = |name: &str| tag.attr(name).and_then(|v| css::length(&v, 12.0, 0.0)).filter(|v| *v > 0.0).map(|v| v / 0.75);
    let view: Vec<f32> = tag.attr("viewBox").map(|v| v.split([' ', ',']).filter_map(|n| n.parse().ok()).collect()).unwrap_or_default();
    match (get("width"), get("height"), &view[..]) {
        (Some(w), Some(h), _) => Some((w, h)),
        (_, _, [_, _, w, h]) if *w > 0.0 && *h > 0.0 => Some((*w, *h)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(name: &str, text: &str) -> Doc {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join(name);
        std::fs::write(&path, text).unwrap();
        super::super::read(&path).unwrap()
    }

    fn texts(doc: &Doc) -> Vec<String> {
        doc.paras.iter().filter(|p| !p.text.is_empty() || p.marker.is_some()).map(|p| p.plain(0, p.text.len())).collect()
    }

    #[test]
    fn pages() {
        let doc = read("a.html", "<title>T</title><style>.x{color:red;display:block} .no{display:none}</style><p>One  <b>two</b>\n <span class=x>three</span><p>four<ul><li>a<li>b<ol start=3><li>c</ol></ul><div class=no>x</div>
            <table border=1><tr><th rowspan=2>h<td>1<tr><td>2</table>tail<br>end<br><script>alert('<p>')</script><img src='http://x/y.png' alt=far>");
        assert_eq!(texts(&doc), ["One two three", "four", "• a", "• b", "3. c", "h", "1", "2", "tail\nend\n[far]"]);
        assert_eq!(doc.title.as_deref(), Some("T"));
        assert_eq!(doc.paras[0].look_at(9).colour, Some([255, 0, 0]));
        assert!(doc.paras[0].look_at(4).bold);
        let table = doc.blocks.iter().find_map(|b| if let Block::Table(t) = b { Some(t) } else { None }).unwrap();
        assert_eq!((table.rows[0].cells[0].tall, table.rows[1].cells[0].column, table.columns.len()), (2, 1, 2));
    }

    #[test]
    fn markdown_as_github_shows_it() {
        let doc = read("a.md", "---\ntitle: Tea\ntags:\n  - a\n  - b\n---\n# Hé you\n\nSome *text* `x` [l](#hé-you) ~~no~~\n\n- [x] done\n- [ ] open\n\n| A | B |\n|---|--:|\n| 1 | 2 |\n\n```rust\nfn a() {\n\n}\n```\n> quote[^1]\n\n[^1]: note\n");
        let all = texts(&doc);
        assert_eq!(all[..6], ["title", "Tea", "tags", "a, b", "Hé you", "Some text x l no"]);
        assert!(all.contains(&"☑ done".to_owned()) && all.contains(&"☐ open".to_owned()), "{all:?}");
        let code: Vec<&Para> = doc.paras.iter().filter(|p| p.code.is_some()).collect();
        assert_eq!(code.iter().map(|p| p.text.as_str()).collect::<Vec<_>>(), ["fn a() {", "", "}"]);
        assert_eq!(code[0].code.as_deref(), Some("rust"));
        assert_eq!(doc.outline(), [(1, "Hé you".into(), doc.names["#hé-you"])]);
        let right = doc.paras.iter().find(|p| p.text == "2").unwrap();
        assert_eq!(right.look.align, Align::Right);
        assert_eq!(front_matter("---\nnot settings\n---\nx").0.len(), 0);
    }
}
