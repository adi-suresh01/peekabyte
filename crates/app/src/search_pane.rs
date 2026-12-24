//! Search in all files of the folder. Takes the place of the file list.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dispatch2::{DispatchQueue, DispatchTime, MainThreadBound};
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBezierPath, NSButton, NSControl, NSControlTextEditingDelegate, NSFocusRingType, NSFont, NSRectClip,
    NSRectFill, NSScrollView, NSTableColumn, NSTableColumnResizingOptions, NSTableRowView, NSTableView, NSTableViewDataSource,
    NSTableViewDelegate, NSTableViewStyle, NSTextField, NSTextFieldDelegate, NSTextView, NSView,
};
use objc2_foundation::{NSIndexSet, NSNotification, NSPoint, NSRect, NSSize, NSString, ns_string};
use peekabyte_core::search::{FileMatches, search};
use peekabyte_core::theme::theme;

use crate::render::color;
use crate::sidebar::{Row, icon_button, label};
use crate::tabbar::{draw_text, text_width};

/// More results than anyone reads.
const MAX_RESULTS: usize = 10_000;
const ROW: f64 = 22.0;
const FONT_SIZE: f64 = 13.0;
const INPUT_TOP: f64 = 36.0;
const INPUT: f64 = 30.0;
const EDGE: f64 = 12.0;
const LIST_TOP: f64 = 98.0;
/// Where the text of a match starts.
const LEFT: f64 = 34.0;

pub enum SearchEvent {
    /// Show a match: the file, where all its matches are, and which one it is.
    Open { path: PathBuf, places: Vec<usize>, index: usize, query: String, temporary: bool },
    Close,
}

struct Found {
    file: FileMatches,
    is_folded: bool,
}

pub struct State {
    root: PathBuf,
    field: OnceCell<Retained<NSTextField>>,
    status: OnceCell<Retained<NSTextField>>,
    table: OnceCell<Retained<NSTableView>>,
    /// Sorted by path.
    found: RefCell<Vec<Found>>,
    /// Each row on show: a file, and one of its matches unless it is the file's own.
    rows: RefCell<Vec<(u32, Option<u32>)>>,
    /// Ends the search under way.
    stop: RefCell<Arc<AtomicBool>>,
    is_searching: Cell<bool>,
    /// Set until the first results of a new search replace the old ones.
    is_stale: Cell<bool>,
    /// The text of tabs with edits that are not on disk.
    unsaved: Box<dyn Fn() -> HashMap<PathBuf, String>>,
    on_event: Box<dyn Fn(SearchEvent)>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PeekabyteSearch"]
    #[ivars = State]
    pub struct SearchPane;

    unsafe impl NSObjectProtocol for SearchPane {}

    unsafe impl NSControlTextEditingDelegate for SearchPane {
        #[unsafe(method(controlTextDidChange:))]
        fn typed(&self, _: &NSNotification) {
            self.start();
        }

        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn command(&self, _: &NSControl, _: &NSTextView, command: Sel) -> bool {
            self.obey(command)
        }
    }

    unsafe impl NSTextFieldDelegate for SearchPane {}

    unsafe impl NSTableViewDataSource for SearchPane {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn count(&self, _: &NSTableView) -> isize {
            self.ivars().rows.borrow().len() as isize
        }
    }

    unsafe impl NSTableViewDelegate for SearchPane {
        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn cell(&self, table: &NSTableView, _: Option<&NSTableColumn>, row: isize) -> Option<Retained<NSView>> {
            let name = ns_string!("result");
            let old = unsafe { table.makeViewWithIdentifier_owner(name, None) }.and_then(|v| v.downcast::<ResultCell>().ok());
            let cell = old.unwrap_or_else(|| {
                let cell = ResultCell::alloc(self.mtm()).set_ivars(CellState { row: Cell::default(), pane: Weak::from(self) });
                let cell: Retained<ResultCell> = unsafe { msg_send![super(cell), init] };
                unsafe { msg_send![&cell, setIdentifier: name] }
                cell
            });
            cell.ivars().row.set(row as usize);
            cell.setNeedsDisplay(true);
            Some(cell.into_super())
        }

        #[unsafe(method_id(tableView:rowViewForRow:))]
        fn row_view(&self, _: &NSTableView, _: isize) -> Option<Retained<NSTableRowView>> {
            let row: Retained<Row> = unsafe { msg_send![Row::alloc(self.mtm()), init] };
            Some(row.into_super())
        }
    }

    impl SearchPane {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _: NSRect) {
            color(theme().sidebar_bg).set();
            NSRectFill(self.bounds());
            let r = self.input_box();
            let round = |r: NSRect, radius| NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(r, radius, radius).fill();
            color(theme().input_border).set();
            round(r, 4.0);
            color(theme().input_bg).set();
            round(NSRect::new(NSPoint::new(r.origin.x + 1.0, r.origin.y + 1.0), NSSize::new(r.size.width - 2.0, r.size.height - 2.0)), 3.0);
        }

        #[unsafe(method(rowClicked:))]
        fn row_clicked(&self, _: Option<&AnyObject>) {
            self.click(self.table().clickedRow(), true);
        }

        #[unsafe(method(rowDoubleClicked:))]
        fn row_double_clicked(&self, _: Option<&AnyObject>) {
            // The first click of the two already folded or unfolded a file.
            if self.row(self.table().clickedRow()).is_some_and(|r| r.1.is_some()) {
                self.click(self.table().clickedRow(), false);
            }
        }
    }
);

pub struct CellState {
    row: Cell<usize>,
    pane: Weak<SearchPane>,
}

define_class!(
    /// Draws one row, a file or a match.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PeekabyteResult"]
    #[ivars = CellState]
    struct ResultCell;

    impl ResultCell {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _: NSRect) {
            if let Some(pane) = self.ivars().pane.load() {
                pane.draw_row(self.ivars().row.get(), self.bounds());
            }
        }
    }
);

impl SearchPane {
    /// Covers `parent` and searches `root` for `query`.
    pub fn show(
        mtm: MainThreadMarker,
        parent: &NSView,
        root: &Path,
        query: &str,
        unsaved: impl Fn() -> HashMap<PathBuf, String> + 'static,
        on_event: impl Fn(SearchEvent) + 'static,
    ) -> Retained<Self> {
        let state = State {
            root: root.to_owned(),
            field: OnceCell::new(),
            status: OnceCell::new(),
            table: OnceCell::new(),
            found: RefCell::default(),
            rows: RefCell::default(),
            stop: RefCell::default(),
            is_searching: Cell::default(),
            is_stale: Cell::default(),
            unsaved: Box::new(unsaved),
            on_event: Box::new(on_event),
        };
        let this = Self::alloc(mtm).set_ivars(state);
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: parent.bounds()] };
        this.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
        this.build();
        parent.addSubview(&this);
        this.look_for(query);
        this
    }

    fn build(&self) {
        let (mtm, size) = (self.mtm(), self.bounds().size);
        let wide = NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewMaxYMargin;
        let heading = label(mtm, "SEARCH", NSFont::systemFontOfSize(11.0));
        heading.setFrame(rect(20.0, 11.0, size.width - 54.0, 15.0));
        heading.setAutoresizingMask(wide);
        self.addSubview(&heading);
        let back = icon_button(mtm, ns_string!("doc.on.doc"), ns_string!("Explorer (\u{21e7}\u{2318}E)"), sel!(focusFileList:));
        back.setFrame(rect(size.width - 30.0, 6.0, 22.0, 22.0));
        back.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin | NSAutoresizingMaskOptions::ViewMaxYMargin);
        self.addSubview(&back);

        let field = NSTextField::textFieldWithString(ns_string!(""), mtm);
        field.setPlaceholderString(Some(ns_string!("Search in all files")));
        field.setFont(Some(&NSFont::systemFontOfSize(14.0)));
        field.setBordered(false);
        field.setBezeled(false);
        field.setDrawsBackground(false);
        field.setFocusRingType(NSFocusRingType::None);
        if let Some(cell) = field.cell() {
            cell.setScrollable(true);
            cell.setWraps(false);
        }
        field.sizeToFit();
        let (around, height) = (self.input_box(), field.frame().size.height);
        let y = around.origin.y + ((INPUT - height) / 2.0).round();
        field.setFrame(rect(around.origin.x + 6.0, y, around.size.width - 12.0, height));
        field.setAutoresizingMask(wide);
        unsafe { field.setDelegate(Some(ProtocolObject::from_ref(self))) };
        self.addSubview(&field);
        let status = label(mtm, "", NSFont::systemFontOfSize(12.0));
        status.setFrame(rect(EDGE + 2.0, INPUT_TOP + INPUT + 8.0, size.width - 2.0 * EDGE, 16.0));
        status.setAutoresizingMask(wide);
        self.addSubview(&status);

        let list = rect(0.0, LIST_TOP, size.width, (size.height - LIST_TOP).max(0.0));
        let table = NSTableView::initWithFrame(NSTableView::alloc(mtm), list);
        let column = NSTableColumn::initWithIdentifier(NSTableColumn::alloc(mtm), ns_string!("result"));
        column.setResizingMask(NSTableColumnResizingOptions::AutoresizingMask);
        table.addTableColumn(&column);
        table.setHeaderView(None);
        table.setStyle(NSTableViewStyle::Plain);
        table.setRowHeight(ROW);
        table.setIntercellSpacing(NSSize::new(0.0, 0.0));
        // The keyboard stays in the text field, which moves through the list too.
        table.setRefusesFirstResponder(true);
        unsafe {
            table.setDataSource(Some(ProtocolObject::from_ref(self)));
            table.setDelegate(Some(ProtocolObject::from_ref(self)));
            table.setTarget(Some(self));
            table.setAction(Some(sel!(rowClicked:)));
            table.setDoubleAction(Some(sel!(rowDoubleClicked:)));
        }
        let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), list);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setDocumentView(Some(&table));
        scroll.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
        table.sizeLastColumnToFit();
        self.addSubview(&scroll);
        let state = self.ivars();
        let _ = (state.field.set(field), state.status.set(status), state.table.set(table));
        self.restyle();
    }

    /// Takes the colors of the theme in use.
    pub fn restyle(&self) {
        let (background, text) = (color(theme().sidebar_bg), color(theme().text));
        for view in self.subviews() {
            if let Some(scroll) = view.downcast_ref::<NSScrollView>() {
                scroll.setBackgroundColor(&background);
            } else if let Some(field) = view.downcast_ref::<NSTextField>() {
                field.setTextColor(Some(&text));
            } else if let Some(button) = view.downcast_ref::<NSButton>() {
                button.setContentTintColor(Some(&text));
            }
        }
        self.table().setBackgroundColor(&background);
        self.table().reloadData();
        self.setNeedsDisplay(true);
    }

    fn input_box(&self) -> NSRect {
        rect(EDGE, INPUT_TOP, self.bounds().size.width - 2.0 * EDGE, INPUT)
    }

    fn field(&self) -> &NSTextField {
        self.ivars().field.get().expect("made in show")
    }

    fn table(&self) -> &NSTableView {
        self.ivars().table.get().expect("made in show")
    }

    pub fn query(&self) -> String {
        self.field().stringValue().to_string()
    }

    /// Searches for something else and takes the keyboard.
    pub fn look_for(&self, query: &str) {
        self.field().setStringValue(&NSString::from_str(query));
        unsafe { self.field().selectText(None) };
        self.start();
    }

    #[cfg(feature = "drive")]
    pub fn has_focus(&self) -> bool {
        self.field().currentEditor().is_some()
    }

    /// Searches on other threads. A search under way ends.
    fn start(&self) {
        let state = self.ivars();
        let stop = Arc::new(AtomicBool::new(false));
        state.stop.replace(stop.clone()).store(true, Ordering::Relaxed);
        let query = self.query();
        state.is_stale.set(true);
        if query.is_empty() {
            return self.finish(false);
        }
        state.is_searching.set(true);
        let (root, unsaved) = (state.root.clone(), (state.unsaved)());
        let pane = Arc::new(MainThreadBound::new(Weak::from(self), self.mtm()));
        std::thread::spawn(move || {
            let arrived = Arc::new(Mutex::new(Vec::new()));
            // Runs on the main thread, unless a newer search has begun.
            let show = |after: Duration, last: Option<bool>| {
                let (pane, stop, arrived) = (pane.clone(), stop.clone(), arrived.clone());
                let when = DispatchTime::try_from(after).unwrap_or(DispatchTime::NOW);
                let _ = DispatchQueue::main().after(when, move || {
                    let mtm = MainThreadMarker::new().expect("the main queue runs on the main thread");
                    let Some(pane) = pane.get(mtm).load().filter(|_| !stop.load(Ordering::Relaxed)) else { return };
                    let new = std::mem::take(&mut *arrived.lock().expect("no thread panics while adding"));
                    pane.add(new);
                    if let Some(is_cut) = last {
                        pane.finish(is_cut);
                    }
                });
            };
            let is_cut = search(&root, &query, &unsaved, MAX_RESULTS, &stop, &|file| {
                let mut arrived = arrived.lock().expect("no thread panics while adding");
                arrived.push(file);
                if arrived.len() == 1 {
                    // A moment later, so that many files come in one go.
                    show(Duration::from_millis(30), None);
                }
            });
            show(Duration::ZERO, Some(is_cut));
        });
    }

    fn add(&self, new: Vec<FileMatches>) {
        if new.is_empty() {
            return;
        }
        {
            let mut found = self.ivars().found.borrow_mut();
            if self.ivars().is_stale.replace(false) {
                found.clear();
            }
            found.extend(new.into_iter().map(|file| Found { file, is_folded: false }));
            found.sort_by(|a, b| a.file.path.cmp(&b.file.path));
        }
        self.list();
        self.set_status(false);
    }

    fn finish(&self, is_cut: bool) {
        let state = self.ivars();
        state.is_searching.set(false);
        if state.is_stale.replace(false) {
            state.found.borrow_mut().clear();
            self.list();
        }
        self.set_status(is_cut);
    }

    fn set_status(&self, is_cut: bool) {
        let found = self.ivars().found.borrow();
        let (files, results) = (found.len(), found.iter().map(|f| f.file.matches.len()).sum::<usize>());
        let s = |n| if n == 1 { "" } else { "s" };
        let text = match results {
            _ if is_cut => format!("More than {MAX_RESULTS} results. Only the first are shown."),
            0 if self.query().is_empty() => String::new(),
            0 => "No results".to_owned(),
            _ => format!("{results} result{} in {files} file{}", s(results), s(files)),
        };
        if let Some(status) = self.ivars().status.get() {
            status.setStringValue(&NSString::from_str(&text));
        }
    }

    /// Fills the list from what was found.
    fn list(&self) {
        let mut rows = Vec::new();
        for (i, found) in self.ivars().found.borrow().iter().enumerate() {
            rows.push((i as u32, None));
            if !found.is_folded {
                rows.extend((0..found.file.matches.len()).map(|j| (i as u32, Some(j as u32))));
            }
        }
        *self.ivars().rows.borrow_mut() = rows;
        self.table().reloadData();
    }

    fn row(&self, row: isize) -> Option<(u32, Option<u32>)> {
        usize::try_from(row).ok().and_then(|r| self.ivars().rows.borrow().get(r).copied())
    }

    fn choose(&self, row: usize) {
        self.table().selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(row), false);
        self.table().scrollRowToVisible(row as isize);
    }

    /// Chooses the next match in the list, or the one before.
    fn step(&self, down: bool) {
        let chosen = self.table().selectedRow();
        let rows = self.ivars().rows.borrow();
        let is_match = |i: &usize| rows[*i].1.is_some();
        let next = if down {
            let after = (chosen + 1) as usize;
            (after..rows.len()).find(is_match).or_else(|| (0..after.min(rows.len())).find(is_match))
        } else {
            let before = usize::try_from(chosen).unwrap_or(rows.len()).min(rows.len());
            (0..before).rev().find(is_match).or_else(|| (before..rows.len()).rev().find(is_match))
        };
        drop(rows);
        if let Some(next) = next {
            self.choose(next);
        }
    }

    /// Does what a key in the text field stands for. Returns false for all others.
    fn obey(&self, command: Sel) -> bool {
        if command == sel!(moveDown:) || command == sel!(moveUp:) {
            self.step(command == sel!(moveDown:));
        } else if command == sel!(insertNewline:) {
            if self.table().selectedRow() < 0 {
                self.step(true);
            }
            self.click(self.table().selectedRow(), true);
        } else if command == sel!(cancelOperation:) {
            (self.ivars().on_event)(SearchEvent::Close);
        } else {
            return false;
        }
        true
    }

    /// Opens a match, or folds or unfolds a file.
    fn click(&self, row: isize, temporary: bool) {
        let Some((file, hit)) = self.row(row) else { return };
        let event = {
            let mut found = self.ivars().found.borrow_mut();
            let found = &mut found[file as usize];
            match hit {
                None => {
                    found.is_folded = !found.is_folded;
                    None
                }
                Some(hit) => Some(SearchEvent::Open {
                    path: self.ivars().root.join(&found.file.path),
                    places: found.file.matches.iter().map(|m| m.at as usize).collect(),
                    index: hit as usize,
                    query: self.query(),
                    temporary,
                }),
            }
        };
        match event {
            Some(event) => (self.ivars().on_event)(event),
            None => self.list(),
        }
    }

    pub fn close(&self) {
        self.ivars().stop.borrow().store(true, Ordering::Relaxed);
        self.removeFromSuperview();
    }

    fn draw_row(&self, row: usize, bounds: NSRect) {
        let Some((file, hit)) = self.row(row as isize) else { return };
        NSRectClip(bounds);
        let found = self.ivars().found.borrow();
        let found = &found[file as usize];
        let (middle, right) = (ROW / 2.0, bounds.size.width);
        let dim = theme().tab_inactive_text;
        if let Some(hit) = hit.map(|h| &found.file.matches[h as usize]) {
            let (from, to) = (hit.hit.start as usize, hit.hit.end as usize);
            let (before, matched, after) = (&hit.excerpt[..from], &hit.excerpt[from..to], &hit.excerpt[to..]);
            let width = text_width(matched, FONT_SIZE, false);
            let before = shorten(before, right - LEFT - width - 24.0);
            let start = LEFT + text_width(&before, FONT_SIZE, false);
            color(theme().find_others).set();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect(start, 3.0, width, ROW - 6.0), 2.0, 2.0).fill();
            draw_text(&format!("{before}{matched}{after}"), LEFT, middle, FONT_SIZE, false, theme().text);
            return;
        }
        color(theme().text).set();
        let arrow = NSBezierPath::bezierPath();
        let points = if found.is_folded { [(12.0, 7.0), (16.0, 11.0), (12.0, 15.0)] } else { [(9.5, 9.0), (13.5, 13.0), (17.5, 9.0)] };
        arrow.moveToPoint(NSPoint::new(points[0].0, points[0].1));
        points[1..].iter().for_each(|p| arrow.lineToPoint(NSPoint::new(p.0, p.1)));
        arrow.stroke();
        let count = found.file.matches.len().to_string();
        let width = text_width(&count, 11.0, false);
        let (folder, name) = found.file.path.rsplit_once('/').unwrap_or(("", &found.file.path));
        let end = draw_text(name, 24.0, middle, FONT_SIZE, false, theme().text);
        draw_text(folder, end + 8.0, middle, 11.5, false, dim);
        // Over the end of a long folder.
        let badge = rect(right - width - 24.0, 3.0, width + 12.0, ROW - 6.0);
        color(theme().sidebar_bg).set();
        NSRectFill(rect(badge.origin.x - 4.0, 0.0, right, ROW));
        color(theme().inline_code_bg).set();
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(badge, 8.0, 8.0).fill();
        draw_text(&count, badge.origin.x + 6.0, middle, 11.0, false, theme().text);
    }

    #[cfg(feature = "drive")]
    pub fn type_query(&self, query: &str) {
        self.field().setStringValue(&NSString::from_str(query));
        self.start();
    }

    #[cfg(feature = "drive")]
    pub fn press(&self, command: Sel) {
        assert!(self.obey(command));
    }

    #[cfg(feature = "drive")]
    pub fn click_row(&self, row: usize, temporary: bool) {
        self.choose(row);
        self.click(row as isize, temporary);
    }

    #[cfg(feature = "drive")]
    pub fn is_searching(&self) -> bool {
        self.ivars().is_searching.get()
    }

    #[cfg(feature = "drive")]
    pub fn state(&self) -> serde_json::Value {
        let found = self.ivars().found.borrow();
        let describe = |(file, hit): &(u32, Option<u32>)| {
            let found = &found[*file as usize];
            if let Some(m) = hit.map(|h| &found.file.matches[h as usize]) {
                let (from, to) = (m.hit.start as usize, m.hit.end as usize);
                return format!("  {}[{}]{}", &m.excerpt[..from], &m.excerpt[from..to], &m.excerpt[to..]);
            }
            let (folder, name) = found.file.path.rsplit_once('/').unwrap_or(("", &found.file.path));
            format!("{} {name} {folder} {}", if found.is_folded { ">" } else { "v" }, found.file.matches.len())
        };
        serde_json::json!({
            "open": true,
            "query": self.query(),
            "status": self.ivars().status.get().map(|s| s.stringValue().to_string()),
            "rows": self.ivars().rows.borrow().iter().take(100).map(describe).collect::<Vec<_>>(),
            "chosen": self.table().selectedRow(),
        })
    }
}

/// The end of `text` that fits in `width`, so that what follows can be seen.
fn shorten(text: &str, width: f64) -> String {
    let mut short = text.to_owned();
    let mut rest = text.trim_start_matches('\u{2026}').chars();
    while text_width(&short, FONT_SIZE, false) > width && rest.next().is_some() {
        short = format!("\u{2026}{}", rest.as_str());
    }
    short
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
}
