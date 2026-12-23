//! Old fonts that keep pictures where letters belong. Bullets come from them more often than not.

/// The real character behind one of Symbol, Wingdings or Webdings.
fn real(font: &str, c: char) -> Option<char> {
    let code = match c as u32 {
        n @ 0xF020..=0xF0FF => n - 0xF000,
        n @ 0x20..=0xFF => n,
        _ => return None,
    } as u8;
    let font = font.to_lowercase();
    if font.contains("symbol") && !font.contains("segoe") {
        const GREEK: &str = "ΑΒΧΔΕΦΓΗΙϑΚΛΜΝΟΠΘΡΣΤΥςΩΞΨΖ[∴]⊥_‾αβχδεφγηιϕκλμνοπθρστυϖωξψζ{|}∼";
        const HIGH: &str = "€ϒ′≤⁄∞ƒ♣♦♥♠↔←↑→↓°±″≥×∝∂•÷≠≡≈…⏐⎯↵ℵℑℜ℘⊗⊕∅∩∪⊃⊇⊄⊂⊆∈∉∠∇®©™∏√⋅¬∧∨⇔⇐⇑⇒⇓◊〈®©™∑⎛⎜⎝⎡⎢⎣⎧⎨⎩⎪ 〉∫⌠⎮⌡⎞⎟⎠⎤⎥⎦⎫⎬⎭";
        return match code {
            b'"' => Some('∀'),
            b'$' => Some('∃'),
            b'\'' => Some('∋'),
            b'*' => Some('∗'),
            b'-' => Some('−'),
            b'@' => Some('≅'),
            0x41..=0x7E => GREEK.chars().nth(code as usize - 0x41),
            0xA0..=0xFE => HIGH.chars().nth(code as usize - 0xA0),
            0x20..=0x3F => Some(code as char),
            _ => None,
        };
    }
    if font.contains("wingdings 2") {
        return Some(match code { b'P' | b'R' => '✓', b'O' | b'Q' | b'S' => '✗', b'\xA3' => '☐', _ => '•' });
    }
    if font.contains("wingdings 3") {
        return Some(match code { b'}' | 0x84 => '▶', b'|' => '◀', b'p' => '▲', b'q' => '▼', _ => '▸' });
    }
    if font.contains("wingdings") {
        return Some(match code {
            b'!' => '✏', b'"' => '✂', b'(' => '☎', b')' => '✆', b'*' => '✉', b'J' => '☺', b'K' => '😐', b'L' => '☹', b'N' => '☠', b'R' => '☼', b'T' => '❄',
            b'l' => '●', b'm' => '❍', b'n' => '■', b'o' => '□', b'p' => '❐', b'q' => '❑', b'r' => '❒', b's' => '⬧', b't' => '⧫', b'u' => '◆', b'v' => '❖', b'w' => '⬥', b'x' => '⌧', b'y' => '⍓',
            0x80 => '⓪', 0x81..=0x8A => char::from_u32(0x2460 + code as u32 - 0x81)?, 0x8C..=0x95 => char::from_u32(0x2776 + code as u32 - 0x8C)?,
            0x9F => '•', 0xA0 => '▪', 0xA1 => '○', 0xA2 => '◯', 0xA4 => '◉', 0xA7 => '▪', 0xA8 => '◻', 0xAA => '✦', 0xAB => '★', 0xD8 => '➢', 0xE0 | 0xE8 => '➔', 0xDF => '←', 0xE1 => '↑', 0xE2 => '↓', 0xF0 => '⇨',
            0xFB => '✗', 0xFC => '✓', 0xFD => '☒', 0xFE => '☑',
            _ => '•',
        });
    }
    if font.contains("webdings") {
        return Some(match code { b'a' => '✓', b'r' => '✗', b'4' => '▶', b'3' => '◀', b'5' => '▲', b'6' => '▼', b'c' => '□', b'g' => '■', b'n' => '●', b'=' => '■', _ => '•' });
    }
    // Some programs keep the place and lose the font.
    (0xF020..=0xF0FF).contains(&(c as u32)).then_some(match code { 0xB7 => '•', 0xA7 => '▪', 0xD8 => '➢', 0xFC => '✓', 0x76 => '❖', 0x71 => '❑', 0x6E => '■', 0x6C => '●', 0xA8 => '◻', 0xE0 => '➔', _ => '•' })
}

/// The text with real characters, and whether any were changed, so that another font must draw them.
pub fn mend(font: &str, text: &str) -> Option<String> {
    let odd = font.to_lowercase();
    if !["symbol", "dings"].iter().any(|f| odd.contains(f)) && !text.chars().any(|c| (0xF020..=0xF0FF).contains(&(c as u32))) {
        return None;
    }
    Some(text.chars().map(|c| if c.is_whitespace() { c } else { real(font, c).unwrap_or(c) }).collect())
}

#[cfg(test)]
mod tests {
    #[test]
    fn bullets() {
        assert_eq!(super::mend("Symbol", "\u{f0b7} a").unwrap(), "• α");
        assert_eq!(super::mend("Wingdings", "\u{f0fc}").unwrap(), "✓");
        assert_eq!(super::mend("Arial", "abc"), None);
        assert_eq!(super::mend("Arial", "\u{f0a7}").unwrap(), "▪");
        for font in ["Symbol", "Wingdings", "Wingdings 2", "Wingdings 3", "Webdings"] {
            super::mend(font, &('\u{0}'..'\u{200}').chain('\u{f000}'..'\u{f100}').collect::<String>());
        }
    }
}
