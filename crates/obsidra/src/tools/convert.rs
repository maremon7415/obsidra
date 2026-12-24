//! The Convert dialog, and the quick changes to pictures.

use obsidra_core::{lang::tr, mark, t, tn};
use super::compress::{choice, heading};
use super::{all_are, job, picked, picked_files, short};
use crate::settings;
use crate::ui;
use crate::viewer::picture::load;
use crate::window::Window;
use adw::prelude::*;
use gtk::{cairo, gio, glib, pango};
use obsidra_core::archive::{self, Level};
use obsidra_core::convert::{self, Fit, How, Kind, Target, Tools};
use obsidra_core::ops::{Step, Undo, names};
use obsidra_core::retouch::{self, Painter};
use obsidra_core::{Cancel, picture, raster};
use rayon::prelude::*;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

const QUALITIES: [(Level, &str); 3] = [(Level::Small, mark!("Smaller file")), (Level::Normal, mark!("Balanced")), (Level::Fast, mark!("Best quality"))];
const SIDES: [(&str, u32); 4] = [(mark!("3840 pixels, 4K"), 3840), (mark!("1920 pixels, screen"), 1920), (mark!("1280 pixels, e-mail"), 1280), (mark!("800 pixels, web"), 800)];

fn name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn what(files: &[PathBuf]) -> String {
    if let [one] = files { format!("“{}”", name(one)) } else { tn!("{n} file", "{n} files", n = files.len()) }
}

fn kinds(window: &Window) -> Option<Vec<Kind>> {
    picked(window).iter().map(|e| if e.is_dir() { None } else { convert::kind(&e.display_name()) }).collect::<Option<Vec<_>>>().filter(|k| !k.is_empty())
}

pub fn can_convert(window: &Window) -> bool {
    kinds(window).is_some()
}

pub fn open(window: &Window) {
    show(window, false);
}

/// The same dialog, set to keep the format of each picture and make it smaller.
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

/// In place of a format: every picture keeps its own.
const OWN: usize = usize::MAX;

/// Cards in rows of four, where exactly one is on.
fn cards(targets: &[Target], first: usize, pictures: bool, picked: impl Fn(usize) + 'static) -> gtk::Box {
    let all = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let picked = Rc::new(picked);
    let mut leader: Option<gtk::ToggleButton> = None;
    for (title, only_sound) in [(t!("Format"), false), (t!("Only the sound"), true)] {
        let mut group: Vec<(usize, &str, &str)> = targets.iter().enumerate().filter(|(_, t)| t.only_sound == only_sound).map(|(at, t)| (at, t.ending, tr(t.about))).collect();
        if pictures && !only_sound {
            group.insert(0, (OWN, t!("As it is"), t!("Only another size or name")));
        }
        if group.is_empty() {
            continue;
        }
        all.append(&heading(title));
        let grid = gtk::Grid::builder().row_spacing(8).column_spacing(8).column_homogeneous(true).build();
        for (place, (at, title, about)) in group.into_iter().enumerate() {
            let inside = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).valign(gtk::Align::Center).build();
            inside.append(&gtk::Label::builder().label(title).css_classes(["card-name"]).build());
            inside.append(&gtk::Label::builder().label(about).css_classes(["caption", "soft"]).wrap(true).justify(gtk::Justification::Center).build());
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

/// The format a smaller copy gets: its own, or where that can't be written JPEG for a photo and PNG for the rest.
fn own(targets: &[Target], file: &Path) -> Target {
    let end = file.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    if let Some(photo) = targets.iter().find(|t| t.ending == "jpg").filter(|_| raster::RAW.contains(&&*end)) {
        return *photo;
    }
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

    let first = if resize { OWN } else { first };
    let chosen = Rc::new(Cell::new(first));
    let quality = Rc::new(Cell::new(QUALITIES.iter().position(|q| q.0 == last.convert_quality).unwrap_or(1)));
    let levels = gtk::Box::builder().homogeneous(true).css_classes(["linked", "levels"]).build();
    choice(QUALITIES.iter().map(|(_, label)| gtk::ToggleButton::with_label(tr(label))), quality.get(), &levels, glib::clone!(#[strong] quality, move |at| quality.set(at)));
    let quality_part = gtk::Box::new(gtk::Orientation::Vertical, 0);
    quality_part.append(&heading(t!("Quality")));
    quality_part.append(&levels);

    let mut sizes = vec![t!("As it is")];
    sizes.extend(SIDES.iter().map(|s| tr(s.0)));
    sizes.extend([t!("Longest side…"), t!("Width…"), t!("Height…"), t!("Percent…")]);
    let size = adw::ComboRow::builder().title(t!("Size")).model(&gtk::StringList::new(&sizes)).build();
    let own_size = adw::SpinRow::with_range(1.0, 30_000.0, 10.0);
    let first_own = SIDES.len() as u32 + 1;
    size.connect_selected_notify(glib::clone!(#[weak] own_size, move |s| {
        own_size.set_visible(s.selected() >= first_own);
        let percent = s.selected() == first_own + 3;
        own_size.set_title(if percent { t!("Percent") } else { t!("Pixels") });
        own_size.adjustment().set_upper(if percent { 400.0 } else { 30_000.0 });
        own_size.set_value(if percent { 50.0 } else { 1600.0 });
    }));
    size.set_selected(if resize { 2 } else { 0 });
    own_size.set_visible(false);
    let about = if pictures { t!("Camera, place, date, names") } else { t!("Title, artist, date, chapters") };
    let keep = adw::SwitchRow::builder().title(t!("Keep details about the file")).subtitle(about).active(last.convert_metadata).build();
    let more = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).margin_top(20).build();
    if pictures {
        more.append(&size);
        more.append(&own_size);
    }
    if media {
        more.append(&keep);
    }
    // What few people need, and those for many files.
    let extra = adw::ExpanderRow::builder().title(t!("Name and folder")).build();
    let names = adw::EntryRow::builder().title(t!("Name")).text("{name}").activates_default(true).build();
    let insert = ui::icon_button("list-add-symbolic", t!("Insert"));
    insert.set_valign(gtk::Align::Center);
    insert.connect_clicked(glib::clone!(#[weak] names, move |on| {
        let put = |word: &'static str| -> Box<dyn Fn()> {
            let names = names.clone();
            Box::new(move || {
                names.delete_selection();
                let mut at = names.position();
                names.insert_text(word, &mut at);
                names.set_position(at);
            })
        };
        let mut items = vec![(t!("Current name"), put("{name}")), (t!("Number"), put("{nnn}")), (t!("Date changed"), put("{date}"))];
        if pictures {
            items.push((t!("Date taken"), put("{taken}")));
            items.push((t!("Camera"), put("{camera}")));
        }
        ui::popup(on, None, items);
    }));
    names.add_suffix(&insert);
    let apart = adw::SwitchRow::builder().title(t!("Into a new folder")).build();
    let folder = adw::EntryRow::builder().title(t!("Name of the folder")).text(if resize { t!("Resized") } else { t!("Converted") }).activates_default(true).visible(false).build();
    apart.bind_property("active", &folder, "visible").build();
    let words = adw::EntryRow::builder().title(t!("Words in the corner of the picture")).activates_default(true).visible(pictures).build();
    for row in [names.upcast_ref::<gtk::Widget>(), apart.upcast_ref(), folder.upcast_ref(), words.upcast_ref()] {
        extra.add_row(row);
    }
    if pictures {
        extra.set_title(t!("Name, folder and words on it"));
    }
    more.append(&extra);

    let hint = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["soft", "caption"]).margin_top(10).margin_start(4).visible(missing.is_some() && !resize).label(missing.unwrap_or_default()).build();
    let result = gtk::Label::builder().xalign(0.0).hexpand(true).ellipsize(pango::EllipsizeMode::Middle).css_classes(["soft"]).build();
    let go = gtk::Button::builder().label(if resize { t!("Resize") } else { t!("Convert") }).css_classes(["suggested-action", "pill"]).valign(gtk::Align::Center).build();
    // Below the page, so that it stays in sight however much is open.
    let foot = gtk::Box::builder().spacing(12).css_classes(["tool-foot", "wide"]).build();
    foot.append(&result);
    foot.append(&go);

    let targets = Rc::new(targets);
    let target_of = Rc::new(glib::clone!(#[strong] chosen, #[strong] targets, move |file: &Path| if chosen.get() == OWN { own(&targets, file) } else { targets[chosen.get()] }));
    // Everything that was chosen, but for the format of each file.
    let how = Rc::new(glib::clone!(#[strong] target_of, #[strong] files, #[strong] quality, #[weak] size, #[weak] own_size, #[weak] keep, #[weak] names, #[weak] apart, #[weak] folder, #[weak] words, #[upgrade_or_panic] move || {
        let n = own_size.value() as u32;
        let fit = match size.selected() {
            0 => Fit::Same,
            s if s < first_own => Fit::Longest(SIDES[s as usize - 1].1),
            s => [Fit::Longest(n), Fit::Width(n), Fit::Height(n), Fit::Percent(n)][(s - first_own) as usize],
        };
        let name = names.text();
        How {
            target: target_of(&files[0]),
            quality: QUALITIES[quality.get()].0,
            size: if pictures { fit } else { Fit::Same },
            keep_metadata: keep.is_active(),
            words: if pictures { words.text().into() } else { String::new() },
            names: if matches!(name.trim(), "" | "{name}") { String::new() } else { name.trim().into() },
            number: 1,
            folder: apart.is_active().then(|| folder.text().trim().to_owned()),
            painter: paint,
        }
    }));
    let turn = Rc::new(Cell::new(0u32));
    let update = Rc::new(glib::clone!(#[weak] result, #[weak] quality_part, #[weak] go, #[strong] target_of, #[strong] files, #[strong] how, #[strong] turn, move || {
        quality_part.set_visible(files.iter().take(1000).any(|f| target_of(f).quality));
        let (count, first, how) = (files.len(), files[0].clone(), how());
        turn.set(turn.get().wrapping_add(1));
        let now = turn.get();
        glib::spawn_future_local(glib::clone!(#[weak] result, #[weak] go, #[strong] turn, async move {
            let Ok((path, problem)) = gio::spawn_blocking(move || {
                let dir = first.parent().unwrap_or(Path::new("/"));
                let dir = how.folder.as_ref().map_or(dir.to_owned(), |f| dir.join(f));
                let name = how.name_for(&first);
                let problem = names::problem(&name).or_else(|| how.folder.as_ref().and_then(|f| names::problem(f.as_ref())));
                (dir.join(archive::free_name(&dir, &name)), problem)
            }).await else { return };
            if turn.get() == now {
                go.set_sensitive(problem.is_none());
                result.set_label(&if let Some(problem) = problem { problem.into() } else if pages { t!("Saves the pages next to the PDF, in a folder when there are several").into() } else if count == 1 { t!("Saves to {path}", path = short(&path)) } else { t!("Makes {count} files, starting with {name}", count, name = name(&path)) });
            }
        }));
    }));
    names.connect_changed(glib::clone!(#[strong] update, move |_| update()));
    folder.connect_changed(glib::clone!(#[strong] update, move |_| update()));
    apart.connect_active_notify(glib::clone!(#[strong] update, move |_| update()));
    let grid = cards(&targets, first, pictures, glib::clone!(#[strong] update, #[strong] chosen, move |at| {
        chosen.set(at);
        update();
    }));
    update();

    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).margin_start(24).margin_end(24).margin_bottom(24).build();
    for part in [grid.upcast_ref::<gtk::Widget>(), quality_part.upcast_ref(), more.upcast_ref(), hint.upcast_ref()] {
        body.append(part);
    }
    let title = if resize { t!("Resize") } else { t!("Convert") };
    let subtitle = if let [one] = &files[..] { name(one) } else { what(&files) };
    let page = adw::ToolbarView::builder().content(&gtk::ScrolledWindow::builder().child(&body).hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).build()).build();
    page.add_top_bar(&adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new(title, &subtitle)).build());
    page.add_bottom_bar(&foot);
    let dialog = adw::Dialog::builder().title(title).content_width(600).child(&page).default_widget(&go).focus_widget(&go).build();

    go.connect_clicked(glib::clone!(#[weak] window, #[weak] dialog, move |_| {
        let (how, own) = (how(), chosen.get() == OWN);
        settings::update(|s| {
            if !own {
                // One for each kind of file, newest first.
                s.convert_to.retain(|t| t != how.target.ending);
                s.convert_to.insert(0, how.target.ending.into());
                s.convert_to.truncate(12);
            }
            (s.convert_quality, s.convert_metadata) = (how.quality, how.keep_metadata);
        });
        dialog.close();
        let title = if own { t!("Changing {what}", what = what(&files)) } else { t!("Converting {what} to {ending}", what = what(&files), ending = how.target.ending) };
        let jobs = files.iter().map(|f| (f.clone(), target_of(f))).collect();
        run(&window, title, jobs, how);
    }));
    dialog.present(Some(window));
}

fn run(window: &Window, title: String, files: Vec<(PathBuf, Target)>, how: How) {
    let places = t!("In {folder}", folder = short(files[0].0.parent().unwrap_or(Path::new("/"))));
    let again = (title.clone(), how.clone());
    let work = move |cancel: &Cancel, tell: archive::OnProgress| {
        let total = files.len() as u64 * 1000;
        let ready = AtomicU64::new(0);
        // A folder that was made for them goes as a whole when it is undone. Found files may lie in several places.
        let together = files.iter().all(|(f, _)| f.parent() == files[0].0.parent());
        let new_folder = how.folder.as_ref().filter(|_| together).and_then(|name| files[0].0.parent().map(|dir| dir.join(name))).filter(|f| f.symlink_metadata().is_err());
        let one = |(at, (file, target)): (usize, &(PathBuf, Target))| {
            if cancel.is_cancelled() {
                return None;
            }
            // Every file counts the same: how long one takes says little about its size.
            let before = AtomicU64::new(0);
            let share = |p: archive::Progress| {
                let part = (p.done * 1000 / p.total.max(p.done).max(1)).min(1000);
                let more = part.saturating_sub(before.fetch_max(part, Relaxed));
                tell(archive::Progress { done: ready.fetch_add(more, Relaxed) + more, total, name: p.name });
            };
            let done = convert::convert(file, &How { target: *target, number: at as u64 + 1, ..how.clone() }, cancel, &share);
            share(archive::Progress { done: 1, total: 1, name: name(file) });
            // What was ready before the end can still be undone.
            (done.is_ok() || !cancel.is_cancelled()).then(|| (file.clone(), done))
        };
        // Pictures take one processor each; the programs for films use all of them by themselves.
        // Each may need half a gigabyte, so not more than a few.
        let threads = if files.iter().all(|(f, _)| convert::kind(&name(f)) == Some(Kind::Picture)) { std::thread::available_parallelism().map_or(2, |n| n.get() - 1).clamp(1, 4) } else { 1 };
        let results: Vec<_> = rayon::ThreadPoolBuilder::new().num_threads(threads).build()?.install(|| files.par_iter().enumerate().with_max_len(1).filter_map(one).collect());
        let (mut made, mut failed) = (vec![], vec![]);
        for (file, done) in results {
            match done {
                Ok(path) => made.push(path),
                Err(e) => failed.push((file, e)),
            }
        }
        let folder = new_folder.filter(|f| f.is_dir());
        if made.is_empty() && let Some(folder) = &folder {
            let _ = std::fs::remove_dir(folder);
        }
        Ok((made, failed, cancel.is_cancelled(), folder))
    };
    job::start(window, title, places, work, move |window, done| match done {
        Ok((made, failed, cancelled, folder)) => {
            if !made.is_empty() {
                window.toast(&match (&made[..], cancelled) {
                    ([one], false) => t!("Made {name}", name = name(one)),
                    (many, false) => tn!("Made {n} file", "Made {n} files", n = many.len()),
                    (many, true) => tn!("Cancelled after {n} file", "Cancelled after {n} files", n = many.len()),
                });
                job::made(window, t!("Convert").into(), &folder.map_or(made, |f| vec![f]));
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

/// PNG and JPEG with what is built in: faster than another program, and it reads more.
fn paint(from: &Path, to: &Path, how: &How, quality: u32, cancel: &Cancel) -> anyhow::Result<()> {
    let painter = (!how.words.trim().is_empty()).then(|| signature(how.words.trim().to_owned()));
    let copy = retouch::Copy { size: &|old| how.size.of(old), quality: quality as u8, keep: how.keep_metadata, painter };
    retouch::copy(from, to, &copy, load::pixels, cancel)
}

/// Writes words into the lower right corner, light with a dark edge, so that they are seen on every picture.
fn signature(words: String) -> Painter {
    Box::new(move |picture| {
        let drawn = drawn(&words, (picture.wide, picture.high));
        let wide = picture.wide;
        Box::new(move |band, first| {
            let Some((left, top, w, bytes, row)) = &drawn else { return };
            for (y, line) in band.chunks_mut(wide * 4).enumerate() {
                let Some(from) = (first + y).checked_sub(*top).and_then(|y| bytes.get(y * row..y * row + w * 4)) else { continue };
                for (under, over) in line[left * 4..].as_chunks_mut::<4>().0.iter_mut().zip(from.as_chunks::<4>().0) {
                    // Cairo has blue first and colours multiplied already.
                    let [b, g, r, a] = over.map(u32::from);
                    let below = u32::from(under[3]) * (255 - a) / 255;
                    let all = a + below;
                    if a > 0 {
                        for (i, c) in [r, g, b].into_iter().enumerate() {
                            under[i] = ((c * 255 + u32::from(under[i]) * below) / all).min(255) as u8;
                        }
                        under[3] = all as u8;
                    }
                }
            }
        })
    })
}

/// Where the words begin, how wide they are, their pixels, and how long a row of those is.
fn drawn(words: &str, (w, h): (usize, usize)) -> Option<(usize, usize, usize, Vec<u8>, usize)> {
    let layout = pango::Layout::new(&pangocairo::FontMap::new().create_context());
    layout.set_text(words);
    let mut font = pango::FontDescription::from_string("Sans Semi-Bold");
    let fit = |px: f64, font: &mut pango::FontDescription| {
        font.set_absolute_size(px * f64::from(pango::SCALE));
        layout.set_font_description(Some(font));
        layout.pixel_size()
    };
    let px = (w.min(h) as f64 * 0.035).max(9.0);
    let (tw, _) = fit(px, &mut font);
    // Many words get smaller rather than cut off.
    let px = px * (w as f64 * 0.9 / f64::from(tw.max(1))).min(1.0);
    let (tw, th) = fit(px, &mut font);
    let edge = (px / 12.0).max(1.0);
    let (tw, th) = (tw + 2 * edge.ceil() as i32, th + 2 * edge.ceil() as i32);
    let gap = (px * 0.7) as usize;
    let (left, top) = (w.checked_sub(tw as usize + gap)?, h.checked_sub(th as usize + gap)?);
    let mut paper = cairo::ImageSurface::create(cairo::Format::ARgb32, tw, th).ok()?;
    {
        let cr = cairo::Context::new(&paper).ok()?;
        cr.move_to(edge, edge);
        pangocairo::functions::layout_path(&cr, &layout);
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.45);
        cr.set_line_width(2.0 * edge);
        cr.set_line_join(cairo::LineJoin::Round);
        cr.stroke_preserve().ok()?;
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.85);
        cr.fill().ok()?;
    }
    let row = paper.stride() as usize;
    let bytes = paper.data().ok()?.to_vec();
    Some((left, top, tw as usize, bytes, row))
}

pub fn can_turn(window: &Window) -> bool {
    all_are(window, |e| picture::can_turn(&e.display_name()))
}

pub fn can_strip(window: &Window) -> bool {
    all_are(window, |e| picture::can_strip(&e.display_name()))
}

pub fn are_pictures(window: &Window) -> bool {
    all_are(window, |e| convert::kind(&e.display_name()) == Some(Kind::Picture))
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
