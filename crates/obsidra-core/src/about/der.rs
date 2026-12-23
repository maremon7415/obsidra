//! DER, the form that certificates and keys are written in: a tag, a length, and what is inside.

/// Deeper than any real certificate.
const DEEPEST: usize = 40;

#[derive(Clone, Copy, Debug)]
pub struct Part<'a> {
    pub tag: u8,
    pub inside: &'a [u8],
    /// With its tag and length.
    pub whole: &'a [u8],
}

/// Takes the first part off.
pub fn next<'a>(from: &mut &'a [u8]) -> Option<Part<'a>> {
    let all = *from;
    let (&tag, &first) = (all.first()?, all.get(1)?);
    // Tags of several bytes do not occur in what is read here.
    if tag & 31 == 31 {
        return None;
    }
    let (start, len) = if first < 128 {
        (2, first as usize)
    } else {
        let count = (first & 127) as usize;
        if count == 0 || count > 4 {
            return None;
        }
        (2 + count, all.get(2..2 + count)?.iter().fold(0usize, |n, b| n << 8 | *b as usize))
    };
    let end = start.checked_add(len)?;
    let part = Part { tag, inside: all.get(start..end)?, whole: &all[..end] };
    *from = &all[end..];
    Some(part)
}

impl<'a> Part<'a> {
    pub fn kids(&self) -> Vec<Part<'a>> {
        let mut rest = self.inside;
        std::iter::from_fn(|| next(&mut rest)).collect()
    }

    /// The part at the end of this way down.
    pub fn at(&self, way: &[usize]) -> Option<Part<'a>> {
        way.iter().take(DEEPEST).try_fold(*self, |p, i| p.kids().get(*i).copied())
    }

    /// "2.5.4.3"
    pub fn id(&self) -> String {
        if self.tag != 6 {
            return String::new();
        }
        let mut out: Vec<u64> = vec![];
        let mut n = 0u64;
        for b in self.inside.iter().take(64) {
            n = n << 7 | u64::from(b & 127);
            if b & 128 == 0 {
                if out.is_empty() {
                    out = vec![(n / 40).min(2), n - 40 * (n / 40).min(2)];
                } else {
                    out.push(n);
                }
                n = 0;
            }
        }
        out.iter().map(u64::to_string).collect::<Vec<_>>().join(".")
    }

    pub fn text(&self) -> String {
        let wide = |size: usize| self.inside.chunks_exact(size).map(|c| char::from_u32(c.iter().fold(0, |n, b| n << 8 | u32::from(*b))).unwrap_or('\u{fffd}')).collect();
        match self.tag {
            30 => char::decode_utf16(self.inside.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]]))).map(|c| c.unwrap_or('\u{fffd}')).collect(),
            28 => wide(4),
            _ => String::from_utf8_lossy(self.inside).into_owned(),
        }
    }

    /// Bytes of a number without the zero that keeps it positive.
    pub fn number(&self) -> &'a [u8] {
        let zeros = self.inside.iter().take_while(|b| **b == 0).count().min(self.inside.len().saturating_sub(1));
        &self.inside[zeros..]
    }

    pub fn bits(&self) -> usize {
        let n = self.number();
        n.first().map_or(0, |b| n.len() * 8 - b.leading_zeros() as usize)
    }

    /// Seconds since 1970 of "261231235959Z" or "20261231235959Z".
    pub fn time(&self) -> Option<i64> {
        let text = std::str::from_utf8(self.inside).ok().filter(|t| t.is_ascii())?;
        let (year, rest) = match self.tag {
            23 => {
                let y: i64 = text.get(..2)?.parse().ok()?;
                (if y < 50 { 2000 + y } else { 1900 + y }, text.get(2..)?)
            }
            24 => (text.get(..4)?.parse().ok()?, text.get(4..)?),
            _ => return None,
        };
        let two = |at: usize| rest.get(at..at + 2)?.parse::<i64>().ok();
        let (month, day) = (two(0)?.clamp(1, 12), two(2)?.clamp(1, 31));
        Some(crate::kinds::days(year, month, day) * 86_400 + two(4)? * 3600 + two(6)? * 60 + two(8).unwrap_or(0))
    }
}
