//! Word's documents since 2007.

use crate::t;
use super::dml::{self, Dml, EMU, Theme, hex};
use super::markup::{Markup, Node, Token};
use super::pack::{Links, Pack, beside};
use super::shape::{At, Beside, Frame, From, Place, Shape, Stroke};
use super::*;

/// Twentieths of a point.
fn twips(node: &Node, name: &str) -> Option<f32> {
    let text = node.attr(name)?;
    let (number, k) = [("pt", 1.0), ("in", 72.0), ("cm", 28.3465), ("mm", 2.83465)].into_iter().find_map(|(unit, k)| Some((text.strip_suffix(unit)?, k))).unwrap_or((text, 0.05));
    Some((number.trim().parse::<f32>().ok()? * k).clamp(-5000.0, 5000.0))
}

/// Whether a switch like `<w:b/>` is on.
fn on(node: &Node) -> bool {
    !matches!(node.attr("val"), Some("0" | "false" | "off" | "none"))
}

struct Style {
    based: Option<String>,
    kind: String,
    node: Node,
}

#[derive(Default)]
struct Styles {
    all: HashMap<String, Style>,
    letters: Node,
    para: Node,
    /// The styles of paragraphs, letters and tables that name none.
    usual: HashMap<String, String>,
}

impl Styles {
    fn read(tree: Option<Node>) -> Styles {
        let mut out = Styles::default();
        let Some(tree) = tree else { return out };
        if let Some(d) = tree.kid("docDefaults") {
            out.letters = d.at(&["rPrDefault", "rPr"]).cloned().unwrap_or_default();
            out.para = d.at(&["pPrDefault", "pPr"]).cloned().unwrap_or_default();
        }
        for node in tree.kids.into_iter().filter(|k| *k.name == *"style").take(20_000) {
            let Some(id) = node.attr("styleId").map(str::to_owned) else { continue };
            let kind = node.attr("type").unwrap_or("paragraph").to_owned();
            if matches!(node.attr("default"), Some("1" | "true")) {
                out.usual.insert(kind.clone(), id.clone());
            }
            out.all.insert(id, Style { based: node.val("basedOn").map(str::to_owned), kind, node });
        }
        out
    }

    /// A style after those it builds on.
    fn chain(&self, id: Option<&str>, kind: &str) -> Vec<&Node> {
        let mut now = id.filter(|i| self.all.contains_key(*i)).or_else(|| self.usual.get(kind).map(String::as_str));
        let mut out = vec![];
        while let Some(style) = now.and_then(|i| self.all.get(i)).filter(|s| s.kind == kind && out.len() < 24) {
            out.push(&style.node);
            now = style.based.as_deref();
        }
        out.reverse();
        out
    }
}

#[derive(Clone)]
struct Level {
    start: u32,
    numbers: Numbers,
    bullet: bool,
    text: String,
    right: bool,
    plain: bool,
    node: Node,
    style: Option<String>,
}

#[derive(Default)]
#[allow(clippy::type_complexity)]
struct Lists {
    kinds: HashMap<String, Vec<Level>>,
    /// The list each number id stands for, and levels it changes or starts anew.
    ids: HashMap<String, (String, HashMap<usize, Level>, HashMap<usize, u32>)>,
}

fn level(node: &Node) -> Level {
    let format = node.val("numFmt").or_else(|| node.at(&["AlternateContent", "Choice", "numFmt"]).and_then(|n| n.attr("val"))).unwrap_or("decimal");
    let numbers = match format {
        "decimalZero" => Numbers::Padded,
        "lowerLetter" => Numbers::Lower,
        "upperLetter" => Numbers::Upper,
        "lowerRoman" => Numbers::SmallRoman,
        "upperRoman" => Numbers::Roman,
        "ordinal" => Numbers::Ordinal,
        "none" => Numbers::None,
        _ => Numbers::Plain,
    };
    Level {
        start: node.val("start").and_then(|s| s.parse().ok()).unwrap_or(1),
        numbers,
        bullet: format == "bullet",
        text: node.val("lvlText").unwrap_or_default().to_owned(),
        right: matches!(node.val("lvlJc"), Some("right" | "end")),
        plain: node.kid("isLgl").is_some_and(on),
        style: node.val("pStyle").map(str::to_owned),
        node: node.clone(),
    }
}

impl Lists {
    fn read(tree: Option<Node>, styles: &Styles) -> Lists {
        let mut out = Lists::default();
        let Some(tree) = tree else { return out };
        let mut links = vec![];
        for a in tree.each("abstractNum").take(5000) {
            let Some(id) = a.attr("abstractNumId") else { continue };
            if let Some(style) = a.val("numStyleLink") {
                links.push((id.to_owned(), style.to_owned()));
            }
            out.kinds.insert(id.into(), a.each("lvl").take(9).map(level).collect());
        }
        for n in tree.each("num").take(20_000) {
            let (Some(id), Some(kind)) = (n.attr("numId"), n.val("abstractNumId")) else { continue };
            let (mut own, mut starts) = (HashMap::new(), HashMap::new());
            for o in n.each("lvlOverride") {
                let at = o.int("ilvl").unwrap_or(0).clamp(0, 8) as usize;
                if let Some(l) = o.kid("lvl") {
                    own.insert(at, level(l));
                }
                if let Some(s) = o.val("startOverride").and_then(|s| s.parse().ok()) {
                    starts.insert(at, s);
                }
            }
            out.ids.insert(id.into(), (kind.into(), own, starts));
        }
        for (id, style) in links {
            let num = styles.all.get(&style).and_then(|s| s.node.at(&["pPr", "numPr"])).and_then(|n| n.val("numId"));
            if let Some(levels) = num.and_then(|n| out.ids.get(n)).and_then(|n| out.kinds.get(&n.0)).cloned().filter(|l| !l.is_empty()) {
                out.kinds.insert(id, levels);
            }
        }
        out
    }

    fn level(&self, id: &str, at: usize) -> Option<&Level> {
        let (kind, own, _) = self.ids.get(id)?;
        own.get(&at).or_else(|| self.kinds.get(kind)?.get(at))
    }
}

/// The looks a paragraph starts from.
#[derive(Clone)]
struct Base {
    para: ParaLook,
    letters: Look,
    number: Option<(String, usize)>,
    level: u8,
}

struct Field {
    says: String,
    /// Past the instruction, in what it made.
    result: bool,
    link: Option<Arc<str>>,
    /// The result is replaced by a number that we know better.
    counted: bool,
}

pub(super) struct Reader {
    pack: Pack,
    doc: Doc,
    looks: Looks,
    theme: Theme,
    links: Links,
    styles: Arc<Styles>,
    lists: Arc<Lists>,
    counts: HashMap<String, [Option<u32>; 9]>,
    started: std::collections::HashSet<(String, usize)>,
    known: HashMap<(String, Vec<usize>, Option<Rgb>), Base>,
    fields: Vec<Field>,
    names: Vec<String>,
    notes: HashMap<String, Node>,
    ends: HashMap<String, Node>,
    note_links: Links,
    end_links: Links,
    after: Vec<(String, Node)>,
    /// Page numbers are only counted in headers and footers.
    edge: bool,
    /// The colour of letters inside a shape that names one.
    ink: Option<Rgb>,
    /// The number of the note that is being read.
    note: Option<String>,
    depth: usize,
}

/// The paragraph being written.
struct Now {
    para: Para,
    look: Arc<ParaLook>,
    done: Vec<Block>,
}

pub fn read(path: &Path) -> Read<Doc> {
    let mut pack = Pack::open(path)?;
    let part = pack.start("word/document.xml").ok_or(Trouble::Damaged)?;
    let links = pack.links(&part);
    let find = |links: &Links, kind: &str| links.kind(kind).map_or_else(|| beside(&part, &format!("{kind}.xml")), str::to_owned);
    let theme = Theme::read(&mut pack, &links.kind("theme").map_or_else(|| beside(&part, "theme/theme1.xml"), str::to_owned));
    let styles = Styles::read(pack.tree(&find(&links, "styles")));
    let lists = Lists::read(pack.tree(&find(&links, "numbering")), &styles);
    let notes = |pack: &mut Pack, kind: &str, one: &str| -> (HashMap<String, Node>, Links) {
        let part = find(&links, kind);
        let all = pack.tree(&part).map(|t| t.kids.into_iter().filter(|k| *k.name == *one && !matches!(k.attr("type"), Some("separator" | "continuationSeparator" | "continuationNotice"))).filter_map(|k| Some((k.attr("id")?.to_owned(), k))).collect());
        (all.unwrap_or_default(), pack.links(&part))
    };
    let (foot, note_links) = notes(&mut pack, "footnotes", "footnote");
    let (ends, end_links) = notes(&mut pack, "endnotes", "endnote");
    let settings = pack.tree(&find(&links, "settings"));
    let title = pack.title();
    let body = pack.text(&part).ok_or(Trouble::TooLarge)?;
    let mut reader = Reader {
        pack,
        doc: Doc { title, even_differs: settings.and_then(|s| s.kid("evenAndOddHeaders").map(on)).unwrap_or(false), ..Doc::default() },
        looks: Looks::default(),
        theme,
        links,
        styles: styles.into(),
        lists: lists.into(),
        counts: HashMap::new(),
        started: Default::default(),
        known: HashMap::new(),
        fields: vec![],
        names: vec![],
        notes: foot,
        ends,
        note_links,
        end_links,
        after: vec![],
        edge: false,
        ink: None,
        note: None,
        depth: 0,
    };
    reader.body(&body);
    Ok(reader.doc.finish(path))
}

impl Reader {
    fn body(&mut self, bytes: &[u8]) {
        let mut markup = Markup::new(bytes);
        let (mut inside, mut whole) = (false, false);
        let mut section = 0;
        loop {
            let node = match markup.next() {
                None => break,
                Some(Token::Open(tag)) if inside && !matches!(&*tag.name, "sdt" | "sdtContent" | "customXml" | "ins" | "moveTo" | "smartTag") => {
                    let (node, empty) = (Node::of(&tag), tag.empty);
                    markup.tree(node, empty)
                }
                Some(Token::Open(tag)) => {
                    inside |= tag.name == "body";
                    if tag.name == "background" {
                        self.doc.paper = tag.attr("color").and_then(|c| hex(&c));
                    }
                    continue;
                }
                Some(Token::Close(name)) => {
                    whole |= name == "body";
                    inside &= !whole;
                    continue;
                }
                _ => continue,
            };
            if &*node.name == "sectPr" {
                self.section(&node, section);
                section = self.doc.blocks.len();
                continue;
            }
            let blocks = self.block(&node, &[]);
            self.doc.blocks.extend(blocks);
            if let Some(s) = node.at(&["pPr", "sectPr"]).filter(|_| &*node.name == "p") {
                self.section(s, section);
                section = self.doc.blocks.len();
            }
        }
        if !whole {
            self.doc.trouble = Some(t!("The end of this document is damaged, so it is missing here"));
        }
        if section < self.doc.blocks.len() {
            let last = self.doc.sections.last().cloned().unwrap_or_default();
            self.doc.sections.push(Section { from: section, same_page: section > 0, ..last });
        }
        self.end_notes();
    }

    fn end_notes(&mut self) {
        let after = std::mem::take(&mut self.after);
        if after.is_empty() {
            return;
        }
        self.doc.blocks.push(Block::Rule);
        std::mem::swap(&mut self.links, &mut self.end_links);
        for (number, node) in after {
            self.names.push(format!("endnote-{number}"));
            self.note = Some(number);
            let blocks = self.blocks(&node.kids, &[]);
            self.doc.blocks.extend(blocks);
        }
        self.note = None;
        std::mem::swap(&mut self.links, &mut self.end_links);
    }

    fn section(&mut self, node: &Node, from: usize) {
        let mut out = Section { from, ..Section::default() };
        if let Some(size) = node.kid("pgSz") {
            out.width = twips(size, "w").unwrap_or(612.0);
            out.height = twips(size, "h").unwrap_or(792.0);
        } else {
            (out.width, out.height) = (612.0, 792.0);
        }
        if let Some(m) = node.kid("pgMar") {
            out.margin = ["top", "right", "bottom", "left"].map(|n| twips(m, n).unwrap_or(72.0));
            out.margin[3] += twips(m, "gutter").unwrap_or(0.0);
            out.head_at = twips(m, "header").unwrap_or(36.0);
            out.foot_at = twips(m, "footer").unwrap_or(36.0);
        }
        if let Some(c) = node.kid("cols") {
            out.columns = c.int("num").unwrap_or_else(|| c.each("col").count().max(1) as i64).clamp(1, 8) as usize;
            out.gap = twips(c, "space").unwrap_or(36.0);
        }
        out.first_differs = node.kid("titlePg").is_some_and(on);
        out.same_page = node.val("type") == Some("continuous");
        if let Some(n) = node.kid("pgNumType") {
            out.number_from = n.int("start").map(|n| n.clamp(0, 1_000_000) as u32);
            out.numbers = match n.attr("fmt") { Some("lowerRoman") => Numbers::SmallRoman, Some("upperRoman") => Numbers::Roman, Some("lowerLetter") => Numbers::Lower, Some("upperLetter") => Numbers::Upper, _ => Numbers::Plain };
        }
        // What a section does not say about its edges is as before.
        if let Some(last) = self.doc.sections.last() {
            (out.heads, out.feet) = (last.heads.clone(), last.feet.clone());
        }
        for r in &node.kids {
            let head = match &*r.name { "headerReference" => true, "footerReference" => false, _ => continue };
            let at = match r.attr("type") { Some("first") => 1, Some("even") => 2, _ => 0 };
            let blocks = r.attr("r:id").and_then(|id| self.links.part(id)).map(str::to_owned).map(|part| self.edge(&part));
            if head { out.heads[at] = blocks } else { out.feet[at] = blocks }
        }
        self.doc.sections.push(out);
    }

    fn edge(&mut self, part: &str) -> Vec<Block> {
        let Some(tree) = self.pack.tree(part) else { return vec![] };
        let links = self.pack.links(part);
        let links = std::mem::replace(&mut self.links, links);
        let fields = std::mem::take(&mut self.fields);
        self.edge = true;
        let blocks = self.blocks(&tree.kids, &[]);
        self.edge = false;
        self.links = links;
        self.fields = fields;
        blocks
    }

    fn blocks(&mut self, nodes: &[Node], over: &[&Node]) -> Vec<Block> {
        if self.depth > 20 {
            return vec![];
        }
        self.depth += 1;
        let out = nodes.iter().flat_map(|n| self.block(n, over)).collect();
        self.depth -= 1;
        out
    }

    fn block(&mut self, node: &Node, over: &[&Node]) -> Vec<Block> {
        match &*node.name {
            "p" => self.para(node, over),
            "tbl" => vec![Block::Table(self.table(node).into())],
            "sdt" => node.kid("sdtContent").map(|c| self.blocks(&c.kids, over)).unwrap_or_default(),
            "sdtContent" | "customXml" | "ins" | "moveTo" | "smartTag" => self.blocks(&node.kids, over),
            "AlternateContent" => node.kid("Choice").or(node.kid("Fallback")).map(|c| self.blocks(&c.kids, over)).unwrap_or_default(),
            "bookmarkStart" => {
                self.names.extend(node.attr("name").map(str::to_owned));
                vec![]
            }
            "oMathPara" => self.para(&Node { name: "p".into(), kids: vec![node.clone()], ..Node::default() }, over),
            _ => vec![],
        }
    }

    // ---- looks

    /// Whether letters are hidden is returned; all else goes into the look.
    fn letters(&self, look: &mut Look, props: &Node) -> bool {
        let mut hidden = false;
        for k in &props.kids {
            let value = k.attr("val").unwrap_or_default();
            match &*k.name {
                "rFonts" => {
                    let theme = k.attr("asciiTheme").or(k.attr("hAnsiTheme"));
                    let name = match theme {
                        Some(t) => Some(if t.starts_with("major") { self.theme.major.clone() } else { self.theme.minor.clone() }),
                        None => k.attr("ascii").or(k.attr("hAnsi")).map(str::to_owned),
                    };
                    if let Some(name) = name.filter(|n| !n.is_empty() && **n != *look.font) {
                        look.font = name.as_str().into();
                    }
                }
                "sz" => look.size = k.num("val").map_or(look.size, |s| (s / 2.0).clamp(1.0, 800.0)),
                "b" => look.bold = on(k),
                "i" => look.italic = on(k),
                "u" => look.under = match value { "none" => Under::None, "double" => Under::Double, v if v.starts_with("dot") || v.starts_with("dash") => Under::Dotted, v if v.starts_with("wav") => Under::Wavy, _ => Under::Single },
                "strike" | "dstrike" => look.strike = on(k),
                "color" => look.colour = self.themed(k, "themeColor", "themeTint", "themeShade").or_else(|| hex(value)),
                "highlight" => look.back = dml::named(value),
                "shd" => look.back = self.shade(k).or(look.back),
                "vertAlign" => look.rise = match value { "superscript" => Rise::Super, "subscript" => Rise::Sub, _ => Rise::None },
                "caps" => look.caps = if on(k) { Caps::All } else { Caps::None },
                "smallCaps" => look.caps = if on(k) { Caps::Small } else { Caps::None },
                "spacing" => look.spacing = twips(k, "val").unwrap_or(0.0).clamp(-20.0, 100.0),
                "vanish" => hidden = on(k),
                _ => {}
            }
        }
        hidden
    }

    fn themed(&self, node: &Node, colour: &str, tint: &str, shade: &str) -> Option<Rgb> {
        let base = self.theme.colour(node.attr(colour)?)?;
        let part = |name: &str| node.attr(name).and_then(|t| u8::from_str_radix(t, 16).ok()).map(|t| t as f32 / 255.0);
        let (h, s, l) = dml::to_hsl(base);
        Some(match (part(tint), part(shade)) {
            (Some(t), _) => dml::from_hsl(h, s, l * t + 1.0 - t),
            (_, Some(t)) => dml::from_hsl(h, s, l * t),
            _ => base,
        })
    }

    fn shade(&self, node: &Node) -> Option<Rgb> {
        let fill = self.themed(node, "themeFill", "themeFillTint", "themeFillShade").or_else(|| node.attr("fill").and_then(hex));
        // Patterns: mixed from both colours.
        let part = match node.attr("val") {
            Some("solid") => 1.0,
            Some(p) => p.strip_prefix("pct").and_then(|p| p.parse::<f32>().ok()).map_or(0.0, |p| (p / 100.0).clamp(0.0, 1.0)),
            None => 0.0,
        };
        if part == 0.0 {
            return fill;
        }
        let (front, back) = (node.attr("color").and_then(hex).unwrap_or([0; 3]), fill.unwrap_or([255; 3]));
        Some(std::array::from_fn(|i| (front[i] as f32 * part + back[i] as f32 * (1.0 - part)) as u8))
    }

    /// None: nothing said. Some(None): said to have none.
    fn border(&self, node: &Node) -> Option<Border> {
        let kind = match node.attr("val")? {
            "nil" | "none" => return None,
            "double" | "triple" | "thinThickSmallGap" | "thickThinSmallGap" => Under::Double,
            v if v.contains("dot") || v.contains("dash") => Under::Dotted,
            _ => Under::Single,
        };
        let colour = self.themed(node, "themeColor", "themeTint", "themeShade").or_else(|| node.attr("color").and_then(hex));
        Some(Border { width: (node.num("sz").unwrap_or(4.0) / 8.0).clamp(0.25, 12.0), colour, kind })
    }

    fn shape_para(&self, look: &mut ParaLook, props: &Node) {
        for k in &props.kids {
            match &*k.name {
                "jc" => look.align = match k.attr("val") { Some("center") => Align::Centre, Some("right" | "end") => Align::Right, Some("both" | "distribute") => Align::Justify, _ => Align::Left },
                "ind" => {
                    look.left = twips(k, "left").or(twips(k, "start")).unwrap_or(look.left);
                    look.right = twips(k, "right").or(twips(k, "end")).unwrap_or(look.right);
                    look.first = twips(k, "hanging").map(|h| -h).or(twips(k, "firstLine")).unwrap_or(look.first);
                }
                "spacing" => {
                    let auto = |name| matches!(k.attr(name), Some("1" | "true"));
                    look.before = if auto("beforeAutospacing") { 14.0 } else { twips(k, "before").unwrap_or(look.before) };
                    look.after = if auto("afterAutospacing") { 14.0 } else { twips(k, "after").unwrap_or(look.after) };
                    let rule = k.attr("lineRule");
                    if let Some(line) = k.num("line") {
                        look.line = match rule {
                            Some("exact") => Spacing::Exact((line / 20.0).clamp(1.0, 1600.0)),
                            Some("atLeast") => Spacing::AtLeast((line / 20.0).clamp(0.0, 1600.0)),
                            _ => Spacing::Times((line / 240.0).clamp(0.06, 20.0)),
                        };
                    }
                }
                "tabs" => {
                    for t in k.each("tab").take(100) {
                        let Some(at) = twips(t, "pos") else { continue };
                        look.tabs.retain(|o| (o.at - at).abs() > 0.5);
                        let align = match t.attr("val") { Some("clear" | "bar") => continue, Some("center") => Align::Centre, Some("right" | "end") => Align::Right, Some("decimal") => Align::Justify, _ => Align::Left };
                        let leader = match t.attr("leader") { Some("dot") => Some('.'), Some("middleDot") => Some('·'), Some("hyphen") => Some('-'), Some("underscore" | "heavy") => Some('_'), _ => None };
                        look.tabs.push(Tab { at, align, leader });
                    }
                    look.tabs.sort_by(|a, b| a.at.total_cmp(&b.at));
                }
                "keepNext" => look.keep_next = on(k),
                "keepLines" => look.keep_lines = on(k),
                "pageBreakBefore" => look.page_before = on(k),
                "contextualSpacing" => look.close = on(k),
                "shd" => look.fill = self.shade(k),
                "bidi" => look.rtl = on(k),
                "pBdr" => for (i, side) in ["top", "right", "bottom", "left"].iter().enumerate() {
                    if let Some(b) = k.kid(side) {
                        look.borders[i] = self.border(b);
                    }
                },
                _ => {}
            }
        }
    }

    fn base(&mut self, style: Option<&str>, over: &[&Node]) -> Base {
        let key = (style.unwrap_or_default().to_owned(), over.iter().map(|n| *n as *const Node as usize).collect::<Vec<_>>(), self.ink);
        if let Some(known) = self.known.get(&key) {
            return known.clone();
        }
        let styles = self.styles.clone();
        let lists = self.lists.clone();
        let mut out = Base { para: ParaLook::default(), letters: Look { colour: self.ink, ..Look::default() }, number: None, level: 0 };
        self.letters(&mut out.letters, &styles.letters);
        self.shape_para(&mut out.para, &styles.para);
        for node in over {
            node.kid("rPr").map(|r| self.letters(&mut out.letters, r));
            if let Some(p) = node.kid("pPr") {
                self.shape_para(&mut out.para, p);
            }
        }
        for node in styles.chain(style, "paragraph") {
            node.kid("rPr").map(|r| self.letters(&mut out.letters, r));
            let name = node.val("name").unwrap_or_default().to_lowercase();
            if let Some(n) = name.strip_prefix("heading ").and_then(|n| n.trim().parse::<u8>().ok()).filter(|n| (1..=9).contains(n)) {
                out.level = n;
            }
            let Some(p) = node.kid("pPr") else { continue };
            if let Some(n) = p.val("outlineLvl").and_then(|n| n.parse::<u8>().ok()) {
                out.level = if n < 9 { n + 1 } else { 0 };
            }
            if let Some(n) = p.kid("numPr") {
                let id = n.val("numId").map(str::to_owned).or_else(|| out.number.as_ref().map(|n| n.0.clone())).unwrap_or_default();
                let own = node.attr("styleId");
                let at = n.val("ilvl").and_then(|l| l.parse().ok()).or_else(|| (0..9).find(|i| lists.level(&id, *i).is_some_and(|l| l.style.is_some() && l.style.as_deref() == own))).unwrap_or(0);
                if let Some(l) = lists.level(&id, at).and_then(|l| l.node.kid("pPr")) {
                    self.shape_para(&mut out.para, l);
                }
                out.number = Some((id, at));
            }
            self.shape_para(&mut out.para, p);
        }
        out.para.style = style.unwrap_or_default().into();
        if self.known.len() < 4096 {
            self.known.insert(key, out.clone());
        }
        out
    }

    fn marker(&mut self, id: &str, at: usize, letters: &Look) -> Option<Marker> {
        let lists = self.lists.clone();
        let level = lists.level(id, at)?;
        let (kind, _, starts) = lists.ids.get(id)?;
        let counts = self.counts.entry(kind.clone()).or_default();
        if let Some(from) = starts.get(&at) && self.started.insert((id.to_owned(), at)) {
            counts[at] = Some(from.saturating_sub(1));
        }
        counts[at] = Some(counts[at].map_or(level.start, |n| n.saturating_add(1)));
        counts[at + 1..].fill(None);
        let counts = *counts;
        let mut look = Look { under: Under::None, back: None, rise: Rise::None, strike: false, link: None, ..letters.clone() };
        if let Some(r) = level.node.kid("rPr") {
            self.letters(&mut look, r);
        }
        let text = if level.bullet {
            level.text.clone()
        } else {
            let mut out = String::new();
            let mut chars = level.text.chars();
            while let Some(c) = chars.next() {
                let Some(n) = (c == '%').then(|| chars.clone().next()?.to_digit(10)).flatten().filter(|n| (1..=9).contains(n)) else {
                    out.push(c);
                    continue;
                };
                chars.next();
                let i = n as usize - 1;
                let of = lists.level(id, i);
                let numbers = if level.plain && i != at { Numbers::Plain } else { of.map_or(Numbers::Plain, |l| l.numbers) };
                out += &numbers.write(counts[i].or(of.map(|l| l.start)).unwrap_or(1));
            }
            out
        };
        let mended = symbols::mend(&look.font, &text);
        if mended.is_some() {
            look.font = "Arial".into();
        }
        let text = mended.unwrap_or(text);
        (!text.is_empty()).then(|| Marker { text, look: self.looks.letters(look), right: level.right })
    }

    // ---- paragraphs

    fn para(&mut self, node: &Node, over: &[&Node]) -> Vec<Block> {
        let props = node.kid("pPr");
        // A paragraph that was deleted with its mark is gone when nothing is left in it.
        let style = props.and_then(|p| p.val("pStyle"));
        let Base { mut para, mut letters, mut number, mut level } = self.base(style, over);
        if let Some(p) = props {
            if let Some(n) = p.kid("numPr") {
                let id = n.val("numId").map(str::to_owned).or(number.map(|n| n.0)).unwrap_or_default();
                let at = n.val("ilvl").and_then(|l| l.parse::<usize>().ok()).unwrap_or(0).min(8);
                let lists = self.lists.clone();
                if let Some(l) = lists.level(&id, at).and_then(|l| l.node.kid("pPr")) {
                    self.shape_para(&mut para, l);
                }
                if id == "0" {
                    (para.left, para.first) = (0.0, 0.0);
                }
                number = Some((id, at));
            }
            self.shape_para(&mut para, p);
            if let Some(n) = p.val("outlineLvl").and_then(|n| n.parse::<u8>().ok()) {
                level = if n < 9 { n + 1 } else { 0 };
            }
        }
        let base = letters.clone();
        // The mark at the end decides how tall an empty paragraph is, and how its number looks.
        let gone = props.and_then(|p| p.kid("rPr")).is_some_and(|r| self.letters(&mut letters, r) | r.kid("del").is_some());
        let marker = number.filter(|n| n.0 != "0" && !(gone && node.each("r").next().is_none())).and_then(|(id, at)| self.marker(&id, at.min(8), &letters));
        let look = self.looks.para(para);
        let mut now = Now { para: Para { look: look.clone(), marker, level, ..Para::default() }, look, done: vec![] };
        let names = std::mem::take(&mut self.names);
        self.inline(&node.kids, &mut now, &base, 0);
        let holds = !now.para.text.is_empty();
        if !holds && gone && now.para.marker.is_none() {
            self.names.extend(names);
            return now.done;
        }
        // Nothing after a page break: its mark stays on the page before.
        if holds || !now.done.iter().any(|b| matches!(b, Block::PageBreak | Block::ColumnBreak)) {
            if now.para.spans.is_empty() {
                let end = self.looks.letters(letters);
                now.para.push("", &end);
            }
            let block = self.doc.add(now.para);
            now.done.push(block);
        }
        let first = now.done.iter().find_map(|b| if let Block::Para(p) = b { Some(*p) } else { None }).unwrap_or(self.doc.paras.len() as u32);
        for name in names.into_iter().chain(std::mem::take(&mut self.names)) {
            self.doc.names.entry(name).or_insert(first);
        }
        now.done
    }

    fn break_page(&mut self, now: &mut Now, how: Block) {
        let look = now.look.clone();
        let level = now.para.level;
        let before = std::mem::replace(&mut now.para, Para { look, ..Para::default() });
        if !before.text.is_empty() || before.marker.is_some() {
            let block = self.doc.add(before);
            now.done.push(block);
        } else {
            now.para.level = level;
        }
        now.done.push(how);
    }

    fn inline(&mut self, nodes: &[Node], now: &mut Now, base: &Look, depth: usize) {
        if depth > 40 {
            return;
        }
        for node in nodes {
            match &*node.name {
                "r" => self.run(node, now, base),
                "hyperlink" => {
                    let link = match (node.attr("r:id").and_then(|id| self.links.outside(id)), node.attr("anchor")) {
                        (Some(url), Some(place)) if !url.contains('#') => Some(format!("{url}#{place}")),
                        (Some(url), _) => Some(url.to_owned()),
                        (None, place) => place.map(|p| format!("#{p}")),
                    };
                    let base = Look { link: link.map(Into::into).or(base.link.clone()), ..base.clone() };
                    self.inline(&node.kids, now, &base, depth + 1);
                }
                "fldSimple" => {
                    let says = node.attr("instr").unwrap_or_default().to_owned();
                    self.fields.push(Field { says, result: false, link: None, counted: false });
                    self.field_result(now, base);
                    self.inline(&node.kids, now, base, depth + 1);
                    self.fields.pop();
                }
                "sdt" => if let Some(c) = node.kid("sdtContent") {
                    self.inline(&c.kids, now, base, depth + 1);
                },
                "ins" | "moveTo" | "smartTag" | "customXml" | "sdtContent" | "dir" | "bdo" => self.inline(&node.kids, now, base, depth + 1),
                "bookmarkStart" => self.names.extend(node.attr("name").map(str::to_owned)),
                "oMath" | "oMathPara" => self.math(node, now, base, 0),
                "AlternateContent" => if let Some(c) = node.kid("Choice").or(node.kid("Fallback")) {
                    self.inline(&c.kids, now, base, depth + 1);
                },
                _ => {}
            }
        }
    }

    fn field_result(&mut self, now: &mut Now, base: &Look) {
        let Some(field) = self.fields.last_mut() else { return };
        field.result = true;
        let mut words = field.says.split_whitespace();
        let quoted = |text: &str| text.split('"').nth(1).map(str::to_owned);
        match words.next().unwrap_or_default().to_uppercase().as_str() {
            "HYPERLINK" => {
                let (before, local) = field.says.split_once("\\l").unwrap_or((&field.says, ""));
                let url = quoted(before).filter(|u| !u.is_empty());
                let place = quoted(local).or_else(|| local.split_whitespace().next().map(str::to_owned));
                field.link = match (url, place) {
                    (Some(u), Some(p)) => Some(format!("{u}#{p}").into()),
                    (Some(u), None) => Some(u.into()),
                    (None, Some(p)) => Some(format!("#{p}").into()),
                    _ => None,
                };
            }
            "REF" | "PAGEREF" if field.says.contains("\\h") => field.link = words.next().map(|p| format!("#{p}").into()),
            kind @ ("PAGE" | "NUMPAGES" | "SECTIONPAGES") if self.edge => {
                field.counted = true;
                let look = self.looks.letters(base.clone());
                now.para.put(if kind == "PAGE" { Thing::PageNumber } else { Thing::PageCount }, &look);
            }
            _ => {}
        }
    }

    fn run(&mut self, node: &Node, now: &mut Now, base: &Look) {
        let mut look = base.clone();
        if let Some(props) = node.kid("rPr") {
            let styles = self.styles.clone();
            let mut hidden = false;
            if let Some(id) = props.val("rStyle") {
                for s in styles.chain(Some(id), "character") {
                    hidden = s.kid("rPr").is_some_and(|r| self.letters(&mut look, r));
                }
            }
            if self.letters(&mut look, props) || hidden && props.kid("vanish").is_none() {
                return;
            }
        }
        if let Some(link) = self.fields.iter().rev().find_map(|f| f.link.clone()) {
            look.link = Some(link);
        }
        let own = self.looks.letters(look);
        self.run_parts(&node.kids, now, &own, 0);
    }

    fn run_parts(&mut self, parts: &[Node], now: &mut Now, look: &Arc<Look>, depth: usize) {
        for part in parts {
            let seen = self.fields.iter().all(|f| f.result && !f.counted);
            match &*part.name {
                "fldChar" => match part.attr("fldCharType") {
                    Some("begin") if self.fields.len() < 100 => self.fields.push(Field { says: String::new(), result: false, link: None, counted: false }),
                    Some("separate") => self.field_result(now, look),
                    Some("end") => {
                        if self.fields.last().is_some_and(|f| !f.result) {
                            self.field_result(now, look);
                        }
                        self.fields.pop();
                    }
                    _ => {}
                },
                "instrText" => if let Some(f) = self.fields.last_mut().filter(|f| !f.result && f.says.len() < 10_000) {
                    f.says += &part.all_text();
                },
                _ if !seen => {}
                "t" => {
                    let text = part.all_text();
                    let text = text.replace(['\n', '\r', '\t'], " ");
                    match symbols::mend(&look.font, &text) {
                        Some(real) => {
                            let other = self.looks.letters(Look { font: "Arial".into(), ..(**look).clone() });
                            now.para.push(&real, &other);
                        }
                        None => now.para.push(&text, look),
                    }
                }
                "tab" | "ptab" => now.para.push("\t", look),
                "br" => match part.attr("type") {
                    Some("page") if !self.edge && self.depth == 0 => self.break_page(now, Block::PageBreak),
                    Some("column") if !self.edge && self.depth == 0 => self.break_page(now, Block::ColumnBreak),
                    _ => now.para.push("\u{2028}", look),
                },
                "cr" => now.para.push("\u{2028}", look),
                "noBreakHyphen" => now.para.push("\u{2011}", look),
                "softHyphen" => now.para.push("\u{ad}", look),
                "sym" => {
                    let c = part.attr("char").and_then(|c| u32::from_str_radix(c, 16).ok()).and_then(char::from_u32);
                    if let Some(c) = c {
                        let font = part.attr("font").unwrap_or("Symbol");
                        let real = symbols::mend(font, &c.to_string()).unwrap_or_else(|| c.into());
                        now.para.push(&real, look);
                    }
                }
                "footnoteReference" => if let Some(note) = part.attr("id").and_then(|id| self.notes.get(id)).cloned().filter(|_| self.note.is_none() && !self.edge) {
                    self.doc.notes.push(vec![]);
                    let at = self.doc.notes.len() - 1;
                    self.note = Some((at + 1).to_string());
                    std::mem::swap(&mut self.links, &mut self.note_links);
                    let fields = std::mem::take(&mut self.fields);
                    let names = std::mem::take(&mut self.names);
                    let blocks = self.blocks(&note.kids, &[]);
                    std::mem::swap(&mut self.links, &mut self.note_links);
                    (self.fields, self.names, self.note) = (fields, names, None);
                    self.doc.notes[at] = blocks;
                    let raised = self.looks.letters(Look { rise: Rise::Super, ..(**look).clone() });
                    now.para.put(Thing::Note(at as u32), &raised);
                },
                "endnoteReference" => if let Some(note) = part.attr("id").and_then(|id| self.ends.get(id)).cloned().filter(|_| self.note.is_none() && self.after.len() < 10_000) {
                    let number = Numbers::SmallRoman.write(self.after.len() as u32 + 1);
                    let raised = self.looks.letters(Look { rise: Rise::Super, link: Some(format!("#endnote-{number}").into()), ..(**look).clone() });
                    now.para.push(&number, &raised);
                    self.after.push((number, note));
                },
                "footnoteRef" | "endnoteRef" => if let Some(n) = self.note.clone() {
                    now.para.push(&n, look);
                },
                "drawing" => if let Some(shape) = self.drawing(part) {
                    now.para.put(Thing::Shape(shape.into()), look);
                },
                "pict" | "object" => for shape in self.vml(&part.kids, 0) {
                    now.para.put(Thing::Shape(shape.into()), look);
                },
                "AlternateContent" if depth < 8 => {
                    let holes = now.para.things.len();
                    for choice in part.each("Choice").chain(part.each("Fallback")) {
                        self.run_parts(&choice.kids, now, look, depth + 1);
                        if now.para.things.len() > holes {
                            break;
                        }
                    }
                }
                "ruby" => if let Some(b) = part.kid("rubyBase") {
                    for r in b.each("r") {
                        self.run_parts(&r.kids, now, look, depth + 1);
                    }
                },
                _ => {}
            }
        }
    }

    /// Formulas on one line: readable, not typeset.
    fn math(&mut self, node: &Node, now: &mut Now, base: &Look, depth: usize) {
        if depth > 40 {
            return;
        }
        let look = self.looks.letters(Look { font: "Cambria Math".into(), ..base.clone() });
        let sub = |me: &mut Self, now: &mut Now, name: &str, base: &Look| if let Some(k) = node.kid(name) {
            me.math(k, now, base, depth + 1);
        };
        match &*node.name {
            "t" => now.para.push(&node.all_text(), &look),
            "f" => {
                let simple = |n: &str| node.kid(n).is_some_and(|k| k.all_text().trim().chars().count() < 2);
                for (part, before) in [("num", ""), ("den", "/")] {
                    now.para.push(before, &look);
                    let bare = simple(part);
                    now.para.push(if bare { "" } else { "(" }, &look);
                    sub(self, now, part, base);
                    now.para.push(if bare { "" } else { ")" }, &look);
                }
            }
            "sSup" | "sSub" | "sSubSup" | "nary" => {
                if &*node.name == "nary" {
                    now.para.push(node.kid("naryPr").and_then(|p| p.val("chr")).unwrap_or("∫"), &look);
                } else {
                    sub(self, now, "e", base);
                }
                sub(self, now, "sub", &Look { rise: Rise::Sub, ..base.clone() });
                sub(self, now, "sup", &Look { rise: Rise::Super, ..base.clone() });
                if &*node.name == "nary" {
                    sub(self, now, "e", base);
                }
            }
            "rad" => {
                now.para.push("√(", &look);
                sub(self, now, "e", base);
                now.para.push(")", &look);
            }
            "d" => {
                let props = node.kid("dPr");
                let mark = |name: &str, usual: &str| props.and_then(|p| p.val(name)).unwrap_or(usual).to_owned();
                now.para.push(&mark("begChr", "("), &look);
                for (i, e) in node.each("e").enumerate() {
                    now.para.push(if i > 0 { ", " } else { "" }, &look);
                    self.math(e, now, base, depth + 1);
                }
                now.para.push(&mark("endChr", ")"), &look);
            }
            "mr" | "eqArr" => {
                for (i, e) in node.each("e").enumerate() {
                    now.para.push(if i > 0 { "  " } else { "" }, &look);
                    self.math(e, now, base, depth + 1);
                }
                now.para.push("; ", &look);
            }
            _ => node.kids.iter().for_each(|k| self.math(k, now, base, depth + 1)),
        }
    }

    // ---- tables

    fn table(&mut self, node: &Node) -> Table {
        let styles = self.styles.clone();
        let props = node.kid("tblPr").cloned().unwrap_or_default();
        let chain = styles.chain(props.val("tblStyle"), "table");
        let columns = node.kid("tblGrid").iter().flat_map(|g| g.each("gridCol")).take(256).map(|c| twips(c, "w").unwrap_or(0.0).max(0.0)).collect();
        let mut out = Table { columns, ..Table::default() };
        out.align = match props.val("jc") { Some("center") => Align::Centre, Some("right" | "end") => Align::Right, _ => Align::Left };
        out.indent = props.kid("tblInd").and_then(|i| twips(i, "w")).unwrap_or(0.0);
        let bands = |name: &str| chain.iter().rev().find_map(|s| s.at(&["tblPr", name])).and_then(|n| n.int("val")).unwrap_or(1).max(1) as usize;
        let (band, column_band) = (bands("tblStyleRowBandSize"), bands("tblStyleColBandSize"));
        let mut edges: HashMap<&str, Option<Border>> = HashMap::new();
        let mut pad = [0.0, 5.4, 0.0, 5.4];
        const SIDES: [&str; 6] = ["top", "right", "bottom", "left", "insideH", "insideV"];
        for p in chain.iter().filter_map(|s| s.kid("tblPr")).chain([&props]) {
            if let Some(b) = p.kid("tblBorders") {
                self.sides(b, &SIDES, &mut edges);
            }
            if let Some(m) = p.kid("tblCellMar") {
                read_pad(m, &mut pad);
            }
        }
        // Which special rows and columns the table asks for.
        let look = props.kid("tblLook");
        let bits = look.and_then(|l| l.attr("val")).and_then(|v| u32::from_str_radix(v, 16).ok()).unwrap_or(0x04A0);
        let wants = |name: &str, bit: u32| look.and_then(|l| l.attr(name)).map_or(bits & bit != 0, |v| matches!(v, "1" | "true"));
        let (first_row, last_row, first_column, last_column) = (wants("firstRow", 0x20), wants("lastRow", 0x40), wants("firstColumn", 0x80), wants("lastColumn", 0x100));
        let (rows_banded, columns_banded) = (!wants("noHBand", 0x200), !wants("noVBand", 0x400));

        let rows: Vec<&Node> = rows_of(&node.kids).into_iter().take(100_000).collect();
        let count = rows.len();
        let mut wanted: Vec<f32> = vec![];
        // The cell that each column's merged cells belong to: row and place in it.
        let mut above: HashMap<usize, (usize, usize)> = HashMap::new();
        for (r, row) in rows.iter().enumerate() {
            let p = row.kid("trPr");
            let height = p.and_then(|p| p.kid("trHeight"));
            let mut made = Row {
                height: height.and_then(|h| twips(h, "val")).unwrap_or(0.0).max(0.0),
                exact: height.and_then(|h| h.attr("hRule")) == Some("exact"),
                head: p.and_then(|p| p.kid("tblHeader")).is_some_and(on) && out.rows.iter().all(|r| r.head),
                cells: vec![],
            };
            let mut column = p.and_then(|p| p.val("gridBefore")).and_then(|g| g.parse::<usize>().ok()).unwrap_or(0).min(256);
            let cells: Vec<&Node> = cells_of(&row.kids).into_iter().take(256).collect();
            let last = cells.len().saturating_sub(1);
            for (i, cell) in cells.iter().enumerate() {
                let cp = cell.kid("tcPr").cloned().unwrap_or_default();
                let wide = cp.val("gridSpan").and_then(|g| g.parse::<usize>().ok()).unwrap_or(1).clamp(1, 256);
                let merge = cp.kid("vMerge").map(|m| m.attr("val") == Some("restart"));
                if merge == Some(false) && let Some(&(row, at)) = above.get(&column) {
                    let owner: &mut Row = &mut out.rows[row];
                    owner.cells[at].tall = r - row + 1;
                    owner.cells[at].borders[2] = self.own_side(&cp, "bottom").unwrap_or(owner.cells[at].borders[2]);
                    column += wide;
                    continue;
                }
                let mut over: Vec<&Node> = chain.clone();
                let mut add = |yes: bool, kind: &str| if yes {
                    over.extend(chain.iter().flat_map(|s| s.each("tblStylePr")).filter(|s| s.attr("type") == Some(kind)));
                };
                let (head, foot) = (first_row && r == 0, last_row && r + 1 == count && count > 1);
                let body_row = r.saturating_sub(usize::from(first_row));
                let body_column = column.saturating_sub(usize::from(first_column));
                let (left, right) = (first_column && i == 0, last_column && i == last && last > 0);
                add(columns_banded && !left && !right, if (body_column / column_band) % 2 == 0 { "band1Vert" } else { "band2Vert" });
                add(rows_banded && !head && !foot, if (body_row / band) % 2 == 0 { "band1Horz" } else { "band2Horz" });
                add(left, "firstCol");
                add(right, "lastCol");
                add(head, "firstRow");
                add(foot, "lastRow");
                add(head && left, "nwCell");
                add(head && right, "neCell");
                let mut own: HashMap<&str, Option<Border>> = HashMap::new();
                for (side, inner, edge) in [("top", "insideH", r == 0), ("bottom", "insideH", r + 1 == count), ("left", "insideV", i == 0), ("right", "insideV", i == last)] {
                    if let Some(b) = edges.get(if edge { side } else { inner }) {
                        own.insert(side, *b);
                    }
                }
                let mut fill = None;
                let mut stand = Stand::Top;
                let mut inner = pad;
                for p in over.iter().filter_map(|s| s.kid("tcPr")).chain([&cp]) {
                    if let Some(b) = p.kid("tcBorders") {
                        let mut said = HashMap::new();
                        self.sides(b, &SIDES, &mut said);
                        for side in ["top", "bottom", "left", "right"] {
                            if let Some(b) = said.get(side) {
                                own.insert(side, *b);
                            }
                        }
                    }
                    if let Some(s) = p.kid("shd") {
                        fill = self.shade(s);
                    }
                    if let Some(v) = p.val("vAlign") {
                        stand = match v { "center" => Stand::Middle, "bottom" => Stand::Bottom, _ => Stand::Top };
                    }
                    if let Some(m) = p.kid("tcMar") {
                        read_pad(m, &mut inner);
                    }
                }
                if merge == Some(true) {
                    above.insert(column, (r, made.cells.len()));
                } else {
                    above.remove(&column);
                }
                if wide == 1 && let Some(w) = cp.kid("tcW").filter(|w| w.attr("type") != Some("pct")).and_then(|w| twips(w, "w")) {
                    if wanted.len() <= column {
                        wanted.resize(column + 1, 0.0);
                    }
                    wanted[column] = f32::max(wanted[column], w);
                }
                let blocks = self.blocks(&cell.kids, &over);
                made.cells.push(TableCell { column, wide, tall: 1, blocks, fill, borders: ["top", "right", "bottom", "left"].map(|s| own.get(s).copied().flatten()), pad: inner, stand });
                column += wide;
            }
            out.rows.push(made);
        }
        let widest = out.rows.iter().flat_map(|r| &r.cells).map(|c| c.column + c.wide).max().unwrap_or(0).min(512);
        if out.columns.len() < widest || out.columns.iter().sum::<f32>() < 1.0 {
            wanted.resize(widest, 0.0);
            let filled: Vec<f32> = wanted.iter().copied().filter(|w| *w > 0.0).collect();
            let usual = if filled.is_empty() { 0.0 } else { filled.iter().sum::<f32>() / filled.len() as f32 };
            out.columns = wanted.iter().map(|w| if *w > 0.0 { *w } else { usual }).collect();
        }
        // Cells keep off the text around the table by their own padding.
        out.indent -= pad[3];
        out
    }

    fn own_side(&self, props: &Node, side: &str) -> Option<Option<Border>> {
        Some(self.border(props.at(&["tcBorders", side])?))
    }

    fn sides<'a>(&self, node: &Node, sides: &[&'a str], into: &mut HashMap<&'a str, Option<Border>>) {
        for side in sides {
            let other = match *side { "left" => "start", "right" => "end", s => s };
            if let Some(b) = node.kid(side).or_else(|| node.kid(other)) {
                into.insert(side, self.border(b));
            }
        }
    }

    // ---- pictures and shapes

    fn drawing(&mut self, node: &Node) -> Option<Shape> {
        let frame = node.kids.iter().find(|k| matches!(&*k.name, "inline" | "anchor"))?;
        let size = |n: &str| frame.kid("extent").and_then(|e| e.num(n)).unwrap_or(0.0) / EMU;
        let mut out = Shape { w: size("cx").clamp(0.0, 5000.0), h: size("cy").clamp(0.0, 5000.0), ..Shape::default() };
        let data = frame.at(&["graphic", "graphicData"])?;
        out = self.graphic(data, out)?;
        if let Some(p) = frame.kid("docPr") {
            out.alt = p.attr("descr").filter(|d| !d.is_empty()).or(p.attr("title")).unwrap_or_default().to_owned();
            out.link = p.kid("hlinkClick").and_then(|h| h.attr("r:id")).and_then(|id| self.links.outside(id)).map(Into::into);
        }
        if &*frame.name == "anchor" {
            out.place = Place {
                beside: if frame.kid("wrapTopAndBottom").is_some() { Beside::Below }
                    else if ["wrapSquare", "wrapTight", "wrapThrough"].iter().any(|w| frame.kid(w).is_some()) { Beside::Around }
                    else if matches!(frame.attr("behindDoc"), Some("1" | "true")) { Beside::Behind } else { Beside::Front },
                across: where_to(frame.kid("positionH")),
                down: where_to(frame.kid("positionV")),
                gap: ["distT", "distR", "distB", "distL"].map(|n| (frame.num(n).unwrap_or(0.0) / EMU).clamp(0.0, 200.0)),
            };
        }
        Some(out)
    }

    /// What is inside a `graphicData`, or grouped below it.
    fn graphic(&mut self, data: &Node, mut out: Shape) -> Option<Shape> {
        for node in &data.kids {
            match &*node.name {
                "pic" | "wsp" | "sp" => return self.one_shape(node, out),
                "wgp" | "wpc" | "grpSp" => return self.group(node, out, 0),
                "chart" => {
                    let part = self.links.part(node.attr("r:id")?)?.to_owned();
                    let tree = self.pack.tree(&part)?;
                    out.chart = Some(chart::read(&tree, &self.theme)?.into());
                    return Some(out);
                }
                "relIds" => {
                    out.alt = "Diagram".into();
                    out.line = Some(Stroke { width: 0.75, colour: [160; 3], solid: 1.0, dash: Some((3.0, 3.0)), arrows: (false, false) });
                    return Some(out);
                }
                _ => {}
            }
        }
        None
    }

    fn group(&mut self, node: &Node, mut out: Shape, depth: usize) -> Option<Shape> {
        if depth > 12 {
            return None;
        }
        let props = node.kid("grpSpPr").cloned().unwrap_or_default();
        let mut kids = vec![];
        for kid in node.kids.iter().take(5000) {
            let mut one = Shape::default();
            if let Some(x) = kid.at(&["spPr", "xfrm"]).or_else(|| kid.at(&["grpSpPr", "xfrm"])).or_else(|| kid.kid("xfrm")) {
                dml::place(x, &mut one);
            }
            kids.extend(match &*kid.name {
                "pic" | "wsp" | "sp" | "cxnSp" => self.one_shape(kid, one),
                "wgp" | "grpSp" => self.group(kid, one, depth + 1),
                "graphicFrame" => kid.at(&["graphic", "graphicData"]).cloned().and_then(|d| self.graphic(&d, one)),
                _ => None,
            });
        }
        dml::regroup(&props, &mut out, &mut kids);
        out.kids = kids.into_iter().map(Arc::new).collect();
        Some(out)
    }

    fn one_shape(&mut self, node: &Node, mut out: Shape) -> Option<Shape> {
        let props = node.kid("spPr").cloned().unwrap_or_default();
        if let Some(x) = props.kid("xfrm") {
            let (x0, y0, w, h) = (out.x, out.y, out.w, out.h);
            dml::place(x, &mut out);
            // The frame around it knows the size on the page.
            (out.x, out.y) = (x0, y0);
            if w > 0.0 || h > 0.0 {
                (out.w, out.h) = (w, h);
            }
        }
        let style = node.kid("style");
        Dml { theme: &self.theme, links: &self.links }.dress(&props, style, &mut out, &mut self.doc);
        if let Some(b) = node.kid("blipFill") {
            Dml { theme: &self.theme, links: &self.links }.blip(b, &mut out, &mut self.doc);
        }
        if let Some(text) = node.at(&["txbx", "txbxContent"]) {
            let ink = style.and_then(|s| s.kid("fontRef")).and_then(|f| dml::colour(f, &self.theme, None)).map(|c| c.0);
            out.text = Some(self.box_text(&text.clone(), node.kid("bodyPr"), ink));
        }
        Some(out)
    }

    fn box_text(&mut self, text: &Node, body: Option<&Node>, ink: Option<Rgb>) -> Frame {
        let old = std::mem::replace(&mut self.ink, ink);
        let names = std::mem::take(&mut self.names);
        let fields = std::mem::take(&mut self.fields);
        let blocks = self.blocks(&text.kids, &[]);
        (self.ink, self.names, self.fields) = (old, names, fields);
        let mut frame = Frame { blocks, ..Frame::default() };
        if let Some(b) = body {
            for (slot, name) in frame.pad.iter_mut().zip(["tIns", "rIns", "bIns", "lIns"]) {
                *slot = b.num(name).map_or(*slot, |n| (n / EMU).clamp(0.0, 500.0));
            }
            frame.stand = match b.attr("anchor") { Some("ctr") => Stand::Middle, Some("b") => Stand::Bottom, _ => Stand::Top };
            frame.turn = match b.attr("vert") { Some("vert" | "eaVert") => 1, Some("vert270") => 3, _ => 0 };
            frame.shrink = b.kid("normAutofit").is_some();
        }
        frame
    }

    /// The drawings of older versions, and the stand-ins of embedded objects.
    fn vml(&mut self, nodes: &[Node], depth: usize) -> Vec<Shape> {
        let mut out = vec![];
        for node in nodes.iter().filter(|_| depth < 12) {
            let form = match &*node.name {
                "shape" | "rect" => "rect",
                "roundrect" => "roundRect",
                "oval" => "ellipse",
                "line" => "line",
                "group" => {
                    // Places inside a group are in units of their own: only one picture or text box is worth showing.
                    out.extend(self.vml(&node.kids, depth + 1));
                    continue;
                }
                _ => continue,
            };
            let style = css::pairs(node.attr("style").unwrap_or_default());
            let get = |name: &str| style.iter().find(|p| p.0 == name).and_then(|p| css::length(p.1, 12.0, 0.0));
            let (Some(w), Some(h)) = (get("width"), get("height")) else { continue };
            let picture = node.kid("imagedata").and_then(|i| i.attr("r:id")).and_then(|id| self.links.part(id)).map(str::to_owned);
            let mut shape = Shape { w: w.clamp(0.0, 5000.0), h: h.clamp(0.0, 5000.0), form: shape::preset(form, w, h, &[]), alt: node.attr("alt").unwrap_or_default().into(), ..Shape::default() };
            if h <= 2.0 && node.attr("o:hr").is_some() {
                shape.fill = Fill::Solid(node.attr("fillcolor").and_then(css::colour).unwrap_or([160; 3]), 1.0);
                shape.h = shape.h.max(0.75);
            } else if let Some(part) = picture {
                shape.picture = Some(self.doc.picture(Source::Zip(part)));
            } else {
                if !matches!(node.attr("filled"), Some("f" | "false")) {
                    shape.fill = Fill::Solid(node.attr("fillcolor").and_then(css::colour).unwrap_or([255; 3]), 1.0);
                }
                if !matches!(node.attr("stroked"), Some("f" | "false")) {
                    shape.line = Some(Stroke { width: 0.75, colour: node.attr("strokecolor").and_then(css::colour).unwrap_or([0; 3]), solid: 1.0, dash: None, arrows: (false, false) });
                }
            }
            if let Some(text) = node.at(&["textbox", "txbxContent"]) {
                shape.text = Some(self.box_text(&text.clone(), None, None));
            }
            if style.contains(&("position", "absolute")) {
                let place = |kind: &str, from: &str, margin: &str| {
                    let word = |name: &str| style.iter().find(|p| p.0 == name).map(|p| p.1);
                    let at = match word(kind) { Some("center") => At::Middle, Some("right" | "bottom") => At::End, Some("left" | "top") => At::Start, _ => At::Off(get(margin).unwrap_or(0.0)) };
                    (match word(from) { Some("page") => From::Page, Some("margin") => From::Margin, _ => From::Text }, at)
                };
                let behind = style.iter().any(|p| p.0 == "z-index" && p.1.starts_with('-'));
                shape.place = Place {
                    beside: match node.kid("wrap").and_then(|w| w.attr("type")) { Some("topAndBottom") => Beside::Below, Some("square" | "tight" | "through") => Beside::Around, _ if behind => Beside::Behind, _ => Beside::Front },
                    across: place("mso-position-horizontal", "mso-position-horizontal-relative", "margin-left"),
                    down: place("mso-position-vertical", "mso-position-vertical-relative", "margin-top"),
                    gap: [0.0, 9.0, 0.0, 9.0],
                };
            }
            out.push(shape);
        }
        out
    }
}

fn read_pad(node: &Node, pad: &mut [f32; 4]) {
    for (slot, names) in pad.iter_mut().zip([["top", "top"], ["right", "end"], ["bottom", "bottom"], ["left", "start"]]) {
        if let Some(w) = names.iter().find_map(|n| twips(node.kid(n)?, "w")) {
            *slot = w.clamp(0.0, 200.0);
        }
    }
}

fn where_to(node: Option<&Node>) -> (From, At) {
    let Some(node) = node else { return Default::default() };
    let from = match node.attr("relativeFrom") { Some("page" | "leftMargin" | "topMargin" | "outsideMargin" | "insideMargin") => From::Page, Some("margin" | "rightMargin" | "bottomMargin") => From::Margin, _ => From::Text };
    let at = match node.kid("align").map(Node::all_text).as_deref().map(str::trim) {
        Some("center") => At::Middle,
        Some("right" | "bottom" | "outside") => At::End,
        Some(_) => At::Start,
        None => At::Off((node.kid("posOffset").and_then(|p| p.all_text().trim().parse::<f32>().ok()).unwrap_or(0.0) / EMU).clamp(-5000.0, 5000.0)),
    };
    (from, at)
}

/// Rows and cells, also those wrapped in content controls or marked as added.
fn rows_of(nodes: &[Node]) -> Vec<&Node> {
    unwrap(nodes, "tr", 0)
}

fn cells_of(nodes: &[Node]) -> Vec<&Node> {
    unwrap(nodes, "tc", 0)
}

fn unwrap<'a>(nodes: &'a [Node], wanted: &str, depth: usize) -> Vec<&'a Node> {
    let mut out = vec![];
    for n in nodes {
        match &*n.name {
            name if name == wanted => if n.at(&["trPr", "del"]).is_none() { out.push(n) },
            "sdt" | "sdtContent" | "customXml" | "ins" if depth < 10 => out.extend(unwrap(&n.kids, wanted, depth + 1)),
            _ => {}
        }
    }
    out
}
