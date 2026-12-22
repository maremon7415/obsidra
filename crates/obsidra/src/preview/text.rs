//! Text with colours (code) or shapes (markdown), as runs a text buffer can take.

use gtk::{pango, prelude::*};
use obsidra_core::Cancel;
use std::sync::OnceLock;
use syntect::easy::HighlightLines;
use syntect::highlighting::{Color, ScopeSelectors, StyleModifier, Theme, ThemeItem, ThemeSettings};
use syntect::parsing::SyntaxSet;

/// Colouring costs far more than reading, so only the first lines get it.
const COLOURED_LINES: usize = 2000;
/// A minified file can be one line of a megabyte, which no text layout enjoys.
const LINE: usize = 2000;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Look {
    Colour(u8, u8, u8),
    Bold,
    Italic,
    Code,
    Heading(u8),
    Quote,
    Link,
}

pub struct Styled {
    pub text: String,
    /// Character ranges and how they look.
    pub runs: Vec<(i32, i32, Look)>,
    /// Prose wraps and uses the interface font; code keeps its lines.
    pub prose: bool,
}

/// Our own few colours, taken from the sheen, for a dark and a light ground.
fn theme(dark: bool) -> &'static Theme {
    static BOTH: OnceLock<[Theme; 2]> = OnceLock::new();
    let both = BOTH.get_or_init(|| {
        let make = |plain: u32, rules: [(&str, u32); 7]| {
            let colour = |c: u32| Color { r: (c >> 16) as u8, g: (c >> 8) as u8, b: c as u8, a: 255 };
            Theme {
                settings: ThemeSettings { foreground: Some(colour(plain)), ..Default::default() },
                scopes: rules
                    .into_iter()
                    .map(|(scopes, c)| ThemeItem {
                        scope: scopes.parse::<ScopeSelectors>().expect("valid scopes"),
                        style: StyleModifier { foreground: Some(colour(c)), ..Default::default() },
                    })
                    .collect(),
                ..Default::default()
            }
        };
        let scopes = [
            "comment, punctuation.definition.comment",
            "string, constant.character, markup.inserted",
            "constant.numeric, constant.language, constant.other",
            "keyword, storage, markup.deleted",
            "entity.name.function, support.function, variable.function",
            "entity.name.type, entity.name.class, support.type, support.class, entity.name.tag",
            "entity.other.attribute-name, variable.parameter, markup.heading",
        ];
        let with = |c: [u32; 7]| std::array::from_fn(|i| (scopes[i], c[i]));
        [
            make(0x1b2022, with([0x74807d, 0x4f6b20, 0x855a0c, 0x74479a, 0x1c7564, 0x285f97, 0xa63f24])),
            make(0xe8ebe9, with([0x7d8985, 0xb4d175, 0xe8bd6a, 0xc8a4e4, 0x74d3bf, 0x8dc0f0, 0xf0937a])),
        ]
    });
    &both[usize::from(dark)]
}

pub fn code(text: &str, name: &str, ext: &str, dark: bool, cancel: &Cancel) -> Styled {
    static SYNTAXES: OnceLock<SyntaxSet> = OnceLock::new();
    let set = SYNTAXES.get_or_init(SyntaxSet::load_defaults_newlines);
    // The built-in grammars lack a few common names that look like others.
    let alias = match ext {
        "ts" | "tsx" | "jsx" | "mjs" | "cjs" => "js",
        "toml" | "conf" | "desktop" | "service" => "ini",
        "zsh" | "fish" => "sh",
        "svg" => "xml",
        "jsonc" => "json",
        "kt" => "java",
        e => e,
    };
    let syntax = set
        .find_syntax_by_extension(alias)
        .or_else(|| set.find_syntax_by_extension(name))
        .or_else(|| if alias == "ini" { set.find_syntax_by_extension("properties") } else { None })
        .or_else(|| set.find_syntax_by_first_line(text))
        .filter(|s| s.name != "Plain Text");
    let theme = theme(dark);
    let plain = theme.settings.foreground;
    let mut state = syntax.map(|s| HighlightLines::new(s, theme));
    let mut out = Styled { text: String::with_capacity(text.len()), runs: vec![], prose: false };
    let mut at = 0;
    for (number, line) in text.split_inclusive('\n').enumerate() {
        if number == COLOURED_LINES || cancel.is_cancelled() {
            state = None;
        }
        let line: std::borrow::Cow<str> = if line.len() > LINE { format!("{}…\n", line.chars().take(LINE).collect::<String>()).into() } else { line.into() };
        // The text buffer turns "\r\n" into two characters of its own; one is enough here.
        let line = line.replace(['\r', '\0'], "");
        if let Some(parts) = state.as_mut().and_then(|h| h.highlight_line(&line, set).ok()) {
            for (style, part) in parts {
                let end = at + part.chars().count() as i32;
                let c = style.foreground;
                if Some(c) != plain && !part.trim().is_empty() {
                    match out.runs.last_mut() {
                        Some((_, last, look)) if *last == at && *look == Look::Colour(c.r, c.g, c.b) => *last = end,
                        _ => out.runs.push((at, end, Look::Colour(c.r, c.g, c.b))),
                    }
                }
                at = end;
            }
        } else {
            at += line.chars().count() as i32;
        }
        out.text.push_str(&line);
    }
    out
}

/// Headings, lists, quotes, code, bold, italic and links; everything else stays as written.
pub fn markdown(source: &str) -> Styled {
    let mut out = Styled { text: String::new(), runs: vec![], prose: true };
    let mut at = 0;
    let mut fenced = false;
    let mut joined = false;
    let mut lines = source.lines().peekable();
    while let Some(raw) = lines.next() {
        let line = raw.trim_end();
        let push = |out: &mut Styled, at: &mut i32, s: &str| {
            out.text.push_str(s);
            *at += s.chars().count() as i32;
        };
        let bare = line.trim_start();
        if bare.starts_with("```") || bare.starts_with("~~~") {
            fenced = !fenced;
            if joined {
                push(&mut out, &mut at, "\n");
                joined = false;
            }
            continue;
        }
        let start = at;
        if fenced {
            push(&mut out, &mut at, &format!("{}\n", line.chars().take(LINE).collect::<String>()));
            out.runs.push((start, at, Look::Code));
            continue;
        }
        if bare.starts_with('|') && lines.peek().is_some_and(|l| l.contains("--") && l.trim().chars().all(|c| "|-: ".contains(c))) {
            if joined {
                push(&mut out, &mut at, "\n");
                joined = false;
            }
            let mut rows = vec![cells(bare)];
            lines.next();
            while let Some(row) = lines.next_if(|l| l.trim_start().starts_with('|')) {
                rows.push(cells(row));
            }
            grid(&mut out, &mut at, &rows);
            continue;
        }
        let hashes = bare.chars().take_while(|c| *c == '#').count();
        let block = if (1..=6).contains(&hashes) && bare[hashes..].starts_with(' ') {
            Some((Some(Look::Heading(hashes as u8)), String::new(), bare[hashes..].trim().trim_end_matches('#').trim_end()))
        } else if let Some(quote) = bare.strip_prefix('>') {
            Some((Some(Look::Quote), String::new(), quote.trim_start()))
        } else if let Some(item) = ["- ", "* ", "+ "].iter().find_map(|m| bare.strip_prefix(m)) {
            let (mark, item) = match (item.strip_prefix("[ ] "), item.strip_prefix("[x] ")) {
                (Some(i), _) => ("\u{2610}", i),
                (_, Some(i)) => ("\u{2611}", i),
                _ => ("\u{2022}", item),
            };
            Some((None, format!("{}{mark} ", " ".repeat(2 + line.len() - bare.len())), item))
        } else if bare.starts_with('|') || bare.split_once(". ").is_some_and(|(n, _)| n.parse::<u32>().is_ok()) {
            Some((None, "  ".into(), bare))
        } else {
            None
        };
        if joined && (bare.is_empty() || block.is_some()) {
            push(&mut out, &mut at, "\n");
            joined = false;
        }
        let start = at;
        match block {
            Some((look, lead, rest)) => {
                push(&mut out, &mut at, &lead);
                inline(&mut out, &mut at, rest);
                match look {
                    Some(look) => {
                        push(&mut out, &mut at, "\n");
                        out.runs.push((start, at, look));
                    }
                    // The next line may still belong to this item; table rows never do.
                    None if bare.starts_with('|') => push(&mut out, &mut at, "\n"),
                    None => joined = true,
                }
            }
            None if bare.is_empty() => push(&mut out, &mut at, "\n"),
            None if bare.len() > 2 && bare.chars().all(|c| "-*_=".contains(c)) => {}
            None => {
                // Lines of one paragraph flow together, as they would on a page.
                if joined {
                    push(&mut out, &mut at, " ");
                }
                inline(&mut out, &mut at, bare);
                joined = !raw.ends_with("  ");
                if !joined {
                    push(&mut out, &mut at, "\n");
                }
            }
        }
    }
    out
}

fn cells(row: &str) -> Vec<String> {
    let plain = |cell: &str| {
        let mut out = Styled { text: String::new(), runs: vec![], prose: true };
        inline(&mut out, &mut 0, cell.trim());
        out.text
    };
    row.trim().trim_matches('|').split('|').map(plain).collect()
}

/// A table, in columns as wide as what they hold.
fn grid(out: &mut Styled, at: &mut i32, rows: &[Vec<String>]) {
    let count = rows.iter().map(Vec::len).max().unwrap_or(0);
    let wide: Vec<usize> = (0..count).map(|i| rows.iter().filter_map(|r| r.get(i)).map(|c| c.chars().count()).max().unwrap_or(0).min(60)).collect();
    let from = *at;
    // A table without headings has an empty first row.
    let bare = usize::from(rows[0].iter().all(String::is_empty));
    for (n, row) in rows.iter().enumerate().skip(bare) {
        let line: Vec<String> = wide.iter().enumerate().map(|(i, w)| format!("{:w$}", row.get(i).map_or("", String::as_str))).collect();
        let line = format!("{}\n", line.join("   ").trim_end());
        let start = *at;
        *at += line.chars().count() as i32;
        out.text.push_str(&line);
        if n == 0 {
            out.runs.push((start, *at, Look::Bold));
            let rule = format!("{}\n", "\u{2500}".repeat(wide.iter().sum::<usize>() + 3 * count.saturating_sub(1)));
            *at += rule.chars().count() as i32;
            out.text.push_str(&rule);
        }
    }
    out.runs.push((from, *at, Look::Code));
}

fn inline(out: &mut Styled, at: &mut i32, text: &str) {
    let mut rest = text;
    let mut last = ' ';
    while let Some(c) = rest.chars().next() {
        // Tags of HTML are for a browser; what stands between them is for the reader.
        if c == '<'
            && rest[1..].trim_start_matches('/').starts_with(|c: char| c.is_ascii_alphabetic())
            && let Some((tag, after)) = rest.split_once('>')
            && !tag[1..].contains(['<', ':'].as_slice()) | tag.contains('=')
        {
            rest = if out.text.is_empty() || out.text.ends_with('\n') { after.trim_start() } else { after };
            continue;
        }
        let pair = |mark: &str| rest.strip_prefix(mark).and_then(|r| r.split_once(mark)).filter(|(inside, _)| !inside.is_empty() && !inside.starts_with(' '));
        // Underscores inside a word are part of a name.
        let edge = !last.is_alphanumeric();
        let found = if let Some((inside, after)) = pair("`") {
            Some((inside.to_owned(), after, Look::Code))
        } else if let Some((inside, after)) = pair("**").or_else(|| pair("__").filter(|_| edge)) {
            Some((inside.to_owned(), after, Look::Bold))
        } else if let Some((inside, after)) = pair("*").or_else(|| pair("_").filter(|_| edge)) {
            Some((inside.to_owned(), after, Look::Italic))
        } else {
            let open = rest.strip_prefix("![").or_else(|| rest.strip_prefix('['));
            open.and_then(|r| r.split_once("](")).filter(|(label, _)| !label.contains(['[', ']'])).and_then(|(label, r)| Some((label.to_owned(), r.split_once(')')?.1, Look::Link)))
        };
        let start = *at;
        match found {
            Some((inside, after, look)) => {
                if matches!(look, Look::Bold | Look::Link) {
                    inline(out, at, &inside);
                } else {
                    out.text.push_str(&inside);
                    *at += inside.chars().count() as i32;
                }
                out.runs.push((start, *at, look));
                rest = after;
                last = 'x';
            }
            None => {
                out.text.push(c);
                *at += 1;
                rest = &rest[c.len_utf8()..];
                last = c;
            }
        }
    }
}

/// A read-only view of the text with its runs applied.
pub fn view(styled: &Styled) -> gtk::TextView {
    let buffer = gtk::TextBuffer::new(None);
    buffer.set_text(&styled.text);
    let table = buffer.tag_table();
    for (from, to, look) in &styled.runs {
        let name = format!("{look:?}");
        let tag = table.lookup(&name).unwrap_or_else(|| {
            let tag = gtk::TextTag::new(Some(&name));
            match *look {
                Look::Colour(r, g, b) => tag.set_foreground(Some(&format!("#{r:02x}{g:02x}{b:02x}"))),
                Look::Bold => tag.set_weight(700),
                Look::Italic => tag.set_style(pango::Style::Italic),
                Look::Code => tag.set_family(Some("monospace")),
                Look::Heading(n) => {
                    tag.set_weight(700);
                    tag.set_scale([1.7, 1.4, 1.2, 1.1, 1.0, 1.0][n as usize - 1]);
                    tag.set_pixels_above_lines(if n < 3 { 10 } else { 6 });
                }
                Look::Quote => {
                    tag.set_left_margin(40);
                    tag.set_style(pango::Style::Italic);
                }
                Look::Link => tag.set_underline(pango::Underline::Single),
            }
            table.add(&tag);
            tag
        });
        buffer.apply_tag(&tag, &buffer.iter_at_offset(*from), &buffer.iter_at_offset(*to));
    }
    let view = gtk::TextView::builder().buffer(&buffer).editable(false).cursor_visible(false).css_classes(if styled.prose { &["preview-text"][..] } else { &["preview-text", "monospace"] }.to_vec()).build();
    let (side, top) = if styled.prose { (28, 24) } else { (18, 14) };
    view.set_left_margin(side);
    view.set_right_margin(side);
    view.set_top_margin(top);
    view.set_bottom_margin(top);
    if styled.prose {
        view.set_wrap_mode(gtk::WrapMode::WordChar);
        view.set_pixels_inside_wrap(3);
        view.set_pixels_below_lines(3);
    }
    view
}

#[cfg(test)]
mod tests {
    use super::*;

    fn looks(s: &Styled) -> Vec<(String, Look)> {
        s.runs.iter().map(|(a, b, l)| (s.text.chars().skip(*a as usize).take((b - a) as usize).collect(), *l)).collect()
    }

    #[test]
    fn markdown_runs_land_on_their_words() {
        let s = markdown("# É title\n\nsome **bold** and\n`code` my_file_name\n- item [link](http://x)\n```\nraw *x*\n```\n");
        assert_eq!(s.text, "É title\n\nsome bold and code my_file_name\n  \u{2022} item link\nraw *x*\n");
        assert_eq!(markdown("- one\n  more\n- two\n\nend").text, "  \u{2022} one more\n  \u{2022} two\n\nend");
        assert_eq!(looks(&s), [
            ("É title\n".into(), Look::Heading(1)),
            ("bold".into(), Look::Bold),
            ("code".into(), Look::Code),
            ("link".into(), Look::Link),
            ("raw *x*\n".into(), Look::Code),
        ]);
    }

    #[test]
    fn code_keeps_every_character_and_cuts_long_lines() {
        let s = code("fn é() {} // hi\r\nlet x = 1;", "a.rs", "rs", true, &Cancel::default());
        assert_eq!(s.text, "fn é() {} // hi\nlet x = 1;");
        assert!(looks(&s).iter().any(|(t, _)| t.contains("// hi")));
        let long = "x".repeat(1_000_000);
        assert!(code(&long, "a", "", true, &Cancel::default()).text.len() < 3000);
        let table = markdown("a\n| Name | n |\n|---|:-:|\n| `tea` | 12 |\nend");
        assert_eq!(table.text, "a\nName   n\n\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\ntea    12\nend");
        assert_eq!(markdown("<h1 align=\"x\">Tea</h1> <kbd>A</kbd> 1 < 2 <http://a.b>").text, "Tea A 1 < 2 <http://a.b>");
        for odd in ["", "<", "<a", "|", "|\n--", "|\n|--|", "**", "[", "](", "`", "> ", "#", "_ _", "****", "- [ ]"] {
            markdown(odd);
        }
    }
}
