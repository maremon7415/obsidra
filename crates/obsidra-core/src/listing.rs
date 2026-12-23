//! A table written to a file: plain text, CSV, or a web page.

use crate::lang;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    Text,
    Csv,
    Html,
}

/// A name as long as this does not push the columns of all the others to the right.
const WIDE: usize = 60;

pub fn write(form: Form, title: &str, head: &[&str], rows: &[Vec<String>]) -> String {
    match form {
        Form::Text => text(head, rows),
        Form::Csv => {
            // The mark in front tells spreadsheets that this is Unicode.
            let mut out = String::from("\u{feff}");
            let head: Vec<String> = head.iter().map(|h| h.to_string()).collect();
            for row in std::iter::once(&head).chain(rows) {
                out += &row.iter().map(|c| csv(c)).collect::<Vec<_>>().join(",");
                out += "\r\n";
            }
            out
        }
        Form::Html => html(title, head, rows),
    }
}

/// A name can hold a line break, and a table of lines can not.
fn flat(cell: &str) -> String {
    cell.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

fn text(head: &[&str], rows: &[Vec<String>]) -> String {
    let rows: Vec<Vec<String>> = rows.iter().map(|r| r.iter().map(|c| flat(c)).collect()).collect();
    let wide = |i: usize| rows.iter().filter_map(|r| r.get(i)).map(|c| c.chars().count()).chain([head[i].chars().count()]).max().unwrap_or(0).min(WIDE);
    let widths: Vec<usize> = (0..head.len()).map(wide).collect();
    let line = |cells: &mut dyn Iterator<Item = &str>| {
        let line: String = cells.zip(&widths).map(|(c, w)| format!("{c:w$}  ")).collect();
        line.trim_end().to_owned() + "\n"
    };
    let mut out = String::new();
    // A list of names alone needs no heading.
    if head.len() > 1 {
        out += &line(&mut head.iter().copied());
        out += &"-".repeat(widths.iter().map(|w| w + 2).sum::<usize>() - 2);
        out.push('\n');
    }
    rows.iter().for_each(|r| out += &line(&mut r.iter().map(String::as_str)));
    out
}

fn csv(cell: &str) -> String {
    // A spreadsheet would run a name like "=cmd()" as a formula.
    let guard = if cell.starts_with(['=', '+', '-', '@', '\t', '\r']) { "'" } else { "" };
    if guard.is_empty() && !cell.contains(['"', ',', ';', '\n', '\r']) {
        return cell.into();
    }
    format!("\"{guard}{}\"", cell.replace('"', "\"\""))
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn html(title: &str, head: &[&str], rows: &[Vec<String>]) -> String {
    let title = escape(title);
    let speaks = lang::html();
    let mut out = format!(
        "<!DOCTYPE html>\n<html{speaks}>\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width\">\n<title>{title}</title>\n<style>\n\
         :root {{ color-scheme: light dark; }}\nbody {{ font: 15px/1.5 system-ui, sans-serif; margin: 2rem; }}\nh1 {{ font-size: 1.4rem; }}\n\
         table {{ border-collapse: collapse; }}\nth, td {{ text-align: start; padding: .3rem 1.2rem .3rem 0; border-bottom: 1px solid #8884; vertical-align: top; overflow-wrap: anywhere; }}\n\
         </style>\n</head>\n<body>\n<h1>{title}</h1>\n<table>\n<thead><tr>"
    );
    head.iter().for_each(|h| out += &format!("<th>{}</th>", escape(h)));
    out += "</tr></thead>\n<tbody>\n";
    for row in rows {
        out += "<tr>";
        row.iter().for_each(|c| out += &format!("<td>{}</td>", escape(c)));
        out += "</tr>\n";
    }
    out + "</tbody>\n</table>\n</body>\n</html>\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_mean_trouble() {
        let rows = [["a, \"b\"", "1"], ["=cmd()", "2"], ["<i>\nx", "3"]].map(|r| r.map(String::from).to_vec());
        let made = |form| write(form, "A & B", &["Name", "Size"], &rows);
        assert_eq!(made(Form::Csv), "\u{feff}Name,Size\r\n\"a, \"\"b\"\"\",1\r\n\"'=cmd()\",2\r\n\"<i>\nx\",3\r\n");
        assert_eq!(made(Form::Text), "Name    Size\n------------\na, \"b\"  1\n=cmd()  2\n<i> x   3\n");
        let page = made(Form::Html);
        assert!(page.contains("<h1>A &amp; B</h1>") && page.contains("<td>&lt;i&gt;\nx</td><td>3</td>"));
        assert_eq!(write(Form::Text, "", &["Name"], &[vec!["x".into()]]), "x\n");
    }
}
