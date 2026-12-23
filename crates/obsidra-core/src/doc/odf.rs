//! OpenDocument: what its texts, slides and sheets have in common, and the texts themselves.
//! Everything looks as its style says, and a style says only what differs from its parent.

use super::chart::{Chart, Kind, Series};
use super::markup::{Markup, Node, Token};
use super::pack::Pack;
use super::shape::{self, At, Beside, Frame, From, Place, Seg, Shape};
use super::{Align, Block, Border, Caps, Doc, Fill, LINE, Look, Looks, Marker, Numbers, Para, ParaLook, Read, Rgb, Rise, Row, Section, Source, Spacing, Stand, Stroke, Tab, Table, TableCell, Theme, Thing, Trouble, Under, css, symbols};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

const DEEP: usize = 40;

pub fn length(text: &str) -> Option<f32> {
    css::length(text, 10.0, 0.0)
}

pub fn len(node: &Node, name: &str) -> Option<f32> {
    length(node.attr(name)?)
}

fn percent(text: &str) -> Option<f32> {
    Some(text.trim().strip_suffix('%')?.trim().parse::<f32>().ok()? / 100.0).filter(|n| n.is_finite())
}

/// How often an element stands for itself and its followers.
pub fn times(node: &Node, name: &str) -> usize {
    node.int(name).unwrap_or(1).clamp(1, 1 << 24) as usize
}

/// The styles of a file. Those of the content and those of the pages may have the same names.
#[derive(Default)]
pub struct Styles {
    named: HashMap<(bool, String, String), Rc<Node>>,
    pub defaults: HashMap<String, Rc<Node>>,
    /// Lists, number formats, gradients, masters and page layouts, by kind and name.
    pub others: HashMap<(String, String), Rc<Node>>,
    faces: HashMap<String, String>,
    pub masters: Vec<String>,
}

impl Styles {
    /// Takes over what stands in "styles", "automatic-styles" or "master-styles".
    pub fn take(&mut self, node: Node, edge: bool) {
        match &*node.name {
            "font-face-decls" => for f in node.each("font-face") {
                if let (Some(name), Some(family)) = (f.attr("style:name"), f.attr("font-family")) {
                    self.faces.insert(name.into(), family.split(',').next().unwrap_or_default().trim_matches(['\'', '"', ' ']).into());
                }
            },
            "styles" | "automatic-styles" | "master-styles" => {
                let own = &*node.name == "automatic-styles";
                for one in node.kids {
                    let name = one.attr("style:name").or_else(|| one.attr("name")).unwrap_or_default().to_owned();
                    match &*one.name {
                        "" => {}
                        "style" => _ = self.named.insert((edge && own, one.attr("family").unwrap_or_default().into(), name), Rc::new(one)),
                        "default-style" => _ = self.defaults.insert(one.attr("family").unwrap_or_default().into(), Rc::new(one)),
                        kind => {
                            if kind == "master-page" {
                                self.masters.push(name.clone());
                            }
                            self.others.insert((kind.into(), name), Rc::new(one));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    pub fn other(&self, kind: &str, name: &str) -> Option<&Rc<Node>> {
        self.others.get(&(kind.to_owned(), name.to_owned()))
    }

    pub fn one(&self, edge: bool, family: &str, name: &str) -> Option<&Rc<Node>> {
        let get = |edge| self.named.get(&(edge, family.to_owned(), name.to_owned()));
        if edge { get(true).or_else(|| get(false)) } else { get(false) }
    }

    /// A style and those it builds on, the most general first.
    pub fn chain(&self, edge: bool, family: &str, name: Option<&str>) -> Vec<Rc<Node>> {
        let mut out = vec![];
        let mut next = name.and_then(|n| self.one(edge, family, n)).cloned();
        while let Some(style) = next {
            next = style.attr("parent-style-name").and_then(|n| self.one(edge, family, n)).cloned();
            out.push(style);
            if out.len() > 20 {
                break;
            }
        }
        out.reverse();
        out
    }

    pub fn names(&self, family: &str) -> Vec<String> {
        let mut out: Vec<String> = self.named.keys().filter(|k| k.1 == family).map(|k| k.2.clone()).collect();
        out.sort();
        out.dedup();
        out
    }

    pub fn letters(&self, look: &mut Look, props: &Node) {
        if let Some(face) = props.attr("style:font-name") {
            look.font = self.faces.get(face).map_or(face, String::as_str).into();
        } else if let Some(family) = props.attr("fo:font-family") {
            look.font = family.split(',').next().unwrap_or_default().trim_matches(['\'', '"', ' ']).into();
        }
        for (name, value) in &props.attrs {
            let name = name.rsplit(':').next().unwrap_or_default();
            match name {
                "font-size" => if let Some(s) = css::length(value, look.size, look.size) { look.size = s.clamp(0.5, 1000.0) },
                "font-weight" => look.bold = &**value == "bold" || value.parse::<u32>().is_ok_and(|w| w >= 600),
                "font-style" => look.italic = matches!(&**value, "italic" | "oblique"),
                "text-underline-style" => look.under = match &**value { "none" => Under::None, "wave" => Under::Wavy, "solid" if props.attr("text-underline-type") == Some("double") => Under::Double, "solid" => Under::Single, _ => Under::Dotted },
                "text-line-through-style" => look.strike = &**value != "none",
                "text-line-through-type" => look.strike = &**value != "none",
                "color" => look.colour = css::colour(value).filter(|c| *c != [0; 3]),
                "use-window-font-color" => if &**value == "true" { look.colour = None },
                "background-color" => look.back = css::colour(value),
                "text-position" => {
                    let first = value.split(' ').next().unwrap_or_default();
                    let up = if first == "super" { 1.0 } else if first == "sub" { -1.0 } else { percent(first).unwrap_or(0.0) };
                    look.rise = if up > 0.0 { Rise::Super } else if up < 0.0 { Rise::Sub } else { Rise::None };
                }
                "text-transform" => look.caps = if &**value == "uppercase" { Caps::All } else { Caps::None },
                "font-variant" => if &**value == "small-caps" { look.caps = Caps::Small },
                "letter-spacing" => look.spacing = length(value).unwrap_or(0.0).clamp(-20.0, 100.0),
                _ => {}
            }
        }
    }

    pub fn para(&self, look: &mut ParaLook, props: &Node, em: f32) {
        look.borders = borders(props, look.borders);
        for (name, value) in &props.attrs {
            let own = css::length(value, em, 0.0);
            match name.rsplit(':').next().unwrap_or_default() {
                "text-align" => look.align = match &**value { "center" => Align::Centre, "right" => Align::Right, "end" if !look.rtl => Align::Right, "justify" => Align::Justify, "start" if look.rtl => Align::Right, _ => Align::Left },
                "margin" => if let Some(m) = own { (look.left, look.right, look.before, look.after) = (m, m, m, m) },
                "margin-left" => look.left = own.unwrap_or(look.left),
                "margin-right" => look.right = own.unwrap_or(look.right),
                "margin-top" => look.before = own.unwrap_or(look.before).max(0.0),
                "margin-bottom" => look.after = own.unwrap_or(look.after).max(0.0),
                "text-indent" => look.first = own.unwrap_or(look.first),
                "line-height" => look.line = match percent(value) { Some(p) => Spacing::Times(p.clamp(0.2, 10.0)), None => own.map_or(Spacing::Times(1.0), Spacing::Exact) },
                "line-height-at-least" => if let Some(l) = own { look.line = Spacing::AtLeast(l) },
                "keep-with-next" => look.keep_next = &**value == "always",
                "keep-together" => look.keep_lines = &**value == "always",
                "break-before" => look.page_before = &**value == "page",
                "background-color" => look.fill = css::colour(value),
                "writing-mode" => look.rtl = value.starts_with("rl"),
                "contextual-spacing" => look.close = &**value == "true",
                _ => {}
            }
        }
        if let Some(tabs) = props.kid("tab-stops") {
            look.tabs = tabs.each("tab-stop").filter_map(|t| Some(Tab {
                at: len(t, "position")?,
                align: match t.attr("type") { Some("center") => Align::Centre, Some("right" | "char") => Align::Right, _ => Align::Left },
                leader: t.attr("leader-text").and_then(|l| l.chars().next()).filter(|c| *c != ' ').or_else(|| t.attr("leader-style").filter(|s| *s != "none").map(|_| '.')),
            })).take(200).collect();
        }
    }
}

/// "0.06pt solid #000000".
pub fn border(text: &str) -> Option<Border> {
    let mut out = Border { width: 0.5, colour: None, kind: Under::Single };
    for word in text.split_whitespace() {
        match word {
            "none" | "hidden" => return None,
            "double" | "double-thin" => out.kind = Under::Double,
            "dotted" | "dashed" | "fine-dashed" | "dash-dot" | "dash-dot-dot" => out.kind = Under::Dotted,
            _ => if let Some(c) = css::colour(word) {
                out.colour = Some(c).filter(|c| *c != [0; 3]);
            } else if let Some(w) = length(word) {
                out.width = w.clamp(0.0, 50.0);
            }
        }
    }
    (out.width > 0.0).then_some(out)
}

pub fn borders(props: &Node, mut now: [Option<Border>; 4]) -> [Option<Border>; 4] {
    if let Some(all) = props.attr("fo:border") {
        now = [border(all); 4];
    }
    for (side, name) in now.iter_mut().zip(["fo:border-top", "fo:border-right", "fo:border-bottom", "fo:border-left"]) {
        if let Some(b) = props.attr(name) {
            *side = border(b);
        }
    }
    now
}

fn pads(props: &Node, mut now: [f32; 4]) -> [f32; 4] {
    if let Some(all) = len(props, "fo:padding") {
        now = [all; 4];
    }
    for (side, name) in now.iter_mut().zip(["fo:padding-top", "fo:padding-right", "fo:padding-bottom", "fo:padding-left"]) {
        *side = len(props, name).unwrap_or(*side);
    }
    now.map(|p| p.clamp(0.0, 500.0))
}

/// What a paragraph starts from.
#[derive(Clone, Default)]
pub struct Base {
    pub letters: Look,
    pub para: ParaLook,
    /// Slides have a style for every level of a list: "Default-outline1".
    pub outline: Option<String>,
    /// Lists that a shape brings with its style.
    pub list: Option<Rc<Node>>,
}

struct List {
    style: Option<Rc<Node>>,
    id: String,
}

pub struct Odf<'a> {
    pub pack: Option<&'a mut Pack>,
    pub doc: &'a mut Doc,
    pub looks: &'a mut Looks,
    pub styles: Styles,
    /// Reading what belongs to the pages, whose styles are apart.
    pub edge: bool,
    pub base: Base,
    lists: Vec<List>,
    /// The numbers reached, by list and level.
    counts: HashMap<(String, usize), u32>,
    lists_seen: usize,
    in_note: bool,
    /// Pages change where a paragraph asks for another master.
    sections: Vec<(usize, Option<String>, Option<Rc<Node>>)>,
    pub fields: HashMap<&'static str, String>,
    deep: usize,
}

impl<'a> Odf<'a> {
    pub fn new(doc: &'a mut Doc, looks: &'a mut Looks, styles: Styles, pack: Option<&'a mut Pack>) -> Self {
        Odf { pack, doc, looks, styles, edge: false, base: Base::default(), lists: vec![], counts: HashMap::new(), lists_seen: 0, in_note: false, sections: vec![], fields: HashMap::new(), deep: 0 }
    }

    /// What paragraphs of a family start from when nothing else is said.
    pub fn plain(&self, family: &str) -> Base {
        let mut base = Base { letters: Look { font: "Liberation Serif".into(), size: 12.0, ..Look::default() }, ..Base::default() };
        if let Some(d) = self.styles.defaults.get(family) {
            self.dress(&mut base, std::slice::from_ref(d));
        }
        base
    }

    /// Applies styles to letters and paragraph.
    pub fn dress(&self, base: &mut Base, chain: &[Rc<Node>]) {
        for style in chain {
            if let Some(t) = style.kid("text-properties") {
                self.styles.letters(&mut base.letters, t);
            }
            if let Some(p) = style.kid("paragraph-properties") {
                self.styles.para(&mut base.para, p, base.letters.size);
            }
            if let Some(l) = style.kid("graphic-properties").and_then(|g| g.kid("list-style")) {
                base.list = Some(Rc::new(l.clone()));
            }
        }
    }

    pub fn blocks(&mut self, nodes: &[Node]) -> Vec<Block> {
        let mut out = vec![];
        if self.deep > DEEP {
            return out;
        }
        self.deep += 1;
        for node in nodes {
            self.block(node, &mut out);
        }
        self.deep -= 1;
        out
    }

    fn block(&mut self, node: &Node, out: &mut Vec<Block>) {
        match &*node.name {
            "p" | "h" => {
                let blocks = self.para(node);
                out.extend(blocks);
            }
            "list" => self.list(node, out),
            "table" => {
                let table = self.table(node);
                if !table.rows.is_empty() {
                    out.push(Block::Table(Arc::new(table)));
                }
            }
            "section" | "index-body" | "table-of-content" | "illustration-index" | "table-index" | "object-index" | "user-index" | "alphabetical-index" | "bibliography" | "index-title" | "numbered-paragraph" => {
                if node.attr("display") == Some("none") {
                    return;
                }
                let columns = self.styles.chain(self.edge, "section", node.attr("style-name")).iter().rev().find_map(|s| s.at(&["section-properties", "columns"]).cloned()).filter(|c| c.int("column-count").unwrap_or(1) > 1);
                let outer = self.deep <= 1 && !self.edge;
                if outer && let Some(c) = &columns {
                    self.sections.push((self.doc.blocks.len() + out.len(), None, Some(Rc::new(c.clone()))));
                }
                let blocks = self.blocks(&node.kids);
                out.extend(blocks);
                if outer && columns.is_some() {
                    self.sections.push((self.doc.blocks.len() + out.len(), None, None));
                }
            }
            // Shapes that hang on a page rather than on a paragraph.
            "frame" | "custom-shape" | "rect" | "line" | "ellipse" | "circle" | "g" | "path" | "polygon" | "polyline" | "connector" => if let Some(shape) = self.shape(node) {
                let mut para = Para::default();
                let look = self.looks.letters(self.base.letters.clone());
                para.put(Thing::Shape(Arc::new(shape)), &look);
                out.push(self.doc.add(para));
            },
            _ => {}
        }
    }

    fn list(&mut self, node: &Node, out: &mut Vec<Block>) {
        let style = node.attr("style-name").and_then(|n| {
            // The styles of slides keep lists of the same name in both files.
            self.styles.other("list-style", n).cloned()
        }).or_else(|| self.lists.last().and_then(|l| l.style.clone())).or_else(|| self.base.list.clone());
        let outer = self.lists.is_empty();
        let id = match self.lists.last() {
            Some(l) => l.id.clone(),
            // One that goes on takes the numbers of the last with its style.
            None if node.attr("continue-numbering") == Some("true") || node.attr("continue-list").is_some() => node.attr("style-name").unwrap_or("?").to_owned(),
            None => {
                self.lists_seen += 1;
                let id = node.attr("style-name").map_or_else(|| format!("?{}", self.lists_seen), str::to_owned);
                self.counts.retain(|k, _| k.0 != id);
                id
            }
        };
        let level = self.lists.len();
        if !outer && node.attr("continue-numbering") != Some("true") {
            self.counts.retain(|k, _| k.0 != id || k.1 < level);
        }
        self.lists.push(List { style, id: id.clone() });
        for item in &node.kids {
            let numbered = &*item.name == "list-item";
            if !numbered && &*item.name != "list-header" {
                continue;
            }
            let mut first = numbered;
            for kid in &item.kids {
                if matches!(&*kid.name, "p" | "h") {
                    let marker = first.then(|| self.count(&id, level, item.int("start-value")));
                    first = false;
                    let from = out.len();
                    self.block(kid, out);
                    if let (Some(Some(marker)), Some(Block::Para(p))) = (marker, out.get(from))
                        && let Some(p) = self.doc.paras.get_mut(*p as usize)
                    {
                        p.marker = Some(marker);
                    }
                } else if self.lists.len() < 12 && self.deep < DEEP {
                    self.deep += 1;
                    self.block(kid, out);
                    self.deep -= 1;
                }
            }
        }
        self.lists.pop();
    }

    fn level(&self, level: usize) -> Option<Node> {
        let style = self.lists.last()?.style.as_ref()?;
        style.kids.iter().find(|k| k.int("level") == Some(level as i64 + 1)).cloned()
    }

    /// The next bullet or number of a level.
    fn count(&mut self, id: &str, level: usize, start: Option<i64>) -> Option<Marker> {
        let how = self.level(level)?;
        let from = start.or_else(|| how.int("start-value"));
        let key = (id.to_owned(), level);
        let next = match (start, self.counts.get(&key)) { (None, Some(n)) => n.saturating_add(1), _ => from.unwrap_or(1).clamp(0, 1 << 30) as u32 };
        self.counts.insert(key, next);
        self.counts.retain(|k, _| k.0 != id || k.1 <= level);
        let mut look = self.level_base(level).letters;
        look.under = Under::None;
        for s in self.styles.chain(self.edge, "text", how.attr("style-name")) {
            if let Some(t) = s.kid("text-properties") {
                self.styles.letters(&mut look, t);
            }
        }
        if let Some(t) = how.kid("text-properties") {
            self.styles.letters(&mut look, t);
        }
        let text = match &*how.name {
            "list-level-style-bullet" => {
                if let Some(k) = how.attr("bullet-relative-size").and_then(percent) {
                    look.size *= k.clamp(0.1, 4.0);
                }
                let bullet = how.attr("bullet-char").unwrap_or("\u{2022}");
                let mended = symbols::mend(&look.font, bullet);
                if mended.is_some() || look.font.to_lowercase().contains("symbol") {
                    look.font = self.base.letters.font.clone();
                }
                mended.unwrap_or_else(|| bullet.into())
            }
            "list-level-style-number" => {
                let shown = how.int("display-levels").unwrap_or(1).clamp(1, 10) as usize;
                let numbers: Vec<String> = ((level + 1).saturating_sub(shown)..=level).filter_map(|l| {
                    let kind = self.level(l)?;
                    let n = self.counts.get(&(id.to_owned(), l)).copied().unwrap_or(1);
                    Some(format_of(kind.attr("num-format").unwrap_or_default()).write(n)).filter(|t| !t.is_empty())
                }).collect();
                if numbers.is_empty() { String::new() } else { format!("{}{}{}", how.attr("num-prefix").unwrap_or_default(), numbers.join("."), how.attr("num-suffix").unwrap_or_default()) }
            }
            // A picture as a bullet.
            _ => "\u{2022}".into(),
        };
        let right = how.kid("list-level-properties").and_then(|p| p.attr("text-align")).is_some_and(|a| a == "end" || a == "right");
        (!text.is_empty()).then(|| Marker { text, look: self.looks.letters(look), right })
    }

    /// The base, on slides that of the level.
    fn level_base(&self, level: usize) -> Base {
        let mut base = self.base.clone();
        if let Some(name) = &self.base.outline && level > 0 {
            let chain = self.styles.chain(true, "presentation", Some(&format!("{name}{}", level + 1)));
            self.dress(&mut base, &chain);
        }
        base
    }

    fn para(&mut self, node: &Node) -> Vec<Block> {
        let family = "paragraph";
        let in_list = self.lists.len();
        let mut base = self.level_base(in_list.max(1) - 1);
        let chain = self.styles.chain(self.edge, family, node.attr("style-name"));
        if in_list > 0 && let Some(how) = self.level(in_list - 1) {
            // Left edges come from the list, unless the paragraph's own style has a say after it.
            let (left, first, tab) = level_edges(&how);
            self.dress(&mut base, &chain);
            let own = chain.last().filter(|s| self.styles.one(false, family, s.attr("style:name").unwrap_or_default()).is_some_and(|k| k.attr("parent-style-name").is_some()));
            let says = |name: &str| own.and_then(|s| s.kid("paragraph-properties")?.attr(name)).is_some();
            if !says("fo:margin-left") && !says("fo:margin") {
                base.para.left = left;
            }
            if !says("fo:text-indent") {
                base.para.first = first;
            }
            if let Some(at) = tab {
                base.para.tabs.insert(0, Tab { at, align: Align::Left, leader: None });
            }
        } else {
            self.dress(&mut base, &chain);
        }
        let named = |node: &Node| node.attr("style-name").map(|n| (n.to_owned(), self.styles.one(self.edge, family, n)));
        // The style it was given, not the one that only holds its changes.
        base.para.style = match named(node) { Some((n, Some(s))) => s.attr("parent-style-name").map_or(n, str::to_owned), Some((n, None)) => n, None => String::new() }.into();
        if self.deep <= 1 && !self.edge && self.lists.is_empty() && let Some(master) = chain.iter().rev().find_map(|s| s.attr("master-page-name")).filter(|m| !m.is_empty()) {
            self.sections.push((usize::MAX, Some(master.to_owned()), None));
        }
        let mut now = Now { para: Para { look: self.looks.para(base.para.clone()), ..Para::default() }, space: true };
        if &*node.name == "h" {
            now.para.level = node.int("outline-level").unwrap_or(1).clamp(1, 9) as u8;
        }
        let look = self.looks.letters(base.letters.clone());
        now.para.push("", &look);
        self.inline(&node.kids, &mut now, &look, 0);
        // A break at the end only makes room.
        let after = chain.iter().rev().find_map(|s| s.kid("paragraph-properties")?.attr("fo:break-after")) == Some("page");
        if now.para.text.ends_with(' ') && now.space {
            now.para.text.pop();
            let end = now.para.text.len() as u32;
            now.para.spans.iter_mut().for_each(|s| s.0 = s.0.min(end));
        }
        let mut out = vec![self.doc.add(now.para)];
        if after {
            out.push(Block::PageBreak);
        }
        out
    }

    fn inline(&mut self, nodes: &[Node], now: &mut Now, look: &Arc<Look>, depth: usize) {
        if depth > DEEP {
            return;
        }
        for node in nodes {
            match &*node.name {
                "" => {
                    // Any amount of white space is one space.
                    let mut text = String::with_capacity(node.said.len());
                    for c in node.said.chars() {
                        let white = matches!(c, ' ' | '\n' | '\r' | '\t');
                        if !white {
                            text.push(c);
                        } else if !now.space {
                            text.push(' ');
                        }
                        now.space = white;
                    }
                    if !text.is_empty() {
                        let text = symbols::mend(&look.font, &text).unwrap_or(text);
                        now.para.push(&text, look);
                    }
                }
                "s" => {
                    now.para.push(&" ".repeat(node.int("c").unwrap_or(1).clamp(1, 2000) as usize), look);
                    now.space = false;
                }
                "tab" => {
                    now.para.push("\t", look);
                    now.space = false;
                }
                "line-break" => {
                    now.para.push(LINE.encode_utf8(&mut [0; 4]), look);
                    now.space = true;
                }
                "span" => {
                    let mut own = (**look).clone();
                    let mut hidden = false;
                    for s in self.styles.chain(self.edge, "text", node.attr("style-name")) {
                        if let Some(t) = s.kid("text-properties") {
                            self.styles.letters(&mut own, t);
                            hidden = t.attr("text:display") == Some("none");
                        }
                    }
                    if !hidden {
                        let own = self.looks.letters(own);
                        self.inline(&node.kids, now, &own, depth + 1);
                    }
                }
                "a" => {
                    let mut own = (**look).clone();
                    own.link = node.attr("href").map(|h| if let Some(h) = h.strip_prefix('#') { format!("#{}", h.split('|').next().unwrap_or_default()).into() } else { h.into() });
                    if node.kids.iter().all(Node::is_text) {
                        (own.colour, own.under) = (own.colour.or(Some([0, 0, 128])), Under::Single);
                    }
                    let own = self.looks.letters(own);
                    self.inline(&node.kids, now, &own, depth + 1);
                }
                "bookmark" | "bookmark-start" | "reference-mark" | "reference-mark-start" => if let Some(name) = node.attr("name") {
                    self.doc.names.insert(name.into(), self.doc.paras.len() as u32);
                },
                "note" => if !self.in_note && !self.edge {
                    self.doc.notes.push(vec![]);
                    let at = self.doc.notes.len() - 1;
                    self.in_note = true;
                    let (lists, base) = (std::mem::take(&mut self.lists), self.base.clone());
                    let blocks = node.kid("note-body").map(|b| self.blocks(&b.kids)).unwrap_or_default();
                    (self.lists, self.base, self.in_note) = (lists, base, false);
                    self.doc.notes[at] = blocks;
                    let raised = self.looks.letters(Look { rise: Rise::Super, ..(**look).clone() });
                    now.para.put(Thing::Note(at as u32), &raised);
                    now.space = false;
                },
                "page-number" if self.edge && self.fields.is_empty() => now.para.put(Thing::PageNumber, look),
                "page-count" if self.edge && self.fields.is_empty() => now.para.put(Thing::PageCount, look),
                name @ ("page-number" | "footer" | "header" | "date-time") if !self.fields.is_empty() => {
                    let said = self.fields.get(name).cloned().unwrap_or_default();
                    now.para.push(&said, look);
                }
                "ruby" => if let Some(b) = node.kid("ruby-base") {
                    self.inline(&b.kids, now, look, depth + 1);
                },
                "annotation" | "annotation-end" | "tracked-changes" | "change" | "change-start" | "change-end" | "soft-page-break" | "alphabetical-index-mark" | "alphabetical-index-mark-start" | "toc-mark" | "event-listeners" | "script" | "hidden-text" | "note-citation" => {}
                "frame" | "custom-shape" | "rect" | "line" | "ellipse" | "circle" | "g" | "path" | "polygon" | "polyline" | "connector" | "text-box" | "page-thumbnail" => if let Some(shape) = self.shape(node) {
                    now.para.put(Thing::Shape(Arc::new(shape)), look);
                    now.space = false;
                },
                // Fields: what they said when the file was saved.
                _ => self.inline(&node.kids, now, look, depth + 1),
            }
        }
    }

    fn table(&mut self, node: &Node) -> Table {
        let mut out = Table { align: Align::Left, ..Table::default() };
        let mut width = None;
        for s in self.styles.chain(self.edge, "table", node.attr("style-name")) {
            let Some(p) = s.kid("table-properties") else { continue };
            width = len(p, "width").or(width);
            match p.attr("table:align") {
                Some("center") => out.align = Align::Centre,
                Some("right") => out.align = Align::Right,
                Some("margins") => out.full = true,
                _ => {}
            }
            out.indent = len(p, "fo:margin-left").unwrap_or(out.indent);
        }
        fn columns<'n>(nodes: &'n [Node], out: &mut Vec<&'n Node>) {
            for n in nodes {
                match &*n.name {
                    "table-column" => out.push(n),
                    "table-columns" | "table-header-columns" | "table-column-group" => columns(&n.kids, out),
                    _ => {}
                }
            }
        }
        let mut all = vec![];
        columns(&node.kids, &mut all);
        for c in all {
            let own = self.styles.chain(self.edge, "table-column", c.attr("style-name")).iter().rev().find_map(|s| {
                let p = s.kid("table-column-properties")?;
                len(p, "column-width").or_else(|| Some(p.attr("rel-column-width")?.trim_end_matches('*').parse::<f32>().ok()? / 20.0))
            });
            for _ in 0..times(c, "number-columns-repeated").min(1000 - out.columns.len().min(1000)) {
                out.columns.push(own.unwrap_or(0.0));
            }
        }
        // Widths that are only shares of the whole.
        let sum: f32 = out.columns.iter().sum();
        if let Some(w) = width.filter(|w| sum > 0.0 && (w - sum).abs() > 1.0 && *w > 10.0) {
            out.columns.iter_mut().for_each(|c| *c *= w / sum);
        }
        self.rows(&node.kids, false, &mut out);
        let wide = out.rows.iter().flat_map(|r| &r.cells).map(|c| c.column + c.wide).max().unwrap_or(0);
        out.columns.resize(wide.max(1), 0.0);
        out
    }

    fn rows(&mut self, nodes: &[Node], head: bool, out: &mut Table) {
        for node in nodes {
            match &*node.name {
                "table-header-rows" => self.rows(&node.kids, true, out),
                "table-rows" | "table-row-group" => self.rows(&node.kids, head, out),
                "table-row" => {
                    let mut row = Row { head, ..Row::default() };
                    for s in self.styles.chain(self.edge, "table-row", node.attr("style-name")) {
                        if let Some(p) = s.kid("table-row-properties") {
                            if let Some(h) = len(p, "row-height") {
                                (row.height, row.exact) = (h, true);
                            } else if let Some(h) = len(p, "min-row-height") {
                                (row.height, row.exact) = (h, false);
                            }
                        }
                    }
                    let mut column = 0;
                    for cell in &node.kids {
                        let again = times(cell, "number-columns-repeated").min(1000);
                        match &*cell.name {
                            "covered-table-cell" => column += again,
                            "table-cell" => for _ in 0..again {
                                if column >= 1000 {
                                    break;
                                }
                                let one = self.cell(cell, column);
                                row.cells.push(one);
                                column += 1;
                            },
                            _ => {}
                        }
                    }
                    for _ in 0..times(node, "number-rows-repeated").min(1000) {
                        if out.rows.len() < 100_000 {
                            out.rows.push(row.clone());
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn cell(&mut self, node: &Node, column: usize) -> TableCell {
        let mut out = TableCell { column, wide: times(node, "number-columns-spanned").min(1000), tall: times(node, "number-rows-spanned").min(100_000), pad: [2.75; 4], ..TableCell::default() };
        let chain = self.styles.chain(self.edge, "table-cell", node.attr("style-name"));
        let outer = self.base.clone();
        for s in &chain {
            // Slides write these as the properties of a graphic.
            for p in ["table-cell-properties", "graphic-properties"].iter().filter_map(|n| s.kid(n)) {
                if let Some(c) = p.attr("fo:background-color") {
                    out.fill = css::colour(c);
                }
                if p.attr("draw:fill") != Some("none") && let Some(c) = p.attr("draw:fill-color") {
                    out.fill = css::colour(c);
                }
                out.borders = borders(p, out.borders);
                out.pad = pads(p, out.pad);
                out.stand = match p.attr("vertical-align").or_else(|| p.attr("textarea-vertical-align")) { Some("middle") => Stand::Middle, Some("bottom") => Stand::Bottom, Some(_) => Stand::Top, None => out.stand };
            }
            if let Some(p) = s.kid("paragraph-properties") {
                out.borders = borders(p, out.borders);
            }
        }
        let mut base = outer.clone();
        self.dress(&mut base, &chain);
        base.para.borders = [None; 4];
        self.base = base;
        let lists = std::mem::take(&mut self.lists);
        out.blocks = self.blocks(&node.kids);
        (self.lists, self.base) = (lists, outer);
        out
    }

    // ---- shapes

    pub fn shape(&mut self, node: &Node) -> Option<Shape> {
        if self.deep > DEEP {
            return None;
        }
        self.deep += 1;
        let out = self.one_shape(node);
        self.deep -= 1;
        out
    }

    fn one_shape(&mut self, node: &Node) -> Option<Shape> {
        let mut out = Shape { x: len(node, "svg:x").unwrap_or(0.0), y: len(node, "svg:y").unwrap_or(0.0), w: len(node, "svg:width").unwrap_or(0.0), h: len(node, "svg:height").or_else(|| len(node, "fo:min-height")).unwrap_or(0.0), ..Shape::default() };
        let slide = node.attr("presentation:style-name");
        let (family, style) = match slide { Some(s) => ("presentation", Some(s)), None => ("graphic", node.attr("draw:style-name")) };
        let mut chain: Vec<Rc<Node>> = self.styles.defaults.get("graphic").cloned().into_iter().collect();
        chain.extend(self.styles.chain(self.edge, family, style));
        let props: Vec<&Node> = chain.iter().filter_map(|s| s.kid("graphic-properties")).collect();
        let say = |name: &str| props.iter().rev().find_map(|p| p.attr(name));
        out.alt = ["title", "desc"].iter().find_map(|n| node.kid(n)).map(|d| d.all_text().chars().take(400).collect()).unwrap_or_default();
        if let Some(t) = node.attr("draw:transform") {
            transform(t, &mut out);
        }
        let framed = &*node.name == "frame";
        if &*node.name == "g" {
            let mut kids: Vec<Shape> = node.kids.iter().filter_map(|k| self.shape(k)).collect();
            if kids.is_empty() {
                return None;
            }
            let least = |f: fn(&Shape) -> f32| kids.iter().map(f).fold(f32::INFINITY, f32::min);
            let most = |f: fn(&Shape) -> f32| kids.iter().map(f).fold(f32::NEG_INFINITY, f32::max);
            (out.x, out.y) = (least(|k| k.x), least(|k| k.y));
            (out.w, out.h) = (most(|k| k.x + k.w) - out.x, most(|k| k.y + k.h) - out.y);
            kids.iter_mut().for_each(|k| (k.x, k.y) = (k.x - out.x, k.y - out.y));
            out.kids = kids.into_iter().map(Arc::new).collect();
            self.stand(node, &props, &mut out);
            return Some(out);
        }
        // Fill and line; frames of texts have borders like paragraphs.
        let solid = say("draw:opacity").and_then(percent).unwrap_or(1.0).clamp(0.0, 1.0);
        let fill = say("draw:fill").unwrap_or(if framed { "none" } else { "solid" });
        out.fill = match fill {
            "solid" => Fill::Solid(say("draw:fill-color").and_then(css::colour).unwrap_or([114, 159, 207]), solid),
            "gradient" => say("draw:fill-gradient-name").and_then(|n| self.gradient(n, solid)).unwrap_or(Fill::None),
            "bitmap" => {
                let named = say("draw:fill-image-name").and_then(|n| self.styles.other("fill-image", n).cloned());
                named.and_then(|n| self.picture(&n)).map_or(Fill::None, Fill::Picture)
            }
            "hatch" => Fill::None,
            _ => say("fo:background-color").and_then(css::colour).map_or(Fill::None, |c| Fill::Solid(c, 1.0)),
        };
        let stroke = say("draw:stroke").unwrap_or(if framed { "none" } else { "solid" });
        out.line = if stroke == "none" {
            say("fo:border").and_then(border).map(|b| Stroke { width: b.width, colour: b.colour.unwrap_or([0; 3]), solid: 1.0, dash: None, arrows: (false, false) })
        } else {
            Some(Stroke {
                width: say("svg:stroke-width").and_then(length).unwrap_or(0.0).max(0.4),
                colour: say("svg:stroke-color").and_then(css::colour).unwrap_or([52, 101, 164]),
                solid: say("svg:stroke-opacity").and_then(percent).unwrap_or(1.0),
                dash: (stroke == "dash").then_some((3.0, 2.0)),
                arrows: (say("draw:marker-start").is_some_and(|m| !m.is_empty()), say("draw:marker-end").is_some_and(|m| !m.is_empty())),
            })
        };
        let (w, h) = (out.w, out.h);
        let mut text: Option<&[Node]> = None;
        match &*node.name {
            "frame" => {
                // The first of several ways to show it that can be shown.
                for part in &node.kids {
                    match &*part.name {
                        "text-box" => {
                            out.h = out.h.max(len(part, "fo:min-height").unwrap_or(0.0));
                            text = Some(&part.kids);
                        }
                        "table" => out.table = Some(Arc::new(self.table(part))),
                        "object" => out.chart = self.object(part).map(Arc::new),
                        "image" => out.picture = self.picture(part),
                        _ => continue,
                    }
                    if text.is_some() || out.table.is_some() || out.chart.is_some() || out.picture.is_some() {
                        break;
                    }
                }
                if let Some(c) = say("fo:clip").filter(|_| out.picture.is_some())
                    && let Some(inside) = c.strip_prefix("rect(").and_then(|c| c.strip_suffix(')'))
                {
                    let sides: Vec<f32> = inside.split([',', ' ']).filter(|s| !s.is_empty()).map(|s| length(s).unwrap_or(0.0)).collect();
                    // Given in the picture's own size, which is near the shown one with the cuts put back.
                    if let [t, r, b, l] = sides[..] {
                        let (pw, ph) = (w + l + r, h + t + b);
                        if pw > 1.0 && ph > 1.0 {
                            out.crop = [t / ph, r / pw, b / ph, l / pw].map(|c| c.clamp(0.0, 0.95));
                        }
                    }
                }
            }
            "line" | "connector" => {
                let get = |n: &str| len(node, n).unwrap_or(0.0);
                let (x1, y1, x2, y2) = (get("svg:x1"), get("svg:y1"), get("svg:x2"), get("svg:y2"));
                (out.x, out.y, out.w, out.h) = (x1.min(x2), y1.min(y2), (x2 - x1).abs(), (y2 - y1).abs());
                let at = |x: f32, y: f32| (x - out.x, y - out.y);
                let (a, b) = (at(x1, y1), at(x2, y2));
                out.form = vec![Seg::Move(a.0, a.1)];
                if &*node.name == "connector" && !matches!(node.attr("draw:type"), Some("line" | "curve")) && a.0 != b.0 && a.1 != b.1 {
                    let mid = (a.0 + b.0) / 2.0;
                    out.form.extend([Seg::Line(mid, a.1), Seg::Line(mid, b.1)]);
                }
                out.form.push(Seg::Line(b.0, b.1));
                out.fill = Fill::None;
            }
            "ellipse" | "circle" => out.form = shape::ellipse(0.0, 0.0, w, h),
            "rect" => if let Some(r) = len(node, "draw:corner-radius").filter(|r| *r > 0.0) {
                out.form = shape::rounded(w, h, [r; 4]);
            },
            "path" | "polygon" | "polyline" => {
                let view: Vec<f32> = node.attr("svg:viewBox").unwrap_or_default().split([' ', ',']).filter_map(|n| n.parse().ok()).collect();
                let mut path = match node.attr("svg:d") {
                    Some(d) => shape::svg_path(d),
                    None => {
                        let points = node.attr("draw:points").unwrap_or_default().split_whitespace().take(100_000).filter_map(|p| p.split_once(',').and_then(|(x, y)| Some((x.parse::<f32>().ok()?, y.parse::<f32>().ok()?))));
                        let mut path: Vec<Seg> = points.enumerate().map(|(i, (x, y))| if i == 0 { Seg::Move(x, y) } else { Seg::Line(x, y) }).collect();
                        if &*node.name == "polygon" {
                            path.push(Seg::Close);
                        }
                        path
                    }
                };
                if let [x, y, vw, vh] = view[..] && vw > 0.0 && vh > 0.0 {
                    shape::scale(&mut path, w / vw, h / vh, -x * w / vw, -y * h / vh);
                }
                if &*node.name == "polyline" {
                    out.fill = Fill::None;
                }
                out.form = path;
            }
            "custom-shape" => {
                let g = node.kid("enhanced-geometry");
                let kind = g.and_then(|g| g.attr("draw:type")).unwrap_or("rectangle");
                let mut adjust: Vec<f32> = g.and_then(|g| g.attr("draw:modifiers")).unwrap_or_default().split_whitespace().filter_map(|n| n.parse().ok()).collect();
                let name = match kind.strip_prefix("ooxml-") {
                    Some(n) => n,
                    None => {
                        let first = adjust.first().copied();
                        adjust.clear();
                        match kind {
                            "round-rectangle" => {
                                adjust.push(first.unwrap_or(3600.0) / 21600.0 * 100_000.0);
                                "roundRect"
                            }
                            "ellipse" | "circle" => "ellipse",
                            "isosceles-triangle" => "triangle",
                            "right-triangle" => "rtTriangle",
                            "diamond" => "diamond",
                            "parallelogram" => "parallelogram",
                            "trapezoid" => "trapezoid",
                            "pentagon" => "pentagon",
                            "hexagon" => "hexagon",
                            "octagon" => "octagon",
                            "cross" => "plus",
                            "can" => "can",
                            "cube" => "cube",
                            "right-arrow" => "rightArrow",
                            "left-arrow" => "leftArrow",
                            "up-arrow" => "upArrow",
                            "down-arrow" => "downArrow",
                            "left-right-arrow" => "leftRightArrow",
                            "up-down-arrow" => "upDownArrow",
                            "chevron" => "chevron",
                            "pentagon-right" => "homePlate",
                            "star5" => "star5",
                            "star4" => "star4",
                            "star8" => "star8",
                            "heart" => "heart",
                            "sun" => "sun",
                            "moon" => "moon",
                            "smiley" => "smileyFace",
                            "cloud-callout" => "cloudCallout",
                            "rectangular-callout" => "wedgeRectCallout",
                            "round-rectangular-callout" => "wedgeRoundRectCallout",
                            "round-callout" => "wedgeEllipseCallout",
                            "flowchart-process" => "rect",
                            "flowchart-decision" => "flowChartDecision",
                            "flowchart-terminator" => "flowChartTerminator",
                            "flowchart-document" => "flowChartDocument",
                            "flowchart-data" => "flowChartInputOutput",
                            _ => "rect",
                        }
                    }
                };
                if name != "rect" && name != "text-box" {
                    out.form = shape::preset(name, w, h, &adjust);
                }
                if let Some(g) = g {
                    out.flip = (g.attr("draw:mirror-horizontal") == Some("true"), g.attr("draw:mirror-vertical") == Some("true"));
                }
            }
            "text-box" => text = Some(&node.kids),
            _ => return None,
        }
        if text.is_none() && !framed && node.kids.iter().any(|k| matches!(&*k.name, "p" | "list")) {
            text = Some(&node.kids);
        }
        if let Some(nodes) = text {
            let slides = slide.is_some() || self.base.outline.is_some() || !self.fields.is_empty();
            let mut frame = Frame { pad: [0.0; 4], wrap: framed || say("fo:wrap-option") != Some("no-wrap"), ..Frame::default() };
            for p in &props {
                frame.pad = pads(p, frame.pad);
            }
            frame.stand = match say("draw:textarea-vertical-align") { Some("middle") => Stand::Middle, Some("bottom") => Stand::Bottom, None if !framed => Stand::Middle, _ => Stand::Top };
            frame.shrink = say("draw:fit-to-size").is_some_and(|f| f != "false") || say("style:shrink-to-fit") == Some("true");
            // Slides let text grow out of its box; so does a frame that has only a least height.
            let outer = self.base.clone();
            let mut base = if slides || !framed { self.plain("graphic") } else { outer.clone() };
            if slides || !framed {
                self.dress(&mut base, &chain);
                if !framed && say("draw:textarea-horizontal-align") == Some("center") && !chain.iter().any(|s| s.kid("paragraph-properties").is_some_and(|p| p.attr("fo:text-align").is_some())) {
                    base.para.align = Align::Centre;
                }
            }
            base.para.borders = [None; 4];
            // "Default-outline1", of which every level has its own.
            base.outline = (node.attr("presentation:class") == Some("outline")).then(|| {
                chain.iter().rev().find_map(|s| ["style:name", "parent-style-name"].iter().find_map(|n| s.attr(n)).filter(|n| n.contains("outline")).map(|n| n.trim_end_matches(|c: char| c.is_ascii_digit()).to_owned()))
            }).flatten();
            self.base = base;
            let lists = std::mem::take(&mut self.lists);
            frame.blocks = self.blocks(nodes);
            (self.lists, self.base) = (lists, outer);
            if !frame.blocks.is_empty() {
                out.text = Some(frame);
            }
        }
        self.stand(node, &props, &mut out);
        Some(out)
    }

    /// Where it is beside the text of a document.
    fn stand(&self, node: &Node, props: &[&Node], out: &mut Shape) {
        let say = |name: &str| props.iter().rev().find_map(|p| p.attr(name));
        let anchor = node.attr("text:anchor-type").or_else(|| say("text:anchor-type")).unwrap_or("paragraph");
        if anchor == "as-char" {
            return;
        }
        let from = |rel: Option<&str>| match rel.unwrap_or_default() { "page" | "page-start-margin" | "page-end-margin" => From::Page, "page-content" => From::Margin, _ if anchor == "page" => From::Page, _ => From::Text };
        let at = |pos: Option<&str>, off: f32| match pos { Some("center" | "middle") => At::Middle, Some("right" | "bottom" | "outside" | "below") => At::End, Some("left" | "top" | "inside") => At::Start, _ => At::Off(off) };
        let gap = |name: &str| say(name).or_else(|| say("fo:margin")).and_then(length).unwrap_or(0.0).max(0.0);
        out.place = Place {
            beside: match say("style:wrap") { Some("none") => Beside::Below, Some("run-through") if say("style:run-through") == Some("background") => Beside::Behind, Some("run-through") | None => Beside::Front, _ => Beside::Around },
            across: (from(say("style:horizontal-rel")), at(say("style:horizontal-pos"), out.x)),
            down: (from(say("style:vertical-rel")), at(say("style:vertical-pos"), out.y)),
            gap: [gap("fo:margin-top"), gap("fo:margin-right"), gap("fo:margin-bottom"), gap("fo:margin-left")],
        };
    }

    pub fn gradient(&self, name: &str, solid: f32) -> Option<Fill> {
        let g = self.styles.other("gradient", name)?;
        let (a, b) = (g.attr("start-color").and_then(css::colour)?, g.attr("end-color").and_then(css::colour)?);
        let angle = g.attr("angle").unwrap_or("0");
        let degrees = angle.trim_end_matches("deg").parse::<f32>().unwrap_or(0.0) / if angle.ends_with("deg") { 1.0 } else { 10.0 };
        Some(match g.attr("draw:style") {
            Some("radial" | "ellipsoid" | "square" | "rectangular") => Fill::Gradient(vec![(0.0, b, solid), (1.0, a, solid)], None),
            Some("axial") => Fill::Gradient(vec![(0.0, a, solid), (0.5, b, solid), (1.0, a, solid)], Some(90.0 - degrees)),
            _ => Fill::Gradient(vec![(0.0, a, solid), (1.0, b, solid)], Some((90.0 - degrees).rem_euclid(360.0))),
        })
    }

    /// The picture an element leads to or holds.
    pub fn picture(&mut self, node: &Node) -> Option<u32> {
        if let Some(data) = node.kid("binary-data") {
            let bytes = crate::covers::base64(data.all_text().as_bytes())?;
            return Some(self.doc.picture(Source::Bytes(bytes.into())));
        }
        let name = node.attr("xlink:href")?.trim_start_matches("./");
        // Only what is in the file itself.
        self.pack.as_mut()?.has(name).then(|| self.doc.picture(Source::Zip(name.into())))
    }

    /// A chart, from the table of its values.
    fn object(&mut self, node: &Node) -> Option<Chart> {
        let own;
        let root = match node.kid("document") {
            Some(d) => d,
            None => {
                let name = node.attr("xlink:href")?.trim_start_matches("./").trim_end_matches('/').to_owned();
                own = self.pack.as_mut()?.tree(&format!("{name}/content.xml"))?;
                &own
            }
        };
        read_chart(root)
    }
}

pub fn read_chart(root: &Node) -> Option<Chart> {
    let chart = root.at(&["body", "chart", "chart"])?;
    let kind = match chart.attr("chart:class")?.trim_start_matches("chart:") { "line" | "stock" => Kind::Lines, "area" => Kind::Area, "circle" => Kind::Pie, "ring" => Kind::Ring, "scatter" | "bubble" => Kind::Points, "radar" | "filled-radar" => Kind::Web, _ => Kind::Columns };
    let mut styles = Styles::default();
    if let Some(s) = root.kid("automatic-styles") {
        styles.take(s.clone(), false);
    }
    let plot = chart.kid("plot-area")?;
    let says = |node: &Node, name: &str| styles.chain(false, "chart", node.attr("style-name")).iter().rev().find_map(|s| s.kid("chart-properties")?.attr(name).map(str::to_owned));
    let yes = |name: &str| says(plot, name).as_deref() == Some("true");
    let mut out = Chart { kind: if kind == Kind::Columns && yes("chart:vertical") { Kind::Bars } else { kind }, title: chart.kid("title").map(|t| t.all_text().trim().to_owned()).unwrap_or_default(), names: vec![], series: vec![], stacked: yes("chart:stacked"), shares: yes("chart:percentage"), legend: chart.kid("legend").is_some() };
    let mut rows: Vec<Vec<(String, Option<f64>)>> = vec![];
    fn walk(node: &Node, rows: &mut Vec<Vec<(String, Option<f64>)>>) {
        for k in &node.kids {
            if &*k.name == "table-row" && rows.len() < 4096 {
                rows.push(k.each("table-cell").take(300).map(|c| (c.kid("p").map(Node::all_text).unwrap_or_default(), c.attr("office:value").and_then(|v| v.parse::<f64>().ok()).filter(|n| n.is_finite()))).collect());
            } else if k.name.starts_with("table-") {
                walk(k, rows);
            }
        }
    }
    walk(chart.kid("table")?, &mut rows);
    if rows.len() < 2 {
        return None;
    }
    let head = rows.remove(0);
    let points = kind == Kind::Points;
    out.names = rows.iter().map(|r| r.first().map(|c| c.0.clone()).unwrap_or_default()).collect();
    let column = |i: usize| rows.iter().map(|r| r.get(i).and_then(|c| c.1)).collect::<Vec<_>>();
    let first = if points { 2 } else { 1 };
    let theme = Theme::default();
    for (i, series) in plot.each("series").enumerate().take(256) {
        let at = first + i;
        let colour = styles.chain(false, "chart", series.attr("style-name")).iter().rev().find_map(|s| {
            let g = s.kid("graphic-properties")?;
            [g.attr("draw:fill-color"), g.attr("svg:stroke-color")].into_iter().flatten().find_map(css::colour)
        });
        let own = series.attr("chart:class").map(|c| match c.trim_start_matches("chart:") { "line" => Kind::Lines, "area" => Kind::Area, _ => out.kind }).unwrap_or(out.kind);
        let pie = matches!(out.kind, Kind::Pie | Kind::Ring);
        out.series.push(Series { name: head.get(at).map(|c| c.0.clone()).unwrap_or_default(), values: column(at), across: if points { column(1).into_iter().map(|v| v.unwrap_or(0.0)).collect() } else { vec![] }, colour: colour.unwrap_or_else(|| theme.accent(i % 6)), each: if pie { (0..rows.len()).map(|k| theme.accent(k % 6)).collect() } else { vec![] }, kind: own });
    }
    (!out.series.is_empty()).then_some(out)
}

/// "rotate (0.5) translate (3cm 4cm)": turned around its corner, then moved.
fn transform(text: &str, out: &mut Shape) {
    let mut angle = 0f32;
    let (mut x, mut y) = (0.0, 0.0);
    for step in text.split(')') {
        let Some((name, inside)) = step.split_once('(') else { continue };
        let values: Vec<&str> = inside.split([' ', ',']).filter(|v| !v.is_empty()).collect();
        match name.trim() {
            "rotate" => angle = values.first().and_then(|v| v.parse::<f32>().ok()).filter(|a| a.is_finite()).unwrap_or(0.0),
            "translate" => (x, y) = (values.first().and_then(|v| length(v)).unwrap_or(0.0), values.get(1).and_then(|v| length(v)).unwrap_or(0.0)),
            _ => {}
        }
    }
    let (s, c) = (-angle).sin_cos();
    let (hw, hh) = (out.w / 2.0, out.h / 2.0);
    (out.x, out.y) = (x + hw * c - hh * s - hw, y + hw * s + hh * c - hh);
    out.turn = -angle.to_degrees();
}

fn format_of(kind: &str) -> Numbers {
    match kind { "" => Numbers::None, "a" => Numbers::Lower, "A" => Numbers::Upper, "i" => Numbers::SmallRoman, "I" => Numbers::Roman, _ => Numbers::Plain }
}

/// Left edge, first line and tab of a level of a list.
fn level_edges(how: &Node) -> (f32, f32, Option<f32>) {
    let Some(p) = how.kid("list-level-properties") else { return (0.0, 0.0, None) };
    if let Some(l) = p.kid("list-level-label-alignment") {
        return (len(l, "fo:margin-left").unwrap_or(0.0), len(l, "fo:text-indent").unwrap_or(0.0), len(l, "list-tab-stop-position"));
    }
    let (space, wide) = (len(p, "space-before").unwrap_or(0.0), len(p, "min-label-width").unwrap_or(0.0));
    (space + wide, -wide, None)
}

struct Now {
    para: Para,
    /// The last sign was a space, or nothing has come yet.
    space: bool,
}

/// Both files of a document: its styles, and the tree of its content.
pub fn open(path: &Path) -> Read<(Option<Pack>, Styles, Node)> {
    let mut styles = Styles::default();
    if super::ending(path).starts_with('f') {
        let mut flat = Markup::new(std::io::BufReader::new(std::fs::File::open(path).map_err(|_| Trouble::Missing)?)).root();
        let body = flat.kids.iter().position(|k| &*k.name == "body").ok_or(Trouble::Damaged)?;
        let body = flat.kids.remove(body);
        flat.kids.into_iter().for_each(|k| styles.take(k, false));
        return Ok((None, styles, body));
    }
    let mut pack = Pack::open(path)?;
    if locked(&mut pack) {
        return Err(Trouble::Locked);
    }
    if let Some(tree) = pack.tree("styles.xml") {
        tree.kids.into_iter().for_each(|k| styles.take(k, true));
    }
    let mut content = pack.tree("content.xml").ok_or(Trouble::Damaged)?;
    let body = content.kids.iter().position(|k| &*k.name == "body").ok_or(Trouble::Damaged)?;
    let body = content.kids.remove(body);
    content.kids.into_iter().for_each(|k| styles.take(k, false));
    Ok((Some(pack), styles, body))
}

pub fn locked(pack: &mut Pack) -> bool {
    pack.read("META-INF/manifest.xml", 16 << 20).is_some_and(|m| memchr::memmem::find(&m, b"encryption-data").is_some())
}

pub fn title(pack: Option<&mut Pack>) -> Option<String> {
    let title = pack?.tree("meta.xml")?.at(&["meta", "title"])?.all_text().trim().to_owned();
    (!title.is_empty()).then_some(title)
}

pub fn text(path: &Path) -> Read<Doc> {
    let (mut pack, styles, body) = open(path)?;
    let body = body.kid("text").ok_or(Trouble::Damaged)?;
    let mut doc = Doc { title: title(pack.as_mut()), ..Doc::default() };
    let mut looks = Looks::default();
    let mut odf = Odf::new(&mut doc, &mut looks, styles, pack.as_mut());
    odf.base = odf.plain("paragraph");
    for node in &body.kids {
        let known = odf.sections.len();
        let at = odf.doc.blocks.len();
        let blocks = odf.blocks(std::slice::from_ref(node));
        odf.sections[known..].iter_mut().filter(|s| s.0 == usize::MAX).for_each(|s| s.0 = at);
        odf.doc.blocks.extend(blocks);
    }
    // Which page every part is on, and what is at its edges.
    let mut master = odf.styles.other("master-page", "Standard").map(|_| "Standard".to_owned()).or_else(|| odf.styles.masters.first().cloned()).unwrap_or_default();
    let changes = std::mem::take(&mut odf.sections);
    odf.edge = true;
    odf.in_note = false;
    let mut out: Vec<Section> = vec![];
    if changes.first().is_none_or(|c| c.0 > 0) {
        out.push(section(&mut odf, &master, 0));
    }
    for (at, name, columns) in changes.into_iter().take(5000) {
        match name {
            Some(name) => {
                master = name;
                out.push(section(&mut odf, &master, at));
            }
            None => {
                let mut s = out.last().cloned().unwrap_or_else(|| section(&mut odf, &master, 0));
                (s.from, s.same_page) = (at, true);
                s.columns = columns.as_ref().and_then(|c| c.int("column-count")).unwrap_or(1).clamp(1, 8) as usize;
                s.gap = columns.as_ref().and_then(|c| len(c, "column-gap")).unwrap_or(14.0);
                out.push(s);
            }
        }
    }
    odf.doc.sections = out;
    odf.doc.even_differs = odf.doc.sections.iter().any(|s| s.heads[2].is_some() || s.feet[2].is_some());
    Ok(doc.finish(path))
}

fn section(odf: &mut Odf, master: &str, from: usize) -> Section {
    let mut out = Section { from, ..Section::default() };
    let Some(page) = odf.styles.other("master-page", master).cloned() else { return out };
    let layout = page.attr("page-layout-name").and_then(|n| odf.styles.other("page-layout", n)).cloned();
    let (mut above, mut below) = (0.0, 0.0);
    if let Some(layout) = &layout {
        if let Some(p) = layout.kid("page-layout-properties") {
            (out.width, out.height) = (len(p, "fo:page-width").unwrap_or(out.width), len(p, "fo:page-height").unwrap_or(out.height));
            if let Some(m) = len(p, "fo:margin") {
                out.margin = [m; 4];
            }
            for (side, name) in out.margin.iter_mut().zip(["fo:margin-top", "fo:margin-right", "fo:margin-bottom", "fo:margin-left"]) {
                *side = len(p, name).unwrap_or(*side);
            }
            if let Some(c) = p.kid("columns") {
                out.columns = c.int("column-count").unwrap_or(1).clamp(1, 8) as usize;
                out.gap = len(c, "column-gap").unwrap_or(14.0);
            }
            out.numbers = format_of(p.attr("num-format").unwrap_or("1"));
            if let Some(c) = p.attr("fo:background-color").and_then(css::colour) {
                odf.doc.paper.get_or_insert(c);
            }
        }
        let room = |name: &str| layout.at(&[name, "header-footer-properties"]).map_or(0.0, |p| len(p, "fo:min-height").or_else(|| len(p, "svg:height")).unwrap_or(0.0) + 0.0);
        (above, below) = (room("header-style"), room("footer-style"));
    }
    (out.head_at, out.foot_at) = (out.margin[0], out.margin[2]);
    // One layout for the first page, another for those that follow.
    let rest = page.attr("next-style-name").filter(|n| *n != master).and_then(|n| odf.styles.other("master-page", n)).cloned();
    let edges = |odf: &mut Odf, page: &Node| -> [Option<Vec<Block>>; 6] {
        ["header", "header-first", "header-left", "footer", "footer-first", "footer-left"].map(|n| page.kid(n).filter(|h| h.attr("display") != Some("false")).map(|h| odf.blocks(&h.kids)))
    };
    let [mut h, mut hf, he, mut f, mut ff, fe] = edges(odf, &page);
    out.first_differs = hf.is_some() || ff.is_some();
    if let Some(rest) = rest {
        let [h2, _, _, f2, _, _] = edges(odf, &rest);
        (hf, ff) = (Some(h.take().unwrap_or_default()), Some(f.take().unwrap_or_default()));
        (h, f) = (h2, f2);
        out.first_differs = true;
    }
    if h.is_some() || hf.as_ref().is_some_and(|b| !b.is_empty()) {
        out.margin[0] += above;
    }
    if f.is_some() || ff.as_ref().is_some_and(|b| !b.is_empty()) {
        out.margin[2] += below;
    }
    out.heads = [h, hf, he];
    out.feet = [f, ff, fe];
    out
}

/// A number format as Excel writes it.
pub fn format_code(node: &Node, styles: &Styles, depth: usize) -> String {
    let mut own = String::new();
    let mut paint = "";
    let long = |n: &Node| n.attr("number:style") == Some("long");
    let quote = |text: &str| if text.is_empty() { String::new() } else { format!("\"{}\"", text.replace('"', "")) };
    let digits = |n: &Node| {
        let least = n.int("min-integer-digits").unwrap_or(0).clamp(0, 30) as usize;
        let places = n.int("decimal-places").unwrap_or(0).clamp(0, 30) as usize;
        let sure = n.int("min-decimal-places").map_or(places, |m| m.clamp(0, places as i64) as usize);
        let mut whole = "0".repeat(least);
        if n.attr("grouping") == Some("true") {
            let filled = format!("{:#>4}", whole);
            let at = filled.len() - 3;
            whole = format!("{},{}", &filled[..at], &filled[at..]);
        } else if whole.is_empty() {
            whole.push('#');
        }
        let shift = match n.attr("display-factor").and_then(|f| f.parse::<f64>().ok()) { Some(f) if f >= 1e6 => ",,", Some(f) if f >= 1e3 => ",", _ => "" };
        format!("{whole}{}{}{}{shift}", if places > 0 { "." } else { "" }, "0".repeat(sure), "#".repeat(places - sure))
    };
    let whole = node.attr("truncate-on-overflow") == Some("false");
    for part in &node.kids {
        match &*part.name {
            "number" => if part.attr("decimal-places").is_none() && part.attr("min-integer-digits").is_none_or(|m| m == "1") && part.attr("grouping") != Some("true") { own += "General" } else { own += &digits(part) },
            "scientific-number" => own += &format!("{}E+{}", digits(part), "0".repeat(part.int("min-exponent-digits").unwrap_or(2).clamp(1, 5) as usize)),
            "fraction" => {
                let n = part.int("min-denominator-digits").unwrap_or(1).clamp(1, 5) as usize;
                own += &format!("# {}/{}", "?".repeat(n), "?".repeat(n));
            }
            "text" => match &*part.all_text() { "%" => own.push('%'), t => own += &quote(t) },
            "currency-symbol" => own += &quote(&part.all_text()),
            "text-content" => own.push('@'),
            "boolean" => own += "General",
            "day" => own += if long(part) { "dd" } else { "d" },
            "day-of-week" => own += if long(part) { "dddd" } else { "ddd" },
            "month" => own += match (part.attr("textual") == Some("true"), long(part)) { (true, true) => "mmmm", (true, _) => "mmm", (_, true) => "mm", _ => "m" },
            "year" => own += if long(part) { "yyyy" } else { "yy" },
            "hours" => own += match (whole, long(part)) { (true, true) => "[hh]", (true, _) => "[h]", (_, true) => "hh", _ => "h" },
            "minutes" => own += if long(part) { "mm" } else { "m" },
            "seconds" => {
                own += if long(part) { "ss" } else { "s" };
                let n = part.int("decimal-places").unwrap_or(0).clamp(0, 6) as usize;
                if n > 0 {
                    own += &format!(".{}", "0".repeat(n));
                }
            }
            "am-pm" => own += "AM/PM",
            "text-properties" => paint = match part.attr("fo:color").and_then(css::colour) { Some([200..=255, 0..=80, 0..=80]) => "[Red]", Some([0..=80, 0..=80, 150..=255]) => "[Blue]", Some([0..=80, 90..=255, 0..=80]) => "[Green]", _ => "" },
            _ => {}
        }
    }
    own.insert_str(0, paint);
    if depth == 0 {
        // Other formats for other numbers come first, each with its condition.
        let mut out = vec![];
        for map in node.each("map").take(3) {
            let when = map.attr("condition").unwrap_or_default().trim().trim_start_matches("value()").replace(' ', "").replace("!=", "<>");
            let kinds = ["number-style", "currency-style", "percentage-style", "date-style", "time-style", "text-style", "boolean-style"];
            if let Some(to) = map.attr("apply-style-name").and_then(|n| kinds.iter().find_map(|k| styles.other(k, n))) {
                out.push(format!("[{when}]{}", format_code(to, styles, 1)));
            }
        }
        out.push(own);
        return out.join(";");
    }
    own
}

/// Looks at the parts of a content file that come before what is in it, and leaves the reader at the body.
pub fn before_body(markup: &mut Markup, styles: &mut Styles) -> bool {
    loop {
        let (node, empty) = match markup.next() {
            Some(Token::Open(t)) => match &*t.name {
                "body" => return true,
                "font-face-decls" | "automatic-styles" | "styles" | "master-styles" | "scripts" | "meta" | "settings" => (Node::of(&t), t.empty),
                _ => continue,
            },
            Some(_) => continue,
            None => return false,
        };
        let tree = markup.tree(node, empty);
        styles.take(tree, false);
    }
}

/// The number a date or a time is in a sheet.
pub fn moment(date: Option<&str>, time: Option<&str>) -> Option<f64> {
    if let Some(d) = date {
        return super::xlsx::iso(d);
    }
    // "PT36H05M07.5S"
    let time = time?.strip_prefix("PT")?;
    let (mut total, mut n) = (0.0, String::new());
    for c in time.chars() {
        match c {
            'H' | 'M' | 'S' => total += std::mem::take(&mut n).parse::<f64>().ok()? * match c { 'H' => 3600.0, 'M' => 60.0, _ => 1.0 },
            c => n.push(c),
        }
    }
    Some(total / 86400.0).filter(|t| t.is_finite())
}

pub fn rgb_of(props: &Node, name: &str) -> Option<Rgb> {
    css::colour(props.attr(name)?)
}
