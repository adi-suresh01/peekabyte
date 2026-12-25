//! One window: sidebar on the left, content on the right.

mod copying;
mod finding;
mod news;
mod references;
mod searching;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use dispatch2::{DispatchQueue, DispatchTime, MainThreadBound};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use peekabyte_core::changes::{Part, parts};
use peekabyte_core::doc::Document;
use peekabyte_core::drawing::{Drawing, Source};
use peekabyte_core::files::{self, DiskChange, Eol, FileStamp, Loaded, ReadOnly};
use peekabyte_core::highlight::lang_for_path;
use peekabyte_core::kind::{FileKind, Target, classify, resolve_link};
use peekabyte_core::markdown;
use peekabyte_core::recovery::Recovered;
use peekabyte_core::refs;
use peekabyte_core::seen::date as seen_date;
use peekabyte_core::session::{TabState, WindowState};
use peekabyte_core::tabs::{Mode, OpenFile, Tab, TabId, Tabs};
use peekabyte_core::text::TextBuffer;
use peekabyte_core::theme::{is_light, theme};
#[cfg(feature = "drive")]
use objc2::Message;
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSAutoresizingMaskOptions, NSBackingStoreType, NSButton, NSColorSpace, NSFont,
    NSLayoutAttribute, NSResponder, NSScreen, NSSplitView, NSSplitViewDividerStyle, NSTitlebarAccessoryViewController, NSTextAlignment, NSTextField, NSView, NSWindow, NSWindowDelegate, NSWindowOcclusionState, NSWindowOrderingMode, NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{NSArray, NSIntersectionRect, NSPoint, NSRect, NSSize, NSString, NSURL, ns_string};

use crate::alert::ask;
use crate::decode::file_url;
#[cfg(feature = "drive")]
use crate::editor::EditorView;
use crate::editor::{Editor, EditorEvent, Setup};
use crate::files::kind_of;
use crate::image_view::ImageView;
#[cfg(feature = "drive")]
use crate::images::Images;
use crate::md_view::MdView;
use crate::memory::release_soon;
use crate::pdf_view::{PdfView, Refusal};
use crate::quickopen_panel::{PanelEvent, QuickOpen};
use crate::render::{DETAILS_LINK, DIAGRAM_LINK, FILE_LINK, RenderOptions, color, render};
use crate::seen;
use crate::sidebar::{self, Sidebar, SidebarEvent, icon_button, label};
use crate::tabbar::{self, TabBar, TabEvent, TabLabel};
use crate::support::{self, session_changed};
use crate::toast::Toast;
use crate::watch::{Watcher, real_path};
use finding::Finding;
use news::News;
use references::References;
use searching::Searching;

pub struct Window {
    finding: Finding,
    searching: Searching,
    references: References,
    news: News,
    this: Weak<Window>,
    ns: Retained<NSWindow>,
    /// Shows and hides the sidebar.
    hide_button: Retained<NSButton>,
    /// How much memory the app takes, next to that button.
    memory: Retained<NSTextField>,
    bar: Retained<TabBar>,
    split: Retained<NSSplitView>,
    sidebar: Retained<Sidebar>,
    md: MdView,
    /// Exists only while an image is shown, because even a hidden view keeps
    /// the memory of its picture.
    image: RefCell<Option<Retained<ImageView>>>,
    /// Whether that is a diagram in front of its page.
    is_enlarged: Cell<bool>,
    /// Exists only while a PDF is shown.
    pdf: RefCell<Option<PdfView>>,
    /// Exists only while raw text is shown.
    editor: RefCell<Option<Editor>>,
    toast: Toast,
    quick: RefCell<Option<Retained<QuickOpen>>>,
    watcher: RefCell<Watcher>,
    tabs: RefCell<Tabs>,
    /// The tab whose content is in the view.
    shown: Cell<Option<TabId>>,
    /// The content on disk of a rendered page, to tell whether it changed.
    shown_stamp: Cell<Option<FileStamp>>,
    /// Sections opened in the shown tab, by source offset.
    open_details: RefCell<HashSet<usize>>,
    zoom: Cell<f64>,
    /// Offers to open a folder while there is nothing to show.
    welcome: RefCell<Option<Retained<NSButton>>>,
    /// Files with a copy of their unsaved edits on disk, and the version of the
    /// text in it.
    kept: RefCell<HashMap<PathBuf, u64>>,
    is_keeping: Cell<bool>,
    #[cfg(feature = "drive")]
    opened_outside: RefCell<Vec<String>>,
    open_time: Cell<Duration>,
}

impl Window {
    pub fn new(mtm: MainThreadMarker, zoom: f64) -> Rc<Self> {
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
        ns.setTitle(&NSString::from_str("Peekabyte"));
        // The app brings its windows back itself.
        ns.setRestorable(false);
        // Left alone, macOS may draw with 16 bits per color channel, which
        // doubles the memory of everything on screen and gains nothing here.
        ns.setColorSpace(Some(&NSColorSpace::sRGBColorSpace()));
        ns.setTitlebarAppearsTransparent(true);
        // As small as VS Code gets.
        ns.setContentMinSize(NSSize::new(400.0, 270.0));
        ns.center();
        // In the title bar, so that it is still there when the sidebar is not.
        let hide = icon_button(mtm, ns_string!("sidebar.left"), ns_string!("Show or Hide Sidebar (\u{2318}B)"), sel!(toggleFileList:));
        let memory = label(mtm, "", NSFont::monospacedDigitSystemFontOfSize_weight(11.0, 0.0));
        memory.setAlignment(NSTextAlignment::Right);
        memory.setToolTip(Some(ns_string!("Memory that Peekabyte takes now, as Activity Monitor shows it")));
        let (number, button) = (64.0, 32.0);
        memory.setFrame(NSRect::new(NSPoint::new(0.0, 4.0), NSSize::new(number, 14.0)));
        hide.setFrame(NSRect::new(NSPoint::new(number + 6.0, 0.0), NSSize::new(button, 22.0)));
        let both = NSView::initWithFrame(NSView::alloc(mtm), rect(number + 6.0 + button, 22.0));
        // In the middle, whatever height the title bar has.
        for view in [&*memory as &NSView, &*hide] {
            view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinYMargin | NSAutoresizingMaskOptions::ViewMaxYMargin);
            both.addSubview(view);
        }
        let corner = NSTitlebarAccessoryViewController::new(mtm);
        corner.setLayoutAttribute(NSLayoutAttribute::Right);
        corner.setView(&both);
        ns.addTitlebarAccessoryViewController(&corner);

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
        // The split view would treat anything added to it as another pane.
        let all = NSView::initWithFrame(NSView::alloc(mtm), frame);
        split.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
        all.addSubview(&split);
        ns.setContentView(Some(&all));
        split.setPosition_ofDividerAtIndex(sidebar::WIDTH, 0);
        split.setDelegate(Some(ProtocolObject::from_ref(&*sidebar)));

        let window = Rc::new_cyclic(|this: &Weak<Self>| Self {
            finding: Finding::default(),
            searching: Searching::default(),
            references: References::default(),
            news: News::default(),
            ns,
            hide_button: hide,
            memory,
            bar,
            split,
            sidebar,
            md,
            image: RefCell::default(),
            is_enlarged: Cell::default(),
            pdf: RefCell::default(),
            editor: RefCell::default(),
            toast: Toast::default(),
            quick: RefCell::default(),
            watcher: RefCell::new(Watcher::new(mtm, {
                let this = this.clone();
                move |changed| {
                    if let Some(window) = this.upgrade() {
                        window.changed_on_disk(&changed);
                    }
                }
            })),
            this: this.clone(),
            shown_stamp: Cell::default(),
            tabs: RefCell::default(),
            shown: Cell::default(),
            open_details: RefCell::default(),
            zoom: Cell::new(zoom),
            welcome: RefCell::default(),
            kept: RefCell::default(),
            is_keeping: Cell::default(),
            #[cfg(feature = "drive")]
            opened_outside: RefCell::default(),
            open_time: Cell::default(),
        });
        window.set_colors();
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
                    seen::moved(&from, &to);
                    window.refresh();
                    window.keep_soon();
                }
                SidebarEvent::Trashed(path) => window.close_inside(&path),
                SidebarEvent::Failed(reason) => window.notify(&reason, None),
                SidebarEvent::Listed => {
                    window.update_watcher();
                    session_changed();
                }
            }
        });
        let weak = Rc::downgrade(&window);
        window.md.page().on_link(move |link| {
            if let Some(window) = weak.upgrade() {
                window.follow(link);
            }
        });
        let weak = Rc::downgrade(&window);
        window.md.drawings().on_arrival(move || {
            if let Some(window) = weak.upgrade() {
                window.reload();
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

    /// What is open, for the next launch.
    pub fn snapshot(&self) -> WindowState {
        self.remember_place();
        let tabs = self.tabs.borrow();
        let active = tabs.active().map(|t| t.id);
        let mut expanded: Vec<_> = self.sidebar.listed().into_iter().filter(|p| Some(p) != self.sidebar.folder().as_ref()).collect();
        // Outer folders first, so that inner ones can be found.
        expanded.sort();
        WindowState {
            folder: self.sidebar.folder(),
            tabs: tabs
                .iter()
                .map(|t| TabState { path: t.path.clone(), temporary: t.temporary, raw: t.mode == Mode::Raw, anchor: t.anchor })
                .collect(),
            active: tabs.iter().position(|t| Some(t.id) == active).unwrap_or(0),
            frame: edges(self.ns.frame()),
            sidebar_width: self.sidebar.view().frame().size.width,
            sidebar_visible: self.shows_sidebar(),
            expanded,
        }
    }

    /// Opens what was open before, and unsaved edits that were left behind.
    /// Only the tab on screen is read.
    pub fn restore(&self, state: &WindowState, copies: Vec<Recovered>) {
        let [x, y, width, height] = state.frame;
        if width >= 200.0 && height >= 200.0 {
            let frame = NSRect::new(NSPoint::new(x, y), NSSize::new(width, height));
            // On the screen it was on, which may be gone by now.
            let shared = |s: &NSScreen| {
                let both = NSIntersectionRect(s.frame(), frame).size;
                both.width * both.height
            };
            let screens = NSScreen::screens(self.ns.mtm());
            let screen = screens.iter().filter(|s| shared(s) > 0.0).max_by(|a, b| shared(a).total_cmp(&shared(b)));
            let screen = screen.or_else(|| self.ns.screen());
            self.ns.setFrame_display(self.ns.constrainFrameRect_toScreen(frame, screen.as_deref()), false);
            if state.sidebar_width > 0.0 {
                self.split.setPosition_ofDividerAtIndex(state.sidebar_width, 0);
            }
            if !state.sidebar_visible {
                self.toggle_sidebar();
            }
        }
        if let Some(folder) = state.folder.as_ref().filter(|f| f.is_dir()) {
            self.set_folder(folder);
            for path in &state.expanded {
                self.sidebar.show_path(path, true);
            }
        }
        let mut changed = None;
        {
            let mut tabs = self.tabs.borrow_mut();
            let mut active = tabs.active().map(|t| t.id);
            for (i, tab) in state.tabs.iter().enumerate().filter(|(_, t)| t.path.is_file() || copies.iter().any(|c| c.path == t.path)) {
                let id = tabs.open(&tab.path, tab.temporary);
                let new = tabs.get_mut(id).expect("just opened");
                new.mode = if tab.raw { Mode::Raw } else { Mode::Rendered };
                new.anchor = tab.anchor;
                if i == state.active || active.is_none() {
                    active = Some(id);
                }
            }
            for copy in copies {
                let is_new = tabs.iter().all(|t| t.path != copy.path);
                let id = tabs.open(&copy.path, false);
                let tab = tabs.get_mut(id).expect("just opened");
                if is_new {
                    tab.mode = Mode::Raw;
                }
                let now = files::stamp(&copy.path).ok();
                tab.deleted = now.is_none();
                if now.is_some_and(|now| now != copy.base) {
                    changed = Some(file_name(&copy.path));
                }
                let buffer = TextBuffer::unsaved(copy.text);
                self.kept.borrow_mut().insert(copy.path, buffer.version());
                let eol = if copy.crlf { Eol::CrLf } else { Eol::Lf };
                tab.file = Some(OpenFile { buffer, eol, bom: copy.bom, stamp: copy.base });
                active = active.or(Some(id));
            }
            if let Some(id) = active {
                tabs.activate(id);
            }
        }
        self.refresh();
        if let Some(name) = changed {
            self.notify(&format!("{name} changed on disk. Your edits are kept."), None);
        }
    }

    /// Copies unsaved edits to the app's folder within two seconds, also while
    /// typing goes on.
    fn keep_soon(&self) {
        if self.is_keeping.replace(true) {
            return;
        }
        let window = MainThreadBound::new(self.this.clone(), self.ns.mtm());
        let soon = DispatchTime::try_from(Duration::from_secs(2)).unwrap_or(DispatchTime::NOW);
        let _ = DispatchQueue::main().after(soon, move || {
            let mtm = MainThreadMarker::new().expect("the main queue runs on the main thread");
            if let Some(window) = window.get(mtm).upgrade() {
                window.is_keeping.set(false);
                window.keep_edits();
            }
        });
    }

    fn keep_edits(&self) {
        for tab in self.tabs.borrow().iter().filter(|t| t.is_dirty()) {
            let Some(file) = &tab.file else { continue };
            let version = file.buffer.version();
            if self.kept.borrow_mut().insert(tab.path.clone(), version) != Some(version) {
                support::keep(Recovered {
                    path: tab.path.clone(),
                    base: file.stamp,
                    crlf: file.eol == Eol::CrLf,
                    bom: file.bom,
                    text: file.buffer.text().to_owned(),
                });
            }
        }
        self.forget_old_copies();
    }

    /// Removes copies of edits that were saved or given up.
    fn forget_old_copies(&self) {
        let tabs = self.tabs.borrow();
        self.kept.borrow_mut().retain(|path, _| {
            let is_needed = tabs.iter().any(|t| t.path == *path && t.is_dirty());
            if !is_needed {
                support::forget(path.clone());
            }
            is_needed
        });
    }

    /// Removes all copies, once the user has said what to do with every edit.
    pub fn forget_copies(&self) {
        self.kept.borrow_mut().drain().for_each(|(path, _)| support::forget(path));
    }

    /// Offers to open a folder when there is nothing else to show.
    fn update_welcome(&self) {
        let is_empty = self.is_empty();
        let mut welcome = self.welcome.borrow_mut();
        if !is_empty {
            if let Some(button) = welcome.take() {
                button.removeFromSuperview();
            }
        } else if welcome.is_none()
            && let Some(content) = unsafe { self.md.view().superview() }
        {
            // Without a target, the action goes to the app delegate.
            let title = NSString::from_str("Open Folder");
            let button = unsafe { NSButton::buttonWithTitle_target_action(&title, None, Some(sel!(openFolder:)), self.ns.mtm()) };
            button.sizeToFit();
            let (area, size) = (content.bounds().size, button.frame().size);
            button.setFrameOrigin(NSPoint::new((area.width - size.width) / 2.0, (area.height - size.height) / 2.0));
            button.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewMinXMargin
                    | NSAutoresizingMaskOptions::ViewMaxXMargin
                    | NSAutoresizingMaskOptions::ViewMinYMargin
                    | NSAutoresizingMaskOptions::ViewMaxYMargin,
            );
            content.addSubview(&button);
            *welcome = Some(button);
        }
    }

    /// Shows a folder in the sidebar.
    pub fn set_folder(&self, path: &Path) {
        self.close_search();
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        // `.` and `..` would end up in the title and in the paths of tabs.
        let path = path.canonicalize().unwrap_or(path);
        self.sidebar.set_folder(&path);
        self.watcher.borrow_mut().set_root(&path);
        self.update_watcher();
        // Some may have changed while the app was closed.
        seen::check(&seen::inside(&path));
        let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
        self.ns.setTitle(&NSString::from_str(&name));
        self.update_welcome();
        session_changed();
    }

    pub fn toggle_sidebar(&self) {
        let view = self.sidebar.view();
        if self.shows_sidebar() {
            let focus = self.ns.firstResponder().and_then(|r| r.downcast::<NSView>().ok());
            if focus.is_some_and(|f| f.isDescendantOf(view)) {
                self.focus_content();
            }
            // Taken out, not just hidden, because macOS would leave the line
            // between the two on top of the page.
            view.removeFromSuperview();
            self.split.adjustSubviews();
        } else {
            let width = view.frame().size.width;
            self.split.addSubview_positioned_relativeTo(view, NSWindowOrderingMode::Below, None);
            self.split.adjustSubviews();
            self.split.setPosition_ofDividerAtIndex(width, 0);
        }
    }

    fn shows_sidebar(&self) -> bool {
        unsafe { self.sidebar.view().superview() }.is_some()
    }

    pub fn focus_sidebar(&self) {
        self.close_search();
        if !self.shows_sidebar() {
            self.toggle_sidebar();
        }
        self.ns.makeFirstResponder(Some(self.sidebar.outline()));
    }

    /// Closes the tabs of a file, or of everything in a folder.
    fn close_inside(&self, path: &Path) {
        self.remember_place();
        let mut tabs = self.tabs.borrow_mut();
        let ids: Vec<_> = tabs.iter().filter(|t| t.path.starts_with(path)).map(|t| (t.id, t.is_dirty())).collect();
        for (id, is_dirty) in ids {
            // Edits that are nowhere else stay, and can be saved again.
            if is_dirty {
                tabs.get_mut(id).expect("just listed").deleted = true;
            } else {
                tabs.close(id);
            }
        }
        drop(tabs);
        self.refresh();
    }

    pub fn show(&self) {
        self.ns.makeKeyAndOrderFront(None);
    }

    pub fn set_delegate(&self, delegate: &ProtocolObject<dyn NSWindowDelegate>) {
        self.ns.setDelegate(Some(delegate));
    }

    pub fn folder(&self) -> Option<PathBuf> {
        self.sidebar.folder()
    }

    /// Shows neither a folder nor a file.
    pub fn is_empty(&self) -> bool {
        self.folder().is_none() && self.tabs.borrow().active().is_none()
    }

    /// Puts a new window a little below and beside another one.
    pub fn place_near(&self, other: &Window) {
        let frame = other.ns.frame();
        self.ns.setFrame_display(frame, false);
        // The first call only returns where the next window goes.
        let next = other.ns.cascadeTopLeftFromPoint(NSPoint::new(0.0, 0.0));
        self.ns.cascadeTopLeftFromPoint(next);
    }

    pub fn is(&self, ns: &NSWindow) -> bool {
        std::ptr::eq(&*self.ns, ns)
    }

    /// Shows how much memory the app takes, or nothing.
    pub fn show_memory(&self, bytes: Option<u64>) {
        // One that nobody sees does not need to be right. Test windows are often
        // behind others.
        let is_seen = cfg!(feature = "drive") || self.ns.occlusionState().contains(NSWindowOcclusionState::Visible);
        if bytes.is_some() && !is_seen {
            return;
        }
        let text = bytes.map_or(String::new(), |b| format!("{} MB", (b + (1 << 19)) >> 20));
        if self.memory.stringValue().to_string() != text {
            self.memory.setStringValue(&NSString::from_str(&text));
        }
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
            Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                return self.notify(&format!("No permission to read {}", file_name(path)), None);
            }
            Err(_) => return self.notify(&format!("Not found: {}", path.display()), None),
            Ok(FileKind::External) => return self.open_outside(&file_url(&real_path(path))),
            Ok(FileKind::Blocked) => return self.notify("Peekabyte can't show this file", Some(path)),
            Ok(FileKind::Markdown | FileKind::Image | FileKind::Pdf | FileKind::Text) => {}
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
        if !self.may_close(id) {
            return;
        }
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

    /// Asks what to do with unsaved edits. Returns whether the tab may close.
    fn may_close(&self, id: TabId) -> bool {
        let is_dirty = self.tabs.borrow().iter().any(|t| t.id == id && t.is_dirty());
        if !is_dirty {
            return true;
        }
        // Show what the question is about.
        self.tabs.borrow_mut().activate(id);
        self.refresh();
        let name = self.tabs.borrow().active().map_or(String::new(), |t| file_name(&t.path));
        let question = format!("Do you want to save the changes you made to {name}?");
        match ask(self.ns.mtm(), &question, "Your changes will be lost if you don't save them.", &["Save", "Don't Save", "Cancel"]) {
            0 => self.save(id),
            1 => true,
            _ => false,
        }
    }

    /// Asks about every tab with unsaved edits. Returns whether all may go.
    pub fn may_close_all(&self) -> bool {
        let ids: Vec<_> = self.tabs.borrow().iter().map(|t| t.id).collect();
        ids.into_iter().all(|id| self.may_close(id))
    }

    pub fn save_active(&self) {
        let id = self.tabs.borrow().active().map(|t| t.id);
        if let Some(id) = id {
            self.save(id);
        }
    }

    /// Asks before replacing a file that another program changed: 0 to overwrite
    /// it, 1 to load it instead, 2 to do nothing.
    fn may_overwrite(&self, id: TabId) -> usize {
        let name = {
            let tabs = self.tabs.borrow();
            let Some(tab) = tabs.iter().find(|t| t.id == id && t.is_dirty()) else { return 0 };
            let base = tab.file.as_ref().map(|f| f.stamp);
            // Looks at the disk, because the change may be too recent to have
            // been reported.
            if files::stamp(&tab.path).ok().is_none_or(|now| Some(now) == base) {
                return 0;
            }
            file_name(&tab.path)
        };
        let details = "Another program changed this file after you opened it.";
        ask(self.ns.mtm(), &format!("Replace {name} with your version?"), details, &["Overwrite", "Reload from Disk", "Cancel"])
    }

    /// Writes unsaved edits to disk. Returns false if that failed.
    fn save(&self, id: TabId) -> bool {
        match self.may_overwrite(id) {
            0 => {}
            1 => {
                if let Some(tab) = self.tabs.borrow_mut().get_mut(id) {
                    tab.file = None;
                }
                self.reload();
                self.update_labels();
                return false;
            }
            _ => return false,
        }
        let mut tabs = self.tabs.borrow_mut();
        let Some(tab) = tabs.get_mut(id).filter(|t| t.is_dirty() || t.deleted) else { return true };
        let Some(file) = &mut tab.file else { return true };
        let saved = files::save(&tab.path, file.buffer.text(), file.bom);
        let name = file_name(&tab.path);
        if let Ok(stamp) = saved {
            file.stamp = stamp;
            file.buffer.mark_saved();
            tab.temporary = false;
            tab.deleted = false;
            self.wrote(id, &tab.path, tab.file.as_ref().map_or("", |f| f.buffer.text()), stamp);
        }
        drop(tabs);
        self.update_labels();
        self.forget_old_copies();
        if let Err(error) = saved {
            self.notify(&format!("Couldn't save {name}: {error}"), None);
            return false;
        }
        true
    }

    /// Switches markdown between rendered and raw text, at the same place.
    pub fn toggle_raw(&self) {
        {
            let mut tabs = self.tabs.borrow_mut();
            let Some(tab) = tabs.active_mut().filter(|t| kind_by_name(&t.path) == FileKind::Markdown) else { return };
            tab.mode = if tab.mode == Mode::Raw { Mode::Rendered } else { Mode::Raw };
        }
        self.reload();
        self.focus_content();
    }

    fn has_focus(&self, view: &NSResponder) -> bool {
        self.ns.firstResponder().is_some_and(|r| std::ptr::eq(&*r, view))
    }

    /// Runs `load`, which replaces the content. If the keyboard was with the old
    /// content, it moves to the new.
    fn swap_content(&self, load: impl FnOnce(&Self)) {
        let editor = self.editor.borrow().as_ref().is_some_and(|e| self.has_focus(e.text_view()));
        let pdf = self.pdf.borrow().as_ref().is_some_and(|p| self.has_focus(p.pages()));
        let had_focus = editor || pdf || self.has_focus(self.md.page());
        load(self);
        // The window itself has it when nothing else does.
        if had_focus || self.has_focus(&self.ns) {
            self.focus_content();
        }
    }

    pub fn focus_content(&self) {
        if let Some(pdf) = &*self.pdf.borrow() {
            self.ns.makeFirstResponder(Some(pdf.pages()));
            return;
        }
        match &*self.editor.borrow() {
            Some(editor) => self.ns.makeFirstResponder(Some(editor.text_view())),
            None => self.ns.makeFirstResponder(Some(self.md.page())),
        };
    }

    fn edited(&self, event: EditorEvent) {
        let mut tabs = self.tabs.borrow_mut();
        let Some(tab) = tabs.active_mut() else { return };
        let Some(file) = &mut tab.file else {
            // Every text that can be edited has its file in memory.
            debug_assert!(false, "typed into a text without a file");
            drop(tabs);
            return self.notify("This edit can't be saved. Copy your text and open the file again.", None);
        };
        let was_dirty = file.buffer.is_dirty();
        let undone = match event {
            EditorEvent::Typed(t) => {
                if t.composing {
                    file.buffer.compose(t.at, t.removed, &t.inserted);
                } else {
                    file.buffer.replace(t.at, t.removed, &t.inserted);
                }
                None
            }
            EditorEvent::Undo => file.buffer.undo(),
            EditorEvent::Redo => file.buffer.redo(),
        };
        let is_new = file.buffer.is_dirty() != was_dirty || tab.temporary;
        tab.temporary = false;
        drop(tabs);
        if let (Some(edit), Some(editor)) = (undone, &*self.editor.borrow()) {
            editor.apply(&edit);
        }
        if is_new {
            self.update_labels();
        }
        self.unmark();
        self.look_again();
        self.keep_soon();
    }

    /// Byte offset in the source of what is at the top of the content.
    /// A PDF has places of its own kind.
    fn place(&self) -> usize {
        if let Some(pdf) = &*self.pdf.borrow() {
            return pdf.place();
        }
        self.editor.borrow().as_ref().map_or_else(|| self.md.anchor(), Editor::anchor)
    }

    fn go_to(&self, anchor: usize) {
        if let Some(pdf) = &*self.pdf.borrow() {
            return pdf.go_to(anchor);
        }
        match &*self.editor.borrow() {
            Some(editor) => editor.scroll_to_anchor(anchor),
            None => self.md.scroll_to_anchor(anchor),
        }
    }

    /// Notes how far the shown tab is scrolled.
    fn remember_place(&self) {
        // Behind a diagram, the page does not know its place. It was noted before.
        if self.is_enlarged.get() {
            return;
        }
        let mut tabs = self.tabs.borrow_mut();
        if let Some(tab) = self.shown.get().and_then(|id| tabs.get_mut(id)) {
            tab.anchor = self.place();
        }
    }

    /// Makes the view and the tab strip match `tabs`.
    fn refresh(&self) {
        let active = self.tabs.borrow().active().map(|t| t.id);
        if active != self.shown.get() {
            self.remember_place();
            if let Some(old) = self.shown.get() {
                self.tabs.borrow_mut().get_mut(old).into_iter().for_each(Tab::free_text);
            }
            self.swap_content(|w| {
                // The old content goes first, so two documents are never held at once.
                w.md.clear();
                w.drop_image();
                w.drop_pdf();
                w.drop_editor();
                w.open_details.borrow_mut().clear();
                w.shown.set(active);
                w.look_away();
                w.load();
            });
            let anchor = self.tabs.borrow().active().map_or(0, |t| t.anchor);
            self.go_to(anchor);
            self.look_elsewhere();
            release_soon();
        }
        if let Some(tab) = self.tabs.borrow().active() {
            self.sidebar.show_path(&tab.path, false);
        }
        self.forget_readings();
        self.update_labels();
        self.update_watcher();
        self.update_welcome();
        self.forget_old_copies();
        session_changed();
    }

    /// Tells the watcher what is on show.
    fn update_watcher(&self) {
        let tabs = self.tabs.borrow();
        let mut files: HashSet<_> = tabs.iter().map(|t| real_path(&t.path)).collect();
        files.extend(self.md.images().files().iter().map(|p| real_path(p)));
        files.extend(self.folder().iter().flat_map(|f| seen::inside(f)));
        self.watcher.borrow_mut().set_interest(self.sidebar.listed(), files);
    }

    fn changed_on_disk(&self, changed: &[PathBuf]) {
        let is_picture = self.md.images().files().iter().any(|p| changed.contains(&real_path(p)));
        let mut reload = is_picture;
        let mut conflict = None;
        for tab in self.tabs.borrow_mut().iter_mut().filter(|t| changed.contains(&real_path(&t.path))) {
            let is_shown = self.shown.get() == Some(tab.id);
            let now = files::stamp(&tab.path).ok();
            let was_deleted = std::mem::replace(&mut tab.deleted, now.is_none());
            let base = tab.file.as_ref().map(|f| f.stamp).or(self.shown_stamp.get().filter(|_| is_shown));
            match base.map(|base| files::disk_change(tab.is_dirty(), base, now)) {
                Some(DiskChange::Reload) => {
                    tab.file = None;
                    reload |= is_shown;
                }
                Some(DiskChange::Conflict) => conflict = Some(file_name(&tab.path)),
                Some(DiskChange::None) => reload |= is_shown && was_deleted,
                Some(DiskChange::Deleted) => {}
                // Pictures have no stamp, and hidden tabs are read when shown.
                None => reload |= is_shown && now.is_some(),
            }
        }
        if reload {
            self.md.images().clear();
            self.reload();
        }
        for path in changed.iter().filter(|p| self.sidebar.listed().contains(*p)) {
            self.sidebar.refresh_path(path);
        }
        seen::check(changed);
        if let Some(name) = conflict {
            self.notify(&format!("{name} changed on disk. Your edits are kept."), None);
        }
        self.update_labels();
        self.update_watcher();
    }

    fn update_labels(&self) {
        let tabs = self.tabs.borrow();
        let label = |t: &Tab| {
            let (name, hint) = tabs.label(t);
            TabLabel {
                id: t.id,
                name,
                hint,
                temporary: t.temporary,
                active: Some(t.id) == self.shown.get(),
                dirty: t.is_dirty(),
                deleted: t.deleted,
            }
        };
        self.bar.set_labels(tabs.iter().map(label).collect());
        self.ns.setDocumentEdited(tabs.iter().any(Tab::is_dirty));
    }

    /// Shows the content of the active tab, from memory if it is being edited.
    fn load(&self) {
        let Some((path, mode, is_open)) = self.tabs.borrow().active().map(|t| (t.path.clone(), t.mode, t.file.is_some())) else { return };
        // A deleted file may still be open with unsaved edits.
        let kind = if is_open { Ok(kind_by_name(&path)) } else { kind_of(&path) };
        let kind = match kind {
            Ok(FileKind::Image) if self.show_image(&path) => return self.arrived_whole(&path),
            Ok(FileKind::Pdf) => {
                self.show_pdf(&path);
                return self.arrived_whole(&path);
            }
            Ok(kind @ (FileKind::Markdown | FileKind::Text)) => kind,
            Ok(_) if is_open => FileKind::Text,
            Ok(_) => return self.show_markdown(&path, &Document::message("Peekabyte can't show this file.")),
            Err(_) => return self.show_markdown(&path, &Document::message("This file can't be read.")),
        };
        let is_raw = kind == FileKind::Text || mode == Mode::Raw;
        self.shown_stamp.set(None);
        let mut read_only = None;
        // Asked for first, so that a change while the file is read is noticed later. Text
        // that was open already may be older than the file.
        let date = if is_open { 0 } else { seen_date(&path) };
        if !is_open {
            match files::load(&path) {
                Ok(Loaded::Editable { text, eol, bom, stamp }) => {
                    let file = OpenFile { buffer: TextBuffer::new(text), eol, bom, stamp };
                    self.tabs.borrow_mut().active_mut().expect("checked above").file = Some(file);
                }
                Ok(Loaded::ReadOnly { text, reason }) => {
                    self.notify(match reason {
                        ReadOnly::TooLarge => "Read-only: showing the first 5MB",
                        ReadOnly::NotUtf8 => "Read-only: not valid UTF-8",
                    }, None);
                    read_only = Some(text);
                }
                Err(_) => return self.show_markdown(&path, &Document::message("This file can't be read.")),
            }
        }
        {
            let tabs = self.tabs.borrow();
            let file = tabs.active().and_then(|t| t.file.as_ref());
            let text = read_only.as_deref().or(file.map(|f| f.buffer.text())).unwrap_or("");
            let doc = (kind == FileKind::Markdown).then(|| markdown::parse(text));
            let parts = doc.as_ref().map_or_else(Vec::new, parts);
            let stamp = file.map_or_else(|| files::stamp(&path).ok(), |f| (!f.buffer.is_dirty()).then_some(f.stamp));
            self.arrived(&parts, stamp.map(|s| (s, date)), is_open);
            if is_raw {
                let lang = lang_for_path(&path);
                self.show_editor(text, Setup {
                    eol: file.map_or(Eol::Lf, |f| f.eol),
                    lang,
                    zoom: self.zoom.get(),
                    editable: read_only.is_none(),
                    wraps: matches!(lang, None | Some("markdown")),
                });
            } else {
                self.shown_stamp.set(file.map(|f| f.stamp));
                self.show_page(&path, doc.as_ref().expect("only markdown is shown as a page"), &parts);
                self.mark_news(&parts);
            }
        }
        if !is_raw && let Some(tab) = self.tabs.borrow_mut().active_mut() {
            // Rendering is all that needed the text.
            tab.free_text();
        }
    }

    fn show_markdown(&self, path: &Path, doc: &Document) {
        self.show_page(path, doc, &parts(doc));
    }

    /// Shows a page in place of a text or an image.
    fn show_page(&self, path: &Path, doc: &Document, parts: &[Part]) {
        let options = RenderOptions {
            zoom: self.zoom.get(),
            open_details: &self.open_details.borrow(),
            base_dir: path.parent().unwrap_or(Path::new("/")),
            images: self.md.images(),
            drawings: self.md.drawings(),
        };
        // A diagram can take long, which formulas never do.
        let formulas = doc.formulas().into_iter().map(Source::Formula);
        let diagrams = doc.diagrams().into_iter().map(|text| Source::Diagram(text.to_owned()));
        self.md.drawings().prepare(formulas.chain(diagrams).collect());
        self.drop_editor();
        self.drop_image();
        self.drop_pdf();
        self.md.show(render(doc, &options), parts);
        self.check_references();
    }

    fn show_editor(&self, text: &str, setup: Setup) {
        self.drop_editor();
        self.drop_pdf();
        self.md.clear();
        let page = self.md.view();
        let window = self.this.clone();
        let editor = Editor::new(self.ns.mtm(), page.frame(), text, setup, move |event| {
            if let Some(window) = window.upgrade() {
                window.edited(event);
            }
        });
        self.cover_page(editor.view());
        *self.editor.borrow_mut() = Some(editor);
    }

    fn drop_editor(&self) {
        if let Some(editor) = self.editor.borrow_mut().take() {
            editor.view().removeFromSuperview();
            self.md.view().setHidden(false);
        }
    }

    /// Puts a view where the rendered page is, and hides that.
    fn cover_page(&self, view: &NSView) {
        let page = self.md.view();
        view.setAutoresizingMask(page.autoresizingMask());
        if let Some(content) = unsafe { page.superview() } {
            content.addSubview_positioned_relativeTo(view, NSWindowOrderingMode::Above, Some(page));
        }
        page.setHidden(true);
    }

    /// Shows the content of the active tab again and stays at the same place.
    fn reload(&self) {
        self.close_diagram();
        let anchor = self.place();
        let selection = self.editor.borrow().as_ref().map(|e| e.text_view().selectedRange());
        self.swap_content(Self::load);
        self.go_to(anchor);
        if let (Some(selection), Some(editor)) = (selection, &*self.editor.borrow())
            && selection.location + selection.length <= editor.text_view().string().length()
        {
            editor.text_view().setSelectedRange(selection);
        }
        self.look_again();
    }

    /// Fills the tab with an image. Returns false if the file is not one.
    fn show_image(&self, path: &Path) -> bool {
        self.drop_image();
        let page = self.md.view();
        let view = ImageView::new(self.ns.mtm(), page.frame());
        if !view.show(path) {
            return false;
        }
        self.cover_page(&view);
        *self.image.borrow_mut() = Some(view);
        true
    }

    /// Shows a diagram of the page on its own, in front of the page.
    fn enlarge(&self, drawing: Rc<Drawing>) {
        self.remember_place();
        self.drop_image();
        let view = ImageView::new(self.ns.mtm(), self.md.view().frame());
        view.show_drawing(drawing);
        self.cover_page(&view);
        self.ns.makeFirstResponder(Some(&view));
        self.is_enlarged.set(true);
        *self.image.borrow_mut() = Some(view);
    }

    /// Puts a diagram away that is in front of its page.
    pub fn close_diagram(&self) {
        if self.is_enlarged.get() {
            self.drop_image();
            self.focus_content();
        }
    }

    /// Fills the tab with a PDF, or says why that is not possible.
    fn show_pdf(&self, path: &Path) {
        self.drop_editor();
        self.drop_image();
        self.drop_pdf();
        self.md.clear();
        let window = self.this.clone();
        let on_event = move |event| {
            if let Some(window) = window.upgrade() {
                window.pdf_event(event);
            }
        };
        match PdfView::new(self.ns.mtm(), self.md.view().frame(), path, self.zoom.get(), on_event) {
            Ok(view) => {
                self.cover_page(view.view());
                if view.is_incomplete {
                    self.notify("Form fields and notes of this PDF are not shown", Some(path));
                }
                *self.pdf.borrow_mut() = Some(view);
            }
            Err(Refusal::Locked) => self.show_markdown(path, &Document::message("This PDF needs a password. Peekabyte can't open it.")),
            Err(Refusal::Damaged) => self.show_markdown(path, &Document::message("This PDF can't be read.")),
        }
    }

    fn drop_pdf(&self) {
        if let Some(pdf) = self.pdf.borrow_mut().take() {
            pdf.view().removeFromSuperview();
            self.md.view().setHidden(false);
        }
    }

    /// Opens and draws a PDF without a tab, and tells how that went.
    #[cfg(feature = "drive")]
    pub fn try_pdf(&self, path: &Path) -> String {
        self.show_pdf(path);
        let result = match &*self.pdf.borrow() {
            None => self.md.text().trim().replace(' ', "_"),
            Some(pdf) => {
                let blank = [0.0, 0.5, 1.0].iter().filter(|share| !pdf.draws_something(**share)).count();
                let extra = if pdf.is_incomplete { "_incomplete" } else { "" };
                format!("{}_pages{extra}_{blank}_blank_{}", pdf.state()["pages"], pdf.try_text())
            }
        };
        self.drop_pdf();
        result
    }

    #[cfg(feature = "drive")]
    pub fn with_pdf(&self, action: impl FnOnce(&PdfView)) {
        action(self.pdf.borrow().as_ref().expect("a PDF is on show"));
        self.ns.displayIfNeeded();
    }

    /// Where a point of a page of the PDF is in the window.
    #[cfg(feature = "drive")]
    pub fn pdf_point(&self, page: usize, x: f32, y: f32) -> NSPoint {
        self.pdf.borrow().as_ref().expect("a PDF is on show").in_window(page, x, y)
    }

    /// Whether the search in the PDF is still under way.
    #[cfg(feature = "drive")]
    pub fn is_finding(&self) -> bool {
        self.pdf.borrow().as_ref().is_some_and(|p| p.count_found().is_reading)
    }

    fn drop_image(&self) {
        self.is_enlarged.set(false);
        if let Some(view) = self.image.borrow_mut().take() {
            view.clear();
            view.removeFromSuperview();
            self.md.view().setHidden(false);
        }
    }

    /// The image on screen, if the shown tab is one.
    pub fn shown_image(&self) -> Option<Retained<ImageView>> {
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

    /// Shows everything in the colors of the theme in use.
    pub fn restyle(&self) {
        self.close_diagram();
        self.set_colors();
        self.sidebar.restyle();
        self.md.restyle();
        self.restyle_find();
        self.restyle_search();
        self.bar.setNeedsDisplay(true);
        self.toast.hide();
        if let Some(pdf) = &*self.pdf.borrow() {
            return pdf.restyle();
        }
        match self.shown_image() {
            Some(image) => image.setNeedsDisplay(true),
            None => self.reload(),
        }
    }

    fn set_colors(&self) {
        self.ns.setBackgroundColor(Some(&color(theme().sidebar_bg)));
        let name = unsafe { if is_light() { NSAppearanceNameAqua } else { NSAppearanceNameDarkAqua } };
        self.ns.setAppearance(NSAppearance::appearanceNamed(name).as_deref());
        self.hide_button.setContentTintColor(Some(&color(theme().text)));
        self.memory.setTextColor(Some(&color(theme().tab_inactive_text)));
    }

    pub fn set_zoom(&self, zoom: f64) {
        if self.zoom.replace(zoom) == zoom || self.shown_image().is_some() {
            return;
        }
        if let Some(pdf) = &*self.pdf.borrow() {
            return pdf.set_zoom(zoom);
        }
        self.reload();
    }

    /// Shows the box for finding a file by its name, or closes it.
    pub fn quick_open(&self) {
        let open = self.quick.borrow_mut().take();
        if let Some(panel) = open {
            return panel.close();
        }
        let (Some(folder), Some(content)) = (self.sidebar.folder(), self.ns.contentView()) else { return };
        let window = self.this.clone();
        let panel = QuickOpen::show(self.ns.mtm(), &content, &folder, move |event| {
            let Some(window) = window.upgrade() else { return };
            match event {
                PanelEvent::Open(path) => window.open(&path, false),
                PanelEvent::Closed => {
                    // Frees the list of files.
                    let panel = window.quick.borrow_mut().take();
                    drop(panel);
                    window.focus_content();
                    release_soon();
                }
            }
        });
        *self.quick.borrow_mut() = Some(panel);
    }

    #[cfg(feature = "drive")]
    pub fn quick_panel(&self) -> Option<Retained<QuickOpen>> {
        self.quick.borrow().clone()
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
            self.look_again();
            return;
        }
        if let Some(text) = link.strip_prefix(DIAGRAM_LINK) {
            return self.md.drawings().get(&Source::Diagram(text.to_owned())).into_iter().for_each(|d| self.enlarge(d));
        }
        if let Some((lines, path)) = link.strip_prefix(FILE_LINK).and_then(|l| l.split_once(':')) {
            let lines = refs::lines(&format!(":{lines}")).filter(|_| lines != "0-0");
            return self.open_at(Path::new(path), lines);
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
                // As in `main.rs#L42`.
                if let Some(lines) = heading.as_ref().and_then(|h| refs::lines(&format!("#{h}"))) {
                    return self.open_at(&path, Some(lines));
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
        self.go_to(anchor);
    }

    #[cfg(feature = "drive")]
    pub fn with_editor(&self, action: impl FnOnce(&EditorView)) {
        let view = self.editor.borrow().as_ref().map(|e| e.text_view().retain());
        action(&view.expect("raw text is on show"));
    }

    /// Lays out a markdown file without opening it.
    #[cfg(feature = "drive")]
    pub fn render_only(&self, path: &Path) {
        let Ok(bytes) = std::fs::read(path) else { return };
        self.show_markdown(path, &markdown::parse(&String::from_utf8_lossy(&bytes)));
        self.md.clear();
    }

    #[cfg(feature = "drive")]
    pub fn press(&self, letters: &str, key: u16) {
        use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};
        let letters = NSString::from_str(letters);
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown, NSPoint::new(0.0, 0.0), NSEventModifierFlags::empty(), 0.0, self.ns.windowNumber(), None, &letters, &letters, false, key,
        );
        self.ns.sendEvent(&event.expect("a key"));
    }

    /// Uses the mouse at a point of the window: "down", "drag", "up" or "move".
    #[cfg(feature = "drive")]
    pub fn mouse(&self, what: &str, at: NSPoint, clicks: isize, shift: bool) {
        use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};
        let kind = match what {
            "down" => NSEventType::LeftMouseDown,
            "drag" => NSEventType::LeftMouseDragged,
            "up" => NSEventType::LeftMouseUp,
            _ => NSEventType::MouseMoved,
        };
        let keys = if shift { NSEventModifierFlags::Shift } else { NSEventModifierFlags::empty() };
        let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind, at, keys, 0.0, self.ns.windowNumber(), None, 0, clicks, 1.0,
        );
        let event = event.expect("a mouse event");
        // Sent the way macOS does. It would not send a first click to a window that
        // is behind another, and tests run while people work.
        let pages = self.pdf.borrow().as_ref().map(|p| p.pages().retain()).expect("a PDF is on show");
        match what {
            "down" => {
                let hit = self.ns.contentView().and_then(|v| v.hitTest(at)).expect("inside the window");
                assert!(std::ptr::eq(&*hit, &**pages as *const NSView), "nothing is on top");
                self.ns.makeFirstResponder(Some(&pages));
                pages.mouseDown(&event);
            }
            "drag" => pages.mouseDragged(&event),
            "up" => pages.mouseUp(&event),
            _ => pages.mouseMoved(&event),
        }
    }

    /// Does what a menu item does, whichever view has the keyboard.
    #[cfg(feature = "drive")]
    pub fn perform(&self, action: objc2::runtime::Sel) {
        let has_done = self.ns.firstResponder().is_some_and(|r| unsafe { r.tryToPerform_with(action, None) });
        assert!(has_done, "the content knows {action:?}");
    }

    #[cfg(feature = "drive")]
    pub fn true_shot(&self, path: &Path) {
        use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep};
        type Take = unsafe extern "C" fn(NSRect, u32, u32, u32) -> *mut objc2_core_graphics::CGImage;
        let take = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"CGWindowListCreateImage".as_ptr()) };
        assert!(!take.is_null(), "macOS can still take pictures of windows");
        let take: Take = unsafe { std::mem::transmute(take) };
        let whole = NSRect::new(NSPoint::new(f64::INFINITY, f64::INFINITY), NSSize::new(0.0, 0.0));
        // Only this window, without its shadow, in full resolution.
        let image = unsafe { take(whole, 8, self.ns.windowNumber() as u32, 1 | 8) };
        let image = std::ptr::NonNull::new(image).expect("the window is on screen");
        let rep = unsafe { NSBitmapImageRep::initWithCGImage(objc2::AnyThread::alloc(), image.as_ref()) };
        let png = unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &objc2_foundation::NSDictionary::new()) };
        std::fs::write(path, png.expect("bitmap encodes as PNG").to_vec()).expect("the path is writable");
    }

    #[cfg(feature = "drive")]
    pub fn click_sidebar_button(&self) {
        let bars = self.ns.titlebarAccessoryViewControllers();
        assert!(bars.iter().any(|c| self.hide_button.isDescendantOf(&c.view())), "the button is in the title bar");
        unsafe { self.hide_button.performClick(None) };
    }

    #[cfg(feature = "drive")]
    pub fn close_window(&self) {
        self.ns.performClose(None);
    }

    /// Whether the image or the page on show was drawn at least once.
    #[cfg(feature = "drive")]
    pub fn has_drawn(&self) -> bool {
        match self.shown_image() {
            Some(image) => image.images().has_drawn(),
            None => self.editor.borrow().is_some() || self.md.text().trim().is_empty() || self.md.layout().has_drawn().get(),
        }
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
        let tab = |t: &Tab| serde_json::json!({
            "path": t.path, "temporary": t.temporary, "dirty": t.is_dirty(), "deleted": t.deleted, "raw": t.mode == Mode::Raw,
        });
        let images = self.images().state();
        let image = self.shown_image();
        let selected = {
            let editor = self.editor.borrow();
            let view: &objc2_app_kit::NSTextView = editor.as_ref().map_or(self.md.page(), |e| e.text_view());
            let range = view.selectedRange();
            (range.length > 0).then(|| (range.location, view.string().substringWithRange(range).to_string()))
        };
        serde_json::json!({
            "tabs": tabs.iter().map(tab).collect::<Vec<_>>(),
            "active": tabs.active().map(|t| t.path.clone()),
            "anchor": self.place(),
            "text": self.editor.borrow().as_ref().map_or_else(|| self.md.text(), Editor::text),
            "height": self.md.height(),
            "page_width": self.md.page().text_width(),
            "tables": self.md.page().table_edges(),
            "text_height": self.md.page().text_height(),
            "scroll": self.md.scroll_y(),
            "pdf": self.pdf.borrow().as_ref().map(|p| p.state()),
            "memory_label": Some(self.memory.stringValue().to_string()).filter(|t| !t.is_empty()),
            "is_memory_label_cut": self.memory.intrinsicContentSize().width > self.memory.frame().size.width,
            "diagrams": self.md.drawings().state(),
            "formulas": self.md.drawings().formulas(),
            "references": self.md.references(self.folder().as_deref()),
            "marked_text": self.marked_text(),
            "find": self.finding_state(),
            "search": self.searching.pane.borrow().as_ref().map_or(serde_json::json!({ "open": false }), |p| p.state()),
            "lines": self.editor.borrow().as_ref().map(|e| e.text_view().line_state()),
            "selected": selected.as_ref().map(|(_, text)| text),
            "selected_at": selected.as_ref().map(|(at, _)| at),
            "zoom": self.zoom.get(),
            "tree": self.sidebar.rows(),
            "name_width": self.sidebar.name_width(),
            "chosen": self.sidebar.chosen(),
            "sidebar_width": if self.shows_sidebar() { self.sidebar.view().frame().size.width } else { 0.0 },
            "notice": self.toast.message(),
            "folder": self.folder(),
            "quick_open": self.quick.borrow().is_some(),
            "offers_folder": self.welcome.borrow().is_some(),
            "window_size": self.ns.contentView().map(|v| [v.frame().size.width, v.frame().size.height]),
            "frame": edges(self.ns.frame()),
            "screens": NSScreen::screens(self.ns.mtm()).iter().map(|s| edges(s.frame())).collect::<Vec<_>>(),
            "least_size": [self.ns.contentMinSize().width, self.ns.contentMinSize().height],
            "opened_outside": *self.opened_outside.borrow(),
            "image_edges": self.md.image_edges(),
            "image_zoom": image.as_ref().map(|view| view.zoom()),
            "images": images,
            "focus": if self.has_focus(self.md.page()) || self.pdf.borrow().as_ref().is_some_and(|p| self.has_focus(p.pages())) {
                "page"
            } else if self.editor.borrow().as_ref().is_some_and(|e| self.has_focus(e.text_view())) {
                "editor"
            } else if self.finding.has_focus() {
                "find"
            } else if self.searching.pane.borrow().as_ref().is_some_and(|p| p.has_focus()) {
                "search"
            } else if self.has_focus(&self.ns) {
                "nothing"
            } else {
                "other"
            },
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

fn edges(frame: NSRect) -> [f64; 4] {
    [frame.origin.x, frame.origin.y, frame.size.width, frame.size.height]
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// How a file is shown going by its name alone, for one that may be gone.
fn kind_by_name(path: &Path) -> FileKind {
    classify(path, b"", false)
}
