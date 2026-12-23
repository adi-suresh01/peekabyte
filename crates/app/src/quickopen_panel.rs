//! The box for opening a file by a few letters of its name.

use std::cell::{Cell, OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use dispatch2::{DispatchQueue, MainThreadBound};
use mdview_core::quickopen::{list_files, rank};
use mdview_core::theme::DARK_MODERN;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{NSObjectProtocol, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBezierPath, NSControl, NSControlTextEditingDelegate, NSEvent, NSFocusRingType, NSFont,
    NSTextField, NSTextFieldDelegate, NSTextView, NSView,
};
use objc2_foundation::{NSNotification, NSPoint, NSRect, NSSize, ns_string};

use crate::render::color;
use crate::tabbar::draw_text;

const WIDTH: f64 = 600.0;
const ROWS: usize = 12;
const ROW: f64 = 24.0;
const TOP: f64 = 42.0;
const EDGE: f64 = 6.0;

pub enum PanelEvent {
    Open(PathBuf),
    Closed,
}

pub struct State {
    root: PathBuf,
    /// Every file in the folder. `None` while they are being listed.
    files: RefCell<Option<Vec<String>>>,
    found: RefCell<Vec<usize>>,
    chosen: Cell<usize>,
    field: OnceCell<Retained<NSTextField>>,
    stop: Arc<AtomicBool>,
    on_event: Box<dyn Fn(PanelEvent)>,
    is_closed: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MdviewQuickOpen"]
    #[ivars = State]
    pub struct QuickOpen;

    unsafe impl NSObjectProtocol for QuickOpen {}

    unsafe impl NSControlTextEditingDelegate for QuickOpen {
        #[unsafe(method(controlTextDidChange:))]
        fn typed(&self, _: &NSNotification) {
            self.search();
        }

        /// The keyboard went elsewhere.
        #[unsafe(method(controlTextDidEndEditing:))]
        fn left(&self, _: &NSNotification) {
            self.close();
        }

        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn command(&self, _: &NSControl, _: &NSTextView, command: Sel) -> bool {
            let rows = self.ivars().found.borrow().len().max(1);
            let chosen = self.ivars().chosen.get();
            let is_ours = [sel!(moveUp:), sel!(moveDown:), sel!(insertNewline:), sel!(cancelOperation:)].contains(&command);
            if command == sel!(moveUp:) {
                self.choose((chosen + rows - 1) % rows);
            } else if command == sel!(moveDown:) {
                self.choose((chosen + 1) % rows);
            } else if command == sel!(insertNewline:) {
                self.open(chosen);
            } else if command == sel!(cancelOperation:) {
                self.close();
            }
            is_ours
        }
    }

    unsafe impl NSTextFieldDelegate for QuickOpen {}

    impl QuickOpen {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _: NSRect) {
            self.draw();
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let y = self.convertPoint_fromView(event.locationInWindow(), None).y - TOP;
            if y >= 0.0 {
                self.open((y / ROW) as usize);
            }
        }
    }
);

impl QuickOpen {
    /// Opens the box over `parent` and starts to list the files under `root`.
    pub fn show(mtm: MainThreadMarker, parent: &NSView, root: &Path, on_event: impl Fn(PanelEvent) + 'static) -> Retained<Self> {
        let state = State {
            root: root.to_owned(),
            files: RefCell::default(),
            found: RefCell::default(),
            chosen: Cell::default(),
            field: OnceCell::new(),
            stop: Arc::default(),
            on_event: Box::new(on_event),
            is_closed: Cell::default(),
        };
        let area = parent.bounds().size;
        let size = NSSize::new(WIDTH.min(area.width - 20.0), TOP + ROWS as f64 * ROW + EDGE);
        let frame = NSRect::new(NSPoint::new(((area.width - size.width) / 2.0).round(), area.height - size.height - EDGE), size);
        let this = Self::alloc(mtm).set_ivars(state);
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        this.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewMinXMargin
                | NSAutoresizingMaskOptions::ViewMaxXMargin
                | NSAutoresizingMaskOptions::ViewMinYMargin,
        );
        let field = NSTextField::textFieldWithString(ns_string!(""), mtm);
        field.setFrame(NSRect::new(NSPoint::new(EDGE + 4.0, 9.0), NSSize::new(size.width - 2.0 * EDGE - 8.0, 24.0)));
        field.setPlaceholderString(Some(ns_string!("Type part of a file name")));
        field.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        field.setTextColor(Some(&color(DARK_MODERN.text)));
        field.setBackgroundColor(Some(&color(DARK_MODERN.input_bg)));
        field.setFocusRingType(NSFocusRingType::None);
        unsafe { field.setDelegate(Some(ProtocolObject::from_ref(&*this))) };
        this.addSubview(&field);
        parent.addSubview(&this);
        if let Some(window) = this.window() {
            window.makeFirstResponder(Some(&field));
        }
        let _ = this.ivars().field.set(field);
        this.list();
        this
    }

    /// Lists the files on another thread, and stops when the box closes.
    fn list(&self) {
        let (root, stop) = (self.ivars().root.clone(), self.ivars().stop.clone());
        let panel = MainThreadBound::new(Weak::from(self), self.mtm());
        std::thread::spawn(move || {
            let files = list_files(&root, &stop);
            DispatchQueue::main().exec_async(move || {
                let mtm = MainThreadMarker::new().expect("the main queue runs on the main thread");
                if let Some(panel) = panel.get(mtm).load() {
                    *panel.ivars().files.borrow_mut() = Some(files);
                    panel.search();
                }
            });
        });
    }

    fn search(&self) {
        let state = self.ivars();
        if let (Some(files), Some(field)) = (&*state.files.borrow(), state.field.get()) {
            *state.found.borrow_mut() = rank(&field.stringValue().to_string(), files, ROWS);
        }
        self.choose(0);
    }

    fn choose(&self, row: usize) {
        self.ivars().chosen.set(row);
        self.setNeedsDisplay(true);
    }

    fn open(&self, row: usize) {
        let state = self.ivars();
        let path = {
            let (files, found) = (state.files.borrow(), state.found.borrow());
            files.as_ref().zip(found.get(row)).map(|(files, i)| state.root.join(&files[*i]))
        };
        if let Some(path) = path {
            self.close();
            (state.on_event)(PanelEvent::Open(path));
        }
    }

    pub fn close(&self) {
        let state = self.ivars();
        // Removing the text field ends its editing, which leads here again.
        if state.is_closed.replace(true) {
            return;
        }
        state.stop.store(true, Ordering::Relaxed);
        self.removeFromSuperview();
        (state.on_event)(PanelEvent::Closed);
    }

    fn draw(&self) {
        let state = self.ivars();
        let bounds = self.bounds();
        let box_at = |r: NSRect, radius| NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(r, radius, radius);
        color(DARK_MODERN.quote_bar).set();
        box_at(bounds, 6.0).fill();
        color(DARK_MODERN.sidebar_bg).set();
        let inner = NSRect::new(NSPoint::new(1.0, 1.0), NSSize::new(bounds.size.width - 2.0, bounds.size.height - 2.0));
        box_at(inner, 5.0).fill();

        let note = |text| {
            draw_text(text, EDGE + 8.0, TOP + ROW / 2.0, 13.0, false, DARK_MODERN.tab_inactive_text);
        };
        let files = state.files.borrow();
        let Some(files) = &*files else { return note("Listing files\u{2026}") };
        if state.found.borrow().is_empty() {
            return note("No matching files");
        }
        for (row, i) in state.found.borrow().iter().enumerate() {
            let y = TOP + row as f64 * ROW;
            if row == state.chosen.get() {
                color(DARK_MODERN.row_focused).set();
                box_at(NSRect::new(NSPoint::new(EDGE, y), NSSize::new(bounds.size.width - 2.0 * EDGE, ROW)), 3.0).fill();
            }
            let (folder, name) = files[*i].rsplit_once('/').unwrap_or(("", &files[*i]));
            let end = draw_text(name, EDGE + 8.0, y + ROW / 2.0, 13.0, false, DARK_MODERN.text);
            draw_text(folder, end + 8.0, y + ROW / 2.0, 11.5, false, DARK_MODERN.tab_inactive_text);
        }
    }

    /// Types into the box, then presses Return, or Escape if `query` is `None`.
    #[cfg(feature = "drive")]
    pub fn answer(&self, query: Option<&str>) {
        let field = self.ivars().field.get().expect("made in show");
        if let Some(query) = query {
            field.setStringValue(&objc2_foundation::NSString::from_str(query));
            self.search();
            self.open(self.ivars().chosen.get());
        } else {
            self.close();
        }
    }

    #[cfg(feature = "drive")]
    pub fn is_ready(&self) -> bool {
        self.ivars().files.borrow().is_some()
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
