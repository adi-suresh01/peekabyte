//! One window: sidebar on the left, content on the right.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use mdview_core::doc::Document;
use mdview_core::highlight::lang_for_path;
use mdview_core::kind::{FileKind, Target, resolve_link};
use mdview_core::markdown;
use mdview_core::tabs::{Tab, TabId, Tabs};
use mdview_core::theme::DARK_MODERN;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSAutoresizingMaskOptions, NSBackingStoreType, NSColorSpace,
     NSSplitView, NSSplitViewDividerStyle, NSView, NSWindow, NSWindowOrderingMode, NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{NSArray, NSPoint, NSRect, NSSize, NSString, NSURL};

use crate::decode::file_url;
use crate::files::kind_of;
use crate::image_view::ImageView;
#[cfg(feature = "drive")]
use crate::images::Images;
use crate::md_view::MdView;
use crate::memory::release_soon;
use crate::render::{DETAILS_LINK, RenderOptions, color, render, render_text};
use crate::sidebar::{self, Sidebar, SidebarEvent};
use crate::tabbar::{self, TabBar, TabEvent, TabLabel};
use crate::toast::Toast;

pub struct Window {
    ns: Retained<NSWindow>,
    bar: Retained<TabBar>,
    split: Retained<NSSplitView>,
    sidebar: Retained<Sidebar>,
    md: MdView,
    /// Exists only while an image is shown, because even a hidden view keeps
    /// the memory of its picture.
    image: RefCell<Option<Retained<ImageView>>>,
    toast: Toast,
    tabs: RefCell<Tabs>,
    /// The tab whose content is in the view.
    shown: Cell<Option<TabId>>,
    /// Sections opened in the shown tab, by source offset.
    open_details: RefCell<HashSet<usize>>,
    zoom: Cell<f64>,
    #[cfg(feature = "drive")]
    opened_outside: RefCell<Vec<String>>,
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
        // Left alone, macOS may draw with 16 bits per color channel, which
        // doubles the memory of everything on screen and gains nothing here.
        ns.setColorSpace(Some(&NSColorSpace::sRGBColorSpace()));
        ns.setTitlebarAppearsTransparent(true);
        ns.setBackgroundColor(Some(&color(DARK_MODERN.sidebar_bg)));
        ns.setAppearance(NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }).as_deref());
        ns.center();

        let split = NSSplitView::initWithFrame(NSSplitView::alloc(mtm), frame);
        split.setVertical(true);
        split.setDividerStyle(NSSplitViewDividerStyle::Thin);
        let sidebar = Sidebar::new(mtm, 800.0);
        let content_width = 1200.0 - sidebar::WIDTH - 1.0;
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
        split.addSubview(sidebar.view());
        split.addSubview(&content);
        ns.setContentView(Some(&split));
        split.setPosition_ofDividerAtIndex(sidebar::WIDTH, 0);
        split.setDelegate(Some(ProtocolObject::from_ref(&*sidebar)));

        let window = Rc::new(Self {
            ns,
            bar,
            split,
            sidebar,
            md,
            image: RefCell::default(),
            toast: Toast::default(),
            tabs: RefCell::default(),
            shown: Cell::default(),
            open_details: RefCell::default(),
            zoom: Cell::new(1.0),
            #[cfg(feature = "drive")]
            opened_outside: RefCell::default(),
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
        window.sidebar.on_event(move |event| {
            let Some(window) = weak.upgrade() else { return };
            match event {
                SidebarEvent::Open { path, temporary } => window.open(&path, temporary),
                SidebarEvent::Moved { from, to } => {
                    window.tabs.borrow_mut().moved(&from, &to);
                    window.refresh();
                }
                SidebarEvent::Trashed(path) => window.close_inside(&path),
                SidebarEvent::Failed(reason) => window.notify(&reason, None),
            }
        });
        let weak = Rc::downgrade(&window);
        window.md.page().on_link(move |link| {
            if let Some(window) = weak.upgrade() {
                window.follow(link);
            }
        });
        let weak = Rc::downgrade(&window);
        window.md.images().on_arrival(move || {
            if let Some(window) = weak.upgrade() {
                window.reload();
            }
        });
        window
    }

    /// Shows a folder in the sidebar.
    pub fn set_folder(&self, path: &Path) {
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        // `.` and `..` would end up in the title and in the paths of tabs.
        let path = path.canonicalize().unwrap_or(path);
        self.sidebar.set_folder(&path);
        let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
        self.ns.setTitle(&NSString::from_str(&name));
    }

    pub fn toggle_sidebar(&self) {
        let view = self.sidebar.view();
        view.setHidden(!view.isHidden());
        self.split.adjustSubviews();
    }

    pub fn focus_sidebar(&self) {
        if self.sidebar.view().isHidden() {
            self.toggle_sidebar();
        }
        self.ns.makeFirstResponder(Some(self.sidebar.outline()));
    }

    /// Closes the tabs of a file, or of everything in a folder.
    fn close_inside(&self, path: &Path) {
        self.remember_place();
        let ids: Vec<_> = self.tabs.borrow().iter().filter(|t| t.path.starts_with(path)).map(|t| t.id).collect();
        for id in ids {
            self.tabs.borrow_mut().close(id);
        }
        self.refresh();
    }

    pub fn show(&self) {
        self.ns.makeKeyAndOrderFront(None);
    }

    pub fn is_key(&self) -> bool {
        self.ns.isKeyWindow()
    }

    /// Opens a file in the way that suits it: as a tab, or in its own app.
    pub fn open(&self, path: &Path, temporary: bool) {
        let started = Instant::now();
        let path = &std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        let is_app = path.extension().is_some_and(|e| e == "app");
        if path.is_dir() && !is_app && self.sidebar.show_path(path, true) {
            return;
        }
        match kind_of(path) {
            Err(_) => return self.notify(&format!("Not found: {}", path.display()), None),
            Ok(FileKind::External) => return self.open_outside(&file_url(path)),
            Ok(FileKind::Blocked) => return self.notify("Mdview can't show this file", Some(path)),
            Ok(FileKind::Markdown | FileKind::Image | FileKind::Text) => {}
        }
        self.toast.hide();
        if self.sidebar.folder().is_none() {
            self.set_folder(path.parent().unwrap_or(Path::new("/")));
        }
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
            self.drop_image();
            self.open_details.borrow_mut().clear();
            self.shown.set(active);
            self.load();
            self.md.scroll_to_anchor(self.tabs.borrow().active().map_or(0, |t| t.anchor));
            release_soon();
        }
        if let Some(tab) = self.tabs.borrow().active() {
            self.sidebar.show_path(&tab.path, false);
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
        let kind = kind_of(&path);
        if matches!(kind, Ok(FileKind::Image)) && self.show_image(&path) {
            return;
        }
        let options = RenderOptions {
            zoom: self.zoom.get(),
            open_details: &self.open_details.borrow(),
            base_dir: path.parent().unwrap_or(Path::new("/")),
            images: self.md.images(),
        };
        let doc = match (kind, std::fs::read(&path)) {
            (Ok(FileKind::Markdown), Ok(bytes)) => markdown::parse(&String::from_utf8_lossy(&bytes)),
            (Ok(FileKind::Text), Ok(bytes)) => {
                let text = String::from_utf8_lossy(&bytes);
                return self.md.show(render_text(&text, lang_for_path(&path), &options));
            }
            (Ok(_), Ok(_)) => Document::message("Mdview can't show this file."),
            _ => Document::message("This file can't be read."),
        };
        self.md.show(render(&doc, &options));
    }

    /// Renders the shown tab again and stays at the same place.
    fn reload(&self) {
        let anchor = self.md.anchor();
        self.load();
        self.md.scroll_to_anchor(anchor);
    }

    /// Fills the tab with an image. Returns false if the file is not one.
    fn show_image(&self, path: &Path) -> bool {
        self.drop_image();
        let page = self.md.view();
        let view = ImageView::new(self.ns.mtm(), page.frame());
        let Some(content) = (unsafe { page.superview() }).filter(|_| view.show(path)) else { return false };
        view.setAutoresizingMask(page.autoresizingMask());
        content.addSubview_positioned_relativeTo(&view, NSWindowOrderingMode::Above, Some(page));
        page.setHidden(true);
        *self.image.borrow_mut() = Some(view);
        true
    }

    fn drop_image(&self) {
        if let Some(view) = self.image.borrow_mut().take() {
            view.clear();
            view.removeFromSuperview();
        }
        self.md.view().setHidden(false);
    }

    /// The image on screen, if the shown tab is one.
    fn shown_image(&self) -> Option<Retained<ImageView>> {
        self.image.borrow().clone()
    }

    /// Zooms the image on screen by `steps`, or fits it again. Returns false if
    /// there is no image.
    pub fn zoom_image(&self, steps: Option<i32>) -> bool {
        let Some(image) = self.shown_image() else { return false };
        match steps {
            Some(steps) => image.step_zoom(steps),
            None => image.fit(),
        }
        true
    }

    pub fn set_zoom(&self, zoom: f64) {
        if self.zoom.replace(zoom) != zoom && self.shown_image().is_none() {
            self.reload();
        }
    }

    fn notify(&self, message: &str, file: Option<&Path>) {
        if let Some(content) = unsafe { self.md.view().superview() } {
            self.toast.show(self.ns.mtm(), &content, message, file);
        }
    }

    /// Shows the file that the message on screen is about in Finder.
    pub fn reveal_file(&self) {
        if let Some(path) = self.toast.file() {
            NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[file_url(&path)]));
        }
        self.toast.hide();
    }

    /// Hands an address to its default app. Only documents, media and web
    /// addresses may get here.
    fn open_outside(&self, url: &NSURL) {
        #[cfg(feature = "drive")]
        self.opened_outside.borrow_mut().extend(url.absoluteString().map(|s| s.to_string()));
        #[cfg(not(feature = "drive"))]
        NSWorkspace::sharedWorkspace().openURL(url);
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
            return;
        }
        let Some(from) = self.tabs.borrow().active().map(|t| t.path.clone()) else { return };
        match resolve_link(link, from.parent().unwrap_or(Path::new("/"))) {
            Target::Heading(name) => self.md.scroll_to_name(&name),
            Target::Web(url) => {
                if let Some(url) = NSURL::URLWithString(&NSString::from_str(&url)) {
                    self.open_outside(&url);
                }
            }
            Target::File { mut path, heading } => {
                // Notes often link to each other without the ending.
                if path.extension().is_none() && !path.exists() && path.with_extension("md").exists() {
                    path.set_extension("md");
                }
                self.open(&path, false);
                let is_shown = self.tabs.borrow().active().is_some_and(|t| t.path == path);
                if let Some(heading) = heading.filter(|_| is_shown) {
                    self.md.scroll_to_name(&heading);
                }
            }
            Target::Ignored => {}
        }
    }

    #[cfg(feature = "drive")]
    pub fn activate_path(&self, path: &Path) {
        let path = std::path::absolute(path).expect("a path");
        let id = self.tabs.borrow().iter().find(|t| t.path == path).expect("the tab is open").id;
        self.tabs.borrow_mut().activate(id);
        self.refresh();
    }

    /// The images on screen: those of the page, or the one that fills the tab.
    #[cfg(feature = "drive")]
    pub fn images(&self) -> Images {
        self.shown_image().map_or(self.md.images().clone(), |view| view.images().clone())
    }

    #[cfg(feature = "drive")]
    pub fn scroll_to(&self, anchor: usize) {
        self.md.scroll_to_anchor(anchor);
    }

    #[cfg(feature = "drive")]
    pub fn draw_now(&self) {
        self.ns.displayIfNeeded();
    }

    #[cfg(feature = "drive")]
    pub fn sidebar(&self) -> &Sidebar {
        &self.sidebar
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
        let images = self.images().counts();
        let image = self.shown_image();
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
            "tree": self.sidebar.rows(),
            "name_width": self.sidebar.name_width(),
            "chosen": self.sidebar.chosen(),
            "sidebar_width": if self.sidebar.view().isHidden() { 0.0 } else { self.sidebar.view().frame().size.width },
            "notice": self.toast.message(),
            "opened_outside": *self.opened_outside.borrow(),
            "image_edges": self.md.image_edges(),
            "image_zoom": image.as_ref().map(|view| view.zoom()),
            "images": { "shown": images.0, "failed": images.1 },
            "is_8_bit": crate::page::is_8_bit(match &image {
                Some(view) => view,
                None => self.md.page(),
            }),
            "open_ms": self.open_time.get().as_millis() as u64,
        })
    }
}

fn rect(width: f64, height: f64) -> NSRect {
    NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, height))
}
