//! Where every page lies in a long scroll, whatever draws it.

const GAP: f64 = 14.0;
pub const EDGE: f64 = 18.0;
/// Pixels to a point at 100 %.
pub const FULL: f64 = 96.0 / 72.0;
/// The smallest and largest size, in pixels to a point.
pub const RANGE: (f64, f64) = (0.05, 40.0);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fit {
    /// The width, but no more than comfortable.
    Auto,
    Width,
    Page,
    /// So many pixels to a point.
    Is(f64),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Look {
    /// Two pages side by side.
    pub two: bool,
    /// The first page stands alone, as the front of a book does.
    pub cover: bool,
    /// Right to left.
    pub backwards: bool,
    /// Each row has the screen to itself.
    pub stage: bool,
    /// Room for a line under each page.
    pub caption: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Clone, Copy, Debug)]
struct Row {
    first: usize,
    count: usize,
    top: f64,
    height: f64,
}

#[derive(Default)]
pub struct Layout {
    pub spots: Vec<Spot>,
    rows: Vec<Row>,
    pub width: f64,
    pub height: f64,
    /// Pixels to a point.
    pub scale: f64,
}

impl Layout {
    /// `sizes` in points, the window in pixels.
    pub fn new(sizes: &[[f32; 2]], look: Look, fit: Fit, (width, height): (f64, f64)) -> Self {
        // A page as wide as two is a pair already.
        let mut widths: Vec<f32> = sizes.iter().map(|s| s[0]).collect();
        widths.sort_by(f32::total_cmp);
        let usual = widths.get(widths.len() / 2).copied().unwrap_or(1.0);
        let double = |n: usize| sizes.get(n).is_some_and(|s| s[0] > usual * 1.5);
        let mut pairs = vec![];
        let mut at = 0;
        while at < sizes.len() {
            let single = !look.two || (look.cover && at == 0) || double(at) || double(at + 1);
            let count = if single { 1 } else { 2.min(sizes.len() - at) };
            pairs.push((at, count));
            at += count;
        }
        let edge = if look.stage { 0.0 } else { EDGE };
        let gap = if look.stage { 0.0 } else { GAP };
        // The empty place beside a single page counts, so that the size stays when there are two.
        let wide = |&(first, count): &(usize, usize)| {
            let sum: f64 = sizes[first..first + count].iter().map(|s| s[0] as f64).sum();
            if look.two && count == 1 && !double(first) { sum * 2.0 } else { sum }
        };
        let widest = pairs.iter().map(wide).fold(1.0, f64::max);
        let highest = sizes.iter().map(|s| s[1] as f64).fold(1.0, f64::max);
        let across = (width - edge * 2.0 - if look.two { gap } else { 0.0 }).max(20.0) / widest;
        let down = (height - edge * 2.0 - look.caption).max(20.0) / highest;
        let scale = match fit {
            Fit::Auto => across.min(FULL * 1.25),
            Fit::Width => across,
            Fit::Page => across.min(down),
            Fit::Is(scale) => scale,
        }
        .clamp(RANGE.0, RANGE.1);
        let whole = widest * scale + edge * 2.0 + if look.two { gap } else { 0.0 };
        // What fits exactly may come out a hair too wide, and would then be scrolled.
        let whole = if whole < width + 0.5 { width } else { whole };
        let mut layout = Layout { spots: vec![Spot { x: 0.0, y: 0.0, w: 0.0, h: 0.0 }; sizes.len()], rows: vec![], width: whole, height: 0.0, scale };
        let mut top = edge;
        for (first, count) in pairs {
            let row = &sizes[first..first + count];
            let high = row.iter().map(|s| s[1] as f64 * scale).fold(0.0, f64::max);
            let tall = if look.stage { high.max(height) } else { high };
            let w: f64 = row.iter().map(|s| s[0] as f64 * scale).sum::<f64>() + if count == 2 { gap } else { 0.0 };
            let mut x = (whole - w) / 2.0;
            let order: Vec<usize> = if look.backwards { (first..first + count).rev().collect() } else { (first..first + count).collect() };
            // The front and the back of a book lie on their own side of the fold.
            if look.two && count == 1 && !double(first) {
                let right = (first == 0 && look.cover) != look.backwards;
                x = if right { (whole + gap) / 2.0 } else { (whole - gap) / 2.0 - w };
            }
            for n in order {
                let (w, h) = (sizes[n][0] as f64 * scale, sizes[n][1] as f64 * scale);
                layout.spots[n] = Spot { x, y: top + (tall - h) / 2.0, w, h };
                x += w + gap;
            }
            layout.rows.push(Row { first, count, top, height: tall + look.caption });
            top += tall + look.caption + gap;
        }
        layout.height = top - gap + edge;
        layout
    }

    /// The pages between two heights.
    pub fn between(&self, from: f64, to: f64) -> std::ops::Range<usize> {
        let first = self.rows.partition_point(|r| r.top + r.height <= from);
        let last = self.rows.partition_point(|r| r.top < to);
        match (self.rows.get(first), last.checked_sub(1).and_then(|l| self.rows.get(l))) {
            (Some(a), Some(b)) if b.first >= a.first => a.first..b.first + b.count,
            _ => 0..0,
        }
    }

    fn row(&self, page: usize) -> usize {
        self.rows.partition_point(|r| r.first + r.count <= page).min(self.rows.len().saturating_sub(1))
    }

    /// The page to read at a height: the first of its row.
    pub fn at(&self, y: f64) -> usize {
        let row = self.rows.partition_point(|r| r.top + r.height < y).min(self.rows.len().saturating_sub(1));
        self.rows.get(row).map_or(0, |r| r.first)
    }

    /// The first page of the row so many further.
    pub fn step(&self, page: usize, by: isize) -> usize {
        let row = self.row(page).saturating_add_signed(by).min(self.rows.len().saturating_sub(1));
        self.rows.get(row).map_or(0, |r| r.first)
    }

    /// The top of the row a page is in, as scrolled to.
    pub fn top(&self, page: usize) -> f64 {
        self.rows.get(self.row(page)).map_or(0.0, |r| r.top)
    }

    /// The page under or nearest to a point.
    pub fn page_at(&self, x: f64, y: f64) -> Option<usize> {
        let away = |s: &Spot| (s.x - x).max(x - s.x - s.w).max(0.0) + (s.y - y).max(y - s.y - s.h).max(0.0);
        let row = self.rows.get(self.rows.partition_point(|r| r.top + r.height < y).min(self.rows.len().checked_sub(1)?))?;
        (row.first..row.first + row.count).min_by(|a, b| away(&self.spots[*a]).total_cmp(&away(&self.spots[*b])))
    }
}

/// Page numbers as people write them, "1-3, 7", counted from one; in order and once each. None when it makes no sense.
pub fn ranges(text: &str, count: usize) -> Option<Vec<usize>> {
    let mut out = std::collections::BTreeSet::new();
    for part in text.split([',', ';']).map(str::trim).filter(|p| !p.is_empty()) {
        let number = |n: &str, empty| if n.trim().is_empty() { Some(empty) } else { n.trim().parse::<usize>().ok() };
        let (from, to) = match part.split_once(['-', '\u{2013}']) {
            Some((a, b)) if !(a.trim().is_empty() && b.trim().is_empty()) => (number(a, 1)?, number(b, count)?),
            Some(_) => return None,
            None => (number(part, 0)?, number(part, 0)?),
        };
        if from < 1 || from > to || to > count {
            return None;
        }
        out.extend(from - 1..to);
    }
    (!out.is_empty()).then(|| out.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const A4: [f32; 2] = [600.0, 800.0];

    #[test]
    fn pages_in_rows() {
        let one = Layout::new(&[A4; 2000], Look::default(), Fit::Width, (636.0, 400.0));
        assert_eq!((one.scale, one.width), (1.0, 636.0));
        assert_eq!(one.height, 2.0 * EDGE + 2000.0 * 800.0 + 1999.0 * GAP);
        assert_eq!(one.between(0.0, 400.0), 0..1);
        assert_eq!(one.between(818.0, 900.0), 1..2, "a gap is no page");
        assert_eq!((one.at(0.0), one.at(1e9), one.step(5, -9), one.step(1998, 5)), (0, 1999, 0, 1999));
        assert_eq!(one.page_at(5.0, one.top(7) + 3.0), Some(7));
        assert!(Layout::new(&[], Look::default(), Fit::Page, (0.0, 0.0)).page_at(1.0, 1.0).is_none());
    }

    #[test]
    fn two_pages_with_a_cover() {
        let look = Look { two: true, cover: true, ..Look::default() };
        let book = Layout::new(&[A4; 4], look, Fit::Page, (3000.0, 836.0));
        assert_eq!((book.scale, book.between(0.0, 1e9)), (1.0, 0..4));
        assert_eq!(book.step(0, 1), 1);
        assert_eq!(book.spots[1].y, book.spots[2].y);
        assert!(book.spots[0].x > 1500.0 && book.spots[1].x < 1500.0 && book.spots[3].x < 1500.0);
        let back = Layout::new(&[A4; 4], Look { backwards: true, ..look }, Fit::Page, (3000.0, 836.0));
        assert!(back.spots[0].x < 1500.0 && back.spots[1].x > back.spots[2].x);
        let comic = Layout::new(&[A4, A4, [1200.0, 800.0], A4, A4], look, Fit::Page, (3000.0, 836.0));
        assert_eq!((comic.scale, comic.step(0, 1), comic.step(0, 2), comic.step(0, 3)), (1.0, 1, 2, 3), "a double page stands alone");
        assert_eq!(comic.spots[2].x, 900.0);
        let stage = Layout::new(&[A4; 2], Look { stage: true, ..Look::default() }, Fit::Page, (600.0, 1600.0));
        assert_eq!((stage.spots[0].y, stage.top(1)), (400.0, 1600.0), "nothing of the next page shows");
    }

    #[test]
    fn numbers_of_pages() {
        assert_eq!(ranges("1-3, 7", 9), Some(vec![0, 1, 2, 6]));
        assert_eq!(ranges("8-; 1", 9), Some(vec![0, 7, 8]));
        for bad in ["", "0", "5-2", "10", "a", "-", "1-99999999999999999999"] {
            assert_eq!(ranges(bad, 9), None, "{bad}");
        }
    }
}
