//! Pages of a PDF, one below the other. Only the ones near the screen are drawn, so a book of a
//! thousand pages opens as fast as a letter.

use crate::thumbs::sandbox::Desk;
use crate::ui;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use obsidra_core::Cancel;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

/// Pages past this are not offered: each costs a widget.
pub const MOST: u32 = 1500;
/// Drawn pages kept to each side of the one in view.
const KEEP: i32 = 5;

#[derive(Clone)]
pub struct Pages {
    file: PathBuf,
    tool: PathBuf,
    desk: Arc<Desk>,
    pub count: u32,
    /// Points, of the first page; the others mostly follow it.
    size: (f64, f64),
}

impl Pages {
    pub fn open(file: &Path, desk: Desk, cancel: &Cancel) -> Result<Self, &'static str> {
        const MISSING: &str = "Install poppler (poppler-utils) to see PDF pages here";
        const DAMAGED: &str = "This PDF can't be opened. It may be damaged or need a password.";
        let tool = |name| glib::find_program_in_path(name).ok_or(MISSING);
        let (info, tool) = (tool("pdfinfo")?, tool("pdftoppm")?);
        if !desk.run(&info, &[file.into()], file, &|| cancel.is_cancelled()) {
            return Err(DAMAGED);
        }
        let said = desk.said();
        let line = |name: &str| said.lines().find_map(|l| l.strip_prefix(name)).map(str::trim);
        let count = line("Pages:").and_then(|n| n.parse().ok()).filter(|n| *n > 0).ok_or(DAMAGED)?;
        let mut size = line("Page size:").unwrap_or_default().split(' ').filter_map(|n| n.parse::<f64>().ok()).filter(|n| (1.0..100_000.0).contains(n));
        let size = (size.next().unwrap_or(595.0), size.next().unwrap_or(842.0));
        let turned = matches!(line("Page rot:"), Some("90" | "270"));
        Ok(Pages { file: file.into(), tool, desk: Arc::new(desk), count, size: if turned { (size.1, size.0) } else { size } })
    }

    fn draw(&self, page: u32) -> Option<gdk::Texture> {
        let (name, n) = (format!("page-{page}"), page.to_string());
        let args = ["-png".into(), "-singlefile".into(), "-f".into(), n.clone().into(), "-l".into(), n.into(), "-scale-to".into(), "1500".into(), self.file.clone().into(), self.desk.at(&name).into()];
        if !self.desk.run(&self.tool, &args, &self.file, &|| false) {
            return None;
        }
        let file = self.desk.made(&format!("{name}.png"))?;
        let made = gdk::Texture::from_filename(&file).ok();
        let _ = std::fs::remove_file(file);
        made
    }
}

struct Pager {
    pages: Pages,
    sheets: Vec<gtk::Picture>,
    drawn: RefCell<Vec<bool>>,
    scroller: gtk::ScrolledWindow,
    label: gtk::Label,
    now: Cell<i32>,
    busy: Cell<bool>,
}

/// The pages, and what turns them.
pub fn widget(pages: Pages) -> (gtk::Widget, Rc<dyn Fn(i32)>) {
    let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(14).css_classes(["pages"]).build();
    let shown = pages.count.min(MOST);
    let sheets: Vec<_> = (1..=shown)
        .map(|n| {
            let sheet = gtk::Picture::builder().css_classes(["page"]).build();
            sheet.update_property(&[gtk::accessible::Property::Label(&format!("Page {n}"))]);
            blank(&sheet, &pages);
            column.append(&sheet);
            sheet
        })
        .collect();
    // A picture would shrink to nothing; pages keep the height their width asks for.
    let port = gtk::Viewport::builder().vscroll_policy(gtk::ScrollablePolicy::Natural).child(&adw::Clamp::builder().maximum_size(900).child(&column).build()).build();
    let scroller = gtk::ScrolledWindow::builder().child(&port).vexpand(true).hexpand(true).build();
    let label = gtk::Label::builder().css_classes(["numeric"]).build();
    let pill = gtk::Box::builder().css_classes(["pager"]).halign(gtk::Align::Center).valign(gtk::Align::End).build();
    let over = gtk::Overlay::builder().child(&scroller).build();
    let pager = Rc::new(Pager { drawn: RefCell::new(vec![false; sheets.len()]), pages, sheets, scroller, label, now: Cell::new(-1), busy: Cell::default() });
    let turn: Rc<dyn Fn(i32)> = Rc::new(glib::clone!(#[weak] pager, move |by| pager.turn(by)));
    let button = |icon, name, by| {
        let button = ui::icon_button(icon, name);
        button.connect_clicked(glib::clone!(#[weak] pager, move |_| pager.turn(by)));
        button
    };
    pill.append(&button("go-up-symbolic", "Previous page", -1));
    pill.append(&pager.label);
    pill.append(&button("go-down-symbolic", "Next page", 1));
    if shown > 1 {
        over.add_overlay(&pill);
    }
    let bar = pager.scroller.vadjustment();
    for signal in ["value-changed", "changed"] {
        bar.connect_local(signal, false, glib::clone!(#[weak] pager, #[upgrade_or] None, move |_| {
            pager.look();
            None
        }));
    }
    // The widget owns the pager.
    over.connect_destroy(glib::clone!(#[strong] pager, move |_| _ = &pager));
    (over.upcast(), turn)
}

/// Empty paper of the right shape, so that nothing moves when the page arrives.
fn blank(sheet: &gtk::Picture, pages: &Pages) {
    let k = 1500.0 / pages.size.0.max(pages.size.1);
    sheet.set_paintable(Some(&gdk::Paintable::new_empty((pages.size.0 * k).max(1.0) as i32, (pages.size.1 * k).max(1.0) as i32)));
}

impl Pager {
    /// Which page is in the middle of the screen.
    fn look(self: &Rc<Self>) {
        let middle = self.scroller.height() as f32 * 0.4;
        // Pages are in order, so the first one that ends below the middle is it.
        let below = |s: &gtk::Picture| s.compute_bounds(&self.scroller).is_some_and(|b| b.height() > 0.0 && b.y() + b.height() + 14.0 < middle);
        let at = self.sheets.partition_point(below).min(self.sheets.len() - 1) as i32;
        if self.scroller.height() == 0 || (self.now.replace(at) == at && self.busy.get()) {
            return;
        }
        self.label.set_label(&format!("{} of {}", at + 1, self.pages.count));
        for (i, drawn) in self.drawn.borrow_mut().iter_mut().enumerate() {
            if *drawn && (i as i32 - at).abs() > KEEP {
                *drawn = false;
                blank(&self.sheets[i], &self.pages);
            }
        }
        self.fill();
    }

    /// Draws the nearest missing page, then looks again: by then the reader may be elsewhere.
    fn fill(self: &Rc<Self>) {
        let now = self.now.get();
        let next = [0, 1, -1, 2, -2, 3].iter().map(|d| now + d).find(|i| self.drawn.borrow().get(*i as usize) == Some(&false));
        let Some(next) = next.filter(|_| !self.busy.get()) else { return };
        self.busy.set(true);
        let pages = self.pages.clone();
        let work = gio::spawn_blocking(move || pages.draw(next as u32 + 1));
        glib::spawn_future_local(glib::clone!(#[weak(rename_to = pager)] self, async move {
            let made = work.await.ok().flatten();
            pager.busy.set(false);
            // One that can't be drawn stays blank and is not asked for again.
            pager.drawn.borrow_mut()[next as usize] = true;
            if let Some(texture) = made {
                pager.sheets[next as usize].set_paintable(Some(&texture));
            }
            pager.fill();
        }));
    }

    fn turn(&self, by: i32) {
        let to = (self.now.get().max(0) + by).clamp(0, self.sheets.len() as i32 - 1);
        if let Some(at) = self.sheets[to as usize].compute_bounds(&self.scroller) {
            let bar = self.scroller.vadjustment();
            adw::TimedAnimation::builder()
                .widget(&self.scroller)
                .value_from(bar.value())
                .value_to((bar.value() + at.y() as f64 - 14.0).clamp(0.0, (bar.upper() - bar.page_size()).max(0.0)))
                .duration(220)
                .easing(adw::Easing::EaseOutCubic)
                .target(&adw::PropertyAnimationTarget::new(&bar, "value"))
                .build()
                .play();
        }
    }
}
