//! Which files are open, in what order, and which one is showing.

use std::path::{Path, PathBuf};

use crate::files::{Eol, FileStamp};
use crate::text::TextBuffer;

pub type TabId = u64;

/// How many closed tabs can be brought back.
const CLOSED_LIMIT: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Rendered,
    Raw,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tab {
    pub id: TabId,
    pub path: PathBuf,
    /// Opened by a single click; the next single click reuses it.
    pub temporary: bool,
    pub mode: Mode,
    /// Byte offset in the source of whatever is at the top of the view.
    pub anchor: usize,
    /// The file no longer exists on disk.
    pub deleted: bool,
    /// The text, while it is edited or has undo history.
    pub file: Option<OpenFile>,
}

impl Tab {
    pub fn is_dirty(&self) -> bool {
        self.file.as_ref().is_some_and(|f| f.buffer.is_dirty())
    }

    /// Frees the text if the file on disk has the same and there is nothing to
    /// undo. Text that is on screen to be edited has to stay.
    pub fn free_text(&mut self) {
        self.file.take_if(|f| !f.buffer.is_dirty() && !f.buffer.has_history());
    }
}

/// A text file in memory, and how it is stored on disk.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenFile {
    pub buffer: TextBuffer,
    pub eol: Eol,
    pub bom: bool,
    /// The content on disk when it was loaded or saved.
    pub stamp: FileStamp,
}

#[derive(Debug, Default)]
pub struct Tabs {
    list: Vec<Tab>,
    /// Every open tab, most recently shown last. The last one is active.
    recent: Vec<TabId>,
    /// Closed tabs and where they were, most recently closed last.
    closed: Vec<(usize, Tab)>,
    last_id: TabId,
}

impl Tabs {
    pub fn new() -> Self {
        Self::default()
    }

    /// Shows `path`, reusing its tab if it has one.
    pub fn open(&mut self, path: &Path, temporary: bool) -> TabId {
        if let Some(tab) = self.list.iter_mut().find(|t| t.path == path) {
            tab.temporary &= temporary;
            let id = tab.id;
            self.activate(id);
            return id;
        }
        self.last_id += 1;
        let id = self.last_id;
        let tab =
            Tab { id, path: path.to_owned(), temporary, mode: Mode::Rendered, anchor: 0, deleted: false, file: None };
        let reused = if temporary { self.list.iter().position(|t| t.temporary) } else { None };
        if let Some(i) = reused {
            let old = std::mem::replace(&mut self.list[i], tab);
            self.recent.retain(|&r| r != old.id);
        } else {
            let at = self.active().and_then(|a| self.index(a.id)).map_or(self.list.len(), |i| i + 1);
            self.list.insert(at, tab);
        }
        self.recent.push(id);
        id
    }

    pub fn activate(&mut self, id: TabId) {
        if self.index(id).is_some() {
            self.recent.retain(|&r| r != id);
            self.recent.push(id);
        }
    }

    /// Stops the tab from being reused by the next single click.
    pub fn keep(&mut self, id: TabId) {
        if let Some(i) = self.index(id) {
            self.list[i].temporary = false;
        }
    }

    /// Closes a tab. The most recently shown one left becomes active.
    pub fn close(&mut self, id: TabId) -> Option<Tab> {
        let i = self.index(id)?;
        let tab = self.list.remove(i);
        self.recent.retain(|&r| r != id);
        // Its text and undo history end here.
        self.closed.push((i, Tab { file: None, ..tab.clone() }));
        if self.closed.len() > CLOSED_LIMIT {
            self.closed.remove(0);
        }
        Some(tab)
    }

    pub fn reopen_closed(&mut self) -> Option<TabId> {
        while let Some((at, tab)) = self.closed.pop() {
            if self.list.iter().all(|t| t.path != tab.path) {
                let id = tab.id;
                self.list.insert(at.min(self.list.len()), tab);
                self.recent.push(id);
                return Some(id);
            }
        }
        None
    }

    /// Updates paths after a file or folder has moved.
    pub fn moved(&mut self, from: &Path, to: &Path) {
        for tab in self.list.iter_mut().chain(self.closed.iter_mut().map(|(_, tab)| tab)) {
            if let Ok(rest) = tab.path.strip_prefix(from) {
                tab.path = if rest.as_os_str().is_empty() { to.to_owned() } else { to.join(rest) };
            }
        }
    }

    /// Moves `by` tabs to the right, wrapping around at the ends.
    pub fn step(&mut self, by: isize) {
        let Some(i) = self.active().and_then(|a| self.index(a.id)) else { return };
        let to = (i as isize + by).rem_euclid(self.list.len() as isize) as usize;
        self.activate(self.list[to].id);
    }

    pub fn active(&self) -> Option<&Tab> {
        self.list.get(self.index(*self.recent.last()?)?)
    }

    pub fn active_mut(&mut self) -> Option<&mut Tab> {
        let i = self.index(*self.recent.last()?)?;
        self.list.get_mut(i)
    }

    pub fn get_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        let i = self.index(id)?;
        self.list.get_mut(i)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Tab> {
        self.list.iter()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Tab> {
        self.list.iter_mut()
    }

    /// The file name, plus its folder when another open file has the same name.
    pub fn label(&self, tab: &Tab) -> (String, Option<String>) {
        let name = tab.path.file_name();
        let shared = self.list.iter().any(|t| t.id != tab.id && t.path.file_name() == name);
        let folder = tab.path.parent().and_then(Path::file_name).filter(|_| shared);
        let text = |s: &std::ffi::OsStr| s.to_string_lossy().into_owned();
        (name.map(text).unwrap_or_default(), folder.map(text))
    }

    fn index(&self, id: TabId) -> Option<usize> {
        self.list.iter().position(|t| t.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(t: &Tabs) -> Vec<String> {
        t.iter().map(|tab| tab.path.display().to_string()).collect()
    }

    fn open(t: &mut Tabs, path: &str, temporary: bool) -> TabId {
        t.open(Path::new(path), temporary)
    }

    #[test]
    fn temporary_tab_is_reused() {
        let mut t = Tabs::new();
        open(&mut t, "a", true);
        open(&mut t, "b", true);
        assert_eq!(paths(&t), ["b"]);
    }

    #[test]
    fn kept_tab_is_not_replaced() {
        let mut t = Tabs::new();
        let a = open(&mut t, "a", true);
        t.keep(a);
        open(&mut t, "b", true);
        assert_eq!(paths(&t), ["a", "b"]);
    }

    #[test]
    fn opening_an_open_file_activates_it() {
        let mut t = Tabs::new();
        let a = open(&mut t, "a", false);
        open(&mut t, "b", false);
        assert_eq!(open(&mut t, "a", true), a);
        assert_eq!(t.iter().count(), 2);
        assert!(!t.active().unwrap().temporary);
    }

    #[test]
    fn opening_a_temporary_tab_for_good_keeps_it() {
        let mut t = Tabs::new();
        open(&mut t, "a", true);
        open(&mut t, "a", false);
        assert!(!t.active().unwrap().temporary);
    }

    #[test]
    fn new_tabs_open_next_to_the_active_one() {
        let mut t = Tabs::new();
        let a = open(&mut t, "a", false);
        open(&mut t, "b", false);
        t.activate(a);
        open(&mut t, "c", false);
        assert_eq!(paths(&t), ["a", "c", "b"]);
    }

    #[test]
    fn closing_returns_to_most_recent_and_reopen_restores() {
        let mut t = Tabs::new();
        let a = open(&mut t, "a", false);
        open(&mut t, "b", false);
        let c = open(&mut t, "c", false);
        t.activate(a);
        t.activate(c);
        t.close(c);
        assert_eq!(t.active().unwrap().path, Path::new("a"));
        t.reopen_closed();
        assert_eq!(t.active().unwrap().path, Path::new("c"));
        assert_eq!(paths(&t), ["a", "b", "c"]);
    }

    #[test]
    fn reopening_skips_files_that_are_open_again() {
        let mut t = Tabs::new();
        let a = open(&mut t, "a", false);
        t.close(a);
        open(&mut t, "a", false);
        assert_eq!(t.reopen_closed(), None);
        assert_eq!(paths(&t), ["a"]);
    }

    #[test]
    fn stepping_wraps_around() {
        let mut t = Tabs::new();
        open(&mut t, "a", false);
        open(&mut t, "b", false);
        t.step(1);
        assert_eq!(t.active().unwrap().path, Path::new("a"));
        t.step(-1);
        assert_eq!(t.active().unwrap().path, Path::new("b"));
        Tabs::new().step(1);
    }

    #[test]
    fn same_names_get_a_folder_hint() {
        let mut t = Tabs::new();
        open(&mut t, "x/README.md", false);
        open(&mut t, "y/README.md", false);
        open(&mut t, "y/other.md", false);
        let labels: Vec<_> = t.iter().map(|tab| t.label(tab)).collect();
        assert_eq!(
            labels,
            [
                ("README.md".into(), Some("x".into())),
                ("README.md".into(), Some("y".into())),
                ("other.md".into(), None)
            ]
        );
    }

    #[test]
    fn tabs_follow_files_that_move() {
        let mut tabs = Tabs::new();
        for path in ["/x/a.md", "/x/dir/b.md", "/x/dir2/c.md"] {
            tabs.open(Path::new(path), false);
        }
        tabs.moved(Path::new("/x/dir"), Path::new("/x/new"));
        tabs.moved(Path::new("/x/a.md"), Path::new("/x/z.md"));
        let paths: Vec<_> = tabs.iter().map(|t| t.path.to_str().unwrap()).collect();
        assert_eq!(paths, ["/x/z.md", "/x/new/b.md", "/x/dir2/c.md"]);
    }
}
