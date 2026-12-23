//! One window: sidebar on the left, content on the right.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use mdview_core::markdown;
use mdview_core::theme::DARK_MODERN;
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSBackingStoreType, NSBorderType, NSBox,
    NSBoxType, NSColor, NSSplitView, NSSplitViewDividerStyle, NSTitlePosition, NSView, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

use crate::md_view::MdView;
use crate::render::{RenderOptions, color, render};

const SIDEBAR_WIDTH: f64 = 260.0;

pub struct Window {
    ns: Retained<NSWindow>,
    split: Retained<NSSplitView>,
    md: MdView,
    path: RefCell<Option<PathBuf>>,
    open_time: Cell<Duration>,
}

impl Window {
    pub fn new(mtm: MainThreadMarker) -> Rc<Self> {
        let frame = rect(1200.0, 800.0);
        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable
            | NSWindowStyleMask::Resizable;
        let ns = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                frame,
                style,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        // Rust owns the window, so closing it must not release it a second time.
        unsafe { ns.setReleasedWhenClosed(false) };
        ns.setTitle(&NSString::from_str("Mdview"));
        ns.setTitlebarAppearsTransparent(true);
        ns.setBackgroundColor(Some(&color(DARK_MODERN.sidebar_bg)));
        ns.setAppearance(NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }).as_deref());
        ns.center();

        let split = NSSplitView::initWithFrame(NSSplitView::alloc(mtm), frame);
        split.setVertical(true);
        split.setDividerStyle(NSSplitViewDividerStyle::Thin);
        let sidebar = filled_box(mtm, rect(SIDEBAR_WIDTH, 800.0), &color(DARK_MODERN.sidebar_bg));
        let md = MdView::new(mtm, rect(1200.0 - SIDEBAR_WIDTH - 1.0, 800.0));
        split.addSubview(&sidebar);
        split.addSubview(md.view());
        ns.setContentView(Some(&split));
        split.setPosition_ofDividerAtIndex(SIDEBAR_WIDTH, 0);

        Rc::new(Self { ns, split, md, path: RefCell::default(), open_time: Cell::default() })
    }

    pub fn show(&self) {
        self.ns.makeKeyAndOrderFront(None);
    }

    pub fn open(&self, path: &Path) {
        let started = Instant::now();
        let Ok(bytes) = std::fs::read(path) else { return };
        let source = String::from_utf8_lossy(&bytes);
        let doc = markdown::parse(&source);
        self.md.show(render(&doc, &RenderOptions { zoom: 1.0 }));
        self.ns.displayIfNeeded();
        *self.path.borrow_mut() = Some(path.to_owned());
        self.open_time.set(started.elapsed());
    }

    #[cfg(feature = "drive")]
    pub fn frame_view(&self) -> Option<Retained<NSView>> {
        unsafe { self.split.superview() }
    }

    #[cfg(feature = "drive")]
    pub fn state(&self) -> serde_json::Value {
        let path = self.path.borrow();
        serde_json::json!({
            "tabs": path.iter().map(|p| serde_json::json!({ "path": p })).collect::<Vec<_>>(),
            "active": 0,
            "text": self.md.text(),
            "open_ms": self.open_time.get().as_millis() as u64,
        })
    }
}

fn rect(width: f64, height: f64) -> NSRect {
    NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, height))
}

fn filled_box(mtm: MainThreadMarker, frame: NSRect, fill: &NSColor) -> Retained<NSBox> {
    let b = NSBox::initWithFrame(NSBox::alloc(mtm), frame);
    b.setBoxType(NSBoxType::Custom);
    b.setTitlePosition(NSTitlePosition::NoTitle);
    #[expect(deprecated)]
    b.setBorderType(NSBorderType::NoBorder);
    b.setFillColor(fill);
    b
}
