//! What is seen of a long page, in strips. Each is drawn once and then only moves.
//! macOS would keep one picture as large as the window and change it with each step
//! of scrolling. While the screen still shows the last few, it needs a new one of
//! 14 MB for each, and there were up to six of them.
//!
//! These are layers, not views, because the picture of a view also covers whatever
//! can be seen around it.

use std::cell::RefCell;
use std::collections::BTreeMap;

use block2::RcBlock;
use objc2::rc::{Retained, Weak};
use objc2::runtime::ProtocolObject;
use objc2::{AnyThread, DefinedClass, Message, define_class, msg_send};
use objc2_app_kit::{NSAppearanceCustomization, NSGraphicsContext};
use objc2_core_graphics::CGContext;
use objc2_foundation::{NSIntersectsRect, NSPoint, NSRect, NSSize, NSString};
use objc2_quartz_core::{CAAction, CALayer};

use crate::page::PageView;

/// How high a strip is. Lower ones take less memory around the edges of the
/// window, and higher ones draw an image that spans several fewer times.
const HEIGHT: f64 = 128.0;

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

/// The strips of a page, by their place from its top.
#[derive(Default)]
pub struct Strips(RefCell<BTreeMap<i64, Retained<Strip>>>);

impl Strips {
    /// Has strips where the page is seen, and takes away those further off.
    pub fn cover(&self, page: &PageView, seen: NSRect) {
        let Some(below) = page.layer() else { return };
        let size = page.bounds().size;
        let scale = page.window().map_or(2.0, |w| w.backingScaleFactor());
        let top = seen.origin.y.max(0.0);
        let bottom = (seen.origin.y + seen.size.height).min(size.height);
        let needed = (top / HEIGHT) as i64..(bottom / HEIGHT).ceil() as i64;
        let mut strips = self.0.borrow_mut();
        // One more on each side may stay, for going back a little.
        strips.retain(|at, strip| {
            let is_near = needed.start - 1 <= *at && *at <= needed.end;
            let stays = is_near && strip.frame() == frame_of(*at, size) && strip.contentsScale() == scale;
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
    }

    /// Draws a part of the page again.
    pub fn redraw(&self, area: NSRect) {
        for strip in self.0.borrow().values() {
            let frame = strip.frame();
            if NSIntersectsRect(frame, area) {
                let inside = NSPoint::new(area.origin.x - frame.origin.x, area.origin.y - frame.origin.y);
                strip.setNeedsDisplayInRect(NSRect::new(inside, area.size));
            }
        }
    }

    pub fn clear(&self) {
        for strip in std::mem::take(&mut *self.0.borrow_mut()).into_values() {
            strip.removeFromSuperlayer();
        }
    }
}

/// The last one ends with the page.
fn frame_of(at: i64, page: NSSize) -> NSRect {
    let top = at as f64 * HEIGHT;
    NSRect::new(NSPoint::new(0.0, top), NSSize::new(page.width, HEIGHT.min(page.height - top)))
}
