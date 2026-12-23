//! Colours to take along: palettes of other programs as a page, and the pieces with which a picture shows its own.

use super::*;
use crate::settings;
use adw::subclass::prelude::*;
use gtk::{gdk, graphene};
use obsidra_core::colour::{self, Form, Rgb};
use obsidra_core::palette::{self, Palette, Swatch, To};

mod imp {
    use super::*;

    /// A field of one colour.
    #[derive(Default)]
    pub struct Patch {
        pub colour: Cell<[u8; 4]>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Patch {
        const NAME: &'static str = "ObsidraPatch";
        type Type = super::Patch;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Patch {}
    impl WidgetImpl for Patch {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let all = graphene::Rect::new(0.0, 0.0, self.obj().width() as f32, self.obj().height() as f32);
            if self.colour.get()[3] < 255 {
                crate::viewer::picture::squares(snapshot, &all, &all);
            }
            snapshot.append_color(&seen(self.colour.get()), &all);
        }
    }
}

glib::wrapper! {
    pub struct Patch(ObjectSubclass<imp::Patch>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Patch {
    pub fn new(width: i32, height: i32) -> Self {
        glib::Object::builder().property("width-request", width).property("height-request", height).property("overflow", gtk::Overflow::Hidden).property("css-classes", ["patch"].to_value()).build()
    }

    pub fn set(&self, colour: [u8; 4]) {
        self.imp().colour.set(colour);
        self.queue_draw();
    }
}

pub fn seen([r, g, b, a]: [u8; 4]) -> gdk::RGBA {
    let part = |v: u8| f32::from(v) / 255.0;
    gdk::RGBA::new(part(r), part(g), part(b), part(a))
}

/// Copies a colour the way the user wants colours written.
pub fn take(on: &impl IsA<gtk::Widget>, frame: &Weak<Frame>, colour: [u8; 4]) {
    copy(on, frame, &settings::get().colour_form.write(colour));
}

/// A small field that is copied with a click. `note` says more about it to who points at it.
pub fn swatch(frame: &Weak<Frame>, colour: Rgb, note: &str) -> gtk::Button {
    let [r, g, b] = colour;
    let patch = Patch::new(30, 30);
    patch.set([r, g, b, 255]);
    let name = format!("{}  {note}", palette::hex(colour));
    let button = gtk::Button::builder().child(&patch).css_classes(["flat", "swatch"]).tooltip_text(name.trim()).build();
    button.update_property(&[gtk::accessible::Property::Label(&t!("Copy {colour}", colour = palette::hex(colour)))]);
    let frame = frame.clone();
    button.connect_clicked(move |b| take(b, &frame, [r, g, colour[2], 255]));
    button
}

/// In which form colours are copied, for all of the app.
pub fn forms(changed: impl Fn() + 'static) -> gtk::Box {
    let all = gtk::Box::builder().css_classes(["linked"]).build();
    all.set_tooltip_text(Some(t!("How colours are copied")));
    let changed = Rc::new(changed);
    let mut first: Option<gtk::ToggleButton> = None;
    for form in Form::ALL {
        let one = gtk::ToggleButton::builder().label(form.label()).active(settings::get().colour_form == form).focus_on_click(false).css_classes(["flat"]).build();
        one.set_group(first.as_ref());
        first.get_or_insert_with(|| one.clone());
        let changed = changed.clone();
        one.connect_toggled(move |b| if b.is_active() && settings::get().colour_form != form {
            settings::update(|s| s.colour_form = form);
            changed();
        });
        all.append(&one);
    }
    all
}

/// All colours at once: on the clipboard, or as a file for another program.
pub fn keep(frame: &Weak<Frame>, get: impl Fn() -> Option<Palette> + 'static) -> gtk::Button {
    let button = ui::icon_button("document-save-symbolic", t!("Copy or save these colours"));
    let (frame, get) = (frame.clone(), Rc::new(get));
    button.connect_clicked(move |button| {
        let text = |make: fn(&Palette) -> String| -> Box<dyn Fn()> {
            let (frame, get, button) = (frame.clone(), get.clone(), button.clone());
            Box::new(move || if let Some(all) = get() {
                button.clipboard().set_text(&make(&all));
                if let Some(frame) = frame.upgrade() {
                    frame.toast(&tn!("Copied {n} colour", "Copied {n} colours", n = all.colours.len()));
                }
            })
        };
        let file = |to: To| -> Box<dyn Fn()> {
            let (frame, get) = (frame.clone(), get.clone());
            Box::new(move || if let (Some(frame), Some(all)) = (frame.upgrade(), get()) {
                save_inside(&frame, vec![(format!("{}.{}", all.name.replace('/', " "), to.end()), all.write(to).into())]);
            })
        };
        ui::popup(button, None, vec![
            (t!("Copy as a list"), text(Palette::list)),
            (t!("Copy as CSS"), text(Palette::css)),
            ui::gap(),
            (t!("Save for GIMP, Inkscape and Krita…"), file(To::Gpl)),
            (t!("Save for Adobe and Affinity…"), file(To::Ase)),
            (t!("Save as CSS…"), file(To::Css)),
        ]);
    });
    button
}

// ---- a palette as a page

struct View {
    frame: Weak<Frame>,
    stage: gtk::Stack,
    all: RefCell<Rc<Palette>>,
    grid: gtk::GridView,
    rows: gtk::StringList,
    tools: RefCell<Vec<gtk::Widget>>,
}

pub fn make(frame: Weak<Frame>, path: PathBuf) -> Rc<dyn Reader> {
    let rows = gtk::StringList::new(&[]);
    let view = Rc::new_cyclic(|me: &Weak<View>| {
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            let card = column(0);
            card.add_css_class("colour-card");
            card.append(&Patch::new(-1, 76));
            let words = column(1);
            words.add_css_class("colour-words");
            let label = |classes: &[&str]| gtk::Label::builder().xalign(0.0).ellipsize(pango::EllipsizeMode::End).css_classes(classes.to_vec()).build();
            words.append(&label(&["colour-name"]));
            words.append(&label(&["soft", "caption", "monospace"]));
            card.append(&words);
            item.downcast_ref::<gtk::ListItem>().expect("list items").set_child(Some(&card));
        });
        let weak = me.clone();
        factory.connect_bind(move |_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().expect("list items");
            let (Some(view), Some(card)) = (weak.upgrade(), item.child()) else { return };
            let all = view.all.borrow().clone();
            let Some(one) = all.colours.get(item.position() as usize) else { return };
            let [r, g, b] = one.colour;
            let written = settings::get().colour_form.write([r, g, b, 255]);
            if let Some(patch) = card.first_child().and_downcast::<Patch>() {
                patch.set([r, g, b, 255]);
            }
            let words = card.last_child();
            let named = one.name != palette::hex(one.colour);
            if let (Some(name), Some(value)) = (words.as_ref().and_then(|w| w.first_child()).and_downcast::<gtk::Label>(), words.as_ref().and_then(|w| w.last_child()).and_downcast::<gtk::Label>()) {
                name.set_label(if named { &one.name } else { &written });
                value.set_label(if named { &written } else { "" });
                value.set_visible(named || all.colours.iter().take(200).any(|c| c.name != palette::hex(c.colour)));
            }
            let group = if one.group.is_empty() { String::new() } else { format!("\n{}", one.group) };
            card.set_tooltip_text(Some(&format!("{}{group}", one.name)));
            item.set_accessible_label(&t!("Copy {colour}", colour = format!("{} {written}", one.name)));
        });
        View {
            frame,
            stage: stage(),
            all: RefCell::default(),
            grid: gtk::GridView::builder().model(&gtk::NoSelection::new(Some(rows.clone()))).factory(&factory).single_click_activate(true).max_columns(24).min_columns(2).css_classes(["colour-grid"]).build(),
            rows,
            tools: RefCell::default(),
        }
    });
    view.grid.update_property(&[gtk::accessible::Property::Label(t!("Colours"))]);
    view.grid.connect_activate(glib::clone!(#[weak] view, move |grid, at| {
        let one = view.all.borrow().colours.get(at as usize).map(|s| s.colour);
        if let Some([r, g, b]) = one {
            take(grid, &view.frame, [r, g, b, 255]);
        }
    }));
    let forms = forms(glib::clone!(#[weak] view, move || view.fill()));
    let keep = keep(&view.frame, glib::clone!(#[weak] view, #[upgrade_or] None, move || Some((**view.all.borrow()).clone())));
    view.tools.replace(vec![forms.upcast(), keep.upcast()]);
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    read(move || palette::read(&path).map_err(|_| Trouble::Damaged), glib::clone!(#[weak] view, move |found| match found {
        Ok(all) => {
            view.all.replace(Rc::new(all));
            view.fill();
            put(&view.stage, &gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&view.grid).vexpand(true).build());
            if let Some(frame) = view.frame.upgrade() {
                frame.refresh();
            }
        }
        Err(_) => put(&view.stage, &adw::StatusPage::builder().icon_name("color-select-symbolic").title(t!("No colours found")).description(glib::markup_escape_text(&t!("“{name}” holds no palette that can be read here.", name))).build()),
    }));
    view
}

impl View {
    fn fill(&self) {
        let count = self.all.borrow().colours.len();
        self.rows.splice(0, self.rows.n_items(), &vec![""; count]);
    }
}

impl Reader for View {
    fn widget(&self) -> gtk::Widget {
        self.stage.clone().upcast()
    }

    fn tools(&self) -> Vec<gtk::Widget> {
        self.tools.borrow().clone()
    }

    fn facts(&self) -> String {
        let all = self.all.borrow();
        if all.colours.is_empty() { String::new() } else { format!("{}  ·  {}", all.name, tn!("{n} colour", "{n} colours", n = all.colours.len())) }
    }

    fn turn(&self, by: i32) {
        scroll_page(&self.grid, by);
    }
}

/// The colours of a picture, named by their numbers.
pub fn of_picture(name: &str, found: &[(Rgb, f32)]) -> Palette {
    Palette { name: name.into(), colours: found.iter().map(|(c, _)| Swatch { name: palette::hex(*c), colour: *c, group: String::new() }).collect() }
}

/// Black or white, whichever is read more easily on it.
pub fn ink_on(colour: Rgb) -> gdk::RGBA {
    if colour::is_bright(colour) { gdk::RGBA::BLACK } else { gdk::RGBA::WHITE }
}
