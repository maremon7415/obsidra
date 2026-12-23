//! Saved searches: they wait in the sidebar and are looked up afresh every time.

use obsidra_core::{mark, t};
use crate::actions::Action;
use crate::places;
use crate::settings;
use crate::window::Window;
use adw::prelude::*;
use gtk::glib;
use obsidra_core::search::How;
use obsidra_core::{Location, index};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    pub name: String,
    pub at: Location,
}

pub const ACTIONS: &[Action] = &[Action {
    name: "save-search",
    label: mark!("Save this search…"),
    group: mark!("Go"),
    icon: "obsidra-search-save-symbolic",
    keys: &["<Ctrl><Shift>d"],
    run: |w| {
        let at = w.pane().location();
        if let Location::Search { query, .. } = &at {
            present(w, Saved { name: query.clone(), at }, None);
        }
    },
    enabled: Some(|w| matches!(w.pane().location(), Location::Search { .. })),
}];

pub fn edit(window: &Window, saved: &Saved) {
    present(window, saved.clone(), Some(saved.clone()));
}

/// The one form for a new search and for changing the `old` one.
fn present(window: &Window, start: Saved, old: Option<Saved>) {
    let Location::Search { root, query, contents, how } = start.at else { return };
    let title = if old.is_some() { t!("Edit the search") } else { t!("Save this search") };
    let name = adw::EntryRow::builder().title(t!("Name in the sidebar")).text(&start.name).activates_default(true).build();
    let words = adw::EntryRow::builder().title(t!("Words and filters")).text(&query).activates_default(true).build();
    let folder = if root == index::home() { t!("The home folder").into() } else { places::short(&root) };
    let place = adw::ComboRow::builder().title(t!("Where")).model(&gtk::StringList::new(&[folder.as_str(), t!("Everywhere")])).selected(how.everywhere.into()).build();
    let switch = |title: &str, about: &str, on| adw::SwitchRow::builder().title(title).subtitle(about).active(on).build();
    let inside = switch(t!("Look inside files"), t!("Text files and documents that have the words in them"), contents);
    let whole = switch(t!("Whole words only"), t!("“art” does not find “party”"), how.words);
    let regex = switch(t!("Regular expressions"), t!("Each word is a pattern, such as ^IMG_\\d+"), how.regex);
    let form = adw::PreferencesGroup::new();
    for row in [name.upcast_ref::<gtk::Widget>(), words.upcast_ref(), place.upcast_ref(), inside.upcast_ref(), whole.upcast_ref(), regex.upcast_ref()] {
        form.add(row);
    }
    let go = gtk::Button::builder().label(t!("Save")).css_classes(["suggested-action"]).build();
    let cancel = gtk::Button::with_label(t!("Cancel"));
    let head = adw::HeaderBar::builder().show_end_title_buttons(false).show_start_title_buttons(false).build();
    head.pack_start(&cancel);
    head.pack_end(&go);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&head);
    let page = adw::Clamp::builder().maximum_size(480).margin_top(6).margin_bottom(24).margin_start(18).margin_end(18).child(&form).build();
    view.set_content(Some(&gtk::ScrolledWindow::builder().child(&page).hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).build()));
    let dialog = adw::Dialog::builder().title(title).child(&view).content_width(460).focus_widget(&name).default_widget(&go).build();
    let check = glib::clone!(#[weak] name, #[weak] words, #[weak] go, move || go.set_sensitive(!name.text().trim().is_empty() && !words.text().trim().is_empty()));
    check();
    for row in [&name, &words] {
        row.connect_changed(glib::clone!(#[strong] check, move |_| check()));
    }
    cancel.connect_clicked(glib::clone!(#[weak] dialog, move |_| _ = dialog.close()));
    go.connect_clicked(glib::clone!(#[weak] window, #[weak] dialog, move |_| {
        let how = How { everywhere: place.selected() == 1, words: whole.is_active(), regex: regex.is_active() };
        let at = Location::Search { root: root.clone(), query: words.text().trim().into(), contents: inside.is_active(), how };
        let new = Saved { name: name.text().trim().into(), at };
        // The one on the screen shows what became of it.
        if old.as_ref().is_some_and(|o| o.at == window.pane().location()) {
            window.go(&new.at);
        }
        settings::update(|s| match s.searches.iter_mut().find(|s| Some(&**s) == old.as_ref()) {
            Some(found) => *found = new,
            None => {
                s.searches.push(new);
                s.hidden_sections.retain(|h| h != "Searches");
            }
        });
        dialog.close();
    }));
    dialog.present(Some(window));
}
