//! What a camera wrote into a picture, as lines for a person to read.

use crate::t;
use exif::{In, Tag, Value};
use std::io::BufReader;
use std::path::Path;

/// Name and value, in the order they matter.
pub fn details(path: &Path) -> Vec<(&'static str, String)> {
    let Ok(file) = std::fs::File::open(path) else { return vec![] };
    // Large notes from a camera are cut short rather than refused.
    let mut reader = exif::Reader::new();
    reader.continue_on_error(true);
    let read = reader.read_from_container(&mut BufReader::new(file)).or_else(|e| e.distill_partial_result(|_| {}));
    let Ok(all) = read else { return vec![] };
    let text = |tag| {
        let field = all.get_field(tag, In::PRIMARY)?;
        let text = match &field.value {
            Value::Ascii(parts) => parts.iter().map(|p| String::from_utf8_lossy(p)).collect::<Vec<_>>().join(" "),
            _ => field.display_value().to_string(),
        };
        let text: String = text.trim_matches(['\0', ' ']).chars().filter(|c| !c.is_control()).take(120).collect();
        (!text.is_empty()).then_some(text)
    };
    let number = |tag| match &all.get_field(tag, In::PRIMARY)?.value {
        Value::Rational(v) => v.first().filter(|r| r.denom != 0).map(|r| r.to_f64()),
        Value::SRational(v) => v.first().filter(|r| r.denom != 0).map(|r| r.to_f64()),
        v => v.get_uint(0).map(f64::from),
    };
    let mut out = vec![];
    let mut add = |name, value: Option<String>| out.extend(value.map(|v| (name, v)));
    add(t!("Taken"), text(Tag::DateTimeOriginal).or_else(|| text(Tag::DateTime)).map(|t| day(&t)));
    let (make, model) = (text(Tag::Make), text(Tag::Model));
    add(t!("Camera"), match (make, model) {
        // Most models already begin with the name of the maker.
        (Some(make), Some(model)) if !model.to_lowercase().starts_with(&make.split(' ').next().unwrap_or_default().to_lowercase()) => Some(format!("{make} {model}")),
        (make, model) => model.or(make),
    });
    add(t!("Lens"), text(Tag::LensModel));
    add(t!("Exposure"), number(Tag::ExposureTime).filter(|t| *t > 0.0).map(|t| if t < 0.3 { format!("1/{:.0} s", 1.0 / t) } else { format!("{} s", short(t)) }));
    add(t!("Aperture"), number(Tag::FNumber).filter(|f| *f > 0.0).map(|f| format!("f/{}", short(f))));
    add("ISO", number(Tag::PhotographicSensitivity).map(short));
    add(t!("Focal length"), number(Tag::FocalLength).filter(|f| *f > 0.0).map(|f| format!("{} mm", short(f))));
    add(t!("Artist"), text(Tag::Artist));
    add(t!("Copyright"), text(Tag::Copyright));
    let place = |tag, sign, minus: &str| {
        let Value::Rational(v) = &all.get_field(tag, In::PRIMARY)?.value else { return None };
        let [d, m, s] = v.get(..3)?.iter().map(|r| if r.denom == 0 { 0.0 } else { r.to_f64() }).collect::<Vec<_>>()[..] else { return None };
        let all = d + m / 60.0 + s / 3600.0;
        Some(if text(sign).is_some_and(|s| s.starts_with(minus)) { -all } else { all })
    };
    if let (Some(north), Some(east)) = (place(Tag::GPSLatitude, Tag::GPSLatitudeRef, "S"), place(Tag::GPSLongitude, Tag::GPSLongitudeRef, "W")) {
        add(t!("Place"), Some(format!("{north:.5}, {east:.5}")));
    }
    out
}

/// Which way is up, as cameras count it: 1 is as it lies in the file, above 4 width and height change places.
pub fn upright(path: &Path) -> u32 {
    let read = || exif::Reader::new().read_from_container(&mut BufReader::new(std::fs::File::open(path).ok()?)).ok()?.get_field(Tag::Orientation, In::PRIMARY)?.value.get_uint(0);
    read().filter(|v| (1..=8).contains(v)).unwrap_or(1)
}

fn short(n: f64) -> String {
    format!("{n:.1}").trim_end_matches('0').trim_end_matches('.').into()
}

/// "2024:05:06 07:08:09" as "2024-05-06 07:08".
fn day(text: &str) -> String {
    match text.split_once(' ') {
        Some((date, time)) if date.len() == 10 => format!("{} {}", date.replace(':', "-"), time.get(..5).unwrap_or(time)),
        _ => text.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_photo() {
        // A TIFF header, a list of four fields that ends in the place of a second list, and that list.
        let field = |tag: u16, kind: u16, count: u32, value: u32| [&tag.to_be_bytes()[..], &kind.to_be_bytes(), &count.to_be_bytes(), &value.to_be_bytes()].concat();
        let (second, data) = (8 + 2 + 4 * 12 + 4, 8 + 2 + 4 * 12 + 4 + 2 + 2 * 12 + 4);
        let file = [
            b"MM\0\x2A\0\0\0\x08\0\x04".to_vec(),
            field(0x10F, 2, 6, data),
            field(0x110, 2, 10, data + 6),
            field(0x132, 2, 20, data + 16),
            field(0x8769, 4, 1, second),
            b"\0\0\0\0\0\x02".to_vec(),
            field(0x829A, 5, 1, data + 36),
            field(0x829D, 5, 1, data + 44),
            b"\0\0\0\0Canon\0Canon R5\0\x002024:05:06 07:08:09\0".to_vec(),
            vec![0, 0, 0, 1, 0, 0, 0, 125, 0, 0, 0, 28, 0, 0, 0, 10],
        ]
        .concat();
        let t = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(t.path(), &file).unwrap();
        let found = details(t.path());
        assert_eq!(found[..2], [("Taken", "2024-05-06 07:08".into()), ("Camera", "Canon R5".into())]);
        assert!(found.contains(&("Exposure", "1/125 s".into())) && found.contains(&("Aperture", "f/2.8".into())), "{found:?}");
        for i in 0..file.len() {
            let mut hurt = file.clone();
            hurt[i] = !hurt[i];
            std::fs::write(t.path(), &hurt).unwrap();
            details(t.path());
        }
    }
}
