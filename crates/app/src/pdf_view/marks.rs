//! Colors over the text of a PDF. They are layers of their own, which macOS lays
//! over the picture, so the pages are not drawn again when they change.

use std::cell::OnceCell;

use objc2::rc::Retained;
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::{CGColor, CGMutablePath, CGPath};
use objc2_foundation::{NSPoint, NSRect};
use objc2_quartz_core::{CALayer, CAShapeLayer, CATransaction};
use peekabyte_core::theme::{PAPER_MATCH, PAPER_OTHERS, PAPER_SELECTION, Rgba};

/// What can be marked, from the bottom up.
#[derive(Clone, Copy)]
pub enum Mark {
    Other,
    Match,
    Selection,
}

const COLORS: [Rgba; 3] = [PAPER_OTHERS, PAPER_MATCH, PAPER_SELECTION];

#[derive(Default)]
pub struct Marks(OnceCell<[Retained<CAShapeLayer>; 3]>);

impl Marks {
    /// Shows these areas and nothing else. `corner` is where the layer below has
    /// its top left.
    pub fn show(&self, below: &CALayer, corner: NSPoint, areas: &[(Mark, NSRect)]) {
        if areas.is_empty() && self.0.get().is_none() {
            return;
        }
        let layers = self.0.get_or_init(|| {
            COLORS.map(|c| {
                let layer = CAShapeLayer::new();
                let part = |v: u8| f64::from(v) / 255.0;
                layer.setFillColor(Some(&CGColor::new_srgb(part(c.0), part(c.1), part(c.2), part(c.3))));
                below.addSublayer(&layer);
                layer
            })
        });
        let paths: [CFRetained<CGMutablePath>; 3] = std::array::from_fn(|_| CGMutablePath::new());
        for (mark, area) in areas {
            unsafe { CGMutablePath::add_rounded_rect(Some(&paths[*mark as usize]), std::ptr::null(), *area, 1.5, 1.5) };
        }
        // Otherwise they would fade and slide.
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        for (layer, path) in layers.iter().zip(&paths) {
            layer.setPosition(NSPoint::new(-corner.x, -corner.y));
            let is_empty = CGPath::is_empty(Some(path));
            layer.setPath(if is_empty { None } else { Some(path) });
        }
        CATransaction::commit();
    }
}
