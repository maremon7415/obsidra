//! Workspaces: the open tabs with their panes and looks under a name, to open again in one step.

use obsidra_core::{mark, t, tn};
use crate::actions::Action;
use crate::pane::Look;
use crate::session::Tabs;
use crate::settings;
use crate::ui;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gio, glib};
use obsidra_core::Location;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::rc::Rc;

const FILE: &str = "workspaces.json";

pub const ACTIONS: &[Action] = &[
    Action { name: "save-workspace", label: mark!("Save tabs as workspace…"), group: mark!("Tabs and windows"), icon: "obsidra-workspace-new-symbolic", keys: &["<Ctrl><Alt>w"], run: save_as, enabled: None },
    Action { name: "workspaces", label: mark!("Workspaces…"), group: mark!("Tabs and windows"), icon: "obsidra-workspace-symbolic", keys: &["<Ctrl><Shift>w"], run: present, enabled: None },
];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Workspace {
    pub name: String,
    tabs: Tabs,
    /// How each place looked. A place keeps one look, wherever it is open.
    looks: Vec<(Location, Look)>,
}

thread_local! {
    static ALL: RefCell<Vec<Workspace>> = RefCell::new(std::fs::read(settings::config_dir().join(FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default());
}

pub fn names() -> Vec<String> {
    ALL.with_borrow(|all| all.iter().map(|w| w.name.clone()).collect())
}

/// False, with a message, when the disk did not take it. Then nothing has changed.
fn change(window: &Window, f: impl FnOnce(&mut Vec<Workspace>)) -> bool {
    let mut all = ALL.with_borrow(Clone::clone);
    f(&mut all);
    all.sort_by(|a, b| obsidra_core::sort::natural(a.name.as_bytes(), b.name.as_bytes()));
    let saved = serde_json::to_vec(&all).map_err(Into::into).and_then(|json| settings::write_atomic(FILE, &json));
    match saved {
        Ok(()) => ALL.set(all),
        Err(e) => {
            window.toast(&t!("The workspaces could not be saved: {e}", e));
            return false;
        }
    }
    true
}

fn now(window: &Window, name: &str) -> Workspace {
    let mut tabs = window.tabs();
    // JSON can't hold a name that is not UTF-8.
    let selected = tabs.tabs.get(tabs.selected).cloned();
    tabs.tabs.retain(|t| serde_json::to_value(t).is_ok());
    tabs.selected = tabs.tabs.iter().position(|t| Some(t) == selected.as_ref()).unwrap_or(0);
    let looks = window.all_panes().iter().map(|p| (p.location().lasting(), p.look())).filter(|l| serde_json::to_value(&l.0).is_ok()).collect();
    Workspace { name: name.into(), tabs, looks }
}

fn save_as(window: &Window) {
    glib::spawn_future_local(glib::clone!(#[weak] window, async move {
        let suggestion = window.pane().location().title();
        let Some(name) = ui::ask_text(&window, t!("Save the open tabs as"), &suggestion, t!("Save")).await else { return };
        if names().contains(&name) && !ui::confirm(&window, &t!("Replace “{name}”?", name), t!("There is a workspace with this name already. The open tabs take the place of what it holds."), t!("Replace")).await {
            return;
        }
        let new = now(&window, &name);
        if change(&window, |all| {
            all.retain(|w| w.name != name);
            all.push(new);
        }) {
            window.toast(&t!("Saved as “{name}”", name));
        }
    }));
}

/// Its tabs take the place of the ones in this window, and a click brings those back.
pub fn open(window: &Window, name: &str) {
    let Some(it) = ALL.with_borrow(|all| all.iter().find(|w| w.name == name).cloned()).filter(|w| !w.tabs.tabs.is_empty()) else { return };
    let before = now(window, "");
    go(window, &it);
    let toast = adw::Toast::builder().title(t!("Opened “{name}”", name)).use_markup(false).button_label(t!("Go back")).build();
    toast.connect_button_clicked(glib::clone!(#[weak] window, move |_| go(&window, &before)));
    window.show_toast(toast);
}

fn go(window: &Window, it: &Workspace) {
    it.looks.iter().for_each(|(at, look)| look.keep(at));
    window.replace_tabs(&it.tabs);
}

/// "3 tabs: Photos, Code and Trash".
fn summary(it: &Workspace) -> String {
    let titles: Vec<String> = it.tabs.tabs.iter().map(|t| t.panes.iter().map(|p| p.title()).collect::<Vec<_>>().join(" | ")).collect();
    format!("{}: {}", tn!("{n} tab", "{n} tabs", n = titles.len()), titles.join(", "))
}

/// The part of the main menu that opens them.
pub fn menu(window: &Window, menu: &gio::Menu) {
    if window.lookup_action("open-workspace").is_none() {
        let action = gio::SimpleAction::new("open-workspace", Some(glib::VariantTy::STRING));
        action.connect_activate(glib::clone!(#[weak] window, move |_, name| if let Some(name) = name.and_then(|n| n.str()) {
            open(&window, name)
        }));
        window.add_action(&action);
    }
    menu.remove_all();
    let all = gio::Menu::new();
    for name in names() {
        let item = gio::MenuItem::new(Some(&name.replace('_', "__")), None);
        item.set_action_and_target_value(Some("win.open-workspace"), Some(&name.to_variant()));
        all.append_item(&item);
    }
    menu.append_section(None, &all);
    let more = gio::Menu::new();
    ACTIONS.iter().for_each(|a| more.append(Some(a.title()), Some(&format!("win.{}", a.name))));
    menu.append_section(None, &more);
}

fn present(window: &Window) {
    let stack = gtk::Stack::builder().vexpand(true).build();
    let save = gtk::Button::builder().label(t!("Save the open tabs…")).css_classes(["pill"]).halign(gtk::Align::Center).build();
    let nothing = adw::StatusPage::builder().icon_name("obsidra-workspace-symbolic").title(t!("No workspaces yet")).description(t!("Keep the open tabs under a name, and open them all again in one step.")).child(&save).css_classes(["compact"]).build();
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).valign(gtk::Align::Start).margin_start(18).margin_end(18).margin_top(6).margin_bottom(18).build();
    list.update_property(&[gtk::accessible::Property::Label(t!("Workspaces"))]);
    stack.add_named(&nothing, Some("nothing"));
    stack.add_named(&gtk::ScrolledWindow::builder().child(&list).hscrollbar_policy(gtk::PolicyType::Never).build(), Some("list"));
    let header = adw::HeaderBar::new();
    let add = ui::icon_button("obsidra-workspace-new-symbolic", t!("Save the open tabs as a workspace"));
    header.pack_start(&add);
    let page = adw::ToolbarView::builder().content(&stack).build();
    page.add_top_bar(&header);
    let dialog = adw::Dialog::builder().title(t!("Workspaces")).content_width(520).content_height(440).child(&page).build();
    for button in [&save, &add] {
        button.connect_clicked(glib::clone!(#[weak] window, #[weak] dialog, move |_| {
            dialog.close();
            save_as(&window);
        }));
    }
    fill(window, &dialog, &list, &stack, &add);
    dialog.present(Some(window));
}

fn fill(window: &Window, dialog: &adw::Dialog, list: &gtk::ListBox, stack: &gtk::Stack, add: &gtk::Button) {
    list.remove_all();
    let again: Rc<dyn Fn()> = Rc::new(glib::clone!(#[weak] window, #[weak] dialog, #[weak] list, #[weak] stack, #[weak] add, move || fill(&window, &dialog, &list, &stack, &add)));
    let all = ALL.with_borrow(Clone::clone);
    stack.set_visible_child_name(if all.is_empty() { "nothing" } else { "list" });
    add.set_visible(!all.is_empty());
    for it in all {
        let row = adw::ActionRow::builder().title(&it.name).subtitle(summary(&it)).use_markup(false).title_lines(1).subtitle_lines(2).activatable(true).build();
        let tool = |icon: &str, says: &str, run: fn(Window, String, Rc<dyn Fn()>)| {
            let button = ui::icon_button(icon, says);
            button.connect_clicked(glib::clone!(#[weak] window, #[strong(rename_to = name)] it.name, #[strong] again, move |_| run(window.clone(), name.clone(), again.clone())));
            row.add_suffix(&button);
        };
        tool("document-save-symbolic", t!("Keep the open tabs in this workspace"), |window, name, again| _ = glib::spawn_future_local(async move {
            if ui::confirm(&window, &t!("Replace “{name}”?", name), t!("The open tabs take the place of what it holds."), t!("Replace")).await {
                let new = now(&window, &name);
                change(&window, |all| all.iter_mut().filter(|w| w.name == name).for_each(|w| *w = new.clone()));
                again();
            }
        }));
        tool("obsidra-rename-symbolic", t!("Rename this workspace"), |window, name, again| _ = glib::spawn_future_local(async move {
            let Some(new) = ui::ask_text(&window, t!("Rename the workspace"), &name, t!("Rename")).await.filter(|n| *n != name) else { return };
            if names().contains(&new) {
                return window.toast(t!("There is a workspace with this name already"));
            }
            change(&window, |all| all.iter_mut().filter(|w| w.name == name).for_each(|w| w.name = new.clone()));
            again();
        }));
        tool("user-trash-symbolic", t!("Remove this workspace"), |window, name, again| _ = glib::spawn_future_local(async move {
            if ui::confirm(&window, &t!("Remove “{name}”?", name), t!("The folders and files in it are not touched."), t!("Remove")).await {
                change(&window, |all| all.retain(|w| w.name != name));
                again();
            }
        }));
        row.connect_activated(glib::clone!(#[weak] window, #[weak] dialog, #[strong(rename_to = name)] it.name, move |_| {
            dialog.close();
            open(&window, &name);
        }));
        list.append(&row);
    }
    // Not the button above the list.
    dialog.set_focus(list.row_at_index(0).as_ref());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Tab;

    #[test]
    fn a_workspace_survives_the_disk() {
        let at = Location::Below("/x/Photos".into());
        let it = Workspace {
            name: "Work".into(),
            tabs: Tabs { tabs: vec![Tab { panes: vec![at.clone(), Location::Trash], active: 1, pinned: true, name: "Work".into() }, Tab::from(&Location::Path("/x/Code".into()))], selected: 1 },
            looks: vec![(at, Look { view: Some(settings::ViewMode::Grid), ..Look::default() })],
        };
        assert_eq!(serde_json::from_slice::<Workspace>(&serde_json::to_vec(&it).unwrap()).unwrap(), it);
        assert_eq!(summary(&it), "2 tabs: Everything in Photos | Trash, Code");
    }
}
