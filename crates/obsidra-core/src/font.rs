//! What a font file says about itself: its names, who made it, its licence, what can be varied and which characters it
//! has. It is drawn elsewhere.

use crate::{archive, mark, t};
use anyhow::{Context, Result, bail};
use skrifa::{FontRef, MetadataProvider, raw::FileRef, string::StringId};
use std::io::Read;
use std::path::{Path, PathBuf};

pub const ENDS: &[&str] = &["ttf", "otf", "ttc", "otc", "woff", "woff2"];

/// The largest file, and the most that comes out of a packed one.
const MOST: u64 = 256 << 20;

/// Something of a variable font that goes from one value to another, such as its weight.
#[derive(Clone, Debug, PartialEq)]
pub struct Axis {
    pub tag: String,
    pub name: String,
    pub least: f32,
    pub usual: f32,
    pub most: f32,
}

#[derive(Clone, Debug, Default)]
pub struct About {
    pub family: String,
    /// What it is and its value: designer, version, licence.
    pub facts: Vec<(&'static str, String)>,
    pub axes: Vec<Axis>,
    /// Of a variable font: names for some values of its axes, such as "Bold".
    pub styles: Vec<(String, Vec<f32>)>,
    pub characters: Vec<char>,
    /// Words its makers want it to be shown with.
    pub sample: Option<String>,
}

pub fn read(path: &Path) -> Result<About> {
    about(&load(path)?).context(t!("This font can't be read"))
}

fn load(path: &Path) -> Result<Vec<u8>> {
    let mut bytes = vec![];
    std::fs::File::open(path)?.take(MOST).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn about(bytes: &[u8]) -> Option<About> {
    let open;
    let bytes = if is_packed(bytes) { open = unpack(bytes)?; &open } else { bytes };
    let (font, faces) = match FileRef::new(bytes).ok()? {
        FileRef::Font(font) => (font, 1),
        FileRef::Collection(all) => (all.get(0).ok()?, all.len()),
    };
    let name = |id: StringId| name(&font, id);
    let family = name(StringId::TYPOGRAPHIC_FAMILY_NAME).or_else(|| name(StringId::FAMILY_NAME)).unwrap_or_default();
    let varied: Vec<_> = font.axes().iter().filter(|a| !a.is_hidden() && a.min_value() < a.max_value()).take(32).collect();
    let axes = varied.iter().map(|a| Axis {
        tag: a.tag().to_string(),
        name: name(a.name_id()).unwrap_or_else(|| a.tag().to_string()),
        least: a.min_value(),
        usual: a.default_value().clamp(a.min_value(), a.max_value()),
        most: a.max_value(),
    });
    let axes = axes.collect();
    let styles = font.named_instances().iter().take(500).filter_map(|style| {
        let values: Vec<f32> = style.user_coords().collect();
        Some((name(style.subfamily_name_id())?, varied.iter().map(|a| values.get(a.index()).copied().unwrap_or(a.default_value())).collect()))
    });
    let styles = styles.collect();
    // There are not more characters than this, whatever the file says.
    let mut characters: Vec<char> = font.charmap().mappings().take(0x11_0000).filter_map(|(c, _)| char::from_u32(c)).filter(|c| !c.is_control() && !c.is_whitespace()).collect();
    characters.sort_unstable();
    characters.dedup();
    let told = [
        (mark!("Family"), Some(family.clone())),
        (mark!("Style"), name(StringId::TYPOGRAPHIC_SUBFAMILY_NAME).or_else(|| name(StringId::SUBFAMILY_NAME))),
        (mark!("Fonts in this file"), (faces > 1).then(|| faces.to_string())),
        (mark!("Version"), name(StringId::VERSION_STRING).map(|v| v.trim_start_matches("Version ").to_owned())),
        (mark!("Designer"), name(StringId::DESIGNER)),
        (mark!("Maker"), name(StringId::MANUFACTURER)),
        (mark!("Website"), name(StringId::VENDOR_URL).or_else(|| name(StringId::DESIGNER_URL))),
        (mark!("Licence"), name(StringId::LICENSE_DESCRIPTION)),
        (mark!("Licence text"), name(StringId::LICENSE_URL)),
        (mark!("Copyright"), name(StringId::COPYRIGHT_NOTICE)),
        (mark!("Description"), name(StringId::DESCRIPTION)),
    ];
    let facts = told.into_iter().filter_map(|(what, value)| Some((what, value.filter(|v| !v.is_empty())?))).collect();
    Some(About { facts, axes, styles, characters, sample: name(StringId::SAMPLE_TEXT), family })
}

fn name(font: &FontRef, id: StringId) -> Option<String> {
    let text: String = font.localized_strings(id).english_or_first()?.chars().filter(|c| *c == '\n' || !c.is_control()).take(8000).collect();
    Some(text.trim().to_owned()).filter(|t| !t.is_empty())
}

// ---- fonts of web pages

fn is_packed(bytes: &[u8]) -> bool {
    bytes.starts_with(b"wOFF") || bytes.starts_with(b"wOF2")
}

/// The font inside a file made for web pages, which is all that the system can draw. None for a plain one.
pub fn unpacked(path: &Path) -> Result<Option<Vec<u8>>> {
    let bytes = load(path)?;
    if !is_packed(&bytes) {
        return Ok(None);
    }
    unpack(&bytes).map(Some).context(t!("This font can't be read"))
}

fn unpack(bytes: &[u8]) -> Option<Vec<u8>> {
    let limited = |from: &mut dyn Read, size: usize| {
        let mut out = vec![];
        from.take((size as u64).min(MOST)).read_to_end(&mut out)?;
        Ok(out)
    };
    if bytes.starts_with(b"wOF2") {
        return wuff::decompress_woff2_with_custom_brotli(bytes, &mut |from, size| limited(&mut brotli_decompressor::Decompressor::new(from, 64 << 10), size)).ok();
    }
    // Many tables may point at the same bytes, so that a small file becomes a very large one.
    let count = usize::from(u16::from_be_bytes([*bytes.get(12)?, *bytes.get(13)?]));
    let all: u64 = bytes.get(44..)?.as_chunks::<20>().0.iter().take(count).map(|t| u64::from(u32::from_be_bytes([t[8], t[9], t[10], t[11]]).max(u32::from_be_bytes([t[12], t[13], t[14], t[15]])))).sum();
    if all > MOST {
        return None;
    }
    wuff::decompress_woff1_with_custom_z(bytes, &mut |from, size| limited(&mut flate2::read::ZlibDecoder::new(from), size)).ok()
}

// ---- for the whole system

/// Where a font of this name and with this content is already.
pub fn installed(path: &Path, dir: &Path) -> bool {
    if path.starts_with(dir) || path.starts_with("/usr/share/fonts") || path.starts_with("/usr/local/share/fonts") {
        return true;
    }
    let there = dir.join(path.file_name().unwrap_or_default());
    let size = |p: &Path| p.metadata().map(|m| m.len()).ok();
    size(&there).is_some() && size(&there) == size(path) && matches!((std::fs::read(&there), std::fs::read(path)), (Ok(a), Ok(b)) if a == b)
}

/// Puts a copy where programs look for fonts. Another file of that name stays.
pub fn install(path: &Path, dir: &Path) -> Result<PathBuf> {
    let Some(name) = path.file_name() else { bail!(t!("Pick a file")) };
    std::fs::create_dir_all(dir)?;
    let half = dir.join(format!(".obsidra-{}", std::process::id()));
    let made = std::fs::copy(path, &half).map_err(Into::into).and_then(|_| {
        std::fs::set_permissions(&half, std::os::unix::fs::PermissionsExt::from_mode(0o644))?;
        archive::place(&half, dir, name)
    });
    if made.is_err() {
        let _ = std::fs::remove_file(&half);
    }
    made
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    type Tables = Vec<([u8; 4], Vec<u8>)>;

    /// A font with a name, a licence, a weight and the letters A to C.
    fn tables() -> Tables {
        let text = |words: &[(u16, &str)]| {
            let (mut lines, mut all) = (vec![], vec![]);
            for (id, word) in words {
                let word: Vec<u8> = word.encode_utf16().flat_map(u16::to_be_bytes).collect();
                for n in [3, 1, 0x409, *id, word.len() as u16, all.len() as u16] {
                    lines.extend(n.to_be_bytes());
                }
                all.extend(word);
            }
            [&[0u16, words.len() as u16, 6 + lines.len() as u16].map(u16::to_be_bytes).concat()[..], &lines, &all].concat()
        };
        let cmap = [&[0u16, 1, 3, 10, 0, 12, 12, 0].map(u16::to_be_bytes).concat()[..], &[28u32, 0, 1, 65, 67, 1].map(u32::to_be_bytes).concat()].concat();
        let fvar = [&[1u16, 0, 16, 2, 1, 20, 1, 8].map(u16::to_be_bytes).concat()[..], b"wght", &[100u32 << 16, 400 << 16, 900 << 16, 256, 257 << 16, 700 << 16].map(u32::to_be_bytes).concat()].concat();
        let maxp = [&0x5000u32.to_be_bytes()[..], &4u16.to_be_bytes()].concat();
        vec![(*b"name", text(&[(1, "Grove"), (2, "Regular"), (13, "Free for all"), (256, "Weight"), (257, "Bold")])), (*b"cmap", cmap), (*b"fvar", fvar), (*b"maxp", maxp)]
    }

    fn plain() -> Vec<u8> {
        let mut tables = tables();
        tables.sort();
        let (mut lines, mut all) = (vec![], vec![]);
        for (tag, table) in &tables {
            lines.extend(tag);
            for n in [0, 12 + tables.len() * 16 + all.len(), table.len()] {
                lines.extend((n as u32).to_be_bytes());
            }
            all.extend(table);
            all.resize(all.len().next_multiple_of(4), 0);
        }
        [&b"\0\x01\0\0"[..], &(tables.len() as u16).to_be_bytes(), &[0; 6], &lines, &all].concat()
    }

    fn for_the_web() -> Vec<u8> {
        let tables = tables();
        let mut at = 44 + tables.len() * 20;
        let (mut lines, mut all) = (vec![], vec![]);
        for (tag, table) in &tables {
            let mut packed = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::best());
            packed.write_all(table).unwrap();
            let packed = Some(packed.finish().unwrap()).filter(|p| p.len() < table.len()).unwrap_or_else(|| table.clone());
            lines.extend(tag);
            for n in [at, packed.len(), table.len(), 0] {
                lines.extend((n as u32).to_be_bytes());
            }
            at += packed.len();
            all.extend(packed);
        }
        let mut whole = [&b"wOFF\0\x01\0\0\0\0\0\0"[..], &(tables.len() as u16).to_be_bytes(), &[0; 30], &lines, &all].concat();
        let long = whole.len() as u32;
        whole[8..12].copy_from_slice(&long.to_be_bytes());
        whole
    }

    /// Brotli knows a way to say "as it is", which needs no packer.
    fn newer() -> Vec<u8> {
        let tables = tables();
        let (mut lines, mut all) = (vec![], vec![]);
        for (tag, table) in &tables {
            lines.push(match tag { b"cmap" => 0, b"maxp" => 4, b"name" => 5, _ => 47 });
            if table.len() > 127 {
                lines.push(128 | (table.len() >> 7) as u8);
            }
            lines.push((table.len() & 127) as u8);
            all.extend(table);
        }
        // A window of 16 bits; one part of so many bytes, not packed; the last part, empty.
        let mut packed = (((all.len() as u32 - 1) << 4) | 1 << 20).to_le_bytes()[..3].to_vec();
        packed.extend(&all);
        packed.push(3);
        let mut whole = [&b"wOF2\0\x01\0\0\0\0\0\0"[..], &(tables.len() as u16).to_be_bytes(), &[0; 2], &(plain().len() as u32).to_be_bytes(), &(packed.len() as u32).to_be_bytes(), &[0; 24], &lines, &packed].concat();
        whole.resize(whole.len().next_multiple_of(4), 0);
        let long = whole.len() as u32;
        whole[8..12].copy_from_slice(&long.to_be_bytes());
        whole
    }

    #[test]
    fn says_what_it_is() {
        for bytes in [plain(), for_the_web(), newer()] {
            let all = about(&bytes).unwrap_or_else(|| panic!("{:?}", &bytes[..4]));
            assert_eq!((all.family.as_str(), &all.characters[..]), ("Grove", &['A', 'B', 'C'][..]));
            assert!(all.facts.contains(&("Licence", "Free for all".into())) && all.facts.contains(&("Style", "Regular".into())));
            assert_eq!(all.axes, [Axis { tag: "wght".into(), name: "Weight".into(), least: 100.0, usual: 400.0, most: 900.0 }]);
            assert_eq!(all.styles, [("Bold".to_owned(), vec![700.0])]);
        }
    }

    #[test]
    fn damaged_ones_do_no_harm() {
        for whole in [plain(), for_the_web(), newer()] {
            for cut in 0..whole.len() {
                about(&whole[..cut]);
            }
            // The same place many times makes a small file a very large one.
            assert!(whole[0] != b'w' || whole[3] != b'F' || { let mut big = whole.clone(); big[44 + 12] = 0xff; about(&big).is_none() });
            let mut seed = 7u32;
            for _ in 0..3000 {
                let mut bad = whole.clone();
                for _ in 0..3 {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let at = seed as usize / 256 % bad.len();
                    bad[at] = (seed >> 24) as u8;
                }
                about(&bad);
            }
        }
    }

    #[test]
    fn another_font_of_that_name_stays() {
        let t = tempfile::tempdir().unwrap();
        let (file, dir) = (t.path().join("a.ttf"), t.path().join("fonts"));
        std::fs::write(&file, plain()).unwrap();
        assert!(!installed(&file, &dir));
        assert_eq!(install(&file, &dir).unwrap(), dir.join("a.ttf"));
        assert!(installed(&file, &dir));
        std::fs::write(&file, b"another").unwrap();
        assert!(!installed(&file, &dir));
        assert_eq!(install(&file, &dir).unwrap(), dir.join("a (2).ttf"));
        assert_eq!((std::fs::read(dir.join("a.ttf")).unwrap(), std::fs::read_dir(&dir).unwrap().count()), (plain(), 2));
    }
}
