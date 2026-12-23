//! Books: their chapters one after another, with the table of contents they bring along.

use crate::t;
use super::html::{self, Files, Writer, book_link, decode};
use super::markup::Node;
use super::pack::Pack;
use super::*;
use crate::covers;

/// All chapters together; no real book comes near.
const MOST: usize = 96 << 20;

pub fn read(path: &Path) -> Read<Doc> {
    let mut zip = covers::open_zip(path).ok_or(Trouble::Damaged)?;
    let book = covers::book(&mut zip).ok_or(Trouble::Damaged)?;
    drop(zip);
    let pack = Pack::open(path)?;
    let mut writer = Writer::new("serif", Files::Book(Box::new(pack)));
    let item = |id: &str| book.items.iter().find(|i| i.0 == id);
    let mut size = 0;
    let (mut seen, mut missing) = (vec![], false);
    for part in book.order.iter().filter_map(|id| item(id)).map(|i| i.1.clone()) {
        let Files::Book(pack) = &mut writer.files else { unreachable!("made above") };
        let Some(bytes) = pack.text(&part) else {
            missing = true;
            continue;
        };
        size += bytes.len();
        if size > MOST {
            writer.doc.trouble = Some(t!("This book is too long to be shown whole"));
            break;
        }
        let tree = html::tree(decode(&bytes).as_bytes(), true);
        // Each chapter brings its own rules, mostly the same file over and over.
        let sheets: Vec<String> = tree.kid("html").unwrap_or(&tree).each("head").flat_map(|h| h.kids.iter().filter_map(|k| Some(k.attr("href")?.to_owned()))).collect();
        if seen != sheets || tree.find("style").is_some() {
            writer.sheet = Default::default();
            writer.styles(&tree, &part);
            seen = sheets;
        }
        if !writer.doc.blocks.is_empty() {
            writer.doc.blocks.push(Block::PageBreak);
        }
        writer.page(&tree, &part);
    }
    let contents = contents(&mut writer, &book);
    let mut doc = writer.doc;
    doc.contents = contents.into_iter().filter_map(|(level, text, link)| {
        let at = doc.names.get(&link).or_else(|| doc.names.get(link.split('#').next()?))?;
        Some((level, text, *at))
    }).collect();
    doc.title = book.title;
    if missing {
        doc.trouble = doc.trouble.or(Some(t!("Some chapters of this book are damaged, so they are missing here")));
    }
    Ok(doc.finish(path))
}

fn contents(writer: &mut Writer, book: &covers::Book) -> Vec<(u8, String, String)> {
    let Files::Book(pack) = &mut writer.files else { return vec![] };
    let mut out = vec![];
    if let Some(nav) = book.items.iter().find(|i| i.3.split(' ').any(|p| p == "nav"))
        && let Some(bytes) = pack.text(&nav.1)
    {
        let tree = html::tree(decode(&bytes).as_bytes(), true);
        fn toc(node: &Node) -> Option<&Node> {
            node.kids.iter().find_map(|k| if &*k.name == "nav" && k.attr("type") == Some("toc") { Some(k) } else { toc(k) })
        }
        fn list(node: &Node, level: u8, part: &str, out: &mut Vec<(u8, String, String)>) {
            for k in node.kids.iter().take(5000) {
                match &*k.name {
                    "a" => out.push((level, clean(&k.all_text()), book_link(part, k.attr("href").unwrap_or_default()))),
                    "ol" | "ul" if level < 9 => list(k, level + 1, part, out),
                    _ => list(k, level, part, out),
                }
            }
        }
        if let Some(toc) = toc(&tree).or_else(|| tree.find("nav")) {
            list(toc, 0, &nav.1, &mut out);
        }
    }
    if out.is_empty()
        && let Some(ncx) = book.items.iter().find(|i| i.2 == "application/x-dtbncx+xml")
        && let Some(tree) = pack.tree(&ncx.1)
    {
        fn points(node: &Node, level: u8, part: &str, out: &mut Vec<(u8, String, String)>) {
            for p in node.each("navPoint").take(5000) {
                let text = p.kid("navLabel").map(|l| clean(&l.all_text())).unwrap_or_default();
                out.push((level, text, book_link(part, p.kid("content").and_then(|c| c.attr("src")).unwrap_or_default())));
                if level < 9 {
                    points(p, level + 1, part, out);
                }
            }
        }
        if let Some(map) = tree.kid("navMap") {
            points(map, 1, &ncx.1, &mut out);
        }
    }
    out.retain(|c| !c.1.is_empty());
    out
}

fn clean(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
