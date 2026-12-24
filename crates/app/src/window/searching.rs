//! Searching the folder, and going to what was found.

use std::cell::RefCell;
use std::path::PathBuf;

use objc2::MainThreadOnly;
use objc2::rc::Retained;
use peekabyte_core::tabs::Mode;

use super::Window;
use crate::search_pane::{SearchEvent, SearchPane};

#[derive(Default)]
pub struct Searching {
    /// Exists only while it is on show, because results can take megabytes.
    pub pane: RefCell<Option<Retained<SearchPane>>>,
    query: RefCell<String>,
}

impl Window {
    /// Shows the search in place of the file list, and gives it the keyboard.
    pub fn search_folder(&self) {
        let Some(folder) = self.sidebar.folder() else {
            return self.notify("Open a folder to search in it", None);
        };
        if !self.shows_sidebar() {
            self.toggle_sidebar();
        }
        let selected = self.selected_line();
        let open = self.searching.pane.borrow().clone();
        if let Some(pane) = open {
            let query = selected.unwrap_or_else(|| pane.query());
            return pane.look_for(&query);
        }
        let query = selected.unwrap_or_else(|| self.searching.query.borrow().clone());
        let (own, window) = (self.this.clone(), self.this.clone());
        let unsaved = move || {
            let Some(window) = own.upgrade() else { return Default::default() };
            let tabs = window.tabs.borrow();
            let dirty = tabs.iter().filter(|t| t.is_dirty());
            dirty.filter_map(|t| Some((t.path.clone(), t.file.as_ref()?.buffer.text().to_owned()))).collect()
        };
        let pane = SearchPane::show(self.ns.mtm(), self.sidebar.view(), &folder, &query, unsaved, move |event| {
            let Some(window) = window.upgrade() else { return };
            match event {
                SearchEvent::Open { path, places, index, query, temporary } => window.open_match(path, &places, index, &query, temporary),
                SearchEvent::Close => {
                    window.close_search();
                    window.focus_content();
                }
            }
        });
        *self.searching.pane.borrow_mut() = Some(pane);
    }

    /// Brings the file list back.
    pub fn close_search(&self) {
        let Some(pane) = self.searching.pane.borrow_mut().take() else { return };
        *self.searching.query.borrow_mut() = pane.query();
        pane.close();
        self.unmark();
        crate::memory::release_soon();
    }

    fn open_match(&self, path: PathBuf, places: &[usize], index: usize, query: &str, temporary: bool) {
        self.open(&path, temporary);
        let mode = self.tabs.borrow().active().filter(|t| t.path == path).map(|t| t.mode);
        let Some(mode) = mode else { return };
        let is_page = self.editor.borrow().is_none() && mode == Mode::Rendered;
        self.mark(query, |marks| {
            if is_page { self.md.match_at(places, index, marks) } else { self.raw_match(places[index], marks) }
        });
    }

    /// Which mark is at a place in the raw text, in bytes.
    fn raw_match(&self, place: usize, marks: &[(u32, u32)]) -> Option<usize> {
        let at = self.editor.borrow().as_ref()?.char_at(place);
        let i = marks.partition_point(|m| (m.0 as usize) < at);
        (i < marks.len()).then_some(i)
    }

    pub fn restyle_search(&self) {
        if let Some(pane) = &*self.searching.pane.borrow() {
            pane.restyle();
        }
    }

    #[cfg(feature = "drive")]
    pub fn search_pane(&self) -> Retained<SearchPane> {
        self.searching.pane.borrow().clone().expect("the search is on show")
    }
}
