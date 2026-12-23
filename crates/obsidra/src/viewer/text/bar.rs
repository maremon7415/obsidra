//! The bar above a log: words that narrow it, levels, and whether the page goes along with what is written.

use super::paper::Paper;
use super::sift::Wanted;
use adw::prelude::*;
use gtk::glib;
use obsidra_core::lang::number;
use obsidra_core::t;
use obsidra_core::text::log::Level;
use std::cell::Cell;
use std::rc::Rc;

pub struct Bar {
    pub widget: gtk::Box,
    /// In place of the page when the filter keeps nothing.
    pub nothing: gtk::Label,
    words: gtk::SearchEntry,
    /// From all lines to errors only.
    levels: [(Option<Level>, gtk::ToggleButton, gtk::Label); 4],
    follow: gtk::ToggleButton,
    /// The filter is new, and the page goes to this place once that was looked at.
    fresh: Cell<Option<u64>>,
    /// How long the file was when the lines were last looked at.
    len: Cell<u64>,
    quiet: Cell<bool>,
}

impl Bar {
    pub fn new() -> Rc<Self> {
        let widget = gtk::Box::builder().spacing(8).css_classes(["log-bar"]).build();
        let words = gtk::SearchEntry::builder().placeholder_text(t!("Filter lines: words, -without, \"a phrase\", /expression/")).hexpand(true).width_request(120).build();
        words.update_property(&[gtk::accessible::Property::Label(t!("Filter lines"))]);
        let group = gtk::Box::builder().css_classes(["linked"]).build();
        let mut first: Option<gtk::ToggleButton> = None;
        let levels = [(None, t!("All"), t!("Every line")), (Some(Level::Info), t!("No debug"), t!("Without lines for debugging")), (Some(Level::Warning), t!("Warnings"), t!("Warnings and errors")), (Some(Level::Error), t!("Errors"), t!("Only errors, and the lines that belong to them"))].map(|(level, name, tip)| {
            let line = gtk::Box::builder().spacing(6).build();
            line.append(&gtk::Label::new(Some(name)));
            let count = gtk::Label::builder().css_classes(["log-count"]).visible(false).build();
            match level {
                Some(Level::Error) => count.add_css_class("error"),
                Some(Level::Warning) => count.add_css_class("warning"),
                _ => {}
            }
            line.append(&count);
            let button = gtk::ToggleButton::builder().child(&line).tooltip_text(tip).focus_on_click(false).active(level.is_none()).build();
            button.set_group(first.as_ref());
            first.get_or_insert_with(|| button.clone());
            group.append(&button);
            (level, button, count)
        });
        let inside = gtk::Box::builder().spacing(6).build();
        inside.append(&gtk::Image::from_icon_name("obsidra-follow-symbolic"));
        inside.append(&gtk::Label::new(Some(t!("Follow"))));
        let follow = gtk::ToggleButton::builder().child(&inside).tooltip_text(t!("Stay at the end while more is written")).focus_on_click(false).build();
        widget.append(&words);
        widget.append(&group);
        widget.append(&follow);
        let nothing = gtk::Label::builder().label(t!("No line fits this filter")).css_classes(["soft"]).visible(false).can_target(false).build();
        Rc::new(Bar { widget, nothing, words, levels, follow, fresh: Cell::new(None), len: Cell::default(), quiet: Cell::default() })
    }

    pub fn connect(self: &Rc<Self>, paper: &Paper) {
        self.words.connect_search_changed(glib::clone!(#[weak(rename_to = bar)] self, #[weak] paper, move |_| bar.filter(&paper)));
        self.words.connect_stop_search(glib::clone!(#[weak] paper, move |e| {
            e.set_text("");
            paper.grab_focus();
        }));
        self.words.connect_activate(glib::clone!(#[weak] paper, move |_| _ = paper.grab_focus()));
        for (_, button, _) in &self.levels {
            button.connect_toggled(glib::clone!(#[weak(rename_to = bar)] self, #[weak] paper, move |b| if b.is_active() { bar.filter(&paper) }));
        }
        self.follow.connect_toggled(glib::clone!(#[weak(rename_to = bar)] self, #[weak] paper, move |b| if !bar.quiet.get() {
            if b.is_active() { paper.jump(u64::MAX) } else { paper.stay() }
        }));
        // Whoever scrolls up wants to read, and whoever goes to the end wants to see what comes.
        paper.up().connect_value_changed(glib::clone!(#[weak(rename_to = bar)] self, #[weak] paper, move |_| {
            glib::idle_add_local_once(move || {
                bar.quiet.set(true);
                bar.follow.set_active(paper.follows());
                bar.quiet.set(false);
            });
        }));
    }

    fn filter(&self, paper: &Paper) {
        let least = self.levels.iter().find(|l| l.1.is_active()).and_then(|l| l.0);
        match Wanted::new(&self.words.text(), least) {
            Ok(wanted) => {
                self.words.remove_css_class("error");
                self.words.set_tooltip_text(None);
                self.fresh.set(Some(if paper.follows() { u64::MAX } else { self.fresh.get().unwrap_or(paper.top_place()) }));
                self.len.set(0);
                paper.pages().filter(wanted);
            }
            Err(why) => {
                self.words.add_css_class("error");
                self.words.set_tooltip_text(Some(&why));
            }
        }
    }

    /// The thread has looked at more lines. `over`: at all there are.
    pub fn sifted(&self, paper: &Paper, over: bool) {
        let Some((counts, on, kept, at)) = paper.pages().sift().map(|s| (s.counts, s.on, s.len(), s.looked_at())) else { return };
        let more = [0, counts[1..].iter().sum(), counts[2], counts[3]];
        for ((level, button, count), n) in self.levels.iter().zip(more) {
            count.set_label(&number(n));
            count.set_visible(n > 0 && *level > Some(Level::Info));
            // Only where there is something to leave out.
            if *level == Some(Level::Info) {
                button.set_visible(counts[0] > 0 || button.is_active());
            }
        }
        self.nothing.set_visible(on && over && kept == 0);
        if self.fresh.get().is_some_and(|place| over || at > place && kept > 0) {
            paper.jump(self.fresh.take().unwrap_or_default());
        } else if on && self.fresh.get().is_none() && kept > 0 {
            paper.more_below(self.len.get());
        }
        self.len.set(paper.pages().len());
    }
}
