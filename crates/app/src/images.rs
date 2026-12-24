//! The images of what is on screen. Sizes are known before a page is laid out,
//! so nothing jumps; pixels are loaded when first drawn, and dropped when they are
//! out of sight. Most drawings have none, and are drawn from their lines each time.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use dispatch2::{DispatchQueue, DispatchRetained, DispatchTime, MainThreadBound};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
use objc2_app_kit::{
    NSFont, NSFontAttributeName, NSForegroundColorAttributeName, NSGraphicsContext, NSStringDrawing, NSTextAttachment,
    NSTextAttachmentCell, NSTextContainer, NSView,
};

use objc2_core_graphics::{CGContext, CGImage};
use objc2_foundation::{NSDictionary, NSIntersectsRect, NSPoint, NSRect, NSSize, NSString};
use peekabyte_core::kind::ImageSource;
use peekabyte_core::theme::theme;

use crate::decode::{Data, Info, MAX_SIDE, Ready};
use crate::download::Downloads;
use crate::memory::release_soon;
use crate::render::color;

/// Images may take this much memory in total while scrolling goes on. The ones
/// drawn last stay, and what is on screen always does.
const MAX_BYTES: usize = 24 << 20;
/// What a drawing counts for in that. It takes less than one megabyte, but making it
/// again takes about a millisecond, so few of them are worth keeping.
const DRAWING: usize = 4 << 20;
/// After this long without scrolling, only images close to the screen stay.
const PAUSE: Duration = Duration::from_secs(1);
/// A drawing that takes longer than this on the page is turned into pixels.
const SLOW: Duration = Duration::from_millis(40);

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
    /// Whether a pause in scrolling is being waited for, and where to look then.
    pause_waiting: Cell<bool>,
    view: RefCell<Option<objc2::rc::Weak<NSView>>>,
    /// How many times pixels were asked for.
    #[cfg(feature = "drive")]
    loads: Cell<usize>,
}

#[derive(Default)]
struct Slot {
    data: Option<Data>,
    info: Option<Info>,
    ready: Option<Ready>,
    /// Whether it is a drawing that needs no pixels. `None` until it was tried.
    is_quick: Option<bool>,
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
            pause_waiting: Cell::default(),
            view: RefCell::default(),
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
        self.0.rest_soon(view);
        // Quick enough to do it right here, so that nothing appears late.
        if slot.ready.is_none() && slot.is_quick == Some(true) {
            slot.ready = slot.data.as_ref().and_then(Data::drawing).map(Ready::Drawing);
            make_room(&mut slots, source, view);
        }
        let Some(slot) = slots.get_mut(source) else { return true };
        let (Some(info), Some(data)) = (slot.info, &slot.data) else { return !slot.failed };
        match &slot.ready {
            Some(Ready::Pixels(pixels)) => draw_pixels(pixels, frame),
            Some(Ready::Drawing(drawing)) => {
                let started = Instant::now();
                drawing.draw(frame);
                if started.elapsed() <= SLOW {
                    return true;
                }
                slot.is_quick = Some(false);
            }
            None => {}
        }
        let scale = view.window().map_or(2.0, |w| w.backingScaleFactor());
        let wanted = info.pixel_width(frame.size.width * scale);
        // Compared with what was asked for, not with what came back, so that no
        // image is ever loaded again for the same result.
        if slot.asked < wanted.min(MAX_SIDE) && !slot.loading && !slot.failed {
            slot.loading = true;
            slot.asked = wanted;
            let may_stay = slot.is_quick != Some(false);
            self.load(source.clone(), data.clone(), info, wanted, may_stay, view.retain());
        }
        !slot.failed
    }

    fn load(&self, source: ImageSource, data: Data, info: Info, width: f64, may_stay: bool, view: Retained<NSView>) {
        #[cfg(feature = "drive")]
        self.0.loads.set(self.0.loads.get() + 1);
        let visit = self.0.visit.get();
        let owner = MainThreadBound::new((Rc::downgrade(&self.0), source, view), self.0.mtm);
        self.0.queue.exec_async(move || {
            let ready = data.ready(info, width, may_stay);
            DispatchQueue::main().exec_async(move || {
                let mtm = MainThreadMarker::new().expect("the main queue runs on the main thread");
                let (inner, source, view) = owner.into_inner(mtm);
                if let Some(inner) = inner.upgrade().filter(|i| i.visit.get() == visit)
                    && let Some(frame) = inner.loaded(&source, ready, &view)
                {
                    view.setNeedsDisplayInRect(frame);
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

    /// How many images are ready, how many failed, how often any was loaded, and
    /// how much memory their pixels take.
    #[cfg(feature = "drive")]
    pub fn state(&self) -> serde_json::Value {
        let slots = self.0.slots.borrow();
        serde_json::json!({
            "shown": slots.values().filter(|s| s.ready.is_some()).count(),
            "failed": slots.values().filter(|s| s.failed).count(),
            "loads": self.0.loads.get(),
            "bytes": slots.values().map(Slot::pixel_bytes).sum::<usize>(),
        })
    }
}

impl Slot {
    fn pixel_bytes(&self) -> usize {
        match &self.ready {
            Some(Ready::Pixels(p)) => CGImage::bytes_per_row(Some(p)) * CGImage::height(Some(p)),
            _ => 0,
        }
    }

    fn bytes(&self) -> usize {
        if matches!(self.ready, Some(Ready::Drawing(_))) { DRAWING } else { self.pixel_bytes() }
    }

    fn let_go(&mut self) {
        self.ready = None;
        self.asked = 0.0;
    }
}

impl Inner {
    /// Takes in what was loaded, and returns where it is to be drawn.
    fn loaded(&self, source: &ImageSource, ready: Option<Ready>, view: &NSView) -> Option<NSRect> {
        let mut slots = self.slots.borrow_mut();
        let slot = slots.get_mut(source)?;
        slot.loading = false;
        slot.failed = ready.is_none();
        if slot.info.is_some_and(|i| i.is_drawing) && ready.is_some() {
            slot.is_quick = Some(matches!(ready, Some(Ready::Drawing(_))));
        }
        slot.ready = ready;
        let frame = slot.frame;
        make_room(&mut slots, source, view);
        Some(frame)
    }

    /// Lets go of images that are far from the screen, once scrolling pauses.
    fn rest_soon(self: &Rc<Self>, view: &NSView) {
        *self.view.borrow_mut() = Some(objc2::rc::Weak::from_retained(&view.retain()));
        self.wait_for_pause();
    }

    fn wait_for_pause(self: &Rc<Self>) {
        if self.pause_waiting.replace(true) {
            return;
        }
        let owner = MainThreadBound::new((Rc::downgrade(self), self.clock.get()), self.mtm);
        let _ = DispatchQueue::main().after(DispatchTime::try_from(PAUSE).unwrap_or(DispatchTime::NOW), move || {
            let mtm = MainThreadMarker::new().expect("the main queue runs on the main thread");
            let (inner, clock) = owner.get(mtm);
            let Some(inner) = inner.upgrade() else { return };
            inner.pause_waiting.set(false);
            if inner.clock.get() == *clock { inner.rest() } else { inner.wait_for_pause() }
        });
    }

    fn rest(&self) {
        let Some(view) = self.view.borrow().as_ref().and_then(objc2::rc::Weak::load) else { return };
        // One screen more on each side, so that going back a little loads nothing.
        let mut near = view.visibleRect();
        near.origin.y -= near.size.height;
        near.size.height *= 3.0;
        let mut slots = self.slots.borrow_mut();
        for slot in slots.values_mut().filter(|s| s.ready.is_some() && !s.loading && !NSIntersectsRect(near, s.frame)) {
            slot.let_go();
        }
        release_soon();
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

/// Lets go of the images drawn longest ago, until the rest is within the limit.
fn make_room(slots: &mut HashMap<ImageSource, Slot>, newest: &ImageSource, view: &NSView) {
    let mut total: usize = slots.values().map(Slot::bytes).sum();
    // macOS may draw a little more than can be seen, to scroll smoothly.
    let on_screen = [view.visibleRect(), view.preparedContentRect()];
    let is_on_screen = |slot: &Slot| on_screen.iter().any(|r| NSIntersectsRect(*r, slot.frame));
    while total > MAX_BYTES {
        // One on screen would be loaded again at once, and push out another.
        let others = slots.iter_mut().filter(|(s, slot)| *s != newest && slot.ready.is_some() && !is_on_screen(slot));
        let Some((_, oldest)) = others.min_by_key(|(_, slot)| slot.drawn) else { break };
        total -= oldest.bytes();
        oldest.let_go();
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
