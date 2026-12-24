//! The strip with line numbers beside raw text.

use std::cell::{OnceCell, RefCell};

use objc2::rc::{Retained, Weak};
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSFont, NSFontAttributeName, NSForegroundColorAttributeName, NSRectFill, NSStringDrawing, NSTextView, NSView,
};
use objc2_foundation::{NSAttributedStringKey, NSCopying, NSDictionary, NSMutableDictionary, NSPoint, NSRect, NSSize, NSString};
use peekabyte_core::lines::Lines;
use peekabyte_core::theme::{Rgba, theme};

use crate::render::color;

const LEFT: f64 = 12.0;
const RIGHT: f64 = 14.0;
/// Room for this many digits even in a short text, so that the text rarely moves.
const DIGITS: usize = 4;

pub struct State {
    lines: RefCell<Lines>,
    /// How the text is drawn, so that the numbers sit on the same line.
    attributes: Retained<NSDictionary<NSAttributedStringKey, AnyObject>>,
    digit: f64,
    text: OnceCell<Weak<NSTextView>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PeekabyteGutter"]
    #[ivars = State]
    pub struct Gutter;

    impl Gutter {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _: NSRect) {
            self.draw();
        }
    }
);

impl Gutter {
    pub fn new(mtm: MainThreadMarker, text: &str, attributes: &NSDictionary<NSAttributedStringKey, AnyObject>) -> Retained<Self> {
        let font = attributes.objectForKey(unsafe { NSFontAttributeName }).and_then(|f| f.downcast::<NSFont>().ok());
        let state = State {
            lines: RefCell::new(Lines::new(text)),
            attributes: attributes.copy(),
            digit: font.map_or(8.0, |f| f.maximumAdvancement().width),
            text: OnceCell::new(),
        };
        let this = Self::alloc(mtm).set_ivars(state);
        unsafe { msg_send![super(this), init] }
    }

    /// The text whose lines are numbered.
    pub fn follow(&self, text: &NSTextView) {
        let _ = self.ivars().text.set(Weak::from(text));
    }

    /// Follows a change of the text, in UTF-16 units. Returns whether the numbers
    /// need more or less room than before.
    pub fn change(&self, at: usize, removed: usize, inserted: &str) -> bool {
        let before = self.width();
        self.ivars().lines.borrow_mut().change(at, removed, inserted);
        self.setNeedsDisplay(true);
        self.width() != before
    }

    pub fn width(&self) -> f64 {
        let digits = self.ivars().lines.borrow().count().ilog10() as usize + 1;
        (LEFT + digits.max(DIGITS) as f64 * self.ivars().digit + RIGHT).ceil()
    }

    /// The line the cursor is in, counted from 0.
    fn active(&self) -> Option<usize> {
        let text = self.ivars().text.get()?.load()?;
        Some(self.ivars().lines.borrow().at(text.selectedRange().location))
    }

    /// The lines in view and how far down each one starts.
    fn rows(&self) -> Vec<(usize, f64)> {
        let Some(text) = self.ivars().text.get().and_then(Weak::load) else { return Vec::new() };
        let (Some(layout), Some(container)) = (unsafe { text.layoutManager() }, unsafe { text.textContainer() }) else { return Vec::new() };
        let (seen, origin, end) = (text.visibleRect(), text.textContainerOrigin(), text.string().length());
        let bottom = seen.origin.y + seen.size.height;
        // From the left edge, also when a long line is scrolled sideways.
        let area = NSRect::new(NSPoint::new(0.0, seen.origin.y - origin.y), NSSize::new(seen.origin.x + seen.size.width, seen.size.height));
        let first = unsafe {
            let glyphs = layout.glyphRangeForBoundingRect_inTextContainer(area, &container);
            layout.characterRangeForGlyphRange_actualGlyphRange(glyphs, std::ptr::null_mut()).location
        };
        let lines = self.ivars().lines.borrow();
        let mut rows = Vec::new();
        for line in lines.at(first).. {
            let Some(start) = lines.start(line) else { break };
            let row = if start < end {
                let glyph = layout.glyphIndexForCharacterAtIndex(start);
                unsafe { layout.lineFragmentRectForGlyphAtIndex_effectiveRange(glyph, std::ptr::null_mut()) }
            } else {
                // The empty line at the end has no letters.
                layout.extraLineFragmentRect()
            };
            let top = row.origin.y + origin.y;
            if top >= bottom {
                break;
            }
            // The top row may be the rest of a line that wraps.
            if top + row.size.height > seen.origin.y {
                rows.push((line, self.convertPoint_fromView(NSPoint::new(0.0, top), Some(&text)).y));
            }
        }
        rows
    }

    fn attributes(&self, c: Rgba) -> Retained<NSDictionary<NSAttributedStringKey, AnyObject>> {
        let attributes = NSMutableDictionary::dictionaryWithDictionary(&self.ivars().attributes);
        let c: Retained<AnyObject> = color(c).into_super().into_super();
        attributes.insert(unsafe { NSForegroundColorAttributeName }, &*c);
        attributes.into_super()
    }

    fn draw(&self) {
        color(theme().content_bg).set();
        NSRectFill(self.bounds());
        let (active, right) = (self.active(), self.bounds().size.width - RIGHT);
        let (usual, bright) = (self.attributes(theme().line_number), self.attributes(theme().line_number_active));
        for (line, top) in self.rows() {
            let number = (line + 1).to_string();
            let x = right - number.len() as f64 * self.ivars().digit;
            let attributes = if Some(line) == active { &bright } else { &usual };
            unsafe { NSString::from_str(&number).drawAtPoint_withAttributes(NSPoint::new(x, top), Some(attributes)) };
        }
    }

    #[cfg(feature = "drive")]
    pub fn state(&self) -> serde_json::Value {
        let text = self.ivars().text.get().and_then(Weak::load).expect("the text is on show");
        let lines = self.ivars().lines.borrow();
        let rows = self.rows();
        let length = text.string().length();
        let text_tops = rows.iter().filter_map(|(line, _)| {
            let start = lines.start(*line)?;
            let r = crate::page::rect_of(&text, (start as u32, u32::from(start < length)))?;
            Some(self.convertPoint_fromView(r.origin, Some(&text)).y)
        });
        serde_json::json!({
            "shown": rows.iter().map(|r| r.0 + 1).collect::<Vec<_>>(),
            "active": self.active().map(|l| l + 1),
            "tops": rows.iter().map(|r| r.1).collect::<Vec<_>>(),
            "text_tops": text_tops.collect::<Vec<_>>(),
            "width": self.frame().size.width,
            "left": self.frame().origin.x,
            "scrolled_right": text.visibleRect().origin.x,
        })
    }
}
