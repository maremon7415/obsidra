//! The words of a page: letters put into lines, found, and picked with the pointer. Every character has its box.

use super::Rect;

pub struct Letter {
    /// One letter, or several that share one shape.
    pub said: String,
    /// From a thousandth of the letter's own square to points on the page.
    pub place: [f64; 6],
    pub advance: f64,
}

/// Matches on one page that are still counted.
const MOST: usize = 5000;

/// The text in the order it was written, with a break where a line ends, and a box for each character.
pub fn lines(letters: Vec<Letter>) -> (String, Vec<Rect>) {
    let (mut text, mut boxes) = (String::new(), Vec::<Rect>::new());
    // Where the last letter ended, its direction and its size.
    let mut last: Option<([f64; 2], [f64; 2], f64)> = None;
    let mut recent: std::collections::VecDeque<(String, f64, f64)> = Default::default();
    for letter in letters {
        let [a, b, c, d, x, y] = letter.place;
        let (size, long) = (c.hypot(d) * 1000.0, a.hypot(b));
        if !(0.01..10_000.0).contains(&size) || long == 0.0 || letter.said.is_empty() {
            continue;
        }
        // Bold is often the same letter drawn twice.
        if recent.iter().any(|(said, rx, ry)| (rx - x).abs() < size * 0.1 && (ry - y).abs() < size * 0.1 && *said == letter.said) {
            continue;
        }
        if recent.len() == 160 {
            recent.pop_front();
        }
        recent.push_back((letter.said.clone(), x, y));
        let end = [x + a * letter.advance, y + b * letter.advance];
        if let Some((from, way, before)) = last {
            let (dx, dy) = (x - from[0], y - from[1]);
            let (along, across) = (dx * way[0] + dy * way[1], (dx * way[1] - dy * way[0]).abs());
            let big = size.max(before);
            let gap = match () {
                _ if across > big * 0.6 || along < -big * 1.2 => Some('\n'),
                _ if along > big * 3.0 => Some('\t'),
                _ if along > big * 0.17 => Some(' '),
                _ => None,
            };
            if let Some(gap) = gap.filter(|g| *g == '\n' || (!text.ends_with(char::is_whitespace) && !letter.said.starts_with(char::is_whitespace))) {
                let [bx, by, bw, bh] = boxes.last().copied().unwrap_or_default();
                text.push(gap);
                boxes.push(if gap == '\n' || along < 0.0 { [bx + bw, by, 0.0, bh] } else { [bx + bw, by, along as f32, bh] });
            }
        }
        let corner = |u: f64, v: f64| (a * u + c * v + x, b * u + d * v + y);
        let corners = [corner(0.0, -210.0), corner(letter.advance, -210.0), corner(0.0, 780.0), corner(letter.advance, 780.0)];
        let least = |f: fn(&(f64, f64)) -> f64| corners.iter().map(f).fold(f64::MAX, f64::min);
        let most = |f: fn(&(f64, f64)) -> f64| corners.iter().map(f).fold(f64::MIN, f64::max);
        let (x0, y0, x1, y1) = (least(|c| c.0), least(|c| c.1), most(|c| c.0), most(|c| c.1));
        let said: Vec<char> = letter.said.chars().flat_map(split).filter(|c| !c.is_control()).collect();
        let part = (x1 - x0) / said.len().max(1) as f64;
        for (i, c) in said.into_iter().enumerate() {
            text.push(c);
            boxes.push([x0 + part * i as f64, y0, part, y1 - y0].map(|n| (n * 100.0).round() as f32 / 100.0));
        }
        last = Some((end, [a / long, b / long], size));
    }
    (text, boxes)
}

/// Letters that are one sign in print and several in what people type.
fn split(c: char) -> impl Iterator<Item = char> {
    let many = match c {
        '\u{fb00}' => "ff",
        '\u{fb01}' => "fi",
        '\u{fb02}' => "fl",
        '\u{fb03}' => "ffi",
        '\u{fb04}' => "ffl",
        _ => "",
    };
    many.chars().chain(many.is_empty().then_some(c))
}

/// Lower case, one space for any gap, and words that were cut at the end of a line whole again. With the place of each letter.
fn plain(text: &str) -> (String, Vec<usize>) {
    let (mut out, mut from) = (String::new(), vec![]);
    let mut all = text.chars().enumerate().peekable();
    while let Some((i, c)) = all.next() {
        if matches!(c, '-' | '\u{ad}' | '\u{2010}') && all.next_if(|(_, n)| *n == '\n').is_some() {
            continue;
        }
        if c.is_whitespace() {
            if !out.ends_with(' ') {
                out.push(' ');
                from.push(i);
            }
            continue;
        }
        for low in c.to_lowercase() {
            out.push(low);
            from.extend(std::iter::repeat_n(i, low.len_utf8()));
        }
    }
    (out, from)
}

/// The places of `words` in the text, as characters from and to.
pub fn find(text: &str, words: &str) -> Vec<(usize, usize)> {
    let (wanted, _) = plain(words.trim());
    if wanted.is_empty() {
        return vec![];
    }
    let (all, from) = plain(text);
    all.match_indices(&wanted).take(MOST).map(|(at, _)| (from[at], from[at + wanted.len() - 1] + 1)).collect()
}

/// One box for each line that `from..to` touches.
pub fn spans(boxes: &[Rect], from: usize, to: usize) -> Vec<Rect> {
    let mut out: Vec<Rect> = vec![];
    for b in boxes.get(from..to.min(boxes.len())).unwrap_or_default() {
        if b[2] <= 0.0 {
            continue;
        }
        if let Some(l) = out.last_mut() {
            let shared = (l[1] + l[3]).min(b[1] + b[3]) - l[1].max(b[1]);
            if shared > b[3].min(l[3]) * 0.5 && b[0] >= l[0] - 1.0 && b[0] <= l[0] + l[2] + b[3] {
                let (right, low) = ((l[0] + l[2]).max(b[0] + b[2]), (l[1] + l[3]).max(b[1] + b[3]));
                *l = [l[0], l[1].min(b[1]), right - l[0], low - l[1].min(b[1])];
                continue;
            }
        }
        out.push(*b);
    }
    out
}

/// The gap between characters that is nearest to a point, and whether the point is on a letter.
pub fn nearest(boxes: &[Rect], x: f32, y: f32) -> (usize, bool) {
    let away = |b: &Rect| {
        let dx = (b[0] - x).max(x - b[0] - b[2]).max(0.0);
        let dy = (b[1] - y).max(y - b[1] - b[3]).max(0.0);
        // The line next to the pointer counts before a letter above it.
        dx + dy * 4.0
    };
    let best = boxes.iter().enumerate().filter(|(_, b)| b[2] > 0.0).map(|(i, b)| (i, away(b))).min_by(|a, b| a.1.total_cmp(&b.1));
    best.map_or((0, false), |(i, d)| (i + usize::from(x > boxes[i][0] + boxes[i][2] / 2.0), d < 8.0))
}

/// The word, or with `line` the line, around a character.
pub fn around(text: &str, at: usize, line: bool) -> (usize, usize) {
    let all: Vec<char> = text.chars().collect();
    let at = at.min(all.len().saturating_sub(1));
    let inside = |c: &char| if line { *c != '\n' } else { c.is_alphanumeric() || matches!(c, '_' | '\'' | '\u{2019}') };
    if !all.get(at).is_some_and(inside) {
        return (at, (at + 1).min(all.len()));
    }
    let from = all[..at].iter().rposition(|c| !inside(c)).map_or(0, |i| i + 1);
    (from, all[at..].iter().position(|c| !inside(c)).map_or(all.len(), |i| at + i))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(words: &str, x: f64, y: f64) -> Vec<Letter> {
        words.chars().enumerate().map(|(i, c)| Letter { said: c.into(), place: [0.01, 0.0, 0.0, -0.01, x + i as f64 * 5.0, y], advance: 500.0 }).collect()
    }

    #[test]
    fn letters_become_lines() {
        let mut all = line("Tea", 10.0, 20.0);
        all.extend(line("Tea", 10.3, 20.0));
        all.extend(line("for", 30.0, 20.0));
        all.extend(line("\u{fb01}ve-", 10.0, 34.0));
        all.extend(line("teen", 10.0, 48.0));
        let (text, boxes) = lines(all);
        assert_eq!(text, "Tea for\nfive-\nteen");
        assert_eq!(boxes.len(), text.chars().count());
        assert_eq!(find(&text, "FIVETEEN"), [(8, 18)]);
        assert_eq!(find(&text, " for five"), [(4, 12)]);
        assert_eq!(spans(&boxes, 0, 12).len(), 2);
        assert_eq!(around(&text, 5, false), (4, 7));
        assert_eq!(around(&text, 5, true), (0, 7));
        assert_eq!(nearest(&boxes, 11.0, 18.0), (0, true));
        assert_eq!(nearest(&boxes, 400.0, 18.0), (7, false));
        assert!(find("", "x").is_empty() && find("x", "  ").is_empty() && lines(vec![]).0.is_empty());
        assert_eq!(find("İstanbul", "istanbul").len(), 0, "a dot of its own is a letter of its own");
    }
}
