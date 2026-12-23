//! The Convert dialog, and the quick changes to pictures.

use obsidra_core::{lang::tr, mark, t, tn};
use super::compress::{choice, heading};
use super::{job, picked_files, short};
use crate::settings;
use crate::ui;
use crate::window::Window;
use adw::prelude::*;
use anyhow::Context;
use gtk::{gdk_pixbuf, gio, glib, pango};
use obsidra_core::archive::{self, Level};
use obsidra_core::convert::{self, How, Kind, Target, Tools};
use obsidra_core::ops::{Step, Undo};
use obsidra_core::{Cancel, format, picture};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const QUALITIES: [(Level, &str); 3] = [(Level::Small, mark!("Smaller file")), (Level::Normal, mark!("Balanced")), (Level::Fast, mark!("Best quality"))];
const SIDES: [(&str, u32); 4] = [(mark!("3840 pixels, 4K"), 3840), (mark!("1920 pixels, screen"), 1920), (mark!("1280 pixels, e-mail"), 1280), (mark!("800 pixels, web"), 800)];

fn name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn what(files: &[PathBuf]) -> String {
    if let [one] = files { format!("“{}”", name(one)) } else { tn!("{n} file", "{n} files", n = files.len()) }
}

fn kinds(window: &Window) -> Option<Vec<Kind>> {
    let picked = picked_files(window);
    let kinds: Option<Vec<Kind>> = picked.iter().map(|p| convert::kind(&name(p))).collect();
    kinds.filter(|k| !k.is_empty() && window.pane().selected().iter().all(|e| !e.is_dir()))
}

pub fn can_convert(window: &Window) -> bool {
    kinds(window).is_some()
}

pub fn open(window: &Window) {
    show(window, false);
}

/// The same dialog, set to keep the format and make the pictures smaller.
pub fn resize(window: &Window) {
    show(window, true);
}

fn show(window: &Window, resize: bool) {
    let (files, Some(kinds)) = (picked_files(window), kinds(window)) else { return };
    glib::spawn_future_local(glib::clone!(#[weak] window, async move {
        // The first time, the programs are asked what they can do.
        let Ok(tools) = gio::spawn_blocking(Tools::get).await else { return };
        let targets = convert::targets(&kinds, tools);
        let missing = convert::missing(&kinds, tools);
        if targets.is_empty() {
            let body = missing.unwrap_or(t!("These files have no format in common that they could be converted to. Pick files of one kind."));
            return job::failed(&window, t!("Nothing to convert to"), &anyhow::anyhow!(body));
        }
        dialog(&window, files, &kinds, targets, missing, resize);
    }));
}

/// Cards in rows of four, where exactly one is on.
fn cards(targets: &[Target], first: usize, picked: impl Fn(usize) + 'static) -> gtk::Box {
    let all = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let picked = Rc::new(picked);
    let mut leader: Option<gtk::ToggleButton> = None;
    for (title, only_sound) in [(t!("Format"), false), (t!("Only the sound"), true)] {
        let group: Vec<_> = targets.iter().enumerate().filter(|(_, t)| t.only_sound == only_sound).collect();
        if group.is_empty() {
            continue;
        }
        all.append(&heading(title));
        let grid = gtk::Grid::builder().row_spacing(8).column_spacing(8).column_homogeneous(true).build();
        for (place, (at, target)) in group.into_iter().enumerate() {
            let inside = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).valign(gtk::Align::Center).build();
            inside.append(&gtk::Label::builder().label(target.ending).css_classes(["card-name"]).build());
            inside.append(&gtk::Label::builder().label(tr(target.about)).css_classes(["caption", "soft"]).wrap(true).justify(gtk::Justification::Center).build());
            let button = gtk::ToggleButton::builder().child(&inside).css_classes(["choice-card", "small"]).build();
            button.set_group(leader.as_ref());
            button.set_active(at == first);
            button.connect_toggled(glib::clone!(#[strong] picked, move |b| if b.is_active() { picked(at) }));
            grid.attach(&button, place as i32 % 4, place as i32 / 4, 1, 1);
            leader.get_or_insert(button);
        }
        all.append(&grid);
    }
    all
}

/// Whether the file is of this format already.
fn same(t: &Target, file: &Path) -> bool {
    let now = file.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    now == t.ending || matches!((now.as_str(), t.ending), ("jpeg" | "jpe", "jpg") | ("tif", "tiff") | ("heif", "heic"))
}

/// The format a smaller copy gets: its own, or PNG where that can't be written.
fn own(targets: &[Target], file: &Path) -> Target {
    *targets.iter().find(|t| same(t, file)).or_else(|| targets.iter().find(|t| t.ending == "png")).unwrap_or(&targets[0])
}

fn dialog(window: &Window, files: Vec<PathBuf>, kinds: &[Kind], targets: Vec<Target>, missing: Option<&str>, resize: bool) {
    let last = settings::get();
    // What was chosen last time, or else the first that is not what the file already is.
    let first = targets.iter().position(|t| last.convert_to.contains(&t.ending.to_string()) && !same(t, &files[0]));
    let first = first.or_else(|| targets.iter().position(|t| !same(t, &files[0]))).unwrap_or(0);
    let pictures = kinds.iter().all(|k| *k == Kind::Picture);
    let media = kinds.iter().all(|k| matches!(k, Kind::Picture | Kind::Sound | Kind::Video));

    let pages = kinds.contains(&Kind::Pdf);

    let chosen = Rc::new(Cell::new(first));
    let quality = Rc::new(Cell::new(QUALITIES.iter().position(|q| q.0 == last.convert_quality).unwrap_or(1)));
    let levels = gtk::Box::builder().homogeneous(true).css_classes(["linked", "levels"]).build();
    choice(QUALITIES.iter().map(|(_, label)| gtk::ToggleButton::with_label(tr(label))), quality.get(), &levels, glib::clone!(#[strong] quality, move |at| quality.set(at)));
    let quality_part = gtk::Box::new(gtk::Orientation::Vertical, 0);
    quality_part.append(&heading(t!("Quality")));
    quality_part.append(&levels);

    let mut sides = vec![t!("As it is")];
    sides.extend(SIDES.iter().map(|s| tr(s.0)));
    sides.push(t!("Another size…"));
    let side = adw::ComboRow::builder().title(t!("Longest side")).model(&gtk::StringList::new(&sides)).build();
    let other = adw::SpinRow::with_range(16.0, 30_000.0, 10.0);
    other.set_title(t!("Pixels"));
    other.set_value(1600.0);
    let custom = SIDES.len() as u32 + 1;
    side.connect_selected_notify(glib::clone!(#[weak] other, move |s| other.set_visible(s.selected() == custom)));
    side.set_selected(if resize { 2 } else { 0 });
    other.set_visible(false);
    let about = if pictures { t!("Camera, place, date, names") } else { t!("Title, artist, date, chapters") };
    let keep = adw::SwitchRow::builder().title(t!("Keep details about the file")).subtitle(about).active(last.convert_metadata).build();
    let more = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).margin_top(20).visible(media).build();
    if pictures {
        more.append(&side);
        more.append(&other);
    }
    more.append(&keep);

    let hint = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["soft", "caption"]).margin_top(10).margin_start(4).visible(missing.is_some() && !resize).label(missing.unwrap_or_default()).build();
    let result = gtk::Label::builder().xalign(0.0).ellipsize(pango::EllipsizeMode::Middle).css_classes(["soft"]).build();
    let go = gtk::Button::builder().label(if resize { t!("Resize") } else { t!("Convert") }).css_classes(["suggested-action", "pill"]).build();
    let foot = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).margin_top(20).build();
    foot.append(&result);
    foot.append(&go);

    let update = Rc::new(glib::clone!(#[weak] result, #[weak] quality_part, #[strong] chosen, #[strong] files, #[strong] targets, move || {
        let target = if resize { own(&targets, &files[0]) } else { targets[chosen.get()] };
        quality_part.set_visible(if resize { files.iter().any(|f| own(&targets, f).quality) } else { target.quality });
        let count = files.len();
        let first = files[0].clone();
        glib::spawn_future_local(glib::clone!(#[weak] result, #[strong] chosen, async move {
            let at = chosen.get();
            let Ok(path) = gio::spawn_blocking(move || {
                let dir = first.parent().unwrap_or(Path::new("/"));
                dir.join(archive::free_name(dir, &convert::result_name(&first, target.ending)))
            }).await else { return };
            if chosen.get() == at {
                result.set_label(&if pages { t!("Saves the pages next to the PDF, in a folder when there are several").into() } else if count == 1 { t!("Saves to {path}", path = short(&path)) } else { t!("Makes {count} files, starting with {name}", count, name = name(&path)) });
            }
        }));
    }));
    let grid = cards(&targets, first, glib::clone!(#[strong] update, #[strong] chosen, move |at| {
        chosen.set(at);
        update();
    }));
    // A smaller copy keeps the format of its file.
    grid.set_visible(!resize);
    update();

    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).margin_start(24).margin_end(24).margin_bottom(24).build();
    for part in [grid.upcast_ref::<gtk::Widget>(), quality_part.upcast_ref(), more.upcast_ref(), hint.upcast_ref(), foot.upcast_ref()] {
        body.append(part);
    }
    let title = if resize { t!("Resize") } else { t!("Convert") };
    let subtitle = if let [one] = &files[..] { name(one) } else { what(&files) };
    let page = adw::ToolbarView::builder().content(&gtk::ScrolledWindow::builder().child(&body).hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).build()).build();
    page.add_top_bar(&adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new(title, &subtitle)).build());
    let dialog = adw::Dialog::builder().title(title).content_width(600).child(&page).default_widget(&go).focus_widget(&go).build();

    go.connect_clicked(glib::clone!(#[weak] window, #[weak] dialog, move |_| {
        let target = targets[chosen.get()];
        let longest = match side.selected() {
            0 => None,
            s if s == custom => Some(other.value() as u32),
            s => Some(SIDES[s as usize - 1].1),
        };
        let how = How { target, quality: QUALITIES[quality.get()].0, longest: longest.filter(|_| pictures), keep_metadata: keep.is_active(), painter: paint };
        if !resize {
            settings::update(|s| {
                // One for each kind of file, newest first.
                s.convert_to.retain(|t| t != target.ending);
                s.convert_to.insert(0, target.ending.into());
                s.convert_to.truncate(12);
                (s.convert_quality, s.convert_metadata) = (how.quality, how.keep_metadata);
            });
        }
        dialog.close();
        let title = if resize { t!("Resizing {what}", what = what(&files)) } else { t!("Converting {what} to {ending}", what = what(&files), ending = target.ending) };
        let jobs = files.iter().map(|f| (f.clone(), if resize { own(&targets, f) } else { target })).collect();
        run(&window, title, jobs, how);
    }));
    dialog.present(Some(window));
}

fn run(window: &Window, title: String, files: Vec<(PathBuf, Target)>, how: How) {
    let places = t!("In {folder}", folder = short(files[0].0.parent().unwrap_or(Path::new("/"))));
    let again = (title.clone(), how.clone());
    let work = move |cancel: &Cancel, tell: archive::OnProgress| {
        let (mut made, mut failed) = (vec![], vec![]);
        for (at, (file, target)) in files.iter().enumerate() {
            // Every file counts the same: how long one takes says little about its size.
            let share = |p: archive::Progress| tell(archive::Progress { done: at as u64 * 1000 + p.done * 1000 / p.total.max(p.done).max(1), total: files.len() as u64 * 1000, name: p.name });
            let done = convert::convert(file, &How { target: *target, ..how.clone() }, cancel, &share);
            if cancel.is_cancelled() {
                break;
            }
            match done {
                Ok(path) => made.push(path),
                Err(e) => failed.push((file.clone(), e)),
            }
        }
        Ok((made, failed, cancel.is_cancelled()))
    };
    job::start(window, title, places, work, move |window, done| match done {
        Ok((made, failed, cancelled)) => {
            if !made.is_empty() {
                window.toast(&match (&made[..], cancelled) {
                    ([one], false) => t!("Made {name}", name = name(one)),
                    (many, false) => tn!("Made {n} file", "Made {n} files", n = many.len()),
                    (many, true) => tn!("Cancelled after {n} file", "Cancelled after {n} files", n = many.len()),
                });
                job::made(window, t!("Convert").into(), &made);
            } else if cancelled {
                window.toast(t!("Cancelled"));
            }
            if let [(file, e)] = &failed[..]
                && e.is::<archive::Locked>()
            {
                let (file, (title, how)) = (file.clone(), again);
                return super::ask_password(window, &file.clone(), move |window| run(window, title, vec![(file, how.target)], how));
            }
            report(window, |n, what| tn!("{what} was not converted", "{what} were not converted", n = n, what), &failed);
        }
        Err(e) => job::failed(window, t!("Nothing was converted"), &e),
    });
}

/// The sentence for so many files and what they are called.
type Failed = fn(usize, String) -> String;

fn report(window: &Window, failure: Failed, failed: &[(PathBuf, anyhow::Error)]) {
    match failed {
        [] => {}
        [(file, e)] => job::failed(window, &failure(1, format!("“{}”", name(file))), &anyhow::anyhow!("{e:#}")),
        many => {
            let lines: Vec<String> = many.iter().take(8).map(|(file, e)| format!("“{}”: {e:#}", name(file))).collect();
            job::failed(window, &failure(many.len(), tn!("{n} file", "{n} files", n = many.len())), &anyhow::anyhow!(lines.join("\n\n")));
        }
    }
}

/// PNG and JPEG with what GTK itself brings, for a system without ImageMagick.
fn paint(from: &Path, to: &Path, ending: &str, quality: u32, longest: Option<u32>) -> anyhow::Result<()> {
    let whole = gdk_pixbuf::Pixbuf::from_file(from)?;
    let mut image = whole.apply_embedded_orientation().unwrap_or(whole);
    let (w, h) = (image.width(), image.height());
    if let Some(side) = longest.map(|s| s as i32).filter(|s| *s < w.max(h)) {
        let scaled = |n: i32| ((i64::from(n) * i64::from(side) + i64::from(w.max(h)) / 2) / i64::from(w.max(h))).max(1) as i32;
        image = image.scale_simple(scaled(w), scaled(h), gdk_pixbuf::InterpType::Hyper).context(t!("There is not enough memory for this picture"))?;
    }
    if ending == "png" {
        return Ok(image.savev(to, "png", &[])?);
    }
    if image.has_alpha() {
        image = image.composite_color_simple(image.width(), image.height(), gdk_pixbuf::InterpType::Nearest, 255, 8, 0xffffff, 0xffffff).context(t!("There is not enough memory for this picture"))?;
    }
    Ok(image.savev(to, "jpeg", &[("quality", &quality.to_string())])?)
}

pub fn can_turn(window: &Window) -> bool {
    all_are(window, picture::can_turn)
}

pub fn can_strip(window: &Window) -> bool {
    all_are(window, picture::can_strip)
}

pub fn are_pictures(window: &Window) -> bool {
    all_are(window, |n| convert::kind(n) == Some(Kind::Picture))
}

fn all_are(window: &Window, fits: fn(&str) -> bool) -> bool {
    !picked_files(window).is_empty() && window.pane().selected().iter().all(|e| !e.is_dir() && fits(&e.display_name()))
}

pub fn turn_left(window: &Window) {
    change(window, TURN, |file, cancel| picture::turn(file, false, cancel).map(Some));
}

pub fn turn_right(window: &Window) {
    change(window, TURN, |file, cancel| picture::turn(file, true, cancel).map(Some));
}

pub fn strip(window: &Window) {
    let files = picked_files(window);
    glib::spawn_future_local(glib::clone!(#[weak] window, async move {
        // The one with the details can still be had back from the trash, which someone about to share a picture should know.
        let heading = t!("Remove the details from {what}?", what = what(&files));
        let body = t!("Takes out camera, place, dates, names and comments. The picture itself does not change. The version with the details goes to the trash.");
        if ui::confirm(&window, &heading, body, t!("Remove details")).await {
            change(&window, STRIP, |file, _| picture::strip(file));
        }
    }));
}

/// What a change of pictures is called, before and after, for so many of them.
struct Words {
    doing: fn(String) -> String,
    done: fn(usize) -> String,
    failed: Failed,
}

const TURN: Words = Words {
    doing: |what| t!("Turning {what}", what),
    done: |n| tn!("{n} picture turned", "{n} pictures turned", n = n),
    failed: |n, what| tn!("{what} was not turned", "{what} were not turned", n = n, what),
};

const STRIP: Words = Words {
    doing: |what| t!("Removing the details from {what}", what),
    done: |n| tn!("{n} picture cleaned", "{n} pictures cleaned", n = n),
    failed: |n, what| tn!("{what} was not cleaned", "{what} were not cleaned", n = n, what),
};

/// Changes the selected pictures themselves. `work` returns None when there was nothing to change.
fn change(window: &Window, words: Words, work: fn(&Path, &Cancel) -> anyhow::Result<Option<Vec<Step>>>) {
    let files = picked_files(window);
    let title = (words.doing)(what(&files));
    let label = title.clone();
    let run = move |cancel: &Cancel, tell: archive::OnProgress| {
        let (mut steps, mut same, mut good, mut failed) = (vec![], 0, 0, vec![]);
        for (at, file) in files.iter().enumerate() {
            if cancel.is_cancelled() {
                break;
            }
            tell(archive::Progress { done: at as u64, total: files.len() as u64, name: name(file) });
            match work(file, cancel) {
                Ok(Some(more)) => {
                    steps.extend(more);
                    good += 1;
                }
                Ok(None) => same += 1,
                Err(e) => failed.push((file.clone(), e)),
            }
        }
        Ok((steps, same, good, failed))
    };
    job::start(window, title, String::new(), run, move |window, out| match out {
        Ok((steps, same, good, failed)) => {
            let text = match (good, same) {
                (0, 0) => String::new(),
                (0, _) => t!("There were no details to remove").into(),
                (good, _) => (words.done)(good),
            };
            if !text.is_empty() {
                crate::transfers::told(window, &text, Undo { label, steps });
            }
            report(window, words.failed, &failed);
        }
        Err(e) => job::failed(window, t!("Nothing was changed"), &e),
    });
}
