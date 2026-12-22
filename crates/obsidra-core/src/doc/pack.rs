//! Office files are zips of XML parts that refer to each other.

use super::markup::{Markup, Node};
use super::{Read, Trouble};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read as _};
use std::path::Path;

/// The largest part that is read into memory whole.
const PART: u64 = 192 << 20;

pub struct Pack {
    zip: zip::ZipArchive<BufReader<File>>,
    /// Lower-case names to real ones, made when a name is not found as written.
    names: Option<HashMap<String, String>>,
    pub file: std::path::PathBuf,
}

/// Where a part leads: by id, the kind of link and its target.
#[derive(Default)]
pub struct Links(HashMap<String, (String, String, bool)>);

impl Links {
    /// The part an id leads to.
    pub fn part(&self, id: &str) -> Option<&str> {
        self.0.get(id).filter(|l| !l.2).map(|l| l.1.as_str())
    }

    /// The address outside an id leads to.
    pub fn outside(&self, id: &str) -> Option<&str> {
        self.0.get(id).filter(|l| l.2).map(|l| l.1.as_str())
    }

    /// The first part of a kind, like "styles".
    pub fn kind(&self, kind: &str) -> Option<&str> {
        self.0.values().find(|l| l.0 == kind && !l.2).map(|l| l.1.as_str())
    }
}

impl Links {
    /// All parts of a kind.
    pub fn every(&self, kind: &str) -> Vec<String> {
        let mut all: Vec<_> = self.0.values().filter(|l| l.0 == kind && !l.2).map(|l| l.1.clone()).collect();
        all.sort();
        all
    }
}

/// Resolves "../media/a.png" against the part it stands in.
pub fn beside(part: &str, link: &str) -> String {
    let mut out: Vec<&str> = if link.starts_with('/') { vec![] } else { part.split('/').collect() };
    if !link.starts_with('/') {
        out.pop();
    }
    for step in link.split('/') {
        match step {
            "" | "." => {}
            ".." => _ = out.pop(),
            step => out.push(step),
        }
    }
    out.join("/")
}

/// UTF-16 and other encodings that XML allows, as UTF-8.
fn utf8(bytes: Vec<u8>) -> Vec<u8> {
    let of = match bytes.get(..2) {
        Some([0xFF, 0xFE] | [b'<', 0]) => encoding_rs::UTF_16LE,
        Some([0xFE, 0xFF] | [0, b'<']) => encoding_rs::UTF_16BE,
        _ => {
            let head = &bytes[..bytes.len().min(120)];
            let name = memchr::memmem::find(head, b"encoding=").and_then(|i| head[i + 10..].split(|b| matches!(b, b'"' | b'\'')).next());
            match name.and_then(encoding_rs::Encoding::for_label) {
                Some(e) if e != encoding_rs::UTF_8 => e,
                _ => return bytes,
            }
        }
    };
    of.decode(&bytes).0.into_owned().into_bytes()
}

impl Pack {
    pub fn open(path: &Path) -> Read<Self> {
        let file = File::open(path).map_err(|_| Trouble::Missing)?;
        let zip = zip::ZipArchive::new(BufReader::new(file)).map_err(|_| Trouble::Damaged)?;
        Ok(Pack { zip, names: None, file: path.into() })
    }

    pub fn names(&self) -> Vec<String> {
        self.zip.file_names().filter_map(|n| Some(n.ok()?.into_owned())).take(200_000).collect()
    }

    fn real(&mut self, name: &str) -> Option<String> {
        if self.zip.index_for_name(name).is_some() {
            return Some(name.into());
        }
        if self.names.is_none() {
            self.names = Some(self.names().into_iter().map(|n| (n.replace('\\', "/").trim_start_matches('/').to_lowercase(), n)).collect());
        }
        self.names.as_ref()?.get(&name.to_lowercase()).cloned()
    }

    pub fn has(&mut self, name: &str) -> bool {
        self.real(name).is_some()
    }

    /// A part as a stream, for those too long to hold. It ends early where the zip is damaged.
    pub fn stream(&mut self, name: &str, most: u64) -> Option<impl std::io::Read + '_> {
        let name = self.real(name)?;
        Some(self.zip.by_name(&name).ok()?.take(most))
    }

    /// As much of a part as can be read; None when it is larger than `most`.
    pub fn read(&mut self, name: &str, most: u64) -> Option<Vec<u8>> {
        let mut out = vec![];
        let _ = self.stream(name, most + 1)?.read_to_end(&mut out);
        (out.len() as u64 <= most).then_some(out)
    }

    pub fn text(&mut self, name: &str) -> Option<Vec<u8>> {
        self.read(name, PART).map(utf8)
    }

    pub fn tree(&mut self, name: &str) -> Option<Node> {
        Some(Markup::new(&self.text(name)?[..]).root()).filter(|n| !n.name.is_empty())
    }

    pub fn links(&mut self, part: &str) -> Links {
        let (dir, name) = part.rsplit_once('/').unwrap_or(("", part));
        let place = if dir.is_empty() { format!("_rels/{name}.rels") } else { format!("{dir}/_rels/{name}.rels") };
        let Some(tree) = self.tree(&place) else { return Links::default() };
        let one = |r: &Node| {
            let outside = r.attr("TargetMode") == Some("External");
            let target = r.attr("Target")?;
            let target = if outside { target.to_owned() } else { beside(part, target.split('#').next().unwrap_or_default()) };
            Some((r.attr("Id")?.to_owned(), (r.attr("Type")?.rsplit('/').next()?.to_owned(), target, outside)))
        };
        Links(tree.each("Relationship").filter_map(one).collect())
    }

    /// The part a package of Microsoft's kind starts from.
    pub fn start(&mut self, usual: &str) -> Option<String> {
        let named = self.links("").kind("officeDocument").map(str::to_owned);
        named.into_iter().chain([usual.to_owned()]).find(|n| self.has(n))
    }

    pub fn title(&mut self) -> Option<String> {
        let title = self.tree("docProps/core.xml")?.kid("title")?.all_text().trim().to_owned();
        (!title.is_empty()).then_some(title)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn links_between_parts() {
        assert_eq!(super::beside("ppt/slides/slide1.xml", "../media/a.png"), "ppt/media/a.png");
        assert_eq!(super::beside("word/document.xml", "/word/x.xml"), "word/x.xml");
        assert_eq!(super::beside("a.xml", "../../../b"), "b");
        assert_eq!(super::utf8("\u{feff}<é/>".encode_utf16().flat_map(u16::to_le_bytes).collect()), "<é/>".as_bytes());
    }
}
