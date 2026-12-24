//! Shows one image: as large as fits, or zoomed with a click, a pinch or the
//! zoom shortcuts, and moved by dragging or scrolling.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::{Retained, Weak};
use objc2::runtime::Bool;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::{NSApplication, NSAutoresizingMaskOptions, NSEvent, NSEventModifierFlags, NSRectFill, NSView};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSPoint, NSRect, NSSize, ns_string};
use objc2_image_io::CGAnimateImageAtURLWithBlock;
use wisp_core::drawing::Drawing;
use wisp_core::kind::ImageSource;
use wisp_core::theme::theme;

use crate::decode::{cf_url, file_url};
use crate::drawings::{Glyphs, draw_in};
use crate::images::{Images, draw_pixels};
use crate::render::color;
use crate::sidebar::icon_button;

/// The steps VS Code uses.
const STEPS: [f64; 18] = [0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0, 1.5, 2.0, 3.0, 5.0, 7.0, 10.0, 15.0, 20.0];

pub struct State {
    images: Images,
    source: RefCell<Option<(ImageSource, NSSize)>>,
    /// A diagram in place of an image from a file.
    drawing: RefCell<Option<Rc<Drawing>>>,
    /// `None` fits the image to the view.
    zoom: Cell<Option<f64>>,
    /// The point of the image in the middle of the view.
    center: Cell<NSPoint>,
    dragged: Cell<bool>,
    /// The frame of a moving image on screen, and what stops it.
    frame: RefCell<Option<CFRetained<CGImage>>>,
    stop: RefCell<Rc<Cell<bool>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "WispImage"]
    #[ivars = State]
    pub struct ImageView;

    impl ImageView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            let () = unsafe { msg_send![super(self), setFrameSize: size] };
            self.move_to(self.ivars().center.get());
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, dirty: NSRect) {
            color(theme().content_bg).set();
            NSRectFill(dirty);
            let state = self.ivars();
            let Some((source, size)) = &*state.source.borrow() else { return };
            let (zoom, center, middle) = (self.zoom(), state.center.get(), self.middle());
            let frame = NSRect::new(
                NSPoint::new((middle.x - center.x * zoom).round(), (middle.y - center.y * zoom).round()),
                NSSize::new(size.width * zoom, size.height * zoom),
            );
            if let Some(drawing) = &*state.drawing.borrow() {
                return draw_in(drawing, &Glyphs::new(), frame);
            }
            match &*state.frame.borrow() {
                Some(pixels) => draw_pixels(pixels, frame),
                None => {
                    state.images.draw(source, frame, self);
                }
            }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            if event.charactersIgnoringModifiers().is_some_and(|c| c.to_string() == "\u{1b}") {
                let app = NSApplication::sharedApplication(self.mtm());
                unsafe { app.sendAction_to_from(sel!(putFindAway:), None, Some(self)) };
                return;
            }
            unsafe { msg_send![super(self), keyDown: event] }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _: &NSEvent) {
            self.ivars().dragged.set(false);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            self.ivars().dragged.set(true);
            self.pan(event.deltaX(), event.deltaY());
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            if !self.ivars().dragged.get() {
                let out = event.modifierFlags().contains(NSEventModifierFlags::Option);
                self.step(if out { -1 } else { 1 }, self.convertPoint_fromView(event.locationInWindow(), None));
            }
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            self.pan(event.scrollingDeltaX(), event.scrollingDeltaY());
        }

        #[unsafe(method(magnifyWithEvent:))]
        fn magnify(&self, event: &NSEvent) {
            let at = self.convertPoint_fromView(event.locationInWindow(), None);
            self.zoom_to(self.zoom() * (1.0 + event.magnification()), at);
        }
    }
);

impl ImageView {
    pub fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let state = State {
            images: Images::new(mtm),
            source: RefCell::default(),
            drawing: RefCell::default(),
            zoom: Cell::default(),
            center: Cell::default(),
            dragged: Cell::default(),
            frame: RefCell::default(),
            stop: RefCell::default(),
        };
        let this = Self::alloc(mtm).set_ivars(state);
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    /// Shows the image in a file. Returns false if it is not one.
    pub fn show(&self, path: &Path) -> bool {
        self.clear();
        let source = ImageSource::File(path.to_owned());
        let Some(info) = self.ivars().images.info(&source) else { return false };
        *self.ivars().source.borrow_mut() = Some((source, info.size));
        self.fit();
        if info.frames > 1 {
            self.animate(path);
        }
        true
    }

    /// Shows a diagram that is not in a file of its own, with a button to put it
    /// away. It has its own size, even if it does not fit.
    pub fn show_drawing(&self, drawing: Rc<Drawing>) {
        self.clear();
        let size = NSSize::new(drawing.width.into(), drawing.height.into());
        // Never looked up, because the drawing comes first.
        *self.ivars().source.borrow_mut() = Some((ImageSource::Unsupported, size));
        *self.ivars().drawing.borrow_mut() = Some(drawing);
        let fits = self.fit_zoom() >= 1.0;
        self.ivars().zoom.set((!fits).then_some(1.0));
        // Where one starts to read.
        self.move_to(if fits { NSPoint::new(size.width / 2.0, size.height / 2.0) } else { NSPoint::new(0.0, 0.0) });
        let close = icon_button(self.mtm(), ns_string!("xmark"), ns_string!("Close (Escape)"), sel!(putFindAway:));
        let side = 30.0;
        close.setFrame(NSRect::new(NSPoint::new(self.bounds().size.width - side - 12.0, 12.0), NSSize::new(side, side)));
        close.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin | NSAutoresizingMaskOptions::ViewMaxYMargin);
        self.addSubview(&close);
    }

    /// Drops the image and its pixels.
    pub fn clear(&self) {
        let state = self.ivars();
        state.stop.borrow().set(true);
        state.frame.borrow_mut().take();
        state.source.borrow_mut().take();
        state.drawing.borrow_mut().take();
        state.zoom.set(None);
        state.images.clear();
        self.setNeedsDisplay(true);
    }

    /// Fits the image to the view again, and drops the pixels zooming needed.
    pub fn fit(&self) {
        let state = self.ivars();
        let Some((source, size)) = &*state.source.borrow() else { return };
        if state.zoom.take().is_some() {
            state.images.clear();
            state.images.info(source);
        }
        self.move_to(NSPoint::new(size.width / 2.0, size.height / 2.0));
    }

    /// Zooms one step in or out, keeping the middle of the view in place.
    pub fn step_zoom(&self, steps: i32) {
        self.step(steps, self.middle());
    }

    pub fn zoom(&self) -> f64 {
        self.ivars().zoom.get().unwrap_or_else(|| self.fit_zoom())
    }

    fn fit_zoom(&self) -> f64 {
        let view = self.bounds().size;
        self.ivars().source.borrow().as_ref().map_or(1.0, |(_, s)| (view.width / s.width).min(view.height / s.height).min(1.0))
    }

    fn middle(&self) -> NSPoint {
        let size = self.bounds().size;
        NSPoint::new(size.width / 2.0, size.height / 2.0)
    }

    fn step(&self, steps: i32, at: NSPoint) {
        let now = self.zoom();
        let next = if steps > 0 {
            STEPS.iter().find(|s| **s > now * 1.01)
        } else {
            STEPS.iter().rev().find(|s| **s < now * 0.99)
        };
        if let Some(next) = next {
            self.zoom_to(*next, at);
        }
    }

    /// Zooms while the point of the image under `at` stays there.
    fn zoom_to(&self, zoom: f64, at: NSPoint) {
        let (old, new) = (self.zoom(), zoom.clamp(self.fit_zoom().min(STEPS[0]), STEPS[STEPS.len() - 1]));
        let (center, middle) = (self.ivars().center.get(), self.middle());
        let shift = 1.0 / old - 1.0 / new;
        self.ivars().zoom.set(Some(new));
        self.move_to(NSPoint::new(center.x + (at.x - middle.x) * shift, center.y + (at.y - middle.y) * shift));
    }

    fn pan(&self, x: f64, y: f64) {
        let (center, zoom) = (self.ivars().center.get(), self.zoom());
        self.move_to(NSPoint::new(center.x - x / zoom, center.y - y / zoom));
    }

    /// Puts a point of the image in the middle, without leaving empty space
    /// beside an image that is larger than the view.
    fn move_to(&self, center: NSPoint) {
        let Some((_, size)) = *self.ivars().source.borrow() else { return };
        let (view, zoom) = (self.bounds().size, self.zoom());
        // A tiny window leaves no room, and nothing can be worked out from that.
        if view.width <= 0.0 || view.height <= 0.0 {
            return;
        }
        let limit = |at: f64, image: f64, view: f64| {
            let half = view / zoom / 2.0;
            if half * 2.0 >= image { image / 2.0 } else { at.clamp(half, image - half) }
        };
        self.ivars().center.set(NSPoint::new(limit(center.x, size.width, view.width), limit(center.y, size.height, view.height)));
        self.setNeedsDisplay(true);
    }

    fn animate(&self, path: &Path) {
        let stop = Rc::new(Cell::new(false));
        *self.ivars().stop.borrow_mut() = stop.clone();
        // Weak, so that the image also stops when its window is closed.
        let view = Weak::from_retained(&self.retain());
        let on_frame = RcBlock::new(move |_: usize, pixels: NonNull<CGImage>, stop_now: NonNull<Bool>| {
            let Some(view) = view.load().filter(|_| !stop.get()) else {
                unsafe { stop_now.write(Bool::YES) };
                return;
            };
            *view.ivars().frame.borrow_mut() = Some(unsafe { CFRetained::retain(pixels) });
            view.setNeedsDisplay(true);
        });
        // If it can't be animated, the first frame stays.
        let _ = unsafe { CGAnimateImageAtURLWithBlock(cf_url(&file_url(path)), None, RcBlock::as_ptr(&on_frame).cast()) };
    }

    #[cfg(feature = "drive")]
    pub fn images(&self) -> &Images {
        &self.ivars().images
    }
}
