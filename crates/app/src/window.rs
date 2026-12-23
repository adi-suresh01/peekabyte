//! One window: sidebar on the left, content on the right.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use mdview_core::markdown;
use mdview_core::tabs::{Tab, TabId, Tabs};
use mdview_core::theme::DARK_MODERN;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSAutoresizingMaskOptions, NSBackingStoreType, NSBorderType, NSBox,
    NSBoxType, NSColor, NSSplitView, NSSplitViewDividerStyle, NSTitlePosition, NSView, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

use crate::md_view::MdView;
use crate::render::{DETAILS_LINK, RenderOptions, color, render};
use crate::tabbar::{self, TabBar, TabEvent, TabLabel};

const SIDEBAR_WIDTH: f64 = 260.0;

pub struct Window {
    ns: Retained<NSWindow>,
    bar: Retained<TabBar>,
    md: MdView,
    tabs: RefCell<Tabs>,
    /// The tab whose content is in the view.
    shown: Cell<Option<TabId>>,
    /// Sections opened in the shown tab, by source offset.
    open_details: RefCell<HashSet<usize>>,
    zoom: Cell<f64>,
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
        let content_width = 1200.0 - SIDEBAR_WIDTH - 1.0;
        let content = NSView::initWithFrame(NSView::alloc(mtm), rect(content_width, 800.0));
        let bar_frame = NSRect::new(NSPoint::new(0.0, 800.0 - tabbar::HEIGHT), NSSize::new(content_width, tabbar::HEIGHT));
        let bar = TabBar::new(mtm, bar_frame);
        bar.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewMinYMargin);
        let md = MdView::new(mtm, rect(content_width, 800.0 - tabbar::HEIGHT));
        md.view().setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        content.addSubview(md.view());
        content.addSubview(&bar);
        split.addSubview(&sidebar);
        split.addSubview(&content);
        ns.setContentView(Some(&split));
        split.setPosition_ofDividerAtIndex(SIDEBAR_WIDTH, 0);

        let window = Rc::new(Self {
            ns,
            bar,
            md,
            tabs: RefCell::default(),
            shown: Cell::default(),
            open_details: RefCell::default(),
            zoom: Cell::new(1.0),
            open_time: Cell::default(),
        });
        let weak = Rc::downgrade(&window);
        window.bar.on_event(move |event| {
            let Some(window) = weak.upgrade() else { return };
            match event {
                TabEvent::Activate(id) => window.tabs.borrow_mut().activate(id),
                TabEvent::Keep(id) => window.tabs.borrow_mut().keep(id),
                TabEvent::Close(id) => return window.close(id),
            }
            window.refresh();
        });
        let weak = Rc::downgrade(&window);
        window.md.page().on_link(move |link| {
            if let Some(window) = weak.upgrade() {
                window.follow(link);
            }
        });
        window
    }

    pub fn show(&self) {
        self.ns.makeKeyAndOrderFront(None);
    }

    pub fn is_key(&self) -> bool {
        self.ns.isKeyWindow()
    }

    pub fn open(&self, path: &Path, temporary: bool) {
        let started = Instant::now();
        self.tabs.borrow_mut().open(path, temporary);
        self.refresh();
        self.ns.displayIfNeeded();
        self.open_time.set(started.elapsed());
    }

    pub fn close_tab(&self) {
        let active = self.tabs.borrow().active().map(|t| t.id);
        match active {
            Some(id) => self.close(id),
            None => self.ns.performClose(None),
        }
    }

    fn close(&self, id: TabId) {
        self.remember_place();
        self.tabs.borrow_mut().close(id);
        self.refresh();
    }

    pub fn reopen_tab(&self) {
        self.tabs.borrow_mut().reopen_closed();
        self.refresh();
    }

    pub fn step_tab(&self, by: isize) {
        self.tabs.borrow_mut().step(by);
        self.refresh();
    }

    /// Notes how far the shown tab is scrolled, before its content goes away.
    fn remember_place(&self) {
        let mut tabs = self.tabs.borrow_mut();
        if let Some(tab) = self.shown.get().and_then(|id| tabs.get_mut(id)) {
            tab.anchor = self.md.anchor();
        }
    }

    /// Makes the view and the tab strip match `tabs`.
    fn refresh(&self) {
        let active = self.tabs.borrow().active().map(|t| t.id);
        if active != self.shown.get() {
            self.remember_place();
            // The old content goes first, so two documents are never held at once.
            self.md.clear();
            self.open_details.borrow_mut().clear();
            self.shown.set(active);
            self.load();
            self.md.scroll_to_anchor(self.tabs.borrow().active().map_or(0, |t| t.anchor));
        }
        let tabs = self.tabs.borrow();
        let label = |t: &Tab| {
            let (name, hint) = tabs.label(t);
            TabLabel { id: t.id, name, hint, temporary: t.temporary, active: Some(t.id) == self.shown.get() }
        };
        self.bar.set_labels(tabs.iter().map(label).collect());
    }

    /// Reads and renders the active tab's file.
    fn load(&self) {
        let Some(path) = self.tabs.borrow().active().map(|t| t.path.clone()) else { return };
        let Ok(bytes) = std::fs::read(path) else { return };
        let doc = markdown::parse(&String::from_utf8_lossy(&bytes));
        let open_details = &self.open_details.borrow();
        self.md.show(render(&doc, &RenderOptions { zoom: self.zoom.get(), open_details }));
    }

    pub fn set_zoom(&self, zoom: f64) {
        if self.zoom.replace(zoom) != zoom {
            let anchor = self.md.anchor();
            self.load();
            self.md.scroll_to_anchor(anchor);
        }
    }

    /// Passes a find command to the page, wherever the keyboard focus is.
    pub fn find(&self, sender: Option<&AnyObject>) {
        self.ns.makeFirstResponder(Some(self.md.page()));
        unsafe { self.md.page().performTextFinderAction(sender) };
    }

    fn follow(&self, link: &str) {
        if let Some(id) = link.strip_prefix(DETAILS_LINK).and_then(|id| id.parse().ok()) {
            let mut open = self.open_details.borrow_mut();
            if !open.remove(&id) {
                open.insert(id);
            }
            drop(open);
            let y = self.md.scroll_y();
            self.load();
            self.md.set_scroll_y(y);
        } else if let Some(name) = link.strip_prefix('#') {
            self.md.scroll_to_name(name);
        }
    }

    #[cfg(feature = "drive")]
    pub fn activate_path(&self, path: &Path) {
        let id = self.tabs.borrow().iter().find(|t| t.path == path).expect("the tab is open").id;
        self.tabs.borrow_mut().activate(id);
        self.refresh();
    }

    #[cfg(feature = "drive")]
    pub fn scroll_to(&self, anchor: usize) {
        self.md.scroll_to_anchor(anchor);
    }

    #[cfg(feature = "drive")]
    pub fn md(&self) -> &MdView {
        &self.md
    }

    #[cfg(feature = "drive")]
    pub fn resize(&self, width: f64, height: f64) {
        self.ns.setContentSize(NSSize::new(width, height));
    }

    #[cfg(feature = "drive")]
    pub fn frame_view(&self) -> Option<Retained<NSView>> {
        unsafe { self.ns.contentView()?.superview() }
    }

    #[cfg(feature = "drive")]
    pub fn state(&self) -> serde_json::Value {
        let tabs = self.tabs.borrow();
        let tab = |t: &Tab| serde_json::json!({ "path": t.path, "temporary": t.temporary });
        serde_json::json!({
            "tabs": tabs.iter().map(tab).collect::<Vec<_>>(),
            "active": tabs.active().map(|t| t.path.clone()),
            "anchor": self.md.anchor(),
            "text": self.md.text(),
            "height": self.md.height(),
            "page_width": self.md.page().text_width(),
            "tables": self.md.page().table_edges(),
            "text_height": self.md.page().text_height(),
            "scroll": self.md.scroll_y(),
            "finding": self.md.is_finding(),
            "zoom": self.zoom.get(),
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
