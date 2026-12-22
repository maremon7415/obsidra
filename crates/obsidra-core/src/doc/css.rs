//! As much of CSS as books and saved pages need: colours, sizes, weights, margins, and rules that
//! name an element, a class or an id, below another if they like.

use super::Rgb;
use super::dml;
use super::markup::Node;
use std::collections::HashMap;

/// "a: b; c: d" as pairs.
pub fn pairs(text: &str) -> Vec<(&str, &str)> {
    // A ";" inside brackets belongs to the value, as in "url(data:image/png;base64,…)".
    let mut out = vec![];
    let (mut depth, mut start) = (0usize, 0);
    let mut one = |s: &'_ str, from: usize, to: usize| if let Some((name, value)) = s[from..to].split_once(':') {
        let at = |t: &str| t.as_ptr() as usize - s.as_ptr() as usize;
        let (name, value) = (name.trim(), value.trim().trim_end_matches("!important").trim_end());
        out.push((at(name), name.len(), at(value), value.len()));
    };
    for (i, b) in text.bytes().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b';' if depth == 0 => {
                one(text, start, i);
                start = i + 1;
            }
            _ => {}
        }
    }
    one(text, start, text.len());
    out.into_iter().take(200).map(|(a, n, b, m)| (&text[a..a + n], &text[b..b + m])).collect()
}

/// In points. `em` is the size of the letters around it, `whole` what 100% means.
pub fn length(text: &str, em: f32, whole: f32) -> Option<f32> {
    let text = text.trim();
    let end = text.find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+'))).unwrap_or(text.len());
    let n: f32 = text[..end].parse().ok()?;
    let k = match text[end..].trim() {
        "px" | "" => 0.75,
        "pt" => 1.0,
        "em" => em,
        "rem" => 12.0,
        "ex" | "ch" => em / 2.0,
        "in" => 72.0,
        "cm" => 28.3465,
        "mm" => 2.83465,
        "pc" => 12.0,
        "%" => whole / 100.0,
        _ => return None,
    };
    Some(n * k).filter(|n| n.is_finite() && n.abs() < 100_000.0)
}

pub fn colour(text: &str) -> Option<Rgb> {
    let text = text.trim();
    // Drawings of old Word documents add the number of a colour in brackets.
    let text = text.split(" [").next().unwrap_or(text);
    if text.starts_with('#') {
        return match text.len() {
            5 => dml::hex(text.get(..4)?),
            9 => dml::hex(text.get(..7)?),
            _ => dml::hex(text),
        };
    }
    if let Some(inside) = text.strip_prefix("rgb").map(|t| t.trim_start_matches('a').trim_start_matches('(').trim_end_matches(')')) {
        let mut parts = inside.split([',', ' ', '/']).filter(|p| !p.is_empty());
        let mut one = || {
            let p = parts.next()?;
            Some(match p.strip_suffix('%') { Some(n) => n.parse::<f32>().ok()? * 2.55, None => p.parse::<f32>().ok()? }.clamp(0.0, 255.0))
        };
        let c = [one()? as u8, one()? as u8, one()? as u8];
        let solid = parts.next().and_then(|a| a.parse::<f32>().ok()).unwrap_or(1.0);
        return (solid > 0.0).then(|| c.map(|v| (v as f32 * solid.min(1.0) + 255.0 * (1.0 - solid.min(1.0))) as u8));
    }
    dml::named(text)
}

/// One step of a selector: "p.note#x".
#[derive(Clone, Debug, Default, PartialEq)]
struct Part {
    tag: String,
    id: String,
    classes: Vec<String>,
}

impl Part {
    fn read(text: &str) -> Option<Part> {
        // States and attributes are not known here: better no rule than one for everything.
        if text.contains([':', '[', '>', '+', '~']) {
            return None;
        }
        let mut out = Part::default();
        let mut rest = text;
        while !rest.is_empty() {
            let kind = rest.as_bytes()[0];
            let body = if matches!(kind, b'.' | b'#') { &rest[1..] } else { rest };
            let end = body.find(['.', '#']).unwrap_or(body.len());
            let word = body[..end].to_owned();
            match kind {
                b'.' => out.classes.push(word),
                b'#' => out.id = word,
                _ if word == "*" => {}
                _ => out.tag = word.to_lowercase(),
            }
            rest = &body[end..];
        }
        Some(out)
    }

    fn fits(&self, node: &Node) -> bool {
        (self.tag.is_empty() || *self.tag == *node.name)
            && (self.id.is_empty() || node.attr("id") == Some(&self.id))
            && (self.classes.is_empty() || node.attr("class").is_some_and(|c| self.classes.iter().all(|w| c.split_whitespace().any(|h| h == w))))
    }
}

struct Rule {
    parts: Vec<Part>,
    weight: (usize, usize, usize),
    says: std::rc::Rc<str>,
}

/// The rules of a page, found by what the last part of their selector names.
#[derive(Default)]
pub struct Sheet {
    rules: Vec<Rule>,
    by: HashMap<String, Vec<usize>>,
}

impl Sheet {
    pub fn add(&mut self, text: &str) {
        let mut clean = String::with_capacity(text.len());
        let mut rest = text;
        while let Some((before, after)) = rest.split_once("/*") {
            clean += before;
            rest = after.split_once("*/").map_or("", |r| r.1);
        }
        clean += rest;
        let mut rest = clean.as_str();
        while let Some((heads, after)) = rest.split_once('{') {
            let heads = heads.rsplit([';', '}']).next().unwrap_or(heads).trim();
            if heads.starts_with('@') {
                // Rules for screens count; those for print, fonts and movement don't.
                let mut depth = 1;
                let end = after.bytes().position(|b| {
                    depth += match b { b'{' => 1, b'}' => -1, _ => 0 };
                    depth == 0
                }).unwrap_or(after.len());
                rest = after.get(end + 1..).unwrap_or("");
                continue;
            }
            let (body, next) = after.split_once('}').unwrap_or((after, ""));
            rest = next;
            let says: std::rc::Rc<str> = body.trim().into();
            for head in heads.split(',').take(50) {
                let Some(parts) = head.split_whitespace().take(8).map(Part::read).collect::<Option<Vec<_>>>().filter(|p| !p.is_empty()) else { continue };
                if self.rules.len() >= 20_000 {
                    return;
                }
                let weight = (parts.iter().filter(|p| !p.id.is_empty()).count(), parts.iter().map(|p| p.classes.len()).sum(), parts.iter().filter(|p| !p.tag.is_empty()).count());
                let last = parts.last().expect("not empty");
                let key = if !last.id.is_empty() { format!("#{}", last.id) } else if let Some(c) = last.classes.first() { format!(".{c}") } else { last.tag.clone() };
                self.by.entry(key).or_default().push(self.rules.len());
                self.rules.push(Rule { parts, weight, says: says.clone() });
            }
        }
    }

    /// What is said about an element, the weightiest last. `above` are the elements around it, outermost first.
    pub fn says(&self, node: &Node, above: &[&Node]) -> Vec<std::rc::Rc<str>> {
        if self.rules.is_empty() {
            return vec![];
        }
        let classes = node.attr("class").unwrap_or_default().split_whitespace().map(|c| format!(".{c}"));
        let keys = [String::new(), node.name.to_string()].into_iter().chain(node.attr("id").map(|i| format!("#{i}"))).chain(classes);
        let mut found: Vec<usize> = keys.filter_map(|k| self.by.get(&k)).flatten().copied().filter(|&i| {
            let parts = &self.rules[i].parts;
            let (last, before) = parts.split_last().expect("not empty");
            let mut around = above.iter().rev();
            last.fits(node) && before.iter().rev().all(|p| around.any(|n| p.fits(n)))
        }).collect();
        found.sort_by_key(|&i| (self.rules[i].weight, i));
        found.dedup();
        found.into_iter().map(|i| self.rules[i].says.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::markup::Markup;

    #[test]
    fn rules_and_values() {
        let mut sheet = Sheet::default();
        sheet.add("@import 'x'; /* p{} */ p { a: 1 } @media print { p { a: 9 } } .n p, #x{a:2} div .n p{a:3} a:hover{a:4} p.q{");
        let tree = Markup::new("<div class='n m'><p id='x'/></div>".as_bytes()).root();
        let says = |above: &[&Node]| sheet.says(&tree.kids[0], above).iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(says(&[&tree]), ["a: 1", "a:2", "a:2"]);
        assert_eq!(pairs("a:b;c : url(x;y) ;d"), [("a", "b"), ("c", "url(x;y)")]);
        assert_eq!((length("1.5em", 10.0, 0.0), length("50%", 1.0, 200.0), length("auto", 1.0, 1.0)), (Some(15.0), Some(100.0), None));
        assert_eq!((colour("rgb(1, 2,3)"), colour("#fff"), colour("rgba(0,0,0,0)"), colour("Teal")), (Some([1, 2, 3]), Some([255; 3]), None, Some([0, 128, 128])));
        for odd in ["", "é", "#é12", "#12é", "rgb", "#12345é789"] {
            colour(odd);
            length(odd, 1.0, 1.0);
        }
        Sheet::default().add("}{}{{}@{");
    }
}
