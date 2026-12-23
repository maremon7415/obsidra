//! Which language Obsidra speaks, and dates in it. The texts themselves are in `obsidra_core::lang`.

use crate::settings;
use gtk::{gio, glib};
use gtk::prelude::*;
use obsidra_core::lang::{LANGUAGES, Language, for_locale, now, speak};
use obsidra_core::{t, tc};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// What programs that we start should find in LANGUAGE, when ours is not theirs.
static OUTSIDE: OnceLock<String> = OnceLock::new();
/// The language of the settings when we started.
static STARTED: OnceLock<String> = OnceLock::new();
static COME_BACK: AtomicBool = AtomicBool::new(false);
static IS_BACK: AtomicBool = AtomicBool::new(false);
/// Tells the next Obsidra to open the tabs of this one, whatever the settings say.
const AGAIN: &str = "OBSIDRA_AGAIN";

/// The languages of the desktop, best first.
fn of_system() -> Vec<String> {
    let set = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"].into_iter().find_map(set).unwrap_or_default();
    // As gettext does: LANGUAGE is only asked in a locale that speaks one.
    if locale.is_empty() || ["C", "POSIX"].contains(&locale.split('.').next().unwrap_or_default()) {
        return vec![];
    }
    set("LANGUAGE").iter().flat_map(|l| l.split(':')).map(Into::into).chain([locale.clone()]).collect()
}

fn catalogue(language: &Language) -> Option<&'static str> {
    let bytes = gio::resources_lookup_data(&format!("{}/{}.po", crate::RESOURCES, language.code), gio::ResourceLookupFlags::NONE).ok()?;
    // The texts are used until the end.
    std::str::from_utf8(Box::leak(Box::new(bytes))).ok()
}

/// English, and the languages with a finished catalogue.
pub fn choices() -> Vec<&'static Language> {
    let has = |l: &&Language| l.code == "en" || gio::resources_get_info(&format!("{}/{}.po", crate::RESOURCES, l.code), gio::ResourceLookupFlags::NONE).is_ok();
    LANGUAGES.iter().filter(has).collect()
}

/// Takes the language of the settings, or the desktop's. Before the first text, and before GTK and any thread.
pub fn begin() {
    let _ = STARTED.set(settings::get().language.clone());
    if std::env::var_os(AGAIN).is_some() {
        IS_BACK.store(true, Ordering::Relaxed);
        // SAFETY: nothing else runs yet.
        unsafe { std::env::remove_var(AGAIN) };
    }
    let known = choices();
    let find = |wanted: &str| for_locale(wanted).filter(|l| known.iter().any(|k| k.code == l.code));
    let asked = std::env::var("OBSIDRA_LANG").ok().filter(|l| !l.is_empty()).or_else(|| Some(settings::get().language.clone()).filter(|l| !l.is_empty()));
    let system = of_system();
    // The first one we have; the ones after it are what the person likes less.
    let of_desktop = system.iter().find_map(|l| find(l)).unwrap_or(&LANGUAGES[0]);
    let chosen = match asked {
        Some(code) => find(&code).unwrap_or(&LANGUAGES[0]),
        // The scripts of the tests look for English texts.
        None if cfg!(debug_assertions) => &LANGUAGES[0],
        None => of_desktop,
    };
    // Most of GTK's Bangla comes from India, and is not found for Bangladesh.
    let words = if chosen.code == "bn" { "bn_BD:bn:bn_IN" } else { chosen.code };
    if chosen.code != of_desktop.code || words != chosen.code {
        // The words of GTK and libadwaita come from the system's catalogues.
        // shortcut: gettext does not look at LANGUAGE in the locale "C", so there they stay English.
        let _ = OUTSIDE.set(std::env::var("LANGUAGE").unwrap_or_default());
        // SAFETY: nothing else runs yet.
        unsafe { std::env::set_var("LANGUAGE", words) };
    }
    if chosen.code != "en" && let Some(texts) = catalogue(chosen) {
        speak(chosen, texts);
    }
}

/// Whether another language is chosen than the one in use.
pub fn changed() -> bool {
    STARTED.get().is_some_and(|l| *l != settings::get().language)
}

/// Obsidra starts again when it has ended.
pub fn come_back() {
    COME_BACK.store(true, Ordering::Relaxed);
}

/// At the very end: becomes a new Obsidra, if that was asked for.
pub fn end() {
    use std::os::unix::process::CommandExt;
    if !COME_BACK.load(Ordering::Relaxed) {
        return;
    }
    // Not `current_exe`, which names the old file after an update.
    let mut next = std::process::Command::new(std::env::args_os().next().unwrap_or_else(|| "obsidra".into()));
    let error = next.envs(outside()).env(AGAIN, "1").exec();
    eprintln!("obsidra: not started again: {error}");
}

/// Whether this is that new Obsidra.
pub fn is_back() -> bool {
    IS_BACK.load(Ordering::Relaxed)
}

/// After GTK has started, which goes by its own catalogue: ours decides.
pub fn turn() {
    let to_left = now().is_some_and(|l| l.right_to_left);
    gtk::Widget::set_default_direction(if to_left { gtk::TextDirection::Rtl } else { gtk::TextDirection::Ltr });
}

/// The environment that programs started by us get, so that they speak the language of the desktop.
pub fn outside() -> Option<(&'static str, &'static str)> {
    OUTSIDE.get().map(|l| ("LANGUAGE", l.as_str()))
}

/// For starting other programs.
pub fn launcher(flags: gio::SubprocessFlags) -> gio::SubprocessLauncher {
    let launcher = gio::SubprocessLauncher::new(flags);
    if let Some((name, value)) = outside() {
        launcher.setenv(name, value, true);
    }
    launcher
}

/// For starting apps on this screen, or on none.
pub fn context(on: Option<&gtk::Widget>) -> gio::AppLaunchContext {
    let context = on.map_or_else(gio::AppLaunchContext::new, |w| WidgetExt::display(w).app_launch_context().upcast());
    if let Some((name, value)) = outside() {
        context.setenv(name, value);
    }
    context
}

/// An address in the browser. False when nothing opened it.
pub async fn browse(on: &impl IsA<gtk::Widget>, uri: &str) -> bool {
    gio::AppInfo::launch_default_for_uri_future(uri, Some(&context(Some(on.upcast_ref())))).await.is_ok()
}

/// In a date the names of months and days are ours: the system may speak another language, or not have this one.
/// `format` is a text too, "%-d %b %Y", since the order differs.
pub fn date(at: &glib::DateTime, format: &str) -> String {
    if now().is_none() {
        return at.format(format).map(Into::into).unwrap_or_default();
    }
    let format = format.replace("%B", month(at.month())).replace("%b", short_month(at.month())).replace("%A", day(at.day_of_week()));
    at.format(&format).map(Into::into).unwrap_or_default()
}

/// The same for seconds since 1970.
pub fn moment(seconds: i64, format: &str) -> String {
    glib::DateTime::from_unix_local(seconds).map(|d| date(&d, format)).unwrap_or_default()
}

/// Next to the number of a day: "3 January", for which some languages have a form of its own.
fn month(n: i32) -> &'static str {
    match n {
        1 => tc!("in a date", "January"),
        2 => tc!("in a date", "February"),
        3 => tc!("in a date", "March"),
        4 => tc!("in a date", "April"),
        5 => tc!("in a date", "May"),
        6 => tc!("in a date", "June"),
        7 => tc!("in a date", "July"),
        8 => tc!("in a date", "August"),
        9 => tc!("in a date", "September"),
        10 => tc!("in a date", "October"),
        11 => tc!("in a date", "November"),
        _ => tc!("in a date", "December"),
    }
}

fn short_month(n: i32) -> &'static str {
    match n {
        1 => tc!("short month", "Jan"),
        2 => tc!("short month", "Feb"),
        3 => tc!("short month", "Mar"),
        4 => tc!("short month", "Apr"),
        5 => tc!("short month", "May"),
        6 => tc!("short month", "Jun"),
        7 => tc!("short month", "Jul"),
        8 => tc!("short month", "Aug"),
        9 => tc!("short month", "Sep"),
        10 => tc!("short month", "Oct"),
        11 => tc!("short month", "Nov"),
        _ => tc!("short month", "Dec"),
    }
}

/// From Monday, 1.
pub fn weekday(n: u8) -> &'static str {
    day(n.into())
}

fn day(n: i32) -> &'static str {
    match n {
        1 => t!("Monday"),
        2 => t!("Tuesday"),
        3 => t!("Wednesday"),
        4 => t!("Thursday"),
        5 => t!("Friday"),
        6 => t!("Saturday"),
        _ => t!("Sunday"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// Every text of the source is in the template and the catalogues, a translation names the same values as its text,
    /// and the finished languages are the ones we carry.
    #[test]
    fn catalogues_are_up_to_date() {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/texts.py");
        let run = std::process::Command::new("python3").arg(script).arg("--check").output().expect("this test needs python3");
        assert!(run.status.success(), "{}{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
    }

    #[test]
    fn plural_forms_are_ours() {
        for file in std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("po")).unwrap().map(|f| f.unwrap().path()).filter(|f| f.extension().is_some_and(|e| e == "po")) {
            let code = file.file_stem().unwrap().to_str().unwrap();
            let language = LANGUAGES.iter().find(|l| l.code == code).unwrap_or_else(|| panic!("{code} is not in LANGUAGES"));
            let text = std::fs::read_to_string(&file).unwrap();
            assert!(text.contains(&format!("\"Plural-Forms: {}\\n\"", language.plural)), "{code}: Plural-Forms should be {}", language.plural);
            assert!(text.contains(&format!("\"Language: {code}\\n\"")), "{code}");
        }
    }
}
