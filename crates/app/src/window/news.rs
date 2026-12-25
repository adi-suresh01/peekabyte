//! What is new in the file on show since someone last looked at it. They look while
//! the window has the keyboard.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use peekabyte_core::changes::{Part, Prints, Reading, prints};
use peekabyte_core::files::{self, FileStamp};
use peekabyte_core::kind::FileKind;
use peekabyte_core::markdown;
use peekabyte_core::tabs::TabId;

use super::{Window, kind_by_name};
use crate::seen;
use crate::watch::real_path;

#[derive(Default)]
pub struct News {
    /// What they know of each open file that was shown.
    readings: RefCell<HashMap<TabId, Reading>>,
    shown: RefCell<Option<Shown>>,
    /// Whether they are away. Test windows never have the keyboard, so there it only
    /// changes when a script says so.
    pub is_away: Cell<bool>,
    /// The tab whose content they are looking at.
    watched: Cell<Option<TabId>>,
    /// Something changed that they have not been told about.
    is_untold: Cell<bool>,
}

/// The content on show.
struct Shown {
    id: TabId,
    path: PathBuf,
    prints: Prints,
    /// How the file is on disk, and since when. `None` if these are unsaved edits.
    file: Option<(FileStamp, u64)>,
}

impl Window {
    /// The active tab has this content now. `is_own` says that they wrote it themselves.
    pub(super) fn arrived(&self, parts: &[Part], file: Option<(FileStamp, u64)>, is_own: bool) {
        let Some((id, path)) = self.tabs.borrow().active().map(|t| (t.id, real_path(&t.path))) else { return };
        let prints = prints(parts);
        {
            let mut readings = self.news.readings.borrow_mut();
            let reading = readings.entry(id).or_insert_with(|| Reading::new(seen::prints(&path).unwrap_or_else(|| prints.clone())));
            if is_own {
                reading.edit(&prints);
            } else {
                reading.load(&prints, self.news.watched.get() == Some(id));
            }
        }
        *self.news.shown.borrow_mut() = Some(Shown { id, path, prints, file });
        if !self.news.is_away.get() {
            self.look_at_it();
        }
    }

    /// The same for a file that has no parts, such as an image.
    pub(super) fn arrived_whole(&self, path: &Path) {
        let path = real_path(path);
        // Large files take a moment to read.
        if !seen::is_same(&path) {
            let date = peekabyte_core::seen::date(&path);
            self.arrived(&[], files::stamp(&path).ok().map(|s| (s, date)), false);
        }
    }

    /// They see what is on show.
    fn look_at_it(&self) {
        let shown = self.news.shown.borrow();
        let Some(shown) = shown.as_ref().filter(|s| Some(s.id) == self.shown.get()) else { return };
        if let Some(reading) = self.news.readings.borrow_mut().get_mut(&shown.id) {
            let was_watching = self.news.watched.replace(Some(shown.id)) == Some(shown.id);
            let is_news = reading.look(&shown.prints);
            self.news.is_untold.set(is_news && !was_watching);
        }
        if let Some((stamp, date)) = shown.file {
            seen::look(&shown.path, stamp, date, &shown.prints);
        }
    }

    /// The window has the keyboard.
    pub fn is_back(&self) {
        self.news.is_away.set(false);
        self.look_at_it();
        self.tell_news();
        self.came_back();
    }

    pub fn went_away(&self) {
        self.news.is_away.set(true);
        self.look_away();
    }

    /// They stop looking at the content that was on show.
    pub(super) fn look_away(&self) {
        self.news.watched.set(None);
    }

    /// Marks what is new on the page that is on show.
    pub(super) fn mark_news(&self, parts: &[Part]) {
        let id = self.tabs.borrow().active().map(|t| t.id);
        let news = id.and_then(|id| self.news.readings.borrow().get(&id).map(|r| r.news(parts)));
        self.md.show_news(&news.unwrap_or_default());
        self.tell_news();
    }

    /// Says how much is new on the page, once.
    fn tell_news(&self) {
        if self.editor.borrow().is_some() || self.image.borrow().is_some() || self.pdf.borrow().is_some() || !self.news.is_untold.replace(false) {
            return;
        }
        match self.md.layout().bars().len() {
            0 => {
                let shown = self.news.shown.borrow();
                let readings = self.news.readings.borrow();
                if shown.as_ref().is_some_and(|s| readings.get(&s.id).is_some_and(|r| r.has_lost(&s.prints))) {
                    self.notify("Some text was removed since you last looked", None);
                }
            }
            1 => self.notify("1 change since you last looked. \u{2325}\u{2318}\u{2193} goes there.", None),
            n => self.notify(&format!("{n} changes since you last looked. \u{2325}\u{2318}\u{2193} goes to the next."), None),
        }
    }

    /// They saved this file, which now has the text they wrote.
    pub(super) fn wrote(&self, id: TabId, path: &Path, text: &str, stamp: FileStamp) {
        let parts = if kind_by_name(path) == FileKind::Markdown { peekabyte_core::changes::parts(&markdown::parse(text)) } else { Vec::new() };
        let prints = prints(&parts);
        if let Some(reading) = self.news.readings.borrow_mut().get_mut(&id) {
            reading.edit(&prints);
        }
        // The date is left open, because the file could be written again before it is asked for.
        seen::look(&real_path(path), stamp, 0, &prints);
        if let Some(shown) = self.news.shown.borrow_mut().as_mut().filter(|s| s.id == id) {
            (shown.prints, shown.file) = (prints, Some((stamp, 0)));
        }
    }

    /// Forgets what is known about tabs that are closed.
    pub(super) fn forget_readings(&self) {
        let tabs = self.tabs.borrow();
        self.news.readings.borrow_mut().retain(|id, _| tabs.iter().any(|t| t.id == *id));
    }

    /// Goes to the next change on the page, or to the one before.
    pub fn step_change(&self, by: isize) {
        self.md.step_news(by);
    }

    pub fn show_dots(&self) {
        self.sidebar.show_dots();
    }
}
