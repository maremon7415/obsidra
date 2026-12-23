//! Small pieces the whole shell is made of.

use obsidra_core::{lang::tr, mark, t};
use crate::actions;
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};
use std::cell::Cell;

/// The arrow keys as if all lines ran from left to right: Right leads on, Left back.
pub fn ahead(on: &impl IsA<gtk::Widget>, key: gdk::Key) -> gdk::Key {
    use gdk::Key as K;
    match key {
        K::Left | K::KP_Left if on.direction() == gtk::TextDirection::Rtl => K::Right,
        K::Right | K::KP_Right if on.direction() == gtk::TextDirection::Rtl => K::Left,
        key => key,
    }
}

/// A flat button that is only an icon, so it always carries its name.
pub fn icon_button(icon: &str, name: &str) -> gtk::Button {
    let button = gtk::Button::builder().icon_name(icon).tooltip_text(name).css_classes(["flat"]).valign(gtk::Align::Center).focus_on_click(false).build();
    button.update_property(&[gtk::accessible::Property::Label(name)]);
    button
}

/// What the buttons that GTK and libadwaita put in their own widgets do, by their icon.
pub fn meaning(icon: &str) -> Option<&'static str> {
    Some(match icon.trim_end_matches("-symbolic") {
        "window-close" => t!("Close"),
        "window-minimize" => t!("Minimize"),
        "window-maximize" => t!("Maximize"),
        "window-restore" => t!("Restore the size"),
        "list-add" | "value-increase" => t!("More"),
        "list-remove" | "value-decrease" => t!("Less"),
        "go-previous" => t!("Back"),
        "go-next" => t!("Next"),
        "edit-clear" => t!("Clear"),
        "edit-find" | "system-search" => t!("Search"),
        "view-reveal" => t!("Show the text"),
        "view-conceal" => t!("Hide the text"),
        "adw-entry-apply" | "object-select" => t!("Apply"),
        "adw-entry-edit" => t!("Edit"),
        "media-playback-start" | "media-playback-pause" => t!("Play or pause"),
        "view-more" | "open-menu" => t!("Menu"),
        name if name.starts_with("audio-volume-") => t!("Volume"),
        _ => return None,
    })
}

pub fn icon_of(button: &gtk::Button) -> Option<glib::GString> {
    button.icon_name().or_else(|| button.child().and_downcast::<gtk::Image>()?.icon_name())
}

/// Tells the toolkit's own icon buttons to say what they do. They come and go inside of dialogs, title bars and
/// entries, so this listens to every widget that appears.
pub fn name_toolkit_buttons() {
    use glib::gobject_ffi::{GSignalInvocationHint, GValue, g_signal_add_emission_hook, g_signal_lookup};
    use glib::translate::IntoGlib;
    unsafe extern "C" fn appeared(_: *mut GSignalInvocationHint, _: u32, values: *const GValue, _: glib::ffi::gpointer) -> glib::ffi::gboolean {
        // SAFETY: the first value of a signal is the widget it is sent from, and lives as long as the call.
        let from = unsafe { &*values.cast::<glib::Value>() };
        if let Ok(widget) = from.get::<gtk::Widget>() {
            name(&widget);
        }
        true.into_glib()
    }
    fn name(widget: &gtk::Widget) {
        // The icons in the top row of a menu, where the words and the key are left out.
        if widget.type_().name() == "GtkModelButton" && widget.property::<bool>("iconic") {
            let says: Option<String> = widget.property("text");
            let key = actions::all().find(|a| Some(a.title()) == says.as_deref()).and_then(|a| a.key_label());
            if let Some(says) = &says {
                widget.set_tooltip_text(Some(&key.map_or(says.clone(), |k| format!("{says} ({k})"))));
                widget.update_property(&[gtk::accessible::Property::Label(says)]);
            }
            return;
        }
        let icon = if let Some(button) = widget.downcast_ref::<gtk::Button>() {
            icon_of(button)
        } else if let Some(image) = widget.downcast_ref::<gtk::Image>() {
            // An entry's icon is no button, but is pressed like one.
            image.icon_name().filter(|_| widget.parent().is_some_and(|p| p.is::<gtk::SearchEntry>() || p.is::<gtk::PasswordEntry>()) && image.icon_name().is_some_and(|i| i.starts_with("edit-clear") || i.starts_with("view-")))
        } else {
            return;
        };
        // A tooltip is not a name to every version of GTK.
        if icon.is_some() && let Some(says) = widget.tooltip_text() {
            let says = in_our_words(widget, &says);
            if !gtk::test_accessible_has_property(widget, gtk::AccessibleProperty::Label) {
                widget.update_property(&[gtk::accessible::Property::Label(&says)]);
                widget.connect_tooltip_text_notify(|w| if let Some(says) = w.tooltip_text() { w.update_property(&[gtk::accessible::Property::Label(&in_our_words(w, &says))]) });
            }
            return;
        }
        let told = std::iter::successors(Some(widget.clone()), |w| w.parent()).take(3).any(|w| w.tooltip_text().is_some());
        if let (Some(says), false) = (icon.as_deref().and_then(meaning), told) {
            widget.set_tooltip_text(Some(says));
            widget.update_property(&[gtk::accessible::Property::Label(says)]);
        }
    }
    /// The toolkit knows fewer languages than we do, and then speaks English.
    fn in_our_words(widget: &gtk::Widget, says: &str) -> String {
        const THEIRS: [&str; 7] = [mark!("Clear Entry"), mark!("Close Tab"), mark!("Show Password"), mark!("Hide Password"), mark!("Apply"), mark!("Search"), mark!("Close")];
        let ours = if THEIRS.contains(&says) { tr(says) } else { says };
        if ours != says {
            widget.set_tooltip_text(Some(ours));
        }
        ours.into()
    }
    // Signals exist once the first widget does.
    let kind = gtk::Label::new(None).type_().parent().expect("a widget");
    // SAFETY: the signal exists on this type, and the function needs no data.
    unsafe {
        let map = g_signal_lookup(c"map".as_ptr(), kind.into_glib());
        g_signal_add_emission_hook(map, 0, Some(appeared), std::ptr::null_mut(), None);
    }
}

/// After a menu of the header the keyboard belongs to the files again, unless the menu led elsewhere.
pub fn back_to_files(popover: &gtk::Popover) {
    popover.connect_closed(|p| {
        let Some(window) = p.root().and_downcast::<crate::window::Window>() else { return };
        glib::idle_add_local_once(move || {
            let focus = gtk::prelude::GtkWindowExt::focus(&window);
            if window.visible_dialog().is_none() && !focus.is_some_and(|f| f.is::<gtk::Text>()) {
                window.focus_files();
            }
        });
    });
}

/// An icon button for a command, with its key in the tooltip.
pub fn action_button(name: &str) -> gtk::Button {
    let action = actions::all().find(|a| a.name == name).expect("a known command");
    let button = icon_button(action.icon, action.title());
    button.set_action_name(Some(&format!("win.{name}")));
    if let Some(key) = action.key_label() {
        button.set_tooltip_text(Some(&format!("{} ({key})", action.title())));
    }
    button
}

/// Key caps: "Ctrl" "Shift" "P".
pub fn keycaps(label: &str) -> gtk::Box {
    let caps = gtk::Box::builder().spacing(3).valign(gtk::Align::Center).build();
    // "Ctrl++" ends in the plus key itself.
    let (rest, plus) = label.strip_suffix("++").map_or((label, false), |r| (r, true));
    for key in rest.split('+').filter(|k| !k.is_empty()).chain(plus.then_some("+")) {
        caps.append(&gtk::Label::builder().label(key).css_classes(["keycap"]).build());
    }
    caps
}

/// The keys held down while something is dropped on `widget`. The event itself doesn't know them on Wayland.
pub fn held_keys(widget: &impl IsA<gtk::Widget>) -> gdk::ModifierType {
    widget.display().default_seat().and_then(|s| s.keyboard()).map_or(gdk::ModifierType::empty(), |k| k.modifier_state())
}

/// Calls `f` when the theme turns dark or light, for as long as `widget` lives.
pub fn on_dark(widget: &impl IsA<gtk::Widget>, f: impl Fn() + 'static) {
    let style = adw::StyleManager::default();
    let watch = std::cell::Cell::new(Some(style.connect_dark_notify(move |_| f())));
    widget.connect_destroy(move |_| if let Some(watch) = watch.take() { style.disconnect(watch) });
}

pub fn animations() -> bool {
    gtk::Settings::default().is_none_or(|s| s.is_gtk_enable_animations())
}

pub fn clear(list: &gtk::ListBox) {
    while let Some(row) = list.first_child() {
        list.remove(&row);
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Meter {
        pub level: Cell<f64>,
        pub width: Cell<i32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Meter {
        const NAME: &'static str = "ObsidraMeter";
        type Type = super::Meter;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("meter");
            class.set_accessible_role(gtk::AccessibleRole::Meter);
        }
    }

    impl ObjectImpl for Meter {}
    impl WidgetImpl for Meter {
        fn measure(&self, way: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let size = if way == gtk::Orientation::Horizontal { self.width.get() } else { 4 };
            (size, size, -1, -1)
        }

        // The sheen spans the whole track and the level uncovers it, so a full disk shows its plum end.
        #[allow(deprecated)] // Named colours have no other reader before GTK 4.16's variables.
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let (w, h) = (widget.width() as f32, widget.height() as f32);
            let named = |name: &str| widget.style_context().lookup_color(name).unwrap_or(widget.color());
            let rtl = widget.direction() == gtk::TextDirection::Rtl;
            let pill = |wide: f32| gsk::RoundedRect::from_rect(graphene::Rect::new(if rtl { w - wide } else { 0.0 }, 0.0, wide, h), h / 2.0);
            let (first, last) = if rtl { (w, 0.0) } else { (0.0, w) };
            let full = graphene::Rect::new(0.0, 0.0, w, h);
            snapshot.push_rounded_clip(&pill(w));
            snapshot.append_color(&named("hairline"), &full);
            snapshot.pop();
            let level = self.level.get().clamp(0.0, 1.0) as f32;
            if level > 0.0 {
                snapshot.push_rounded_clip(&pill((w * level).max(h)));
                let stops = [(0.0, "sheen_a"), (0.45, "sheen_b"), (1.0, "sheen_c")].map(|(at, name)| gsk::ColorStop::new(at, named(name)));
                snapshot.append_linear_gradient(&full, &graphene::Point::new(first, 0.0), &graphene::Point::new(last, 0.0), &stops);
                snapshot.pop();
            }
        }
    }
}

glib::wrapper! {
    /// How full something is, 0 to 1.
    pub struct Meter(ObjectSubclass<imp::Meter>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Meter {
    pub fn new(width: i32) -> Self {
        let meter: Self = glib::Object::new();
        meter.imp().width.set(width);
        meter.set_valign(gtk::Align::Center);
        meter.update_property(&[gtk::accessible::Property::ValueMin(0.0), gtk::accessible::Property::ValueMax(1.0)]);
        meter
    }

    pub fn set(&self, level: f64) {
        self.imp().level.set(level);
        self.update_property(&[gtk::accessible::Property::ValueNow(level)]);
        self.queue_draw();
    }
}

pub type MenuItem = (&'static str, Box<dyn Fn()>);

/// Between two groups of a menu.
pub fn gap() -> MenuItem {
    ("", Box::new(|| {}))
}

/// A menu at a point (or under the widget, when it came from the keyboard).
pub fn popup(on: &impl IsA<gtk::Widget>, at: Option<(f64, f64)>, items: Vec<MenuItem>) {
    let on = on.upcast_ref::<gtk::Widget>();
    let group = gtk::gio::SimpleActionGroup::new();
    let menu = gtk::gio::Menu::new();
    let mut part = gtk::gio::Menu::new();
    menu.append_section(None, &part);
    for (i, (label, run)) in items.into_iter().enumerate() {
        if label.is_empty() {
            part = gtk::gio::Menu::new();
            menu.append_section(None, &part);
            continue;
        }
        let action = gtk::gio::SimpleAction::new(&i.to_string(), None);
        action.connect_activate(move |_, _| run());
        group.add_action(&action);
        part.append(Some(label), Some(&format!("here.{i}")));
    }
    let popover = gtk::PopoverMenu::from_model(Some(&menu));
    popover.insert_action_group("here", Some(&group));
    popover.set_parent(on);
    popover.set_has_arrow(false);
    popover.set_halign(gtk::Align::Start);
    if let Some((x, y)) = at {
        popover.set_pointing_to(Some(&gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    }
    // The chosen action runs after "closed", so the popover has to outlive it.
    popover.connect_closed(|p| {
        let p = p.clone();
        glib::idle_add_local_once(move || p.unparent());
    });
    popover.popup();
}

/// Right click, a long press, the Menu key and Shift+F10.
pub fn on_context(widget: &impl IsA<gtk::Widget>, open: impl Fn(Option<(f64, f64)>) + 'static) {
    let open = std::rc::Rc::new(open);
    let click = gtk::GestureClick::builder().button(3).build();
    let f = open.clone();
    click.connect_pressed(move |g, _, x, y| {
        g.set_state(gtk::EventSequenceState::Claimed);
        f(Some((x, y)));
    });
    widget.add_controller(click);
    let press = gtk::GestureLongPress::builder().touch_only(true).build();
    let f = open.clone();
    press.connect_pressed(move |_, x, y| f(Some((x, y))));
    widget.add_controller(press);
    let keys = gtk::ShortcutController::new();
    keys.add_shortcut(gtk::Shortcut::new(
        gtk::ShortcutTrigger::parse_string("Menu|<Shift>F10"),
        Some(gtk::CallbackAction::new(move |_, _| {
            open(None);
            glib::Propagation::Stop
        })),
    ));
    widget.add_controller(keys);
}

/// One page of a dialog that has several.
pub fn sheet(title: &str, content: &impl IsA<gtk::Widget>) -> adw::NavigationPage {
    let view = adw::ToolbarView::builder().content(&gtk::ScrolledWindow::builder().child(content).hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).build()).build();
    view.add_top_bar(&adw::HeaderBar::new());
    adw::NavigationPage::builder().title(title).child(&view).build()
}

/// The margins of a dialog around its content.
pub fn column(content: &impl IsA<gtk::Widget>) -> adw::Clamp {
    adw::Clamp::builder().maximum_size(480).margin_top(12).margin_bottom(24).margin_start(24).margin_end(24).child(content).build()
}

/// Asks for one line of text; None when cancelled or left empty.
pub async fn ask_text(parent: &impl IsA<gtk::Widget>, title: &str, now: &str, yes: &str) -> Option<String> {
    let entry = gtk::Entry::builder().text(now).activates_default(true).build();
    entry.update_property(&[gtk::accessible::Property::Label(title)]);
    let dialog = adw::AlertDialog::builder().heading(title).extra_child(&entry).default_response("yes").close_response("no").build();
    dialog.add_responses(&[("no", t!("Cancel")), ("yes", yes)]);
    dialog.set_response_appearance("yes", adw::ResponseAppearance::Suggested);
    adw::prelude::AdwDialogExt::set_focus(&dialog, Some(&entry));
    let answer = dialog.choose_future(Some(parent)).await;
    let text = entry.text().trim().to_owned();
    (answer == "yes" && !text.is_empty()).then_some(text)
}

pub async fn confirm(parent: &impl IsA<gtk::Widget>, title: &str, body: &str, yes: &str) -> bool {
    let dialog = adw::AlertDialog::builder().heading(title).body(body).default_response("no").close_response("no").build();
    dialog.add_responses(&[("no", t!("Cancel")), ("yes", yes)]);
    dialog.set_response_appearance("yes", adw::ResponseAppearance::Destructive);
    dialog.choose_future(Some(parent)).await == "yes"
}
