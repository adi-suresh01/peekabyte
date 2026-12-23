//! Shows a rendered document. One text view holds everything, so selection,
//! copy and find work across the whole document.

use std::cell::RefCell;

use mdview_core::theme::DARK_MODERN;
use objc2::rc::Retained;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSLayoutManager, NSScrollView, NSTextContainer, NSTextStorage, NSTextView, NSView,
};
use objc2_foundation::{NSAttributedString, NSPoint, NSRange, NSRect, NSSize};

use objc2_quartz_core::kCAContentsFormatRGBA8Uint;

use crate::render::{BlockPlace, Rendered, color};

const SIDE_PADDING: f64 = 26.0;
const TOP_PADDING: f64 = 14.0;

define_class!(
    #[unsafe(super(NSTextView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MdviewPage"]
    struct PageView;

    impl PageView {
        #[unsafe(method(viewWillDraw))]
        fn view_will_draw(&self) {
            use_plain_color(self);
            unsafe { msg_send![super(self), viewWillDraw] }
        }
    }
);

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

pub struct MdView {
    scroll: Retained<NSScrollView>,
    text: Retained<PageView>,
    /// The text view does not keep its storage alive when built this way.
    storage: Retained<NSTextStorage>,
    layout: Retained<NSLayoutManager>,
    container: Retained<NSTextContainer>,
    blocks: RefCell<Vec<BlockPlace>>,
}

impl MdView {
    pub fn new(mtm: MainThreadMarker, frame: NSRect) -> Self {
        // Building the layout manager by hand selects TextKit 1, which is what
        // draws text blocks and tables.
        let storage = NSTextStorage::new();
        let layout = NSLayoutManager::new();
        layout.setAllowsNonContiguousLayout(true);
        storage.addLayoutManager(&layout);
        let container = NSTextContainer::initWithSize(
            NSTextContainer::alloc(),
            NSSize::new(frame.size.width - 2.0 * SIDE_PADDING, f64::MAX),
        );
        container.setWidthTracksTextView(true);
        container.setLineFragmentPadding(0.0);
        layout.addTextContainer(&container);

        let text: Retained<PageView> = unsafe {
            msg_send![PageView::alloc(mtm), initWithFrame: frame, textContainer: &*container]
        };
        text.setEditable(false);
        text.setSelectable(true);
        text.setVerticallyResizable(true);
        text.setHorizontallyResizable(false);
        text.setMinSize(NSSize::new(0.0, frame.size.height));
        text.setMaxSize(NSSize::new(f64::MAX, f64::MAX));
        text.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        text.setTextContainerInset(NSSize::new(SIDE_PADDING, TOP_PADDING));
        text.setBackgroundColor(&color(DARK_MODERN.content_bg));

        let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), frame);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setDrawsBackground(true);
        scroll.setBackgroundColor(&color(DARK_MODERN.content_bg));
        scroll.setDocumentView(Some(&text));
        Self { scroll, text, storage, layout, container, blocks: RefCell::default() }
    }

    pub fn view(&self) -> &NSView {
        &self.scroll
    }

    pub fn show(&self, rendered: Rendered) {
        self.storage.setAttributedString(&rendered.text);
        *self.blocks.borrow_mut() = rendered.blocks;
        self.text.scrollPoint(NSPoint::new(0.0, 0.0));
    }

    /// Drops the document, so a hidden or empty view holds no content.
    pub fn clear(&self) {
        self.storage.setAttributedString(&NSAttributedString::new());
        self.blocks.borrow_mut().clear();
    }

    /// Source offset of whatever is at the top of the view.
    pub fn anchor(&self) -> usize {
        let top = self.scroll.contentView().bounds().origin.y - TOP_PADDING;
        if top <= 0.0 || self.storage.length() == 0 {
            return 0;
        }
        // One point down, so a line that starts exactly at the top counts.
        let glyph = self.layout.glyphIndexForPoint_inTextContainer(NSPoint::new(0.0, top + 1.0), &self.container);
        let char = self.layout.characterIndexForGlyphAtIndex(glyph);
        let blocks = self.blocks.borrow();
        let at = blocks.partition_point(|b| b.text.location <= char).saturating_sub(1);
        blocks.get(at).map_or(0, |b| {
            b.src.start + scale(char.saturating_sub(b.text.location), b.text.length, b.src.len())
        })
    }

    pub fn scroll_to_anchor(&self, anchor: usize) {
        let blocks = self.blocks.borrow();
        let at = blocks.partition_point(|b| b.src.start <= anchor).saturating_sub(1);
        let Some(b) = blocks.get(at).filter(|_| anchor > 0) else {
            return self.text.scrollPoint(NSPoint::new(0.0, 0.0));
        };
        let inside = anchor.saturating_sub(b.src.start).min(b.src.len());
        let char = b.text.location + scale(inside, b.src.len(), b.text.length.saturating_sub(1));
        // Everything above has to be laid out for the position to be exact.
        self.layout.ensureLayoutForCharacterRange(NSRange::new(0, char + 1));
        let glyph = self.layout.glyphIndexForCharacterAtIndex(char);
        let line = unsafe { self.layout.lineFragmentRectForGlyphAtIndex_effectiveRange(glyph, std::ptr::null_mut()) };
        // Lay out one screen further down too. The text view is only as tall as
        // what has been laid out, and it cannot scroll past its own end.
        let screen = NSRect::new(line.origin, self.scroll.contentView().bounds().size);
        self.layout.ensureLayoutForBoundingRect_inTextContainer(screen, &self.container);
        self.text.sizeToFit();
        self.text.scrollPoint(NSPoint::new(0.0, line.origin.y + TOP_PADDING));
    }

    #[cfg(feature = "drive")]
    pub fn text(&self) -> String {
        self.text.string().to_string()
    }
}

/// `n` out of `from`, as a share of `to`.
fn scale(n: usize, from: usize, to: usize) -> usize {
    if from == 0 { 0 } else { (n as u64 * to as u64 / from as u64) as usize }
}
