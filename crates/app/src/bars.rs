//! The bars next to what is new on a page. Each is a layer with a color and no picture.
//! Drawn with the text they would double the memory of the strips they are in, which
//! macOS keeps small as long as all is gray.

use std::cell::RefCell;
use std::collections::BTreeMap;

use objc2::rc::{Retained, Weak};
use objc2::runtime::ProtocolObject;
use objc2::{AnyThread, DefinedClass, Message, define_class, msg_send};
use objc2_core_graphics::CGContext;
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use objc2_quartz_core::{CAAction, CALayer};
use peekabyte_core::theme::theme;

use crate::page::{PageView, rect_of};
use crate::render::color;

const WIDTH: f64 = 3.0;
/// Between a bar and the text.
const GAP: f64 = 11.0;

define_class!(
    #[unsafe(super(CALayer))]
    #[name = "PeekabyteBar"]
    #[ivars = Weak<PageView>]
    struct Bar;

    impl Bar {
        /// The strips of a page are drawn by the page, which would add its layers.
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
pub struct Bars {
    /// Start and length of each piece of the text with a bar, in order.
    pieces: RefCell<Vec<(u32, u32)>>,
    /// Top and height of each on the page.
    places: RefCell<Vec<(f64, f64)>>,
    /// Those that are seen.
    layers: RefCell<BTreeMap<usize, Retained<Bar>>>,
}

impl Bars {
    pub fn pieces(&self) -> Vec<(u32, u32)> {
        self.pieces.borrow().clone()
    }

    pub fn set(&self, page: &PageView, pieces: Vec<(u32, u32)>) {
        *self.pieces.borrow_mut() = pieces;
        self.place(page);
    }

    /// Finds out where the bars go, after the text was laid out.
    pub fn place(&self, page: &PageView) {
        std::mem::take(&mut *self.layers.borrow_mut()).into_values().for_each(|bar| bar.removeFromSuperlayer());
        // This leaves out the space below the last line.
        let place = |piece: &(u32, u32)| rect_of(page, *piece).map_or((0.0, 0.0), |r| (r.origin.y, r.size.height));
        *self.places.borrow_mut() = self.pieces.borrow().iter().map(place).collect();
    }

    /// Has bars where the page is seen.
    pub fn cover(&self, page: &PageView, seen: NSRect) {
        let (places, mut layers) = (self.places.borrow(), self.layers.borrow_mut());
        let Some(below) = page.layer().filter(|_| !places.is_empty()) else { return };
        let first = places.partition_point(|(top, height)| top + height <= seen.origin.y);
        let needed = first..first + places[first..].iter().take_while(|(top, _)| *top < seen.max().y).count();
        layers.retain(|i, bar| {
            let stays = needed.contains(i);
            if !stays {
                bar.removeFromSuperlayer();
            }
            stays
        });
        for i in needed {
            layers.entry(i).or_insert_with(|| {
                let bar = Bar::alloc().set_ivars(Weak::from_retained(&page.retain()));
                let bar: Retained<Bar> = unsafe { msg_send![super(bar), init] };
                let (top, height) = places[i];
                bar.setFrame(NSRect::new(NSPoint::new(page.textContainerOrigin().x - GAP - WIDTH, top), NSSize::new(WIDTH, height)));
                bar.setCornerRadius(WIDTH / 2.0);
                bar.setBackgroundColor(Some(&color(theme().changed).CGColor()));
                // On top of the strips, which come and go.
                bar.setZPosition(1.0);
                below.addSublayer(&bar);
                bar
            });
        }
    }

    /// Where the middle of the bars is on the page.
    #[cfg(feature = "drive")]
    pub fn x(page: &PageView) -> f64 {
        page.textContainerOrigin().x - GAP - WIDTH / 2.0
    }
}
