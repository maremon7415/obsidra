//! Settings in groups: units of systemd, starters of apps, `.ini`, `.gitconfig` and the like.

use super::{Key, Nodes, What};
use crate::mark;

pub(super) fn read(text: &str) -> Nodes {
    let mut nodes = Nodes::new();
    let mut group = 0;
    let mut at = 0;
    // A value that goes on in the next line, and where it began.
    let mut open: Option<(String, usize, String)> = None;
    for line in text.split_inclusive('\n') {
        let start = at;
        at += line.len();
        let body = line.trim();
        let end = start + line.trim_end().len();
        if let Some((_, _, value)) = &mut open {
            value.push(' ');
            value.push_str(body.trim_end_matches('\\').trim_end());
        } else if body.is_empty() || body.starts_with(['#', ';']) {
            continue;
        } else if let Some(name) = body.strip_prefix('[').and_then(|b| b.split(']').next()) {
            group = nodes.add(0, Key::Name(name.trim().into()), What::Object, String::new(), start..end).unwrap_or(0);
            continue;
        } else {
            let (name, value) = body.split_once('=').unwrap_or((body, ""));
            open = Some((name.trim().into(), start, value.trim_end_matches('\\').trim().into()));
        }
        if !body.ends_with('\\') || at == text.len() {
            let Some((name, from, value)) = open.take() else { continue };
            let what = match value.as_str() {
                "true" | "false" | "yes" | "no" | "on" | "off" => What::Word,
                v if v.parse::<f64>().is_ok() => What::Number,
                _ => What::Text,
            };
            nodes.add(group, Key::Name(name), what, value, from..end);
            if group != 0 {
                nodes.all[group as usize].at.end = end;
            }
        }
    }
    nodes
}

/// What a setting of a starter or a unit means, in plain words. Shown with `tr`.
pub fn meaning(key: &str) -> Option<&'static str> {
    Some(match key.split('[').next()? {
        "Exec" => mark!("The program it starts. %f, %F, %u and %U stand for the files or addresses it opens"),
        "TryExec" => mark!("The app is only offered when this program is there"),
        "Terminal" => mark!("Whether it runs in a terminal"),
        "MimeType" => mark!("The types of files it can open"),
        "Categories" => mark!("Where it stands in the list of apps"),
        "NoDisplay" => mark!("Whether it is left out of the list of apps"),
        "Hidden" => mark!("Whether it counts as deleted"),
        "OnlyShowIn" => mark!("The desktops that show it"),
        "NotShowIn" => mark!("The desktops that leave it out"),
        "StartupNotify" => mark!("Whether the desktop shows that it is starting"),
        "StartupWMClass" => mark!("The name its windows have, so that they belong to its icon"),
        "Actions" => mark!("What its menu offers beside starting it"),
        "DBusActivatable" => mark!("Whether it is started by a message"),
        "ExecStart" => mark!("The program the service runs"),
        "ExecStartPre" => mark!("Runs before the service starts"),
        "ExecStartPost" => mark!("Runs after the service has started"),
        "ExecStop" => mark!("Runs to stop the service"),
        "ExecReload" => mark!("Runs when the service is to read its settings again"),
        "Restart" => mark!("When it is started again after it ended"),
        "RestartSec" => mark!("How long it waits before it starts again"),
        "User" => mark!("The user it runs as"),
        "Group" => mark!("The group it runs as"),
        "WorkingDirectory" => mark!("The folder it works in"),
        "Environment" => mark!("Settings that are handed to the program"),
        "EnvironmentFile" => mark!("A file with settings that are handed to the program"),
        "After" => mark!("Starts only after these"),
        "Before" => mark!("Starts before these"),
        "Requires" => mark!("Can’t run without these; they are started with it"),
        "Wants" => mark!("Starts these as well, and runs without them too"),
        "Conflicts" => mark!("Never runs at the same time as these"),
        "WantedBy" | "RequiredBy" => mark!("What starts it once it is switched on"),
        "OnCalendar" => mark!("The times at which it runs"),
        "OnBootSec" => mark!("How long after the computer has started it runs"),
        "OnUnitActiveSec" => mark!("How long after its last run it runs again"),
        "Persistent" => mark!("Whether a run is made up for that was missed while the computer was off"),
        "RandomizedDelaySec" => mark!("A delay by chance, up to this long"),
        "ListenStream" => mark!("The port or socket it listens on"),
        "ConditionPathExists" => mark!("Only runs when this is there"),
        "PrivateTmp" => mark!("Whether it has a folder for temporary files of its own"),
        "ProtectSystem" => mark!("How much of the system it can’t change"),
        "ProtectHome" => mark!("Whether it can’t see the files of users"),
        "NoNewPrivileges" => mark!("Whether it can never gain more rights"),
        _ => return None,
    })
}
