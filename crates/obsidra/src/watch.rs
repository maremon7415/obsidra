//! Watching files and folders. Beginning with it takes as long as the disk or the share needs for an answer, so no
//! window waits for that.

use gtk::prelude::*;
use gtk::{gio, glib};
use obsidra_core::far::is_far;
use std::path::PathBuf;
use std::sync::{LazyLock, mpsc};

struct Sent(gio::FileMonitor);
// SAFETY: made on a worker, given away once and used on the interface thread from then on. GObject counts atomically.
unsafe impl Send for Sent {}

type Work = Box<dyn FnOnce() + Send>;

/// Shares have a thread that stays: the desktop's own ones talk over a connection that ends with the thread it began on.
static FAR: LazyLock<mpsc::Sender<Work>> = LazyLock::new(|| {
    let (send, work) = mpsc::channel::<Work>();
    _ = std::thread::Builder::new().name("watch".into()).spawn(move || work.into_iter().for_each(|w| w()));
    send
});

/// What of these can be watched. Changes are told on the interface thread.
pub async fn folders(paths: Vec<PathBuf>, far: bool) -> Vec<(PathBuf, gio::FileMonitor)> {
    all(paths, far, |f| f.monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)).await
}

pub async fn folder(path: PathBuf) -> Option<gio::FileMonitor> {
    let (path, far) = asked(path).await?;
    folders(vec![path], far).await.pop().map(|m| m.1)
}

pub async fn file(path: PathBuf) -> Option<gio::FileMonitor> {
    let (path, far) = asked(path).await?;
    all(vec![path], far, |f| f.monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)).await.pop().map(|m| m.1)
}

async fn asked(path: PathBuf) -> Option<(PathBuf, bool)> {
    gio::spawn_blocking(move || {
        let far = is_far(&path);
        (path, far)
    }).await.ok()
}

async fn all(paths: Vec<PathBuf>, far: bool, begin: fn(&gio::File) -> Result<gio::FileMonitor, glib::Error>) -> Vec<(PathBuf, gio::FileMonitor)> {
    if paths.is_empty() {
        return vec![];
    }
    let (send, made) = async_channel::bounded(1);
    let work = move || {
        let made: Vec<_> = paths.into_iter().filter_map(|p| Some((begin(&gio::File::for_path(&p)).ok().map(Sent)?, p))).collect();
        _ = send.send_blocking(made);
    };
    if far { _ = FAR.send(Box::new(work)) } else { drop(gio::spawn_blocking(work)) }
    made.recv().await.unwrap_or_default().into_iter().map(|(monitor, path)| (path, monitor.0)).collect()
}
