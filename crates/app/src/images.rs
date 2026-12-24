//! The images of what is on screen. Sizes are known before a page is laid out,
//! so nothing jumps; pixels are loaded when first drawn and dropped when old.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::Duration;

use dispatch2::{DispatchQueue, DispatchRetained, DispatchTime, MainThreadBound};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
use objc2_app_kit::{
    NSFont, NSFontAttributeName, NSForegroundColorAttributeName, NSGraphicsContext, NSStringDrawing, NSTextAttachment,
    NSTextAttachmentCell, NSTextContainer, NSView,
};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::{CGContext, CGImage};
use objc2_foundation::{NSDictionary, NSIntersectsRect, NSPoint, NSRect, NSSize, NSString};
use peekabyte_core::kind::ImageSource;
use peekabyte_core::theme::theme;

use crate::decode::{Data, Info, MAX_SIDE};
use crate::download::Downloads;
use crate::render::color;

/// Decoded images may take this much memory in total. The ones drawn last stay,
/// and what is on screen always does.
const MAX_BYTES: usize = 48 << 20;

#[derive(Clone)]
pub struct Images(Rc<Inner>);

struct Inner {
    mtm: MainThreadMarker,
    slots: RefCell<HashMap<ImageSource, Slot>>,
    /// Decodes one image at a time, so only one is ever half done in memory.
    queue: DispatchRetained<DispatchQueue>,
    /// Counts draws, to tell which images were drawn last.
    clock: Cell<u64>,
    /// Changes when the images are dropped, so late results are recognized.
    visit: Cell<u64>,
    downloads: RefCell<Option<Downloads>>,
    on_arrival: OnceCell<Box<dyn Fn()>>,
    arrival_waiting: Cell<bool>,
    /// How many times pixels were asked for.
    #[cfg(feature = "drive")]
    loads: Cell<usize>,
}

#[derive(Default)]
struct Slot {
    data: Option<Data>,
    info: Option<Info>,
    pixels: Option<CFRetained<CGImage>>,
    /// How many pixels wide it was asked to be.
    asked: f64,
    loading: bool,
    failed: bool,
    /// When it was drawn last, and where in the view.
    drawn: u64,
    frame: NSRect,
}

impl Images {
    pub fn new(mtm: MainThreadMarker) -> Self {
        Self(Rc::new(Inner {
            mtm,
            slots: RefCell::default(),
            queue: DispatchQueue::new("peekabyte.images", None),
            clock: Cell::default(),
            visit: Cell::default(),
            downloads: RefCell::default(),
            on_arrival: OnceCell::new(),
            arrival_waiting: Cell::default(),
            #[cfg(feature = "drive")]
            loads: Cell::default(),
        }))
    }

    /// Runs `handler` when images from the web have arrived and take up space.
    pub fn on_arrival(&self, handler: impl Fn() + 'static) {
        let _ = self.0.on_arrival.set(Box::new(handler));
    }

    /// What is known about an image. `None` when it is missing, broken or still
    /// on its way; asking for a web image starts its download.
    pub fn info(&self, source: &ImageSource) -> Option<Info> {
        if let Some(slot) = self.0.slots.borrow().get(source) {
            return slot.info;
        }
        let slot = match source {
            ImageSource::Unsupported => return None,
            ImageSource::File(path) => {
                let data = Data::File(path.clone());
                Slot { info: data.info(), data: Some(data), ..Slot::default() }
            }
            ImageSource::Web(url) => Slot { loading: self.0.download(url), ..Slot::default() },
        };
        let info = slot.info;
        self.0.slots.borrow_mut().insert(source.clone(), slot);
        info
    }

    /// Draws an image into a flipped view, loading its pixels if needed.
    /// Returns false if they can't be loaded.
    pub fn draw(&self, source: &ImageSource, frame: NSRect, view: &NSView) -> bool {
        // A page also draws images next to the part that is needed.
        if !is_needed(frame) {
            return true;
        }
        let mut slots = self.0.slots.borrow_mut();
        let Some(slot) = slots.get_mut(source) else { return true };
        self.0.clock.set(self.0.clock.get() + 1);
        slot.drawn = self.0.clock.get();
        slot.frame = frame;
        if let Some(pixels) = &slot.pixels {
            draw_pixels(pixels, frame);
        }
        let (Some(info), Some(data)) = (slot.info, &slot.data) else { return !slot.failed };
        let scale = view.window().map_or(2.0, |w| w.backingScaleFactor());
        let wanted = info.pixel_width(frame.size.width * scale);
        // Compared with what was asked for, not with what came back, so that no
        // image is ever loaded again for the same result.
        if slot.asked < wanted.min(MAX_SIDE) && !slot.loading && !slot.failed {
            slot.loading = true;
            slot.asked = wanted;
            self.load(source.clone(), data.clone(), info, wanted, view.retain());
        }
        !slot.failed
    }

    fn load(&self, source: ImageSource, data: Data, info: Info, width: f64, view: Retained<NSView>) {
        #[cfg(feature = "drive")]
        self.0.loads.set(self.0.loads.get() + 1);
        let visit = self.0.visit.get();
        let owner = MainThreadBound::new((Rc::downgrade(&self.0), source, view), self.0.mtm);
        self.0.queue.exec_async(move || {
            let pixels = data.pixels(info, width);
            DispatchQueue::main().exec_async(move || {
                let mtm = MainThreadMarker::new().expect("the main queue runs on the main thread");
                let (inner, source, view) = owner.into_inner(mtm);
                if let Some(inner) = inner.upgrade().filter(|i| i.visit.get() == visit) {
                    inner.loaded(&source, pixels, &view);
                    view.setNeedsDisplay(true);
                }
            });
        });
    }

    /// The files on disk that images come from.
    pub fn files(&self) -> Vec<PathBuf> {
        let file = |source: &ImageSource| match source {
            ImageSource::File(path) => Some(path.clone()),
            _ => None,
        };
        self.0.slots.borrow().keys().filter_map(file).collect()
    }

    /// Drops everything and stops what is under way.
    pub fn clear(&self) {
        self.0.visit.set(self.0.visit.get() + 1);
        self.0.slots.borrow_mut().clear();
        self.0.downloads.borrow_mut().take();
    }

    #[cfg(feature = "drive")]
    pub fn has_drawn(&self) -> bool {
        self.0.clock.get() > 0
    }

    /// Whether nothing is loading.
    #[cfg(feature = "drive")]
    pub fn is_idle(&self) -> bool {
        !self.0.arrival_waiting.get() && self.0.slots.borrow().values().all(|s| !s.loading)
    }

    /// How many images have pixels, how many failed, and how often any was loaded.
    #[cfg(feature = "drive")]
    pub fn counts(&self) -> (usize, usize, usize) {
        let slots = self.0.slots.borrow();
        (slots.values().filter(|s| s.pixels.is_some()).count(), slots.values().filter(|s| s.failed).count(), self.0.loads.get())
    }
}

impl Inner {
    fn loaded(&self, source: &ImageSource, pixels: Option<CFRetained<CGImage>>, view: &NSView) {
        let mut slots = self.slots.borrow_mut();
        let Some(slot) = slots.get_mut(source) else { return };
        slot.loading = false;
        slot.failed = pixels.is_none();
        slot.pixels = pixels;

        let size = |s: &Slot| s.pixels.as_ref().map_or(0, |p| CGImage::bytes_per_row(Some(p)) * CGImage::height(Some(p)));
        let mut total: usize = slots.values().map(size).sum();
        // macOS may draw a little more than can be seen, to scroll smoothly.
        let on_screen = [view.visibleRect(), view.preparedContentRect()];
        let is_on_screen = |slot: &Slot| on_screen.iter().any(|r| NSIntersectsRect(*r, slot.frame));
        while total > MAX_BYTES {
            // One on screen would be loaded again at once, and push out another.
            let others = slots.iter_mut().filter(|(s, slot)| *s != source && slot.pixels.is_some() && !is_on_screen(slot));
            let Some((_, oldest)) = others.min_by_key(|(_, slot)| slot.drawn) else { break };
            total -= size(oldest);
            oldest.pixels = None;
            oldest.asked = 0.0;
        }
    }

    fn download(self: &Rc<Self>, url: &str) -> bool {
        // Checks over many files at once must not reach for the network.
        #[cfg(feature = "drive")]
        if std::env::var_os("PEEKABYTE_OFFLINE").is_some() {
            return false;
        }
        let mut downloads = self.downloads.borrow_mut();
        let downloads = downloads.get_or_insert_with(|| {
            let inner = Rc::downgrade(self);
            Downloads::new(self.mtm, move |url, bytes| {
                if let Some(inner) = inner.upgrade() {
                    inner.arrived(url, bytes);
                }
            })
        });
        downloads.start(url)
    }

    fn arrived(self: &Rc<Self>, url: String, bytes: Option<Vec<u8>>) {
        let mut slots = self.slots.borrow_mut();
        let Some(slot) = slots.get_mut(&ImageSource::Web(url)) else { return };
        slot.loading = false;
        let data = bytes.map(|b| Data::Memory(b.into()));
        slot.info = data.as_ref().and_then(Data::info);
        slot.data = data.filter(|_| slot.info.is_some());
        if slot.info.is_none() || self.arrival_waiting.replace(true) {
            return;
        }
        // Images tend to arrive together, and each arrival lays the page out again.
        let owner = MainThreadBound::new(Rc::downgrade(self), self.mtm);
        let soon = DispatchTime::try_from(Duration::from_millis(100)).unwrap_or(DispatchTime::NOW);
        let _ = DispatchQueue::main().after(soon, move || {
            let mtm = MainThreadMarker::new().expect("the main queue runs on the main thread");
            let Some(inner) = Weak::upgrade(owner.get(mtm)) else { return };
            inner.arrival_waiting.set(false);
            if let Some(handler) = inner.on_arrival.get() {
                handler();
            }
        });
    }
}

/// Whether any of a frame is in the area being drawn now.
fn is_needed(frame: NSRect) -> bool {
    let context = NSGraphicsContext::currentContext().map(|c| c.CGContext());
    context.is_none_or(|c| NSIntersectsRect(CGContext::clip_bounding_box(Some(&c)), frame))
}

/// Draws into the current view, which has its origin at the top.
pub fn draw_pixels(pixels: &CGImage, frame: NSRect) {
    let Some(context) = NSGraphicsContext::currentContext().map(|c| c.CGContext()) else { return };
    let context = Some(&*context);
    CGContext::save_g_state(context);
    CGContext::translate_ctm(context, frame.origin.x, frame.origin.y + frame.size.height);
    CGContext::scale_ctm(context, 1.0, -1.0);
    CGContext::draw_image(context, NSRect::new(NSPoint::new(0.0, 0.0), frame.size), Some(pixels));
    CGContext::restore_g_state(context);
}

pub struct CellState {
    images: Images,
    source: ImageSource,
    alt: String,
    size: NSSize,
}

define_class!(
    /// One image in a line of text, no wider than the space it is in.
    #[unsafe(super(NSTextAttachmentCell))]
    #[thread_kind = MainThreadOnly]
    #[name = "PeekabyteImageCell"]
    #[ivars = CellState]
    pub struct ImageCell;

    impl ImageCell {
        #[unsafe(method(cellSize))]
        fn cell_size(&self) -> NSSize {
            self.ivars().size
        }

        #[unsafe(method(cellBaselineOffset))]
        fn cell_baseline_offset(&self) -> NSPoint {
            NSPoint::new(0.0, 0.0)
        }

        #[unsafe(method(cellFrameForTextContainer:proposedLineFragment:glyphPosition:characterIndex:))]
        fn cell_frame(&self, _: &NSTextContainer, line: NSRect, _: NSPoint, _: usize) -> NSRect {
            let size = self.ivars().size;
            let ratio = (line.size.width / size.width).min(1.0);
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(size.width * ratio, size.height * ratio))
        }

        #[unsafe(method(drawWithFrame:inView:))]
        fn draw(&self, frame: NSRect, view: Option<&NSView>) {
            let state = self.ivars();
            if view.is_none_or(|view| state.images.draw(&state.source, frame, view)) {
                return;
            }
            let font: Retained<AnyObject> = NSFont::systemFontOfSize(14.0).into_super().into_super();
            let text_color: Retained<AnyObject> = color(theme().text).into_super().into_super();
            let look = NSDictionary::from_retained_objects(
                &[unsafe { NSFontAttributeName }, unsafe { NSForegroundColorAttributeName }],
                &[font, text_color],
            );
            unsafe { NSString::from_str(&state.alt).drawInRect_withAttributes(frame, Some(&look)) };
        }
    }
);

/// An image to put in text, `size` points large if there is room.
pub fn attachment(images: &Images, source: ImageSource, alt: &str, size: NSSize) -> Retained<NSTextAttachment> {
    let mtm = images.0.mtm;
    let state = CellState { images: images.clone(), source, alt: alt.to_owned(), size };
    let cell = ImageCell::alloc(mtm).set_ivars(state);
    let cell: Retained<ImageCell> = unsafe { msg_send![super(cell), init] };
    let attachment = NSTextAttachment::initWithData_ofType(NSTextAttachment::alloc(), None, None);
    let () = unsafe { msg_send![&attachment, setAttachmentCell: &*cell] };
    attachment
}
