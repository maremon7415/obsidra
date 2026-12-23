//! Changing a picture: cutting, drawing on it, light and colours. Nothing is written until it is saved.

mod board;
mod marks;

use super::load::{self, How, Loaded};
use crate::viewer::{Done, Frame, Zoom};
use crate::{chooser, ui};
use adw::prelude::*;
use board::{Board, Mode, News};
use gtk::{gdk, gdk_pixbuf, gio, glib};
use marks::{Kind, Mark};
use obsidra_core::ops::{self, Undo};
use obsidra_core::retouch::{self, Look, Painter, Pixels};
use obsidra_core::lang::tr;
use obsidra_core::{Cancel, mark, t, tc};
use std::cell::{Cell, OnceCell, RefCell};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

/// The longer side of the version that squares take their colours from.
const SMALL: i32 = 1200;

/// Colours of the pens, from the style.
const INKS: [(&str, &str); 8] = [("ink_red", mark!("Red")), ("ink_orange", mark!("Orange")), ("ink_yellow", mark!("Yellow")), ("ink_green", mark!("Green")), ("ink_blue", mark!("Blue")), ("ink_purple", mark!("Purple")), ("ink_black", mark!("Black")), ("ink_white", mark!("White"))];
const WIDTHS: [(f64, &str); 4] = [(2.4, mark!("Thin")), (4.4, mark!("Medium")), (8.0, mark!("Thick")), (14.0, mark!("Very thick"))];

const TOOLS: [(Option<Kind>, &str, &str); 11] = [
    (None, "obsidra-pick-symbolic", mark!("Pick and move what is drawn")),
    (Some(Kind::Arrow), "obsidra-draw-arrow-symbolic", mark!("Arrow")),
    (Some(Kind::Line), "obsidra-draw-line-symbolic", mark!("Line")),
    (Some(Kind::Box), "obsidra-draw-box-symbolic", mark!("Box")),
    (Some(Kind::Ellipse), "obsidra-draw-ellipse-symbolic", mark!("Ellipse")),
    (Some(Kind::Pen), "obsidra-draw-pen-symbolic", mark!("Pen")),
    (Some(Kind::Marker), "obsidra-draw-marker-symbolic", mark!("Marker")),
    (Some(Kind::Text), "obsidra-draw-text-symbolic", mark!("Text")),
    (Some(Kind::Number), "obsidra-draw-number-symbolic", mark!("Numbers, one after the other")),
    (Some(Kind::Pixels), "obsidra-draw-pixels-symbolic", mark!("Hide a part behind squares")),
    (Some(Kind::Cover), "obsidra-draw-cover-symbolic", mark!("Hide a part behind a solid box")),
];

/// The shapes a cut can have, as width to height.
const SHAPES: [(&str, Option<f64>); 6] = [(mark!("Any shape"), None), (mark!("As it was"), Some(0.0)), (mark!("Square"), Some(1.0)), ("4 : 3", Some(4.0 / 3.0)), ("16 : 9", Some(16.0 / 9.0)), ("3 : 2", Some(1.5))];

pub struct Editor {
    pub widget: gtk::Box,
    me: OnceCell<Weak<Editor>>,
    frame: Weak<Frame>,
    pub board: Board,
    /// Called when the picture is to be shown again as it is on the drive.
    left: Box<dyn Fn()>,
    path: PathBuf,
    shown: RefCell<Loaded>,
    /// Whether the file itself can be written, and is only one picture.
    replaces: Cell<bool>,
    undo: gtk::Button,
    redo: gtk::Button,
    save: gtk::Button,
    modes: [gtk::ToggleButton; 3],
    panels: gtk::Stack,
    cut_size: gtk::Label,
    shape: gtk::DropDown,
    upright: gtk::ToggleButton,
    angle: gtk::Scale,
    tones: [gtk::Scale; 3],
    before: gtk::ToggleButton,
    inks: Vec<(gtk::ToggleButton, [f64; 3])>,
    other_ink: gtk::Button,
    widths: Vec<gtk::ToggleButton>,
    delete: gtk::Button,
    tool: Cell<Option<Kind>>,
    /// For the marker, for what covers, and for all others.
    colours: Cell<[[f64; 3]; 3]>,
    width: Cell<usize>,
    /// The buttons are being set to what is there, not pressed.
    quiet: Cell<bool>,
    words: gtk::TextView,
    words_look: gtk::CssProvider,
    /// The place of the words that are typed, and which mark they belong to when it is an old one.
    typing: Cell<Option<(marks::Point, Option<usize>)>>,
    busy: Cell<bool>,
    view: Cell<u64>,
    cancel: Cancel,
}

pub(in crate::viewer) fn toggle(icon: &str, name: &str) -> gtk::ToggleButton {
    let button = gtk::ToggleButton::builder().icon_name(icon).tooltip_text(name).css_classes(["flat"]).valign(gtk::Align::Center).focus_on_click(false).build();
    button.update_property(&[gtk::accessible::Property::Label(name)]);
    button
}

/// A round spot as the face of a button.
pub(in crate::viewer) fn spot(size: f64, colour: Option<[f64; 3]>) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder().content_width(18).content_height(18).halign(gtk::Align::Center).valign(gtk::Align::Center).build();
    area.set_draw_func(move |area, cr, w, h| {
        let ink = area.color();
        let ink = [ink.red(), ink.green(), ink.blue()].map(f64::from);
        let [r, g, b] = colour.unwrap_or(ink);
        cr.arc(f64::from(w) / 2.0, f64::from(h) / 2.0, size / 2.0, 0.0, std::f64::consts::TAU);
        cr.set_source_rgb(r, g, b);
        let _ = cr.fill_preserve();
        // White on white and black on black still have an edge.
        cr.set_source_rgba(ink[0], ink[1], ink[2], if colour.is_some() { 0.28 } else { 0.0 });
        cr.set_line_width(1.0);
        let _ = cr.stroke();
    });
    area
}

pub(in crate::viewer) fn row(spacing: i32) -> gtk::Box {
    gtk::Box::builder().spacing(spacing).halign(gtk::Align::Center).valign(gtk::Align::Center).build()
}

fn slider(name: &str, reach: f64, step: f64, wide: i32) -> gtk::Scale {
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, -reach, reach, step);
    scale.set_width_request(wide);
    // The middle is where nothing changes, so nothing is filled from the left.
    scale.set_has_origin(false);
    scale.add_mark(0.0, gtk::PositionType::Bottom, None);
    scale.set_increments(step, step * 10.0);
    scale.set_valign(gtk::Align::Center);
    scale.update_property(&[gtk::accessible::Property::Label(name)]);
    scale
}

/// The number next to a slider, always as wide.
fn reading(scale: &gtk::Scale, say: fn(f64) -> String) -> gtk::Label {
    let label = gtk::Label::builder().label(say(scale.value())).width_chars(5).xalign(1.0).css_classes(["soft", "numeric", "caption"]).build();
    scale.connect_value_changed(glib::clone!(#[weak] label, move |s| label.set_label(&say(s.value()))));
    label
}

/// A small version of the texture in memory, to take colours from.
fn small(texture: &gdk::Texture) -> Option<Pixels> {
    let (w, h) = (texture.width(), texture.height());
    let mut bytes = vec![0; w as usize * h as usize * 4];
    let mut loader = gdk::TextureDownloader::new(texture);
    loader.set_format(gdk::MemoryFormat::R8g8b8a8);
    let (got, stride) = loader.download_bytes();
    bytes.clear();
    bytes.extend_from_slice(&got);
    let by = f64::from(w.max(h)) / f64::from(SMALL);
    if by <= 1.0 {
        return Pixels::new(bytes, (w as usize, h as usize), stride, 4, 1);
    }
    let p = gdk_pixbuf::Pixbuf::from_mut_slice(bytes, gdk_pixbuf::Colorspace::Rgb, true, 8, w, h, stride as i32);
    let p = p.scale_simple((f64::from(w) / by).round().max(1.0) as i32, (f64::from(h) / by).round().max(1.0) as i32, gdk_pixbuf::InterpType::Bilinear)?;
    Pixels::new(p.read_pixel_bytes().to_vec(), (p.width() as usize, p.height() as usize), p.rowstride() as usize, 4, 1)
}

impl Editor {
    pub fn new(frame: &Rc<Frame>, path: PathBuf, shown: &Loaded, left: impl Fn() + 'static) -> Rc<Self> {
        let mode = |icon: &str, label: &str, tip: &str| {
            let face = gtk::Box::builder().spacing(6).build();
            face.append(&gtk::Image::from_icon_name(icon));
            face.append(&gtk::Label::new(Some(label)));
            let button = gtk::ToggleButton::builder().child(&face).tooltip_text(tip).focus_on_click(false).build();
            button.update_property(&[gtk::accessible::Property::Label(tip)]);
            button
        };
        let names: Vec<&str> = SHAPES.iter().map(|s| tr(s.0)).collect();
        let widget = gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["picture-edit"]).build();
        // Named colours are known without a window.
        let colour = |name: &str| {
            #[allow(deprecated)] // They have no other reader before GTK 4.16's variables.
            let c = widget.style_context().lookup_color(name).unwrap_or(gdk::RGBA::RED);
            [c.red(), c.green(), c.blue()].map(f64::from)
        };
        let round = |face: &gtk::DrawingArea, name: &str| {
            let button = gtk::ToggleButton::builder().child(face).tooltip_text(name).css_classes(["flat", "spot"]).valign(gtk::Align::Center).focus_on_click(false).build();
            button.update_property(&[gtk::accessible::Property::Label(name)]);
            button
        };
        let inks = INKS.iter().map(|(ink, name)| (round(&spot(16.0, Some(colour(ink))), tr(name)), colour(ink))).collect();
        let widths = WIDTHS.iter().zip([4.0, 7.0, 11.0, 16.0]).map(|((_, name), size)| round(&spot(size, None), tr(name))).collect();
        let colours = Cell::new([colour("ink_yellow"), colour("ink_black"), colour("ink_red")]);
        let editor = Rc::new(Editor {
            widget,
            me: OnceCell::new(),
            frame: Rc::downgrade(frame),
            board: Board::new(),
            left: Box::new(left),
            path,
            shown: RefCell::new(shown.clone()),
            replaces: Cell::new(true),
            undo: ui::icon_button("edit-undo-symbolic", t!("Undo (Ctrl+Z)")),
            redo: ui::icon_button("edit-redo-symbolic", t!("Redo (Ctrl+Shift+Z)")),
            save: gtk::Button::builder().label(t!("Save")).tooltip_text(t!("Save (Ctrl+S)")).css_classes(["suggested-action"]).focus_on_click(false).build(),
            modes: [mode("obsidra-crop-symbolic", t!("Crop"), t!("Crop, turn and straighten")), mode("obsidra-draw-symbolic", t!("Draw"), t!("Draw, write and hide")), mode("display-brightness-symbolic", tc!("a picture", "Light"), t!("Light and colours"))],
            panels: gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).transition_duration(120).vhomogeneous(false).interpolate_size(true).build(),
            cut_size: gtk::Label::builder().css_classes(["numeric", "edit-size"]).width_chars(12).build(),
            shape: gtk::DropDown::builder().model(&gtk::StringList::new(&names)).tooltip_text(t!("Shape of the cut")).valign(gtk::Align::Center).build(),
            upright: toggle("orientation-portrait-symbolic", t!("Upright shape")),
            angle: slider(t!("Straighten"), 45.0, 0.1, 190),
            tones: [slider(tc!("a picture", "Light"), 100.0, 1.0, 150), slider(t!("Contrast"), 100.0, 1.0, 150), slider(t!("Colour"), 100.0, 1.0, 150)],
            before: gtk::ToggleButton::builder().label(t!("Before")).tooltip_text(t!("Show the picture as it was")).valign(gtk::Align::Center).focus_on_click(false).build(),
            inks,
            other_ink: ui::icon_button("color-select-symbolic", t!("Another colour")),
            widths,
            delete: ui::icon_button("edit-delete-symbolic", t!("Delete what is picked (Delete)")),
            tool: Cell::new(Some(Kind::Arrow)),
            colours,
            width: Cell::new(1),
            quiet: Cell::default(),
            words: gtk::TextView::builder().css_classes(["typing"]).accepts_tab(false).build(),
            words_look: gtk::CssProvider::new(),
            typing: Cell::default(),
            busy: Cell::default(),
            view: Cell::default(),
            cancel: Cancel::default(),
        });
        let _ = editor.me.set(Rc::downgrade(&editor));
        editor.build();
        editor.connect();
        editor.load(shown);
        editor.ask_format();
        editor
    }

    fn build(&self) {
        let bar = gtk::CenterBox::builder().css_classes(["edit-bar"]).build();
        let start = gtk::Box::builder().spacing(2).build();
        let cancel = gtk::Button::builder().label(t!("Cancel")).tooltip_text(t!("Leave the picture as it is (Esc)")).action_name("edit.leave").focus_on_click(false).build();
        for widget in [cancel.upcast_ref::<gtk::Widget>(), self.undo.upcast_ref(), self.redo.upcast_ref()] {
            start.append(widget);
        }
        self.undo.set_action_name(Some("edit.undo"));
        self.redo.set_action_name(Some("edit.redo"));
        self.undo.set_margin_start(6);
        let modes = gtk::Box::builder().css_classes(["linked", "edit-modes"]).valign(gtk::Align::Center).build();
        self.modes.iter().for_each(|m| modes.append(m));
        let end = gtk::Box::builder().spacing(4).build();
        let copy = ui::icon_button("edit-copy-symbolic", t!("Copy the picture as it is now (Ctrl+C)"));
        copy.set_action_name(Some("edit.copy"));
        let as_copy = ui::icon_button("document-save-as-symbolic", t!("Save a copy… (Ctrl+Shift+S)"));
        as_copy.set_action_name(Some("view.save-as"));
        self.save.set_action_name(Some("edit.save"));
        end.append(&copy);
        end.append(&as_copy);
        end.append(&self.save);
        bar.set_start_widget(Some(&start));
        bar.set_center_widget(Some(&modes));
        bar.set_end_widget(Some(&end));

        let button = |icon: &str, name: &str, action: &str| {
            let button = ui::icon_button(icon, name);
            button.set_action_name(Some(action));
            button
        };
        let line = |parts: &[&gtk::Widget]| { let line = row(4); parts.iter().for_each(|p| line.append(*p)); line };
        let word = |text: &str| gtk::Label::builder().label(text).css_classes(["soft"]).margin_end(4).build();
        let panel = |parts: &[&gtk::Box]| {
            let panel = row(20);
            panel.add_css_class("edit-panel");
            parts.iter().for_each(|p| panel.append(*p));
            panel
        };
        let gap = || gtk::Separator::builder().orientation(gtk::Orientation::Vertical).margin_start(6).margin_end(6).margin_top(6).margin_bottom(6).build();

        let turns = line(&[
            self.shape.upcast_ref(), self.upright.upcast_ref(), gap().upcast_ref(),
            button("object-rotate-left-symbolic", t!("Turn left (Shift+R)"), "edit.left").upcast_ref(),
            button("object-rotate-right-symbolic", t!("Turn right (R)"), "edit.right").upcast_ref(),
            button("object-flip-horizontal-symbolic", t!("Mirror"), "edit.mirror").upcast_ref(),
        ]);
        let angle = line(&[
            word(t!("Straighten")).upcast_ref(), self.angle.upcast_ref(), reading(&self.angle, |v| format!("{v:.1}°")).upcast_ref(), gap().upcast_ref(),
            self.cut_size.upcast_ref(),
            gtk::Button::builder().label(t!("Apply")).tooltip_text(t!("Show the picture cut like this (Enter)")).action_name("edit.apply").focus_on_click(false).build().upcast_ref(),
        ]);
        let crop = panel(&[&turns, &angle]);

        let tools = row(0);
        let mut leader: Option<gtk::ToggleButton> = None;
        for (tool, icon, name) in TOOLS {
            let button = toggle(icon, tr(name));
            button.set_group(leader.as_ref());
            button.set_active(tool == self.tool.get());
            let me = self.me.get().cloned().unwrap_or_default();
            button.connect_toggled(move |b| if let Some(me) = me.upgrade().filter(|_| b.is_active()) { me.pick_tool(tool) });
            tools.append(&button);
            leader.get_or_insert(button);
        }
        let inks = row(0);
        self.inks.iter().for_each(|(b, _)| inks.append(b));
        inks.append(&self.other_ink);
        inks.append(&gap());
        self.widths.iter().for_each(|b| inks.append(b));
        inks.append(&gap());
        inks.append(&self.delete);
        self.delete.set_action_name(Some("edit.delete"));
        let draw = panel(&[&tools, &inks]);

        let hundred = |v: f64| format!("{v:+.0}").replace("+0", "0").replace("-0", "0");
        // Their names are above them, so that three fit next to each other in any window.
        let tones = row(18);
        for (name, scale) in [tc!("a picture", "Light"), t!("Contrast"), t!("Colour")].iter().zip(&self.tones) {
            let head = gtk::Box::builder().margin_start(6).margin_end(6).build();
            head.append(&gtk::Label::builder().label(*name).css_classes(["soft"]).hexpand(true).xalign(0.0).build());
            head.append(&reading(scale, hundred));
            let tone = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
            tone.append(&head);
            tone.append(scale);
            tones.append(&tone);
        }
        let last = line(&[self.before.upcast_ref(), button("obsidra-restore-symbolic", t!("Set all three back"), "edit.plain").upcast_ref()]);
        let light = panel(&[&tones, &last]);

        self.panels.add_named(&crop, Some("crop"));
        self.panels.add_named(&draw, Some("draw"));
        self.panels.add_named(&light, Some("light"));
        self.panels.add_named(&gtk::Label::builder().label(t!("Crop it, draw on it or change its light. Save when you like what you see.")).wrap(true).justify(gtk::Justification::Center).css_classes(["soft", "edit-panel"]).build(), Some("view"));

        let paper = gtk::Overlay::builder().child(&self.board).vexpand(true).build();
        paper.add_overlay(&self.words);
        self.words.set_visible(false);
        let me = self.me.get().cloned().unwrap_or_default();
        paper.connect_get_child_position(move |_, child| {
            let me = me.upgrade()?;
            let (at, _) = me.typing.get()?;
            let (x, y) = me.board.over(at);
            let (_, w, ..) = child.measure(gtk::Orientation::Horizontal, -1);
            let (_, h, ..) = child.measure(gtk::Orientation::Vertical, w);
            Some(gdk::Rectangle::new(x.round() as i32 - 4, y.round() as i32 - 4, w.max(24), h.max(12)))
        });
        self.widget.append(&bar);
        self.widget.append(&paper);

        // Narrow windows get two lines. Only the last one that fits counts, so it says everything again.
        let hold = adw::BreakpointBin::builder().width_request(340).height_request(40).child(&self.panels).build();
        for (at, all) in [("max-width: 860px", vec![&crop, &draw]), ("max-width: 720px", vec![&crop, &draw, &light])] {
            let narrow = adw::Breakpoint::new(adw::BreakpointCondition::parse(at).expect("a valid condition"));
            for panel in all {
                narrow.add_setter(panel, "orientation", Some(&gtk::Orientation::Vertical.to_value()));
                narrow.add_setter(panel, "spacing", Some(&6i32.to_value()));
            }
            if at.contains("720") {
                self.tones.iter().for_each(|t| narrow.add_setter(t, "width-request", Some(&96i32.to_value())));
            }
            hold.add_breakpoint(narrow);
        }
        self.widget.append(&hold);
    }

    fn connect(self: &Rc<Self>) {
        let actions = gio::SimpleActionGroup::new();
        let keys = gtk::ShortcutController::new();
        keys.set_scope(gtk::ShortcutScope::Global);
        let add = |name: &str, key: &str, run: fn(&Rc<Self>)| {
            let action = gio::SimpleAction::new(name, None);
            action.connect_activate(glib::clone!(#[weak(rename_to = me)] self, move |_, _| if !me.busy.get() { run(&me) }));
            actions.add_action(&action);
            if !key.is_empty() {
                keys.add_shortcut(gtk::Shortcut::new(gtk::ShortcutTrigger::parse_string(key), Some(gtk::NamedAction::new(&format!("edit.{name}")))));
            }
        };
        add("undo", "<Ctrl>z", |e| if e.typing.get().is_some() { e.stop_typing(false) } else { e.board.step(true) });
        add("redo", "<Ctrl><Shift>z|<Ctrl>y", |e| e.board.step(false));
        // Its key is the one of the window, which would take it first.
        add("save", "", |e| e.save(Box::new(|_| {})));
        add("copy", "", Self::copy);
        add("leave", "", Self::leave);
        add("left", "", |e| e.turn(false));
        add("right", "", |e| e.turn(true));
        add("mirror", "", |e| e.board.change("", |s| s.look.mirror()));
        add("apply", "", |e| e.set_mode(Mode::View));
        add("delete", "", |e| e.board.delete());
        add("plain", "", |e| e.board.change("", |s| (s.look.light, s.look.contrast, s.look.colour) = (0.0, 0.0, 0.0)));
        self.widget.insert_action_group("edit", Some(&actions));
        self.widget.add_controller(keys);

        for (button, mode) in self.modes.iter().zip([Mode::Crop, Mode::Draw, Mode::Light]) {
            button.connect_toggled(glib::clone!(#[weak(rename_to = me)] self, move |b| if !me.quiet.get() { me.set_mode(if b.is_active() { mode } else { Mode::View }) }));
        }
        let shape = Rc::new(glib::clone!(#[weak(rename_to = me)] self, move || if !me.quiet.get() { me.set_shape() }));
        self.shape.connect_selected_notify(glib::clone!(#[strong] shape, move |_| shape()));
        self.upright.connect_toggled(move |_| shape());
        self.angle.connect_value_changed(glib::clone!(#[weak(rename_to = me)] self, move |s| if !me.quiet.get() {
            let angle = (s.value() * 10.0).round() / 10.0;
            me.board.change("angle", |s| s.look.angle = angle);
        }));
        type Set = fn(&mut Look, f64);
        let tones: [(&'static str, Set); 3] = [("light", |l, v| l.light = v), ("contrast", |l, v| l.contrast = v), ("colour", |l, v| l.colour = v)];
        for (scale, (name, set)) in self.tones.iter().zip(tones) {
            scale.connect_value_changed(glib::clone!(#[weak(rename_to = me)] self, move |s| if !me.quiet.get() {
                let value = s.value().round() / 100.0;
                me.before.set_active(false);
                me.board.change(name, |s| set(&mut s.look, value));
            }));
        }
        self.before.connect_toggled(glib::clone!(#[weak(rename_to = me)] self, move |b| me.board.show_old(b.is_active())));
        for (button, colour) in &self.inks {
            let colour = *colour;
            button.connect_clicked(glib::clone!(#[weak(rename_to = me)] self, move |_| me.set_colour(colour)));
        }
        self.other_ink.connect_clicked(glib::clone!(#[weak(rename_to = me)] self, move |_| {
            let Some(frame) = me.frame.upgrade() else { return };
            let [r, g, b] = me.colour().map(|v| v as f32);
            let dialog = gtk::ColorDialog::builder().title(t!("Colour")).with_alpha(false).build();
            glib::spawn_future_local(async move {
                if let Ok(c) = dialog.choose_rgba_future(Some(&frame.window), Some(&gdk::RGBA::new(r, g, b, 1.0))).await {
                    me.set_colour([c.red(), c.green(), c.blue()].map(f64::from));
                }
            });
        }));
        for (at, button) in self.widths.iter().enumerate() {
            button.connect_clicked(glib::clone!(#[weak(rename_to = me)] self, move |_| {
                me.width.set(at);
                me.set_ink();
                me.board.dress(None, Some(WIDTHS[at].0));
                me.tell_state();
            }));
        }
        self.board.on_news(glib::clone!(#[weak(rename_to = me)] self, move |news| match news {
            News::View => me.viewed(),
            News::State => me.tell_state(),
            News::Type(at) => me.type_at(at, None),
            News::Retype(i) => me.type_at((0.0, 0.0), Some(i)),
        }));

        let press = gtk::EventControllerKey::new();
        press.connect_key_pressed(glib::clone!(#[weak(rename_to = me)] self, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, mods| {
            let plain = !mods.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK);
            let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
            match key {
                gdk::Key::Escape if me.board.picked().is_some() => me.board.pick(None),
                gdk::Key::Escape => me.leave(),
                gdk::Key::Return | gdk::Key::KP_Enter if plain && me.board.mode() == Mode::Crop => me.set_mode(Mode::View),
                gdk::Key::r | gdk::Key::R if plain => me.turn(!shift),
                gdk::Key::c if mods.contains(gdk::ModifierType::CONTROL_MASK) => me.copy(),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        }));
        self.widget.add_controller(press);

        // Typing on the picture: a press beside it or Escape ends it, and the words stay.
        let press = gtk::EventControllerKey::new();
        press.set_propagation_phase(gtk::PropagationPhase::Capture);
        press.connect_key_pressed(glib::clone!(#[weak(rename_to = me)] self, #[upgrade_or] glib::Propagation::Proceed, move |_, key, _, mods| {
            if key == gdk::Key::Escape || (matches!(key, gdk::Key::Return | gdk::Key::KP_Enter) && mods.contains(gdk::ModifierType::CONTROL_MASK)) {
                me.stop_typing(true);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }));
        self.words.add_controller(press);
        let beside = gtk::GestureClick::new();
        beside.set_propagation_phase(gtk::PropagationPhase::Capture);
        beside.connect_pressed(glib::clone!(#[weak(rename_to = me)] self, move |g, _, _, _| if me.typing.get().is_some() {
            me.stop_typing(true);
            // This press was only meant to end it.
            g.set_state(gtk::EventSequenceState::Claimed);
        }));
        self.board.add_controller(beside);
        gtk::style_context_add_provider_for_display(&self.widget.display(), &self.words_look, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
    }

    /// Shows this version of the file below what was changed.
    pub fn load(self: &Rc<Self>, shown: &Loaded) {
        let mut size = shown.size;
        if shown.how == How::Drawn {
            let by = f64::from(load::DRAWN) / f64::from(size.0.max(size.1));
            size = ((f64::from(size.0) * by).round() as i32, (f64::from(size.1) * by).round() as i32);
        }
        self.shown.replace(shown.clone());
        self.board.show(shown.base.clone(), size, shown.alpha);
        self.set_ink();
        let base = shown.base.clone();
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = me)] self, async move {
            if let Ok(Some(small)) = gio::spawn_blocking(move || small(&base)).await {
                me.board.set_small(small);
            }
        }));
    }

    /// Begins with the cut, as most changes do.
    pub fn begin(self: &Rc<Self>) {
        self.set_mode(Mode::Crop);
        self.board.grab_focus();
    }

    /// Says at once when the file itself can't be written, not only after the work is done.
    fn ask_format(self: &Rc<Self>) {
        let path = self.path.clone();
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = me)] self, async move {
            let replaces = gio::spawn_blocking(move || retouch::may_replace(&path)).await.unwrap_or(false);
            me.replaces.set(replaces);
            if let Some(frame) = me.frame.upgrade().filter(|_| !replaces) {
                me.save.set_label(t!("Save a copy…"));
                frame.notice("copy", t!("This kind of picture can’t be written again. What you change is saved as a new picture, in PNG or JPEG."), vec![]);
            }
        }));
    }

    // ---- what the buttons do

    fn set_mode(&self, mode: Mode) {
        self.stop_typing(true);
        self.before.set_active(false);
        self.panels.set_visible_child_name(match mode {
            Mode::View => "view",
            Mode::Crop => "crop",
            Mode::Draw => "draw",
            Mode::Light => "light",
        });
        self.board.set_mode(mode);
        self.board.set_tool(self.tool.get());
        self.board.grab_focus();
    }

    fn turn(&self, clockwise: bool) {
        self.stop_typing(true);
        self.board.change("", |s| s.look.turn(clockwise));
        // A fixed shape turns with it.
        if SHAPES[self.shape.selected() as usize % SHAPES.len()].1.is_some_and(|r| r != 0.0 && r != 1.0) {
            self.quiet.set(true);
            self.upright.set_active(!self.upright.is_active());
            self.quiet.set(false);
            self.set_shape();
        } else {
            self.board.hold_ratio(self.ratio());
        }
    }

    fn ratio(&self) -> Option<f64> {
        let ratio = SHAPES.get(self.shape.selected() as usize)?.1?;
        let (w, h) = self.board.look().whole(self.board.size());
        Some(if ratio == 0.0 { w / h } else if self.upright.is_active() { 1.0 / ratio } else { ratio })
    }

    fn set_shape(&self) {
        let ratio = SHAPES.get(self.shape.selected() as usize).and_then(|s| s.1);
        self.upright.set_sensitive(ratio.is_some_and(|r| r != 0.0 && r != 1.0));
        self.board.set_ratio(self.ratio());
        self.board.grab_focus();
    }

    fn pick_tool(&self, tool: Option<Kind>) {
        self.stop_typing(true);
        self.tool.set(tool);
        self.board.set_tool(tool);
        self.set_ink();
        self.tell_state();
        self.board.grab_focus();
    }

    /// Whose colour the buttons are about.
    fn slot(&self) -> usize {
        match self.board.picked().map_or(self.tool.get(), |m| Some(m.kind)) {
            Some(Kind::Marker) => 0,
            Some(Kind::Cover) => 1,
            _ => 2,
        }
    }

    fn colour(&self) -> [f64; 3] {
        self.colours.get()[self.slot()]
    }

    fn set_colour(&self, colour: [f64; 3]) {
        let mut all = self.colours.get();
        all[self.slot()] = colour;
        self.colours.set(all);
        self.set_ink();
        self.board.dress(Some(colour), None);
        self.style_words();
        self.tell_state();
    }

    fn set_ink(&self) {
        self.board.set_ink(self.colour(), WIDTHS[self.width.get()].0);
    }

    /// Sets every button to what is there.
    fn tell_state(&self) {
        self.quiet.set(true);
        let (undo, redo) = self.board.can_undo();
        self.undo.set_sensitive(undo);
        self.redo.set_sensitive(redo);
        let mode = self.board.mode();
        for (button, its) in self.modes.iter().zip([Mode::Crop, Mode::Draw, Mode::Light]) {
            button.set_active(mode == its);
        }
        let (look, area) = (self.board.look(), self.board.area());
        self.angle.set_value(look.angle);
        for (scale, value) in self.tones.iter().zip([look.light, look.contrast, look.colour]) {
            scale.set_value(value * 100.0);
        }
        self.cut_size.set_label(&format!("{} × {}", area.w, area.h));
        let picked = self.board.picked();
        self.delete.set_sensitive(picked.is_some());
        let colour = picked.as_ref().map_or(self.colour(), |m| m.colour);
        let near = |a: [f64; 3], b: [f64; 3]| a.iter().zip(&b).all(|(a, b)| (a - b).abs() < 0.004);
        for (button, its) in &self.inks {
            button.set_active(near(colour, *its));
        }
        let hides = picked.as_ref().map_or(self.tool.get(), |m| Some(m.kind));
        self.inks.iter().for_each(|(b, _)| b.set_sensitive(hides != Some(Kind::Pixels)));
        self.other_ink.set_sensitive(hides != Some(Kind::Pixels));
        let unit = self.board.unit();
        for (i, button) in self.widths.iter().enumerate() {
            button.set_sensitive(!matches!(hides, Some(Kind::Pixels | Kind::Cover)));
            button.set_active(picked.as_ref().map_or(self.width.get() == i, |m| (m.width / unit - WIDTHS[i].0).abs() < 0.3));
        }
        self.quiet.set(false);
        if let Some(frame) = self.frame.upgrade() {
            frame.refresh();
        }
    }

    // ---- words

    fn type_at(&self, at: marks::Point, old: Option<usize>) {
        self.stop_typing(true);
        let mark = old.and_then(|i| self.board.state().marks.get(i).cloned());
        let at = match &mark {
            Some(m) => self.board.under(self.board.mark_place(m).0),
            // The first line stands where the pointer was, not below it.
            None => (at.0, at.1 - WIDTHS[self.width.get()].0 * self.board.unit() * 5.5 * 0.7),
        };
        self.typing.set(Some((at, old)));
        self.words.buffer().set_text(mark.as_ref().map_or("", |m| &m.text));
        self.board.set_typed(old);
        self.words.set_visible(true);
        self.style_words();
        self.words.grab_focus();
    }

    /// The words that are typed look like the ones that will be there.
    fn style_words(&self) {
        let Some((_, old)) = self.typing.get() else { return };
        let mark = old.and_then(|i| self.board.state().marks.get(i).cloned());
        let size = mark.as_ref().map_or(WIDTHS[self.width.get()].0 * self.board.unit() * 5.5, |m| m.font()) * self.board.sharpness() / f64::from(self.board.scale_factor());
        let [r, g, b] = mark.map_or(self.colour(), |m| m.colour).map(|v| (v * 255.0).round());
        self.words_look.load_from_string(&format!(".typing, .typing > text {{ font-family: Sans; font-weight: 600; font-size: {size:.2}px; color: rgb({r}, {g}, {b}); caret-color: rgb({r}, {g}, {b}); }}"));
        self.words.queue_resize();
    }

    fn stop_typing(&self, keep: bool) {
        let Some((at, old)) = self.typing.take() else { return };
        let buffer = self.words.buffer();
        let words = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false).to_string();
        self.words.set_visible(false);
        if keep { self.board.set_words(old, at, &words) } else { self.board.set_typed(None) }
        self.board.grab_focus();
    }

    // ---- the sharp part

    fn viewed(self: &Rc<Self>) {
        self.style_words();
        let area = self.board.area();
        self.cut_size.set_label(&format!("{} × {}", area.w, area.h));
        if let Some(frame) = self.frame.upgrade() {
            frame.refresh();
        }
        let view = self.view.get() + 1;
        self.view.set(view);
        glib::timeout_add_local_once(std::time::Duration::from_millis(120), glib::clone!(#[weak(rename_to = me)] self, move || if me.view.get() == view { me.sharpen(view) }));
    }

    /// Reads what is on the screen as sharp as the screen can show it.
    fn sharpen(self: &Rc<Self>, view: u64) {
        let Some(base) = self.board.base() else { return };
        let (seen, needed, size, shown) = (self.board.seen(), self.board.sharpness().min(1.0), self.board.size(), self.shown.borrow().clone());
        let enough = |has: f64| has * 1.05 >= needed;
        // A drawing is shown larger here than it says it is, so its parts would be counted otherwise.
        if matches!(shown.how, How::Small | How::Drawn) || seen.w <= 0.0 || seen.h <= 0.0 || enough(f64::from(base.width()) / size.0) {
            return;
        }
        let holds = |p: load::Part| p.x <= seen.x + 0.5 && p.y <= seen.y + 0.5 && p.x + p.w >= seen.x + seen.w - 0.5 && p.y + p.h >= seen.y + seen.h - 0.5;
        if self.board.sharp().is_some_and(|(p, has)| holds(p) && enough(has)) {
            return;
        }
        let (path, cancel) = (self.path.clone(), self.cancel.clone());
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = me)] self, async move {
            let part = gio::spawn_blocking(move || load::part(&path, &shown, seen, needed, &cancel)).await;
            if let Ok(Some((part, texture))) = part {
                me.board.set_sharp(part, texture);
            }
            if me.view.get() != view {
                me.viewed();
            }
        }));
    }

    // ---- for the window

    pub fn unsaved(&self) -> bool {
        self.board.is_changed() || self.typing.get().is_some()
    }

    pub fn facts(&self) -> String {
        if self.busy.get() {
            return "Saving…".into();
        }
        let area = self.board.area();
        format!("{} × {}  ·  {} %", area.w, area.h, (self.board.sharpness() * 100.0).round())
    }

    pub fn zoom(&self, how: Zoom) {
        match how {
            Zoom::In => self.board.zoom_by(1.3),
            Zoom::Out => self.board.zoom_by(1.0 / 1.3),
            Zoom::Reset => self.board.fit(),
        }
    }

    fn leave(self: &Rc<Self>) {
        let Some(frame) = self.frame.upgrade() else { return };
        if !self.unsaved() {
            return (self.left)();
        }
        frame.ask_to_leave(glib::clone!(#[weak(rename_to = me)] self, move |_| (me.left)()));
    }

    /// Lets go of everything that is outside of its own widgets.
    pub fn stop(&self) {
        self.cancel.cancel();
        self.view.set(self.view.get() + 1);
        gtk::style_context_remove_provider_for_display(&self.widget.display(), &self.words_look);
        if let Some(frame) = self.frame.upgrade() {
            frame.unnotice("copy");
        }
    }

    /// The changes, for a thread of its own.
    fn work(&self) -> (Look, Option<Painter>) {
        self.stop_typing(true);
        let state = self.board.state();
        let marks: Vec<Mark> = state.marks.iter().map(|m| (**m).clone()).collect();
        (state.look, (!marks.is_empty()).then(|| marks::painter(marks, state.look)))
    }

    fn set_busy(&self, busy: bool) {
        self.busy.set(busy);
        self.widget.set_sensitive(!busy);
        if let Some(frame) = self.frame.upgrade() {
            frame.refresh();
        }
        if !busy {
            self.board.grab_focus();
        }
    }

    fn copy(self: &Rc<Self>) {
        let Some(frame) = self.frame.upgrade() else { return };
        let ((look, painter), path) = (self.work(), self.path.clone());
        let clipboard = self.board.clipboard();
        glib::spawn_future_local(async move {
            let made = gio::spawn_blocking(move || -> anyhow::Result<gdk::Texture> {
                let source = retouch::read(&path, load::pixels)?;
                let (w, h, bytes) = retouch::whole(&source, &look, painter.as_ref());
                Ok(gdk::MemoryTexture::new(w as i32, h as i32, gdk::MemoryFormat::R8g8b8a8, &glib::Bytes::from_owned(bytes), w * 4).upcast())
            }).await;
            match made {
                Ok(Ok(texture)) => {
                    clipboard.set_texture(&texture);
                    frame.toast(t!("Copied the picture as it is now"));
                }
                Ok(Err(e)) => frame.toast(&t!("The picture could not be copied. {e}", e)),
                Err(_) => frame.toast(t!("The picture could not be copied")),
            }
        });
    }

    /// The name a copy begins with.
    pub fn copy_name(&self) -> OsString {
        let name = ops::name_of(&self.path);
        let ends = Path::new(&name).extension().unwrap_or_default().to_string_lossy().to_lowercase();
        if self.replaces.get() {
            let (stem, end) = (Path::new(&name).file_stem().unwrap_or_default().to_string_lossy().into_owned(), ends);
            return t!("{stem}, changed.{end}", stem, end).into();
        }
        // Photos become JPEG, everything with sharp lines or holes PNG.
        let photo = !matches!(ends.as_str(), "svg" | "svgz" | "gif" | "png" | "apng" | "ico" | "webp" | "psd" | "xcf" | "xpm" | "xbm") && self.shown.borrow().how != How::Drawn;
        Path::new(&name).with_extension(if photo { "jpg" } else { "png" }).into()
    }

    pub fn save(self: &Rc<Self>, done: Done) {
        let Some(frame) = self.frame.upgrade() else { return done(false) };
        if self.busy.get() {
            return done(false);
        }
        self.stop_typing(true);
        if !self.replaces.get() {
            // A window that closes waits for the name, and stays when there is none.
            return self.save_copy(done);
        }
        if !self.unsaved() {
            (self.left)();
            return done(true);
        }
        let ((look, painter), path, cancel) = (self.work(), self.path.clone(), self.cancel.clone());
        self.set_busy(true);
        glib::spawn_future_local(glib::clone!(#[strong(rename_to = me)] self, async move {
            let saved = gio::spawn_blocking(move || retouch::save(&path, &look, painter.as_ref(), load::pixels, &cancel)).await;
            me.set_busy(false);
            match saved {
                Ok(Ok(steps)) => {
                    let name = ops::name_of(&me.path).to_string_lossy().into_owned();
                    let undo = Undo { label: t!("Change “{name}”", name), steps };
                    (me.left)();
                    done(true);
                    frame.saved(&name, undo);
                }
                Ok(Err(e)) => {
                    frame.toast(&t!("The picture was not changed. {e}", e));
                    done(false);
                }
                Err(_) => {
                    frame.toast(t!("The picture was not changed. Something went wrong while it was saved."));
                    done(false);
                }
            }
        }));
    }

    fn save_copy(self: &Rc<Self>, done: Done) {
        let Some(frame) = self.frame.upgrade() else { return done(false) };
        let folder = self.path.parent().filter(|d| obsidra_core::text::may_write(d)).map(Into::into);
        let question = chooser::Ask { what: chooser::What::Save, title: t!("Save a copy").into(), name: Some(self.copy_name()), folder, app: "obsidra:view".into(), ..Default::default() };
        glib::spawn_future_local(glib::clone!(#[strong(rename_to = me)] self, async move {
            let Some(to) = chooser::ask(&frame.window, question).await.and_then(|a| a.path()) else { return done(false) };
            me.save_to(to, Box::new(move |saved| {
                if saved {
                    frame.toast(t!("Saved the copy"));
                }
                done(saved);
            }), true);
        }));
    }

    /// `leave`: goes back to looking at the picture afterwards.
    pub fn save_to(self: &Rc<Self>, to: PathBuf, done: Done, leave: bool) {
        let Some(frame) = self.frame.upgrade() else { return done(false) };
        if self.busy.get() {
            return done(false);
        }
        let ((look, painter), path, cancel) = (self.work(), self.path.clone(), self.cancel.clone());
        self.set_busy(true);
        glib::spawn_future_local(glib::clone!(#[strong(rename_to = me)] self, async move {
            let saved = gio::spawn_blocking(move || retouch::save_as(&path, &to, &look, painter.as_ref(), load::pixels, &cancel)).await;
            me.set_busy(false);
            match saved {
                Ok(Ok(())) => {
                    if leave {
                        (me.left)();
                    }
                    done(true);
                }
                Ok(Err(e)) => {
                    frame.toast(&t!("The copy was not saved. {e}", e));
                    done(false);
                }
                Err(_) => {
                    frame.toast(t!("The copy was not saved. Something went wrong on the way."));
                    done(false);
                }
            }
        }));
    }
}
