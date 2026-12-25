//! Keeps unsaved edits and the session in the app's own folder. Files are
//! written away from the main thread, one after the other.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use dispatch2::{DispatchQueue, DispatchRetained, DispatchTime};
use objc2::MainThreadMarker;
use objc2::runtime::AnyObject;
use objc2_app_kit::NSApplication;
use peekabyte_core::recovery::{Recovered, RecoveryStore};

use crate::AppDelegate;

struct Support {
    dir: PathBuf,
    copies: RecoveryStore,
    queue: DispatchRetained<DispatchQueue>,
}

fn support() -> Option<&'static Support> {
    static SUPPORT: OnceLock<Option<Support>> = OnceLock::new();
    SUPPORT
        .get_or_init(|| {
            // Test runs never touch the folder of the installed app.
            #[cfg(feature = "drive")]
            let dir = std::env::var_os("PEEKABYTE_SUPPORT_DIR").map(PathBuf::from)?;
            #[cfg(not(feature = "drive"))]
            let dir = std::env::home_dir()?.join("Library/Application Support/Peekabyte");
            let copies = RecoveryStore::new(dir.join("unsaved"));
            Some(Support { dir, copies, queue: DispatchQueue::new("peekabyte.support", None) })
        })
        .as_ref()
}

/// The folder of the app, if it has one.
pub fn dir() -> Option<&'static Path> {
    support().map(|s| s.dir.as_path())
}

/// Unsaved edits from a run that ended without asking about them.
pub fn copies() -> Vec<Recovered> {
    support().map_or_else(Vec::new, |s| s.copies.load_all())
}

/// Keeps a copy of unsaved edits. If that fails there is nothing better to do
/// than to try again after the next edit.
pub fn keep(copy: Recovered) {
    if let Some(support) = support() {
        support.queue.exec_async(move || {
            let _ = support.copies.write(&copy);
        });
    }
}

/// Removes the copy for a file.
pub fn forget(path: PathBuf) {
    if let Some(support) = support() {
        support.queue.exec_async(move || {
            let _ = support.copies.remove(&path);
        });
    }
}

/// Does something with the app's folder after what is being written.
pub fn later(work: impl FnOnce(&Path) + Send + 'static) {
    if let Some(support) = support() {
        support.queue.exec_async(move || work(&support.dir));
    }
}

/// The same, and waits for it.
pub fn wait_for<R: Send>(work: impl FnOnce(&Path) -> R + Send) -> Option<R> {
    let support = support()?;
    let mut result = None;
    support.queue.exec_sync(|| result = Some(work(&support.dir)));
    result
}

/// Does something that nobody waits for, one after the other. It does not hold up
/// what is being written.
pub fn in_background(work: impl FnOnce() + Send + 'static) {
    static QUEUE: OnceLock<DispatchRetained<DispatchQueue>> = OnceLock::new();
    QUEUE.get_or_init(|| DispatchQueue::new("peekabyte.background", None)).exec_async(work);
}

/// Waits until everything is written.
pub fn finish() {
    if let Some(support) = support() {
        support.queue.exec_sync(|| {});
    }
}

/// Saves the session in a moment, after tabs or folders have changed.
pub fn session_changed() {
    thread_local!(static WAITING: Cell<bool> = const { Cell::new(false) });
    if support().is_none() || WAITING.replace(true) {
        return;
    }
    let soon = DispatchTime::try_from(Duration::from_secs(1)).unwrap_or(DispatchTime::NOW);
    let _ = DispatchQueue::main().after(soon, || {
        WAITING.set(false);
        with_app(AppDelegate::save_session);
    });
}

/// Runs `action` with the app, on the main thread.
pub fn with_app(action: impl FnOnce(&AppDelegate)) {
    let mtm = MainThreadMarker::new().expect("only used on the main thread");
    let delegate = NSApplication::sharedApplication(mtm).delegate();
    if let Some(app) = delegate.as_ref().and_then(|d| AsRef::<AnyObject>::as_ref(&**d).downcast_ref::<AppDelegate>()) {
        action(app);
    }
}
