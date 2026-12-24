//! What is seen of a long page, in strips. Each is drawn once and then only moves.
//! macOS would keep one picture as large as the window and change it with each step
//! of scrolling. While the screen still shows the last few, it needs a new one of
//! 14 MB for each, and there were up to six of them.
//!
//! A page that rushes past needs all new strips with each step, and the screen still
//! shows the last few steps. So those are drawn less sharp until it slows down.
//!
//! These are layers, not views, because the picture of a view also covers whatever
//! can be seen around it.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchTime, MainThreadBound};
use objc2::rc::{Retained, Weak};
use objc2::runtime::ProtocolObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
use objc2_app_kit::{NSAppearanceCustomization, NSGraphicsContext};
use objc2_core_graphics::CGContext;
use objc2_foundation::{NSIntersectsRect, NSPoint, NSRect, NSSize, NSString};
use objc2_quartz_core::{CAAction, CALayer};

use crate::page::PageView;

/// How high a strip is. Lower ones take less memory around the edges of the
/// window, and higher ones draw an image that spans several fewer times.
const HEIGHT: f64 = 128.0;
/// A page rushes past if it moves by more than this share of what is seen, twice in a
/// row. Once is a jump, such as to a heading, which should be sharp at once.
const RUSH: f64 = 0.125;
/// How sharp the strips are then, in pixels per point. Sharper screens have 2.
const RUSH_SCALE: f64 = 1.0;
/// A page that has not moved for this long is not rushing any more.
const CALM: Duration = Duration::from_millis(80);

define_class!(
    /// Shows one part of a page.
    #[unsafe(super(CALayer))]
    #[name = "PeekabyteStrip"]
    #[ivars = Weak<PageView>]
    struct Strip;

    impl Strip {
        #[unsafe(method(drawInContext:))]
        fn draw(&self, context: &CGContext) {
            let Some(page) = self.ivars().load() else { return };
            let (place, size) = (self.frame().origin, self.bounds().size);
            CGContext::save_g_state(Some(context));
            if !self.contentsAreFlipped() {
                CGContext::translate_ctm(Some(context), 0.0, size.height);
                CGContext::scale_ctm(Some(context), 1.0, -1.0);
            }
            CGContext::translate_ctm(Some(context), -place.x, -place.y);
            let canvas = NSGraphicsContext::graphicsContextWithCGContext_flipped(context, true);
            // Some colors, such as the one of selected text, depend on it.
            let paint = RcBlock::new(|| page.paint(CGContext::clip_bounding_box(Some(context)), &canvas));
            page.effectiveAppearance().performAsCurrentDrawingAppearance(&paint);
            CGContext::restore_g_state(Some(context));
        }

        /// A page that draws itself also draws the layers on it, which would put
        /// the old picture of a strip on top of the new one.
        #[unsafe(method(renderInContext:))]
        fn render(&self, context: &CGContext) {
            if self.ivars().load().is_none_or(|page| !page.is_painting()) {
                let () = unsafe { msg_send![super(self), renderInContext: context] };
            }
        }

        /// Nothing fades or slides into place.
        #[unsafe(method_id(actionForKey:))]
        fn action(&self, _: &NSString) -> Option<Retained<ProtocolObject<dyn CAAction>>> {
            None
        }
    }
);

#[derive(Default)]
pub struct Strips {
    /// By their place from the top of the page.
    all: RefCell<BTreeMap<i64, Retained<Strip>>>,
    pace: Cell<Pace>,
    /// Whether the end of a rush is being waited for.
    is_waiting: Cell<bool>,
}

/// How a page moves.
#[derive(Clone, Copy, Default)]
struct Pace {
    top: f64,
    moved: Option<Instant>,
    /// How many large steps there were in a row.
    large: u32,
}

impl Pace {
    fn step(self, top: f64, seen: f64) -> Self {
        if top == self.top {
            return self;
        }
        let goes_on = self.moved.is_some_and(|t| t.elapsed() < CALM);
        let is_large = (top - self.top).abs() > seen * RUSH;
        let large = if !is_large { 0 } else if goes_on { self.large + 1 } else { 1 };
        Self { top, moved: Some(Instant::now()), large }
    }

    fn is_calm(self) -> bool {
        self.moved.is_none_or(|t| t.elapsed() >= CALM)
    }

    fn is_rush(self) -> bool {
        self.large > 1 && !self.is_calm()
    }
}

impl Strips {
    /// Has strips where the page is seen, and takes away those further off.
    pub fn cover(&self, page: &PageView, seen: NSRect) {
        let Some(below) = page.layer() else { return };
        let size = page.bounds().size;
        let sharp = page.window().map_or(2.0, |w| w.backingScaleFactor());
        self.pace.set(self.pace.get().step(seen.origin.y, seen.size.height));
        let pace = self.pace.get();
        let scale = if pace.is_rush() { sharp.min(RUSH_SCALE) } else { sharp };
        let top = seen.origin.y.max(0.0);
        let bottom = (seen.origin.y + seen.size.height).min(size.height);
        let needed = (top / HEIGHT) as i64..(bottom / HEIGHT).ceil() as i64;
        let mut strips = self.all.borrow_mut();
        // How many may turn sharp now. All of them at once would take as much memory as
        // the rush would have, while the page still moves.
        let mut turns = if pace.is_rush() { 0 } else if pace.is_calm() { usize::MAX } else { 1 };
        let mut is_sharp = true;
        // One more on each side may stay, for going back a little.
        strips.retain(|at, strip| {
            let is_near = needed.start - 1 <= *at && *at <= needed.end;
            let mut stays = is_near && strip.frame() == frame_of(*at, size) && strip.contentsScale() <= sharp;
            if stays && strip.contentsScale() < sharp {
                stays = turns == 0;
                turns = turns.saturating_sub(1);
                is_sharp &= !stays;
            }
            if !stays {
                strip.removeFromSuperlayer();
            }
            stays
        });
        for at in needed {
            strips.entry(at).or_insert_with(|| {
                let strip = Strip::alloc().set_ivars(Weak::from_retained(&page.retain()));
                let strip: Retained<Strip> = unsafe { msg_send![super(strip), init] };
                strip.setContentsScale(scale);
                strip.setFrame(frame_of(at, size));
                strip.setNeedsDisplay();
                below.addSublayer(&strip);
                strip
            });
        }
        if !is_sharp || scale < sharp {
            self.sharpen_soon(page);
        }
    }

    /// Draws the page as sharp as the screen once it has stopped, even if it does so
    /// at once and never moves slowly.
    fn sharpen_soon(&self, page: &PageView) {
        if self.is_waiting.replace(true) {
            return;
        }
        let page = MainThreadBound::new(Weak::from_retained(&page.retain()), page.mtm());
        let _ = DispatchQueue::main().after(DispatchTime::try_from(CALM).unwrap_or(DispatchTime::NOW), move || {
            let mtm = MainThreadMarker::new().expect("the main queue runs on the main thread");
            if let Some(page) = page.get(mtm).load() {
                page.calm_down();
            }
        });
    }

    /// The wait is over. It begins again if the page still rushes.
    pub fn stop_waiting(&self) {
        self.is_waiting.set(false);
    }

    /// Draws a part of the page again.
    pub fn redraw(&self, area: NSRect) {
        for strip in self.all.borrow().values() {
            let frame = strip.frame();
            if NSIntersectsRect(frame, area) {
                let inside = NSPoint::new(area.origin.x - frame.origin.x, area.origin.y - frame.origin.y);
                strip.setNeedsDisplayInRect(NSRect::new(inside, area.size));
            }
        }
    }

    pub fn clear(&self) {
        for strip in std::mem::take(&mut *self.all.borrow_mut()).into_values() {
            strip.removeFromSuperlayer();
        }
    }
}

/// The last one ends with the page.
fn frame_of(at: i64, page: NSSize) -> NSRect {
    let top = at as f64 * HEIGHT;
    NSRect::new(NSPoint::new(0.0, top), NSSize::new(page.width, HEIGHT.min(page.height - top)))
}
