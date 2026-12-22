//! Tables as the old formats tell them: paragraphs one after another, a mark after each cell, and after each
//! row what it looked like.

use super::{Align, Block, Border, Rgb, Row, Stand, Table, TableCell};

/// What a row says of one of its cells.
#[derive(Clone, Default)]
pub struct Plan {
    /// Where it ends, from the edge of the text.
    pub right: f32,
    /// Belongs to the cell before it, or to the one above it.
    pub before: bool,
    pub above: bool,
    pub fill: Option<Rgb>,
    pub borders: [Option<Border>; 4],
    pub stand: Stand,
}

#[derive(Clone, Default)]
pub struct Line {
    pub left: f32,
    pub height: f32,
    pub exact: bool,
    pub head: bool,
    pub align: Align,
    pub pad: [f32; 4],
    pub cells: Vec<Plan>,
}

/// More columns than any page has room for.
pub const MOST_CELLS: usize = 256;

#[derive(Default)]
struct Level {
    rows: Vec<(Line, Vec<Vec<Block>>)>,
    cells: Vec<Vec<Block>>,
    blocks: Vec<Block>,
}

/// Collects blocks; the first level is the text itself, each further one a table in the one before.
pub struct Levels(Vec<Level>);

impl Default for Levels {
    fn default() -> Self {
        Levels(vec![Level::default()])
    }
}

impl Levels {
    fn at(&mut self, depth: usize) -> &mut Level {
        let depth = depth.min(12);
        while self.0.len() > depth + 1 {
            self.close();
        }
        self.0.resize_with(depth + 1, Level::default);
        self.0.last_mut().expect("the first one stays")
    }

    pub fn push(&mut self, depth: usize, block: Block) {
        self.at(depth).blocks.push(block);
    }

    pub fn cell(&mut self, depth: usize) {
        let level = self.at(depth.max(1));
        let blocks = std::mem::take(&mut level.blocks);
        if level.cells.len() < MOST_CELLS {
            level.cells.push(blocks);
        } else {
            level.cells.last_mut().expect("many").extend(blocks);
        }
    }

    pub fn row(&mut self, depth: usize, line: Line) {
        let level = self.at(depth.max(1));
        let cells = std::mem::take(&mut level.cells);
        if !cells.is_empty() {
            level.rows.push((line, cells));
        }
    }

    /// How many blocks the text itself has.
    pub fn count(&self) -> usize {
        self.0[0].blocks.len()
    }

    /// Ends the table that is open, if there is one.
    fn close(&mut self) {
        let Some(mut last) = self.0.pop() else { return };
        if !last.blocks.is_empty() {
            last.cells.push(std::mem::take(&mut last.blocks));
        }
        if !last.cells.is_empty() {
            // The file ended in the middle of a row.
            let line = last.rows.last().map(|r| r.0.clone()).unwrap_or_default();
            last.rows.push((line, last.cells));
        }
        if !last.rows.is_empty() && let Some(below) = self.0.last_mut() {
            below.blocks.push(Block::Table(table(last.rows).into()));
        }
    }

    pub fn finish_tables(&mut self) {
        while self.0.len() > 1 {
            self.close();
        }
    }

    pub fn take(&mut self) -> Vec<Block> {
        self.finish_tables();
        std::mem::take(&mut self.0[0].blocks)
    }
}

fn table(rows: Vec<(Line, Vec<Vec<Block>>)>) -> Table {
    let first = rows[0].0.clone();
    // Rows need not agree on their edges: every edge there is makes a column.
    let mut edges: Vec<f32> = rows.iter().flat_map(|(l, _)| std::iter::once(l.left).chain(l.cells.iter().map(|c| c.right))).filter(|e| e.is_finite()).collect();
    edges.sort_by(f32::total_cmp);
    edges.dedup_by(|b, a| *b - *a < 1.5);
    edges.truncate(MOST_CELLS * 2);
    let known = edges.len() > 1;
    let near = |x: f32| edges.iter().enumerate().min_by(|a, b| (a.1 - x).abs().total_cmp(&(b.1 - x).abs())).map_or(0, |e| e.0);
    let most = rows.iter().map(|r| r.1.len()).max().unwrap_or(1);
    let columns = if known { edges.windows(2).map(|w| w[1] - w[0]).collect() } else { vec![0.0; most] };
    let count = columns.len();
    let mut out = Table { columns, align: first.align, indent: edges.first().copied().unwrap_or(0.0), full: !known, ..Table::default() };
    // The cell that began above, for each column: its row and its place there.
    let mut above: Vec<Option<(usize, usize)>> = vec![None; count];
    for (line, cells) in rows {
        let mut row = Row { height: line.height, exact: line.exact, head: line.head, cells: vec![] };
        let mut at = if known { near(line.left) } else { 0 };
        let here = out.rows.len();
        for (i, blocks) in cells.into_iter().enumerate() {
            let plan = line.cells.get(i).cloned();
            let plan = match plan {
                Some(p) => p,
                None if known && !line.cells.is_empty() => {
                    // Text without a place still has to be read somewhere.
                    if let Some(last) = row.cells.last_mut() {
                        last.blocks.extend(blocks);
                    }
                    continue;
                }
                None => Plan::default(),
            };
            let end = if known && plan.right > 0.0 { near(plan.right) } else { at + 1 }.clamp(at, count);
            if end == at {
                if let Some(last) = row.cells.last_mut() {
                    last.blocks.extend(blocks);
                }
                continue;
            }
            if plan.before && let Some(last) = row.cells.last_mut() {
                last.wide += end - at;
                last.borders[1] = plan.borders[1].or(last.borders[1]);
                let before = above[at.saturating_sub(1)];
                above[at..end].fill(before);
                at = end;
                continue;
            }
            if plan.above && let Some((r, c)) = above[at] {
                let up: &mut TableCell = &mut out.rows[r].cells[c];
                up.tall = here - r + 1;
                up.borders[2] = plan.borders[2].or(up.borders[2]);
                at = end;
                continue;
            }
            above[at..end].fill(Some((here, row.cells.len())));
            row.cells.push(TableCell { column: at, wide: end - at, tall: 1, blocks, fill: plan.fill, borders: plan.borders, pad: line.pad, stand: plan.stand });
            at = end;
        }
        out.rows.push(row);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merged_and_nested() {
        let plan = |right: f32, before, above| Plan { right, before, above, ..Plan::default() };
        let mut all = Levels::default();
        for cell in 0..3 {
            all.push(1, Block::Para(cell));
            all.cell(1);
        }
        all.row(1, Line { cells: vec![plan(50.0, false, false), plan(100.0, true, false), plan(150.0, false, false)], ..Line::default() });
        all.push(1, Block::Para(3));
        all.push(2, Block::Para(4));
        all.cell(2);
        all.row(2, Line { cells: vec![plan(20.0, false, false)], ..Line::default() });
        all.cell(1);
        all.push(1, Block::Para(5));
        all.cell(1);
        all.row(1, Line { cells: vec![plan(100.0, false, false), plan(150.4, false, true)], ..Line::default() });
        all.push(0, Block::Para(6));
        let blocks = all.take();
        assert_eq!(blocks.len(), 2);
        let Block::Table(t) = &blocks[0] else { panic!() };
        assert_eq!(t.columns.len(), 3);
        assert_eq!((t.rows[0].cells.len(), t.rows[0].cells[0].wide, t.rows[0].cells[1].tall), (2, 2, 2));
        assert_eq!(t.rows[1].cells.len(), 1);
        assert!(matches!(t.rows[1].cells[0].blocks[..], [Block::Para(3), Block::Table(_)]));
        // A row that is cut off keeps its text.
        all.push(1, Block::Para(7));
        assert!(matches!(all.take()[..], [Block::Table(_)]));
    }
}
