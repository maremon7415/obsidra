//! The words inside documents, for searching them: no looks, only lines. This is the one place where a search
//! learns what a document says; a better reader for a format is put in here.

use crate::covers::{self, Zip, unescape};
use crate::{Cancel, sort::natural};
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Larger documents are not looked into, and no more text than this is taken out of one.
const LARGEST: u64 = 256 << 20;
const MOST: usize = 32 << 20;
const TIME: Duration = Duration::from_secs(10);

/// Gives the text of a PDF. The app sets this, because it has a sandbox to run `pdftotext` in.
pub type Pdf = fn(&Path, &Cancel) -> Option<String>;
pub static PDF: OnceLock<Pdf> = OnceLock::new();

/// The ending of a document `of` can read. None for text files, and for everything else.
pub fn kind(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?;
    ["pdf", "docx", "docm", "odt", "ott", "ods", "ots", "odp", "otp", "xlsx", "xlsm", "pptx", "pptm", "epub"].into_iter().find(|k| k.eq_ignore_ascii_case(ext))
}

/// The text of a document. None when it is damaged, locked or too large, or took too long.
pub fn of(path: &Path, kind: &str, cancel: &Cancel) -> Option<String> {
    if path.metadata().ok()?.len() > LARGEST {
        return None;
    }
    if kind == "pdf" {
        return PDF.get()?(path, cancel);
    }
    let mut zip = covers::open_zip(path)?;
    let until = Instant::now() + TIME;
    let mut out = String::new();
    for part in parts(&zip, kind) {
        if cancel.is_cancelled() || Instant::now() > until {
            return None;
        }
        // Also what is damaged further on may have the words.
        let Some(bytes) = covers::member(&mut zip, &part) else { continue };
        lines(&String::from_utf8_lossy(&bytes), &mut out);
        if out.len() > MOST {
            break;
        }
    }
    Some(out)
}

/// The files in the zip that hold text, in reading order.
fn parts(zip: &Zip, kind: &str) -> Vec<String> {
    let has = |name: &str| match kind {
        "docx" | "docm" => ["document", "footnotes", "endnotes", "comments", "header", "footer"].iter().any(|p| name.strip_prefix("word/").is_some_and(|n| n.starts_with(p) && !n.contains('/'))),
        "xlsx" | "xlsm" => name == "xl/sharedStrings.xml" || name.starts_with("xl/worksheets/sheet"),
        "pptx" | "pptm" => name.starts_with("ppt/slides/slide") || name.starts_with("ppt/notesSlides/notesSlide"),
        "epub" => [".xhtml", ".html", ".htm"].iter().any(|e| name.to_ascii_lowercase().ends_with(e)),
        _ => name == "content.xml",
    };
    let mut all: Vec<String> = zip.file_names().take(20_000).filter_map(|n| Some(n.ok()?.into_owned())).filter(|n| has(n) && (kind == "epub" || n.ends_with(".xml"))).collect();
    all.sort_by(|a, b| natural(a.as_bytes(), b.as_bytes()));
    all
}

/// Markup without its marks, one line for each paragraph, heading or row of a table.
fn lines(source: &str, out: &mut String) {
    // Inside something that is not for reading: which tag ends it.
    let mut skip: Option<&str> = None;
    // The number in such a cell of a sheet says which text belongs there.
    let mut shared = false;
    let mut rest = source;
    while let Some(start) = rest.find('<') {
        if skip.is_none() {
            // Line ends in the source are not those of the text.
            let words = unescape(&rest[..start]);
            words.split_inclusive(char::is_whitespace).for_each(|w| match w.strip_suffix(char::is_whitespace) {
                Some(word) => {
                    out.push_str(word);
                    out.push(' ');
                }
                None => out.push_str(w),
            });
        }
        rest = &rest[start..];
        let Some(end) = (if rest.starts_with("<!--") { rest.find("-->").map(|i| i + 2) } else { rest.find('>') }) else { return };
        let tag = &rest[1..end];
        rest = &rest[end + 1..];
        let (closing, tag) = tag.strip_prefix('/').map_or((false, tag), |t| (true, t));
        let name = tag.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or_default();
        let name = name.rsplit(':').next().unwrap_or_default();
        if let Some(until) = skip {
            if closing && name == until {
                skip = None;
            }
            continue;
        }
        match name {
            "style" | "script" | "instrText" | "font-face-decls" | "automatic-styles" | "f" if !closing && !tag.ends_with('/') => skip = Some(name),
            "v" if !closing && shared => skip = Some(name),
            "c" if !closing => {
                shared = tag.contains("t=\"s\"");
                out.push(' ');
            }
            "p" | "h" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "title" | "tr" | "li" | "div" | "row" | "table-row" | "si" if closing => out.push('\n'),
            "br" | "line-break" => out.push('\n'),
            "tab" | "td" | "th" | "table-cell" | "s" => out.push(' '),
            _ => {}
        }
        if out.len() > MOST {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn read(source: &str) -> String {
        let mut out = String::new();
        lines(source, &mut out);
        out.lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("|")
    }

    #[test]
    fn markup_becomes_lines() {
        assert_eq!(read("<w:p><w:r><w:t>In</w:t></w:r><w:r><w:t>voice &amp; tea</w:t></w:r></w:p><w:p><w:instrText>PAGE</w:instrText><w:t>two</w:t></w:p>"), "Invoice & tea|two");
        assert_eq!(read("<row><c t=\"s\"><v>4</v></c><c><f>A1+1</f><v>4711</v></c></row><si><t>Tea</t></si>"), "4711|Tea");
        assert_eq!(read("<html><style>p{}</style><!-- a > b --><h1>One</h1><p>a\nb<br/>c</p>"), "One|a b|c");
        for odd in ["<", "<p", "</p></p>", "<!--", "<style>x", "<>", "<:>", "</>"] {
            read(odd);
        }
    }

    #[test]
    fn documents() {
        let t = tempfile::tempdir().unwrap();
        let make = |name: &str, files: &[(&str, &str)]| {
            let path = t.path().join(name);
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
            for (name, text) in files {
                zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
                zip.write_all(text.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
            path
        };
        let text = |path: &Path| of(path, kind(path).unwrap(), &Cancel::default());
        assert_eq!(text(&make("a.DOCX", &[("word/document.xml", "<w:p>one</w:p>"), ("word/theme/x.xml", "<w:p>no</w:p>"), ("word/footnotes.xml", "<w:p>note</w:p>")])).unwrap(), "one\nnote\n");
        assert_eq!(text(&make("b.pptx", &[("ppt/slides/slide10.xml", "<a:p>ten</a:p>"), ("ppt/slides/slide2.xml", "<a:p>two</a:p>")])).unwrap(), "two\nten\n");
        assert_eq!(text(&make("c.odt", &[("content.xml", "<text:p>letter</text:p>")])).unwrap(), "letter\n");
        std::fs::write(t.path().join("d.epub"), "not a zip").unwrap();
        assert_eq!(text(&t.path().join("d.epub")), None);
        assert_eq!(kind(Path::new("x.txt")), None);
    }
}
