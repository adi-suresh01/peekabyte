//! Which files changed since they were last looked at, for all windows. Comparing them
//! happens on another thread.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use dispatch2::{DispatchQueue, DispatchTime};
use objc2::MainThreadMarker;
use peekabyte_core::changes::Prints;
use peekabyte_core::files::FileStamp;
use peekabyte_core::seen::{Now, Seen, SeenFile, compare, forget_prints, move_prints, read_prints, write_prints};

use crate::support;

#[derive(Default)]
struct State {
    /// Read when it is first needed.
    seen: Option<Seen>,
    changed: HashSet<PathBuf>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
    static IS_SAVING: Cell<bool> = const { Cell::new(false) };
    static IS_TELLING: Cell<bool> = const { Cell::new(false) };
}

/// Runs `action` with what is known, unless the app has no folder to keep it in.
fn with<R>(action: impl FnOnce(&mut Seen, &mut HashSet<PathBuf>) -> R) -> Option<R> {
    let dir = support::dir()?;
    STATE.with_borrow_mut(|state| Some(action(state.seen.get_or_insert_with(|| Seen::load(dir)), &mut state.changed)))
}

/// The parts of a document when it was last looked at. `None` if it never was.
pub fn prints(path: &Path) -> Option<Prints> {
    with(|seen, _| seen.get(path).is_some())?.then_some(())?;
    support::wait_for(|dir| read_prints(dir, path))?
}

/// Whether a file is still as it was, going by its date and length.
pub fn is_same(path: &Path) -> bool {
    with(|seen, _| seen.get(path).is_some_and(|f| compare(f) == Now::Same)).unwrap_or(false)
}

/// A file is being looked at, and has this content now. The date is 0 if it is not known.
pub fn look(path: &Path, stamp: FileStamp, date: u64, prints: &Prints) {
    let known = with(|seen, _| seen.get(path).cloned()).flatten();
    if !known.as_ref().is_some_and(|k| k.stamp == stamp && (k.date == date || date == 0)) {
        let forgotten = with(|seen, _| seen.set(SeenFile { path: path.to_owned(), stamp, date })).flatten();
        if let Some(old) = forgotten {
            support::later(move |dir| forget_prints(dir, &old));
        }
        save_soon();
    }
    if known.is_none_or(|k| k.stamp != stamp) {
        let (path, prints) = (path.to_owned(), prints.clone());
        support::later(move |dir| {
            let _ = write_prints(dir, &path, &prints);
        });
    }
    if with(|_, changed| changed.remove(path)) == Some(true) {
        tell();
    }
}

/// Every known file in a folder.
pub fn inside(folder: &Path) -> Vec<PathBuf> {
    with(|seen, _| seen.inside(folder).map(|f| f.path.clone()).collect()).unwrap_or_default()
}

/// Whether a file changed since it was looked at, or for a folder, any file in it.
pub fn is_changed(path: &Path, is_folder: bool) -> bool {
    STATE.with_borrow(|s| if is_folder { s.changed.iter().any(|c| c.starts_with(path)) } else { s.changed.contains(path) })
}

/// Finds out which of these files are different from how they were seen.
pub fn check(paths: &[PathBuf]) {
    check_all(with(|seen, _| paths.iter().filter_map(|p| seen.get(p).cloned()).collect()));
}

/// The same for all files in a folder.
pub fn check_folder(folder: &Path) {
    check_all(with(|seen, _| seen.inside(folder).cloned().collect()));
}

fn check_all(files: Option<Vec<SeenFile>>) {
    let files = files.unwrap_or_default();
    if files.is_empty() {
        return;
    }
    support::in_background(move || {
        let found: Vec<_> = files.into_iter().map(|file| (compare(&file), file)).collect();
        DispatchQueue::main().exec_async(move || checked(found));
    });
}

fn checked(found: Vec<(Now, SeenFile)>) {
    let is_different = with(|seen, changed| {
        let mut is_different = false;
        for (now, file) in found {
            // Most are like this, and looking up each in a long list takes time.
            if now == Now::Same && !changed.contains(&file.path) {
                continue;
            }
            // It may have been looked at in the meantime.
            if seen.get(&file.path) != Some(&file) {
                continue;
            }
            let is_changed = matches!(now, Now::Is(stamp, _) if stamp != file.stamp);
            if let Now::Is(_, date) = now
                && !is_changed
            {
                seen.touch(&file.path, date);
                save_soon();
            }
            is_different |= if is_changed { changed.insert(file.path) } else { changed.remove(&file.path) };
        }
        is_different
    });
    if is_different == Some(true) {
        tell();
    }
}

/// Follows a file or a folder that was renamed in the app.
pub fn moved(from: &Path, to: &Path) {
    let moved = with(|seen, changed| {
        let moved = seen.moved(from, to);
        for (from, to) in &moved {
            if changed.remove(from) {
                changed.insert(to.clone());
            }
        }
        moved
    });
    if let Some(moved) = moved.filter(|m| !m.is_empty()) {
        support::later(move |dir| moved.iter().for_each(|(from, to)| move_prints(dir, from, to)));
        save_soon();
        tell();
    }
}

/// Has the windows show their dots again, after the work under way is done.
fn tell() {
    if !IS_TELLING.replace(true) {
        DispatchQueue::main().exec_async(|| {
            IS_TELLING.set(false);
            support::with_app(|app| app.show_dots());
        });
    }
}

fn save_soon() {
    if IS_SAVING.replace(true) {
        return;
    }
    let soon = DispatchTime::try_from(Duration::from_secs(1)).unwrap_or(DispatchTime::NOW);
    let _ = DispatchQueue::main().after(soon, save);
}

/// Saves the list if that is still to be done.
pub fn save() {
    debug_assert!(MainThreadMarker::new().is_some());
    if IS_SAVING.replace(false)
        && let Some(Some(list)) = with(|seen, _| seen.to_bytes().ok())
    {
        support::later(move |dir| {
            let _ = Seen::write(dir, &list);
        });
    }
}
