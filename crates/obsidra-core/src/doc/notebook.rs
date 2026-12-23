//! Notebooks (.ipynb): text, programs and what came out of them, one below the other. Nothing in them is run.

use super::html::{self, Files, Writer, escape};
use super::{Doc, Read, Trouble};
use serde_json::Value;
use std::fmt::Write;
use std::path::Path;

/// Of one output; a loop that prints can fill a file with it.
const MOST: usize = 100_000;

const STYLE: &str = "
    .run { color: #7a8583; font-size: 80%; margin-top: 14px; margin-bottom: 2px } pre { margin-top: 0; margin-bottom: 4px }
    .out { color: #4a5553; font-size: 88%; font-family: monospace; white-space: pre-wrap; margin: 2px 0 4px 14px }
    .bad { color: #b23b2a } .show { margin: 6px 0 8px 14px }";

pub fn read(path: &Path) -> Read<Doc> {
    let all: Value = serde_json::from_slice(&html::load(path, 256 << 20)?).map_err(|_| Trouble::Damaged)?;
    let sheets = all["worksheets"].as_array();
    let cells: Vec<&Value> = match all["cells"].as_array() {
        Some(cells) => cells.iter().collect(),
        // How they were written before 2015.
        None => sheets.ok_or(Trouble::Damaged)?.iter().filter_map(|s| s["cells"].as_array()).flatten().collect(),
    };
    let language = ["/metadata/language_info/name", "/metadata/kernelspec/language", "/metadata/language"].iter().find_map(|p| all.pointer(p)?.as_str()).unwrap_or("python").to_lowercase();
    let language: String = language.chars().filter(|c| c.is_alphanumeric() || "+#-".contains(*c)).collect();
    let mut writer = Writer::new("sans-serif", Files::Beside(path.parent().unwrap_or(Path::new("/")).into()));
    writer.sheet.add(html::MARKDOWN);
    writer.sheet.add(STYLE);
    for cell in cells {
        let page = page(cell, &language);
        writer.page(&html::tree(page.as_bytes(), false), "");
    }
    Ok(writer.doc.finish(path))
}

/// Long texts are kept as a list of lines.
fn text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Array(lines) => lines.iter().filter_map(Value::as_str).collect(),
        _ => String::new(),
    }
}

fn page(cell: &Value, language: &str) -> String {
    let source = Some(text(&cell["source"])).filter(|s| !s.is_empty()).unwrap_or_else(|| text(&cell["input"]));
    match cell["cell_type"].as_str() {
        Some("markdown") => {
            let mut source = source;
            // Pictures that were dropped into the text.
            for (name, kinds) in cell["attachments"].as_object().into_iter().flatten() {
                for (kind, data) in kinds.as_object().into_iter().flatten().take(1) {
                    source = source.replace(&format!("attachment:{name}"), &format!("data:{kind};base64,{}", text(data).replace(['\n', ' '], "")));
                }
            }
            html::flowing(&source)
        }
        Some("heading") => format!("<h{0}>{1}</h{0}>", cell["level"].as_u64().unwrap_or(1).clamp(1, 6), escape(&source)),
        Some("code") => {
            let count = [&cell["execution_count"], &cell["prompt_number"]].iter().find_map(|n| n.as_u64()).map_or(" ".into(), |n| n.to_string());
            let mut out = format!("<div class='run'>[{count}]</div>");
            if !source.trim().is_empty() {
                let _ = write!(out, "<pre><code class='language-{language}'>{}</code></pre>", escape(&source));
            }
            cell["outputs"].as_array().into_iter().flatten().take(1000).for_each(|o| output(o, &mut out));
            out
        }
        _ => format!("<div class='out'>{}</div>", escape(&source)),
    }
}

fn output(from: &Value, out: &mut String) {
    let data = if from["data"].is_object() { &from["data"] } else { from };
    let words = |text: String, class: &str, out: &mut String| {
        let text = plain(&text);
        if !text.trim().is_empty() {
            let _ = write!(out, "<div class='out {class}'>{}</div>", escape(text.trim_end()));
        }
    };
    if from["output_type"] == "error" || from["output_type"] == "pyerr" {
        let trace = text(&Value::Array(from["traceback"].as_array().into_iter().flatten().map(|l| Value::String(format!("{}\n", l.as_str().unwrap_or_default()))).collect()));
        let short = format!("{}: {}", text(&from["ename"]), text(&from["evalue"]));
        return words(if trace.trim().is_empty() { short } else { trace }, "bad", out);
    }
    for (name, kind) in [("image/png", "image/png"), ("image/jpeg", "image/jpeg"), ("image/gif", "image/gif"), ("png", "image/png"), ("jpeg", "image/jpeg")] {
        let picture = text(&data[name]);
        if !picture.is_empty() {
            let _ = write!(out, "<p class='show'><img src='data:{kind};base64,{}'></p>", picture.replace(['\n', '\'', ' '], ""));
            return;
        }
    }
    // shortcut: drawings as SVG and formulas show the text that comes with them, until pages can hold either.
    let (page, mark) = (text(&data["text/html"]), text(&data["text/markdown"]));
    if !page.is_empty() && page.len() < MOST * 20 && !page.contains("<script") {
        let _ = write!(out, "<div class='show'>{page}</div>");
    } else if !mark.is_empty() {
        let _ = write!(out, "<div class='show'>{}</div>", html::flowing(&mark));
    } else {
        let text = [&data["text/plain"], &data["text"]].iter().map(|t| text(t)).find(|t| !t.is_empty()).unwrap_or_default();
        words(text, if from["name"] == "stderr" { "bad" } else { "" }, out);
    }
}

/// Without the colours of a terminal, and of a line that was written over again and again only the last.
fn plain(text: &str) -> String {
    let mut out = String::new();
    for line in text.split_inclusive('\n') {
        if out.len() > MOST {
            out.push('…');
            break;
        }
        let line = line.trim_end_matches('\n').trim_end_matches('\r');
        let mut left = line.rsplit('\r').next().unwrap_or(line).chars().take(MOST).peekable();
        while let Some(c) = left.next() {
            if c == '\u{1b}' {
                if left.next_if_eq(&'[').is_some() {
                    while left.next().is_some_and(|c| !c.is_ascii_alphabetic()) {}
                }
            } else if !c.is_control() || c == '\t' {
                out.push(c);
            }
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_text(text: &str) -> Read<Doc> {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("a.ipynb");
        std::fs::write(&path, text).unwrap();
        read(&path)
    }

    #[test]
    fn notebooks() {
        let doc = read_text(r##"{"metadata":{"language_info":{"name":"python"}},"cells":[
            {"cell_type":"markdown","source":["# Tides\n","Some *text*"]},
            {"cell_type":"code","execution_count":3,"source":"a = 1\nprint('<b>')","outputs":[
                {"output_type":"stream","name":"stdout","text":["10%\r20%\r30%\n","\u001b[31mred\u001b[0m\n"]},
                {"output_type":"display_data","data":{"image/png":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==","text/plain":"<Figure>"}},
                {"output_type":"execute_result","data":{"text/html":"<table><tr><td>7</td></tr></table>","text/plain":"7"}},
                {"output_type":"error","ename":"E","evalue":"no","traceback":[]}]}]}"##).unwrap();
        let texts: Vec<&str> = doc.paras.iter().map(|p| p.text.as_str()).collect();
        for want in ["Tides", "Some text", "[3]", "a = 1", "print('<b>')", "7", "E: no"] {
            assert!(texts.contains(&want), "{want}: {texts:?}");
        }
        assert!(texts.iter().any(|t| t.contains("30%") && t.contains("red") && !t.contains("20%") && !t.contains("31m")), "{texts:?}");
        assert_eq!(doc.paras.iter().find(|p| p.text == "a = 1").unwrap().code.as_deref(), Some("python"));
        assert!(read_text(r#"{"worksheets":[{"cells":[{"cell_type":"code","input":"x","prompt_number":1,"outputs":[]}]}]}"#).is_ok());
        for bad in ["", "{", "[]", "{\"cells\":5}", &"[".repeat(100_000)] {
            assert!(read_text(bad).is_err());
        }
        assert!(read_text(r#"{"cells":[1,{"cell_type":"code","outputs":[null,{"data":[]}]},{"cell_type":"markdown","attachments":{"a":3}}]}"#).is_ok());
    }
}
