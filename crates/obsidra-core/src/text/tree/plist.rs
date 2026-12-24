//! Property lists of the binary kind, written out as the XML they stand for.

use std::fmt::Write;

/// What is written; a file can name the same part again and again.
const MOST: usize = 64 << 20;
const DEEP: usize = 200;

pub fn is_binary(head: &[u8]) -> bool {
    head.starts_with(b"bplist0")
}

struct File<'a> {
    bytes: &'a [u8],
    /// Where the table of places begins, how wide its numbers are, and those that name a part.
    table: usize,
    wide: usize,
    names: usize,
    count: usize,
    out: String,
}

/// None: it is broken.
pub fn as_xml(bytes: &[u8]) -> Option<String> {
    let end = bytes.len().checked_sub(32)?;
    let tail = &bytes[end..];
    let number = |at: usize| number(tail.get(at..at + 8)?);
    let mut file = File { bytes: &bytes[..end], wide: tail[6].into(), names: tail[7].into(), count: number(8)?, table: number(24)?, out: String::new() };
    if !is_binary(bytes) || !(1..=8).contains(&file.wide) || !(1..=8).contains(&file.names) || file.count > bytes.len() {
        return None;
    }
    file.out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\">\n");
    file.part(number(16)?, 0)?;
    file.out.push_str("</plist>\n");
    Some(file.out)
}

/// The largest first.
fn number(bytes: &[u8]) -> Option<usize> {
    bytes.iter().try_fold(0usize, |n, b| n.checked_mul(256)?.checked_add(usize::from(*b)))
}

impl File<'_> {
    fn get(&self, at: usize, len: usize) -> Option<&[u8]> {
        self.bytes.get(at..at.checked_add(len)?)
    }

    fn line(&mut self, depth: usize, name: &str, text: &str) {
        let text = text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        let _ = writeln!(self.out, "{:depth$}<{name}>{text}</{name}>", "");
    }

    fn part(&mut self, id: usize, depth: usize) -> Option<()> {
        if id >= self.count || depth > DEEP || self.out.len() > MOST {
            return None;
        }
        let mut at = number(self.get(self.table.checked_add(id.checked_mul(self.wide)?)?, self.wide)?)?;
        let mark = *self.bytes.get(at)?;
        at += 1;
        let mut len = usize::from(mark & 15);
        if matches!(mark >> 4, 4..=6 | 10..=13) && len == 15 {
            // A longer length is a number of its own.
            let wide = 1 << (*self.bytes.get(at)? & 3);
            len = number(self.get(at + 1, wide)?)?;
            at += 1 + wide;
        }
        match mark >> 4 {
            0 => {
                let word = match mark { 8 => "false", 9 => "true", _ => "null" };
                let _ = writeln!(self.out, "{:depth$}<{word}/>", "");
            }
            1 => {
                let raw = self.get(at, 1 << (mark & 7).min(4))?;
                let mut wide = [if raw.len() >= 8 && raw[0] > 127 { 255 } else { 0 }; 16];
                wide[16 - raw.len()..].copy_from_slice(raw);
                self.line(depth, "integer", &i128::from_be_bytes(wide).to_string());
            }
            2 | 3 => {
                let value = if mark & 15 == 2 { f64::from(f32::from_be_bytes(self.get(at, 4)?.try_into().ok()?)) } else { f64::from_be_bytes(self.get(at, 8)?.try_into().ok()?) };
                if mark >> 4 == 2 {
                    self.line(depth, "real", &value.to_string());
                } else {
                    // Seconds since 2001.
                    let s = value.clamp(-1e11, 1e11) as i64 + 978_307_200;
                    let (year, month, day) = crate::kinds::date(s.div_euclid(86400));
                    let s = s.rem_euclid(86400);
                    self.line(depth, "date", &format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", s / 3600, s / 60 % 60, s % 60));
                }
            }
            4 => {
                let text = crate::kinds::to_base64(self.get(at, len)?);
                self.line(depth, "data", &text);
            }
            5 => {
                let text = String::from_utf8_lossy(self.get(at, len)?).into_owned();
                self.line(depth, "string", &text);
            }
            6 => {
                let units: Vec<u16> = self.get(at, len.checked_mul(2)?)?.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
                self.line(depth, "string", &String::from_utf16_lossy(&units));
            }
            8 => {
                let id = number(self.get(at, usize::from(mark & 15) + 1)?)?;
                self.line(depth, "integer", &id.to_string());
            }
            kind @ (10..=13) => {
                let dict = kind == 13;
                self.get(at, len.checked_mul(self.names)?.checked_mul(if dict { 2 } else { 1 })?)?;
                // Read one by one: a part can lie in itself, and a list of all of them would be held at every depth.
                let (bytes, names) = (self.bytes, self.names);
                let id = |i: usize| number(&bytes[at + i * names..][..names]);
                let name = if dict { "dict" } else { "array" };
                let _ = writeln!(self.out, "{:depth$}<{name}>", "");
                for i in 0..len {
                    if dict {
                        let from = self.out.len();
                        self.part(id(i)?, depth + 1)?;
                        // Names are texts, written as such.
                        let key = self.out.split_off(from).replacen("<string>", "<key>", 1).replacen("</string>", "</key>", 1);
                        self.out.push_str(&key);
                    }
                    self.part(id(if dict { len + i } else { i })?, depth + 1)?;
                }
                let _ = writeln!(self.out, "{:depth$}</{name}>", "");
            }
            _ => return None,
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_that_lies_in_itself() {
        // One array of 200,000 parts, each of which is that array again.
        let many = 200_000u32;
        let mut bytes = b"bplist00\xaf\x12".to_vec();
        bytes.extend(many.to_be_bytes());
        bytes.resize(bytes.len() + many as usize, 0);
        let table = bytes.len() as u64;
        bytes.push(8);
        bytes.extend([0, 0, 0, 0, 0, 0, 1, 1]);
        for n in [1, 0, table] {
            bytes.extend(n.to_be_bytes());
        }
        assert_eq!(as_xml(&bytes), None);
    }

    #[test]
    fn what_python_writes() {
        // plistlib.dumps({"A": [1, -2, 1.5, True, b"hi"], "é<": {"d": datetime(2023, 11, 14, 22, 13, 20)}}, fmt=FMT_BINARY)
        let hex = include_str!("plist.hex");
        let bytes: Vec<u8> = hex.trim().as_bytes().chunks(2).map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap(), 16).unwrap()).collect();
        let xml = as_xml(&bytes).unwrap();
        let plain: String = xml.lines().skip(2).map(str::trim).collect();
        assert_eq!(plain, "<dict><key>A</key><array><integer>1</integer><integer>-2</integer><real>1.5</real><true/><data>aGk=</data></array><key>é&lt;</key><dict><key>d</key><date>2023-11-14T22:13:20Z</date></dict></dict></plist>");
        for at in 0..bytes.len() {
            as_xml(&bytes[..at]);
            for new in [0, 0x5f, 0xd1, 0xff] {
                let mut bad = bytes.clone();
                bad[at] = new;
                as_xml(&bad);
            }
        }
    }
}
