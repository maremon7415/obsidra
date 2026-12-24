//! The Compress dialog: name, format, how hard to try, and a password.

use obsidra_core::{lang::tr, mark, t, tn};
use super::{job, parts::SizeRows, picked_files, short};
use crate::{settings, transfers};
use crate::window::Window;
use adw::prelude::*;
use gtk::{glib, pango};
use obsidra_core::archive::{self, Format, Level, Options};
use obsidra_core::ops::{self, Control, Request, Step};
use std::cell::Cell;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const FORMATS: [(Format, &str); 5] = [
    (Format::Zip, mark!("Universal")),
    (Format::SevenZ, mark!("Smallest files")),
    (Format::TarGz, mark!("Classic Linux")),
    (Format::TarXz, mark!("Small, slower")),
    (Format::TarZst, mark!("Fastest")),
];
const LEVELS: [(Level, &str, &str); 3] = [
    (Level::Fast, mark!("Fast"), mark!("Done soonest. Good for sending something once.")),
    (Level::Normal, mark!("Balanced"), mark!("Nearly as small as it gets, in much less time.")),
    (Level::Small, mark!("Smallest"), mark!("Takes several times as long to save a little more space.")),
];

/// A row of toggles where exactly one is on. `picked` gets its position.
pub fn choice(items: impl Iterator<Item = gtk::ToggleButton>, first: usize, holder: &gtk::Box, picked: impl Fn(usize) + 'static) {
    let picked = Rc::new(picked);
    let mut leader: Option<gtk::ToggleButton> = None;
    for (at, button) in items.enumerate() {
        button.set_group(leader.as_ref());
        button.set_active(at == first);
        let picked = picked.clone();
        button.connect_toggled(move |b| {
            if b.is_active() {
                picked(at);
            }
        });
        holder.append(&button);
        leader.get_or_insert(button);
    }
}

pub fn heading(text: &str) -> gtk::Label {
    gtk::Label::builder().label(text).xalign(0.0).css_classes(["heading", "soft"]).margin_top(20).margin_bottom(8).build()
}

pub fn open(window: &Window) {
    open_for(window, picked_files(window));
}

pub fn open_for(window: &Window, sources: Vec<PathBuf>) {
    let Some(first) = sources.first() else { return };
    let folder: PathBuf = window.pane().location().folder().or(first.parent()).unwrap_or(Path::new("/")).into();
    let suggested = match &sources[..] {
        [one] if one.is_dir() => one.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        [one] => archive::stem(one).to_string_lossy().into_owned(),
        _ => folder.file_name().map_or_else(|| t!("Archive").into(), |n| n.to_string_lossy().into_owned()),
    };

    let name = gtk::Entry::builder().text(&suggested).hexpand(true).activates_default(true).css_classes(["archive-name"]).build();
    name.update_property(&[gtk::accessible::Property::Label(t!("Archive name"))]);
    let extension = gtk::Label::builder().css_classes(["archive-ext", "soft"]).build();
    let top = gtk::Box::builder().spacing(8).build();
    top.append(&name);
    top.append(&extension);

    let cards = gtk::Box::builder().spacing(8).homogeneous(true).build();
    let levels = gtk::Box::builder().homogeneous(true).css_classes(["linked", "levels"]).build();
    let password = adw::PasswordEntryRow::builder().title(t!("Password (optional)")).activates_default(true).build();
    let secret = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).margin_top(20).build();
    secret.append(&password);
    let last = settings::get();
    let split = SizeRows::new(t!("Parts"), true, last.pack_split);
    secret.append(&split.pick);
    secret.append(&split.other);
    let hides = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["soft", "caption"]).margin_top(6).margin_start(4).build();
    let locked = gtk::Box::new(gtk::Orientation::Vertical, 0);
    locked.append(&secret);
    locked.append(&hides);

    let about = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["soft", "caption"]).margin_top(6).margin_start(4).build();
    let more = More::new(&last, sources.len());

    let result = gtk::Label::builder().xalign(0.0).hexpand(true).ellipsize(pango::EllipsizeMode::Middle).css_classes(["soft"]).build();
    let create = gtk::Button::builder().label(t!("Create archive")).css_classes(["suggested-action", "pill"]).valign(gtk::Align::Center).build();
    // Below the page, so that it stays in sight however many options are open.
    let foot = gtk::Box::builder().spacing(12).css_classes(["tool-foot", "wide"]).build();
    foot.append(&result);
    foot.append(&create);

    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).margin_start(24).margin_end(24).margin_top(4).margin_bottom(24).build();
    for part in [top.upcast_ref::<gtk::Widget>(), heading(t!("Format")).upcast_ref(), cards.upcast_ref(), heading(t!("Compression")).upcast_ref(), levels.upcast_ref(), about.upcast_ref(), locked.upcast_ref(), more.list.upcast_ref()] {
        body.append(part);
    }
    let page = adw::ToolbarView::builder().content(&gtk::ScrolledWindow::builder().child(&body).hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).build()).build();
    let what = tn!("{n} item", "{n} items", n = sources.len());
    let title = if let [one] = &sources[..] { one.file_name().unwrap_or_default().to_string_lossy().into_owned() } else { what };
    page.add_top_bar(&adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new(t!("Compress"), &title)).build());
    page.add_bottom_bar(&foot);
    let dialog = adw::Dialog::builder().title(t!("Compress")).content_width(600).child(&page).default_widget(&create).focus_widget(&name).build();

    let (format, level) = (Rc::new(Cell::new(FORMATS.iter().position(|f| f.0 == last.pack_format).unwrap_or(0))), Rc::new(Cell::new(last.pack_level as usize)));
    let update = glib::clone!(
        #[weak]
        name,
        #[weak]
        extension,
        #[weak]
        result,
        #[weak]
        create,
        #[weak]
        secret,
        #[weak]
        hides,
        #[strong]
        format,
        #[strong]
        folder,
        #[strong]
        split,
        #[strong]
        more,
        #[strong]
        sources,
        move || {
            let format = FORMATS[format.get()].0;
            more.apart.set_visible(format == Format::SevenZ);
            let each = more.each.is_active();
            name.set_sensitive(!each);
            extension.set_label(&format!(".{}", format.extension()));
            secret.set_sensitive(format.can_encrypt());
            hides.set_label(match format {
                Format::Zip => t!("File names stay visible. Choose 7z to hide them too."),
                Format::SevenZ => t!("Hides the file names as well."),
                _ => t!("Only zip and 7z can have a password or be split."),
            });
            let text = name.text();
            let problem = match text.trim() {
                _ if each => None,
                "" => Some(t!("Give the archive a name")),
                n if n.contains('/') => Some(t!("A name can't have / in it")),
                n if n.len() > 240 => Some(t!("That name is too long")),
                "." | ".." => Some(t!("That name is taken by the system")),
                _ => None,
            };
            create.set_sensitive(problem.is_none());
            result.set_label(&problem.map_or_else(
                || {
                    if each {
                        return tn!("Saves {n} archive to {path}, named after what is in it", "Saves {n} archives to {path}, each named after what is in it", n = sources.len(), path = short(&folder));
                    }
                    let first = if format.can_split() && split.size().is_some() { ".001" } else { "" };
                    let wish = format!("{}.{}{first}", text.trim(), format.extension());
                    let free = archive::free_name(&folder, OsStr::new(&wish));
                    let path = short(&folder.join(&free));
                    if free == *wish { t!("Saves to {path}", path) } else { t!("That name is taken. Saves to {path}", path) }
                },
                str::to_owned,
            ));
        }
    );
    let update = Rc::new(update);
    let card = |(format, about): &(Format, &str)| {
        let inside = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(3).valign(gtk::Align::Center).build();
        inside.append(&gtk::Label::builder().label(format.extension()).css_classes(["card-name"]).build());
        inside.append(&gtk::Label::builder().label(tr(about)).css_classes(["caption", "soft"]).wrap(true).justify(gtk::Justification::Center).build());
        gtk::ToggleButton::builder().child(&inside).css_classes(["choice-card"]).build()
    };
    choice(FORMATS.iter().map(card), format.get(), &cards, glib::clone!(#[strong] update, #[strong] format, move |at| {
        format.set(at);
        update();
    }));
    choice(LEVELS.iter().map(|(_, label, _)| gtk::ToggleButton::with_label(tr(label))), level.get(), &levels, glib::clone!(#[strong] level, #[weak] about, move |at| {
        level.set(at);
        about.set_label(tr(LEVELS[at].2));
    }));
    about.set_label(tr(LEVELS[level.get()].2));
    name.connect_changed(glib::clone!(#[strong] update, move |_| update()));
    split.on_change(glib::clone!(#[strong] update, move || update()));
    more.each.connect_active_notify(glib::clone!(#[strong] update, move |_| update()));
    update();

    create.connect_clicked(glib::clone!(
        #[weak]
        window,
        #[weak]
        dialog,
        #[weak]
        name,
        #[weak]
        password,
        move |_| {
            let format = FORMATS[format.get()].0;
            let secret = Some(password.text().to_string()).filter(|p| !p.is_empty() && format.can_encrypt());
            let leaves_out = more.leaves_out.is_active();
            let leave_out = if leaves_out { more.names.text().split(',').map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()).collect() } else { vec![] };
            let options = Options { format, level: LEVELS[level.get()].0, password: secret, split: split.size().filter(|_| format.can_split()), apart: more.apart.is_active(), leave_out };
            settings::update(|s| {
                (s.pack_format, s.pack_level, s.pack_split, s.pack_apart) = (options.format, options.level, split.size(), options.apart);
                (s.pack_leaves_out, s.pack_leave_out) = (leaves_out, more.names.text().into());
            });
            // Each new archive with what goes in it.
            let all: Vec<(PathBuf, Vec<PathBuf>)> = if more.each.is_active() {
                sources.iter().map(|s| (folder.join(named_after(s, format)), vec![s.clone()])).collect()
            } else {
                vec![(folder.join(format!("{}.{}", name.text().trim(), format.extension())), sources.clone())]
            };
            dialog.close();
            make(&window, all, options, more.trash.is_active() && !leaves_out);
        }
    ));
    dialog.present(Some(window));
    // The whole name is selected, so typing replaces it.
    name.grab_focus();
}

fn named_after(source: &Path, format: Format) -> std::ffi::OsString {
    let mut name = if source.is_dir() { source.file_name().unwrap_or_default().to_owned() } else { archive::stem(source) };
    name.push(".");
    name.push(format.extension());
    name
}

/// What only some need, folded away.
#[derive(Clone)]
struct More {
    list: gtk::ListBox,
    /// An archive for each item.
    each: adw::SwitchRow,
    apart: adw::SwitchRow,
    leaves_out: adw::SwitchRow,
    names: adw::EntryRow,
    trash: adw::SwitchRow,
}

impl More {
    fn new(last: &settings::Settings, count: usize) -> More {
        let switch = |title: &str, subtitle: &str, on: bool| adw::SwitchRow::builder().title(title).subtitle(subtitle).active(on).build();
        let each = switch(t!("An archive for each item"), t!("Instead of one with everything in it"), false);
        each.set_visible(count > 1);
        let apart = switch(t!("Quick to open single files"), t!("Packs files in small groups. The archive gets a little bigger."), last.pack_apart);
        let leaves_out = switch(t!("Leave out files by name"), t!("Things that a program can make again, for example"), last.pack_leaves_out);
        let names = adw::EntryRow::builder().title(t!("Names, with commas between them. * stands for anything")).text(&last.pack_leave_out).build();
        // Not remembered: nothing should go to the trash because it did so last week.
        let trash = switch(t!("Move the originals to the trash afterwards"), t!("The archive is tested first"), false);
        leaves_out.bind_property("active", &names, "visible").sync_create().build();
        // What was left out would be lost with the rest.
        leaves_out.bind_property("active", &trash, "sensitive").invert_boolean().sync_create().build();
        let rows = adw::ExpanderRow::builder().title(t!("More options")).build();
        rows.add_row(&each);
        rows.add_row(&apart);
        rows.add_row(&leaves_out);
        rows.add_row(&names);
        rows.add_row(&trash);
        // What is on from the last time should not be a surprise.
        rows.set_expanded(last.pack_leaves_out);
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).margin_top(12).build();
        list.append(&rows);
        More { list, each, apart, leaves_out, names, trash }
    }
}

/// Makes the archives one after the other, and with `trash` then puts away what is in them.
fn make(window: &Window, all: Vec<(PathBuf, Vec<PathBuf>)>, options: Options, trash: bool) {
    let title = match &all[..] {
        [(to, _)] => t!("Compressing to “{name}”", name = to.file_name().unwrap_or_default().to_string_lossy()),
        many => tn!("Making {n} archive", "Making {n} archives", n = many.len()),
    };
    let places = t!("In {folder}", folder = short(all[0].0.parent().unwrap_or(Path::new("/"))));
    let work = move |cancel: &obsidra_core::Cancel, tell: archive::OnProgress| {
        let (mut made, mut steps, mut failed) = (vec![], vec![], vec![]);
        // With several steps each counts the same, because how long the next ones take is not known yet.
        let rounds = all.len() as u64 * if trash { 2 } else { 1 };
        let mut round = 0;
        let share = |round: u64, p: archive::Progress| if rounds == 1 { tell(p) } else { tell(archive::Progress { done: round * 1000 + p.done * 1000 / p.total.max(1).max(p.done), total: rounds * 1000, name: p.name }) };
        for (to, sources) in all {
            let before = trash.then(|| archive::moment(&sources, cancel));
            let result = archive::create(&to, &sources, &options, cancel, &|p| share(round, p)).and_then(|path| {
                // Undo takes all parts of a split archive.
                steps.extend(archive::parts(&path).unwrap_or_else(|_| vec![path.clone()]).into_iter().map(Step::Made));
                made.push(path.clone());
                if let Some(before) = before {
                    if let Some(password) = &options.password {
                        archive::unlock(&path, password)?;
                    }
                    archive::test(&path, cancel, &|p| share(round + 1, p))?;
                    if before? != archive::moment(&sources, cancel)? {
                        anyhow::bail!(t!("The archive was made, but the originals changed meanwhile and were kept"));
                    }
                    let report = ops::run(&Request::Trash(sources), &Control::default(), &|_| unreachable!("nothing is in the way in the trash"));
                    steps.extend(report.undo.map_or_else(Vec::new, |u| u.steps));
                    if let Some(first) = report.failed.first() {
                        anyhow::bail!("{}", first.why);
                    }
                }
                Ok(())
            });
            round += if trash { 2 } else { 1 };
            if let Err(e) = result {
                // What was made before a cancel stays, and can be undone.
                if cancel.is_cancelled() && made.is_empty() {
                    return Err(e);
                }
                if cancel.is_cancelled() {
                    break;
                }
                failed.push((to, e));
            }
        }
        Ok((made, steps, failed))
    };
    job::start(window, title, places, work, |window, done| {
        let (made, steps, failed) = match done {
            Ok(all) => all,
            Err(e) => return job::failed(window, t!("The archive was not created"), &e),
        };
        if !made.is_empty() {
            let what = match &made[..] {
                [one] => format!("“{}”", one.file_name().unwrap_or_default().to_string_lossy()),
                many => tn!("{n} archive", "{n} archives", n = many.len()),
            };
            let text = match &made[..] {
                [one] => t!("Created {name}", name = one.file_name().unwrap_or_default().to_string_lossy()),
                _ => t!("Created {name}", name = &what),
            };
            transfers::told_made(window, &text, ops::Undo { label: t!("Create {what}", what), steps }, &made);
        }
        match &failed[..] {
            [] => {}
            [(_, e)] if made.is_empty() => job::failed(window, t!("The archive was not created"), e),
            some => {
                let lines: Vec<String> = some.iter().map(|(to, e)| format!("“{}”: {e:#}", to.file_name().unwrap_or_default().to_string_lossy())).collect();
                job::failed(window, t!("Not everything was done"), &anyhow::anyhow!(lines.join("\n\n")));
            }
        }
    });
}
