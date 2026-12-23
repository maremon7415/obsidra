//! Command lines with placeholders. File names always arrive as arguments of their own; where a shell reads the
//! line they are its positional parameters, so no name can turn into code.

use obsidra_core::mark;
use gtk::gio;
use gtk::prelude::*;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub const UNCLOSED: &str = mark!("A quotation mark or bracket is not closed.");
pub const EMPTY: &str = mark!("There is no command yet.");
pub const NEEDS_SHELL: &str = mark!("Signs such as | > * $ only mean something in a shell. Turn on “Run in a shell”, or put them in quotation marks.");
pub const UNSAFE: &str = mark!("Here a file name could be read as part of a script. Leave the placeholder out of the quoted script and hand it over after it.");

const CODES: &str = "fFuUdDnNickvm";
const SHELLS: [&str; 6] = ["sh", "bash", "dash", "zsh", "ksh", "busybox"];
/// Programs that take a line of code or a whole command line as one argument.
const READERS: [&str; 16] = ["eval", "su", "runuser", "ssh", "watch", "tmux", "screen", "script", "parallel", "perl", "ruby", "node", "php", "lua", "fish", "awk"];

/// What the placeholders stand for.
pub struct Values {
    pub files: Vec<PathBuf>,
    pub name: String,
    pub icon: String,
    pub desktop: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq)]
enum Piece {
    Text(String),
    Code(char),
}

type Word = Vec<Piece>;
type Lines = Result<Vec<Vec<OsString>>, &'static str>;

fn text(word: &Word) -> Option<&str> {
    match &word[..] {
        [] => Some(""),
        [Piece::Text(t)] => Some(t),
        _ => None,
    }
}

fn has_code(word: &Word) -> bool {
    word.iter().any(|p| matches!(p, Piece::Code(_)))
}

fn is_list(word: &Word) -> bool {
    matches!(&word[..], [Piece::Code('F' | 'U' | 'D' | 'N')])
}

fn base(program: &str) -> &str {
    program.rsplit('/').next().unwrap_or(program)
}

/// The words of a line, and whether it uses signs that only a shell understands.
fn words(line: &str) -> Result<(Vec<Word>, bool), &'static str> {
    let (mut all, mut word, mut quote, mut shell): (Vec<Word>, Option<Word>, Option<char>, bool) = (vec![], None, None, false);
    fn put(word: &mut Option<Word>, c: char) {
        let word = word.get_or_insert_default();
        match word.last_mut() {
            Some(Piece::Text(t)) => t.push(c),
            _ => word.push(Piece::Text(c.into())),
        }
    }
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (_, '%') => match chars.next_if(|n| *n == '%' || CODES.contains(*n)) {
                Some('%') | None => put(&mut word, '%'),
                Some(code) => word.get_or_insert_default().push(Piece::Code(code)),
            },
            (Some(q), _) if c == q => quote = None,
            (Some('"'), '\\') => match chars.next_if(|n| "\"\\$`".contains(*n)) {
                Some(n) => put(&mut word, n),
                None => put(&mut word, c),
            },
            (Some(q), _) => {
                shell |= q == '"' && "$`".contains(c);
                put(&mut word, c);
            }
            (None, '"' | '\'') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, '\\') => put(&mut word, chars.next().ok_or(UNCLOSED)?),
            (None, ' ' | '\t') => all.extend(word.take()),
            (None, _) => {
                shell |= "|&;<>()$`*?\n".contains(c) || (word.is_none() && "~#".contains(c));
                put(&mut word, c);
            }
        }
    }
    if quote.is_some() {
        return Err(UNCLOSED);
    }
    all.extend(word);
    // NAME=value in front of a program.
    shell |= all.first().is_some_and(|w| matches!(w.first(), Some(Piece::Text(t)) if t.split_once('=').is_some_and(|(n, _)| !n.contains('/'))));
    if all.is_empty() { Err(EMPTY) } else { Ok((all, shell)) }
}

impl Values {
    fn one(&self, code: char, file: Option<&PathBuf>) -> Option<OsString> {
        match code {
            'f' | 'F' => file.map(|f| f.into()),
            'u' | 'U' => file.map(|f| gio::File::for_path(f).uri().as_str().into()),
            'd' | 'D' => file.map(|f| f.parent().unwrap_or(f).into()),
            'n' | 'N' => file.map(|f| plain_name(f)),
            'c' => Some(self.name.clone().into()),
            'k' => self.desktop.as_ref().map(|d| d.into()),
            'i' => (!self.icon.is_empty()).then(|| self.icon.clone().into()),
            _ => None,
        }
    }

    fn list(&self, code: char) -> Vec<OsString> {
        self.files.iter().filter_map(|f| self.one(code, Some(f))).collect()
    }

    fn fill(&self, word: &Word, file: Option<&PathBuf>) -> Vec<OsString> {
        match &word[..] {
            [Piece::Code(code)] if is_list(word) => self.list(*code),
            [Piece::Code('i')] => self.one('i', None).map(|i| vec!["--icon".into(), i]).unwrap_or_default(),
            [Piece::Code(code)] => self.one(*code, file).into_iter().collect(),
            pieces => {
                let mut whole = OsString::new();
                for piece in pieces {
                    match piece {
                        Piece::Text(t) => whole.push(t),
                        Piece::Code(c) => whole.push(self.one(*c, file).unwrap_or_default()),
                    }
                }
                vec![whole]
            }
        }
    }

    /// The command lines to start: one, or one for each file when the line takes only one at a time.
    pub fn lines(&self, line: &str, shell: bool) -> Lines {
        let (words, wants_shell) = if shell { (vec![], true) } else { words(line)? };
        if shell && line.trim().is_empty() {
            return Err(EMPTY);
        }
        if wants_shell && !shell {
            return Err(NEEDS_SHELL);
        }
        let (mut single, mut list) = (false, false);
        if shell {
            script(line, &mut |code, _| {
                if "FUDN".contains(code) { list = true } else { single |= "fudn".contains(code) }
                String::new()
            })?;
        } else {
            for word in &words {
                if is_list(word) { list = true } else { single |= word.iter().any(|p| matches!(p, Piece::Code(c) if "fudnFUDN".contains(*c))) }
            }
        }
        let each: Vec<Option<&PathBuf>> = if single && !list && self.files.len() > 1 { self.files.iter().map(Some).collect() } else { vec![self.files.first()] };
        each.into_iter().map(|file| if shell { self.shell_line(line, file) } else { self.line(&words, file) }).collect()
    }

    /// As the desktop does with lines from other programs: a shell reads them when they need one.
    pub fn foreign_lines(&self, line: &str) -> Lines {
        let shell = words(line)?.1;
        self.lines(line, shell)
    }

    fn shell_line(&self, line: &str, file: Option<&PathBuf>) -> Result<Vec<OsString>, &'static str> {
        let mut out: Vec<OsString> = vec!["sh".into(), "-c".into()];
        let (code, values) = self.positional(line, 1, file)?;
        out.push(code.into());
        out.push("sh".into());
        out.extend(values);
        Ok(out)
    }

    fn line(&self, words: &[Word], file: Option<&PathBuf>) -> Result<Vec<OsString>, &'static str> {
        let mut out: Vec<OsString> = vec![];
        for (i, word) in words.iter().enumerate() {
            if !has_code(word) {
                out.extend(self.fill(word, file));
                continue;
            }
            if i == 0 {
                return Err(UNSAFE);
            }
            let before = &words[..i];
            let named = |w: &Word, names: &[&str]| text(w).is_some_and(|t| names.contains(&base(t)));
            let flag = before.last().and_then(text).unwrap_or("");
            let shell = before.iter().rposition(|w| named(w, &SHELLS)).filter(|at| before[at + 1..].iter().all(|w| text(w).is_some_and(|t| t.starts_with('-'))));
            if shell.is_some() && flag.starts_with('-') && !flag.starts_with("--") && flag.ends_with('c') {
                // sh -c SCRIPT NAME ARGUMENTS: ours go behind those that are there.
                let code: String = word.iter().map(|p| match p {
                    Piece::Text(t) => t.replace('%', "%%"),
                    Piece::Code(c) => format!("%{c}"),
                }).collect();
                if code.contains("$@") || code.contains("$*") || code.contains("$#") {
                    return Err(UNSAFE);
                }
                let mut rest: Vec<OsString> = vec![];
                for word in &words[i + 1..] {
                    rest.extend(self.fill(word, file));
                }
                if rest.is_empty() {
                    rest.push("sh".into());
                }
                let (code, values) = self.positional(&code, rest.len(), file)?;
                out.push(code.into());
                out.append(&mut rest);
                out.extend(values);
                return Ok(out);
            }
            let whole = word.len() == 1;
            let reader = before.iter().any(|w| named(w, &READERS) || text(w).is_some_and(|t| base(t).starts_with("python")));
            let takes_code = matches!(flag, "-c" | "-e" | "-E" | "-x" | "-r" | "--eval" | "--command" | "--execute" | "-command");
            let option_with_code = matches!(word.first(), Some(Piece::Text(t)) if ["--command=", "--eval=", "--execute=", "-e", "-c"].iter().any(|o| t.starts_with(o)));
            if (reader && (takes_code || !whole)) || (!whole && (takes_code || option_with_code)) {
                return Err(UNSAFE);
            }
            out.extend(self.fill(word, file));
        }
        Ok(out)
    }

    /// Turns the placeholders of a script into its parameters `first` and up.
    fn positional(&self, line: &str, first: usize, file: Option<&PathBuf>) -> Result<(String, Vec<OsString>), &'static str> {
        let mut values: Vec<OsString> = vec![];
        let done = script(line, &mut |code, quote| {
            let from = first + values.len();
            values.extend(if "FUDN".contains(code) { self.list(code) } else { self.one(code, file).into_iter().collect() });
            let all: Vec<String> = (from..first + values.len()).map(|n| format!("${{{n}}}")).collect();
            match quote {
                Quote::Double => all.join(" "),
                Quote::Single => format!("'\"{}\"'", all.join(" ")),
                Quote::Bare | Quote::Tick => all.iter().map(|v| format!("\"{v}\"")).collect::<Vec<_>>().join(" "),
            }
        })?;
        // A second reader would see the file names as text again.
        let mut names = line.split(|c: char| !(c.is_alphanumeric() || "-_".contains(c)));
        let nested = line.contains("<<") || names.any(|w| READERS[..9].contains(&w)) || (line.contains(" -c") && line.split(|c: char| !c.is_alphanumeric()).any(|w| SHELLS.contains(&w) || w.starts_with("python")));
        if nested && !values.is_empty() { Err(UNSAFE) } else { Ok((done, values)) }
    }
}

/// A name that no program takes for an option.
pub fn plain_name(path: &Path) -> OsString {
    let name = path.file_name().unwrap_or(path.as_os_str());
    if name.as_encoded_bytes().first() == Some(&b'-') { Path::new(".").join(name).into() } else { name.into() }
}

#[derive(Clone, Copy, PartialEq)]
enum Quote {
    Bare,
    Single,
    Double,
    Tick,
}

/// Walks a shell script and replaces its placeholders. Were the quoting ever misread, a value could be split at
/// its spaces, but as an expanded parameter it is still never code.
fn script(line: &str, value: &mut dyn FnMut(char, Quote) -> String) -> Result<String, &'static str> {
    let mut out = String::new();
    let mut stack = vec![Quote::Bare];
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        let now = *stack.last().expect("the first stays");
        match (now, c) {
            (_, '%') => match chars.next_if(|n| *n == '%' || CODES.contains(*n)) {
                Some('%') | None => out.push('%'),
                Some(code) => out.push_str(&value(code, now)),
            },
            (Quote::Single, _) => {
                if c == '\'' {
                    stack.pop();
                }
                out.push(c);
            }
            (_, '\\') if chars.peek() == Some(&'%') => {}
            (_, '\\') => {
                out.push(c);
                out.extend(chars.next());
            }
            _ => {
                match (now, c) {
                    (Quote::Double, '"') => _ = stack.pop(),
                    (_, '"') => stack.push(Quote::Double),
                    (Quote::Bare | Quote::Tick, '\'') => stack.push(Quote::Single),
                    (_, '`') => match stack.iter().rposition(|q| *q == Quote::Tick) {
                        Some(at) => stack.truncate(at),
                        None => stack.push(Quote::Tick),
                    },
                    (Quote::Double, '$') if chars.peek() == Some(&'(') => {
                        out.push(c);
                        out.extend(chars.next());
                        stack.push(Quote::Bare);
                        continue;
                    }
                    (Quote::Bare | Quote::Tick, '(') => stack.push(Quote::Bare),
                    (Quote::Bare, ')') if stack.len() > 1 => _ = stack.pop(),
                    _ => {}
                }
                out.push(c);
            }
        }
    }
    if stack.len() == 1 { Ok(out) } else { Err(UNCLOSED) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(files: &[&str]) -> Values {
        Values { files: files.iter().map(Into::into).collect(), name: "Name".into(), icon: "icon".into(), desktop: None }
    }

    fn lines(line: &str, files: &[&str]) -> Vec<Vec<String>> {
        values(files).foreign_lines(line).unwrap().into_iter().map(|l| l.into_iter().map(|w| w.into_string().unwrap()).collect()).collect()
    }

    #[test]
    fn placeholders_become_arguments() {
        assert_eq!(lines("a \"b c\" %F 100%%", &["/x y", "/z"]), [["a", "b c", "/x y", "/z", "100%"]]);
        assert_eq!(lines("a %f", &["/x", "/z"]), [["a", "/x"], ["a", "/z"]]);
        assert_eq!(lines("ghostty --working-directory=%F", &["/a b"]), [["ghostty", "--working-directory=/a b"]]);
        assert_eq!(lines("a %i %c %u %n %d", &["/p q/-r"]), [["a", "--icon", "icon", "Name", "file:///p%20q/-r", "./-r", "/p q"]]);
        assert_eq!(lines("a %f", &[]), [["a"]]);
        assert_eq!(values(&[]).foreign_lines("a 'b"), Err(UNCLOSED));
        assert_eq!(values(&[]).lines("a | b", false), Err(NEEDS_SHELL));
        assert_eq!(values(&[]).lines(" ", false), Err(EMPTY));
    }

    /// Whatever the quoting, a hostile name comes out as it went in and runs nothing.
    #[test]
    fn names_are_never_code() {
        let nasty = "/tmp/a'b\"c$(echo HACKED)`echo HACKED`;echo HACKED\n%f *";
        let run = |line: &str| -> String {
            let mut all = String::new();
            for argv in values(&[nasty]).foreign_lines(line).unwrap() {
                let out = std::process::Command::new(&argv[0]).args(&argv[1..]).output().unwrap();
                assert!(out.status.success(), "{line}: {}", String::from_utf8_lossy(&out.stderr));
                all.push_str(&String::from_utf8(out.stdout).unwrap());
            }
            all
        };
        for line in [
            "printf %%s %f",
            "printf %%s %f | cat",
            "printf %%s \"%f\" | cat",
            "printf %%s '%f' | cat",
            "sh -c \"printf %%s '%f'\"",
            "sh -c 'printf %%s \"%f\"'",
            "sh -c 'printf %%s %f'",
            "bash -c 'x=\"$(printf %%s \"%f\")\"; printf %%s \"$x\"'",
            "sh -c 'printf %%s %f' name",
            "sh -c 'printf %%s \"$1\"' name %f",
            "true && printf %%s %F",
        ] {
            assert_eq!(run(line), nasty, "{line}");
        }
        for line in ["sh -c %f", "bash -c \"%f\""] {
            let argv = values(&[nasty]).foreign_lines(line).unwrap().remove(0);
            assert_eq!(argv[2], "\"${1}\"");
        }
        for line in ["python3 -c \"print('%f')\"", "sh -c \"eval 'ls %f'\"", "xterm -e \"vim %f\"", "ssh host \"ls %f\"", "echo x; sh -c \"ls %f\"", "%f", "perl -e %f", "sh -c 'ls %f \"$@\"'"] {
            assert_eq!(values(&[nasty]).foreign_lines(line), Err(UNSAFE), "{line}");
        }
    }

    #[test]
    fn a_shell_gets_the_files_as_parameters() {
        let argv = values(&["/a", "/b"]).lines("cat %F > \"%d/all\"", true).unwrap();
        assert_eq!(argv, [["sh", "-c", "cat \"${1}\" \"${2}\" > \"${3}/all\"", "sh", "/a", "/b", "/"]]);
        assert_eq!(values(&["/a", "/b"]).lines("wc %f | cat", true).unwrap().len(), 2);
    }
}
