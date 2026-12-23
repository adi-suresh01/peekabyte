//! Shows a rendered document. One text view holds everything, so selection,
//! copy and find work across the whole document.

use mdview_core::theme::DARK_MODERN;
use objc2::rc::Retained;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSLayoutManager, NSScrollView, NSScrollerStyle, NSTextContainer, NSTextStorage, NSTextView, NSView,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};

use crate::render::{Rendered, color};

const SIDE_PADDING: f64 = 26.0;
const TOP_PADDING: f64 = 14.0;

pub struct MdView {
    scroll: Retained<NSScrollView>,
    text: Retained<NSTextView>,
    /// The text view does not keep its storage alive when built this way.
    storage: Retained<NSTextStorage>,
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

        let text = NSTextView::initWithFrame_textContainer(NSTextView::alloc(mtm), frame, Some(&container));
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
        scroll.setScrollerStyle(NSScrollerStyle::Overlay);
        scroll.setAutohidesScrollers(true);
        scroll.setDrawsBackground(true);
        scroll.setBackgroundColor(&color(DARK_MODERN.content_bg));
        scroll.setDocumentView(Some(&text));
        Self { scroll, text, storage }
    }

    pub fn view(&self) -> &NSView {
        &self.scroll
    }

    pub fn show(&self, rendered: Rendered) {
        self.storage.setAttributedString(&rendered.text);
        self.text.scrollPoint(NSPoint::new(0.0, 0.0));
    }

    #[cfg(feature = "drive")]
    pub fn text(&self) -> String {
        self.text.string().to_string()
    }
}
