//! Files that hold colours: of GIMP, Inkscape and Krita, of Adobe's programs, of LibreOffice, and plain lists.

use crate::colour::{Form, Rgb};
use crate::raster::from_lab;
use anyhow::{Context, Result, bail};
use regex::Regex;
use std::io::Read;
use std::path::Path;
use std::sync::LazyLock;

pub const ENDS: &[&str] = &["gpl", "ase", "aco", "act", "kpl", "soc", "sketchpalette", "pal"];
/// No palette is larger, and none has more colours than can be looked at.
const LARGEST: u64 = 8 << 20;
const MOST: usize = 20_000;
/// Letters of a name. That of a group is kept with each of its colours.
const NAME: usize = 200;

#[derive(Clone, Debug, PartialEq)]
pub struct Swatch {
    pub name: String,
    pub colour: Rgb,
    /// The heading it stands under.
    pub group: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Palette {
    pub name: String,
    pub colours: Vec<Swatch>,
}

/// The files a palette can be written to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum To {
    /// GIMP, Inkscape, Krita, Scribus.
    Gpl,
    /// Photoshop, Illustrator, InDesign, Affinity.
    Ase,
    Css,
}

impl To {
    pub fn end(self) -> &'static str {
        match self { To::Gpl => "gpl", To::Ase => "ase", To::Css => "css" }
    }
}

impl Palette {
    /// Of colours that have no names but their own.
    pub fn of(name: &str, colours: impl IntoIterator<Item = Rgb>) -> Self {
        Palette { name: name.into(), colours: colours.into_iter().map(|c| Swatch { name: hex(c), colour: c, group: String::new() }).collect() }
    }

    pub fn write(&self, to: To) -> Vec<u8> {
        let line = |text: &str| text.replace(['\n', '\r'], " ");
        match to {
            To::Gpl => {
                let rows = self.colours.iter().map(|s| format!("{:3} {:3} {:3}\t{}\n", s.colour[0], s.colour[1], s.colour[2], line(&s.name)));
                format!("GIMP Palette\nName: {}\nColumns: 0\n#\n{}", line(&self.name), rows.collect::<String>()).into_bytes()
            }
            To::Css => self.css().into_bytes(),
            To::Ase => {
                let mut out = [&b"ASEF\0\x01\0\0"[..], &(self.colours.len() as u32).to_be_bytes()].concat();
                for s in &self.colours {
                    let name: Vec<u16> = s.name.encode_utf16().take(500).chain([0]).collect();
                    out.extend(1u16.to_be_bytes());
                    out.extend((2 + name.len() as u32 * 2 + 4 + 12 + 2).to_be_bytes());
                    out.extend((name.len() as u16).to_be_bytes());
                    out.extend(name.iter().flat_map(|c| c.to_be_bytes()));
                    out.extend(b"RGB ");
                    out.extend(s.colour.iter().flat_map(|v| (f32::from(*v) / 255.0).to_be_bytes()));
                    // For this document only, not one that changes everywhere at once.
                    out.extend(2u16.to_be_bytes());
                }
                out
            }
        }
    }

    pub fn css(&self) -> String {
        let rows = self.colours.iter().enumerate().map(|(i, s)| {
            // A name in the form CSS wants, when it has a real one.
            let word: String = if s.name.starts_with('#') { String::new() } else { s.name.chars().map(|c| if c.is_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect() };
            let word = word.split('-').filter(|w| !w.is_empty()).collect::<Vec<_>>().join("-");
            format!("  --{}: {};\n", if word.is_empty() { format!("color-{}", i + 1) } else { word }, hex(s.colour).to_lowercase())
        });
        format!(":root {{\n{}}}\n", rows.collect::<String>())
    }

    /// One below the other.
    pub fn list(&self) -> String {
        self.colours.iter().map(|s| hex(s.colour)).collect::<Vec<_>>().join("\n")
    }
}

pub fn hex([r, g, b]: Rgb) -> String {
    Form::Hex.write([r, g, b, 255])
}

pub fn read(path: &Path) -> Result<Palette> {
    let mut bytes = vec![];
    std::fs::File::open(path)?.take(LARGEST).read_to_end(&mut bytes)?;
    let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let mut found = match &bytes[..] {
        [b'A', b'S', b'E', b'F', ..] => ase(&bytes),
        [b'P', b'K', 3, 4, ..] => krita(path),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'P', b'A', b'L', b' ', ..] => bytes.get(24..).map(|all| Palette::of("", all.as_chunks::<4>().0.iter().map(|c| [c[0], c[1], c[2]]))),
        _ if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("aco")) => aco(&bytes),
        _ if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("act")) => act(&bytes),
        _ => text(&String::from_utf8_lossy(&bytes)),
    }
    .context("no palette")?;
    if found.colours.is_empty() {
        bail!("no colours");
    }
    found.colours.truncate(MOST);
    if found.name.is_empty() {
        found.name = name;
    }
    Ok(found)
}

/// Goes through bytes, the high end of a number first.
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }

    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_be_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Option<u32> {
        self.take(4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn real(&mut self) -> Option<f32> {
        self.u32().map(f32::from_bits)
    }

    fn words(&mut self, n: usize) -> Option<String> {
        let units: Vec<u16> = self.take(n * 2)?.as_chunks::<2>().0.iter().map(|b| u16::from_be_bytes(*b)).take_while(|u| *u != 0).collect();
        Some(String::from_utf16_lossy(&units).chars().filter(|c| !c.is_control()).take(NAME).collect())
    }
}

fn whole(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

fn ase(bytes: &[u8]) -> Option<Palette> {
    let mut all = Bytes(bytes.get(8..)?);
    let count = all.u32()?;
    let (mut out, mut group) = (Palette::default(), String::new());
    for _ in 0..count.min(100_000) {
        if out.colours.len() >= MOST {
            break;
        }
        let (Some(kind), Some(long)) = (all.u16(), all.u32()) else { break };
        let Some(block) = all.take(long as usize) else { break };
        let mut block = Bytes(block);
        match kind {
            0xc001 => {
                let n = block.u16()?;
                group = block.words(n.into())?;
            }
            0xc002 => group.clear(),
            1 => {
                let n = block.u16()?;
                let name = block.words(n.into())?;
                let colour = match block.take(4)? {
                    b"RGB " => [block.real()?, block.real()?, block.real()?].map(whole),
                    b"CMYK" => crate::raster::from_inks([block.real()?, block.real()?, block.real()?, block.real()?].map(|v| v.clamp(0.0, 1.0))),
                    b"LAB " => from_lab(block.real()? * 100.0, block.real()?, block.real()?),
                    _ => [whole(block.real()?); 3],
                };
                out.colours.push(Swatch { name: if name.is_empty() { hex(colour) } else { name }, colour, group: group.clone() });
            }
            _ => {}
        }
    }
    Some(out)
}

/// Photoshop's: first all without names, for old programs, then all again with them.
fn aco(bytes: &[u8]) -> Option<Palette> {
    let mut all = Bytes(bytes);
    let mut out = Palette::default();
    while let Some(version @ (1 | 2)) = all.u16() {
        let count = all.u16()?;
        let mut these = vec![];
        for _ in 0..count {
            let (Some(space), Some(v)) = (all.u16(), (|| Some([all.u16()?, all.u16()?, all.u16()?, all.u16()?]))()) else { break };
            let part = |i: usize| f32::from(v[i]) / 65535.0;
            let colour = match space {
                0 => Some([0, 1, 2].map(|i| (v[i] >> 8) as u8)),
                1 => Some(from_hsv(part(0) * 6.0, part(1), part(2))),
                2 => Some(crate::raster::from_inks([0, 1, 2, 3].map(|i| 1.0 - part(i)))),
                7 => Some(from_lab(f32::from(v[0]) / 100.0, f32::from(v[1] as i16) / 100.0, f32::from(v[2] as i16) / 100.0)),
                8 => Some([whole(1.0 - f32::from(v[0]) / 10000.0); 3]),
                _ => None,
            };
            let name = if version == 2 {
                let n = all.u32()?;
                all.words(n.min(1 << 16) as usize)?
            } else {
                String::new()
            };
            // Colours by the numbers of a printer's book say nothing to a screen.
            these.extend(colour.map(|c| Swatch { name: if name.is_empty() { hex(c) } else { name }, colour: c, group: String::new() }));
        }
        out.colours = these;
    }
    Some(out)
}

fn from_hsv(h: f32, s: f32, v: f32) -> Rgb {
    [5.0, 3.0, 1.0].map(|n: f32| {
        let k = (n + h).rem_euclid(6.0);
        whole(v - v * s * k.min(4.0 - k).clamp(0.0, 1.0))
    })
}

/// A table of 256, and in newer ones how many of them count.
fn act(bytes: &[u8]) -> Option<Palette> {
    let count = match bytes.len() {
        768 => 256,
        772 => usize::from(u16::from_be_bytes([bytes[768], bytes[769]])).clamp(1, 256),
        _ => return None,
    };
    Some(Palette::of("", bytes.as_chunks::<3>().0.iter().take(count).copied()))
}

fn krita(path: &Path) -> Option<Palette> {
    static PART: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"<(Group|ColorSetEntry|sRGB|RGB|CMYK|Gray|ColorSet)\b([^>]*)>"#).expect("a valid expression"));
    static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(\w+)\s*=\s*"([^"]*)""#).expect("a valid expression"));
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(std::fs::File::open(path).ok()?)).ok()?;
    let mut text = String::new();
    zip.by_name("colorset.xml").ok()?.take(LARGEST).read_to_string(&mut text).ok()?;
    let (mut out, mut group, mut name) = (Palette::default(), String::new(), String::new());
    for part in PART.captures_iter(&text) {
        if out.colours.len() >= MOST {
            break;
        }
        let get = |want: &str| WORD.captures_iter(&part[2]).find(|w| &w[1] == want).map(|w| crate::raster::unescaped(&w[2]).chars().take(NAME).collect::<String>());
        let number = |want| get(want).and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
        let colour = match &part[1] {
            "ColorSet" => {
                out.name = get("name").unwrap_or_default();
                continue;
            }
            "Group" => {
                group = get("name").unwrap_or_default();
                continue;
            }
            "ColorSetEntry" => {
                name = get("name").unwrap_or_default();
                continue;
            }
            "CMYK" => crate::raster::from_inks([number("c"), number("m"), number("y"), number("k")].map(|v| v.clamp(0.0, 1.0))),
            "Gray" => [whole(number("g")); 3],
            _ => [number("r"), number("g"), number("b")].map(whole),
        };
        out.colours.push(Swatch { name: if name.is_empty() { hex(colour) } else { std::mem::take(&mut name) }, colour, group: group.clone() });
    }
    Some(out)
}

/// GIMP's and the many like it, LibreOffice's, and any list with a colour in each line.
fn text(text: &str) -> Option<Palette> {
    static HEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r##"(?:draw:name="([^"]*)"\s+)?(?:draw:color="|\b|#)#?([0-9A-Fa-f]{6})\b"##).expect("a valid expression"));
    let mut out = Palette::default();
    let numbers = |line: &str| -> Option<(Rgb, String)> {
        let mut words = line.split_whitespace();
        let colour = [words.next()?.parse().ok()?, words.next()?.parse().ok()?, words.next()?.parse().ok()?];
        Some((colour, words.collect::<Vec<_>>().join(" ")))
    };
    for line in text.lines() {
        let line = line.trim_start_matches('\u{feff}').trim();
        if let Some(name) = line.strip_prefix("Name:") {
            out.name = name.trim().into();
        } else if let Some((colour, name)) = numbers(line) {
            out.colours.push(Swatch { name: if name.is_empty() || name == "Untitled" { hex(colour) } else { name }, colour, group: String::new() });
        } else if text.starts_with("GIMP Palette") || text.starts_with("JASC-PAL") {
            continue;
        } else {
            out.colours.extend(HEX.captures_iter(line).filter_map(|c| {
                let v = u32::from_str_radix(&c[2], 16).ok()?;
                let colour = [(v >> 16) as u8, (v >> 8) as u8, v as u8];
                Some(Swatch { name: c.get(1).map_or_else(|| hex(colour), |n| crate::raster::unescaped(n.as_str())), colour, group: String::new() })
            }));
        }
        if out.colours.len() > MOST {
            break;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from(name: &str, bytes: &[u8]) -> Result<Palette> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        read(&path)
    }

    #[test]
    fn written_and_read_again() {
        let swatch = |name: &str, colour| Swatch { name: name.into(), colour, group: String::new() };
        let own = Palette { name: "Autumn".into(), colours: vec![swatch("Dark leaf", [120, 60, 10]), swatch("#FFCC00", [255, 204, 0])] };
        assert_eq!(from("a.gpl", &own.write(To::Gpl)).unwrap(), own);
        let ase = own.write(To::Ase);
        assert_eq!(from("Autumn.ase", &ase).unwrap(), own);
        assert_eq!(own.css(), ":root {\n  --dark-leaf: #783c0a;\n  --color-2: #ffcc00;\n}\n");
        assert_eq!(own.list(), "#783C0A\n#FFCC00");
        for cut in 0..ase.len() {
            let _ = from("a.ase", &ase[..cut]);
            let mut hurt = ase.clone();
            hurt[cut] = 0xff;
            let _ = from("a.ase", &hurt);
        }
    }

    #[test]
    fn those_of_other_programs() {
        let colours = |p: Result<Palette>| p.unwrap().colours.into_iter().map(|s| (s.name, s.colour)).collect::<Vec<_>>();
        let one = |name: &str, c| (name.to_owned(), c);
        // Version 1 without names, version 2 with them: a red, a hue of 120 degrees, no ink at all.
        let of = |space: u16, v: [u16; 4], name: Option<&str>| {
            let mut out: Vec<u8> = [space].into_iter().chain(v).flat_map(u16::to_be_bytes).collect();
            if let Some(name) = name {
                out.extend((name.len() as u32 + 1).to_be_bytes());
                out.extend(name.encode_utf16().chain([0]).flat_map(u16::to_be_bytes));
            }
            out
        };
        let all = |names: [Option<&str>; 3]| [of(0, [65535, 0, 0, 0], names[0]), of(1, [21845, 65535, 65535, 0], names[1]), of(2, [65535; 4], names[2])].concat();
        let aco = [&[0, 1, 0, 3][..], &all([None; 3]), &[0, 2, 0, 3], &all([Some("Red"), Some("Leaf"), Some("Paper")])].concat();
        assert_eq!(colours(from("a.aco", &aco)), [one("Red", [255, 0, 0]), one("Leaf", [0, 255, 0]), one("Paper", [255, 255, 255])]);
        assert_eq!(colours(from("a.aco", &aco[..34]))[0], one("#FF0000", [255, 0, 0]));
        assert_eq!(colours(from("a.pal", b"JASC-PAL\r\n0100\r\n2\r\n1 2 3\r\n4 5 6\r\n")), [one("#010203", [1, 2, 3]), one("#040506", [4, 5, 6])]);
        assert_eq!(colours(from("a.soc", br##"<ooo:color-table><draw:color draw:name="Sea &amp; sky" draw:color="#0055aa"/></ooo:color-table>"##)), [one("Sea & sky", [0, 0x55, 0xaa])]);
        assert_eq!(colours(from("a.hex", b"ff8800\n00ff88\n")), [one("#FF8800", [255, 136, 0]), one("#00FF88", [0, 255, 136])]);
        assert_eq!(colours(from("b.pal", b"RIFF\x18\0\0\0PAL data\x0c\0\0\0\0\x03\x02\0\x01\x02\x03\0\x04\x05\x06\0")), [one("#010203", [1, 2, 3]), one("#040506", [4, 5, 6])]);
        assert_eq!(from("a.act", &[9; 768]).unwrap().colours.len(), 256);
        assert!(from("a.act", &[9; 7]).is_err() && from("a.gpl", b"no colours in here").is_err());
        let near = |a: Rgb, b: Rgb| a.iter().zip(b).all(|(a, b)| a.abs_diff(b) < 4);
        assert!(near(from_lab(100.0, 0.0, 0.0), [255, 255, 255]) && near(from_lab(0.0, 0.0, 0.0), [0, 0, 0]));
    }
}
