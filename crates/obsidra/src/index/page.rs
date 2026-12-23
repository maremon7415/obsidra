//! The page of the preferences about the list of all files.

use obsidra_core::{t, tn};
use super::{State, Want};
use crate::settings::{self, Settings};
use crate::{places, session, ui};
use adw::prelude::*;
use gtk::{gio, glib};
use obsidra_core::format;
use obsidra_core::index::{self, CACHE_MARK, Place, PlaceKind};

pub fn page() -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder().name("search").title(t!("Search")).icon_name("system-search-symbolic").build();
    [list(), listed_places(), skipped(), history()].iter().for_each(|g| page.add(g));
    page
}

fn small(label: &str) -> gtk::Button {
    gtk::Button::builder().label(label).css_classes(["pill-small"]).valign(gtk::Align::Center).build()
}

fn list() -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title(t!("Search everywhere")).description(t!("Obsidra keeps a list of the names, sizes and dates of your files, so that it finds them at once. The list stays on this computer and only you can read it.")).build();
    let keep = adw::SwitchRow::builder().title(t!("Keep a list of my files")).subtitle(t!("Without it, a search over everything reads the disk each time and only looks in your home folder")).active(settings::get().index).build();
    keep.connect_active_notify(|r| settings::update(|s| s.index = r.is_active()));
    group.add(&keep);
    let about = adw::ActionRow::new();
    let spinner = gtk::Spinner::builder().spinning(true).build();
    let (again, delete) = (small(t!("Build again")), small(t!("Delete it")));
    about.add_suffix(&spinner);
    about.add_suffix(&again);
    about.add_suffix(&delete);
    group.add(&about);
    again.connect_clicked(|_| super::refresh(Want::Anew));
    // Without the switch the list would be back in a few minutes.
    delete.connect_clicked(glib::clone!(#[weak] keep, move |_| keep.set_active(false)));
    delete.set_tooltip_text(Some(t!("Deletes the list and keeps none from now on")));
    let show = glib::clone!(#[weak] about, #[weak] keep, #[weak] spinner, #[weak] again, #[upgrade_or] false, move |s: &State| {
        let on = settings::get().index;
        keep.set_active(on);
        about.set_visible(on);
        spinner.set_visible(s.working.is_some());
        again.set_sensitive(s.working.is_none());
        let size = |a: &index::About| tn!("{n} name in {size}", "{n} names in {size}", n = a.files, size = format::size(a.bytes));
        let (title, subtitle) = match (&s.about, s.working) {
            (_, Some(0)) => (t!("Looking for changes").into(), s.about.as_ref().map(size).unwrap_or_default()),
            (_, Some(n)) => (t!("Listing your files").into(), tn!("{n} name so far", "{n} names so far", n = n)),
            _ if s.trouble.is_some() => (t!("The list could not be made").into(), s.trouble.clone().unwrap_or_default()),
            (Some(a), None) if s.saving => (size(a), t!("Checked {ago}. It waits while the battery saver is on.", ago = super::ago(a.at))),
            (Some(a), None) => (size(a), t!("Checked {ago}", ago = super::ago(a.at))),
            (None, None) if s.saving => (t!("There is no list yet").into(), t!("It waits while the battery saver is on.").into()),
            (None, None) => (t!("There is no list yet").into(), t!("It is made in the background, soon after Obsidra starts.").into()),
        };
        about.set_title(&title);
        about.set_subtitle(&glib::markup_escape_text(&subtitle));
        about.root().is_some()
    });
    show(&super::state());
    super::on_change(show);
    super::refresh(Want::WhenOld);
    group
}

fn listed_places() -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title(t!("Places on the list")).build();
    glib::spawn_future_local(glib::clone!(#[weak] group, async move {
        for place in gio::spawn_blocking(|| index::places().0).await.unwrap_or_default() {
            group.add(&place_row(&place));
        }
    }));
    group
}

fn place_row(place: &Place) -> adw::SwitchRow {
    let path = places::short(&place.path);
    let about = match place.kind {
        PlaceKind::Home => t!("Always on the list").into(),
        PlaceKind::Drive => path,
        PlaceKind::Removable => t!("{path}, a drive that can be taken out", path),
        PlaceKind::Network => t!("{path}, on the network, where listing takes long", path),
    };
    let name = if place.kind == PlaceKind::Home { t!("Home folder").into() } else { places::label(&place.path) };
    let row = adw::SwitchRow::builder().title(glib::markup_escape_text(&name)).subtitle(glib::markup_escape_text(&about)).active(super::is_chosen(&settings::get(), place)).build();
    // A name that is not text can't be a key in the settings.
    let key = place.path.to_str().map(str::to_owned).filter(|_| place.kind != PlaceKind::Home);
    row.set_sensitive(key.is_some());
    row.connect_active_notify(move |r| if let Some(key) = key.clone() {
        settings::update(|s| _ = s.index_places.insert(key, r.is_active()));
    });
    row
}

fn skipped() -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title(t!("Folders to leave out")).description(t!("Obsidra lists these folders by name and does not look inside them. Give a name, the end of a path, or a whole path; * stands for any letters.")).build();
    let reset = small(t!("Back to the usual ones"));
    reset.connect_clicked(|_| settings::update(|s| s.index_skip = index::usual_skips()));
    group.set_header_suffix(Some(&reset));
    let add = adw::EntryRow::builder().title(t!("Leave out another folder")).show_apply_button(true).build();
    add.connect_apply(|row| {
        let text = row.text().trim().to_owned();
        settings::update(|s| if !text.is_empty() && !s.index_skip.contains(&text) { s.index_skip.push(text) });
        row.set_text("");
    });
    group.add(&add);
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).margin_top(12).build();
    group.add(&list);
    let seen = std::cell::RefCell::new(None);
    let fill = glib::clone!(#[weak] list, #[weak] reset, #[upgrade_or] false, move |s: &Settings| {
        if seen.replace(Some(s.index_skip.clone())).as_ref() == Some(&s.index_skip) {
            return list.root().is_some();
        }
        ui::clear(&list);
        for skip in &s.index_skip {
            let (title, about) = if skip == CACHE_MARK { (t!("Folders marked as caches"), t!("They have a file called CACHEDIR.TAG in them")) } else { (skip.as_str(), "") };
            let row = adw::ActionRow::builder().title(glib::markup_escape_text(title)).subtitle(about).build();
            let remove = ui::icon_button("list-remove-symbolic", &t!("Look inside {skip} again", skip));
            let gone = skip.clone();
            remove.connect_clicked(move |_| {
                let gone = gone.clone();
                glib::idle_add_local_once(move || settings::update(|s| s.index_skip.retain(|k| *k != gone)));
            });
            row.add_suffix(&remove);
            list.append(&row);
        }
        list.set_visible(!s.index_skip.is_empty());
        reset.set_visible(s.index_skip != index::usual_skips());
        list.root().is_some()
    });
    fill(&settings::get());
    settings::on_change(fill);
    group
}

fn history() -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title(t!("Earlier searches")).build();
    let row = adw::ActionRow::builder().title(t!("Search history")).subtitle(t!("The Up key in the search field brings back what you searched for")).build();
    let forget = small(t!("Forget it"));
    forget.set_sensitive(!session::searches().is_empty());
    forget.connect_clicked(|b| {
        session::forget_searches();
        b.set_sensitive(false);
    });
    row.add_suffix(&forget);
    group.add(&row);
    group
}
