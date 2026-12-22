//! Which language a file is written in, and its colours: for the editor, the quick look and the thumbnails.

use std::sync::LazyLock;
use syntect::highlighting::{Color, HighlightIterator, HighlightState, Highlighter, ScopeSelectors, StyleModifier, Theme, ThemeItem, ThemeSettings};
use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};

static SET: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);

/// A minified file can be one line of a megabyte, which no grammar enjoys. Longer lines stay plain.
const LINE: usize = 2000;

pub const COMMENT: u8 = 1;
pub const STRING: u8 = 2;

/// Our own few colours, taken from the sheen: on a light ground, on a dark one, and what they are for.
const COLOURS: [(u32, u32, &str); 7] = [
    (0x74807d, 0x7d8985, "comment, punctuation.definition.comment"),
    (0x4f6b20, 0xb4d175, "string, constant.character, markup.inserted"),
    (0x855a0c, 0xe8bd6a, "constant.numeric, constant.language, constant.other"),
    (0x74479a, 0xc8a4e4, "keyword, storage, markup.deleted"),
    (0x1c7564, 0x74d3bf, "entity.name.function, support.function, variable.function"),
    (0x285f97, 0x8dc0f0, "entity.name.type, entity.name.class, support.type, support.class, entity.name.tag"),
    (0xa63f24, 0xf0937a, "entity.other.attribute-name, variable.parameter, markup.heading"),
];

/// How many kinds of words have a colour. They are counted from 1; 0 is plain text.
pub const KINDS: u8 = COLOURS.len() as u8;

/// Red, green and blue of a kind of word.
pub fn colour(kind: u8, dark: bool) -> (u8, u8, u8) {
    let (light, on_dark, _) = COLOURS[usize::from(kind.clamp(1, KINDS)) - 1];
    let c = if dark { on_dark } else { light };
    ((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

/// Its "colours" are only the number of the kind of word, so that one pass serves light and dark.
static THEME: LazyLock<Theme> = LazyLock::new(|| {
    let number = |r: usize| Some(Color { r: r as u8, g: 0, b: 0, a: 255 });
    let item = |(i, (_, _, scopes)): (usize, &(u32, u32, &str))| ThemeItem {
        scope: scopes.parse::<ScopeSelectors>().expect("valid scopes"),
        style: StyleModifier { foreground: number(i + 1), ..Default::default() },
    };
    Theme { settings: ThemeSettings { foreground: number(0), ..Default::default() }, scopes: COLOURS.iter().enumerate().map(item).collect(), ..Default::default() }
});
static HIGHLIGHTER: LazyLock<Highlighter> = LazyLock::new(|| Highlighter::new(&THEME));

pub type Language = &'static SyntaxReference;

/// By the name of the file, else by its first line. Reads the grammars the first time, so not on the interface thread.
pub fn find(name: &str, first_line: &str) -> Option<Language> {
    let ext = name.rsplit_once('.').map_or("", |(_, e)| e).to_lowercase();
    // Common names that look like others.
    let alias = match ext.as_str() {
        "mjs" | "cjs" => "js",
        "mts" | "cts" => "ts",
        "conf" | "cfg" | "desktop" | "service" | "timer" | "socket" | "mount" | "target" | "properties" | "editorconfig" => "ini",
        "zsh" | "fish" | "pkgbuild" | "ebuild" => "sh",
        "svg" | "ui" | "policy" | "plist" => "xml",
        "jsonc" | "json5" | "webmanifest" | "ipynb" | "geojson" => "json",
        "kts" => "kt",
        e => e,
    };
    let known = if name.to_lowercase().starts_with(".env") { SET.find_syntax_by_name("DotENV") } else { None };
    known
        .or_else(|| SET.find_syntax_by_extension(name))
        .or_else(|| SET.find_syntax_by_extension(alias))
        .or_else(|| if name == "PKGBUILD" { SET.find_syntax_by_extension("sh") } else { None })
        .or_else(|| SET.find_syntax_by_first_line(first_line.get(..LINE).unwrap_or(first_line)))
        .filter(|s| s.name != "Plain Text")
}

/// Where a line begins: inside a comment, a string, or nothing at all.
#[derive(Clone)]
pub struct State(ParseState, HighlightState);

impl State {
    pub fn new(language: Language) -> Self {
        State(ParseState::new(language), HighlightState::new(&HIGHLIGHTER, ScopeStack::new()))
    }

    /// The coloured words of the next line, as characters from and to and the kind. `line` has no line end; it comes back the same.
    pub fn line(&mut self, line: &mut String) -> Vec<(u32, u32, u8)> {
        let mut out: Vec<(u32, u32, u8)> = vec![];
        if line.len() > LINE {
            return out;
        }
        line.push('\n');
        if let Ok(ops) = self.0.parse_line(line, &SET) {
            let mut at = 0;
            for (style, part) in HighlightIterator::new(&mut self.1, &ops, line, &HIGHLIGHTER) {
                // The line end is not on the screen.
                let end = at + part.trim_end_matches('\n').chars().count() as u32;
                let kind = style.foreground.r;
                if kind > 0 && !part.trim().is_empty() {
                    match out.last_mut() {
                        Some(last) if last.1 == at && last.2 == kind => last.1 = end,
                        _ => out.push((at, end, kind)),
                    }
                }
                at = end;
            }
        }
        line.pop();
        out
    }
}

/// What stands before and after a line to switch it off.
pub fn comment(language: &str) -> Option<(&'static str, &'static str)> {
    Some(match language {
        "Rust" | "C" | "C++" | "C#" | "Java" | "JavaScript" | "JavaScript (Babel)" | "TypeScript" | "TypeScriptReact" | "Go" | "Kotlin" | "Swift" | "Dart" | "Scala" | "PHP" | "PHP Source" | "Objective-C" | "Objective-C++" | "Groovy" | "D" | "Zig" | "Sass" | "SCSS" | "Less" | "GLSL" | "Protocol Buffer" | "JSON" | "Solidity" | "Vue Component" | "Verilog" | "SystemVerilog" => ("//", ""),
        "CSS" => ("/*", "*/"),
        "HTML" | "XML" | "Markdown" | "Svelte" | "HTML (Rails)" => ("<!--", "-->"),
        "SQL" | "Lua" | "Haskell" | "Elm" | "Ada" | "VHDL" | "AppleScript" => ("--", ""),
        "LaTeX" | "TeX" | "Erlang" | "MATLAB" | "Prolog" => ("%", ""),
        "Lisp" | "Clojure" | "Scheme" | "Racket" | "Assembly (x86_64)" | "Assembly" => (";", ""),
        "VimL" => ("\"", ""),
        "Batch File" => ("rem", ""),
        "Plain Text" | "" => return None,
        // Shells, Python, Ruby, YAML, TOML, INI, Makefiles, Dockerfiles, .env and most settings.
        _ => ("#", ""),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_files_have_a_language() {
        for (file, name) in [("a.rs", "Rust"), ("a.ts", "TypeScript"), ("a.toml", "TOML"), (".env", "DotENV"), (".env.local", "DotENV"), ("Dockerfile", "Dockerfile"), ("Makefile", "Makefile"), ("a.py", "Python"), ("a.json", "JSON"), ("a.yml", "YAML"), ("a.fish", "Bourne Again Shell (bash)"), ("a.kt", "Kotlin")] {
            assert_eq!(find(file, "").map(|l| l.name.as_str()), Some(name), "{file}");
        }
        for file in ["a.conf", "a.service", "PKGBUILD", "a.sql", "a.go", "a.vue", "a.css", "CMakeLists.txt", "a.lua", "a.nix", "a.tsx", "a.svg"] {
            assert!(find(file, "").is_some(), "{file}");
        }
        assert_eq!(find("run", "#!/usr/bin/env python3").unwrap().name, "Python");
        assert!(find("notes.txt", "hello").is_none());
    }

    #[test]
    fn words_get_their_kind() {
        let mut state = State::new(find("a.rs", "").unwrap());
        let mut line = "let é = \"x\"; // hi".to_owned();
        let runs = state.line(&mut line);
        assert_eq!(line, "let é = \"x\"; // hi");
        assert!(runs.contains(&(8, 11, STRING)) && runs.contains(&(13, 18, COMMENT)), "{runs:?}");
        // A comment goes on over the end of the line.
        state.line(&mut "/* a".into());
        assert_eq!(state.line(&mut "b".into()), [(0, 1, COMMENT)]);
        assert!(state.line(&mut "x".repeat(1 << 20)).is_empty());
    }
}
