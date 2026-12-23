//! A 3D model that turns under the pointer. It is drawn by the processor, so it looks the same everywhere, and only
//! when something changed: quickly while it moves, with soft edges once it rests.

use super::*;
use crate::viewer::{Can, Zoom, print};
use obsidra_core::kinds::model::solid::{self, View};
use obsidra_core::kinds::model::{self, Model};
use gtk::gdk;
use std::time::{Duration, Instant};

struct Solid {
    me: Weak<Solid>,
    frame: Weak<Frame>,
    path: PathBuf,
    stage: gtk::Stack,
    /// Knows its size and where the pointer is; the picture lies over it.
    ground: gtk::DrawingArea,
    picture: gtk::Picture,
    page: gtk::Overlay,
    model: RefCell<Option<Arc<Model>>>,
    view: Cell<View>,
    busy: Cell<bool>,
    /// The view changed since the picture that is being made was begun.
    again: Cell<bool>,
    rest: RefCell<Option<glib::SourceId>>,
    /// Pixels for one of the screen's while it moves: fewer when the computer can't keep up.
    grain: Cell<f32>,
}

pub fn make(frame: Weak<Frame>, path: PathBuf) -> Rc<dyn Reader> {
    let solid = Rc::new_cyclic(|me| Solid {
        me: me.clone(),
        frame,
        path,
        stage: stage(),
        ground: gtk::DrawingArea::builder().focusable(true).hexpand(true).vexpand(true).build(),
        picture: gtk::Picture::builder().content_fit(gtk::ContentFit::Fill).can_target(false).build(),
        page: gtk::Overlay::new(),
        model: RefCell::default(),
        view: Cell::default(),
        busy: Cell::default(),
        again: Cell::default(),
        rest: RefCell::default(),
        grain: Cell::new(1.0),
    });
    solid.page.set_child(Some(&solid.ground));
    solid.page.add_overlay(&solid.picture);
    solid.connect();
    solid.begin();
    solid
}

impl Solid {
    fn begin(&self) {
        let (path, me) = (self.path.clone(), self.me.clone());
        read(move || model::read(&path), move |made| {
            let Some(solid) = me.upgrade() else { return };
            match made {
                Ok(model) => {
                    solid.model.replace(Some(Arc::new(model)));
                    put(&solid.stage, &solid.page);
                    solid.draw(true);
                    if let Some(frame) = solid.frame.upgrade() {
                        frame.refresh();
                    }
                }
                Err(why) => office::fail(solid.frame.upgrade(), &solid.stage, t!("This model can’t be shown"), why),
            }
        });
    }

    fn connect(&self) {
        let me = self.me.clone();
        let on = move |f: &dyn Fn(&Solid)| if let Some(s) = me.upgrade() { f(&s) };
        self.ground.update_property(&[gtk::accessible::Property::Label(t!("3D model. Drag or use the arrow keys to turn it."))]);
        self.ground.set_cursor_from_name(Some("grab"));
        let changed = on.clone();
        self.ground.connect_resize(move |_, _, _| changed(&|s| s.draw(true)));
        let drag = gtk::GestureDrag::new();
        let from = Rc::new(Cell::new(View::default()));
        drag.connect_drag_begin(glib::clone!(#[strong] on, #[strong] from, move |_, _, _| on(&|s| {
            from.set(s.view.get());
            s.ground.set_cursor_from_name(Some("grabbing"));
            s.ground.grab_focus();
        })));
        drag.connect_drag_update(glib::clone!(#[strong] on, move |_, x, y| on(&|s| {
            let old = from.get();
            // From one edge of the window to the other is half a turn.
            let k = std::f64::consts::PI / f64::from(s.ground.width().min(s.ground.height()).max(200));
            s.look(View { turn: old.turn - (x * k) as f32, tilt: old.tilt + (y * k) as f32, ..old });
        })));
        drag.connect_drag_end(glib::clone!(#[strong] on, move |_, _, _| on(&|s| s.ground.set_cursor_from_name(Some("grab")))));
        self.ground.add_controller(drag);
        let twice = gtk::GestureClick::new();
        twice.connect_pressed(glib::clone!(#[strong] on, move |_, n, _, _| if n == 2 { on(&|s| s.look(View::default())) }));
        self.ground.add_controller(twice);
        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        wheel.connect_scroll(glib::clone!(#[strong] on, move |wheel, _, by| {
            let by = if wheel.unit() == gdk::ScrollUnit::Surface { by / 40.0 } else { by };
            on(&|s| s.nearer(1.15f32.powf(-by as f32)));
            glib::Propagation::Stop
        }));
        self.ground.add_controller(wheel);
        let pinch = gtk::GestureZoom::new();
        let from = Rc::new(Cell::new(1.0));
        pinch.connect_begin(glib::clone!(#[strong] on, #[strong] from, move |_, _| on(&|s| from.set(s.view.get().zoom))));
        pinch.connect_scale_changed(glib::clone!(#[strong] on, move |_, by| on(&|s| s.look(View { zoom: from.get() * by as f32, ..s.view.get() }))));
        self.ground.add_controller(pinch);
        // In the quick look the arrows go to the next file.
        if self.frame.upgrade().is_some() {
            let keys = gtk::EventControllerKey::new();
            keys.connect_key_pressed(glib::clone!(#[strong] on, move |_, key, _, state| {
                let (turn, tilt) = match key { gdk::Key::Left => (0.15, 0.0), gdk::Key::Right => (-0.15, 0.0), gdk::Key::Up => (0.0, -0.15), gdk::Key::Down => (0.0, 0.15), _ => return glib::Propagation::Proceed };
                if state.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK) {
                    return glib::Propagation::Proceed;
                }
                on(&|s| { let v = s.view.get(); s.look(View { turn: v.turn + turn, tilt: v.tilt + tilt, ..v }) });
                glib::Propagation::Stop
            }));
            self.ground.add_controller(keys);
        }
        let me = self.me.clone();
        // The colour of the theme is in the picture.
        let style = adw::StyleManager::default();
        let watch = style.connect_dark_notify(move |_| {
            let me = me.clone();
            // The new colours come after this.
            glib::idle_add_local_once(move || if let Some(s) = me.upgrade() { s.draw(true) });
        });
        self.ground.connect_destroy({
            let watch = Cell::new(Some(watch));
            move |_| if let Some(watch) = watch.take() { style.disconnect(watch) }
        });
    }

    fn nearer(&self, by: f32) {
        let view = self.view.get();
        self.look(View { zoom: view.zoom * by, ..view });
    }

    fn look(&self, view: View) {
        let view = View { tilt: view.tilt.clamp(-1.57, 1.57), zoom: view.zoom.clamp(0.2, 60.0), ..view };
        if self.view.replace(view) != view {
            self.draw(false);
        }
    }

    fn size(&self) -> (i32, i32) {
        let k = self.ground.scale_factor();
        (self.ground.width() * k, self.ground.height() * k)
    }

    fn colour(&self) -> [u8; 3] {
        #[allow(deprecated)] // As everywhere here: the way to a colour of the theme before GTK 4.16.
        let c = self.ground.style_context().lookup_color("accent_bg_color").unwrap_or(gdk::RGBA::new(0.3, 0.5, 0.7, 1.0));
        [c.red(), c.green(), c.blue()].map(|v| (v * 255.0) as u8)
    }

    /// One picture is made at a time, always of the latest view.
    fn draw(&self, fine: bool) {
        let (w, h) = self.size();
        let Some(model) = self.model.borrow().clone().filter(|_| w > 0 && h > 0) else { return };
        if !fine {
            if let Some(old) = self.rest.take() {
                old.remove();
            }
            let me = self.me.clone();
            self.rest.replace(Some(glib::timeout_add_local_once(Duration::from_millis(140), move || if let Some(s) = me.upgrade() {
                s.rest.take();
                s.draw(true);
            })));
        }
        if self.busy.replace(true) {
            self.again.set(true);
            return;
        }
        let (view, colour, me, grain) = (self.view.get(), self.colour(), self.me.clone(), self.grain.get());
        glib::spawn_future_local(async move {
            let began = Instant::now();
            let made = gio::spawn_blocking(move || {
                let part = if fine { 1.0 } else { grain };
                let (w, h) = (((w as f32 * part) as usize).max(1), ((h as f32 * part) as usize).max(1));
                let bytes = if fine { solid::fine(&model, &view, w, h, colour) } else { solid::draw(&model, &view, w, h, colour) };
                // As large as the picture, whatever is asked of it: the largest size has an end.
                let (w, h) = (w as i32, (bytes.len() / 4 / w.max(1)) as i32);
                gdk::MemoryTexture::new(w, h, gdk::MemoryFormat::R8g8b8a8Premultiplied, &glib::Bytes::from_owned(bytes), w as usize * 4)
            }).await;
            let Some(solid) = me.upgrade() else { return };
            solid.busy.set(false);
            let took = began.elapsed().as_secs_f32() * 1000.0;
            if cfg!(debug_assertions) && std::env::var_os("OBSIDRA_MODEL_TIMES").is_some() {
                eprintln!("model: fine {fine}, grain {grain}, {took:.1} ms");
            }
            if !fine {
                // Sixty pictures in a second, or nearly.
                solid.grain.set((grain * (13.0 / took.max(1.0)).sqrt().clamp(0.8, 1.1)).clamp(0.3, 1.0));
            }
            if let Ok(picture) = made {
                solid.picture.set_paintable(Some(&picture));
            }
            if solid.again.take() {
                let moves = solid.rest.borrow().is_some();
                solid.draw(!moves);
            }
        });
    }
}

impl Reader for Solid {
    fn widget(&self) -> gtk::Widget {
        self.stage.clone().upcast()
    }

    fn can(&self) -> Can {
        let here = self.model.borrow().is_some();
        Can { zoom: here, print: here, ..Can::default() }
    }

    fn foot(&self) -> Vec<gtk::Widget> {
        office::elsewhere()
    }

    fn facts(&self) -> String {
        self.model.borrow().as_ref().map(|m| facts(m)).unwrap_or_default()
    }

    fn zoom(&self, how: Zoom) {
        match how {
            Zoom::In => self.nearer(1.25),
            Zoom::Out => self.nearer(0.8),
            Zoom::Reset => self.look(View::default()),
        }
    }

    fn print(&self) {
        let picture = self.picture.paintable().and_downcast::<gdk::Texture>();
        if let (Some(picture), Some(frame)) = (picture, self.frame.upgrade()) {
            print::picture(&frame, &picture, (picture.width(), picture.height()), true);
        }
    }

    fn menu(&self) -> Option<(gio::Menu, gio::SimpleActionGroup)> {
        // Those that are often written as text.
        let ending = self.path.extension()?.to_string_lossy().to_lowercase();
        ["obj", "gltf", "stl", "ply"].contains(&ending.as_str()).then(|| source_menu(&self.frame))
    }

    fn changed(&self) {
        self.begin();
    }

    fn leave(&self) {
        if let Some(rest) = self.rest.take() {
            rest.remove();
        }
        self.model.take();
        self.picture.set_paintable(None::<&gdk::Paintable>);
    }
}

fn facts(model: &Model) -> String {
    let n = |v: f32| {
        let digits = if v >= 100.0 { 0 } else if v >= 1.0 { 1 } else { 3 };
        let text = format!("{v:.digits$}");
        if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').to_owned() } else { text }
    };
    let size = format!("{} × {} × {}{}", n(model.size[0]), n(model.size[1]), n(model.size[2]), model.unit.map(|u| format!(" {u}")).unwrap_or_default());
    format!("{size}  ·  {}", tn!("{n} triangle", "{n} triangles", n = model.triangles()))
}
