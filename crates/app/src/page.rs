//! The text view that shows a rendered document.

use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSClipView, NSGraphicsContext, NSLayoutManager, NSPasteboard, NSPasteboardType, NSPasteboardTypeString, NSTextContainer,
    NSTextStorage, NSTextView, NSViewBoundsDidChangeNotification, NSViewFrameDidChangeNotification,
};
use objc2_foundation::{NSArray, NSNotification, NSNotificationCenter, NSPoint, NSRange, NSRect, NSSize, NSString};

use crate::layout::TextLayout;
use crate::render::{CELL_END, MARKER_START, SOURCE, TableFit};
use crate::strips::Strips;

type LinkHandler = Box<dyn Fn(&str)>;

#[derive(Default)]
pub struct State {
    on_link: RefCell<Option<LinkHandler>>,
    tables: RefCell<Vec<TableFit>>,
    strips: Strips,
    /// Whether a strip is being drawn. Nothing else should draw the page.
    is_painting: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSTextView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PeekabytePage"]
    #[ivars = State]
    pub struct PageView;

    impl PageView {
        #[unsafe(method(clickedOnLink:atIndex:))]
        fn clicked_on_link(&self, link: &AnyObject, _: usize) {
            if let (Some(link), Some(handler)) = (link.downcast_ref::<NSString>(), &*self.ivars().on_link.borrow()) {
                handler(&link.to_string());
            }
        }

        /// Escape.
        #[unsafe(method(cancelOperation:))]
        fn cancel(&self, _: Option<&AnyObject>) {
            let app = NSApplication::sharedApplication(self.mtm());
            unsafe { app.sendAction_to_from(sel!(putFindAway:), None, Some(self)) };
        }

        /// The strips on top show everything, so this view needs no picture.
        #[unsafe(method(wantsUpdateLayer))]
        fn wants_update_layer(&self) -> bool {
            true
        }

        #[unsafe(method(updateLayer))]
        fn update_layer(&self) {}

        #[unsafe(method(drawRect:))]
        fn draw(&self, area: NSRect) {
            if self.ivars().is_painting.get() {
                // What draws the text leaves only the place of the text open for drawing.
                NSGraphicsContext::saveGraphicsState_class();
                let () = unsafe { msg_send![super(self), drawRect: area] };
                NSGraphicsContext::restoreGraphicsState_class();
                if let Some(layout) = unsafe { self.layoutManager() }.and_then(|l| l.downcast::<TextLayout>().ok()) {
                    layout.draw_bars(area, self.textContainerOrigin());
                }
            }
        }

        /// Otherwise macOS scrolls ahead of what is drawn.
        #[unsafe(method(isCompatibleWithResponsiveScrolling))]
        fn scrolls_ahead() -> bool {
            false
        }

        #[unsafe(method(scrolled:))]
        fn scrolled(&self, _: &NSNotification) {
            self.cover();
        }

        #[unsafe(method(viewDidChangeBackingProperties))]
        fn moved_to_other_screen(&self) {
            let () = unsafe { msg_send![super(self), viewDidChangeBackingProperties] };
            self.cover();
        }

        #[unsafe(method(setNeedsDisplayInRect:avoidAdditionalLayout:))]
        fn redraw_text(&self, area: NSRect, avoids_layout: bool) {
            let () = unsafe { msg_send![super(self), setNeedsDisplayInRect: area, avoidAdditionalLayout: avoids_layout] };
            self.ivars().strips.redraw(area);
        }

        #[unsafe(method(setNeedsDisplayInRect:))]
        fn redraw(&self, area: NSRect) {
            let () = unsafe { msg_send![super(self), setNeedsDisplayInRect: area] };
            self.ivars().strips.redraw(area);
        }

        #[unsafe(method(setNeedsDisplay:))]
        fn redraw_all(&self, is_needed: bool) {
            let () = unsafe { msg_send![super(self), setNeedsDisplay: is_needed] };
            if is_needed {
                self.ivars().strips.redraw(self.bounds());
            }
        }

        /// Lays the whole page out again when the width changes, and keeps the
        /// same line at the top.
        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            if size.width == self.frame().size.width {
                let () = unsafe { msg_send![super(self), setFrameSize: size] };
                return self.cover();
            }
            let top = top_char(self);
            self.fit_tables(size.width);
            let () = unsafe { msg_send![super(self), setFrameSize: size] };
            self.lay_out();
            if let Some(top) = top {
                scroll_to_char(self, top);
            }
            self.cover();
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

    /// Keeps up with a scroll view, once the page is in it.
    pub fn follow(&self, clip: &NSClipView) {
        clip.setPostsBoundsChangedNotifications(true);
        clip.setPostsFrameChangedNotifications(true);
        let center = NSNotificationCenter::defaultCenter();
        for change in unsafe { [NSViewBoundsDidChangeNotification, NSViewFrameDidChangeNotification] } {
            unsafe { center.addObserver_selector_name_object(self, sel!(scrolled:), Some(change), Some(clip)) };
        }
        self.setWantsLayer(true);
        self.cover();
    }

    fn cover(&self) {
        if let Some(scroll) = self.enclosingScrollView() {
            self.ivars().strips.cover(self, scroll.contentView().bounds());
        }
    }

    /// Some time after it rushed past.
    pub fn calm_down(&self) {
        self.ivars().strips.stop_waiting();
        self.cover();
    }

    /// Lets go of what is drawn.
    pub fn clear(&self) {
        self.ivars().strips.clear();
    }

    /// Draws a part of the page.
    pub fn paint(&self, area: NSRect, context: &NSGraphicsContext) {
        self.ivars().is_painting.set(true);
        self.displayRectIgnoringOpacity_inContext(area, context);
        self.ivars().is_painting.set(false);
    }

    pub fn is_painting(&self) -> bool {
        self.ivars().is_painting.get()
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
        // Another document may be just as high.
        self.cover();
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

    /// How sharp the least sharp part on show is. 1 is with all the pixels of the screen.
    #[cfg(feature = "drive")]
    pub fn sharpness(&self) -> f64 {
        let scale = self.window().map_or(1.0, |w| w.backingScaleFactor());
        let strips = self.layer().and_then(|l| unsafe { l.sublayers() });
        strips.iter().flatten().map(|s| s.contentsScale() / scale).fold(1.0, f64::min)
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
            let text = with_sources(&storage, run);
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

/// A piece of text with the source of each diagram in its place.
fn with_sources(storage: &NSTextStorage, range: NSRange) -> String {
    let text = storage.string().substringWithRange(range).to_string();
    if !text.contains('\u{fffc}') {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    let mut at = range.location;
    for c in text.chars() {
        let name = NSString::from_str(SOURCE);
        let source = (c == '\u{fffc}').then(|| unsafe { storage.attribute_atIndex_effectiveRange(&name, at, std::ptr::null_mut()) });
        match source.flatten().and_then(|s| s.downcast::<NSString>().ok()) {
            Some(source) => out += &source.to_string(),
            None => out.push(c),
        }
        at += c.len_utf16();
    }
    out
}

/// The character at the top of the visible area. `None` at the very top.
pub fn top_char(view: &NSTextView) -> Option<usize> {
    let top = view.visibleRect().origin.y - view.textContainerInset().height;
    let (layout, container) = unsafe { (view.layoutManager()?, view.textContainer()?) };
    if top <= 0.0 || layout.numberOfGlyphs() == 0 {
        return None;
    }
    // One point down, so a line that starts exactly at the top counts.
    let glyph = layout.glyphIndexForPoint_inTextContainer(NSPoint::new(0.0, top + 1.0), &container);
    Some(layout.characterIndexForGlyphAtIndex(glyph))
}

pub fn scroll_to_char(view: &NSTextView, char: usize) {
    let Some(layout) = (unsafe { view.layoutManager() }).filter(|_| char < view.string().length()) else { return };
    let glyph = layout.glyphIndexForCharacterAtIndex(char);
    let line = unsafe { layout.lineFragmentRectForGlyphAtIndex_effectiveRange(glyph, std::ptr::null_mut()) };
    view.scrollPoint(NSPoint::new(0.0, line.origin.y + view.textContainerInset().height));
}

/// Where a piece of the text is in its view.
pub fn rect_of(view: &NSTextView, (start, len): (u32, u32)) -> Option<NSRect> {
    let (layout, container) = unsafe { (view.layoutManager()?, view.textContainer()?) };
    let chars = NSRange::new(start as usize, len as usize);
    if chars.location + chars.length > view.string().length() {
        return None;
    }
    let glyphs = unsafe { layout.glyphRangeForCharacterRange_actualCharacterRange(chars, std::ptr::null_mut()) };
    let r = layout.boundingRectForGlyphRange_inTextContainer(glyphs, &container);
    let origin = view.textContainerOrigin();
    Some(NSRect::new(NSPoint::new(r.origin.x + origin.x, r.origin.y + origin.y), r.size))
}

/// Brings a piece of the text into the middle, unless it can be seen already.
/// `covered` is how much of the top something else hides.
pub fn reveal(view: &NSTextView, piece: (u32, u32), covered: f64) {
    let Some(r) = rect_of(view, piece) else { return };
    let seen = view.visibleRect();
    let (top, bottom) = (r.origin.y, r.origin.y + r.size.height);
    if top < seen.origin.y + covered || bottom > seen.origin.y + seen.size.height {
        let y = (top + bottom - seen.size.height) / 2.0;
        view.scrollPoint(NSPoint::new(seen.origin.x, y.round().max(0.0)));
    }
    // Sideways, for long lines that do not wrap.
    let around = NSRect::new(NSPoint::new((r.origin.x - 60.0).max(0.0), r.origin.y), NSSize::new(r.size.width + 120.0, r.size.height));
    view.scrollRectToVisible(around);
}

/// Whether the picture of a view on screen has 8 bits per color channel.
#[cfg(feature = "drive")]
pub fn is_8_bit(view: &objc2_app_kit::NSView) -> bool {
    use objc2_quartz_core::CALayer;
    // The picture is a private type that describes its format in its text.
    fn is_8_bit(layer: &CALayer) -> bool {
        let contents: Option<Retained<objc2::runtime::NSObject>> = unsafe { msg_send![layer, contents] };
        let inner = unsafe { layer.sublayers() };
        contents.is_none_or(|c| !format!("{c:?}").contains("RGhA")) && inner.is_none_or(|l| l.iter().all(|l| is_8_bit(&l)))
    }
    view.layer().is_some_and(|l| is_8_bit(&l))
}

/// How many pixels the pictures of a layer and those in it have together. macOS may
/// keep several of one layer.
#[cfg(feature = "drive")]
pub fn picture_pixels(layer: &objc2_quartz_core::CALayer) -> f64 {
    let contents: Option<Retained<objc2::runtime::NSObject>> = unsafe { msg_send![layer, contents] };
    let text = contents.map_or(String::new(), |c| format!("{c:?}"));
    // Each is described as (buffer [width height] format).
    let sizes = text.split("(buffer [").skip(1).filter_map(|b| b.split(']').next()?.split_once(' '));
    let own: f64 = sizes.filter_map(|(w, h)| Some(w.parse::<f64>().ok()? * h.parse::<f64>().ok()?)).sum();
    own + unsafe { layer.sublayers() }.iter().flatten().map(|l| picture_pixels(&l)).sum::<f64>()
}
