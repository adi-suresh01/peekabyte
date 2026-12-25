//! Peekabyte: a lightweight markdown viewer for macOS.

mod alert;
mod bars;
mod decode;
mod drawings;
mod download;
mod editor;
#[cfg(feature = "drive")]
mod drive;
mod files;
mod find_bar;
mod gutter;
mod image_view;
mod images;
mod layout;
mod md_view;
mod memory;
mod menu;
mod page;
mod pdf_text;
mod pdf_view;
mod picture;
mod quickopen_panel;
mod render;
mod search_pane;
mod seen;
mod sidebar;
mod strips;
mod support;
mod tabbar;
mod text_box;
mod title_bar;
mod toast;
mod watch;
mod window;

#[cfg(feature = "drive")]
use std::cell::OnceCell;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
#[cfg(feature = "drive")]
use std::time::Instant;

use dispatch2::{DispatchQueue, MainThreadBound};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSApplicationTerminateReply, NSControlStateValueOff,
    NSControlStateValueOn, NSMenuItem, NSPasteboard, NSWindow, NSWindowDelegate,
};
#[cfg(not(feature = "drive"))]
use objc2_foundation::NSUserDefaults;
use objc2_foundation::{
    NSArray, NSDate, NSDistributedNotificationCenter, NSNotification, NSObject, NSObjectProtocol, NSRunLoop, NSRunLoopCommonModes, NSTimer, NSURL, ns_string,
};
use peekabyte_core::kind::window_for;
use peekabyte_core::session::{Session, WindowState};
use peekabyte_core::theme::{Appearance, set_light};

use window::Window;

pub struct AppState {
    #[cfg(feature = "drive")]
    started: Instant,
    /// Time from launch until the first file was on screen.
    #[cfg(feature = "drive")]
    first_shown: OnceCell<std::time::Duration>,
    windows: RefCell<Vec<Rc<Window>>>,
    /// What to open once the app has launched. `None` from then on.
    waiting: RefCell<Option<Vec<PathBuf>>>,
    zoom_percent: Cell<i32>,
    appearance: Cell<Appearance>,
    hides_memory: Cell<bool>,
    /// The session is saved, and windows only close because the app does.
    is_quitting: Cell<bool>,
    #[cfg(feature = "drive")]
    driver: RefCell<Option<drive::Driver>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PeekabyteAppDelegate"]
    #[ivars = AppState]
    pub struct AppDelegate;

    unsafe impl NSObjectProtocol for AppDelegate {}

    unsafe impl NSWindowDelegate for AppDelegate {
        #[unsafe(method(windowShouldClose:))]
        fn should_close(&self, ns: &NSWindow) -> bool {
            let window = self.ivars().windows.borrow().iter().find(|w| w.is(ns)).cloned();
            window.is_none_or(|w| w.may_close_all())
        }

        #[unsafe(method(windowDidBecomeKey:))]
        fn became_key(&self, notification: &NSNotification) {
            let ns = notification.object().and_then(|o| o.downcast::<NSWindow>().ok());
            let window = self.ivars().windows.borrow().iter().find(|w| ns.as_ref().is_some_and(|ns| w.is(ns))).cloned();
            if let Some(window) = window {
                window.is_back();
            }
        }

        #[cfg(not(feature = "drive"))]
        #[unsafe(method(windowDidResignKey:))]
        fn resigned_key(&self, notification: &NSNotification) {
            let ns = notification.object().and_then(|o| o.downcast::<NSWindow>().ok());
            let window = self.ivars().windows.borrow().iter().find(|w| ns.as_ref().is_some_and(|ns| w.is(ns))).cloned();
            if let Some(window) = window {
                window.went_away();
            }
        }

        #[unsafe(method(windowDidResize:))]
        fn resized(&self, notification: &NSNotification) {
            let ns = notification.object().and_then(|o| o.downcast::<NSWindow>().ok());
            // Not there yet while a window is being made.
            let window = self.ivars().windows.borrow().iter().find(|w| ns.as_ref().is_some_and(|ns| w.is(ns))).cloned();
            if let Some(window) = window {
                window.resized();
            }
        }

        #[unsafe(method(windowWillClose:))]
        fn will_close(&self, notification: &NSNotification) {
            let ns = notification.object().and_then(|o| o.downcast::<NSWindow>().ok());
            if self.ivars().windows.borrow().len() == 1 && !self.ivars().is_quitting.get() {
                self.save_session();
            }
            // Dropped after this event, because AppKit still uses the window now.
            let (closed, open) = self.ivars().windows.take().into_iter().partition(|w| ns.as_ref().is_some_and(|ns| w.is(ns)));
            *self.ivars().windows.borrow_mut() = open;
            let closed: Vec<Rc<Window>> = closed;
            closed.iter().for_each(|w| w.forget_copies());
            let closed = MainThreadBound::new(closed, self.mtm());
            DispatchQueue::main().exec_async(move || drop(closed));
        }
    }

    unsafe impl NSApplicationDelegate for AppDelegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _: &NSNotification) {
            self.launch();
        }

        /// Files and folders from Finder, the Dock and the `md` command.
        #[unsafe(method(application:openURLs:))]
        fn open_urls(&self, _: &NSApplication, urls: &NSArray<NSURL>) {
            let paths = urls.iter().filter(|u| u.isFileURL()).filter_map(|u| u.path());
            let paths: Vec<_> = paths.map(|p| PathBuf::from(p.to_string())).collect();
            if let Some(waiting) = &mut *self.ivars().waiting.borrow_mut() {
                waiting.extend(paths);
                return;
            }
            for path in paths {
                self.open_path(&path);
            }
        }

        #[unsafe(method(applicationShouldTerminate:))]
        fn should_quit(&self, _: &NSApplication) -> NSApplicationTerminateReply {
            let windows = self.ivars().windows.borrow().clone();
            if windows.iter().all(|w| w.may_close_all()) {
                self.save_session();
                windows.iter().for_each(|w| w.forget_copies());
                seen::save();
                support::finish();
                // macOS closes one window after the other now, and all were open.
                self.ivars().is_quitting.set(true);
                NSApplicationTerminateReply::TerminateNow
            } else {
                NSApplicationTerminateReply::TerminateCancel
            }
        }

        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn quits_with_last_window(&self, _: &NSApplication) -> bool {
            true
        }
    }

    /// Menu commands.
    impl AppDelegate {
        #[unsafe(method(closeTab:))]
        fn close_tab(&self, _: Option<&AnyObject>) {
            self.with_front(Window::close_tab);
        }

        #[unsafe(method(reopenTab:))]
        fn reopen_tab(&self, _: Option<&AnyObject>) {
            self.with_front(Window::reopen_tab);
        }

        #[unsafe(method(openFolder:))]
        fn open_folder(&self, _: Option<&AnyObject>) {
            if let Some(path) = alert::pick_path(self.mtm()) {
                self.open_path(&path);
            }
        }

        #[unsafe(method(saveTab:))]
        fn save_tab(&self, _: Option<&AnyObject>) {
            self.with_front(Window::save_active);
        }

        #[unsafe(method(quickOpen:))]
        fn quick_open(&self, _: Option<&AnyObject>) {
            self.with_front(Window::quick_open);
        }

        #[unsafe(method(toggleRaw:))]
        fn toggle_raw(&self, _: Option<&AnyObject>) {
            self.with_front(Window::toggle_raw);
        }

        #[unsafe(method(copyWithSource:))]
        fn copy_with_source(&self, _: Option<&AnyObject>) {
            self.with_front(|w| w.copy_with_source(&NSPasteboard::generalPasteboard()));
        }

        #[unsafe(method(findInFile:))]
        fn find_in_file(&self, _: Option<&AnyObject>) {
            self.with_front(|w| w.find(false));
        }

        #[unsafe(method(replaceInFile:))]
        fn replace_in_file(&self, _: Option<&AnyObject>) {
            self.with_front(|w| w.find(true));
        }

        #[unsafe(method(findInFolder:))]
        fn find_in_folder(&self, _: Option<&AnyObject>) {
            self.with_front(Window::search_folder);
        }

        #[unsafe(method(putFindAway:))]
        fn put_find_away(&self, _: Option<&AnyObject>) {
            self.with_front(|w| {
                w.close_diagram();
                w.close_find();
                w.unmark();
            });
        }

        #[unsafe(method(findNext:))]
        fn find_next(&self, _: Option<&AnyObject>) {
            self.with_front(|w| w.find_step(1));
        }

        #[unsafe(method(findPrevious:))]
        fn find_previous(&self, _: Option<&AnyObject>) {
            self.with_front(|w| w.find_step(-1));
        }

        #[unsafe(method(nextChange:))]
        fn next_change(&self, _: Option<&AnyObject>) {
            self.with_front(|w| w.step_change(1));
        }

        #[unsafe(method(previousChange:))]
        fn previous_change(&self, _: Option<&AnyObject>) {
            self.with_front(|w| w.step_change(-1));
        }

        #[unsafe(method(zoomIn:))]
        fn zoom_in(&self, _: Option<&AnyObject>) {
            self.zoom(Some(1));
        }

        #[unsafe(method(zoomOut:))]
        fn zoom_out(&self, _: Option<&AnyObject>) {
            self.zoom(Some(-1));
        }

        #[unsafe(method(zoomReset:))]
        fn zoom_reset(&self, _: Option<&AnyObject>) {
            self.zoom(None);
        }

        #[unsafe(method(useDarkTheme:))]
        fn use_dark(&self, _: Option<&AnyObject>) {
            self.set_appearance(Appearance::Dark);
        }

        #[unsafe(method(useLightTheme:))]
        fn use_light(&self, _: Option<&AnyObject>) {
            self.set_appearance(Appearance::Light);
        }

        #[unsafe(method(useSystemTheme:))]
        fn use_system_look(&self, _: Option<&AnyObject>) {
            self.set_appearance(Appearance::System);
        }

        #[unsafe(method(systemLookChanged:))]
        fn system_look_changed(&self, _: &NSNotification) {
            self.update_theme();
        }

        #[unsafe(method(toggleMemory:))]
        fn toggle_memory(&self, _: Option<&AnyObject>) {
            self.ivars().hides_memory.set(!self.ivars().hides_memory.get());
            self.count_memory();
            support::session_changed();
        }

        #[unsafe(method(memoryTick:))]
        fn memory_tick(&self, _: &NSTimer) {
            self.count_memory();
        }

        /// Puts a check mark next to the theme in use, and to what is on show.
        #[unsafe(method(validateMenuItem:))]
        fn validate(&self, item: &NSMenuItem) -> bool {
            let theme = match item.action() {
                Some(a) if a == sel!(useDarkTheme:) => Some(Appearance::Dark),
                Some(a) if a == sel!(useLightTheme:) => Some(Appearance::Light),
                Some(a) if a == sel!(useSystemTheme:) => Some(Appearance::System),
                _ => None,
            };
            let is_on = if item.action() == Some(sel!(toggleMemory:)) {
                Some(!self.ivars().hides_memory.get())
            } else {
                theme.map(|t| t == self.ivars().appearance.get())
            };
            if let Some(is_on) = is_on {
                item.setState(if is_on { NSControlStateValueOn } else { NSControlStateValueOff });
            }
            true
        }

        #[unsafe(method(toggleFileList:))]
        fn toggle_sidebar(&self, _: Option<&AnyObject>) {
            self.with_front(Window::toggle_sidebar);
        }

        #[unsafe(method(focusFileList:))]
        fn focus_sidebar(&self, _: Option<&AnyObject>) {
            self.with_front(Window::focus_sidebar);
        }

        #[unsafe(method(revealFile:))]
        fn reveal_file(&self, _: Option<&AnyObject>) {
            self.with_front(Window::reveal_file);
        }

        #[unsafe(method(nextTab:))]
        fn next_tab(&self, _: Option<&AnyObject>) {
            self.with_front(|w| w.step_tab(1));
        }

        #[unsafe(method(previousTab:))]
        fn previous_tab(&self, _: Option<&AnyObject>) {
            self.with_front(|w| w.step_tab(-1));
        }
    }

    #[cfg(feature = "drive")]
    impl AppDelegate {
        #[unsafe(method(driveTick:))]
        fn drive_tick(&self, timer: &NSTimer) {
            drive::tick(self, timer);
        }
    }
);

impl AppDelegate {
    fn new(mtm: MainThreadMarker, #[cfg(feature = "drive")] started: Instant) -> Retained<Self> {
        let state = AppState {
            #[cfg(feature = "drive")]
            started,
            #[cfg(feature = "drive")]
            first_shown: OnceCell::new(),
            windows: RefCell::default(),
            waiting: RefCell::new(Some(Vec::new())),
            zoom_percent: Cell::new(100),
            appearance: Cell::default(),
            hides_memory: Cell::default(),
            is_quitting: Cell::default(),
            #[cfg(feature = "drive")]
            driver: RefCell::default(),
        };
        let this = Self::alloc(mtm).set_ivars(state);
        unsafe { msg_send![super(this), init] }
    }

    fn launch(&self) {
        let mtm = self.mtm();
        menu::install(mtm);
        let session = support::dir().map(Session::load).unwrap_or_default();
        self.ivars().zoom_percent.set(((session.zoom * 100.0).round() as i32).clamp(50, 300));
        self.ivars().appearance.set(session.appearance);
        self.ivars().hides_memory.set(session.hides_memory);
        self.update_theme();
        // macOS tells every app when its look changes.
        unsafe {
            NSDistributedNotificationCenter::defaultCenter().addObserver_selector_name_object(
                self,
                sel!(systemLookChanged:),
                Some(ns_string!("AppleInterfaceThemeChangedNotification")),
                None,
            );
        }
        let mut copies = support::copies();
        // Paths from the command line, and those Finder sent before launch ended.
        let mut paths = self.ivars().waiting.take().unwrap_or_default();
        paths.extend(std::env::args_os().skip(1).map(PathBuf::from));
        // Edits go back to the window that had the file open, or else to the one of its
        // folder.
        let windows = &session.windows;
        let owner = |path: &Path| {
            let open = windows.iter().position(|w| w.tabs.iter().any(|t| t.path == path));
            open.or_else(|| windows.iter().position(|w| w.folder.as_ref().is_some_and(|f| path.starts_with(f))))
        };
        for (i, state) in windows.iter().enumerate() {
            let (own, rest): (Vec<_>, _) = copies.into_iter().partition(|c| owner(&c.path) == Some(i));
            copies = rest;
            // Everything in it may be gone, such as text from the terminal after a while.
            if !own.is_empty() || state.folder.as_ref().is_some_and(|f| f.is_dir()) || state.tabs.iter().any(|t| t.path.is_file()) {
                self.new_window().restore(state, own);
            }
        }
        if !copies.is_empty() || self.ivars().windows.borrow().is_empty() {
            let window = self.front().unwrap_or_else(|| self.new_window());
            window.restore(&WindowState::default(), copies);
        }
        for window in &*self.ivars().windows.borrow() {
            window.show();
        }
        for path in paths {
            self.open_path(&path);
        }
        self.count_memory_from_now_on();
        // Test runs stay in the background so they do not steal the keyboard.
        #[cfg(not(feature = "drive"))]
        NSApplication::sharedApplication(mtm).activate();
        #[cfg(feature = "drive")]
        drive::start(self);
    }

    /// Opens a folder in its own window, and a file in the window of its folder.
    fn open_path(&self, path: &Path) {
        // Finder and the shell may name the same place in different ways.
        let path = watch::real_path(&std::path::absolute(path).unwrap_or_else(|_| path.to_owned()));
        let is_folder = path.is_dir() && path.extension().is_none_or(|e| e != "app");
        let index = {
            let windows = self.ivars().windows.borrow();
            let folders: Vec<_> = windows.iter().map(|w| w.folder().unwrap_or_default()).collect();
            let own = folders.iter().position(|f| *f == path);
            let around = window_for(&path, &folders).filter(|i| !folders[*i].as_os_str().is_empty());
            // A window that shows nothing yet is there to be used.
            if is_folder { own } else { around }.or_else(|| windows.iter().position(|w| w.is_empty()))
        };
        let window = match index {
            // The window in front comes last.
            Some(i) => {
                let window = self.ivars().windows.borrow_mut().remove(i);
                self.ivars().windows.borrow_mut().push(window.clone());
                window
            }
            None => self.new_window(),
        };
        if !is_folder {
            window.open(&path, false);
        } else if window.folder().as_ref() != Some(&path) {
            window.set_folder(&path);
        }
        window.show();
    }

    fn new_window(&self) -> Rc<Window> {
        let window = Window::new(self.mtm(), f64::from(self.ivars().zoom_percent.get()) / 100.0);
        if let Some(front) = self.front() {
            window.place_near(&front);
        }
        window.set_delegate(ProtocolObject::from_ref(self));
        self.ivars().windows.borrow_mut().push(window.clone());
        window
    }

    /// Notes what is open, for the next launch.
    fn save_session(&self) {
        let windows: Vec<_> = self.ivars().windows.borrow().iter().map(|w| w.snapshot()).collect();
        // The last window has just closed, and was noted before that.
        if let Some(dir) = support::dir().filter(|_| !windows.is_empty()) {
            let zoom = f64::from(self.ivars().zoom_percent.get()) / 100.0;
            let _ = Session { windows, zoom, appearance: self.ivars().appearance.get(), hides_memory: self.ivars().hides_memory.get() }.save(dir);
        }
    }

    /// Shows which files changed.
    fn show_dots(&self) {
        let windows = self.ivars().windows.borrow().clone();
        windows.iter().for_each(|w| w.show_dots());
    }

    /// The window that commands go to.
    fn front(&self) -> Option<Rc<Window>> {
        let windows = self.ivars().windows.borrow();
        windows.iter().find(|w| w.is_key()).or(windows.last()).cloned()
    }

    /// Zooms the image in front, or else the text of every window by `steps` of
    /// 10%. Without `steps`, goes back to normal.
    fn zoom(&self, steps: Option<i32>) {
        if self.front().is_some_and(|w| w.zoom_image(steps)) {
            return;
        }
        let percent = &self.ivars().zoom_percent;
        percent.set(steps.map_or(100, |s| (percent.get() + s * 10).clamp(50, 300)));
        for window in &*self.ivars().windows.borrow() {
            window.set_zoom(f64::from(percent.get()) / 100.0);
        }
    }

    fn set_appearance(&self, appearance: Appearance) {
        self.ivars().appearance.set(appearance);
        self.update_theme();
        support::session_changed();
    }

    /// Keeps the number in the title bar right. The first one is a little late,
    /// because the app takes more while it starts.
    fn count_memory_from_now_on(&self) {
        let timer = unsafe {
            NSTimer::initWithFireDate_interval_target_selector_userInfo_repeats(
                NSTimer::alloc(),
                &NSDate::dateWithTimeIntervalSinceNow(2.0),
                2.0,
                self,
                sel!(memoryTick:),
                None,
                true,
            )
        };
        // It can wait until the computer is awake for something else.
        timer.setTolerance(1.0);
        unsafe { NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes) };
    }

    fn count_memory(&self) {
        let bytes = (!self.ivars().hides_memory.get()).then(memory::footprint);
        self.ivars().windows.borrow().iter().for_each(|w| w.show_memory(bytes));
    }

    /// Draws everything again if the theme is not the one in use.
    fn update_theme(&self) {
        #[cfg(feature = "drive")]
        let system_is_light = drive::system_is_light();
        // The setting is only there while macOS is dark.
        #[cfg(not(feature = "drive"))]
        let system_is_light = NSUserDefaults::standardUserDefaults().stringForKey(ns_string!("AppleInterfaceStyle")).is_none();
        if set_light(self.ivars().appearance.get().is_light(system_is_light)) {
            self.ivars().windows.borrow().iter().for_each(|w| w.restyle());
        }
    }

    fn with_front(&self, action: impl FnOnce(&Window)) {
        if let Some(window) = self.front() {
            action(&window);
        }
    }
}

fn main() {
    memory::start_lean();
    #[cfg(feature = "drive")]
    let started = Instant::now();
    let mtm = MainThreadMarker::new().expect("main runs on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    let delegate = AppDelegate::new(
        mtm,
        #[cfg(feature = "drive")]
        started,
    );
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.run();
}
