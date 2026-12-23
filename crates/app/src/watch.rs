//! Tells the window when files it shows change on disk.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use dispatch2::{DispatchQueue, DispatchTime, MainThreadBound};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};
use objc2::MainThreadMarker;

/// Changes are collected this long, because one save causes several.
const PAUSE: Duration = Duration::from_millis(100);

/// What the window shows. Everything else is ignored where it arrives, so a
/// build running in the same folder costs nothing.
#[derive(Default)]
struct Interest {
    folders: HashSet<PathBuf>,
    files: HashSet<PathBuf>,
    changed: HashSet<PathBuf>,
}

type Handler = Rc<dyn Fn(Vec<PathBuf>)>;

pub struct Watcher {
    interest: Arc<Mutex<Interest>>,
    watcher: Option<RecommendedWatcher>,
    root: Option<PathBuf>,
    /// Folders of tabs from outside the root.
    others: HashSet<PathBuf>,
}

impl Watcher {
    /// `on_change` runs on the main thread, with what changed: files, or
    /// folders whose list of files is different.
    pub fn new(mtm: MainThreadMarker, on_change: impl Fn(Vec<PathBuf>) + 'static) -> Self {
        let interest: Arc<Mutex<Interest>> = Arc::default();
        let handler: Handler = Rc::new(on_change);
        let handler = Arc::new(MainThreadBound::new(handler, mtm));
        let shared = interest.clone();
        // Runs on a thread of the watcher.
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            let Ok(event) = event else { return };
            if matches!(event.kind, EventKind::Access(_)) {
                return;
            }
            let mut interest = lock(&shared);
            let was_empty = interest.changed.is_empty();
            for path in event.paths {
                if let Some(folder) = path.parent().filter(|p| interest.folders.contains(*p)) {
                    let folder = folder.to_owned();
                    interest.changed.insert(folder);
                }
                if interest.files.contains(&path) || interest.folders.contains(&path) {
                    interest.changed.insert(path);
                }
            }
            if was_empty && !interest.changed.is_empty() {
                report_soon(shared.clone(), handler.clone());
            }
        });
        Self { interest, watcher: watcher.ok(), root: None, others: HashSet::new() }
    }

    /// Watches everything in a folder instead of what was watched before.
    pub fn set_root(&mut self, root: &Path) {
        let Some(watcher) = &mut self.watcher else { return };
        if let Some(old) = self.root.take() {
            let _ = watcher.unwatch(&old);
        }
        if watcher.watch(root, RecursiveMode::Recursive).is_ok() {
            self.root = Some(root.to_owned());
        }
    }

    /// Sets which folders and files to report.
    pub fn set_interest(&mut self, folders: HashSet<PathBuf>, files: HashSet<PathBuf>) {
        let is_inside = |p: &Path| self.root.as_ref().is_some_and(|r| p.starts_with(r));
        let others: HashSet<PathBuf> =
            files.iter().filter_map(|f| f.parent()).filter(|p| !is_inside(p)).map(Path::to_owned).collect();
        if let Some(watcher) = self.watcher.as_mut().filter(|_| others != self.others) {
            for gone in self.others.difference(&others) {
                let _ = watcher.unwatch(gone);
            }
            for new in others.difference(&self.others) {
                let _ = watcher.watch(new, RecursiveMode::NonRecursive);
            }
            self.others = others;
        }
        let mut interest = lock(&self.interest);
        interest.folders = folders;
        interest.files = files;
    }
}

fn report_soon(interest: Arc<Mutex<Interest>>, handler: Arc<MainThreadBound<Handler>>) {
    let soon = DispatchTime::try_from(PAUSE).unwrap_or(DispatchTime::NOW);
    let _ = DispatchQueue::main().after(soon, move || {
        let mtm = MainThreadMarker::new().expect("the main queue runs on the main thread");
        let changed = std::mem::take(&mut lock(&interest).changed);
        handler.get(mtm)(changed.into_iter().collect());
    });
}

fn lock(interest: &Mutex<Interest>) -> std::sync::MutexGuard<'_, Interest> {
    // Nothing that holds the lock can stop halfway through a change.
    interest.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The path as the system reports it, without links. Works for deleted files.
pub fn real_path(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| match (path.parent().and_then(|p| p.canonicalize().ok()), path.file_name()) {
        (Some(folder), Some(name)) => folder.join(name),
        _ => path.to_owned(),
    })
}
