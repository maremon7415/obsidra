//! A font: words of one's own in all sizes, its characters, and what it says about itself.

use super::*;
use crate::preview::font::Font;
use obsidra_core::font::{self, About, Axis};
use obsidra_core::lang::tr;

const SIZES: [i32; 8] = [12, 16, 20, 28, 40, 56, 80, 120];

struct View {
    frame: Weak<Frame>,
    path: PathBuf,
    stage: gtk::Stack,
    pages: gtk::Stack,
    about: RefCell<Rc<About>>,
    lines: RefCell<Vec<(i32, gtk::Label)>>,
    /// What is chosen: the style, and a value for each axis.
    look: RefCell<pango::FontDescription>,
    values: RefCell<Vec<f64>>,
    switch: gtk::StackSwitcher,
    install: gtk::Button,
}

fn user_fonts() -> PathBuf {
    glib::user_data_dir().join("fonts")
}

pub fn make(frame: Weak<Frame>, path: PathBuf) -> Rc<dyn Reader> {
    let pages = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).transition_duration(120).build();
    let switch = gtk::StackSwitcher::builder().stack(&pages).build();
    let install = gtk::Button::builder().label(t!("Install")).visible(false).tooltip_text(t!("Make this font available in all of your programs")).build();
    let view = Rc::new(View { frame, path: path.clone(), stage: stage(), pages, about: RefCell::default(), lines: RefCell::default(), look: RefCell::default(), values: RefCell::default(), switch, install });
    view.install.connect_clicked(glib::clone!(#[weak] view, move |_| view.install()));
    let work = move || {
        // A font made to break its reader breaks a process of its own, not the app.
        if !crate::thumbs::font_is_sound(&path) {
            return Err(Trouble::Damaged);
        }
        let font = Font::open(&path).ok_or(Trouble::Damaged)?;
        // Old formats are shown even though nothing here reads their names.
        Ok((font, font::read(&path).unwrap_or_default(), font::installed(&path, &user_fonts())))
    };
    read(work, glib::clone!(#[weak] view, move |found| {
        let Some((map, font, about, there)) = found.ok().and_then(|(font, about, there)| Some((font.map()?, font, about, there))) else {
            return put(&view.stage, &adw::StatusPage::builder().icon_name("font-x-generic-symbolic").title(t!("This font can't be shown")).build());
        };
        view.show(&font, &map, about, there);
    }));
    view
}

impl View {
    fn show(self: &Rc<Self>, font: &Font, map: &pango::FontMap, about: About, there: bool) {
        self.about.replace(Rc::new(about));
        // Alone in its map, so these are the styles of this file.
        let styles: Vec<(String, pango::FontDescription)> = map.list_families().iter().flat_map(|f| f.list_faces()).filter(|f| !f.is_synthesized()).map(|f| (f.face_name().to_string(), f.describe())).collect();
        let mut first = pango::FontDescription::new();
        first.set_family(&font.family);
        self.look.replace(styles.first().map_or(first, |s| s.1.clone()));
        let sample = self.sample(map, &styles);
        let characters = self.characters(map);
        let facts = self.told();
        for (page, name, title) in [(&sample, "sample", t!("Text")), (&characters, "all", t!("Characters")), (&facts, "about", t!("About"))] {
            self.pages.add_titled(page, Some(name), title);
        }
        // Programs don't look for fonts of web pages.
        self.install.set_visible(!self.path.extension().is_some_and(|e| e.to_string_lossy().to_lowercase().starts_with("woff")));
        if there {
            self.installed();
        }
        put(&self.stage, &self.pages);
        if let Some(frame) = self.frame.upgrade() {
            frame.refresh();
        }
    }

    fn installed(&self) {
        self.install.set_sensitive(false);
        self.install.set_label(t!("Installed"));
    }

    fn install(self: &Rc<Self>) {
        self.install.set_sensitive(false);
        let (path, view) = (self.path.clone(), self.clone());
        glib::spawn_future_local(async move {
            let made = gio::spawn_blocking(move || font::install(&path, &user_fonts())).await;
            let said = match made {
                Ok(Ok(_)) => {
                    view.installed();
                    t!("Installed. Programs that are open may need a restart to see it.").into()
                }
                other => {
                    view.install.set_sensitive(true);
                    other.ok().and_then(Result::err).map_or_else(|| t!("This font could not be installed").into(), |e| e.to_string())
                }
            };
            if let Some(frame) = view.frame.upgrade() {
                frame.toast(&said);
            }
        });
    }

    /// Writes all lines again in the style and with the values that are chosen.
    fn restyle(&self) {
        let mut look = self.look.borrow().clone();
        let values: Vec<String> = self.about.borrow().axes.iter().zip(&*self.values.borrow()).map(|(a, v)| format!("{}={v}", a.tag)).collect();
        if !values.is_empty() {
            look.set_variations(Some(&values.join(",")));
        }
        for (size, line) in &*self.lines.borrow() {
            line.set_attributes(Some(&written(&look, *size)));
        }
    }

    fn sample(self: &Rc<Self>, map: &pango::FontMap, styles: &[(String, pango::FontDescription)]) -> gtk::Widget {
        let about = self.about.borrow().clone();
        let has = |c: char| c.is_whitespace() || about.characters.binary_search(&c).is_ok();
        let own = about.sample.clone().filter(|s| s.chars().count() < 200).unwrap_or_else(|| {
            // Not translated: it stands for the letters most fonts have, whatever the language of the app.
            let usual = "Sphinx of black quartz, judge my vow. 0123456789";
            if about.characters.is_empty() || usual.chars().all(has) { usual.into() } else { about.characters.iter().filter(|c| c.is_alphanumeric()).chain(&about.characters).take(24).collect() }
        });
        let all = column(18);
        let entry = gtk::Entry::builder().text(&own).hexpand(true).max_length(400).build();
        entry.update_property(&[gtk::accessible::Property::Label(t!("Text to show"))]);
        let top = gtk::Box::builder().spacing(10).build();
        top.append(&entry);
        let grid = gtk::Grid::builder().row_spacing(4).column_spacing(12).build();
        self.values.replace(about.axes.iter().map(|a| f64::from(a.usual)).collect());
        let sliders: Vec<_> = about.axes.iter().enumerate().map(|(row, axis)| self.slider(&grid, row, axis)).collect();
        let names: Vec<&str> = if sliders.is_empty() { styles.iter().map(|s| s.0.as_str()).collect() } else { about.styles.iter().map(|s| s.0.as_str()).collect() };
        if names.len() > 1 {
            let choose = gtk::DropDown::from_strings(&names);
            choose.set_tooltip_text(Some(t!("Style")));
            let usual = |s: &(String, Vec<f32>)| s.1.iter().zip(&about.axes).all(|(v, a)| *v == a.usual);
            choose.set_selected(about.styles.iter().position(usual).map_or(if sliders.is_empty() { 0 } else { gtk::INVALID_LIST_POSITION }, |at| at as u32));
            let looks: Vec<_> = styles.iter().map(|s| s.1.clone()).collect();
            let about = about.clone();
            choose.connect_selected_notify(glib::clone!(#[weak(rename_to = view)] self, move |c| {
                let at = c.selected() as usize;
                if !sliders.is_empty() {
                    if let Some((_, values)) = about.styles.get(at) {
                        sliders.iter().zip(values).for_each(|(s, v)| s.set_value(f64::from(*v)));
                    }
                } else if let Some(look) = looks.get(at) {
                    view.look.replace(look.clone());
                    view.restyle();
                }
            }));
            top.append(&choose);
        }
        all.append(&top);
        if !about.axes.is_empty() {
            all.append(&grid);
        }
        let lines: Vec<_> = SIZES.iter().map(|size| {
            let line = gtk::Label::builder().label(&own).wrap(true).wrap_mode(pango::WrapMode::WordChar).xalign(0.0).hexpand(true).build();
            line.set_font_map(Some(map));
            let note = gtk::Label::builder().label(size.to_string()).width_chars(4).xalign(0.0).valign(gtk::Align::Start).css_classes(["soft", "caption", "numeric"]).build();
            let both = gtk::Box::builder().spacing(8).build();
            both.append(&note);
            both.append(&line);
            all.append(&both);
            (*size, line)
        }).collect();
        self.lines.replace(lines);
        self.restyle();
        entry.connect_changed(glib::clone!(#[weak(rename_to = view)] self, move |e| view.lines.borrow().iter().for_each(|(_, l)| l.set_label(&e.text()))));
        scrolled(&all, 1000).upcast()
    }

    fn slider(self: &Rc<Self>, grid: &gtk::Grid, row: usize, axis: &Axis) -> gtk::Scale {
        let (least, most) = (f64::from(axis.least), f64::from(axis.most));
        let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, least, most, if most - least > 20.0 { 1.0 } else { (most - least) / 100.0 });
        scale.set_value(axis.usual.into());
        scale.set_hexpand(true);
        scale.set_draw_value(true);
        scale.set_value_pos(gtk::PositionType::Right);
        scale.update_property(&[gtk::accessible::Property::Label(&axis.name)]);
        scale.connect_value_changed(glib::clone!(#[weak(rename_to = view)] self, move |s| {
            if let Some(v) = view.values.borrow_mut().get_mut(row) {
                *v = s.value();
            }
            view.restyle();
        }));
        grid.attach(&gtk::Label::builder().label(&axis.name).xalign(0.0).css_classes(["soft"]).build(), 0, row as i32, 1, 1);
        grid.attach(&scale, 1, row as i32, 1, 1);
        scale
    }

    fn characters(self: &Rc<Self>, map: &pango::FontMap) -> gtk::Widget {
        let about = self.about.borrow().clone();
        let texts: Vec<String> = about.characters.iter().map(char::to_string).collect();
        let rows = gtk::StringList::new(&texts.iter().map(String::as_str).collect::<Vec<_>>());
        let factory = gtk::SignalListItemFactory::new();
        let (map, look) = (map.clone(), written(&self.look.borrow(), 28));
        factory.connect_setup(move |_, item| {
            let label = gtk::Label::builder().attributes(&look).width_request(52).height_request(56).build();
            label.set_font_map(Some(&map));
            item.downcast_ref::<gtk::ListItem>().expect("list items").set_child(Some(&label));
        });
        factory.connect_bind(|_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().expect("list items");
            let (Some(text), Some(label)) = (item.item().and_downcast::<gtk::StringObject>(), item.child().and_downcast::<gtk::Label>()) else { return };
            let text = text.string();
            let code = format!("U+{:04X}", text.chars().next().map_or(0, u32::from));
            label.set_label(&text);
            label.set_tooltip_text(Some(&code));
            item.set_accessible_label(&t!("Copy {text}", text = format!("{text} {code}")));
        });
        let grid = gtk::GridView::builder().model(&gtk::NoSelection::new(Some(rows))).factory(&factory).single_click_activate(true).max_columns(40).min_columns(4).css_classes(["colour-grid"]).build();
        grid.update_property(&[gtk::accessible::Property::Label(t!("Characters"))]);
        let frame = self.frame.clone();
        grid.connect_activate(move |grid, at| if let Some(c) = about.characters.get(at as usize) {
            copy(grid, &frame, &c.to_string());
        });
        gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&grid).vexpand(true).build().upcast()
    }

    fn told(&self) -> gtk::Widget {
        let all = column(4);
        for (name, value) in &self.about.borrow().facts {
            if value.chars().count() < 160 {
                all.append(&fact(&self.frame, tr(name), value));
            } else {
                // As wide apart as the other lines.
                let part = column(4);
                part.add_css_class("fact");
                part.append(&words(tr(name), &["soft"]));
                part.append(&long(&self.frame, value));
                all.append(&part);
            }
        }
        scrolled(&all, 720).upcast()
    }
}

fn written(look: &pango::FontDescription, size: i32) -> pango::AttrList {
    let mut look = look.clone();
    look.set_absolute_size(f64::from(size * pango::SCALE));
    let all = pango::AttrList::new();
    all.insert(pango::AttrFontDesc::new(&look));
    // Letters another font would lend are none of this one.
    all.insert(pango::AttrInt::new_fallback(false));
    all
}

impl Reader for View {
    fn widget(&self) -> gtk::Widget {
        self.stage.clone().upcast()
    }

    fn tools(&self) -> Vec<gtk::Widget> {
        vec![self.switch.clone().upcast(), self.install.clone().upcast()]
    }

    fn facts(&self) -> String {
        let all = self.about.borrow();
        if all.characters.is_empty() { all.family.clone() } else { format!("{}  ·  {}", all.family, tn!("{n} character", "{n} characters", n = all.characters.len())) }
    }
}
