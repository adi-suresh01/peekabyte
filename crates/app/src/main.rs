//! Mdview: a lightweight markdown viewer for macOS.

mod alert;
mod decode;
mod download;
mod editor;
#[cfg(feature = "drive")]
mod drive;
mod files;
mod image_view;
mod images;
mod md_view;
mod memory;
mod menu;
mod page;
mod render;
mod sidebar;
mod tabbar;
mod text_box;
mod toast;
mod watch;
mod window;

#[cfg(feature = "drive")]
use std::cell::OnceCell;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
#[cfg(feature = "drive")]
use std::time::Instant;

use dispatch2::{DispatchQueue, MainThreadBound};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSApplicationTerminateReply, NSWindow, NSWindowDelegate,
};
use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol};

use window::Window;

pub struct AppState {
    #[cfg(feature = "drive")]
    started: Instant,
    /// Time from launch until the first file was on screen.
    #[cfg(feature = "drive")]
    first_shown: OnceCell<std::time::Duration>,
    windows: RefCell<Vec<Rc<Window>>>,
    zoom_percent: Cell<i32>,
    #[cfg(feature = "drive")]
    driver: RefCell<Option<drive::Driver>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MdviewAppDelegate"]
    #[ivars = AppState]
    pub struct AppDelegate;

    unsafe impl NSObjectProtocol for AppDelegate {}

    unsafe impl NSWindowDelegate for AppDelegate {
        #[unsafe(method(windowShouldClose:))]
        fn should_close(&self, ns: &NSWindow) -> bool {
            let window = self.ivars().windows.borrow().iter().find(|w| w.is(ns)).cloned();
            window.is_none_or(|w| w.may_close_all())
        }

        #[unsafe(method(windowWillClose:))]
        fn will_close(&self, notification: &NSNotification) {
            let ns = notification.object().and_then(|o| o.downcast::<NSWindow>().ok());
            // Dropped after this event, because AppKit still uses the window now.
            let (closed, open) = self.ivars().windows.take().into_iter().partition(|w| ns.as_ref().is_some_and(|ns| w.is(ns)));
            *self.ivars().windows.borrow_mut() = open;
            let closed: Vec<Rc<Window>> = closed;
            let closed = MainThreadBound::new(closed, self.mtm());
            DispatchQueue::main().exec_async(move || drop(closed));
        }
    }

    unsafe impl NSApplicationDelegate for AppDelegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _: &NSNotification) {
            self.launch();
        }

        #[unsafe(method(applicationShouldTerminate:))]
        fn should_quit(&self, _: &NSApplication) -> NSApplicationTerminateReply {
            let windows = self.ivars().windows.borrow().clone();
            if windows.iter().all(|w| w.may_close_all()) {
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

        #[unsafe(method(saveTab:))]
        fn save_tab(&self, _: Option<&AnyObject>) {
            self.with_front(Window::save_active);
        }

        #[unsafe(method(toggleRaw:))]
        fn toggle_raw(&self, _: Option<&AnyObject>) {
            self.with_front(Window::toggle_raw);
        }

        #[unsafe(method(findInFile:))]
        fn find_in_file(&self, sender: Option<&AnyObject>) {
            self.with_front(|w| w.find(sender));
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
        fn drive_tick(&self, timer: &objc2_foundation::NSTimer) {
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
            zoom_percent: Cell::new(100),
            #[cfg(feature = "drive")]
            driver: RefCell::default(),
        };
        let this = Self::alloc(mtm).set_ivars(state);
        unsafe { msg_send![super(this), init] }
    }

    fn launch(&self) {
        let mtm = self.mtm();
        menu::install(mtm);
        let window = Window::new(mtm);
        window.set_delegate(ProtocolObject::from_ref(self));
        self.ivars().windows.borrow_mut().push(window.clone());
        if let Some(path) = std::env::args_os().nth(1).map(PathBuf::from) {
            if path.is_dir() {
                window.set_folder(&path);
            } else {
                window.open(&path, false);
            }
        }
        window.show();
        // Test runs stay in the background so they do not steal the keyboard.
        #[cfg(not(feature = "drive"))]
        NSApplication::sharedApplication(mtm).activate();
        #[cfg(feature = "drive")]
        drive::start(self);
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
