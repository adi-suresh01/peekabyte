//! The text view that shows a rendered document, and the layout manager that
//! draws the background of inline code.

use std::cell::RefCell;

use mdview_core::theme::DARK_MODERN;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBezierPath, NSColor, NSLayoutManager, NSPasteboard, NSPasteboardType, NSPasteboardTypeString, NSTextContainer,
    NSTextView, NSView,
};
use objc2_foundation::{NSArray, NSObjectProtocol, NSPoint, NSRange, NSRect, NSSize, NSString};
use objc2_quartz_core::kCAContentsFormatRGBA8Uint;

use crate::render::{CELL_END, MARKER_START, TableFit, color};

type LinkHandler = Box<dyn Fn(&str)>;

#[derive(Default)]
pub struct State {
    on_link: RefCell<Option<LinkHandler>>,
    tables: RefCell<Vec<TableFit>>,
}

define_class!(
    #[unsafe(super(NSTextView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MdviewPage"]
    #[ivars = State]
    pub struct PageView;

    impl PageView {
        #[unsafe(method(viewWillDraw))]
        fn view_will_draw(&self) {
            use_plain_color(self);
            unsafe { msg_send![super(self), viewWillDraw] }
        }

        #[unsafe(method(clickedOnLink:atIndex:))]
        fn clicked_on_link(&self, link: &AnyObject, _: usize) {
            if let (Some(link), Some(handler)) = (link.downcast_ref::<NSString>(), &*self.ivars().on_link.borrow()) {
                handler(&link.to_string());
            }
        }

        /// Lays the whole page out again when the width changes, and keeps the
        /// same line at the top.
        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            if size.width == self.frame().size.width {
                return unsafe { msg_send![super(self), setFrameSize: size] };
            }
            let top = self.top_char();
            self.fit_tables(size.width);
            let () = unsafe { msg_send![super(self), setFrameSize: size] };
            self.lay_out();
            if let Some(top) = top {
                self.scroll_to_char(top);
            }
        }

        // Rich text would carry the dark theme's colors into other apps.
        #[unsafe(method_id(writablePasteboardTypes))]
        fn writable_pasteboard_types(&self) -> Retained<NSArray<NSPasteboardType>> {
            NSArray::from_slice(&[unsafe { NSPasteboardTypeString }])
        }

        #[unsafe(method(writeSelectionToPasteboard:types:))]
        fn write_selection(&self, pasteboard: &NSPasteboard, _: &NSArray<NSPasteboardType>) -> Bool {
            pasteboard.clearContents();
            let text = NSString::from_str(&self.plain_text(self.selectedRange()));
            pasteboard.setString_forType(&text, unsafe { NSPasteboardTypeString }).into()
        }
    }
);

impl PageView {
    pub fn new(mtm: MainThreadMarker, frame: NSRect, container: &NSTextContainer) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(State::default());
        unsafe { msg_send![super(this), initWithFrame: frame, textContainer: container] }
    }

    pub fn on_link(&self, handler: impl Fn(&str) + 'static) {
        *self.ivars().on_link.borrow_mut() = Some(Box::new(handler));
    }

    fn layout(&self) -> (Retained<NSLayoutManager>, Retained<NSTextContainer>) {
        let container = unsafe { self.textContainer() }.expect("created with a container");
        (unsafe { self.layoutManager() }.expect("created with a layout manager"), container)
    }

    /// Takes the tables of a new document, before its text is set.
    pub fn set_tables(&self, tables: Vec<TableFit>) {
        *self.ivars().tables.borrow_mut() = tables;
        self.fit_tables(self.frame().size.width);
    }

    fn fit_tables(&self, page_width: f64) {
        let width = page_width - 2.0 * self.textContainerInset().width;
        for table in &*self.ivars().tables.borrow() {
            table.fit(width);
        }
    }

    /// Lays out the whole document, so its height is exact from the start.
    pub fn lay_out(&self) {
        let (layout, container) = self.layout();
        layout.ensureLayoutForTextContainer(&container);
        self.sizeToFit();
    }

    /// Left and right edge of each table, as laid out.
    #[cfg(feature = "drive")]
    pub fn table_edges(&self) -> Vec<(f64, f64)> {
        let (layout, _) = self.layout();
        let edges = |(cell, char): (&Retained<objc2_app_kit::NSTextTableBlock>, usize)| {
            let glyph = layout.glyphIndexForCharacterAtIndex(char);
            let r = unsafe { layout.boundsRectForTextBlock_atIndex_effectiveRange(cell, glyph, std::ptr::null_mut()) };
            (r.origin.x, r.origin.x + r.size.width)
        };
        let tables = self.ivars().tables.borrow();
        tables.iter().filter_map(|t| t.first_row().map(edges).reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))).collect()
    }

    #[cfg(feature = "drive")]
    pub fn text_width(&self) -> f64 {
        self.layout().1.size().width
    }

    #[cfg(feature = "drive")]
    pub fn text_height(&self) -> f64 {
        let (layout, container) = self.layout();
        layout.usedRectForTextContainer(&container).size.height
    }

    /// The character at the top of the visible area. `None` at the very top.
    pub fn top_char(&self) -> Option<usize> {
        let top = self.visibleRect().origin.y - self.textContainerInset().height;
        let (layout, container) = self.layout();
        if top <= 0.0 || layout.numberOfGlyphs() == 0 {
            return None;
        }
        // One point down, so a line that starts exactly at the top counts.
        let glyph = layout.glyphIndexForPoint_inTextContainer(NSPoint::new(0.0, top + 1.0), &container);
        Some(layout.characterIndexForGlyphAtIndex(glyph))
    }

    pub fn scroll_to_char(&self, char: usize) {
        let (layout, _) = self.layout();
        if char >= self.string().length() {
            return;
        }
        let glyph = layout.glyphIndexForCharacterAtIndex(char);
        let line = unsafe { layout.lineFragmentRectForGlyphAtIndex_effectiveRange(glyph, std::ptr::null_mut()) };
        self.scrollPoint(NSPoint::new(0.0, line.origin.y + self.textContainerInset().height));
    }

    /// The text in `range` as it should be pasted elsewhere.
    pub fn plain_text(&self, range: NSRange) -> String {
        let Some(storage) = (unsafe { self.textStorage() }) else { return String::new() };
        let mut out = String::new();
        let end = range.location + range.length;
        let mut at = range.location;
        while at < end {
            // Text up to the end of a table cell; the last cell of a row is not marked.
            let mut run = NSRange::new(0, 0);
            let cell_end = unsafe {
                storage.attribute_atIndex_longestEffectiveRange_inRange(
                    &NSString::from_str(CELL_END),
                    at,
                    &mut run,
                    NSRange::new(at, end - at),
                )
            };
            let text = storage.string().substringWithRange(run).to_string();
            out.push_str(if cell_end.is_some() { "\t" } else { &text });
            at = run.location + run.length;
        }
        let mut clean = String::with_capacity(out.len());
        for line in out.replace('\u{2028}', "\n").replace('\u{fffc}', "").split_inclusive('\n') {
            // List markers sit between tabs, which only make sense on screen.
            match line.strip_prefix(MARKER_START).and_then(|l| l.split_once('\t')) {
                Some((marker, text)) => clean.extend([marker, " ", text]),
                None => clean.push_str(line),
            }
        }
        clean
    }
}

/// Keeps the picture of a view at 8 bits per color channel.
///
/// Left alone, macOS may pick 16 bits, which doubles the memory for the page
/// on screen and gains nothing for text. The picture sits in a layer that
/// AppKit adds below the view's own, so that is where the format is set.
pub fn use_plain_color(view: &NSView) {
    let Some(layer) = view.layer() else { return };
    let inner = unsafe { layer.sublayers() };
    for layer in inner.iter().flat_map(|l| l.iter()) {
        layer.setContentsFormat(unsafe { kCAContentsFormatRGBA8Uint });
    }
}

define_class!(
    #[unsafe(super(NSLayoutManager))]
    #[name = "MdviewPageLayout"]
    pub struct PageLayout;

    impl PageLayout {
        /// Rounds the background of inline code. Selection is drawn through
        /// here too and is left as it is.
        #[unsafe(method(fillBackgroundRectArray:count:forCharacterRange:color:))]
        fn fill_background(&self, rects: *const NSRect, count: usize, range: NSRange, fill: &NSColor) {
            if !fill.isEqual(Some(&color(DARK_MODERN.inline_code_bg))) {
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
    }
);

impl PageLayout {
    pub fn new() -> Retained<NSLayoutManager> {
        let this: Retained<Self> = unsafe { msg_send![Self::alloc(), init] };
        this.into_super()
    }
}
