//! What git knows about a line: who wrote it, and where the website of the repository shows it.

use super::*;
use obsidra_core::git;

/// Adds the two commands to those of a reader. They show in its menu once the file turns out to lie in a repository.
pub fn commands(group: &gio::SimpleActionGroup, frame: &Rc<Frame>, line: impl Fn() -> Option<u64> + 'static) {
    let line = Rc::new(line);
    let mut both = vec![];
    for name in ["line-link", "line-author"] {
        let action = gio::SimpleAction::new(name, None);
        action.set_enabled(false);
        let (frame, line) = (Rc::downgrade(frame), line.clone());
        action.connect_activate(move |action, _| {
            let (Some(frame), Some(line)) = (frame.upgrade(), line()) else { return };
            let (path, link) = (frame.path(), action.name() == "line-link");
            glib::spawn_future_local(async move {
                let said = gio::spawn_blocking(move || if link { git::web(&path, Some(line)).map(Ok) } else { git::author(&path, line).map(Err) }).await.ok().flatten();
                match said {
                    Some(Ok(link)) => {
                        frame.window.clipboard().set_text(&link);
                        frame.toast(t!("Web link copied"));
                    }
                    Some(Err(who)) => frame.toast(&t!("{name}, {date}: {subject} ({commit})", name = who.name, date = crate::lang::moment(who.when, t!("%-d %B %Y")), subject = who.subject, commit = who.commit)),
                    None if link => frame.toast(t!("The repository has no website that Obsidra knows")),
                    None => frame.toast(t!("This line is not in a commit yet")),
                }
            });
        });
        group.add_action(&action);
        both.push(action);
    }
    let path = frame.path();
    glib::spawn_future_local(async move {
        let inside = gio::spawn_blocking(move || git::root(&path).is_some()).await.unwrap_or(false);
        both.iter().for_each(|a| a.set_enabled(inside));
    });
}

pub fn menu(to: &gio::Menu) {
    let part = gio::Menu::new();
    for (label, name) in [(t!("Copy web link to this line"), "read.line-link"), (t!("Who wrote this line"), "read.line-author")] {
        let item = gio::MenuItem::new(Some(label), Some(name));
        item.set_attribute_value("hidden-when", Some(&"action-disabled".to_variant()));
        part.append_item(&item);
    }
    to.append_section(None, &part);
}
