//! Files that a document names in its text: makes those that are there links,
//! and marks those that are not.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use dispatch2::{DispatchQueue, MainThreadBound};
use objc2::{MainThreadMarker, MainThreadOnly};
use peekabyte_core::refs::{Outcome, Project};

use super::Window;
use crate::md_view::Named;

/// The longest to look through a project, which happens on another thread.
const PATIENCE: Duration = Duration::from_secs(2);
/// Before that, a moment in which the page may be drawn again.
const PAUSE: Duration = Duration::from_millis(60);

#[derive(Default)]
pub struct References {
    /// Counts the times that files were looked for, so that older results are
    /// not used.
    turn: Arc<AtomicUsize>,
    /// What is known about the document on show, so that it looks the same when
    /// it is drawn again.
    known: RefCell<(PathBuf, HashMap<Named, Outcome>)>,
    is_looking: Cell<bool>,
    /// Until when coming back to the window is no reason to look again.
    rests_until: Cell<Option<Instant>>,
}

impl Window {
    /// Looks for the files that the page on show names.
    pub fn check_references(&self) {
        let state = &self.references;
        let turn = state.turn.fetch_add(1, Ordering::Relaxed) + 1;
        let named = self.md.named();
        let document = self.tabs.borrow().active().map(|t| t.path.clone());
        let Some(document) = document.filter(|_| !named.is_empty()) else {
            return state.is_looking.set(false);
        };
        if state.known.borrow().0 == document {
            self.md.show_outcomes(&state.known.borrow().1);
        } else {
            *state.known.borrow_mut() = (document.clone(), HashMap::new());
        }
        state.is_looking.set(true);
        let (folder, latest) = (self.sidebar.folder(), state.turn.clone());
        let window = Arc::new(MainThreadBound::new(self.this.clone(), self.ns.mtm()));
        std::thread::spawn(move || {
            let is_latest = || latest.load(Ordering::Relaxed) == turn;
            let project = Project::of(&document, folder.as_deref(), std::env::home_dir());
            let send = |found: HashMap<Named, Outcome>, is_last: bool, took: Duration| {
                let window = window.clone();
                DispatchQueue::main().exec_async(move || {
                    let mtm = MainThreadMarker::new().expect("the main queue runs on the main thread");
                    if let Some(window) = window.get(mtm).upgrade() {
                        window.found_files(turn, found, is_last, took);
                    }
                });
            };
            // What is nearby shows right away, the rest after going through the
            // whole project.
            let near = look(&project, &named, Duration::ZERO);
            let is_done = named.iter().all(|n| near.get(n).is_some_and(|o| *o != Outcome::Unknown));
            send(near, is_done, Duration::ZERO);
            if !is_done {
                std::thread::sleep(PAUSE);
                if is_latest() {
                    let started = Instant::now();
                    let found = look(&project, &named, PATIENCE);
                    send(found, true, started.elapsed());
                }
            }
        });
    }

    /// The window has the keyboard again. Until now, other programs may have
    /// changed what is there.
    pub fn came_back(&self) {
        let is_soon = self.references.rests_until.get().is_some_and(|t| Instant::now() < t);
        if self.editor.borrow().is_none() && !is_soon {
            self.check_references();
        }
    }

    fn found_files(&self, turn: usize, found: HashMap<Named, Outcome>, is_last: bool, took: Duration) {
        let state = &self.references;
        if state.turn.load(Ordering::Relaxed) != turn {
            return;
        }
        let known = &mut state.known.borrow_mut().1;
        // The first look is quick and leaves things open that are known already.
        known.extend(found.into_iter().filter(|(_, o)| is_last || *o != Outcome::Unknown));
        self.md.show_outcomes(known);
        state.is_looking.set(!is_last);
        // In a large project, going through it takes at most a hundredth of the time.
        state.rests_until.set((took > Duration::from_millis(20)).then(|| Instant::now() + took * 100));
    }

    /// Opens a file at some lines, counted from 1.
    pub(super) fn open_at(&self, path: &Path, lines: Option<(u32, u32)>) {
        self.open(path, false);
        let is_shown = self.tabs.borrow().active().is_some_and(|t| t.path == path);
        let Some(lines) = lines.filter(|_| is_shown) else { return };
        if self.editor.borrow().is_some() {
            return self.mark_lines(lines);
        }
        // A rendered page has no lines, but its parts know their place in the text.
        if let Ok(text) = std::fs::read_to_string(path) {
            let before = text.split_inclusive('\n').take(lines.0 as usize - 1).map(str::len).sum();
            self.md.scroll_to_anchor(before);
        }
    }

    #[cfg(feature = "drive")]
    pub fn is_checking_references(&self) -> bool {
        self.references.is_looking.get()
    }
}

fn look(project: &Project, named: &[Named], patience: Duration) -> HashMap<Named, Outcome> {
    let codes: Vec<_> = named.iter().filter_map(|n| if let Named::Code(r) = n { Some(r.clone()) } else { None }).collect();
    let codes = codes.iter().cloned().zip(project.find(&codes, patience)).map(|(r, o)| (Named::Code(r), o));
    let links = named.iter().filter_map(|n| if let Named::Link(path) = n { Some((n.clone(), project.link(path))) } else { None });
    codes.chain(links).collect()
}
