//! Finding text in the file on show.

use std::cell::{Cell, RefCell};

use objc2::{MainThreadOnly, Message};
use objc2::rc::Retained;
use objc2_app_kit::NSTextView;
use objc2_foundation::NSRange;
use peekabyte_core::find::{Finder, in_utf16};
use peekabyte_core::lines::Lines;

use super::Window;
use crate::find_bar::{FindBar, FindEvent};
use crate::layout::TextLayout;
use crate::page::{reveal, top_char};
use crate::pdf_view::{self, Go, PdfEvent};
use crate::tabbar;

/// More matches than anyone goes through.
const MAX_MATCHES: usize = 20_000;

#[derive(Default)]
pub struct Finding {
    bar: RefCell<Option<Retained<FindBar>>>,
    /// What was looked for last, also after the bar has closed.
    query: RefCell<String>,
    /// Where to look from, in UTF-16 units.
    origin: Cell<usize>,
    /// Matches are marked without the bar, because a search led here.
    is_marked: Cell<bool>,
    /// Lines that are marked because a link led here. They have nothing to do
    /// with what was looked for.
    lines: Cell<Option<(u32, u32)>>,
}

#[cfg(feature = "drive")]
impl Finding {
    pub fn has_focus(&self) -> bool {
        self.bar.borrow().as_ref().is_some_and(|b| b.has_focus())
    }
}

impl Window {
    /// The text on show and what lays it out. `None` for an image or a PDF.
    fn searchable(&self) -> Option<(Retained<NSTextView>, Retained<TextLayout>)> {
        if self.image.borrow().is_some() || self.pdf.borrow().is_some() {
            return None;
        }
        Some(match &*self.editor.borrow() {
            Some(editor) => (editor.text_view().retain().into_super(), editor.layout().retain()),
            None => (self.md.page().retain().into_super(), self.md.layout().retain()),
        })
    }

    /// Opens the bar, or gives it the keyboard if it is open.
    pub fn find(&self, replace: bool) {
        self.finding.lines.set(None);
        self.close_diagram();
        let replaces = replace && self.editor.borrow().as_ref().is_some_and(|e| e.text_view().isEditable());
        let open = self.finding.bar.borrow().clone();
        // What is selected is likely what to look for.
        let selected = if open.as_ref().is_some_and(|b| b.has_focus()) { None } else { self.selected_line() };
        if let Some(pdf) = &*self.pdf.borrow() {
            pdf.find_from(false);
        } else if let Some((view, _)) = self.searchable() {
            let range = view.selectedRange();
            let is_place = range.length > 0 || self.editor.borrow().is_some();
            self.finding.origin.set(if is_place { range.location } else { top_char(&view).unwrap_or(0) });
        }
        let bar = match open {
            Some(bar) if bar.replaces() || !replaces => bar,
            old => {
                let query = old.map(|b| {
                    b.removeFromSuperview();
                    b.query()
                });
                let Some(content) = (unsafe { self.md.view().superview() }) else { return };
                let window = self.this.clone();
                let bar = FindBar::show(self.ns.mtm(), &content, tabbar::HEIGHT, replaces, move |event| {
                    if let Some(window) = window.upgrade() {
                        window.found(event);
                    }
                });
                bar.set_query(&query.unwrap_or_else(|| self.finding.query.borrow().clone()));
                *self.finding.bar.borrow_mut() = Some(bar.clone());
                bar
            }
        };
        if let Some(selected) = selected {
            bar.set_query(&selected);
        }
        bar.focus();
        self.look(true);
    }

    /// The selected text, if it is short and within one line.
    pub fn selected_line(&self) -> Option<String> {
        let text = if let Some(pdf) = &*self.pdf.borrow() {
            pdf.short_selection(200)?
        } else {
            let (view, _) = self.searchable()?;
            let range = view.selectedRange();
            (1..=200).contains(&range.length).then(|| view.string().substringWithRange(range).to_string())?
        };
        (!text.contains(['\n', '\r', '\u{fffc}'])).then_some(text)
    }

    fn found(&self, event: FindEvent) {
        match event {
            FindEvent::Changed => self.look(true),
            FindEvent::Step(by) => self.find_step(by),
            FindEvent::Replace => self.replace(),
            FindEvent::ReplaceAll => self.replace_all(),
            FindEvent::Close => self.close_find(),
        }
    }

    /// Finds the matches in the text on show. With `reveal`, goes to the first
    /// one from where the search started.
    fn look(&self, go: bool) {
        let bar = self.finding.bar.borrow().clone();
        if let Some(bar) = &bar {
            *self.finding.query.borrow_mut() = bar.query();
        }
        if bar.is_none() && let Some(lines) = self.finding.lines.get() {
            return self.show_lines(lines, go);
        }
        if self.pdf.borrow().is_some() {
            return self.look_in_pdf(if go { Go::There } else { Go::Nowhere });
        }
        let found = self.searchable().map(|(view, layout)| {
            let marks = self.matches(&view);
            layout.set_marks(marks, 0);
            layout.set_current(layout.mark_from(self.finding.origin.get()));
            view.setNeedsDisplay(true);
            if go && let Some(mark) = layout.mark(layout.current()) {
                self.show_mark(&view, mark);
            }
        });
        if bar.is_some() || found.is_none() {
            self.update_count();
        }
    }

    fn look_in_pdf(&self, go: Go) {
        if let Some(pdf) = self.pdf.borrow().as_ref().filter(|_| self.finding.bar.borrow().is_some()) {
            pdf.look_for(&self.finding.query.borrow(), go, self.covered());
        }
        self.update_count();
    }

    /// Something happened in the PDF on show.
    pub(super) fn pdf_event(&self, event: PdfEvent) {
        match event {
            PdfEvent::Link(link) => self.follow(&link),
            PdfEvent::Found => self.update_count(),
            PdfEvent::Notice(text) => self.notify(text, None),
        }
    }

    /// How much of the top of the content the bar hides.
    fn covered(&self) -> f64 {
        self.finding.bar.borrow().as_ref().map_or(0.0, |b| b.frame().size.height + 8.0)
    }

    fn matches(&self, view: &NSTextView) -> Vec<(u32, u32)> {
        let Some(finder) = Finder::new(&self.finding.query.borrow()) else { return Vec::new() };
        let find = |text: &str| in_utf16(text, &finder.all(text, MAX_MATCHES));
        let tabs = self.tabs.borrow();
        let own = tabs.active().and_then(|t| t.file.as_ref()).filter(|_| self.editor.borrow().is_some());
        // Raw text is in memory already.
        own.map_or_else(|| find(&view.string().to_string()), |file| find(file.buffer.text()))
    }

    fn show_mark(&self, view: &NSTextView, mark: (u32, u32)) {
        reveal(view, mark, self.covered());
    }

    fn update_count(&self) {
        let Some(bar) = &*self.finding.bar.borrow() else { return };
        if let Some(pdf) = &*self.pdf.borrow() {
            let count = pdf.count_found();
            let more = if count.is_reading || count.total == pdf_view::MAX_MATCHES { "+" } else { "" };
            return match count.total {
                0 if self.finding.query.borrow().is_empty() => bar.set_count("", false),
                0 if count.is_reading => bar.set_count("Searching\u{2026}", false),
                0 => bar.set_count(if count.has_text { "No results" } else { "No text" }, true),
                total => bar.set_count(&format!("{} of {total}{more}", count.number), false),
            };
        }
        let (current, total) = self.searchable().map_or((0, 0), |(_, l)| (l.current() + 1, l.marks()));
        let more = if total == MAX_MATCHES { "+" } else { "" };
        match total {
            0 if self.finding.query.borrow().is_empty() => bar.set_count("", false),
            0 => bar.set_count("No results", true),
            _ => bar.set_count(&format!("{current} of {total}{more}"), false),
        }
    }

    /// Goes to the next match, or to the one before.
    pub fn find_step(&self, by: isize) {
        self.finding.lines.set(None);
        if self.finding.query.borrow().is_empty() {
            return self.find(false);
        }
        let is_open = self.finding.bar.borrow().is_some();
        if self.pdf.borrow().is_some() {
            if !is_open {
                // The text is gone, so this is a new search.
                self.find(false);
                self.pdf.borrow().iter().for_each(|p| p.find_from(by > 0));
                return self.look_in_pdf(if by > 0 { Go::There } else { Go::Back });
            }
            self.pdf.borrow().iter().for_each(|p| p.step(by));
            return self.update_count();
        }
        let Some((view, layout)) = self.searchable() else { return };
        if !is_open {
            // The match selected last is the one to go on from.
            self.finding.origin.set(view.selectedRange().location);
            self.look(false);
        }
        let total = layout.marks() as isize;
        if total == 0 {
            return self.clear_marks();
        }
        let at = layout.current() as isize;
        // Without the bar, the cursor may be between two matches.
        let is_between = !is_open && layout.mark(at as usize).is_some_and(|m| m.0 as usize != self.finding.origin.get());
        let by = if is_between && by > 0 { 0 } else { by };
        layout.set_current((at + by).rem_euclid(total) as usize);
        let mark = layout.mark(layout.current()).expect("there are matches");
        self.finding.origin.set(mark.0 as usize);
        view.setNeedsDisplay(true);
        self.show_mark(&view, mark);
        if is_open {
            self.update_count();
        } else {
            view.setSelectedRange(NSRange::new(mark.0 as usize, mark.1 as usize));
            self.clear_marks();
        }
    }

    /// Marks what was searched for, and goes to the match that `choose` picks.
    pub fn mark(&self, query: &str, choose: impl FnOnce(&[(u32, u32)]) -> Option<usize>) {
        if let Some(bar) = &*self.finding.bar.borrow() {
            bar.set_query(query);
        }
        *self.finding.query.borrow_mut() = query.to_owned();
        self.finding.lines.set(None);
        self.finding.is_marked.set(true);
        self.look(false);
        let Some((view, layout)) = self.searchable() else { return };
        let marks: Vec<_> = (0..layout.marks()).filter_map(|i| layout.mark(i)).collect();
        if let Some(i) = choose(&marks) {
            layout.set_current(i);
            self.finding.origin.set(marks[i].0 as usize);
            self.show_mark(&view, marks[i]);
        }
        self.update_count();
    }

    /// Marks some lines of raw text, counted from 1, and goes there.
    pub(super) fn mark_lines(&self, lines: (u32, u32)) {
        self.finding.is_marked.set(true);
        self.finding.lines.set(Some(lines));
        self.show_lines(lines, true);
    }

    fn show_lines(&self, (from, to): (u32, u32), go: bool) {
        let Some((view, layout)) = self.searchable().filter(|_| self.editor.borrow().is_some()) else { return };
        let lines = Lines::new(&view.string().to_string());
        // The text can be shorter than it was when it was named.
        let last = lines.count() - 1;
        let (from, to) = ((from as usize - 1).min(last), (to as usize - 1).min(last));
        let start = lines.start(from).unwrap_or(0);
        // With the break at the end, the mark goes all the way across.
        let end = lines.start(to + 1).unwrap_or(view.string().length());
        let piece = (start as u32, (end - start) as u32);
        // None of them is a match that find is at, so all have the quiet color.
        layout.set_marks(vec![piece], 1);
        view.setNeedsDisplay(true);
        if go {
            // The start counts if they do not all fit.
            self.show_mark(&view, (piece.0, piece.1.min(1)));
        }
    }

    /// Takes the marks of a search away.
    pub fn unmark(&self) {
        self.finding.lines.set(None);
        if self.finding.is_marked.replace(false) && self.finding.bar.borrow().is_none() {
            self.clear_marks();
        }
    }

    fn clear_marks(&self) {
        if let Some((view, layout)) = self.searchable().filter(|(_, l)| l.marks() > 0) {
            layout.set_marks(Vec::new(), 0);
            view.setNeedsDisplay(true);
        }
    }

    /// Closes the bar and selects the match it was at.
    pub fn close_find(&self) {
        let Some(bar) = self.finding.bar.borrow_mut().take() else { return };
        if let Some(pdf) = &*self.pdf.borrow() {
            pdf.end_finding();
        }
        if let Some((view, layout)) = self.searchable()
            && let Some(mark) = layout.mark(layout.current())
        {
            view.setSelectedRange(NSRange::new(mark.0 as usize, mark.1 as usize));
        }
        self.finding.is_marked.set(false);
        self.clear_marks();
        self.focus_content();
        bar.removeFromSuperview();
    }

    /// Looks again after the content has changed, without going anywhere.
    pub fn look_again(&self) {
        if self.finding.bar.borrow().is_some() || self.finding.is_marked.get() {
            self.look(false);
        }
    }

    /// Looks again in other content, from what is at its top.
    pub fn look_elsewhere(&self) {
        self.unmark();
        self.finding.origin.set(self.searchable().and_then(|(view, _)| top_char(&view)).unwrap_or(0));
        self.look_again();
    }

    fn replacement(&self) -> Option<String> {
        self.finding.bar.borrow().as_ref().filter(|b| b.replaces()).map(|b| b.replacement())
    }

    /// Replaces the match at hand and goes to the next.
    fn replace(&self) {
        let (Some(new), Some((_, layout))) = (self.replacement(), self.searchable()) else { return };
        let Some(mark) = layout.mark(layout.current()) else { return };
        // The next search starts after the new text, which may contain the query.
        self.finding.origin.set(mark.0 as usize + new.encode_utf16().count());
        self.put(mark.0 as usize, mark.1 as usize, &new);
        self.look(true);
    }

    /// Replaces everything in one step, so that one undo brings it back.
    fn replace_all(&self) {
        let (Some(new), Some((view, layout))) = (self.replacement(), self.searchable()) else { return };
        let marks: Vec<_> = (0..layout.marks()).filter_map(|i| layout.mark(i)).collect();
        let (Some(first), Some(last)) = (marks.first(), marks.last()) else { return };
        let (start, end) = (first.0 as usize, (last.0 + last.1) as usize);
        let text = view.string();
        let piece = |from: usize, to: usize| text.substringWithRange(NSRange::new(from, to - from)).to_string();
        let mut out = String::new();
        let mut at = start;
        for (mark, len) in marks {
            out += &piece(at, mark as usize);
            out += &new;
            at = (mark + len) as usize;
        }
        self.finding.origin.set(start);
        self.put(start, end - start, &out);
        self.look(false);
    }

    fn put(&self, at: usize, len: usize, text: &str) {
        // Not borrowed while the text changes, because that reports back here.
        let view = self.editor.borrow().as_ref().map(|e| e.text_view().retain());
        if let Some(view) = view {
            view.replace(NSRange::new(at, len), text);
        }
    }

    pub fn restyle_find(&self) {
        if let Some(bar) = &*self.finding.bar.borrow() {
            bar.restyle();
        }
        self.update_count();
    }

    #[cfg(feature = "drive")]
    pub fn find_bar(&self) -> Retained<FindBar> {
        self.finding.bar.borrow().clone().expect("the find bar is open")
    }

    /// The lines that a link led to.
    #[cfg(feature = "drive")]
    pub fn marked_text(&self) -> Option<String> {
        self.finding.lines.get()?;
        let (view, layout) = self.searchable()?;
        let (at, len) = layout.mark(0)?;
        Some(view.string().substringWithRange(NSRange::new(at as usize, len as usize)).to_string().trim_end().to_owned())
    }

    #[cfg(feature = "drive")]
    pub fn finding_state(&self) -> serde_json::Value {
        let bar = self.finding.bar.borrow();
        let mut state = bar.as_ref().map_or_else(|| serde_json::json!({}), |b| b.state());
        state["open"] = bar.is_some().into();
        if let Some(pdf) = &*self.pdf.borrow() {
            let found = pdf.finding_state(bar.as_ref().map_or(0.0, |b| b.frame().size.height));
            state.as_object_mut().expect("made above").extend(found.as_object().expect("made there").clone());
            return state;
        }
        let Some((view, layout)) = self.searchable() else { return state };
        state["total"] = layout.marks().into();
        state["current"] = if layout.marks() > 0 { layout.current() + 1 } else { 0 }.into();
        if self.finding.lines.get().is_some() {
            // Marks of lines are wider than the window.
            let (seen, place) = (view.visibleRect(), layout.mark(0).and_then(|m| crate::page::rect_of(&view, m)));
            state["on_screen"] = place.map(|r| r.origin.y >= seen.origin.y && r.max().y <= seen.max().y).into();
            return state;
        }
        let covered = bar.as_ref().map_or(0.0, |b| b.frame().size.height);
        let seen = view.visibleRect();
        state["on_screen"] = layout.mark(layout.current()).and_then(|m| crate::page::rect_of(&view, m)).map(|r| {
            r.origin.y >= seen.origin.y + covered && r.origin.y + r.size.height <= seen.origin.y + seen.size.height
                && r.origin.x >= seen.origin.x && r.origin.x + r.size.width <= seen.origin.x + seen.size.width
        }).into();
        state
    }
}
