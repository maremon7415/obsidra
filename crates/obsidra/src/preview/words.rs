//! The words out of books and office documents: marked-up text without its marks.

use super::text::{Look, Styled};
use obsidra_core::covers::{self, unescape};
use obsidra_core::sort;
use std::path::Path;

/// Enough to know what a book is about.
const MOST: usize = 120_000;

pub fn book(path: &Path) -> Option<(Option<String>, Styled)> {
    let mut zip = covers::open_zip(path)?;
    let book = covers::book(&mut zip)?;
    let mut out = Out::new(true);
    for id in &book.order {
        let Some(page) = book.items.iter().find(|i| i.0 == *id).and_then(|i| covers::member(&mut zip, &i.1)) else { continue };
        out.add(&String::from_utf8_lossy(&page));
        out.space();
        if out.done.text.len() > MOST {
            break;
        }
    }
    Some((book.title, out.finish()))
}

/// Letters and slides; a sheet makes no sense without its grid.
pub fn office(path: &Path, ext: &str) -> Option<Styled> {
    let mut zip = covers::open_zip(path)?;
    let parts: Vec<String> = match ext {
        "docx" | "docm" => vec!["word/document.xml".into()],
        "odt" | "ott" | "odp" | "otp" => vec!["content.xml".into()],
        "pptx" | "pptm" => {
            let mut all: Vec<String> = zip.file_names().filter_map(|n| Some(n.ok()?.into_owned())).filter(|n| n.starts_with("ppt/slides/slide") && n.ends_with(".xml")).collect();
            all.sort_by(|a, b| sort::natural(a.as_bytes(), b.as_bytes()));
            all
        }
        _ => return None,
    };
    let mut out = Out::new(false);
    for part in parts.iter().take(200) {
        out.add(&String::from_utf8_lossy(&covers::member(&mut zip, part)?));
        out.space();
        if out.done.text.len() > MOST {
            break;
        }
    }
    let done = out.finish();
    (!done.text.trim().is_empty()).then_some(done)
}

struct Out {
    done: Styled,
    /// Characters written.
    at: i32,
    /// A space that is only written when a word follows.
    gap: bool,
    /// Paragraphs of a book stand apart; those of a letter bring their own empty lines.
    airy: bool,
}

impl Out {
    fn new(airy: bool) -> Self {
        Out { done: Styled { text: String::new(), runs: vec![], prose: true }, at: 0, gap: false, airy }
    }

    fn put(&mut self, s: &str) {
        self.done.text.push_str(s);
        self.at += s.chars().count() as i32;
    }

    fn line(&mut self) {
        self.gap = false;
        if !self.done.text.is_empty() && !self.done.text.ends_with('\n') {
            self.put("\n");
        }
    }

    fn space(&mut self) {
        self.line();
        if !self.done.text.is_empty() && !self.done.text.ends_with("\n\n") {
            self.put("\n");
        }
    }

    fn words(&mut self, raw: &str) {
        for c in unescape(raw).chars() {
            if c.is_whitespace() && c != '\u{a0}' {
                self.gap = true;
            } else {
                if std::mem::take(&mut self.gap) && !self.done.text.is_empty() && !self.done.text.ends_with(['\n', '\t', ' ']) {
                    self.put(" ");
                }
                self.done.text.push(c);
                self.at += 1;
            }
        }
    }

    fn add(&mut self, source: &str) {
        let mut open: Vec<(String, i32, Look)> = vec![];
        // Inside something that is not for reading: which tag ends it.
        let mut skip: Option<String> = None;
        // The run and the paragraph that word processors hang their looks on.
        let (mut run, mut bold, mut italic) = (0, false, false);
        let (mut paragraph, mut heading) = (0, None);
        let mut rest = source;
        while let Some(start) = rest.find('<') {
            if skip.is_none() {
                self.words(&rest[..start]);
            }
            rest = &rest[start..];
            let end = if rest.starts_with("<!--") { rest.find("-->").map(|i| i + 2) } else { rest.find('>') };
            let Some(end) = end else { return };
            let tag = &rest[1..end];
            rest = &rest[end + 1..];
            let (closing, tag) = tag.strip_prefix('/').map_or((false, tag), |t| (true, t));
            let empty = tag.ends_with('/');
            let name = tag.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or_default();
            let name = name.rsplit(':').next().unwrap_or_default().to_ascii_lowercase();
            let attribute = |key: &str| tag.split_once(&format!("{key}=\"")).and_then(|(_, r)| r.split_once('"')).map(|(v, _)| v);
            if let Some(until) = &skip {
                if closing && name == *until {
                    skip = None;
                } else if name == "pstyle" && let Some(style) = attribute("val") {
                    heading = style.strip_prefix("Heading").map(|n| n.parse().unwrap_or(2)).or((style == "Title").then_some(1)).map(|n: u8| n.clamp(1, 6));
                }
                continue;
            }
            match name.as_str() {
                "head" | "style" | "script" | "instrtext" | "ppr" | "automatic-styles" | "font-face-decls" | "annotation" if !closing && !empty => skip = Some(name),
                "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "h" | "div" | "tr" | "section" | "blockquote" | "table" | "ul" | "ol" => {
                    let block = name.starts_with(['h', 'p']);
                    if !closing {
                        if block && self.airy { self.space() } else { self.line() }
                        paragraph = self.at;
                        heading = match name.as_str() {
                            "h" => Some(attribute("outline-level").and_then(|n| n.parse().ok()).unwrap_or(1u8).clamp(1, 6)),
                            h if h.starts_with('h') => Some(h.as_bytes()[1] - b'0'),
                            _ => None,
                        };
                    }
                    if closing || empty {
                        if let Some(n) = heading.take().filter(|_| self.at > paragraph) {
                            self.done.runs.push((paragraph, self.at, Look::Heading(n)));
                        }
                        // An empty paragraph in a letter is an empty line.
                        if name == "p" && !self.airy && self.at == paragraph && self.at > 0 { self.put("\n") } else { self.line() }
                    }
                }
                "li" if !closing => {
                    self.line();
                    self.put("  \u{2022} ");
                }
                "br" | "line-break" => {
                    self.gap = false;
                    self.put("\n");
                }
                "tab" | "td" | "th" if !closing && !self.done.text.ends_with('\n') => {
                    self.gap = false;
                    self.put("\t");
                }
                "s" if empty => self.gap = true,
                "r" if !closing => (run, bold, italic) = (self.at, false, false),
                "r" => {
                    for (on, look) in [(bold, Look::Bold), (italic, Look::Italic)] {
                        if on && self.at > run {
                            self.done.runs.push((run, self.at, look));
                        }
                    }
                }
                "b" if empty => bold = attribute("val") != Some("0"),
                "i" if empty => italic = attribute("val") != Some("0"),
                "b" | "strong" | "i" | "em" | "code" | "pre" => {
                    if closing {
                        if let Some(at) = open.iter().rposition(|(n, ..)| *n == name) {
                            let (_, from, look) = open.remove(at);
                            if self.at > from {
                                self.done.runs.push((from, self.at, look));
                            }
                        }
                    } else if open.len() < 64 {
                        let look = match name.as_str() { "b" | "strong" => Look::Bold, "i" | "em" => Look::Italic, _ => Look::Code };
                        open.push((name, self.at + i32::from(self.gap), look));
                    }
                }
                _ => {}
            }
        }
    }

    fn finish(mut self) -> Styled {
        let length = self.done.text.trim_end().chars().count() as i32;
        self.done.text.truncate(self.done.text.trim_end().len());
        self.done.runs.retain_mut(|r| {
            r.1 = r.1.min(length);
            r.0 < r.1
        });
        self.done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(source: &str, airy: bool) -> (String, Vec<(String, Look)>) {
        let mut out = Out::new(airy);
        out.add(source);
        let s = out.finish();
        let runs = s.runs.iter().map(|(a, b, l)| (s.text.chars().skip(*a as usize).take((b - a) as usize).collect(), *l)).collect();
        (s.text, runs)
    }

    #[test]
    fn pages_and_letters() {
        let (text, runs) = read("<html><head><title>no</title></head><body><!-- a > b --><h1>One  É</h1><p>It <b>was</b>\n <i>so</i> &amp; so.</p><ul><li>a</li><li>b</li></ul></body>", true);
        assert_eq!(text, "One É\n\nIt was so & so.\n  \u{2022} a\n  \u{2022} b");
        assert_eq!(runs, [("One É".into(), Look::Heading(1)), ("was".into(), Look::Bold), ("so".into(), Look::Italic)]);
        let (text, runs) = read(r#"<w:p><w:pPr><w:pStyle w:val="Heading2"/><w:tabs><w:tab/></w:tabs></w:pPr><w:r><w:t>Tea</w:t></w:r></w:p><w:p/><w:p><w:r><w:rPr><w:b/></w:rPr><w:t>hot</w:t></w:r><w:r><w:t xml:space="preserve"> now</w:t></w:r></w:p>"#, false);
        assert_eq!(text, "Tea\n\nhot now");
        assert_eq!(runs, [("Tea".into(), Look::Heading(2)), ("hot".into(), Look::Bold)]);
        for odd in ["<", "<p", "</p></p>", "<b></i></b>", "<!--", "<head>x", "<h9>x</h9>", "<hr>x</hr>", "<h:>"] {
            read(odd, true);
        }
    }
}
