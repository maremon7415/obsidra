//! Tables kept as text: comma, semicolon or tab between the cells.

/// Rows of cells, no more than `rows` by `columns`. The separator is the one that splits the first
/// lines most evenly.
pub fn read(text: &str, rows: usize, columns: usize) -> Vec<Vec<String>> {
    let text = text.trim_start_matches('\u{feff}');
    let score = |mark: char| {
        let widths: Vec<usize> = split(text, mark, 20, columns).iter().map(Vec::len).collect();
        let first = widths.first().copied().unwrap_or(0);
        (first > 1).then(|| widths.iter().filter(|w| **w == first).count() * 100 / widths.len() * 10 + first.min(9)).unwrap_or(0)
    };
    let mark = [',', ';', '\t', '|'].into_iter().rev().max_by_key(|m| score(*m)).expect("four of them");
    split(text, mark, rows, columns)
}

fn split(text: &str, mark: char, rows: usize, columns: usize) -> Vec<Vec<String>> {
    let mut out = vec![];
    let mut row: Vec<String> = vec![];
    let mut cell = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    let end = |row: &mut Vec<String>, cell: &mut String| {
        let done = std::mem::take(cell);
        if row.len() < columns {
            row.push(done);
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if cell.is_empty() => quoted = true,
            c if quoted => cell.push(c),
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' => {
                end(&mut row, &mut cell);
                // Empty lines hold no row.
                let done = std::mem::take(&mut row);
                if done.len() > 1 || !done[0].is_empty() {
                    out.push(done);
                }
                if out.len() == rows {
                    return out;
                }
            }
            c if c == mark => end(&mut row, &mut cell),
            c => cell.push(c),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        end(&mut row, &mut cell);
        out.push(row);
    }
    out
}

/// Whether a column reads as numbers, which belong at the right.
pub fn is_number(cell: &str) -> bool {
    let cell = cell.trim().trim_start_matches(['$', '€', '£', '-', '+']).trim_end_matches(['%', '€']);
    cell.starts_with(|c: char| c.is_ascii_digit()) && cell.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | ' ' | '\u{a0}'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells() {
        assert_eq!(read("\u{feff}a,b\r\n\"x, \"\"y\"\"\nz\",2\n\n", 9, 9), [vec!["a", "b"], vec!["x, \"y\"\nz", "2"]]);
        assert_eq!(read("a;b\n1,5;2,5\n", 9, 9)[1], ["1,5", "2,5"]);
        assert_eq!(read("a\tb\tc\n", 9, 2), [["a", "b"]]);
        assert_eq!(read("one\ntwo", 9, 9), [["one"], ["two"]]);
        assert!(read("", 9, 9).is_empty());
        assert_eq!(read("\"never closed, ", 9, 9).len(), 1);
        assert!(is_number("-1,234.5 ") && is_number("12%") && !is_number("a1") && !is_number(""));
    }
}
