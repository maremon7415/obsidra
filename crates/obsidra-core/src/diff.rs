//! What changed between two texts, line by line: the shortest list of edits (Myers, 1986).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Same(usize, usize),
    /// Only in the first text.
    Gone(usize),
    /// Only in the second.
    New(usize),
    /// A line that was rewritten, as far as its place tells.
    Changed(usize, usize),
}

/// Edits looked for before two texts count as simply different; the memory grows with its square.
const EDITS: usize = 2000;

pub fn lines<T: PartialEq>(a: &[T], b: &[T]) -> Vec<Row> {
    let head = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let tail = a[head..].iter().rev().zip(b[head..].iter().rev()).take_while(|(x, y)| x == y).count();
    let (inner_a, inner_b) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    let mut rows: Vec<Row> = (0..head).map(|i| Row::Same(i, i)).collect();
    let (mut x, mut y) = (0, 0);
    // Lines gone and new in one place are shown beside each other.
    let gap = |x: usize, y: usize, to: (usize, usize), rows: &mut Vec<Row>| {
        let both = (to.0 - x).min(to.1 - y);
        rows.extend((0..both).map(|i| Row::Changed(head + x + i, head + y + i)));
        rows.extend((x + both..to.0).map(|i| Row::Gone(head + i)));
        rows.extend((y + both..to.1).map(|i| Row::New(head + i)));
    };
    for (mx, my) in matches(inner_a, inner_b) {
        gap(x, y, (mx, my), &mut rows);
        rows.push(Row::Same(head + mx, head + my));
        (x, y) = (mx + 1, my + 1);
    }
    gap(x, y, (inner_a.len(), inner_b.len()), &mut rows);
    rows.extend((0..tail).map(|i| Row::Same(a.len() - tail + i, b.len() - tail + i)));
    rows
}

/// The pairs of equal lines, in order.
fn matches<T: PartialEq>(a: &[T], b: &[T]) -> Vec<(usize, usize)> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    if n == 0 || m == 0 {
        return vec![];
    }
    let most = (n + m).min(EDITS as isize);
    let at = |k: isize| (k + most + 1) as usize;
    let mut far = vec![0isize; 2 * most as usize + 3];
    // For every number of edits: how far each diagonal got before it.
    let mut trace: Vec<Vec<isize>> = vec![];
    let down = |far: &dyn Fn(isize) -> isize, k: isize, d: isize| k == -d || (k != d && far(k - 1) < far(k + 1));
    let mut end = None;
    'search: for d in 0..=most {
        trace.push(far[at(-d - 1).min(at(-d))..=at(d + 1).min(far.len() - 1)].to_vec());
        for k in (-d..=d).step_by(2) {
            let mut x = if down(&|k| far[at(k)], k, d) { far[at(k + 1)] } else { far[at(k - 1)] + 1 };
            let mut y = x - k;
            while x < n && y < m && x >= 0 && y >= 0 && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            far[at(k)] = x;
            if x >= n && y >= m {
                end = Some(d);
                break 'search;
            }
        }
    }
    let Some(end) = end else { return vec![] };
    let mut out = vec![];
    let (mut x, mut y) = (n, m);
    for d in (0..=end).rev() {
        let before = &trace[d as usize];
        let far = |k: isize| before[(k + d + 1) as usize];
        let k = x - y;
        let from = if down(&far, k, d) { k + 1 } else { k - 1 };
        let (px, py) = if d == 0 { (0, 0) } else { (far(from), far(from) - from) };
        while x > px && y > py {
            x -= 1;
            y -= 1;
            out.push((x as usize, y as usize));
        }
        (x, y) = (px, py);
    }
    out.reverse();
    out
}

/// The part in the middle where two lines differ, as character positions in each.
pub fn within(a: &str, b: &str) -> ((usize, usize), (usize, usize)) {
    let head = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
    let (la, lb) = (a.chars().count(), b.chars().count());
    let tail = a.chars().rev().zip(b.chars().rev()).take_while(|(x, y)| x == y).count().min(la.min(lb) - head);
    ((head, la - tail), (head, lb - tail))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both texts must come back out of the rows, and "same" must be true.
    fn check(a: &[u8], b: &[u8]) -> Vec<Row> {
        let rows = lines(a, b);
        let (mut left, mut right) = (vec![], vec![]);
        for r in &rows {
            match *r {
                Row::Same(x, y) => {
                    assert_eq!(a[x], b[y]);
                    left.push(x);
                    right.push(y);
                }
                Row::Changed(x, y) => {
                    left.push(x);
                    right.push(y);
                }
                Row::Gone(x) => left.push(x),
                Row::New(y) => right.push(y),
            }
        }
        assert!(left.into_iter().eq(0..a.len()) && right.into_iter().eq(0..b.len()), "{a:?} {b:?}");
        rows
    }

    #[test]
    fn edits() {
        assert_eq!(check(b"abc", b"abc").len(), 3);
        assert_eq!(check(b"abc", b"axc"), [Row::Same(0, 0), Row::Changed(1, 1), Row::Same(2, 2)]);
        assert_eq!(check(b"abc", b"abxc"), [Row::Same(0, 0), Row::Same(1, 1), Row::New(2), Row::Same(2, 3)]);
        assert_eq!(check(b"", b"ab"), [Row::New(0), Row::New(1)]);
        let same = |a: &[u8], b: &[u8]| check(a, b).iter().filter(|r| matches!(r, Row::Same(..))).count();
        assert_eq!(same(b"abcabba", b"cbabac"), 4);
        let mut n = 7u32;
        let mut some = |len: usize| -> Vec<u8> {
            (0..len).map(|_| { n = n.wrapping_mul(1_103_515_245).wrapping_add(12345); (n >> 16) as u8 % 4 }).collect()
        };
        for i in 0..200 {
            let (a, b) = (some(i % 23), some(i % 17));
            check(&a, &b);
        }
        let (a, b) = (some(9000), some(9000));
        check(&a, &b);
        assert_eq!(within("tea is hot", "tea was hot"), ((4, 5), (4, 6)));
        assert_eq!(within("aa", "aaa"), ((2, 2), (2, 3)));
    }
}
