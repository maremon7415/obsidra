//! Opens whichever terminal this desktop has.

use obsidra_core::t;
use crate::window::Window;
use gtk::{gio, glib};
use std::ffi::{OsStr, OsString};
use std::path::Path;

/// Program, and how it is told where to start. Most follow the folder they are started in; those that
/// hand the job to a running process need the option.
const KNOWN: [(&str, &[&str]); 11] = [
    ("xdg-terminal-exec", &[]),
    ("konsole", &["--workdir", "{}"]),
    ("ptyxis", &["--new-window", "--working-directory", "{}"]),
    ("gnome-terminal", &["--working-directory={}"]),
    ("kitty", &["--directory", "{}"]),
    ("alacritty", &["--working-directory", "{}"]),
    ("foot", &["--working-directory={}"]),
    ("wezterm", &["start", "--cwd", "{}"]),
    ("xfce4-terminal", &["--working-directory={}"]),
    ("tilix", &["--working-directory={}"]),
    ("xterm", &[]),
];

/// What to start: the desktop's own choice, then $TERMINAL, then the first one installed.
fn command(terminal: Option<&OsStr>, dir: &Path, installed: impl Fn(&OsStr) -> bool) -> Option<Vec<OsString>> {
    let mut choices = vec![OsStr::new(KNOWN[0].0)];
    choices.extend(terminal);
    choices.extend(KNOWN[1..].iter().map(|(name, _)| OsStr::new(name)));
    let program = choices.into_iter().find(|p| !p.is_empty() && installed(p))?;
    let options = KNOWN.iter().find(|(name, _)| Path::new(program).file_name() == Some(OsStr::new(name))).map_or(&[][..], |(_, o)| o);
    let fill = |option: &&str| match option.strip_suffix("{}") {
        Some(before) => {
            let mut whole = OsString::from(before);
            whole.push(dir);
            whole
        }
        None => option.into(),
    };
    Some(std::iter::once(program.into()).chain(options.iter().map(fill)).collect())
}

pub fn open(window: &Window) {
    let Some(dir) = super::folder(window) else { return };
    let terminal = std::env::var_os("TERMINAL");
    let Some(command) = command(terminal.as_deref(), &dir, |p| glib::find_program_in_path(p).is_some()) else {
        return window.toast(t!("No terminal was found. Install one, or name yours in the TERMINAL variable."));
    };
    let launcher = crate::lang::launcher(gio::SubprocessFlags::STDOUT_SILENCE | gio::SubprocessFlags::STDERR_SILENCE);
    launcher.set_cwd(&dir);
    let command: Vec<&OsStr> = command.iter().map(OsString::as_os_str).collect();
    if let Err(e) = launcher.spawn(&command) {
        window.toast(&t!("{command} did not start: {e}", command = command[0].to_string_lossy(), e));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_a_terminal() {
        let pick = |terminal: Option<&str>, have: &[&str]| command(terminal.map(OsStr::new), Path::new("/a b"), |p| have.iter().any(|h| p == *h)).map(|c| c.join(OsStr::new("|")).into_string().unwrap());
        assert_eq!(pick(None, &["xterm", "foot"]).unwrap(), "foot|--working-directory=/a b");
        assert_eq!(pick(Some("/opt/kitty"), &["konsole", "/opt/kitty"]).unwrap(), "/opt/kitty|--directory|/a b");
        assert_eq!(pick(Some("mine"), &["mine", "konsole"]).unwrap(), "mine");
        assert_eq!(pick(Some("gone"), &["konsole"]).unwrap(), "konsole|--workdir|/a b");
        assert_eq!(pick(Some("foot"), &["xdg-terminal-exec", "foot"]).unwrap(), "xdg-terminal-exec");
        assert_eq!(pick(None, &[]), None);
    }
}
