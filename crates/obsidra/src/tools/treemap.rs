//! A folder drawn as rectangles, each as big as the space it takes. Going into a folder zooms.

use obsidra_core::{mark, t, tn};
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk, pango};
use obsidra_core::usage::{Node, treemap};
use obsidra_core::{format, search};
use std::cell::{Cell, RefCell};
use std::ffi::{OsStr, OsString};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, OnceLock};

/// Colour names in `style/tools.css`, and what they stand for in the legend.
pub const KINDS: [(&str, &str); 7] = [
    ("image", mark!("Images")),
    ("video", mark!("Videos")),
    ("audio", mark!("Music")),
    ("document", mark!("Documents")),
    ("archive", mark!("Archives")),
    ("code", mark!("Code")),
    ("other", mark!("Other")),
];

/// Position in `KINDS`.
pub fn kind_of(name: &OsStr) -> usize {
    let extension = Path::new(name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let kind = search::category(&extension).unwrap_or("other");
    KINDS.iter().position(|(k, _)| *k == kind).unwrap_or(KINDS.len() - 1)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Area {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Area {
    fn new((x, y, w, h): (f64, f64, f64, f64)) -> Self {
        Area { x: x as f32, y: y as f32, w: w as f32, h: h as f32 }
    }

    fn towards(self, to: Area, t: f32) -> Area {
        let mix = |a: f32, b: f32| a + (b - a) * t;
        Area { x: mix(self.x, to.x), y: mix(self.y, to.y), w: mix(self.w, to.w), h: mix(self.h, to.h) }
    }

    fn inset(self, by: f32) -> Area {
        Area { x: self.x + by, y: self.y + by, w: (self.w - 2.0 * by).max(0.0), h: (self.h - 2.0 * by).max(0.0) }
    }

    fn holds(self, x: f64, y: f64) -> bool {
        let (x, y) = (x as f32, y as f32);
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }

    fn rect(self) -> graphene::Rect {
        graphene::Rect::new(self.x, self.y, self.w, self.h)
    }
}

#[derive(Clone)]
struct Tile {
    /// None: the smaller files, summed up.
    name: Option<OsString>,
    label: String,
    size: u64,
    is_dir: bool,
    kind: usize,
    area: Area,
    /// What is in a folder, as far in as there is room to see it.
    inside: Vec<Tile>,
    /// The outermost ones are drawn once: writing all the names takes too long for every frame.
    drawn: RefCell<Option<gsk::RenderNode>>,
}

#[derive(Clone, Copy, Default)]
enum Motion {
    #[default]
    None,
    /// Going in: the new level grows out of this tile. Going out: the old one shrinks into it.
    In(Area),
    Out(Area),
    /// New sizes at the same place: tiles slide from where they were.
    Settle,
}

/// Height of a folder's name above what is inside.
const LABEL: f32 = 20.0;
const DEPTH: u32 = 3;
/// Smaller tiles inside folders are only noise, and big trees have thousands of them.
const SPECK: f32 = 4.0;

fn tiles(node: &Node, area: Area, depth: u32) -> Vec<Tile> {
    let mut items: Vec<(Option<&Node>, u64)> = node.children.iter().filter(|c| c.size > 0).map(|c| (Some(&**c), c.size)).collect();
    if node.rest.size > 0 {
        let at = items.partition_point(|(_, s)| *s >= node.rest.size);
        items.insert(at, (None, node.rest.size));
    }
    let sizes: Vec<u64> = items.iter().map(|(_, s)| *s).collect();
    let boxes = treemap(&sizes, (area.x.into(), area.y.into(), area.w.into(), area.h.into()));
    #[allow(clippy::type_complexity)]
    let tile = |((child, size), rect): ((Option<&Node>, u64), (f64, f64, f64, f64))| {
        let area = Area::new(rect).inset(1.0);
        let least = if depth == 0 { 1.5 } else { SPECK };
        if area.w < least || area.h < least {
            return None;
        }
        let is_dir = child.is_some_and(|c| c.is_dir);
        let inside = match child {
            Some(c) if depth < DEPTH && is_dir && area.w > 24.0 && area.h > LABEL + 14.0 => {
                tiles(c, Area { x: area.x + 3.0, y: area.y + LABEL, w: area.w - 6.0, h: area.h - LABEL - 3.0 }, depth + 1)
            }
            _ => vec![],
        };
        Some(Tile {
            name: child.map(|c| c.name.clone()),
            label: child.map_or_else(|| tn!("{n} smaller file", "{n} smaller files", n = node.rest.files), |c| c.name.to_string_lossy().into_owned()),
            size,
            is_dir,
            kind: child.map_or(KINDS.len() - 1, |c| kind_of(&c.name)),
            area,
            inside,
            drawn: RefCell::default(),
        })
    };
    items.into_iter().zip(boxes).filter_map(tile).collect()
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Treemap {
        pub node: RefCell<Arc<Node>>,
        pub(super) now: RefCell<Vec<Tile>>,
        pub(super) before: RefCell<Vec<Tile>>,
        pub(super) motion: Cell<Motion>,
        pub progress: Cell<f64>,
        pub animation: RefCell<Option<adw::TimedAnimation>>,
        pub hover: RefCell<Option<OsString>>,
        pub size: Cell<(i32, i32)>,
        /// The colours and the font that tiles were drawn with.
        pub look: RefCell<Option<(Vec<gdk::RGBA>, Option<pango::FontDescription>)>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Treemap {
        const NAME: &'static str = "ObsidraTreemap";
        type Type = super::Treemap;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("treemap");
            class.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for Treemap {
        fn signals() -> &'static [glib::subclass::Signal] {
            static SIGNALS: OnceLock<Vec<glib::subclass::Signal>> = OnceLock::new();
            // The name of a child of the shown folder; empty when the pointer leaves.
            SIGNALS.get_or_init(|| ["hovered", "clicked"].map(|s| glib::subclass::Signal::builder(s).param_types([String::static_type()]).build()).into())
        }

        fn constructed(&self) {
            self.parent_constructed();
            let map = self.obj();
            map.update_property(&[gtk::accessible::Property::Label(t!("Map of what takes the space. The list next to it says the same."))]);
            let motion = gtk::EventControllerMotion::new();
            motion.connect_motion(glib::clone!(#[weak] map, move |_, x, y| map.point(Some((x, y)))));
            motion.connect_leave(glib::clone!(#[weak] map, move |_| map.point(None)));
            map.add_controller(motion);
            let click = gtk::GestureClick::new();
            click.connect_released(glib::clone!(#[weak] map, move |_, _, x, y| {
                if let Some(name) = map.tile_at(x, y) {
                    map.emit_by_name::<()>("clicked", &[&name.to_string_lossy().as_ref()]);
                }
            }));
            map.add_controller(click);
        }
    }

    impl WidgetImpl for Treemap {
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            (160, 480, -1, -1)
        }

        fn size_allocate(&self, w: i32, h: i32, _: i32) {
            if self.size.replace((w, h)) != (w, h) {
                self.now.replace(tiles(&self.node.borrow(), self.obj().whole(), 0));
                self.motion.set(Motion::None);
            }
        }

        fn snapshot(&self, s: &gtk::Snapshot) {
            self.obj().draw(s);
        }
    }
}

glib::wrapper! {
    pub struct Treemap(ObjectSubclass<imp::Treemap>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// How a level gets on screen.
pub enum Go {
    /// Into the child with this name.
    In(OsString),
    /// Out of the child with this name.
    Out(OsString),
    Stay,
}

struct Paint {
    ink: gdk::RGBA,
    kinds: [gdk::RGBA; KINDS.len()],
    layout: pango::Layout,
}

fn faded(c: &gdk::RGBA, alpha: f32) -> gdk::RGBA {
    gdk::RGBA::new(c.red(), c.green(), c.blue(), c.alpha() * alpha)
}

impl Treemap {
    pub fn new() -> Self {
        glib::Object::new()
    }

    fn whole(&self) -> Area {
        let (w, h) = self.imp().size.get();
        Area { x: 0.0, y: 0.0, w: w as f32, h: h as f32 }
    }

    /// Shows `node`, moving there the way `go` says.
    pub fn show_node(&self, node: Arc<Node>, go: Go) {
        let imp = self.imp();
        let new = tiles(&node, self.whole(), 0);
        let old = imp.now.replace(new);
        let find = |list: &[Tile], name: &OsStr| list.iter().find(|t| t.name.as_deref() == Some(name)).map(|t| t.area);
        let motion = match &go {
            Go::In(name) => find(&old, name).map_or(Motion::None, Motion::In),
            Go::Out(name) => find(&imp.now.borrow(), name).map_or(Motion::None, Motion::Out),
            Go::Stay if old.is_empty() => Motion::None,
            Go::Stay => Motion::Settle,
        };
        imp.before.replace(old);
        imp.node.replace(node);
        imp.motion.set(motion);
        imp.hover.replace(None);
        if let Some(running) = imp.animation.take() {
            running.pause();
        }
        imp.progress.set(0.0);
        let target = adw::CallbackAnimationTarget::new(glib::clone!(#[weak(rename_to = map)] self, move |t| {
            map.imp().progress.set(t);
            map.queue_draw();
        }));
        let length = if matches!(go, Go::Stay) { 220 } else { 360 };
        // libadwaita jumps to the end by itself when animations are turned off.
        let animation = adw::TimedAnimation::builder().widget(self).value_from(0.0).value_to(1.0).duration(length).easing(adw::Easing::EaseInOutCubic).target(&target).build();
        animation.connect_done(glib::clone!(#[weak(rename_to = map)] self, move |_| {
            map.imp().motion.set(Motion::None);
            map.imp().before.take();
            map.queue_draw();
        }));
        animation.play();
        imp.animation.replace(Some(animation));
    }

    pub fn take_node(&self) -> Arc<Node> {
        self.imp().node.take()
    }

    /// Lights up one tile, from the list next to the map.
    pub fn set_hover(&self, name: Option<OsString>) {
        if *self.imp().hover.borrow() != name {
            self.imp().hover.replace(name);
            self.queue_draw();
        }
    }

    fn tile_at(&self, x: f64, y: f64) -> Option<OsString> {
        self.imp().now.borrow().iter().find(|t| t.area.holds(x, y))?.name.clone()
    }

    fn point(&self, at: Option<(f64, f64)>) {
        if !matches!(self.imp().motion.get(), Motion::None) {
            return;
        }
        let name = at.and_then(|(x, y)| self.tile_at(x, y));
        if *self.imp().hover.borrow() == name {
            return;
        }
        let goes_in = name.as_ref().is_some_and(|n| self.imp().now.borrow().iter().any(|t| t.is_dir && t.name.as_ref() == Some(n)));
        self.set_cursor_from_name(goes_in.then_some("pointer"));
        self.set_hover(name.clone());
        self.emit_by_name::<()>("hovered", &[&name.unwrap_or_default().to_string_lossy().as_ref()]);
    }

    fn draw(&self, s: &gtk::Snapshot) {
        let imp = self.imp();
        #[allow(deprecated)] // The only way to read a named colour before GTK 4.16's variables.
        let named = |name: &str| self.style_context().lookup_color(name).unwrap_or(self.color());
        let layout = self.create_pango_layout(None);
        layout.set_ellipsize(pango::EllipsizeMode::End);
        let paint = Paint { ink: self.color(), kinds: KINDS.map(|(k, _)| named(&format!("kind_{k}"))), layout };
        let (now, before) = (imp.now.borrow(), imp.before.borrow());
        let look = Some(([&paint.kinds[..], &[paint.ink]].concat(), paint.layout.context().font_description()));
        if *imp.look.borrow() != look {
            imp.look.replace(look);
            now.iter().chain(before.iter()).for_each(|t| _ = t.drawn.take());
        }
        let (whole, t) = (self.whole(), imp.progress.get() as f32);
        s.push_clip(&whole.rect());
        match imp.motion.get() {
            Motion::None => self.layer(s, &paint, &now, None),
            Motion::In(tile) => self.zoom(s, &paint, &before, &now, tile, t),
            Motion::Out(tile) => self.zoom(s, &paint, &now, &before, tile, 1.0 - t),
            Motion::Settle => self.layer(s, &paint, &now, Some((&before, t))),
        }
        s.pop();
    }

    /// `t` = 0: only `outer`. 1: only `inner`, which fills the place of `tile` in it.
    fn zoom(&self, s: &gtk::Snapshot, paint: &Paint, outer: &[Tile], inner: &[Tile], tile: Area, t: f32) {
        let whole = self.whole();
        let focus = tile.towards(whole, t);
        let fit = |from: Area| {
            s.save();
            s.translate(&graphene::Point::new(focus.x, focus.y));
            s.scale(focus.w / from.w.max(1.0), focus.h / from.h.max(1.0));
            s.translate(&graphene::Point::new(-from.x, -from.y));
        };
        s.push_opacity((1.0 - t as f64 * 1.4).max(0.0));
        fit(tile);
        self.layer(s, paint, outer, None);
        s.restore();
        s.pop();
        s.push_opacity((t as f64 * 1.6).min(1.0));
        fit(whole);
        self.layer(s, paint, inner, None);
        s.restore();
        s.pop();
    }

    fn layer(&self, s: &gtk::Snapshot, paint: &Paint, tiles: &[Tile], from: Option<(&[Tile], f32)>) {
        let hover = self.imp().hover.borrow();
        let before: HashMap<_, _> = from.iter().flat_map(|(old, _)| old.iter()).map(|o| (&o.name, o)).collect();
        for tile in tiles {
            let lit = hover.is_some() && *hover == tile.name;
            let old = from.map(|(_, t)| (before.get(&tile.name), t));
            match old {
                Some((Some(old), t)) => self.tile(s, paint, tile, old.area.towards(tile.area, t), 0, lit),
                Some((None, t)) => {
                    s.push_opacity(t.into());
                    self.tile(s, paint, tile, tile.area, 0, lit);
                    s.pop();
                }
                None if lit => self.tile(s, paint, tile, tile.area, 0, true),
                None => {
                    let mut drawn = tile.drawn.borrow_mut();
                    if drawn.is_none() {
                        let once = gtk::Snapshot::new();
                        self.tile(&once, paint, tile, tile.area, 0, false);
                        *drawn = once.to_node();
                    }
                    if let Some(node) = &*drawn {
                        s.append_node(node);
                    }
                }
            }
        }
    }

    /// Draws `tile` at `area`, which differs from its own place only while things slide.
    fn tile(&self, s: &gtk::Snapshot, paint: &Paint, tile: &Tile, area: Area, depth: u32, lit: bool) {
        let colour = if tile.is_dir { faded(&paint.ink, if lit && depth == 0 { 0.14 } else { 0.07 }) } else { faded(&paint.kinds[tile.kind], if lit { 0.8 } else { 0.58 }) };
        let radius = if depth == 0 { 6.0f32 } else { 3.0 }.min(area.w.min(area.h) / 5.0);
        let shape = gsk::RoundedRect::from_rect(area.rect(), radius);
        // Rounding is lost on slivers, and there can be thousands of them.
        if area.w < 10.0 || area.h < 10.0 {
            s.append_color(&colour, &area.rect());
        } else {
            s.push_rounded_clip(&shape);
            s.append_color(&colour, &area.rect());
            s.pop();
        }
        let (sx, sy) = (area.w / tile.area.w, area.h / tile.area.h);
        for small in &tile.inside {
            let a = Area { x: area.x + (small.area.x - tile.area.x) * sx, y: area.y + (small.area.y - tile.area.y) * sy, w: small.area.w * sx, h: small.area.h * sy };
            self.tile(s, paint, small, a, depth + 1, lit);
        }
        if area.w > 48.0 && area.h > 18.0 {
            let (scale, strong) = if depth == 0 { (0.88, 0.95) } else { (0.78, 0.8) };
            let place = Area { x: area.x + 7.0, y: area.y + 2.5, w: area.w - 14.0, h: area.h };
            let used = self.text(s, paint, &tile.label, place, strong, scale);
            let size = format::size(tile.size);
            if tile.is_dir {
                // Beside the name when there is room for both.
                if place.w - used > 64.0 {
                    paint.layout.set_alignment(pango::Alignment::Right);
                    self.text(s, paint, &size, place, 0.55, 0.78);
                    paint.layout.set_alignment(pango::Alignment::Left);
                }
            } else if area.h > 38.0 {
                self.text(s, paint, &size, Area { y: place.y + 16.0 * scale as f32 / 0.88, ..place }, 0.6, scale - 0.06);
            }
        }
        if lit && depth == 0 {
            s.append_border(&shape, &[1.5; 4], &[faded(&paint.ink, 0.7); 4]);
        }
    }

    /// Returns the width the text took.
    fn text(&self, s: &gtk::Snapshot, paint: &Paint, text: &str, at: Area, alpha: f32, scale: f64) -> f32 {
        let font = pango::AttrList::new();
        font.insert(pango::AttrFloat::new_scale(scale));
        paint.layout.set_attributes(Some(&font));
        paint.layout.set_width((at.w * pango::SCALE as f32) as i32);
        paint.layout.set_text(text);
        s.save();
        s.translate(&graphene::Point::new(at.x, at.y));
        s.append_layout(&paint.layout, &faded(&paint.ink, alpha));
        s.restore();
        paint.layout.pixel_size().0 as f32
    }
}
