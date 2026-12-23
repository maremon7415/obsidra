//! The "Connect to server" dialog.

use crate::settings::{self, Server};
use crate::sidebar;
use crate::window::Window;
use adw::prelude::*;
use gtk::glib;

/// Label, URI scheme, default port, and what the folder field means there.
const KINDS: [(&str, &str, u16, &str); 6] = [
    ("SSH (sftp)", "sftp", 22, "Folder"),
    ("Windows share (smb)", "smb", 445, "Share name"),
    ("FTP", "ftp", 21, "Folder"),
    ("WebDAV", "davs", 443, "Folder"),
    ("WebDAV without encryption", "dav", 80, "Folder"),
    ("NFS", "nfs", 2049, "Exported folder"),
];

/// Whether an address like this is a place we can connect to.
pub fn knows(scheme: &str) -> bool {
    KINDS.iter().any(|k| k.1 == scheme)
}

pub fn present(window: &Window) {
    let kind = adw::ComboRow::builder().title("Type").model(&gtk::StringList::new(&KINDS.map(|k| k.0))).build();
    let host = adw::EntryRow::builder().title("Server address").build();
    let user = adw::EntryRow::builder().title("User name (optional)").build();
    let folder = adw::EntryRow::builder().title("Folder (optional)").build();
    let port = adw::SpinRow::builder().title("Port").adjustment(&gtk::Adjustment::new(22.0, 1.0, 65535.0, 1.0, 10.0, 0.0)).build();
    let keep = adw::SwitchRow::builder().title("Keep in the sidebar").active(true).build();
    kind.connect_selected_notify(glib::clone!(#[weak] port, #[weak] folder, move |k| {
        let (_, _, number, title) = KINDS[k.selected() as usize];
        port.set_value(number.into());
        folder.set_title(&format!("{title} (optional)"));
    }));

    let form = adw::PreferencesGroup::builder().description("You can also paste an address like sftp://host/folder straight into the path bar.").build();
    for row in [kind.upcast_ref::<gtk::Widget>(), host.upcast_ref(), folder.upcast_ref(), user.upcast_ref(), port.upcast_ref(), keep.upcast_ref()] {
        form.add(row);
    }
    let go = gtk::Button::builder().label("Connect").css_classes(["suggested-action"]).sensitive(false).build();
    let cancel = gtk::Button::with_label("Cancel");
    let head = adw::HeaderBar::builder().show_end_title_buttons(false).show_start_title_buttons(false).build();
    head.pack_start(&cancel);
    head.pack_end(&go);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&head);
    let page = adw::Clamp::builder().maximum_size(480).margin_top(6).margin_bottom(24).margin_start(18).margin_end(18).child(&form).build();
    view.set_content(Some(&gtk::ScrolledWindow::builder().child(&page).hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).build()));
    let dialog = adw::Dialog::builder().title("Connect to server").child(&view).content_width(460).focus_widget(&host).default_widget(&go).build();
    host.set_activates_default(true);
    folder.set_activates_default(true);
    user.set_activates_default(true);
    host.connect_changed(glib::clone!(#[weak] go, move |h| go.set_sensitive(!h.text().trim().is_empty())));
    cancel.connect_clicked(glib::clone!(#[weak] dialog, move |_| _ = dialog.close()));
    go.connect_clicked(glib::clone!(#[weak] window, #[weak] dialog, move |_| {
        let (_, scheme, usual, _) = KINDS[kind.selected() as usize];
        let port = port.value() as u16;
        let uri = uri(scheme, &host.text(), &user.text(), (port != usual).then_some(port), &folder.text());
        if keep.is_active() {
            let server = Server { name: host.text().trim().into(), uri: uri.clone() };
            settings::update(|s| if !s.servers.contains(&server) { s.servers.push(server) });
        }
        dialog.close();
        sidebar::connect(&window, uri, false);
    }));
    dialog.present(Some(window));
}

fn uri(scheme: &str, host: &str, user: &str, port: Option<u16>, folder: &str) -> String {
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
