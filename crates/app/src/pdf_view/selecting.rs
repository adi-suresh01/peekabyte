//! Selecting and copying text of a PDF, and following its links.

use std::cell::{Cell, RefCell};

use objc2::rc::{Retained, autoreleasepool};
use objc2::{DefinedClass, MainThreadOnly, Message, sel};
use objc2_app_kit::{
    NSCursor, NSEvent, NSEventModifierFlags, NSMenu, NSPasteboard, NSPasteboardTypeString, NSTrackingArea, NSTrackingAreaOptions, NSView,
};
use objc2_core_graphics::CGPDFDocument;
use objc2_foundation::{NSObjectNSDelayedPerforming, NSPoint, NSRect, NSString, ns_string};
use peekabyte_core::page_text::cut;

use super::{PdfEvent, PdfPages, Spot};
use crate::pdf_text::Link;

/// How far the mouse may move while it is pressed and still make a click.
const STEADY: f64 = 3.0;

/// How much a selection grows at a time: by letters after one click, by words
/// after two, and by lines after three.
#[derive(Clone, Copy, Default)]
enum Grain {
    #[default]
    Letter,
    Word,
    Line,
}

#[derive(Default)]
pub struct Selecting {
    /// Where the mouse was pressed, in the window.
    pressed: Cell<NSPoint>,
    is_dragging: Cell<bool>,
    /// The last movement, which counts again while the pages scroll by.
    moved: RefCell<Option<Retained<NSEvent>>>,
    grain: Cell<Grain>,
    /// The end that stays in place.
    anchor: Cell<Option<(Spot, Spot)>>,
    range: Cell<Option<(Spot, Spot)>>,
    #[cfg(feature = "drive")]
    pointer: Cell<&'static str>,
}

impl PdfPages {
    /// The selected letters, from the first to behind the last.
    pub(super) fn selection(&self) -> Option<(Spot, Spot)> {
        self.ivars().selecting.range.get()
    }

    pub(super) fn select(&self, range: Option<(Spot, Spot)>) {
        let range = range.filter(|(from, to)| from < to);
        if self.ivars().selecting.range.replace(range) != range {
            self.show_marks();
        }
    }

    pub(super) fn select_everything(&self) {
        let last = self.ivars().sizes.len() as u32 - 1;
        self.ivars().selecting.anchor.set(None);
        self.select(Some(((0, 0), (last, u32::MAX))));
    }

    /// The page under a point of the window, or the closest one, and the point on it.
    fn under(&self, point: NSPoint) -> (usize, f32, f32) {
        self.on_page(self.convertPoint_fromView(point, None))
    }

    pub(super) fn press(&self, event: &NSEvent) {
        let state = &self.ivars().selecting;
        let point = event.locationInWindow();
        state.pressed.set(point);
        state.is_dragging.set(false);
        let extends = event.modifierFlags().contains(NSEventModifierFlags::Shift) && state.anchor.get().is_some();
        state.grain.set(match event.clickCount() {
            ..=1 => Grain::Letter,
            2 => Grain::Word,
            _ => Grain::Line,
        });
        if extends {
            self.select_to(point);
        } else if event.clickCount() >= 2 {
            state.anchor.set(None);
            self.select_to(point);
        } else {
            state.anchor.set(None);
            self.select(None);
        }
    }

    pub(super) fn drag(&self, event: &NSEvent) {
        let state = &self.ivars().selecting;
        let (from, to) = (state.pressed.get(), event.locationInWindow());
        if !state.is_dragging.get() {
            if (from.x - to.x).hypot(from.y - to.y) < STEADY {
                return;
            }
            state.is_dragging.set(true);
            // A place in the text is only looked up once it is needed.
            if state.anchor.get().is_none() {
                self.select_to(from);
            }
        }
        *state.moved.borrow_mut() = Some(event.retain());
        let scrolls = self.autoscroll(event);
        self.select_to(to);
        if scrolls {
            // The mouse can rest outside while the pages go on.
            unsafe { self.performSelector_withObject_afterDelay(sel!(dragOn:), Some(event), 0.03) };
        }
    }

    /// Goes on scrolling, unless the mouse has moved or was let go since.
    pub(super) fn drag_on(&self, event: &NSEvent) {
        let is_last = self.ivars().selecting.moved.borrow().as_ref().is_some_and(|m| std::ptr::eq(&**m, event));
        if is_last {
            self.drag(event);
        }
    }

    pub(super) fn release(&self, event: &NSEvent) {
        let state = &self.ivars().selecting;
        state.moved.borrow_mut().take();
        let is_link = event.clickCount() == 1 && !event.modifierFlags().contains(NSEventModifierFlags::Shift);
        let (page, x, y) = self.under(state.pressed.get());
        if state.is_dragging.replace(false) {
            if self.selection().is_none() && self.page_text(page).is_empty() {
                self.tell(PdfEvent::Notice("This page has no text to select"));
            }
        } else if is_link && self.is_link(page, x, y) {
            self.follow_link(page, x, y);
        }
    }

    /// Selects from the anchor to a point of the window. Without an anchor, what
    /// is there becomes the anchor.
    fn select_to(&self, point: NSPoint) {
        let state = &self.ivars().selecting;
        let (page, x, y) = self.under(point);
        let text = self.page_text(page);
        let range = match state.grain.get() {
            Grain::Letter => text.caret(x, y)..text.caret(x, y),
            Grain::Word => text.word(x, y),
            Grain::Line => text.line(x, y),
        };
        let (from, to) = ((page as u32, range.start as u32), (page as u32, range.end as u32));
        let anchor = state.anchor.get().unwrap_or((from, to));
        state.anchor.set(Some(anchor));
        self.select(Some((anchor.0.min(from), anchor.1.max(to))));
    }

    pub(super) fn selected_text(&self) -> Option<String> {
        let (from, to) = self.selection()?;
        let pages = (from.0..=to.0).map(|page| {
            let units = autoreleasepool(|_| self.with_text(|doc| doc.map_or_else(Vec::new, |d| d.units(page as usize))));
            let start = if page == from.0 { from.1 } else { 0 };
            let end = if page == to.0 { to.1 } else { u32::MAX };
            cut(&units, start as usize..end as usize)
        });
        Some(pages.collect::<Vec<_>>().join("\n"))
    }

    /// The selected text for use elsewhere, if the PDF allows that.
    pub(super) fn text_to_copy(&self) -> Option<String> {
        self.selection()?;
        if !self.with_doc(CGPDFDocument::allows_copying) {
            self.tell(PdfEvent::Notice("This PDF does not allow copying"));
            return None;
        }
        self.selected_text()
    }

    pub(super) fn copy_to(&self, board: &NSPasteboard) {
        if let Some(text) = self.text_to_copy() {
            board.clearContents();
            board.setString_forType(&NSString::from_str(&text), unsafe { NSPasteboardTypeString });
        }
    }

    pub(super) fn menu(&self) -> Retained<NSMenu> {
        let menu = NSMenu::new(self.mtm());
        for (title, action) in [(ns_string!("Copy"), sel!(copy:)), (ns_string!("Select All"), sel!(selectAll:))] {
            unsafe { menu.addItemWithTitle_action_keyEquivalent(title, Some(action), ns_string!("")) };
        }
        menu
    }

    fn is_link(&self, page: usize, x: f32, y: f32) -> bool {
        let links = &self.ivars().links;
        let on_page = links[links.partition_point(|l| l.0 < page)..].iter().take_while(|l| l.0 == page);
        on_page.into_iter().any(|(_, [left, top, right, bottom])| (*left..=*right).contains(&x) && (*top..=*bottom).contains(&y))
    }

    fn follow_link(&self, page: usize, x: f32, y: f32) {
        let size = self.ivars().sizes[page];
        match autoreleasepool(|_| self.with_text(|doc| doc?.link(page, size, x, y))) {
            Some(Link::Page(page, y)) if page < self.ivars().sizes.len() => {
                let top = self.place_of(page, [0.0, y as f32, 0.0, y as f32]).origin.y;
                self.scroll_to_height(top);
            }
            // May put another file in place of this one.
            Some(Link::Address(address)) => self.tell(PdfEvent::Link(address)),
            _ => {}
        }
    }

    pub(super) fn watch_mouse(&self) {
        for area in self.trackingAreas() {
            self.removeTrackingArea(&area);
        }
        let options = NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveInKeyWindow
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe { NSTrackingArea::initWithRect_options_owner_userInfo(objc2::AnyThread::alloc(), NSRect::ZERO, options, Some(self), None) };
        self.addTrackingArea(&area);
    }

    /// Shows what a click would do.
    pub(super) fn set_pointer(&self, event: &NSEvent) {
        let point = event.locationInWindow();
        // The find bar, which can lie on top, has its own.
        let top = self.window().and_then(|w| w.contentView()).and_then(|v| v.hitTest(point));
        if top.is_none_or(|t| !std::ptr::eq(&*t, &**self as *const NSView)) {
            return;
        }
        let (page, x, y) = self.under(point);
        let (width, height) = self.ivars().sizes[page];
        let is_on_page = (0.0..=width as f32).contains(&x) && (0.0..=height as f32).contains(&y);
        let (_name, cursor) = if self.is_link(page, x, y) {
            ("link", NSCursor::pointingHandCursor())
        } else if is_on_page {
            ("text", NSCursor::IBeamCursor())
        } else {
            ("other", NSCursor::arrowCursor())
        };
        cursor.set();
        #[cfg(feature = "drive")]
        self.ivars().selecting.pointer.set(_name);
    }

    #[cfg(feature = "drive")]
    pub(super) fn pointer(&self) -> &'static str {
        self.ivars().selecting.pointer.get()
    }

    /// Where a point of a page is in the window.
    #[cfg(feature = "drive")]
    pub(super) fn in_window(&self, page: usize, x: f32, y: f32) -> NSPoint {
        self.convertPoint_toView(self.place_of(page, [x, y, x, y]).origin, None)
    }
}
