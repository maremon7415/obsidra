//! A picture as a PDF of one page. A JPEG goes in as it is, without what the camera wrote about it; all others are packed without loss.

use crate::retouch::{self, Look, Pixels};
use crate::{Cancel, picture, t};
use anyhow::{Result, ensure};
use flate2::{Compression, write::ZlibEncoder};
use std::io::Write;
use std::path::Path;

const A4: (f64, f64) = (595.28, 841.89);
/// Points for a pixel, at most: small pictures are not blown up.
const NATURAL: f64 = 0.75;
/// A JPEG larger than this is no photo.
const MOST: u64 = 512 << 20;

struct Sheet {
    /// As it is stored.
    size: (usize, usize),
    /// Which way up, as cameras count it.
    lies: u16,
    colours: &'static str,
    /// What else is said about it.
    more: String,
    data: Vec<u8>,
    profile: Option<Vec<u8>>,
    /// Where it can be seen through, packed.
    holes: Option<Vec<u8>>,
}

/// Rows with the difference to the pixel before, which pack better.
fn pack(rows: impl Iterator<Item = Vec<u8>>, deep: usize) -> Result<Vec<u8>> {
    let mut z = ZlibEncoder::new(vec![], Compression::new(6));
    for row in rows {
        z.write_all(&[1])?;
        z.write_all(&row.iter().enumerate().map(|(i, b)| b.wrapping_sub(if i < deep { 0 } else { row[i - deep] })).collect::<Vec<_>>())?;
    }
    Ok(z.finish()?)
}

fn photo(bytes: &[u8]) -> Option<Sheet> {
    let (segments, start) = picture::segments(bytes).filter(|_| bytes.starts_with(&[0xFF, 0xD8]))?;
    let frame = segments.iter().find(|(m, ..)| matches!(m, 0xC0..=0xC2))?;
    let f = &bytes[frame.1 + 4..frame.2];
    let (&[deep, h1, h2, w1, w2, parts], true) = (f.first_chunk::<6>()?, segments.iter().all(|(m, ..)| !matches!(m, 0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF))) else { return None };
    let size = (usize::from(u16::from_be_bytes([w1, w2])), usize::from(u16::from_be_bytes([h1, h2])));
    let colours = match parts {
        1 => "/DeviceGray",
        3 => "/DeviceRGB",
        4 => "/DeviceCMYK",
        _ => return None,
    };
    if deep != 8 || size.0 == 0 || size.1 == 0 {
        return None;
    }
    let adobe = segments.iter().any(|(m, s, e)| *m == 0xEE && bytes[s + 4..*e].starts_with(b"Adobe"));
    let mut data = vec![0xFF, 0xD8];
    segments.iter().filter(|(m, s, e)| !matches!(m, 0xE1..=0xED | 0xEF | 0xFE) && (*m != 0xE0 || bytes[s + 4..*e].starts_with(b"JFIF"))).for_each(|(_, s, e)| data.extend(&bytes[*s..*e]));
    let end = bytes[start..].windows(2).position(|w| w == [0xFF, 0xD9]).map_or(bytes.len(), |n| start + n + 2);
    data.extend(&bytes[start..end]);
    let mut profile: Vec<(u8, &[u8])> = segments.iter().filter(|(m, ..)| *m == 0xE2).filter_map(|(_, s, e)| bytes[s + 4..*e].strip_prefix(b"ICC_PROFILE\0")).filter_map(|p| Some((*p.first()?, p.get(2..)?))).collect();
    profile.sort_by_key(|p| p.0);
    let profile: Vec<u8> = profile.into_iter().flat_map(|p| p.1).copied().collect();
    // A profile for other colours than these would make it unreadable.
    let fits = profile.get(16..20) == Some(match parts { 1 => b"GRAY", 3 => b"RGB ", _ => b"CMYK" });
    let more = format!("/Filter/DCTDecode{}", if parts == 4 && adobe { "/Decode[1 0 1 0 1 0 1 0]" } else { "" });
    Some(Sheet { size, lies: picture::lies(bytes), colours, more, data, profile: fits.then_some(profile), holes: None })
}

fn drawn(file: &Path, other: fn(&Path) -> Result<Pixels>, cancel: &Cancel) -> Result<Sheet> {
    let source = retouch::read(file, other)?;
    let (w, h, rgba) = retouch::whole(&source, &Look::default(), None);
    drop(source);
    ensure!(!cancel.is_cancelled(), t!("Stopped."));
    let rows = || rgba.chunks_exact(w * 4);
    let open = rgba.as_chunks::<4>().0.iter().any(|p| p[3] != 255);
    let holes = open.then(|| pack(rows().map(|r| r.as_chunks::<4>().0.iter().map(|p| p[3]).collect()), 1)).transpose()?;
    let data = pack(rows().map(|r| r.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect()), 3)?;
    Ok(Sheet { size: (w, h), lies: 1, colours: "/DeviceRGB", more: format!("/Filter/FlateDecode/DecodeParms<</Predictor 15/Colors 3/Columns {w}>>"), data, profile: None, holes })
}

/// Writes the page. `other` reads what is neither JPEG nor PNG.
pub fn of_picture(file: &Path, to: &Path, other: fn(&Path) -> Result<Pixels>, cancel: &Cancel) -> Result<()> {
    let whole = std::fs::metadata(file)?.len();
    let bytes = if whole <= MOST { std::fs::read(file)? } else { vec![] };
    let sheet = match photo(&bytes) {
        Some(sheet) => sheet,
        None => drawn(file, other, cancel)?,
    };
    let (w, h) = sheet.size;
    let (wide, high) = if sheet.lies > 4 { (h as f64, w as f64) } else { (w as f64, h as f64) };
    let by = (A4.0 / wide.min(high)).min(A4.1 / wide.max(high)).min(NATURAL);
    let (wide, high) = ((wide * by).max(1.0), (high * by).max(1.0));
    let place = match sheet.lies {
        2 => [-wide, 0.0, 0.0, high, wide, 0.0],
        3 => [-wide, 0.0, 0.0, -high, wide, high],
        4 => [wide, 0.0, 0.0, -high, 0.0, high],
        5 => [0.0, -high, -wide, 0.0, wide, high],
        6 => [0.0, -high, wide, 0.0, 0.0, high],
        7 => [0.0, high, wide, 0.0, 0.0, 0.0],
        8 => [0.0, high, -wide, 0.0, wide, 0.0],
        _ => [wide, 0.0, 0.0, high, 0.0, 0.0],
    };
    let draw = format!("q {} cm /P Do Q", place.map(|n| format!("{n:.3}")).join(" "));
    let size = format!("/Type/XObject/Subtype/Image/Width {w}/Height {h}/BitsPerComponent 8");
    let colours = if sheet.profile.is_some() { "[/ICCBased 6 0 R]" } else { sheet.colours };
    let mask = if sheet.holes.is_some() { "/SMask 7 0 R" } else { "" };
    let count = match sheet.colours { "/DeviceGray" => 1, "/DeviceRGB" => 3, _ => 4 };
    let things: [(String, Option<&[u8]>); 7] = [
        ("/Type/Catalog/Pages 2 0 R".into(), None),
        ("/Type/Pages/Kids[3 0 R]/Count 1".into(), None),
        (format!("/Type/Page/Parent 2 0 R/MediaBox[0 0 {wide:.3} {high:.3}]/Contents 4 0 R/Resources<</XObject<</P 5 0 R>>>>"), None),
        (String::new(), Some(draw.as_bytes())),
        (format!("{size}/ColorSpace{}{colours}{mask}{}", if colours.starts_with('[') { "" } else { " " }, sheet.more), Some(&sheet.data)),
        (format!("/N {count}/Alternate{}", sheet.colours), Some(sheet.profile.as_deref().unwrap_or_default())),
        (format!("{size}/ColorSpace/DeviceGray/Filter/FlateDecode/DecodeParms<</Predictor 15/Colors 1/Columns {w}>>"), Some(sheet.holes.as_deref().unwrap_or_default())),
    ];
    let mut out = std::io::BufWriter::new(std::fs::File::create(to)?);
    let mut at = out.write(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n")?;
    let mut table = String::from("xref\n0 8\n0000000000 65535 f \n");
    for (i, (about, data)) in things.iter().enumerate() {
        table += &format!("{at:010} 00000 n \n");
        let head = match data {
            Some(data) => format!("{} 0 obj\n<<{about}/Length {}>>\nstream\n", i + 1, data.len()),
            None => format!("{} 0 obj\n<<{about}>>\nendobj\n", i + 1),
        };
        out.write_all(head.as_bytes())?;
        at += head.len();
        if let Some(data) = data {
            out.write_all(data)?;
            out.write_all(b"\nendstream\nendobj\n")?;
            at += data.len() + 18;
        }
    }
    write!(out, "{table}trailer\n<</Size 8/Root 1 0 R>>\nstartxref\n{at}\n%%EOF\n")?;
    Ok(out.flush()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_photo_goes_in_as_it_is() {
        let t = tempfile::tempdir().unwrap();
        let (from, to) = (t.path().join("a.jpg"), t.path().join("a.pdf"));
        let mut made = vec![];
        jpeg_encoder::Encoder::new(&mut made, 90).encode(&[200; 40 * 20 * 3], 40, 20, jpeg_encoder::ColorType::Rgb).unwrap();
        // Something private in front, and something after its end.
        let mut bytes = made[..2].to_vec();
        bytes.extend(b"\xFF\xFE\0\x08secret");
        bytes.extend(&made[2..]);
        bytes.extend(b"trailing");
        std::fs::write(&from, bytes).unwrap();
        of_picture(&from, &to, |_| unreachable!(), &Cancel::default()).unwrap();
        let pdf = std::fs::read(&to).unwrap();
        let has = |what: &[u8]| pdf.windows(what.len()).any(|w| w == what);
        assert!(has(&made) && !has(b"secret") && !has(b"trailing"));
        assert!(has(b"/MediaBox[0 0 30.000 15.000]"));
        // Broken ones are refused, not written.
        std::fs::write(&from, b"\xFF\xD8\xFF\xC0\0\x04ab").unwrap();
        assert!(of_picture(&from, &to, |_| anyhow::bail!("no"), &Cancel::default()).is_err());
    }
}
