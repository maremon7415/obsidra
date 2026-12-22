//! Where every row, tile and picture of a listing is. Plain numbers: nothing here is a widget, and
//! a folder of 100,000 files is a few numbers per group (or per picture in the photo wall).

use std::ops::Range;

pub type Rect = (i32, i32, i32, i32);

/// Room above each group for its title.
pub const HEAD: i32 = 38;
const GAP: i32 = 4;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// Rows as wide as the view.
    Rows { height: i32 },
    /// Tiles of one size, at least `width` wide.
    Tiles { width: i32, height: i32 },
    /// Pictures of about this height, stretched to fill each line.
    Wall { height: i32 },
}

#[derive(Debug, Default)]
struct Block {
    items: Range<u32>,
    /// Top of the title, or of the first line when there are no titles.
    y: i32,
    lines: Range<usize>,
    open: bool,
}

#[derive(Debug, Default)]
struct Line {
    items: Range<u32>,
    y: i32,
    height: i32,
}

#[derive(Debug, Default)]
pub struct Layout {
    kind: Option<Kind>,
    blocks: Vec<Block>,
    pub width: i32,
    pub height: i32,
    head: i32,
    side: i32,
    /// Tiles in a line, and how wide each is.
    columns: u32,
    tile: i32,
    /// Only for the wall: its lines, and left edge and width of each picture.
    lines: Vec<Line>,
    spans: Vec<(f32, f32)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Left,
    Right,
    Up,
    Down,
    PageUp(i32),
    PageDown(i32),
    First,
    Last,
}

impl Layout {
    /// `groups` are lengths and whether they are open; None means one group without a title.
    /// `ratio` is width by height of a picture.
    pub fn new(kind: Kind, width: i32, groups: Option<&[(u32, bool)]>, count: u32, ratio: impl Fn(u32) -> f32) -> Self {
        let whole = [(count, true)];
        let mut l = Layout { kind: Some(kind), width, head: if groups.is_some() { HEAD } else { 0 }, side: 8, columns: 1, ..Default::default() };
        let room = (width - 2 * l.side).max(1);
        l.tile = room;
        if let Kind::Tiles { width, .. } = kind {
            l.columns = (room / width).max(1) as u32;
            l.tile = room / l.columns as i32;
        }
        let (mut at, mut y) = (0, if matches!(kind, Kind::Rows { .. }) { 0 } else { 8 - l.head.min(8) });
        for &(len, open) in groups.unwrap_or(&whole) {
            let items = at..at + len;
            let top = y;
            y += l.head;
            let from = l.lines.len();
            match kind {
                Kind::Rows { height } if open => y += height * len as i32,
                Kind::Tiles { height, .. } if open => y += height * len.div_ceil(l.columns) as i32,
                Kind::Wall { height } => {
                    // Folded pictures keep an empty span, so that every one has its place in the list.
                    let end = l.fill(items.clone(), room, height, if open { y } else { i32::MIN }, &ratio);
                    y = if open { end } else { y };
                }
                _ => {}
            }
            l.blocks.push(Block { items, y: top, lines: from..l.lines.len(), open });
            at += len;
            if l.head > 0 && open && !matches!(kind, Kind::Rows { .. }) {
                y += 8;
            }
        }
        l.height = y + 36;
        l
    }

    fn fill(&mut self, items: Range<u32>, room: i32, target: i32, mut y: i32, ratio: &impl Fn(u32) -> f32) -> i32 {
        if y == i32::MIN {
            self.spans.extend(items.map(|_| (0.0, 0.0)));
            return y;
        }
        let mut line = items.start;
        let mut sum = 0.0;
        for i in items.clone() {
            // A panorama or a long screenshot must not take the line over, or vanish in it.
            sum += ratio(i).clamp(0.45, 2.8);
            let free = (room - GAP * (i - line) as i32) as f32;
            let last = i + 1 == items.end;
            if sum * (target as f32) < free && !last {
                continue;
            }
            let height = (free / sum).min(target as f32 * 1.25).round() as i32;
            let mut x = self.side as f32;
            for j in line..=i {
                let w = ratio(j).clamp(0.45, 2.8) * height as f32;
                // Rounding ends in a clean right edge.
                let w = if j == i && (x + w - (self.side + room) as f32).abs() < 3.0 { (self.side + room) as f32 - x } else { w };
                self.spans.push((x, w));
                x += w + GAP as f32;
            }
            self.lines.push(Line { items: line..i + 1, y, height });
            y += height + GAP;
            line = i + 1;
            sum = 0.0;
        }
        y
    }

    fn cell_height(&self) -> i32 {
        match self.kind {
            Some(Kind::Rows { height } | Kind::Tiles { height, .. }) => height.max(1),
            _ => 1,
        }
    }

    fn block_of(&self, item: u32) -> Option<usize> {
        let b = self.blocks.partition_point(|b| b.items.end <= item);
        (b < self.blocks.len()).then_some(b)
    }

    /// The group whose title or rows are at this height.
    pub fn block_at(&self, y: i32) -> Option<usize> {
        self.blocks.partition_point(|b| b.y <= y).checked_sub(1)
    }

    fn line_count(&self, block: &Block) -> usize {
        match self.kind {
            _ if !block.open => 0,
            Some(Kind::Wall { .. }) => block.lines.len(),
            _ => block.items.len().div_ceil(self.columns as usize),
        }
    }

    fn line(&self, block: &Block, n: usize) -> Line {
        if let Some(Kind::Wall { .. }) = self.kind {
            let l = &self.lines[block.lines.start + n];
            return Line { items: l.items.clone(), ..*l };
        }
        let start = block.items.start + n as u32 * self.columns;
        let height = self.cell_height();
        Line { items: start..(start + self.columns).min(block.items.end), y: block.y + self.head + n as i32 * height, height }
    }

    /// The last line of a block that begins at or above `y`.
    fn line_at(&self, block: &Block, y: i32) -> usize {
        let n = match self.kind {
            Some(Kind::Wall { .. }) => self.lines[block.lines.clone()].partition_point(|l| l.y <= y),
            _ => ((y - block.y - self.head).div_euclid(self.cell_height()) + 1).max(0) as usize,
        };
        n.saturating_sub(1).min(self.line_count(block).saturating_sub(1))
    }

    fn span(&self, item: u32, line: &Line) -> (i32, i32) {
        match self.spans.get(item as usize) {
            Some(&(x, w)) => (x.round() as i32, (x + w).round() as i32 - x.round() as i32),
            None => (self.side + (item - line.items.start) as i32 * self.tile, self.tile),
        }
    }

    fn line_of(&self, item: u32) -> Option<(usize, usize)> {
        let b = self.block_of(item)?;
        let block = &self.blocks[b];
        if !block.open {
            return None;
        }
        let n = match self.kind {
            Some(Kind::Wall { .. }) => self.lines[block.lines.clone()].partition_point(|l| l.items.end <= item),
            _ => ((item - block.items.start) / self.columns) as usize,
        };
        Some((b, n))
    }

    /// None for an item in a folded group.
    pub fn rect(&self, item: u32) -> Option<Rect> {
        let (b, n) = self.line_of(item)?;
        let line = self.line(&self.blocks[b], n);
        let (x, w) = self.span(item, &line);
        Some((x, line.y, w, line.height))
    }

    /// The items with any part between two heights.
    pub fn between(&self, top: i32, bottom: i32) -> Vec<Range<u32>> {
        let mut out = vec![];
        for block in self.blocks.iter().skip(self.block_at(top).unwrap_or(0)).take_while(|b| b.y < bottom).filter(|b| b.open && !b.items.is_empty()) {
            let (mut first, last) = (self.line(block, self.line_at(block, top)), self.line(block, self.line_at(block, bottom - 1)));
            // The top may fall into the gap under a line of pictures.
            if first.y + first.height <= top && first.items.end < last.items.end {
                first = self.line(block, self.line_at(block, top) + 1);
            }
            if first.y < bottom && last.y + last.height > top {
                out.push(first.items.start..last.items.end);
            }
        }
        out
    }

    /// The titles between two heights: group, top edge, and where it has to end when it sticks to the top.
    pub fn heads(&self, top: i32, bottom: i32) -> Vec<(usize, i32)> {
        if self.head == 0 {
            return vec![];
        }
        let first = self.block_at(top).unwrap_or(0);
        self.blocks.iter().enumerate().skip(first).take_while(|(_, b)| b.y < bottom).map(|(i, b)| {
            // The title of the group on screen stays at the top until the next one pushes it out.
            let next = self.blocks.get(i + 1).map_or(i32::MAX, |n| n.y);
            (i, if i == first { b.y.max(top).min(next - self.head) } else { b.y })
        }).collect()
    }

    pub fn block(&self, i: usize) -> Range<u32> {
        self.blocks.get(i).map_or(0..0, |b| b.items.clone())
    }

    pub fn head_height(&self) -> i32 {
        self.head
    }

    /// Everything a rubber band over this area touches.
    pub fn inside(&self, (x, y, w, h): Rect) -> Vec<Range<u32>> {
        let mut out: Vec<Range<u32>> = vec![];
        let single = matches!(self.kind, Some(Kind::Rows { .. }));
        for block in self.blocks.iter().skip(self.block_at(y).unwrap_or(0)).take_while(|b| b.y < y + h).filter(|b| b.open && !b.items.is_empty()) {
            let (first, last) = (self.line_at(block, y), self.line_at(block, y + h - 1));
            if single {
                let (first, last) = (self.line(block, first), self.line(block, last));
                if first.y < y + h && last.y + last.height > y {
                    out.push(first.items.start..last.items.end);
                }
                continue;
            }
            for line in (first..=last).map(|n| self.line(block, n)).filter(|l| l.y < y + h && l.y + l.height > y) {
                let hit = |i: &u32| {
                    let (ix, iw) = self.span(*i, &line);
                    ix < x + w && ix + iw > x
                };
                if let (Some(a), Some(b)) = (line.items.clone().find(hit), line.items.clone().rev().find(hit)) {
                    out.push(a..b + 1);
                }
            }
        }
        out
    }

    /// From one item to the next with the keyboard. Folded groups are stepped over.
    pub fn step(&self, from: u32, step: Step) -> Option<u32> {
        let open = |b: &&Block| b.open && !b.items.is_empty();
        let first = self.blocks.iter().find(open).map(|b| b.items.start);
        let last = self.blocks.iter().rev().find(open).map(|b| b.items.end - 1);
        let by_height = |y: i32, up: bool| {
            let at = self.block_at(y).unwrap_or(0);
            let block = if up { self.blocks[..=at].iter().rev().find(open).or_else(|| self.blocks[at..].iter().find(open)) } else { self.blocks[at..].iter().find(open).or_else(|| self.blocks[..=at].iter().rev().find(open)) }?;
            Some(self.line(block, self.line_at(block, y)))
        };
        match step {
            Step::First => return first,
            Step::Last => return last,
            Step::Left => return self.beside(from.checked_sub(1)?, true),
            Step::Right => return self.beside(from + 1, false),
            _ => {}
        }
        let Some((b, n)) = self.line_of(from) else { return first };
        let here = self.line(&self.blocks[b], n);
        let line = match step {
            Step::Up if n > 0 => Some(self.line(&self.blocks[b], n - 1)),
            Step::Up => self.blocks[..b].iter().rev().find(open).map(|b| self.line(b, self.line_count(b) - 1)),
            Step::Down if n + 1 < self.line_count(&self.blocks[b]) => Some(self.line(&self.blocks[b], n + 1)),
            Step::Down => self.blocks[b + 1..].iter().find(open).map(|b| self.line(b, 0)),
            Step::PageUp(page) => by_height((here.y - page).max(0), true),
            Step::PageDown(page) => by_height(here.y + page, false),
            _ => None,
        }?;
        let (x, w) = self.span(from, &here);
        let middle = x + w / 2;
        line.items.clone().min_by_key(|&i| {
            let (x, w) = self.span(i, &line);
            (x + w / 2 - middle).abs()
        })
    }

    /// The item itself, or the nearest open one before or after it.
    fn beside(&self, item: u32, back: bool) -> Option<u32> {
        let b = self.block_of(item)?;
        if self.blocks[b].open {
            return Some(item);
        }
        let open = |b: &&Block| b.open && !b.items.is_empty();
        if back { self.blocks[..b].iter().rev().find(open).map(|b| b.items.end - 1) } else { self.blocks[b..].iter().find(open).map(|b| b.items.start) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(l: &Layout, count: u32) {
        // What `between` says must be what the rectangles say.
        for top in (0..l.height).step_by(37) {
            let said: Vec<u32> = l.between(top, top + 90).into_iter().flatten().collect();
            let seen: Vec<u32> = (0..count).filter(|&i| l.rect(i).is_some_and(|(_, y, _, h)| y < top + 90 && y + h > top)).collect();
            assert_eq!(said, seen, "at {top}");
            let area = (60, top, 130, 90);
            let mut said: Vec<u32> = l.inside(area).into_iter().flatten().collect();
            said.sort();
            let seen: Vec<u32> = (0..count).filter(|&i| l.rect(i).is_some_and(|(x, y, w, h)| y < top + 90 && y + h > top && x < 190 && x + w > 60)).collect();
            assert_eq!(said, seen, "band at {top}");
        }
    }

    #[test]
    fn rows_tiles_and_walls_agree_with_themselves() {
        let groups = [(5, true), (3, false), (1, true), (11, true)];
        let ratio = |i: u32| [1.5, 0.7, 1.0, 9.0][i as usize % 4];
        for kind in [Kind::Rows { height: 36 }, Kind::Tiles { width: 100, height: 90 }, Kind::Wall { height: 80 }] {
            check(&Layout::new(kind, 460, None, 20, ratio), 20);
            let l = Layout::new(kind, 460, Some(&groups), 20, ratio);
            check(&l, 20);
            assert!(l.rect(6).is_none());
            assert_eq!(l.step(4, Step::Right), Some(8));
            assert_eq!(l.step(8, Step::Left), Some(4));
            assert_eq!(l.step(8, Step::Down).and_then(|i| l.block_of(i)), Some(3));
            assert_eq!((l.step(9, Step::First), l.step(3, Step::Last), l.step(19, Step::Right), l.step(0, Step::Up)), (Some(0), Some(19), None, None));
            assert_eq!(l.step(0, Step::PageDown(10_000)).and_then(|i| l.block_of(i)), Some(3));
        }
        assert!(Layout::new(Kind::Rows { height: 36 }, 460, None, 0, ratio).between(0, 500).is_empty());
    }

    #[test]
    fn walls_fill_their_lines() {
        let l = Layout::new(Kind::Wall { height: 100 }, 600, None, 30, |i| [1.5, 0.75, 1.0][i as usize % 3]);
        for line in &l.lines[..l.lines.len() - 1] {
            let (x, _, w, _) = l.rect(line.items.end - 1).unwrap();
            assert!((x + w - 592).abs() <= 1, "{x} + {w}");
            assert!((60..=125).contains(&line.height));
        }
    }

    #[test]
    fn titles_stick_until_the_next_one() {
        let l = Layout::new(Kind::Rows { height: 30 }, 300, Some(&[(4, true), (4, true)]), 8, |_| 1.0);
        let second = HEAD + 120;
        assert_eq!(l.heads(0, 500), [(0, 0), (1, second)]);
        assert_eq!(l.heads(50, 500)[0], (0, 50));
        assert_eq!(l.heads(second - 10, 500), [(0, second - HEAD), (1, second)]);
    }
}
