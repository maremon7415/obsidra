//! What people who print and publish want to know of a picture: how fine its colours are, whose they are, how many dots
//! to an inch.

use super::*;
use crate::{picture, t};
use exif::{Context, In, Tag, Value};
use std::io::Cursor;

#[derive(Default)]
struct Facts {
    /// Bits of each channel, and what the channels are.
    colours: Option<(u32, &'static str)>,
    profile: Option<String>,
    dpi: Option<f64>,
}

/// Whether its colours are finer than the 256 steps of a screen.
pub fn is_fine(path: &Path) -> bool {
    look(path).and_then(|f| f.colours).is_some_and(|c| c.0 > 8)
}

fn look(path: &Path) -> Option<Facts> {
    let mut file = BufReader::new(File::open(path).ok()?);
    let mut start = [0; 12];
    fill(&mut file, &mut start);
    match &start {
        _ if go(&mut file, 0).is_none() => None,
        [0x89, b'P', b'N', b'G', ..] => png(&mut file),
        [0xff, 0xd8, 0xff, ..] => jpeg(&mut file),
        [b'8', b'B', b'P', b'S', ..] => psd(&mut file),
        [b'I', b'I', b'*', 0, ..] | [b'M', b'M', 0, b'*', ..] => tiff(&mut file),
        [b'R', b'I', b'F', b'F', .., b'W', b'E', b'B', b'P'] => webp(&mut file),
        _ => None,
    }
}

/// Name and value of each.
pub fn facts(path: &Path) -> Vec<(&'static str, String)> {
    let Some(found) = look(path) else { return vec![] };
    let mut out = vec![];
    if let Some((bits, name)) = found.colours {
        out.push((t!("Colours"), t!("{name}, {bits} bits per channel", name, bits)));
    }
    out.extend(found.profile.map(|p| (t!("Colour profile"), p)));
    // Next to nothing says "I don't know".
    out.extend(found.dpi.filter(|d| (5.0..100_000.0).contains(d)).map(|d| (t!("Resolution"), t!("{n} dpi", n = d.round()))));
    out
}

const GREY: &str = "Gray";

fn png(file: &mut (impl Read + Seek)) -> Option<Facts> {
    let mut out = Facts::default();
    go(file, 8)?;
    // The pictures' own data comes after all that is of interest here.
    for _ in 0..200 {
        let (long, name) = (be32(file)?, array::<4>(file)?);
        match &name {
            b"IHDR" => {
                let head = take(file, 13)?;
                let name = match head.get(9)? { 0 => GREY, 2 => "RGB", 3 => t!("Colour table"), 4 => "Gray + Alpha", _ => "RGBA" };
                out.colours = Some((u32::from(head[8]), name));
                skip(file, long.checked_sub(13)? + 4)?;
            }
            b"pHYs" if long == 9 => {
                let body = take(file, 9)?;
                if body[8] == 1 {
                    out.dpi = Some(be(&body, 0, 4)? as f64 * 0.0254);
                }
                skip(file, 4)?;
            }
            b"iCCP" if long < LARGEST => {
                let body = take(file, long)?;
                let at = body.iter().position(|b| *b == 0)?;
                let mut profile = vec![];
                let _ = flate2::read::ZlibDecoder::new(body.get(at + 2..)?).take(LARGEST).read_to_end(&mut profile);
                out.profile = icc::name(&profile);
                skip(file, 4)?;
            }
            b"sRGB" => {
                out.profile = out.profile.or(Some("sRGB".into()));
                skip(file, long + 4)?;
            }
            b"IDAT" | b"IEND" => break,
            _ => skip(file, long + 4)?,
        }
    }
    Some(out)
}

/// No profile is larger.
const LARGEST: u64 = 8 << 20;

fn jpeg(file: &mut (impl Read + Seek)) -> Option<Facts> {
    let (mut out, mut profile, mut jfif) = (Facts::default(), vec![], None);
    // All notes are at the start, before the first of the picture's data.
    let bytes = take_most(file, LARGEST);
    let (parts, _) = picture::segments(&bytes)?;
    for (marker, start, end) in parts {
        let Some(body) = bytes.get(start + 4..end) else { break };
        match marker {
            0xe0 if body.starts_with(b"JFIF\0") => {
                let by = match body.get(7) { Some(1) => 1.0, Some(2) => 2.54, _ => continue };
                jfif = be(body, 8, 2).map(|n| n as f64 * by);
            }
            0xe1 if body.starts_with(b"Exif\0\0") => out.dpi = exif::Reader::new().read_raw(body[6..].to_vec()).ok().and_then(|e| dpi(&e)),
            0xe2 if body.starts_with(b"ICC_PROFILE\0") && body.len() > 14 => profile.push((body[12], &body[14..])),
            0xc0..=0xcf if !matches!(marker, 0xc4 | 0xc8 | 0xcc) => {
                let name = match body.get(5)? { 1 => GREY, 4 => "CMYK", _ => "RGB" };
                out.colours = Some((u32::from(*body.first()?), name));
            }
            _ => {}
        }
    }
    profile.sort_by_key(|p| p.0);
    out.profile = icc::name(&profile.into_iter().flat_map(|p| p.1).copied().collect::<Vec<_>>());
    out.dpi = out.dpi.or(jfif);
    Some(out)
}

fn take_most(file: &mut impl Read, most: u64) -> Vec<u8> {
    let mut bytes = vec![];
    let _ = file.take(most).read_to_end(&mut bytes);
    bytes
}

fn dpi(all: &exif::Exif) -> Option<f64> {
    let Value::Rational(v) = &all.get_field(Tag::XResolution, In::PRIMARY)?.value else { return None };
    let by = match all.get_field(Tag::ResolutionUnit, In::PRIMARY).and_then(|u| u.value.get_uint(0)) { Some(3) => 2.54, Some(1) => return None, _ => 1.0 };
    v.first().filter(|r| r.denom > 0).map(|r| r.to_f64() * by)
}

fn tiff(file: &mut (impl std::io::BufRead + Seek)) -> Option<Facts> {
    let mut reader = exif::Reader::new();
    reader.continue_on_error(true);
    // The reader takes all of a TIFF into memory: enough for the lists of any that does not put them at its end.
    let bytes = take_most(file, 256 << 20);
    let all = reader.read_from_container(&mut Cursor::new(bytes)).or_else(|e| e.distill_partial_result(|_| {})).ok()?;
    let number = |tag| all.get_field(tag, In::PRIMARY).and_then(|f| f.value.get_uint(0));
    let name = match number(Tag::PhotometricInterpretation) { Some(0 | 1) => GREY, Some(3) => t!("Colour table"), Some(5) => "CMYK", Some(8) => "Lab", _ => "RGB" };
    let profile = all.get_field(Tag(Context::Tiff, 34675), In::PRIMARY).and_then(|f| match &f.value { Value::Undefined(v, _) => icc::name(v), _ => None });
    Some(Facts { colours: number(Tag::BitsPerSample).map(|b| (b, name)), profile, dpi: dpi(&all) })
}

fn webp(file: &mut (impl Read + Seek)) -> Option<Facts> {
    let mut out = Facts { colours: Some((8, "RGB")), ..Facts::default() };
    go(file, 12)?;
    for _ in 0..50 {
        let Some(head) = array::<8>(file) else { break };
        let long = le(&head, 4, 4)?;
        if &head[..4] == b"ICCP" && long < LARGEST {
            out.profile = icc::name(&take(file, long)?);
            break;
        }
        skip(file, long.next_multiple_of(2))?;
    }
    Some(out)
}

fn psd(file: &mut (impl Read + Seek)) -> Option<Facts> {
    let head = take(file, 26)?;
    let name = match be(&head, 24, 2)? { 0 => "Bitmap", 1 | 8 => GREY, 2 => t!("Colour table"), 4 => "CMYK", 9 => "Lab", _ => "RGB" };
    let mut out = Facts { colours: Some((be(&head, 22, 2)? as u32, name)), ..Facts::default() };
    let table = be32(file)?;
    skip(file, table)?;
    let mut left = be32(file)?;
    while left > 12 && array::<4>(file)? == *b"8BIM" {
        let id = be16(file)?;
        let name = u64::from(array::<1>(file)?[0]) | 1;
        skip(file, name)?;
        let long = be32(file)?;
        left = left.saturating_sub(11 + name + long.next_multiple_of(2));
        match id {
            0x3ed => {
                let body = take(file, long)?;
                out.dpi = Some(be(&body, 0, 4)? as f64 / 65536.0);
                skip(file, long % 2)?;
            }
            0x40f if long < LARGEST => {
                out.profile = icc::name(&take(file, long)?);
                skip(file, long % 2)?;
            }
            _ => skip(file, long.next_multiple_of(2))?,
        }
    }
    Some(out)
}
