//! What there is to know about a picture: its main colours, how light and colours are spread, camera, printing, layers.

use super::load::{self, Loaded};
use crate::viewer::Frame;
use crate::viewer::kinds::colours;
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gio, glib, gsk, pango};
use obsidra_core::raster::{self, Layer};
use obsidra_core::colour::{self, Rgb};
use obsidra_core::{Entry, format, shot, t};
use std::cell::RefCell;
use std::rc::Weak;
use std::sync::Arc;

/// So many colours are what a person can take in.
const COLOURS: usize = 7;
/// A drawing may have thousands of layers, and nobody reads them here.
const LAYERS: usize = 300;

type Counts = [[u32; 256]; 4];

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Spread {
        pub counts: RefCell<Option<Box<Counts>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Spread {
        const NAME: &'static str = "ObsidraSpread";
        type Type = super::Spread;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for Spread {}
    impl WidgetImpl for Spread {
        #[allow(deprecated)] // Named colours have no other reader before GTK 4.16's variables.
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let (widget, counts) = (self.obj(), self.counts.borrow());
            let Some(counts) = &*counts else { return };
            let (w, h) = (widget.width() as f32, widget.height() as f32);
            // The two ends hold what is cut off, often so much that nothing else could be seen beside it.
            let most = counts.iter().flat_map(|c| &c[1..255]).copied().max().unwrap_or(0).max(1) as f32;
            let grey = counts[0] == counts[1] && counts[1] == counts[2];
            for (i, name) in ["tag_red", "tag_green", "tag_blue", "view_fg_color"].into_iter().enumerate() {
                if grey && i < 3 {
                    continue;
                }
                let shape = gsk::PathBuilder::new();
                shape.move_to(0.0, h);
                for (at, n) in counts[i].iter().enumerate() {
                    shape.line_to(at as f32 / 255.0 * w, h - (*n as f32 / most).min(1.0).sqrt() * (h - 2.0));
                }
                shape.line_to(w, h);
                shape.close();
                let colour = widget.style_context().lookup_color(name).unwrap_or(widget.color());
                let path = shape.to_path();
                if i < 3 || grey {
                    snapshot.append_fill(&path, gsk::FillRule::Winding, &colour.with_alpha(if grey { 0.4 } else { 0.32 }));
                }
                snapshot.append_stroke(&path, &gsk::Stroke::new(if i < 3 { 1.0 } else { 1.2 }), &colour.with_alpha(if i < 3 { 0.85 } else { 0.5 }));
            }
        }
    }
}

glib::wrapper! {
    /// How often each brightness is there.
    pub struct Spread(ObjectSubclass<imp::Spread>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// What a worker finds out.
pub struct Told {
    facts: Vec<(&'static str, String)>,
    layers: Vec<Layer>,
    colours: Vec<(Rgb, f32)>,
    counts: Option<Box<Counts>>,
}

/// Reads the file again, so not for the interface thread.
pub fn read(entry: &Entry, shown: Option<&Loaded>) -> Told {
    let path = entry.path();
    let mut facts = vec![(t!("Name"), entry.display_name().into_owned())];
    if let Some(shown) = shown {
        let (w, h) = (i64::from(shown.size.0), i64::from(shown.size.1));
        let many = if w * h >= 1_000_000 { format!("  ({:.1} MP)", (w * h) as f64 / 1e6) } else { String::new() };
        facts.push((t!("Size"), format!("{w} × {h}{many}")));
    }
    facts.push((t!("On the drive"), format::size(entry.size)));
    let pixels = shown.and_then(|s| load::colours(&path, s));
    facts.extend(raster::facts(&path));
    if pixels.as_ref().is_some_and(|p| p.is_clear()) {
        facts.push((t!("Clear parts"), t!("Yes").into()));
    }
    facts.extend(shot::details(&path));
    let colours = pixels.as_ref().map(|p| colour::main(p, COLOURS)).unwrap_or_default();
    Told { facts, layers: raster::layers(&path), colours, counts: pixels.map(|p| Box::new(colour::counts(&p))) }
}

fn heading(text: &str) -> gtk::Label {
    gtk::Label::builder().label(text).xalign(0.0).hexpand(true).css_classes(["heading"]).build()
}

pub fn show(on: &gtk::Box, frame: &Weak<Frame>, entry: &Arc<Entry>, told: Told) {
    while let Some(old) = on.first_child() {
        on.remove(&old);
    }
    if !told.colours.is_empty() {
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        head.append(&heading(t!("Colours")));
        let stem = std::path::Path::new(&entry.name).file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let palette = colours::of_picture(&stem, &told.colours);
        head.append(&colours::keep(frame, move || Some(palette.clone())));
        on.append(&head);
        let row = gtk::Box::builder().homogeneous(true).css_classes(["swatches"]).build();
        for (colour, share) in &told.colours {
            row.append(&colours::swatch(frame, *colour, &format!("{} %", (share * 100.0).round().max(1.0))));
        }
        on.append(&row);
    }
    if let Some(counts) = told.counts {
        let spread: Spread = glib::Object::builder().property("height-request", 72).property("css-classes", ["spread"].to_value()).build();
        spread.set_tooltip_text(Some(t!("How often each brightness is in the picture, from dark to light")));
        spread.update_property(&[gtk::accessible::Property::Label(t!("Histogram"))]);
        spread.imp().counts.replace(Some(counts));
        on.append(&spread);
    }
    let grid = gtk::Grid::builder().row_spacing(8).column_spacing(14).build();
    for (row, (name, value)) in (0..).zip(&told.facts) {
        grid.attach(&gtk::Label::builder().label(*name).xalign(0.0).yalign(0.0).css_classes(["soft"]).build(), 0, row, 1, 1);
        grid.attach(&gtk::Label::builder().label(value).xalign(0.0).hexpand(true).selectable(true).wrap(true).wrap_mode(pango::WrapMode::WordChar).max_width_chars(20).build(), 1, row, 1, 1);
    }
    on.append(&grid);
    if !told.layers.is_empty() {
        on.append(&heading(t!("Layers")));
        let list = gtk::Box::new(gtk::Orientation::Vertical, 5);
        for layer in told.layers.iter().take(LAYERS) {
            let line = gtk::Box::builder().spacing(8).margin_start(layer.depth.min(8) as i32 * 14).build();
            line.append(&gtk::Image::from_icon_name(if layer.group { "folder-symbolic" } else { "obsidra-layer-symbolic" }));
            line.append(&gtk::Label::builder().label(&layer.name).xalign(0.0).ellipsize(pango::EllipsizeMode::End).build());
            if !layer.shown {
                line.add_css_class("soft");
                line.set_tooltip_text(Some(t!("Hidden")));
            }
            list.append(&line);
        }
        if told.layers.len() > LAYERS {
            list.append(&gtk::Label::builder().label("…").xalign(0.0).css_classes(["soft"]).build());
        }
        on.append(&list);
    }
}

/// On a worker, and back with it.
pub async fn ask(entry: Arc<Entry>, shown: Option<Loaded>) -> Option<Told> {
    gio::spawn_blocking(move || read(&entry, shown.as_ref())).await.ok()
}
