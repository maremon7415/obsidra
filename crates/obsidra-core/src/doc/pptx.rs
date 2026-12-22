//! PowerPoint's slides: what a slide leaves out comes from its layout, then from its master.
//! `Tree` reads the shapes; drawings in Excel's sheets are written the same way.

use super::dml::{self, Dml, EMU, Theme};
use super::markup::Node;
use super::pack::{Links, Pack};
use super::shape::{Frame, Shape};
use super::{Align, Block, Border, Caps, Deck, Doc, LINE, Look, Looks, Marker, Numbers, Para, ParaLook, Read, Rgb, Rise, Row, Slide, Spacing, Stand, Stroke, Table, TableCell, Tab, Trouble, Under, chart, symbols};
use crate::doc::Fill;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

const DEEP: usize = 12;
/// Slides, and shapes on one of them.
const MOST: usize = 5000;

fn yes(node: &Node, name: &str) -> Option<bool> {
    node.attr(name).map(|v| matches!(v, "1" | "true" | "on"))
}

/// A slide, a layout or a master, with what it links to.
struct Part {
    tree: Node,
    links: Links,
}

/// What text looks like at one level, put together from all that say something about it.
#[derive(Clone)]
struct Level {
    para: ParaLook,
    letters: Look,
    bullet: Bullet,
    bullet_font: Option<String>,
    bullet_colour: Option<Rgb>,
    bullet_size: f32,
    /// Space before and after, where it is a part of the size of the letters.
    around: (Option<f32>, Option<f32>),
}

#[derive(Clone)]
enum Bullet {
    None,
    Letter(String),
    Number(String, u32),
}

/// Everything that has a say about one shape's text, the most general first.
#[derive(Clone, Default)]
struct Styles<'n>(Vec<&'n Node>);

pub struct Tree<'a> {
    pub doc: &'a mut Doc,
    pub looks: &'a mut Looks,
    pub pack: &'a mut Pack,
    pub theme: &'a Theme,
    pub links: &'a Links,
    /// Layout and master, for placeholders.
    above: &'a [&'a Part],
    /// The master's styles for titles, text and the rest, and what the whole file starts from.
    styles: Option<&'a Node>,
    basic: Option<&'a Node>,
    tables: Option<&'a Node>,
    number: usize,
    left: usize,
    /// The parts of all slides, in the order they are shown.
    order: &'a [String],
}

fn is_placeholder(sp: &Node) -> Option<&Node> {
    ["nvSpPr", "nvPicPr", "nvGraphicFramePr", "nvCxnSpPr"].iter().find_map(|n| sp.at(&[n, "nvPr", "ph"]))
}

fn same_place(ph: &Node, other: &Node, by_kind: bool) -> bool {
    let kind = |n: &Node| match n.attr("type").unwrap_or("obj") { "ctrTitle" => "title".to_owned(), "subTitle" | "obj" => "body".to_owned(), k => k.to_owned() };
    if by_kind { kind(ph) == kind(other) } else { ph.attr("idx").is_some() && ph.attr("idx") == other.attr("idx") }
}

impl<'a> Tree<'a> {
    /// For drawings that stand alone, without masters.
    pub fn plain(doc: &'a mut Doc, looks: &'a mut Looks, pack: &'a mut Pack, theme: &'a Theme, links: &'a Links) -> Self {
        Tree { doc, looks, pack, theme, links, above: &[], styles: None, basic: None, tables: None, number: 0, left: MOST, order: &[] }
    }

    /// Out of the file, or "#next", "#slide3" in it.
    fn link(&self, click: &Node) -> Option<Arc<str>> {
        let id = click.attr("r:id").unwrap_or_default();
        if let Some(jump) = click.attr("action").and_then(|a| a.split_once("jump=")) {
            return Some(format!("#{}", jump.1.trim_end_matches("slide")).into());
        }
        if let Some(at) = self.links.part(id).and_then(|p| self.order.iter().position(|o| o == p)) {
            return Some(format!("#slide{}", at + 1).into());
        }
        self.links.outside(id).map(Into::into)
    }

    fn dml(&self) -> Dml<'a> {
        Dml { theme: self.theme, links: self.links }
    }

    /// The placeholders above this one: on the layout, then on the master.
    fn parents(&self, ph: &Node) -> Vec<&'a Node> {
        let mut out = vec![];
        for part in self.above {
            let all: Vec<(&Node, &Node)> = part.tree.at(&["cSld", "spTree"]).iter().flat_map(|t| &t.kids).filter_map(|s| Some((is_placeholder(s)?, s))).collect();
            let found = all.iter().find(|(o, _)| same_place(ph, o, false)).filter(|_| out.is_empty()).or_else(|| all.iter().find(|(o, _)| same_place(ph, o, true)));
            out.extend(found.map(|f| f.1));
        }
        out
    }

    pub fn shapes(&mut self, nodes: &'a [Node], depth: usize) -> Vec<Shape> {
        let mut out = vec![];
        for node in nodes {
            if self.left == 0 {
                break;
            }
            self.left -= 1;
            out.extend(self.shape(node, depth));
        }
        out
    }

    pub fn shape(&mut self, node: &'a Node, depth: usize) -> Option<Shape> {
        if depth > DEEP {
            return None;
        }
        match &*node.name {
            "sp" | "cxnSp" | "pic" => self.one(node),
            "grpSp" => {
                let props = node.kid("grpSpPr")?;
                let mut out = Shape::default();
                if let Some(x) = props.kid("xfrm") {
                    dml::place(x, &mut out);
                }
                let mut kids = self.shapes(&node.kids, depth + 1);
                if props.kid("xfrm").is_none() {
                    // Without a place of its own it is as large as the page.
                    return Some(Shape { kids: kids.into_iter().map(Arc::new).collect(), w: 1.0, h: 1.0, ..out });
                }
                dml::regroup(props, &mut out, &mut kids);
                out.kids = kids.into_iter().map(Arc::new).collect();
                Some(out)
            }
            "graphicFrame" => self.framed(node, depth),
            "AlternateContent" => {
                // The newer way may be one we don't know; its stand-in is then drawn.
                let choice = node.each("Choice").next().and_then(|c| c.kids.iter().find(|k| matches!(&*k.name, "sp" | "pic" | "grpSp" | "graphicFrame" | "cxnSp")));
                choice.and_then(|c| self.shape(c, depth + 1)).or_else(|| self.shapes(&node.kid("Fallback")?.kids, depth + 1).into_iter().next())
            }
            _ => None,
        }
    }

    fn one(&mut self, node: &'a Node) -> Option<Shape> {
        let ph = is_placeholder(node);
        let parents = ph.map(|p| self.parents(p)).unwrap_or_default();
        let props = node.kid("spPr")?;
        let xfrm = props.kid("xfrm").or_else(|| parents.iter().find_map(|p| p.at(&["spPr", "xfrm"])));
        let mut out = Shape::default();
        if let Some(x) = xfrm {
            dml::place(x, &mut out);
        }
        // The master's looks first; the slide's own come over them.
        for p in parents.iter().rev() {
            if let Some(props) = p.kid("spPr") {
                self.dml().dress(props, p.kid("style"), &mut out, self.doc);
            }
        }
        let style = node.kid("style");
        self.dml().dress(props, style, &mut out, self.doc);
        if let Some(b) = node.kid("blipFill") {
            self.dml().blip(b, &mut out, self.doc);
        }
        if let Some(p) = node.kids.iter().find_map(|k| k.kid("cNvPr")) {
            if yes(p, "hidden") == Some(true) {
                return None;
            }
            out.alt = p.attr("descr").or(p.attr("name")).unwrap_or_default().chars().take(500).collect();
            out.link = p.kid("hlinkClick").and_then(|h| self.link(h));
        }
        if let Some(body) = node.kid("txBody") {
            let kind = ph.map(|p| p.attr("type").unwrap_or("obj"));
            let ink = style.and_then(|s| s.kid("fontRef")).and_then(|f| dml::colour(f, self.theme, None)).map(|c| c.0);
            out.text = self.text(body, kind, &parents, ink);
        }
        Some(out)
    }

    fn framed(&mut self, node: &'a Node, depth: usize) -> Option<Shape> {
        let mut out = Shape::default();
        let above = is_placeholder(node).map(|p| self.parents(p)).unwrap_or_default();
        dml::place(node.kid("xfrm").filter(|x| x.kid("ext").is_some()).or_else(|| above.iter().find_map(|p| p.at(&["spPr", "xfrm"])))?, &mut out);
        let data = node.at(&["graphic", "graphicData"])?;
        for kid in &data.kids {
            match &*kid.name {
                "tbl" => {
                    out.table = Some(Arc::new(self.table(kid)));
                    return Some(out);
                }
                "chart" => {
                    let part = self.links.part(kid.attr("id")?)?.to_owned();
                    out.chart = Some(chart::read(&self.pack.tree(&part)?, self.theme)?.into());
                    return Some(out);
                }
                "relIds" => return self.diagram(kid, out),
                "AlternateContent" | "oleObj" => {
                    let picture = kid.find("pic")?;
                    let mut inner = self.shape(picture, depth + 1)?;
                    (inner.x, inner.y, inner.w, inner.h) = (out.x, out.y, out.w, out.h);
                    return Some(inner);
                }
                _ => {}
            }
        }
        None
    }

    /// SmartArt keeps a drawing of itself in another part.
    fn diagram(&mut self, ids: &Node, mut out: Shape) -> Option<Shape> {
        let data = self.pack.tree(self.links.part(ids.attr("dm")?)?)?;
        let part = self.links.part(data.find("dataModelExt")?.attr("relId")?)?.to_owned();
        let tree = self.pack.tree(&part)?;
        let links = self.pack.links(&part);
        let mut inner = Tree { doc: self.doc, looks: self.looks, pack: self.pack, theme: self.theme, links: &links, above: &[], styles: None, basic: self.basic, tables: None, number: 0, left: self.left, order: &[] };
        let kids = inner.shapes(&tree.kid("spTree")?.kids, 1);
        out.kids = kids.into_iter().map(Arc::new).collect();
        Some(out)
    }

    // ---- text

    fn text(&mut self, body: &'a Node, kind: Option<&str>, parents: &[&'a Node], ink: Option<Rgb>) -> Option<Frame> {
        let mut styles = Styles(vec![]);
        styles.0.extend(self.basic);
        if let Some(all) = self.styles {
            let name = match kind { Some("title" | "ctrTitle") => "titleStyle", Some("body" | "subTitle" | "obj" | "tbl" | "chart" | "pic" | "dgm") => "bodyStyle", _ => "otherStyle" };
            styles.0.extend(all.kid(name));
        }
        styles.0.extend(parents.iter().rev().filter_map(|p| p.at(&["txBody", "lstStyle"])));
        styles.0.extend(body.kid("lstStyle"));
        let mut frame = Frame::default();
        let mut scale = (1.0, 0.0);
        for b in parents.iter().rev().filter_map(|p| p.at(&["txBody", "bodyPr"])).chain(body.kid("bodyPr")) {
            for (slot, name) in frame.pad.iter_mut().zip(["tIns", "rIns", "bIns", "lIns"]) {
                *slot = b.num(name).map_or(*slot, |n| (n / EMU).clamp(-500.0, 500.0));
            }
            match b.attr("anchor") { Some("ctr") => frame.stand = Stand::Middle, Some("b") => frame.stand = Stand::Bottom, Some(_) => frame.stand = Stand::Top, None => {} }
            match b.attr("vert") { Some("vert" | "eaVert") => frame.turn = 1, Some("vert270") => frame.turn = 3, Some(_) => frame.turn = 0, None => {} }
            if let Some(w) = b.attr("wrap") {
                frame.wrap = w != "none";
            }
            if let Some(fit) = b.kid("normAutofit") {
                frame.shrink = true;
                scale = (fit.num("fontScale").unwrap_or(100_000.0) / 100_000.0, fit.num("lnSpcReduction").unwrap_or(0.0) / 100_000.0);
            } else if b.kid("noAutofit").is_some() || b.kid("spAutoFit").is_some() {
                frame.shrink = false;
                scale = (1.0, 0.0);
            }
        }
        frame.blocks = self.paras(body, &styles, ink, (scale.0.clamp(0.1, 1.0), scale.1.clamp(0.0, 0.8)));
        let empty = frame.blocks.iter().all(|b| if let Block::Para(p) = b { self.doc.paras[*p as usize].text.is_empty() } else { false });
        (!empty).then_some(frame)
    }

    fn paras(&mut self, body: &'a Node, styles: &Styles<'a>, ink: Option<Rgb>, scale: (f32, f32)) -> Vec<Block> {
        let mut out = vec![];
        let mut counts = [0u32; 9];
        for p in body.each("p").take(20_000) {
            let props = p.kid("pPr");
            let deep = props.and_then(|p| p.int("lvl")).unwrap_or(0).clamp(0, 8) as usize;
            let mut level = Level { para: ParaLook::default(), letters: Look { font: self.theme.minor.as_str().into(), size: 18.0, colour: ink, ..Look::default() }, bullet: Bullet::None, bullet_font: None, bullet_colour: None, bullet_size: 1.0, around: (None, None) };
            let name = format!("lvl{}pPr", deep + 1);
            for style in &styles.0 {
                for part in [style.kid("defPPr"), style.kid(&name)].into_iter().flatten() {
                    self.level(&mut level, part);
                }
            }
            // The colour a shape's style gives is stronger than the file's defaults.
            if ink.is_some() && self.above.is_empty() {
                level.letters.colour = ink;
            }
            if let Some(props) = props {
                self.level(&mut level, props);
            }
            let mut para = Para::default();
            let mut first: Option<Arc<Look>> = None;
            for kid in &p.kids {
                let mut look = level.letters.clone();
                if let Some(r) = kid.kid("rPr") {
                    self.letters(&mut look, r);
                }
                look.size *= scale.0;
                let look = self.looks.letters(look);
                match &*kid.name {
                    "r" => {
                        first.get_or_insert_with(|| look.clone());
                        let text = kid.kid("t").map(Node::all_text).unwrap_or_default();
                        let text = text.replace(['\u{b}', '\n'], "\u{2028}");
                        para.push(&symbols::mend(&look.font, &text).unwrap_or(text), &look);
                    }
                    "br" => para.push(LINE.encode_utf8(&mut [0; 4]), &look),
                    "fld" => {
                        let own = kid.kid("t").map(Node::all_text).unwrap_or_default();
                        let text = if kid.attr("type") == Some("slidenum") && self.number > 0 { self.number.to_string() } else { own };
                        para.push(&text, &look);
                    }
                    "AlternateContent" | "m" => para.push(&kid.kid("Choice").unwrap_or(kid).all_text(), &look),
                    _ => {}
                }
            }
            let mut end = level.letters.clone();
            if let Some(r) = p.kid("endParaRPr") {
                self.letters(&mut end, r);
            }
            end.size *= scale.0;
            let first = first.unwrap_or_else(|| self.looks.letters(end));
            if para.text.is_empty() {
                para.push("", &first);
            }
            for c in &mut counts[deep + 1..] {
                *c = 0;
            }
            let marked = !para.text.is_empty();
            let marker = match &level.bullet {
                Bullet::Letter(l) if marked => Some(l.clone()),
                Bullet::Number(kind, from) if marked => {
                    counts[deep] = if counts[deep] == 0 { *from } else { counts[deep].saturating_add(1) };
                    Some(numbered(kind, counts[deep]))
                }
                _ => {
                    counts[deep] = 0;
                    None
                }
            };
            para.marker = marker.map(|text| {
                let font = level.bullet_font.as_deref().map(|f| self.theme.font(f)).unwrap_or_else(|| first.font.to_string());
                let text = symbols::mend(&font, &text).unwrap_or(text);
                let look = Look { font: if text.chars().any(|c| c as u32 > 0x2000) { first.font.clone() } else { font.into() }, size: first.size * level.bullet_size, colour: level.bullet_colour.or(first.colour), bold: first.bold, ..Look::default() };
                Marker { text, look: self.looks.letters(look), right: false }
            });
            let mut look = level.para.clone();
            let around = |own: f32, part: Option<f32>| part.map_or(own * scale.0, |k| k * first.size * 1.2);
            (look.before, look.after) = (around(look.before, level.around.0), around(look.after, level.around.1));
            if let Spacing::Times(k) = look.line {
                look.line = Spacing::Times((k - scale.1).max(0.3));
            }
            para.look = self.looks.para(look);
            out.push(self.doc.add(para));
        }
        out
    }

    fn level(&self, level: &mut Level, props: &Node) {
        let look = &mut level.para;
        let points = |name: &str| props.num(name).map(|v| (v / EMU).clamp(-2000.0, 2000.0));
        look.left = points("marL").unwrap_or(look.left);
        look.right = points("marR").unwrap_or(look.right);
        look.first = points("indent").unwrap_or(look.first);
        look.rtl = yes(props, "rtl").unwrap_or(look.rtl);
        match props.attr("algn") { Some("ctr") => look.align = Align::Centre, Some("r") => look.align = Align::Right, Some("just" | "dist") => look.align = Align::Justify, Some(_) => look.align = Align::Left, None => {} }
        let part = |n: &Node| (n.val("spcPct").and_then(percent), n.kid("spcPts").and_then(|p| p.num("val")).map(|v| (v / 100.0).clamp(0.0, 1600.0)));
        if let Some(n) = props.kid("lnSpc") {
            look.line = match part(n) { (_, Some(p)) => Spacing::Exact(p.max(1.0)), (Some(k), _) => Spacing::Times(k.clamp(0.1, 10.0)), _ => look.line };
        }
        for (name, own, share) in [("spcBef", &mut look.before, &mut level.around.0), ("spcAft", &mut look.after, &mut level.around.1)] {
            if let Some(n) = props.kid(name) {
                match part(n) { (_, Some(p)) => (*own, *share) = (p, None), (Some(k), _) => *share = Some(k.clamp(0.0, 10.0)), _ => {} }
            }
        }
        if let Some(tabs) = props.kid("tabLst") {
            look.tabs = tabs.each("tab").take(60).filter_map(|t| Some(Tab { at: t.num("pos")? / EMU, align: match t.attr("algn") { Some("ctr") => Align::Centre, Some("r") => Align::Right, Some("dec") => Align::Justify, _ => Align::Left }, leader: None })).collect();
        }
        for k in &props.kids {
            match &*k.name {
                "buNone" => level.bullet = Bullet::None,
                "buChar" => level.bullet = Bullet::Letter(k.attr("char").unwrap_or("•").chars().take(4).collect()),
                "buBlip" => level.bullet = Bullet::Letter("•".into()),
                "buAutoNum" => level.bullet = Bullet::Number(k.attr("type").unwrap_or("arabicPeriod").into(), k.int("startAt").unwrap_or(1).clamp(1, 32_767) as u32),
                "buFont" => level.bullet_font = k.attr("typeface").map(Into::into),
                "buFontTx" => level.bullet_font = None,
                "buClr" => level.bullet_colour = dml::colour(k, self.theme, None).map(|c| c.0),
                "buClrTx" => level.bullet_colour = None,
                "buSzPct" => level.bullet_size = k.attr("val").and_then(percent).unwrap_or(1.0).clamp(0.25, 4.0),
                "defRPr" => self.letters(&mut level.letters, k),
                _ => {}
            }
        }
    }

    fn letters(&self, look: &mut Look, props: &Node) {
        if let Some(size) = props.num("sz") {
            look.size = (size / 100.0).clamp(1.0, 4000.0);
        }
        look.bold = yes(props, "b").unwrap_or(look.bold);
        look.italic = yes(props, "i").unwrap_or(look.italic);
        match props.attr("u") { Some("none") => look.under = Under::None, Some("dbl") => look.under = Under::Double, Some(u) if u.starts_with("wavy") => look.under = Under::Wavy, Some(_) => look.under = Under::Single, None => {} }
        if let Some(s) = props.attr("strike") {
            look.strike = s != "noStrike";
        }
        match props.attr("cap") { Some("all") => look.caps = Caps::All, Some("small") => look.caps = Caps::Small, Some(_) => look.caps = Caps::None, None => {} }
        if let Some(b) = props.num("baseline") {
            look.rise = if b > 0.0 { Rise::Super } else if b < 0.0 { Rise::Sub } else { Rise::None };
        }
        if let Some(s) = props.num("spc") {
            look.spacing = (s / 100.0).clamp(-20.0, 100.0);
        }
        let paint = props.kid("solidFill").or_else(|| props.at(&["gradFill", "gsLst", "gs"]));
        if let Some((c, _)) = paint.and_then(|f| dml::colour(f, self.theme, None)) {
            look.colour = Some(c);
        }
        if let Some((c, _)) = props.kid("highlight").and_then(|f| dml::colour(f, self.theme, None)) {
            look.back = Some(c);
        }
        if let Some(font) = props.kid("latin").and_then(|f| f.attr("typeface")).filter(|f| !f.is_empty()) {
            look.font = self.theme.font(font).into();
        }
        if let Some(link) = props.kid("hlinkClick").and_then(|h| self.link(h)) {
            look.link = Some(link);
            look.under = Under::Single;
            look.colour = self.theme.colour("hlink").or(look.colour);
        }
    }

    // ---- tables

    fn table(&mut self, node: &'a Node) -> Table {
        let columns: Vec<f32> = node.kid("tblGrid").iter().flat_map(|g| g.each("gridCol")).take(1000).map(|c| (c.num("w").unwrap_or(0.0) / EMU).clamp(1.0, 5000.0)).collect();
        let props = node.kid("tblPr");
        let on = |name: &str| props.and_then(|p| yes(p, name)).unwrap_or(false);
        let id = props.and_then(|p| p.kid("tableStyleId")).map(Node::all_text).unwrap_or_default();
        let style = self.tables.and_then(|t| t.each("tblStyle").find(|s| s.attr("styleId") == Some(id.trim())));
        let count = node.each("tr").count();
        let mut out = Table { columns, ..Table::default() };
        // What spans hide, row by row and column by column.
        let mut rows = vec![];
        for (r, tr) in node.each("tr").take(5000).enumerate() {
            let mut row = Row { height: (tr.num("h").unwrap_or(0.0) / EMU).clamp(0.0, 5000.0), ..Row::default() };
            for (c, tc) in tr.each("tc").take(1000).enumerate() {
                if yes(tc, "hMerge") == Some(true) || yes(tc, "vMerge") == Some(true) {
                    continue;
                }
                let wide = tc.int("gridSpan").unwrap_or(1).clamp(1, 1000) as usize;
                let mut cell = TableCell { column: c, wide, tall: tc.int("rowSpan").unwrap_or(1).clamp(1, 5000) as usize, pad: [3.6, 7.2, 3.6, 7.2], ..TableCell::default() };
                let parts = ["wholeTbl", if on("bandRow") { if (r + usize::from(!on("firstRow"))) % 2 == 1 { "band1H" } else { "band2H" } } else { "" }, if on("bandCol") { if (c + usize::from(!on("firstCol"))) % 2 == 1 { "band1V" } else { "band2V" } } else { "" },
                    if on("firstCol") && c == 0 { "firstCol" } else { "" }, if on("lastCol") && c + wide >= out.columns.len() { "lastCol" } else { "" }, if on("firstRow") && r == 0 { "firstRow" } else { "" }, if on("lastRow") && r + 1 == count { "lastRow" } else { "" }];
                let (mut bold, mut ink) = (false, None);
                if let Some(style) = style {
                    for part in parts.iter().filter_map(|p| style.kid(p)) {
                        if let Some(t) = part.kid("tcTxStyle") {
                            bold = t.attr("b") == Some("on") || bold && t.attr("b") != Some("off");
                            ink = dml::colour(t, self.theme, None).map(|c| c.0).or(ink);
                        }
                        let Some(look) = part.kid("tcStyle") else { continue };
                        if let Some(Fill::Solid(c, _)) = look.kid("fill").and_then(|f| self.dml().fill(f, None, self.doc)) {
                            cell.fill = Some(c);
                        }
                        for (name, side) in [("top", 0), ("right", 1), ("bottom", 2), ("left", 3)] {
                            let inner = match side { 0 if r > 0 => "insideH", 2 if r + 1 < count => "insideH", 3 if c > 0 => "insideV", 1 if c + wide < out.columns.len() => "insideV", _ => name };
                            if let Some(b) = look.kid("tcBdr").and_then(|b| b.kid(if parts[0] == "wholeTbl" && &*part.name == "wholeTbl" { inner } else { name })) {
                                cell.borders[side] = self.dml().line(b, None).flatten().map(edge);
                            }
                        }
                    }
                } else if !matches!(id.trim(), "" | "{2D5ABB26-0587-4C30-8999-92F81FD0307C}" | "{5940675A-B579-460E-94D1-54222C63F5DA}") {
                    // The usual style is often only named: a coloured head over light bands.
                    let accent = self.theme.accent(usual(id.trim()));
                    let head = on("firstRow") && r == 0;
                    let band = on("bandRow") && (r + usize::from(!on("firstRow"))) % 2 == 1;
                    cell.fill = Some(if head { accent } else { dml::tinted(accent, if band { 0.6 } else { 0.8 }) });
                    (bold, ink) = (head || on("firstCol") && c == 0, head.then_some([255; 3]));
                    cell.borders = [Some(Border { width: 1.0, colour: Some([255; 3]), kind: Under::Single }); 4];
                } else if id.trim().starts_with("{5940675A") {
                    cell.borders = [Some(Border { width: 1.0, colour: self.theme.colour("tx1"), kind: Under::Single }); 4];
                }
                if let Some(p) = tc.kid("tcPr") {
                    match self.dml().fill(p, None, self.doc) { Some(Fill::Solid(c, _)) => cell.fill = Some(c), Some(Fill::Gradient(s, _)) => cell.fill = s.first().map(|s| s.1), Some(Fill::None) => cell.fill = None, _ => {} }
                    for (i, name) in ["lnT", "lnR", "lnB", "lnL"].iter().enumerate() {
                        if let Some(ln) = p.kid(name) {
                            let wrapped = Node { name: "x".into(), kids: vec![Node { name: "ln".into(), ..ln.clone() }], ..Node::default() };
                            if let Some(found) = self.dml().line(&wrapped, None) {
                                cell.borders[i] = found.map(edge);
                            }
                        }
                    }
                    for (slot, name) in cell.pad.iter_mut().zip(["marT", "marR", "marB", "marL"]) {
                        *slot = p.num(name).map_or(*slot, |v| (v / EMU).clamp(0.0, 300.0));
                    }
                    cell.stand = match p.attr("anchor") { Some("ctr") => Stand::Middle, Some("b") => Stand::Bottom, _ => Stand::Top };
                }
                if let Some(body) = tc.kid("txBody") {
                    let mut styles = Styles(self.basic.into_iter().collect());
                    styles.0.extend(body.kid("lstStyle"));
                    let from = self.doc.paras.len();
                    cell.blocks = self.paras(body, &styles, None, (1.0, 0.0));
                    // The table's own colours lie under those of the text.
                    let base = self.theme.colour("tx1");
                    for para in &mut self.doc.paras[from..] {
                        for (_, look) in &mut para.spans {
                            if bold && !look.bold || ink.is_some() && (look.colour.is_none() || look.colour == base) {
                                let new = Look { bold: look.bold || bold, colour: if look.colour.is_none() || look.colour == base { ink.or(look.colour) } else { look.colour }, ..(**look).clone() };
                                *look = self.looks.letters(new);
                            }
                        }
                    }
                }
                row.cells.push(cell);
            }
            rows.push(row);
        }
        out.rows = rows;
        out
    }
}

fn edge(line: Stroke) -> Border {
    Border { width: line.width.clamp(0.25, 20.0), colour: Some(line.colour), kind: if line.dash.is_some() { Under::Dotted } else { Under::Single } }
}

/// Which accent the most used table styles are made of.
fn usual(id: &str) -> usize {
    let all = ["{5C22544A", "{21E4AEA4", "{F5AB1C69", "{00A15C55", "{7DF18680", "{93296810"];
    all.iter().position(|a| id.starts_with(a)).unwrap_or(0)
}

/// "80%" or "80000".
fn percent(text: &str) -> Option<f32> {
    let n = match text.trim().strip_suffix('%') { Some(n) => n.parse::<f32>().ok()? / 100.0, None => text.trim().parse::<f32>().ok()? / 100_000.0 };
    n.is_finite().then_some(n)
}

fn numbered(kind: &str, n: u32) -> String {
    let how = if kind.starts_with("alphaLc") { Numbers::Lower } else if kind.starts_with("alphaUc") { Numbers::Upper } else if kind.starts_with("romanLc") { Numbers::SmallRoman } else if kind.starts_with("romanUc") { Numbers::Roman } else { Numbers::Plain };
    let n = how.write(n);
    if kind.ends_with("ParenBoth") { format!("({n})") } else if kind.ends_with("ParenR") { format!("{n})") } else if kind.ends_with("Plain") { n } else { format!("{n}.") }
}

fn part(pack: &mut Pack, name: &str) -> Option<Part> {
    Some(Part { tree: pack.tree(name)?, links: pack.links(name) })
}

/// A master with its theme.
struct Master {
    part: Part,
    theme: Theme,
}

pub fn read(path: &Path) -> Read<Deck> {
    let mut pack = Pack::open(path)?;
    let start = pack.start("ppt/presentation.xml").ok_or(Trouble::Damaged)?;
    let main = pack.tree(&start).ok_or(Trouble::Damaged)?;
    let links = pack.links(&start);
    let size = |n: &str| main.kid("sldSz").and_then(|s| s.num(n)).unwrap_or(0.0) / EMU;
    let mut deck = Deck { width: size("cx"), height: size("cy"), ..Deck::default() };
    deck.doc.title = pack.title();
    let tables = links.kind("tableStyles").map(str::to_owned).and_then(|p| pack.tree(&p));
    let mut looks = Looks::default();
    let mut masters: HashMap<String, Option<Rc<Master>>> = HashMap::new();
    let mut layouts: HashMap<String, Option<Rc<Part>>> = HashMap::new();
    let ids: Vec<String> = main.kid("sldIdLst").iter().flat_map(|l| l.each("sldId")).filter_map(|s| links.part(s.attr("r:id")?)).map(str::to_owned).take(MOST).collect();
    let mut lost = 0;
    for (at, name) in ids.iter().enumerate() {
        let Some(slide) = part(&mut pack, name) else {
            lost += 1;
            continue;
        };
        let layout = slide.links.kind("slideLayout").map(str::to_owned).and_then(|l| layouts.entry(l.clone()).or_insert_with(|| part(&mut pack, &l).map(Rc::new)).clone());
        let master = layout.as_ref().and_then(|l| l.links.kind("slideMaster")).map(str::to_owned).and_then(|m| {
            masters.entry(m.clone()).or_insert_with(|| {
                let part = part(&mut pack, &m)?;
                let mut theme = part.links.kind("theme").map(str::to_owned).map(|t| Theme::read(&mut pack, &t)).unwrap_or_default();
                theme.map.extend(part.tree.kid("clrMap").iter().flat_map(|c| &c.attrs).map(|(a, b)| (a.to_string(), b.to_string())));
                Some(Rc::new(Master { part, theme }))
            }).clone()
        });
        let mut theme = master.as_ref().map(|m| m.theme.clone()).unwrap_or_default();
        for over in [layout.as_deref(), Some(&slide)].into_iter().flatten().filter_map(|p| p.tree.at(&["clrMapOvr", "overrideClrMapping"])) {
            theme.map.extend(over.attrs.iter().map(|(a, b)| (a.to_string(), b.to_string())));
        }
        let above: Vec<&Part> = layout.as_deref().into_iter().chain(master.as_deref().map(|m| &m.part)).collect();
        let styles = master.as_ref().and_then(|m| m.part.tree.kid("txStyles"));
        // Drawn from the bottom: master, layout, slide.
        let shows = |p: &Node| yes(p, "showMasterSp") != Some(false);
        let mut out = Slide { shapes: vec![], back: Fill::Solid([255; 3], 1.0), notes: vec![], hidden: yes(&slide.tree, "show") == Some(false), title: String::new() };
        let mut order: Vec<(&Part, bool)> = vec![(&slide, true)];
        if shows(&slide.tree) {
            if let Some(l) = layout.as_deref() {
                order.push((l, false));
                if shows(&l.tree) {
                    order.extend(master.as_deref().map(|m| (&m.part, false)));
                }
            }
        }
        for (from, own) in order.iter().rev() {
            let mut tree = Tree { doc: &mut deck.doc, looks: &mut looks, pack: &mut pack, theme: &theme, links: &from.links, above: if *own { &above } else { &[] }, styles, basic: main.kid("defaultTextStyle"), tables: tables.as_ref(), number: at + 1, left: MOST, order: &ids };
            let Some(nodes) = from.tree.at(&["cSld", "spTree"]) else { continue };
            for node in &nodes.kids {
                // Places for text on layouts and masters are only patterns.
                if !*own && is_placeholder(node).is_some() {
                    continue;
                }
                if let Some(shape) = tree.shape(node, 0) {
                    let title = is_placeholder(node).and_then(|p| p.attr("type")).is_some_and(|t| t == "title" || t == "ctrTitle");
                    if title && out.title.is_empty() && let Some(t) = &shape.text {
                        out.title = words(tree.doc, &t.blocks);
                    }
                    out.shapes.push(Arc::new(shape));
                }
            }
        }
        for from in [Some(&slide), layout.as_deref(), master.as_deref().map(|m| &m.part)].into_iter().flatten() {
            let Some(bg) = from.tree.at(&["cSld", "bg"]) else { continue };
            let dml = Dml { theme: &theme, links: &from.links };
            let found = if let Some(p) = bg.kid("bgPr") { dml.fill(p, None, &mut deck.doc) } else {
                bg.kid("bgRef").and_then(|r| {
                    let own = dml::colour(r, &theme, None).map(|c| c.0);
                    dml.back(r.int("idx")?.clamp(0, 5000) as usize, own, &mut deck.doc).or(own.map(|c| Fill::Solid(c, 1.0)))
                })
            };
            if let Some(found) = found {
                out.back = found;
                break;
            }
        }
        if let Some(notes) = slide.links.kind("notesSlide").map(str::to_owned).and_then(|n| pack.tree(&n)) {
            let body = notes.at(&["cSld", "spTree"]).iter().flat_map(|t| &t.kids).find(|s| is_placeholder(s).is_some_and(|p| p.attr("type") == Some("body"))).and_then(|s| s.kid("txBody"));
            for p in body.iter().flat_map(|b| b.each("p")).take(2000) {
                let text: String = p.kids.iter().filter(|k| matches!(&*k.name, "r" | "fld" | "br")).map(|k| if &*k.name == "br" { LINE.to_string() } else { k.all_text() }).collect();
                let mut para = Para::default();
                para.push(&text, &looks.letters(Look { size: 12.0, ..Look::default() }));
                out.notes.push(deck.doc.add(para));
            }
        }
        deck.slides.push(out);
    }
    if lost > 0 {
        deck.doc.trouble = Some("This file is damaged. Some slides are missing.");
    }
    if deck.slides.is_empty() && !ids.is_empty() {
        return Err(Trouble::Damaged);
    }
    Ok(deck.finish(path))
}

pub fn words(doc: &Doc, blocks: &[Block]) -> String {
    let mut out = vec![];
    super::each_para(blocks, &doc.paras, &mut |p| if let Some(p) = doc.paras.get(p as usize) { out.push(p.plain(0, p.text.len())) }, 0);
    out.join(" ")
}
