//! A box around paragraphs: fill, outline, left bar, or a line below.
//!
//! macOS lays the box out. Drawing is done here because the built-in drawing
//! also fills the margin and cannot round corners.

use objc2::rc::Retained;
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_app_kit::{
    NSBezierPath, NSLayoutManager, NSRectFillUsingOperation, NSCompositingOperation, NSTextBlock, NSTextBlockLayer,
    NSTextBlockValueType, NSView,
};
use objc2_foundation::{NSPoint, NSRange, NSRect, NSRectEdge, NSSize};
use peekabyte_core::theme::Rgba;

use crate::render::color;

#[derive(Clone, Copy, Default)]
pub struct BoxLook {
    pub fill: Option<Rgba>,
    pub outline: Option<Rgba>,
    /// Width and color of a bar down the left side.
    pub bar: Option<(f64, Rgba)>,
    pub line_below: Option<Rgba>,
    pub radius: f64,
    /// Extra height above, for an inner box that starts before the first line.
    pub grow_top: f64,
}

define_class!(
    #[unsafe(super(NSTextBlock))]
    #[name = "PeekabyteTextBox"]
    #[ivars = BoxLook]
    pub struct TextBox;

    impl TextBox {
        #[unsafe(method(drawBackgroundWithFrame:inView:characterRange:layoutManager:))]
        fn draw_background(&self, frame: NSRect, _: &NSView, _: NSRange, _: &NSLayoutManager) {
            self.draw(frame);
        }
    }
);

impl TextBox {
    pub fn create(look: BoxLook) -> Retained<NSTextBlock> {
        let this = Self::alloc().set_ivars(look);
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        // Without a width, only the first line is placed inside the box.
        this.setContentWidth_type(100.0, NSTextBlockValueType::PercentageValueType);
        this.into_super()
    }

    /// `frame` includes the margins, and the view is flipped, so y grows downward.
    fn draw(&self, frame: NSRect) {
        let look = self.ivars();
        let margin = |edge| self.widthForLayer_edge(NSTextBlockLayer::Margin, edge);
        let left = margin(NSRectEdge::MinX);
        let area = NSRect::new(
            NSPoint::new(frame.origin.x + left, frame.origin.y - look.grow_top),
            NSSize::new(
                frame.size.width - left - margin(NSRectEdge::MaxX),
                frame.size.height - margin(NSRectEdge::MaxY) + look.grow_top,
            ),
        );
        if let Some(fill) = look.fill {
            color(fill).set();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(area, look.radius, look.radius).fill();
        }
        if let Some(outline) = look.outline {
            color(outline).set();
            // Half a point in, so the one point line lands on whole pixels.
            let line = NSRect::new(
                NSPoint::new(area.origin.x + 0.5, area.origin.y + 0.5),
                NSSize::new(area.size.width - 1.0, area.size.height - 1.0),
            );
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(line, look.radius, look.radius).stroke();
        }
        if let Some((width, bar)) = look.bar {
            fill_rect(NSRect::new(area.origin, NSSize::new(width, area.size.height)), bar);
        }
        if let Some(line) = look.line_below {
            // Whole pixels, or the line comes out blurred and twice as thick.
            let y = (area.origin.y + area.size.height).round() - 1.0;
            fill_rect(NSRect::new(NSPoint::new(area.origin.x, y), NSSize::new(area.size.width, 1.0)), line);
        }
    }
}

/// Fills with blending, which plain `NSRectFill` does not do.
fn fill_rect(rect: NSRect, c: Rgba) {
    color(c).set();
    NSRectFillUsingOperation(rect, NSCompositingOperation::SourceOver);
}
