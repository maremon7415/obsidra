//! Finds values nobody should read over the user's shoulder: in `.env` files all of them, elsewhere those whose key says so.

use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hide {
    Nothing,
    /// Values of keys such as "password".
    Named,
    Every,
}

/// By the name of the file. Code is left alone: `token = lexer.next()` is no secret.
pub fn hides(name: &str) -> Hide {
    let name = name.to_lowercase();
    let ending = name.rsplit_once('.').map_or("", |(_, e)| e);
    if name == ".env" || name.starts_with(".env.") || ending == "env" || name == ".envrc" || name == ".pgpass" {
        return Hide::Every;
    }
    let settings = ["json", "json5", "jsonc", "yaml", "yml", "toml", "ini", "conf", "cfg", "config", "properties", "tfvars", "xml", "cnf", "nmconnection", "ovpn", "pem", "key", "service", "txt", "log"];
    let known = [".npmrc", ".netrc", ".pypirc", ".my.cnf", ".s3cfg", ".boto", ".git-credentials", "credentials", "config", ".yarnrc", "id_rsa", "id_ed25519", "id_ecdsa"];
    if settings.contains(&ending) || known.contains(&name.as_str()) { Hide::Named } else { Hide::Nothing }
}

/// "dbPassword", "API_KEY", "aws-secret-access-key", but not "tokenizer" or "key".
pub fn is_secret(key: &str) -> bool {
    let mut words: Vec<String> = vec![String::new()];
    let mut last = ' ';
    for c in key.chars().take(200) {
        if !c.is_alphanumeric() || (c.is_uppercase() && last.is_lowercase()) {
            words.push(String::new());
        }
        if c.is_alphanumeric() {
            words.last_mut().expect("never empty").extend(c.to_lowercase());
        }
        last = c;
    }
    words.retain(|w| !w.is_empty());
    let one = ["password", "passwd", "passwort", "pwd", "pass", "passphrase", "passcode", "secret", "secrets", "token", "apikey", "credential", "credentials", "psk", "privatekey", "accesskey", "secretkey", "authtoken", "auth"];
    let two = [("api", "key"), ("private", "key"), ("access", "key"), ("secret", "key"), ("encryption", "key"), ("signing", "key"), ("client", "secret"), ("account", "key"), ("master", "key"), ("app", "key"), ("license", "key")];
    // What comes last says what it is: "token_type" and "password_min_length" hold no secret.
    let said = ["type", "length", "count", "url", "uri", "file", "path", "expiry", "expires", "ttl", "enabled", "required", "policy", "field", "name", "limit", "min", "max", "id", "endpoint", "timeout", "prompt", "method", "algorithm"];
    !words.last().is_some_and(|w| said.contains(&w.as_str())) && (words.iter().any(|w| one.contains(&w.as_str())) || words.windows(2).any(|w| two.contains(&(w[0].as_str(), w[1].as_str()))))
}

/// Goes through the lines of a file from the top, or from some lines above the ones on the screen.
pub struct Finder {
    hide: Hide,
    /// Inside a value that goes on over several lines: the quote that ends it.
    quote: Option<char>,
    /// Inside a private key.
    key: bool,
    /// Below a "password: |" that stands this far in.
    block: Option<usize>,
}

impl Finder {
    pub fn new(hide: Hide) -> Self {
        Finder { hide, quote: None, key: false, block: None }
    }

    /// The bytes of the next line to hide, in order. Minified files have many secrets in one line.
    pub fn next(&mut self, line: &str) -> Vec<Range<usize>> {
        let mut found = self.look(line);
        found.sort_by_key(|r| r.start);
        found.dedup_by(|b, a| b.start <= a.end && { a.end = a.end.max(b.end); true });
        found
    }

    fn look(&mut self, line: &str) -> Vec<Range<usize>> {
        if self.hide == Hide::Nothing {
            return vec![];
        }
        let line = line.trim_end();
        let start = line.len() - line.trim_start().len();
        let whole: Vec<_> = (start < line.len()).then_some(start..line.len()).into_iter().collect();
        if let Some(quote) = self.quote {
            let end = closing(line, 0, quote);
            if end.is_some() {
                self.quote = None;
            }
            let end = end.unwrap_or(line.len());
            return (end > 0).then_some(0..end).into_iter().collect();
        }
        if self.key {
            self.key = !line.contains("-----END");
            return if self.key { whole } else { vec![] };
        }
        if line.trim_start().starts_with("-----BEGIN") && line.contains("PRIVATE KEY") {
            self.key = true;
            return vec![];
        }
        if let Some(depth) = self.block {
            if start > depth || start == line.len() {
                return whole;
            }
            self.block = None;
        }
        let comment = line[start..].starts_with(['#', ';']) || line[start..].starts_with("//");
        if self.hide == Hide::Every {
            // A setting that is switched off is still a secret.
            let body = line[start..].trim_start_matches(['#', ' ']);
            let from = line.len() - body.len();
            let Some((key, _)) = body.split_once('=') else { return vec![] };
            if comment && key.trim().contains(' ') && !key.trim().starts_with("export ") {
                return vec![];
            }
            return self.value(line, from + key.len() + 1, true).into_iter().collect();
        }
        self.named(line, start)
    }

    /// The value that starts at or after `from`.
    fn value(&mut self, line: &str, from: usize, env: bool) -> Option<Range<usize>> {
        let from = from + (line[from..].len() - line[from..].trim_start().len());
        let first = line[from..].chars().next()?;
        if matches!(first, '"' | '\'' | '`') {
            let inside = from + 1;
            return match closing(line, inside, first) {
                Some(end) => (end > inside).then_some(inside..end),
                None => {
                    self.quote = env.then_some(first);
                    (inside < line.len()).then_some(inside..line.len())
                }
            };
        }
        let end = if env { line[from..].find(" #").map_or(line.len(), |i| from + i) } else { line[from..].find([',', '}', ']']).filter(|_| line.contains(['{', '['])).map_or(line.len(), |i| from + i) };
        let value = line[from..end].trim_end().trim_end_matches(if env { '\0' } else { ',' });
        (!value.is_empty()).then_some(from..from + value.len())
    }

    fn named(&mut self, line: &str, start: usize) -> Vec<Range<usize>> {
        let body = &line[start..];
        let mut out = vec![];
        // "machine x login y password z"
        if let Some(at) = body.find("password ").filter(|_| body.starts_with("machine ") || body.starts_with("password ")) {
            let from = start + at + 9;
            let end = from + line[from..].find(' ').unwrap_or(line.len() - from);
            return (end > from).then_some(from..end).into_iter().collect();
        }
        // <password>value</password>
        for (at, _) in line.match_indices('<') {
            if let Some((name, rest)) = line[at + 1..].split_once('>')
                && is_secret(name.split(' ').next().unwrap_or_default())
            {
                let from = line.len() - rest.len();
                let end = rest.find('<').map_or(line.len(), |i| from + i);
                if end > from && !name.starts_with('/') {
                    out.push(from..end);
                }
            }
        }
        // https://name:secret@host
        for (at, _) in line.match_indices("://") {
            let rest = &line[at + 3..];
            let user = &rest[..rest.find(['/', ' ', '"', '\'', '?']).unwrap_or(rest.len())];
            if let Some((name, _)) = user.rsplit_once('@')
                && let Some((who, secret)) = name.split_once(':')
                && !secret.is_empty()
            {
                let from = at + 3 + who.len() + 1;
                out.push(from..from + secret.len());
            }
        }
        // Keys and what stands behind them.
        let mut at = start;
        while let Some(sign) = line[at..].find([':', '=']).map(|i| at + i) {
            let key = line[at..sign].trim_end().trim_end_matches(['"', '\'']);
            let key = &key[key.rfind(['"', '\'', '{', ',', ' ', '#']).map_or(0, |i| i + 1)..];
            at = sign + 1;
            if !is_secret(key) {
                continue;
            }
            let rest = line[at..].trim();
            if matches!(rest, "|" | ">" | "|-" | ">-" | "|+" | ">+") {
                self.block = Some(start);
                break;
            }
            // Another level, or no value at all.
            let word = rest.split([',', '}', ']']).next().unwrap_or_default().trim();
            if rest.starts_with(['{', '[']) || matches!(word, "" | "null" | "true" | "false") {
                continue;
            }
            if let Some(value) = self.value(line, at, false) {
                at = value.end;
                out.push(value);
            }
        }
        out
    }
}

/// Where the quote closes that opened before `from`.
fn closing(line: &str, from: usize, quote: char) -> Option<usize> {
    let mut escaped = false;
    line[from..].char_indices().find(|(_, c)| {
        let ends = *c == quote && !escaped;
        escaped = *c == '\\' && !escaped && quote != '\'';
        ends
    }).map(|(i, _)| from + i)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hidden(name: &str, text: &str) -> Vec<String> {
        let mut finder = Finder::new(hides(name));
        text.lines().flat_map(|l| finder.next(l).into_iter().map(|r| l[r].to_owned()).collect::<Vec<_>>()).collect()
    }

    #[test]
    fn env_files_hide_every_value() {
        let env = "# The database, see docs = good\nDB=postgres://a:b@c/d\nexport PORT = 80 # http\nEMPTY=\nA='x y'\n#OLD=zzz\nKEY=\"-----BEGIN\nabc\\\"def\n-----END\"\nLAST=1#2\n";
        assert_eq!(hidden(".env.local", env), ["postgres://a:b@c/d", "80", "x y", "zzz", "-----BEGIN", "abc\\\"def", "-----END", "1#2"]);
    }

    #[test]
    fn elsewhere_the_key_decides() {
        assert_eq!(hidden("a.json", "{\"user\": \"me\", \"dbPassword\": \"s3 \\\" cret\", \"n\": 1}\n  \"api_key\": 1234,\n  \"token_type\": \"b\",\n  \"password\": null,"), ["s3 \\\" cret", "1234"]);
        assert_eq!(hidden("a.json", r#"{"a":{"token":"t1"},"b":[{"password":"p,2","n":1},{"api_key":7}],"secret":null,"pwd":"x"}"#), ["t1", "p,2", "7", "x"]);
        assert_eq!(hidden("b.xml", "<a><password>x</password><user>y</user><token id='1'>z</token></a>"), ["x", "z"]);
        assert_eq!(hidden("a.yaml", "password: hunter2\ntokenizer: x\nclient_secret: |\n  one\n  two\nkey: 5\nauth:\n  user: me\n"), ["hunter2", "one", "two"]);
        assert_eq!(hidden("a.toml", "secret-key = \"abc\"\nmax_password_length = 5\nurl = \"redis://me:pw@host/1\""), ["abc", "pw"]);
        assert_eq!(hidden("a.xml", "<password>x</password>\n<name>y</name>"), ["x"]);
        assert_eq!(hidden(".netrc", "machine a login b password c"), ["c"]);
        assert_eq!(hidden("id_rsa", "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----"), ["abc"]);
        assert!(hidden("a.rs", "let password = \"x\";").is_empty());
    }

    #[test]
    fn any_line_is_survived() {
        for odd in ["=", ":", "é=é", "password=é\"", "\"", "<", "<password>", "://@", "://a:b@", "password: ", "password '", "\\", "-----BEGIN PRIVATE KEY", "a://é:é@é", "password=\"é\\"] {
            for name in [".env", "a.json", "a.xml", ".netrc"] {
                let mut finder = Finder::new(hides(name));
                for line in [odd, "", odd, "x\"é"] {
                    for r in finder.next(line) {
                        assert!(line.get(r.clone()).is_some(), "{line} {r:?}");
                    }
                }
            }
        }
    }
}
