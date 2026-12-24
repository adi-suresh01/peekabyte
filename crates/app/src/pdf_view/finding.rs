//! Finding text in a PDF.

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use objc2::rc::Weak;
use objc2::{DefinedClass, MainThreadOnly};
use objc2_foundation::{NSPoint, NSRect};
use peekabyte_core::find::{Finder, in_utf16};
use peekabyte_core::page_text::Found;

use super::{PdfEvent, PdfPages, Spot};
use crate::memory::release_soon;
use crate::pdf_text::read_all;

/// More matches than anyone goes through.
pub const MAX_MATCHES: usize = 20_000;

/// Where to go once there are matches.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Go {
    Nowhere,
    /// To the first one from where the search started.
    There,
    /// To the one before that.
    Back,
}

#[derive(Default)]
pub struct Finding {
    query: RefCell<String>,
    /// The text of each page, about 1 MB for 300 pages. Empty unless something is
    /// looked for, and then filled bit by bit.
    texts: RefCell<Vec<Option<Box<str>>>>,
    is_reading: Cell<bool>,
    /// Ends the reading under way.
    stop: RefCell<Arc<AtomicBool>>,
    found: RefCell<Found>,
    /// Where the search starts.
    from: Cell<Option<Spot>>,
    waiting: Cell<Option<Go>>,
    /// How much of the top the find bar hides.
    covered: Cell<f64>,
}

impl Drop for Finding {
    fn drop(&mut self) {
        self.stop.borrow().store(true, Ordering::Relaxed);
    }
}

/// How far a search has come.
pub struct Count {
    /// The match at hand, counted from 1.
    pub number: usize,
    pub total: usize,
    pub is_reading: bool,
    /// Whether any page has text so far.
    pub has_text: bool,
}

impl PdfPages {
    /// The first letter that can be seen.
    fn top_spot(&self) -> Spot {
        let seen = self.visibleRect().origin;
        let (page, _, y) = self.on_page(seen);
        let at = if y <= 0.0 { 0 } else { self.page_text(page).caret(0.0, y) };
        (page as u32, at as u32)
    }

    /// Starts at the selection, or at what is on screen. After the selection to
    /// find the next match, because it is the last one.
    pub(super) fn find_from(&self, is_after: bool) {
        let from = self.selection().map(|(start, end)| if is_after { end } else { start });
        self.ivars().finding.from.set(Some(from.unwrap_or_else(|| self.top_spot())));
    }

    pub(super) fn look_for(&self, query: &str, go: Go, covered: f64) {
        let state = &self.ivars().finding;
        if state.from.get().is_none() {
            self.find_from(false);
        }
        *state.query.borrow_mut() = query.to_owned();
        state.covered.set(covered);
        *state.found.borrow_mut() = Found::default();
        state.waiting.set(Some(go));
        if !query.is_empty() {
            if state.texts.borrow().is_empty() {
                self.read_texts();
            }
            let texts = state.texts.borrow();
            texts.iter().enumerate().for_each(|(page, text)| self.find_in(page, text.as_deref().unwrap_or("")));
        }
        self.settle();
        self.show_marks();
    }

    fn find_in(&self, page: usize, text: &str) {
        let state = &self.ivars().finding;
        let Some(finder) = Finder::new(&state.query.borrow()) else { return };
        let mut found = state.found.borrow_mut();
        let places = finder.all(text, MAX_MATCHES - found.len());
        found.add(page as u32, &in_utf16(text, &places));
    }

    fn read_texts(&self) {
        let state = &self.ivars().finding;
        let count = self.ivars().sizes.len();
        *state.texts.borrow_mut() = vec![None; count];
        state.is_reading.set(true);
        let stop = Arc::new(AtomicBool::new(false));
        *state.stop.borrow_mut() = stop.clone();
        let (pages, first) = (Weak::from(self), state.from.get().map_or(0, |f| f.0 as usize));
        read_all(self.mtm(), self.ivars().path.clone(), count, first, stop, move |new, is_last| {
            let Some(pages) = pages.load() else { return };
            let state = &pages.ivars().finding;
            for (page, text) in new {
                pages.find_in(page, &text);
                state.texts.borrow_mut()[page] = Some(text);
            }
            state.is_reading.set(!is_last);
            pages.settle();
            pages.show_marks();
            if is_last {
                release_soon();
            }
            pages.tell(PdfEvent::Found);
        });
    }

    /// Goes to the match that was asked for as soon as it is known.
    fn settle(&self) {
        let state = &self.ivars().finding;
        let (Some(go), Some(from)) = (state.waiting.get(), state.from.get()) else { return };
        let is_reading = state.is_reading.get();
        let is_there = state.found.borrow_mut().go_from(from.0, from.1);
        if is_reading && (go == Go::Back || !is_there) {
            return;
        }
        state.waiting.set(None);
        if go == Go::Back {
            state.found.borrow_mut().step(-1);
        }
        if go != Go::Nowhere {
            self.reveal();
        }
    }

    pub(super) fn step(&self, by: isize) {
        let state = &self.ivars().finding;
        state.waiting.set(None);
        state.found.borrow_mut().step(by);
        self.reveal();
        self.show_marks();
    }

    /// Where the match at hand is.
    fn place_of_match(&self) -> Option<NSRect> {
        let place = self.ivars().finding.found.borrow().current()?;
        let (page, at) = (place.page as usize, place.at as usize);
        let pieces = self.page_text(page).pieces(at..at + place.len as usize);
        let all = pieces.into_iter().reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])?;
        Some(self.place_of(page, all))
    }

    /// Brings the match at hand into the middle, unless it can be seen already.
    fn reveal(&self) {
        let state = &self.ivars().finding;
        let Some(place) = state.found.borrow().current() else { return };
        // The next search starts here.
        state.from.set(Some((place.page, place.at)));
        let Some(r) = self.place_of_match() else { return };
        let (seen, end) = (self.visibleRect(), r.max());
        let is_high = r.origin.y >= seen.origin.y + state.covered.get() && end.y <= seen.max().y;
        let is_wide = r.origin.x >= seen.origin.x && end.x <= seen.max().x;
        if !is_high || !is_wide {
            let middle = |from: f64, to: f64, room: f64| ((from + to - room) / 2.0).round().max(0.0);
            let y = if is_high { seen.origin.y } else { middle(r.origin.y, end.y, seen.size.height) };
            let x = if is_wide { seen.origin.x } else { middle(r.origin.x, end.x, seen.size.width) };
            self.scrollPoint(NSPoint::new(x, y));
        }
    }

    pub(super) fn found(&self) -> std::cell::Ref<'_, Found> {
        self.ivars().finding.found.borrow()
    }

    pub(super) fn count_found(&self) -> Count {
        let state = &self.ivars().finding;
        let found = state.found.borrow();
        Count {
            number: found.number(),
            total: found.len(),
            is_reading: state.is_reading.get(),
            has_text: state.texts.borrow().iter().flatten().any(|t| !t.trim().is_empty()),
        }
    }

    /// Selects the match at hand and lets go of everything else.
    pub(super) fn end_finding(&self) {
        let state = &self.ivars().finding;
        state.stop.borrow().store(true, Ordering::Relaxed);
        let place = state.found.take().current();
        state.texts.take();
        state.query.take();
        state.is_reading.set(false);
        state.from.set(None);
        state.waiting.set(None);
        if let Some(place) = place {
            self.select(Some(((place.page, place.at), (place.page, place.at + place.len))));
        }
        self.show_marks();
        release_soon();
    }

    #[cfg(feature = "drive")]
    pub(super) fn finding_state(&self, covered: f64) -> serde_json::Value {
        let count = self.count_found();
        let (seen, place) = (self.visibleRect(), self.place_of_match());
        serde_json::json!({
            "total": count.total,
            "current": count.number,
            "is_reading": count.is_reading,
            "page": self.found().current().map(|p| p.page + 1),
            "on_screen": place.map(|r| {
                let (low, high) = (r.origin, r.max());
                low.y >= seen.origin.y + covered && high.y <= seen.max().y && low.x >= seen.origin.x && high.x <= seen.max().x
            }),
        })
    }
}
