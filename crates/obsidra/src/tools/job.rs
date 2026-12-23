//! Archive work in the transfers panel.

use obsidra_core::t;
use crate::transfers;
use crate::window::Window;
use adw::prelude::*;
use obsidra_core::Cancel;
use obsidra_core::archive::OnProgress;
use obsidra_core::ops::{Control, Report, Step, Undo};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

/// Runs `work` as a transfer, then `done` here. `done` is not called for a job that was cancelled.
pub fn start<T: Send + 'static>(window: &Window, title: String, places: String, work: impl FnOnce(&Cancel, OnProgress) -> anyhow::Result<T> + Send + 'static, done: impl FnOnce(&Window, anyhow::Result<T>) + 'static) {
    start_asking(window, title, places, move |cancel, _, tell| work(cancel, tell), done);
}

/// The same for work that may ask what to do about names that are taken.
pub fn start_asking<T: Send + 'static>(window: &Window, title: String, places: String, work: impl FnOnce(&Cancel, &transfers::Ask, OnProgress) -> anyhow::Result<T> + Send + 'static, done: impl FnOnce(&Window, anyhow::Result<T>) + 'static) {
    let run = move |control: &Control, ask: &transfers::Ask| {
        let (seen, total) = (AtomicU64::new(0), AtomicU64::new(0));
        work(control.canceller(), ask, &|p| {
            // Archives count from the start, transfers add up steps.
            let before = total.fetch_max(p.total, Relaxed);
            if p.total > before {
                control.add_total(u64::from(before == 0), p.total - before);
            }
            control.advance(0, p.done.saturating_sub(seen.fetch_max(p.done, Relaxed)));
            control.set_current(Path::new(&p.name));
            // Waits here while paused. A cancel is noticed by the work itself.
            let _ = control.check();
        })
    };
    begin(window, title, places, run, done);
}

/// The same for work that counts its files and bytes itself.
pub fn start_with<T: Send + 'static>(window: &Window, title: String, places: String, work: impl FnOnce(&Control) -> anyhow::Result<T> + Send + 'static, done: impl FnOnce(&Window, anyhow::Result<T>) + 'static) {
    begin(window, title, places, move |control, _| work(control), done);
}

fn begin<T: Send + 'static>(window: &Window, title: String, places: String, work: impl FnOnce(&Control, &transfers::Ask) -> anyhow::Result<T> + Send + 'static, done: impl FnOnce(&Window, anyhow::Result<T>) + 'static) {
    let slot = Arc::new(Mutex::new(None));
    let result = slot.clone();
    let run = move |control: &Control, ask: &transfers::Ask| {
        let out = work(control, ask);
        let cancelled = out.is_err() && control.canceller().is_cancelled();
        *slot.lock().unwrap() = Some(out);
        Report { cancelled, ..Report::default() }
    };
    transfers::run_job(window, title, places, true, run, move |window, report| {
        if report.cancelled {
            return window.toast(t!("Cancelled"));
        }
        // Empty only when the work panicked.
        let out = result.lock().ok().and_then(|mut r| r.take());
        done(window, out.unwrap_or_else(|| Err(anyhow::anyhow!(t!("Obsidra ran into an unexpected problem.")))));
    });
}

/// Lets Ctrl+Z move what a job made to the trash.
pub fn made(window: &Window, label: String, items: &[PathBuf]) {
    transfers::remember(window, Undo { label, steps: items.iter().cloned().map(Step::Made).collect() });
}

pub fn failed(window: &Window, heading: &str, error: &anyhow::Error) {
    let dialog = adw::AlertDialog::new(Some(heading), Some(&format!("{error:#}")));
    dialog.add_response("close", t!("Close"));
    dialog.present(Some(window));
}
