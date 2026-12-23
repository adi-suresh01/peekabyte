//! Mdview: a lightweight markdown viewer for macOS.

#[cfg(feature = "drive")]
mod drive;
mod md_view;
mod render;
mod text_box;
mod window;

use std::cell::{OnceCell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate};
use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol};

use window::Window;

pub struct AppState {
    started: OnceCell<Instant>,
    /// Time from launch until the first file was on screen.
    #[cfg(feature = "drive")]
    first_shown: OnceCell<std::time::Duration>,
    windows: RefCell<Vec<Rc<Window>>>,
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

    unsafe impl NSApplicationDelegate for AppDelegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _: &NSNotification) {
            self.launch();
        }

        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn quits_with_last_window(&self, _: &NSApplication) -> bool {
            true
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
    fn new(mtm: MainThreadMarker, started: Instant) -> Retained<Self> {
        let state = AppState {
            started: OnceCell::from(started),
            #[cfg(feature = "drive")]
            first_shown: OnceCell::new(),
            windows: RefCell::default(),
            #[cfg(feature = "drive")]
            driver: RefCell::default(),
        };
        let this = Self::alloc(mtm).set_ivars(state);
        unsafe { msg_send![super(this), init] }
    }

    fn launch(&self) {
        let mtm = self.mtm();
        let window = Window::new(mtm);
        self.ivars().windows.borrow_mut().push(window.clone());
        if let Some(path) = std::env::args_os().nth(1) {
            window.open(&PathBuf::from(path));
        }
        window.show();
        NSApplication::sharedApplication(mtm).activate();
        #[cfg(feature = "drive")]
        drive::start(self);
    }

    /// The window that commands go to.
    #[cfg_attr(not(feature = "drive"), expect(dead_code))]
    fn front(&self) -> Option<Rc<Window>> {
        self.ivars().windows.borrow().last().cloned()
    }
}

fn main() {
    let started = Instant::now();
    let mtm = MainThreadMarker::new().expect("main runs on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    let delegate = AppDelegate::new(mtm, started);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.run();
}
