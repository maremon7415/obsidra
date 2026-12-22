//! OpenDocument's slides: a page draws over its master.

use super::markup::Node;
use super::odf::{self, Odf};
use super::{Deck, Doc, Fill, Looks, Read, Shape, Slide, Trouble, css};
use std::path::Path;
use std::sync::Arc;

pub fn read(path: &Path) -> Read<Deck> {
    let (mut pack, styles, body) = odf::open(path)?;
    let show = body.kid("presentation").or_else(|| body.kid("drawing")).ok_or(Trouble::Damaged)?;
    let mut doc = Doc { title: odf::title(pack.as_mut()), ..Doc::default() };
    let mut looks = Looks::default();
    let (mut width, mut height) = (0.0, 0.0);
    let mut slides = vec![];
    let mut odf = Odf::new(&mut doc, &mut looks, styles, pack.as_mut());
    // Words for the bottom of slides are written once and called by name.
    let declared = |kind: &str, name: Option<&str>| show.kids.iter().find(|k| *k.name == *kind && k.attr("name") == name).map(Node::all_text).unwrap_or_default();
    for (i, page) in show.each("page").enumerate().take(5000) {
        let props = |odf: &Odf, edge: bool, name: Option<&str>| -> Vec<Node> { odf.styles.chain(edge, "drawing-page", name).iter().filter_map(|s| s.kid("drawing-page-properties").cloned()).collect() };
        let own = props(&odf, false, page.attr("draw:style-name"));
        let master = page.attr("master-page-name").and_then(|n| odf.styles.other("master-page", n)).cloned();
        if let Some(size) = master.as_ref().and_then(|m| odf.styles.other("page-layout", m.attr("page-layout-name")?)).and_then(|l| l.kid("page-layout-properties")) && width == 0.0 {
            (width, height) = (odf::len(size, "fo:page-width").unwrap_or(0.0), odf::len(size, "fo:page-height").unwrap_or(0.0));
        }
        let shown = |name: &str| own.iter().rev().find_map(|p| p.attr(name)) != Some("false");
        let mut slide = Slide { shapes: vec![], back: back(&mut odf, &own).unwrap_or(Fill::None), notes: vec![], hidden: own.iter().rev().find_map(|p| p.attr("presentation:visibility")) == Some("hidden"), title: String::new() };
        odf.fields = [("page-number", (i + 1).to_string()), ("footer", declared("footer-decl", page.attr("use-footer-name"))), ("header", declared("header-decl", page.attr("use-header-name"))), ("date-time", declared("date-time-decl", page.attr("use-date-time-name")))].into();
        if let Some(master) = &master {
            odf.edge = true;
            let of_master = props(&odf, true, master.attr("draw:style-name"));
            if slide.back == Fill::None && shown("background-visible") {
                slide.back = back(&mut odf, &of_master).unwrap_or(Fill::None);
            }
            if shown("background-objects-visible") {
                for kid in &master.kids {
                    let class = kid.attr("presentation:class").unwrap_or_default();
                    let wanted = match class { "" => true, "footer" => shown("display-footer") && !odf.fields["footer"].is_empty(), "page-number" => shown("display-page-number") && own.iter().any(|p| p.attr("display-page-number").is_some()), "date-time" => shown("display-date-time") && !odf.fields["date-time"].is_empty(), _ => false };
                    if wanted && &*kid.name != "notes" && let Some(shape) = odf.shape(kid) {
                        slide.shapes.push(Arc::new(shape));
                    }
                }
            }
            odf.edge = false;
        }
        for kid in &page.kids {
            if &*kid.name == "notes" {
                let text: Vec<Node> = kid.kids.iter().filter(|k| k.attr("presentation:class") == Some("notes")).filter_map(|k| k.kid("text-box")).flat_map(|b| b.kids.clone()).collect();
                odf.base = odf.plain("graphic");
                odf.base.letters.size = 12.0;
                slide.notes = odf.blocks(&text);
                continue;
            }
            // Boxes nobody has written in yet.
            if kid.attr("placeholder") == Some("true") {
                continue;
            }
            let title = matches!(kid.attr("presentation:class"), Some("title"));
            if let Some(shape) = odf.shape(kid) {
                if title && slide.title.is_empty() {
                    slide.title = words(odf.doc, &shape);
                }
                slide.shapes.push(Arc::new(shape));
            }
        }
        slides.push(slide);
    }
    Ok(Deck { doc, width, height, slides, homes: vec![] }.finish(path))
}

fn words(doc: &Doc, shape: &Shape) -> String {
    let mut out = String::new();
    shape.each_frame(&mut |f| super::each_para(&f.blocks, &doc.paras, &mut |p| {
        out += &doc.paras[p as usize].text;
        out.push(' ');
    }, 0));
    out.replace([super::LINE, super::HOLE], " ")
}

fn back(odf: &mut Odf, props: &[Node]) -> Option<Fill> {
    let say = |name: &str| props.iter().rev().find_map(|p| p.attr(name));
    match say("draw:fill")? {
        "solid" => Some(Fill::Solid(css::colour(say("draw:fill-color")?)?, 1.0)),
        "gradient" => odf.gradient(say("draw:fill-gradient-name")?, 1.0),
        "bitmap" => {
            let image = odf.styles.other("fill-image", say("draw:fill-image-name")?)?.clone();
            odf.picture(&image).map(Fill::Picture)
        }
        _ => None,
    }
}
