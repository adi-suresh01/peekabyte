//! Lays out text, and draws what lies behind it: the background of inline code
//! and the marks on what was found.

use std::cell::{Cell, RefCell};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_app_kit::{NSBezierPath, NSColor, NSLayoutManager};
use objc2_foundation::{NSNotFound, NSObjectProtocol, NSPoint, NSRange, NSRect, NSSize};
use peekabyte_core::theme::theme;

use crate::render::color;

#[derive(Default)]
pub struct Marks {
    /// Start and length of each piece, in UTF-16 units and in order.
    pieces: RefCell<Vec<(u32, u32)>>,
    /// The one that stands out.
    current: Cell<usize>,
    /// Whether any of the text was drawn since it was set.
    #[cfg(feature = "drive")]
    has_drawn: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSLayoutManager))]
    #[name = "PeekabyteLayout"]
    #[ivars = Marks]
    pub struct TextLayout;

    impl TextLayout {
        /// Rounds the background of inline code. Selection is drawn through
        /// here too and is left as it is.
        #[unsafe(method(fillBackgroundRectArray:count:forCharacterRange:color:))]
        fn fill_background(&self, rects: *const NSRect, count: usize, range: NSRange, fill: &NSColor) {
            if !fill.isEqual(Some(&color(theme().inline_code_bg))) {
                return unsafe {
                    msg_send![super(self), fillBackgroundRectArray: rects, count: count, forCharacterRange: range, color: fill]
                };
            }
            for r in unsafe { std::slice::from_raw_parts(rects, count) } {
                let inset = (r.size.height * 0.09).round();
                let area = NSRect::new(
                    NSPoint::new(r.origin.x - 2.0, r.origin.y + inset),
                    NSSize::new(r.size.width + 4.0, r.size.height - 2.0 * inset),
                );
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(area, 4.0, 4.0).fill();
            }
        }

        #[unsafe(method(drawBackgroundForGlyphRange:atPoint:))]
        fn draw_background(&self, glyphs: NSRange, origin: NSPoint) {
            let () = unsafe { msg_send![super(self), drawBackgroundForGlyphRange: glyphs, atPoint: origin] };
            self.draw_marks(glyphs, origin);
            #[cfg(feature = "drive")]
            self.ivars().has_drawn.set(true);
        }
    }
);

impl TextLayout {
    pub fn create() -> Retained<Self> {
        let this = Self::alloc().set_ivars(Marks::default());
        unsafe { msg_send![super(this), init] }
    }

    /// Marks pieces of the text. They are only drawn, so thousands cost nothing
    /// until they come into view. The caller has the view drawn again.
    pub fn set_marks(&self, pieces: Vec<(u32, u32)>, current: usize) {
        *self.ivars().pieces.borrow_mut() = pieces;
        self.ivars().current.set(current);
    }

    #[cfg(feature = "drive")]
    pub fn has_drawn(&self) -> &Cell<bool> {
        &self.ivars().has_drawn
    }

    pub fn set_current(&self, current: usize) {
        self.ivars().current.set(current);
    }

    pub fn current(&self) -> usize {
        self.ivars().current.get()
    }

    pub fn marks(&self) -> usize {
        self.ivars().pieces.borrow().len()
    }

    pub fn mark(&self, i: usize) -> Option<(u32, u32)> {
        self.ivars().pieces.borrow().get(i).copied()
    }

    /// The first mark at or after `place`, or the very first one.
    pub fn mark_from(&self, place: usize) -> usize {
        let pieces = self.ivars().pieces.borrow();
        let i = pieces.partition_point(|p| (p.0 as usize) < place);
        if i < pieces.len() { i } else { 0 }
    }

    /// Draws the marks among `glyphs`.
    fn draw_marks(&self, glyphs: NSRange, origin: NSPoint) {
        let pieces = self.ivars().pieces.borrow();
        let Some(container) = self.textContainers().firstObject().filter(|_| !pieces.is_empty()) else { return };
        let chars = unsafe { self.characterRangeForGlyphRange_actualGlyphRange(glyphs, std::ptr::null_mut()) };
        let (from, to) = (chars.location, chars.location + chars.length);
        let first = pieces.partition_point(|p| (p.0 + p.1) as usize <= from);
        for (i, (start, len)) in pieces.iter().enumerate().skip(first).take_while(|(_, p)| (p.0 as usize) < to) {
            let is_current = i == self.ivars().current.get();
            color(if is_current { theme().find_match } else { theme().find_others }).set();
            let fill = RcBlock::new(move |r: NSRect, _| {
                let area = NSRect::new(NSPoint::new(r.origin.x + origin.x, r.origin.y + origin.y), r.size);
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(area, 2.0, 2.0).fill();
            });
            unsafe {
                let piece = NSRange::new(*start as usize, *len as usize);
                let piece = self.glyphRangeForCharacterRange_actualCharacterRange(piece, std::ptr::null_mut());
                let unselected = NSRange::new(NSNotFound as usize, 0);
                self.enumerateEnclosingRectsForGlyphRange_withinSelectedGlyphRange_inTextContainer_usingBlock(piece, unselected, &container, &fill);
            }
        }
    }
}
