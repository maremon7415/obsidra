//! What the keys do to whole lines. Works on their text, without line ends.

use obsidra_core::text::Indent;

fn margin(line: &str) -> usize {
    line.len() - line.trim_start_matches([' ', '\t']).len()
}

/// Switches lines off, or on again when all of them are off.
pub fn comment(lines: &[&str], (open, close): (&str, &str)) -> Vec<String> {
    let full = |l: &&&str| !l.trim().is_empty();
    let off = |l: &&str| l.trim_start().starts_with(open) && l.trim_end().ends_with(close);
    if lines.iter().filter(full).all(off) && lines.iter().any(|l| full(&l)) {
        return lines.iter().map(|l| {
            let (space, body) = l.split_at(margin(l));
            let Some(body) = body.strip_prefix(open) else { return l.to_string() };
            let body = body.strip_prefix(' ').unwrap_or(body);
            let body = body.trim_end().strip_suffix(close).filter(|_| !close.is_empty()).map_or(body, |b| b.strip_suffix(' ').unwrap_or(b));
            format!("{space}{body}")
        }).collect();
    }
    // The marks stand below each other, as far in as the line that is least far in.
    let at = lines.iter().filter(full).map(|l| margin(l)).min().unwrap_or(0);
    let end = if close.is_empty() { String::new() } else { format!(" {close}") };
    lines.iter().map(|l| if l.trim().is_empty() && lines.len() > 1 { l.to_string() } else { format!("{}{open} {}{end}", &l[..at.min(l.len())], &l[at.min(l.len())..]) }).collect()
}

pub fn deeper(lines: &[&str], step: Indent) -> Vec<String> {
    lines.iter().map(|l| if l.is_empty() && lines.len() > 1 { String::new() } else { format!("{}{l}", step.text()) }).collect()
}

pub fn shallower(lines: &[&str], step: Indent) -> Vec<String> {
    let width = if let Indent::Spaces(n) = step { n } else { 4 };
    lines.iter().map(|l| l.strip_prefix('\t').unwrap_or_else(|| &l[(l.len() - l.trim_start_matches(' ').len()).min(width)..]).to_owned()).collect()
}

/// What a new line below begins with, for the text of the line before the cursor.
pub fn next_margin(before: &str, step: Indent) -> String {
    let space = &before[..margin(before)];
    let opens = before.trim_end().ends_with(['{', '[', '(', ':']);
    if opens { format!("{space}{}", step.text()) } else { space.to_owned() }
}

/// How many spaces before the cursor go at once: back to the step before.
pub fn spaces_back(before: &str, step: Indent) -> usize {
    let Indent::Spaces(width) = step else { return 1 };
    if before.is_empty() || !before.bytes().all(|b| b == b' ') { 1 } else { (before.len() - 1) % width.max(1) + 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_come_and_go() {
        let off = comment(&["  a", "", "    b"], ("//", ""));
        assert_eq!(off, ["  // a", "", "  //   b"]);
        assert_eq!(comment(&off.iter().map(String::as_str).collect::<Vec<_>>(), ("//", "")), ["  a", "", "    b"]);
        assert_eq!(comment(&["x"], ("<!--", "-->")), ["<!-- x -->"]);
        assert_eq!(comment(&["<!-- x -->"], ("<!--", "-->")), ["x"]);
        assert_eq!(comment(&["# a", "b"], ("#", "")), ["# # a", "# b"]);
        assert_eq!(comment(&[""], ("#", "")), ["# "]);
    }

    #[test]
    fn margins() {
        assert_eq!(deeper(&["a", "", " b"], Indent::Spaces(2)), ["  a", "", "   b"]);
        assert_eq!(shallower(&["    a", " b", "\tc", ""], Indent::Spaces(2)), ["  a", "b", "c", ""]);
        assert_eq!(next_margin("  if x {", Indent::Tab), "  \t");
        assert_eq!(next_margin("\tx", Indent::Tab), "\t");
        assert_eq!([spaces_back("    ", Indent::Spaces(4)), spaces_back("     ", Indent::Spaces(4)), spaces_back("  a", Indent::Spaces(4)), spaces_back("", Indent::Spaces(4))], [4, 1, 1, 1]);
    }
}
