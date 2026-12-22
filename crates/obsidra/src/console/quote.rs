//! Paths as words a shell reads back exactly.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// `path` for typing at the prompt of `shell` (its program name). Line breaks and control characters come out as
/// escapes, never as themselves: the line editor would act on them. None when this shell has no way to write the path.
pub fn quote(shell: &str, path: &Path) -> Option<String> {
    let bytes = path.as_os_str().as_bytes();
    if !bytes.is_empty() && bytes.iter().all(|b| b.is_ascii_alphanumeric() || b"/._-+,".contains(b)) && bytes[0] != b'-' {
        return Some(path.to_str()?.into());
    }
    let plain = path.to_str().filter(|p| !p.chars().any(char::is_control));
    match (shell, plain) {
        ("fish", _) => {
            let mut out = String::from("'");
            for part in path.as_os_str().as_bytes().utf8_chunks() {
                for c in part.valid().chars() {
                    match c {
                        '\'' | '\\' => out.extend(['\\', c]),
                        c if c.is_control() => c.encode_utf8(&mut [0; 4]).bytes().for_each(|b| out += &format!("'\\X{b:02x}'")),
                        c => out.push(c),
                    }
                }
                part.invalid().iter().for_each(|b| out += &format!("'\\X{b:02x}'"));
            }
            Some(out + "'")
        }
        ("bash" | "zsh" | "ksh" | "ksh93" | "mksh" | "sh" | "dash" | "ash" | "yash", Some(plain)) => Some(format!("'{}'", plain.replace('\'', r"'\''"))),
        // Every doubtful byte in octal, which takes three digits and no more.
        ("bash" | "zsh" | "ksh" | "ksh93" | "mksh", None) => {
            Some(bytes.iter().fold(String::from("$'"), |out, b| if b.is_ascii_alphanumeric() || b"/._- ".contains(b) { out + char::from(*b).encode_utf8(&mut [0; 4]) } else { out + &format!("\\{b:03o}") }) + "'")
        }
        _ => None,
    }
}

/// "bash" for /usr/bin/bash.
pub fn name_of(shell: &OsStr) -> String {
    Path::new(shell).file_name().unwrap_or(shell).to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    #[test]
    fn shells_read_back_what_was_quoted() {
        let names: [&[u8]; 9] = [b"/plain/a.txt", b"/a b", b"/it's", b"/$(touch x)`id`;&|<>*?[]{}~#!", b"/back\\slash\\", b"/line\nbreak\r\x03\x15\x1b[A\tend", b"/not utf8 \xff\xfe1", "/বাংলা \u{85} é".as_bytes(), b"/-n \"x\""];
        let mut tried = 0;
        for shell in ["bash", "fish", "zsh", "ksh", "dash"] {
            for name in names {
                let Some(word) = quote(shell, Path::new(OsStr::from_bytes(name))) else {
                    assert_eq!(shell, "dash");
                    continue;
                };
                assert!(!word.chars().any(char::is_control), "{word:?} would act on the line editor");
                // Shells that are not installed are left out.
                let Ok(out) = std::process::Command::new(shell).args(["-c", &format!("printf %s {word}")]).output() else { continue };
                assert_eq!(OsString::from_vec(out.stdout), OsStr::from_bytes(name), "{shell} read {word}");
                tried += 1;
            }
        }
        assert!(tried > 0);
        assert_eq!(quote("nu", Path::new("/a b")), None);
        assert_eq!(quote("nu", Path::new("/ab")).unwrap(), "/ab");
    }
}
