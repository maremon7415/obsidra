//! The "Connect to server" dialog.

use obsidra_core::{lang::tr, mark, t};
use crate::settings::{self, Server};
use crate::sidebar;
use crate::window::Window;
use adw::prelude::*;
use gtk::glib;
use std::rc::Rc;

/// Label, URI scheme, default port, and what the folder field means there.
const KINDS: [(&str, &str, u16, &str); 6] = [
    ("SSH (sftp)", "sftp", 22, mark!("Folder")),
    (mark!("Windows share (smb)"), "smb", 445, mark!("Share name")),
    ("FTP", "ftp", 21, mark!("Folder")),
    ("WebDAV", "davs", 443, mark!("Folder")),
    (mark!("WebDAV without encryption"), "dav", 80, mark!("Folder")),
    ("NFS", "nfs", 2049, mark!("Exported folder")),
];

/// Whether an address like this is a place we can connect to.
pub fn knows(scheme: &str) -> bool {
    KINDS.iter().any(|k| k.1 == scheme)
}

/// Three ways to a place on another computer, a tab for each.
pub fn present(window: &Window) {
    let pages = adw::NavigationView::new();
    let dialog = adw::Dialog::builder().title(t!("Connect to server")).child(&pages).content_width(500).content_height(630).build();
    let leave: Rc<dyn Fn()> = Rc::new(glib::clone!(#[weak] dialog, move || _ = dialog.close()));
    let (nearby, stop) = crate::around::page(window, &pages, leave.clone());
    dialog.connect_closed(move |_| stop());
    let tabs = adw::ViewStack::new();
    for (name, title, icon, page) in [
        ("nearby", t!("Nearby"), "network-wireless-symbolic", nearby),
        ("cloud", t!("Cloud drives"), "obsidra-cloud-symbolic", crate::cloud::page(window, leave.clone())),
        ("address", t!("Address"), "network-server-symbolic", address(window, &dialog, leave)),
    ] {
        tabs.add_titled_with_icon(&crate::ui::column(&page), Some(name), title, icon);
    }
    let sheet = crate::ui::sheet(t!("Connect to server"), &tabs);
    if let Some(view) = sheet.child().and_downcast::<adw::ToolbarView>() {
        let switch = adw::ViewSwitcher::builder().stack(&tabs).policy(adw::ViewSwitcherPolicy::Narrow).halign(gtk::Align::Center).margin_bottom(6).build();
        view.add_top_bar(&switch);
    }
    pages.add(&sheet);
    dialog.present(Some(window));
}

fn address(window: &Window, dialog: &adw::Dialog, leave: Rc<dyn Fn()>) -> gtk::Widget {
    let kind = adw::ComboRow::builder().title(t!("Type")).model(&gtk::StringList::new(&KINDS.map(|k| tr(k.0)))).build();
    let host = adw::EntryRow::builder().title(t!("Server address")).build();
    let user = adw::EntryRow::builder().title(t!("User name (optional)")).build();
    let folder = adw::EntryRow::builder().title(t!("Folder (optional)")).build();
    let port = adw::SpinRow::builder().title(t!("Port")).adjustment(&gtk::Adjustment::new(22.0, 1.0, 65535.0, 1.0, 10.0, 0.0)).build();
    let keep = adw::SwitchRow::builder().title(t!("Keep in the sidebar")).active(true).build();
    kind.connect_selected_notify(glib::clone!(#[weak] port, #[weak] folder, move |k| {
        let (_, _, number, title) = KINDS[k.selected() as usize];
        port.set_value(number.into());
        folder.set_title(&t!("{title} (optional)", title = tr(title)));
    }));

    let form = adw::PreferencesGroup::builder().description(t!("You can also paste an address like sftp://host/folder straight into the path bar.")).build();
    for row in [kind.upcast_ref::<gtk::Widget>(), host.upcast_ref(), folder.upcast_ref(), user.upcast_ref(), port.upcast_ref(), keep.upcast_ref()] {
        form.add(row);
    }
    let go = gtk::Button::builder().label(t!("Connect")).css_classes(["suggested-action", "pill"]).halign(gtk::Align::Center).sensitive(false).build();
    // The key belongs to this page only.
    go.connect_map(glib::clone!(#[weak] dialog, #[weak] host, move |go| {
        dialog.set_default_widget(Some(go));
        host.grab_focus();
    }));
    host.set_activates_default(true);
    folder.set_activates_default(true);
    user.set_activates_default(true);
    host.connect_changed(glib::clone!(#[weak] go, move |h| go.set_sensitive(!h.text().trim().is_empty())));
    go.connect_clicked(glib::clone!(#[weak] window, move |_| {
        let (_, scheme, usual, _) = KINDS[kind.selected() as usize];
        let port = port.value() as u16;
        let uri = uri(scheme, &host.text(), &user.text(), (port != usual).then_some(port), &folder.text());
        if keep.is_active() {
            let server = Server { name: host.text().trim().into(), uri: uri.clone() };
            settings::update(|s| if !s.servers.contains(&server) { s.servers.push(server) });
        }
        leave();
        sidebar::connect(&window, uri, false);
    }));
    let all = gtk::Box::new(gtk::Orientation::Vertical, 20);
    all.append(&form);
    all.append(&go);
    all.upcast()
}

pub fn uri(scheme: &str, host: &str, user: &str, port: Option<u16>, folder: &str) -> String {
    let escape = |s: &str, keep: &str| glib::Uri::escape_string(s.trim(), Some(keep), false).to_string();
    let host = host.trim();
    // A bare IPv6 address needs brackets in a URI.
    let host = if host.parse::<std::net::Ipv6Addr>().is_ok() { format!("[{host}]") } else { escape(host, "[]:") };
    let user = if user.trim().is_empty() { String::new() } else { format!("{}@", escape(user, ";")) };
    let port = port.map(|p| format!(":{p}")).unwrap_or_default();
    format!("{scheme}://{user}{host}{port}/{}", escape(folder.trim().trim_start_matches('/'), "/"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn addresses() {
        assert_eq!(super::uri("sftp", " nas.local ", "", None, ""), "sftp://nas.local/");
        assert_eq!(super::uri("smb", "nas", "me@home", None, "My share/x"), "smb://me%40home@nas/My%20share/x");
        assert_eq!(super::uri("ftp", "fe80::1", "", Some(2121), "/pub"), "ftp://[fe80::1]:2121/pub");
    }
}
