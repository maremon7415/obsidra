//! Old zips don't say what alphabet their file names are in. When the guess is wrong, the person picks.

use crate::window::Window;
use adw::prelude::*;
use gtk::{glib, pango};
use obsidra_core::archive::{self, Alphabet};
use obsidra_core::{Location, t};

pub fn can_pick(window: &Window) -> bool {
    matches!(window.pane().location(), Location::Archive { file, .. } if archive::odd_names(&file).is_some())
}

pub fn pick(window: &Window) {
    let Location::Archive { file, .. } = window.pane().location() else { return };
    let Some((names, now)) = archive::odd_names(&file) else { return };
    // The name with the most to tell, without its folders.
    let odd = |raw: &[u8]| raw.iter().filter(|b| !b.is_ascii()).count();
    let example = names.iter().max_by_key(|raw| odd(raw)).cloned().unwrap_or_default();
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let page = adw::ToolbarView::new();
    let dialog = adw::Dialog::builder().title(t!("Read names as")).content_width(460).child(&page).build();
    let mut first: Option<gtk::CheckButton> = None;
    for alphabet in Alphabet::ALL {
        let text = alphabet.read(&example);
        let row = adw::ActionRow::builder().title(glib::markup_escape_text(text.rsplit('/').next().unwrap_or_default())).title_lines(1).subtitle(alphabet.label()).build();
        let check = gtk::CheckButton::builder().active(alphabet == now).valign(gtk::Align::Center).build();
        check.set_group(first.as_ref());
        first.get_or_insert_with(|| check.clone());
        row.add_prefix(&check);
        row.set_activatable_widget(Some(&check));
        check.connect_toggled(glib::clone!(#[weak] window, #[weak] dialog, #[strong] file, move |c| {
            if c.is_active() {
                archive::read_names_as(&file, alphabet);
                dialog.close();
                // The folder on screen may have another name now.
                let top = Location::Archive { file: file.clone(), inner: std::path::PathBuf::new() };
                window.pane().navigate(&top);
            }
        }));
        list.append(&row);
    }
    let hint = gtk::Label::builder().label(t!("This archive does not say what alphabet its file names are in. Pick the line that reads right.")).wrap(true).xalign(0.0).natural_wrap_mode(gtk::NaturalWrapMode::None).wrap_mode(pango::WrapMode::WordChar).css_classes(["soft"]).build();
    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(14).margin_start(24).margin_end(24).margin_top(4).margin_bottom(24).build();
    body.append(&hint);
    body.append(&list);
    page.set_content(Some(&gtk::ScrolledWindow::builder().child(&body).hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).build()));
    page.add_top_bar(&adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new(t!("Read names as"), &file.file_name().unwrap_or_default().to_string_lossy())).build());
    dialog.present(Some(window));
}
