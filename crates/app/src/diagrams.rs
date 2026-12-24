//! Mermaid diagrams on a page. They are drawn as lines and letters right where
//! they are, so there is no picture of them in memory, and they stay sharp at
//! any zoom.

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::ptr::null_mut;
use std::rc::Rc;
use std::sync::mpsc::sync_channel;
use std::time::Duration;

use dispatch2::{DispatchQueue, MainThreadBound};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAttributedStringNSStringDrawing, NSColor, NSFont, NSFontAttributeName, NSForegroundColorAttributeName, NSGraphicsContext,
    NSTextAttachment, NSTextAttachmentCell, NSTextContainer, NSView,
};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo, CGLineCap,
    CGLineJoin, CGPathDrawingMode, kCGColorSpaceSRGB,
};
use objc2_foundation::{NSAttributedString, NSDictionary, NSIntersectionRect, NSMutableAttributedString, NSPoint, NSRect, NSSize, NSString};
use wisp_core::drawing::{Anchor, Color, Drawing, Label, Look, Request, Shape, Step};
use wisp_core::theme::is_light;

use crate::images::draw_pixels;

/// How long a page may wait for its diagrams. After that it is shown without
/// them, and they come in later.
const WAIT: Duration = Duration::from_millis(120);
/// Height of the strips that diagrams are drawn in, in points.
const STRIP: f64 = 128.0;
/// Longer texts are shown as they are.
const MAX_TEXT: usize = 100_000;

type Known = HashMap<String, Option<Rc<Drawing>>>;

#[derive(Clone)]
pub struct Diagrams(Rc<Inner>);

struct Inner {
    mtm: MainThreadMarker,
    /// By their text. `None` for one that can't be drawn.
    known: RefCell<Known>,
    /// Whether they have the colors of the light theme.
    is_light: std::cell::Cell<bool>,
    on_arrival: OnceCell<Box<dyn Fn()>>,
    /// How many times the helper is at work.
    #[cfg(feature = "drive")]
    waiting: std::cell::Cell<usize>,
}

impl Diagrams {
    pub fn new(mtm: MainThreadMarker) -> Self {
        Self(Rc::new(Inner {
            mtm,
            known: RefCell::default(),
            is_light: Default::default(),
            on_arrival: OnceCell::new(),
            #[cfg(feature = "drive")]
            waiting: Default::default(),
        }))
    }

    /// Runs `handler` when diagrams have come in after the page was shown.
    pub fn on_arrival(&self, handler: impl Fn() + 'static) {
        let _ = self.0.on_arrival.set(Box::new(handler));
    }

    /// Gets the diagrams of a page ready, and forgets all others.
    pub fn prepare(&self, texts: &[&str]) {
        let is_light = is_light();
        let is_other_theme = self.0.is_light.replace(is_light) != is_light;
        self.0.known.borrow_mut().retain(|text, _| !is_other_theme && texts.contains(&text.as_str()));
        let mut new: Vec<String> = Vec::new();
        for text in texts.iter().filter(|t| t.len() <= MAX_TEXT && !self.0.known.borrow().contains_key(**t)) {
            if !new.iter().any(|n| n == text) {
                new.push((*text).to_owned());
            }
        }
        if new.is_empty() {
            return;
        }
        // Hands over to whoever still waits, so that nothing gets lost.
        let (sender, receiver) = sync_channel(0);
        let owner = MainThreadBound::new(Rc::downgrade(&self.0), self.0.mtm);
        std::thread::spawn(move || {
            let Err(late) = sender.send(draw(new, is_light)) else { return };
            DispatchQueue::main().exec_async(move || {
                let mtm = MainThreadMarker::new().expect("the main queue runs on the main thread");
                let Some(inner) = owner.get(mtm).upgrade() else { return };
                #[cfg(feature = "drive")]
                inner.waiting.set(inner.waiting.get() - 1);
                if inner.is_light.get() != is_light {
                    return;
                }
                inner.add(late.0);
                if let Some(handler) = inner.on_arrival.get() {
                    handler();
                }
            });
        });
        match receiver.recv_timeout(WAIT) {
            Ok(drawn) => self.0.add(drawn),
            #[cfg(feature = "drive")]
            Err(_) => self.0.waiting.set(self.0.waiting.get() + 1),
            #[cfg(not(feature = "drive"))]
            Err(_) => {}
        }
    }

    pub fn get(&self, text: &str) -> Option<Rc<Drawing>> {
        self.0.known.borrow().get(text).cloned().flatten()
    }

    /// A diagram to put in text.
    pub fn attachment(&self, drawing: Rc<Drawing>, zoom: f64) -> Retained<NSTextAttachment> {
        let cell = DiagramCell::alloc(self.0.mtm).set_ivars(CellState { drawing, zoom });
        let cell: Retained<DiagramCell> = unsafe { msg_send![super(cell), init] };
        let attachment = NSTextAttachment::initWithData_ofType(NSTextAttachment::alloc(), None, None);
        let () = unsafe { msg_send![&attachment, setAttachmentCell: &*cell] };
        attachment
    }

    pub fn clear(&self) {
        self.0.known.borrow_mut().clear();
    }

    #[cfg(feature = "drive")]
    pub fn is_waiting(&self) -> bool {
        self.0.waiting.get() > 0
    }

    /// Width, height and number of shapes of each.
    #[cfg(feature = "drive")]
    pub fn state(&self) -> Vec<(f32, f32, usize)> {
        self.0.known.borrow().values().flatten().map(|d| (d.width, d.height, d.shapes.len())).collect()
    }
}

impl Inner {
    fn add(&self, drawn: Vec<(String, Option<Drawing>)>) {
        self.known.borrow_mut().extend(drawn.into_iter().map(|(text, d)| (text, d.map(Rc::new))));
    }
}

/// Has a helper program work out how the diagrams look. If one of them makes it
/// fail, it is started again for those after that.
fn draw(texts: Vec<String>, is_light: bool) -> Vec<(String, Option<Drawing>)> {
    let mut drawn: Vec<Option<Drawing>> = Vec::with_capacity(texts.len());
    while drawn.len() < texts.len() {
        let request = Request { is_light, texts: texts[drawn.len()..].to_vec() };
        let before = drawn.len();
        if ask(&request, &mut drawn).is_none() {
            break;
        }
        // Got stuck at the next one.
        if drawn.len() < texts.len() {
            drawn.push(None);
        }
        debug_assert!(drawn.len() > before);
    }
    drawn.resize(texts.len(), None);
    texts.into_iter().zip(drawn).collect()
}

/// Adds the answers that came. `None` if the helper can't be started.
fn ask(request: &Request, drawn: &mut Vec<Option<Drawing>>) -> Option<()> {
    let helper = std::env::current_exe().ok()?.with_file_name("wisp-diagram");
    let mut child = Command::new(helper).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    // It reads all of this before it answers. If it does not, the answers end.
    let _ = child.stdin.take()?.write_all(&serde_json::to_vec(request).ok()?);
    let answers = BufReader::new(child.stdout.take()?).lines();
    drawn.extend(answers.map_while(|line| serde_json::from_str(&line.ok()?).ok()).take(request.texts.len()));
    let _ = child.wait();
    Some(())
}

#[cfg(feature = "drive")]
thread_local! {
    /// The longest that drawing one diagram took.
    pub static SLOWEST: std::cell::Cell<Duration> = const { std::cell::Cell::new(Duration::ZERO) };
}

pub struct CellState {
    drawing: Rc<Drawing>,
    zoom: f64,
}

define_class!(
    /// A diagram on a line of its own, no wider than the space it is in.
    #[unsafe(super(NSTextAttachmentCell))]
    #[thread_kind = MainThreadOnly]
    #[name = "WispDiagramCell"]
    #[ivars = CellState]
    pub struct DiagramCell;

    impl DiagramCell {
        #[unsafe(method(cellSize))]
        fn cell_size(&self) -> NSSize {
            self.size()
        }

        #[unsafe(method(cellBaselineOffset))]
        fn cell_baseline_offset(&self) -> NSPoint {
            NSPoint::new(0.0, 0.0)
        }

        #[unsafe(method(cellFrameForTextContainer:proposedLineFragment:glyphPosition:characterIndex:))]
        fn cell_frame(&self, _: &NSTextContainer, line: NSRect, _: NSPoint, _: usize) -> NSRect {
            let size = self.size();
            let ratio = (line.size.width / size.width).min(1.0);
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(size.width * ratio, size.height * ratio))
        }

        #[unsafe(method(drawWithFrame:inView:))]
        fn draw(&self, frame: NSRect, _: Option<&NSView>) {
            #[cfg(feature = "drive")]
            let started = std::time::Instant::now();
            draw_in(&self.ivars().drawing, frame);
            #[cfg(feature = "drive")]
            SLOWEST.set(SLOWEST.get().max(started.elapsed()));
        }
    }
);

impl DiagramCell {
    fn size(&self) -> NSSize {
        let CellState { drawing, zoom } = self.ivars();
        NSSize::new(f64::from(drawing.width) * zoom, f64::from(drawing.height) * zoom)
    }
}

/// Draws into the current view, which has its origin at the top.
///
/// Lines go through a strip of pixels that is thrown away at once. Drawn on the
/// page itself, they would be left to the graphics chip, and macOS keeps several
/// megabytes for that as long as the window is open.
pub fn draw_in(drawing: &Drawing, frame: NSRect) {
    let Some(page) = NSGraphicsContext::currentContext().map(|c| c.CGContext()) else { return };
    let needed = NSIntersectionRect(CGContext::clip_bounding_box(Some(&page)), frame);
    let dots = CGContext::convert_size_to_device_space(Some(&page), NSSize::new(1.0, 1.0)).width.abs().max(0.1);
    if needed.size.width <= 0.0 || needed.size.height <= 0.0 {
        return;
    }
    // On whole pixels, or it would be blurred.
    let (down, up) = (|v: f64| (v * dots).floor() / dots, |v: f64| (v * dots).ceil() / dots);
    let (left, right, bottom) = (down(needed.origin.x), up(needed.max().x), up(needed.max().y));
    let mut top = down(needed.origin.y);
    while top < bottom {
        let height = STRIP.min(bottom - top);
        let strip = NSRect::new(NSPoint::new(left, top), NSSize::new(right - left, height));
        if let Some(image) = strip_of(drawing, frame, strip, dots) {
            draw_pixels(&image, strip);
        }
        top += height;
    }
}

/// The part of a drawing that is in `strip`, as pixels.
fn strip_of(drawing: &Drawing, frame: NSRect, strip: NSRect, dots: f64) -> Option<CFRetained<CGImage>> {
    let (width, height) = ((strip.size.width * dots).round().max(1.0), (strip.size.height * dots).round().max(1.0));
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    let info = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
    let context = unsafe { CGBitmapContextCreate(null_mut(), width as usize, height as usize, 8, 0, Some(&space), info) }?;
    // From the top left, as on the page.
    CGContext::translate_ctm(Some(&context), 0.0, height);
    CGContext::scale_ctm(Some(&context), width / strip.size.width, -height / strip.size.height);
    CGContext::translate_ctm(Some(&context), frame.origin.x - strip.origin.x, frame.origin.y - strip.origin.y);
    let scale = frame.size.width / f64::from(drawing.width);
    CGContext::scale_ctm(Some(&context), scale, scale);
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&NSGraphicsContext::graphicsContextWithCGContext_flipped(&context, true)));
    draw_shapes(drawing, &context);
    NSGraphicsContext::restoreGraphicsState_class();
    CGBitmapContextCreateImage(Some(&context))
}

fn draw_shapes(drawing: &Drawing, context: &CGContext) {
    let context = Some(context);
    let needed = CGContext::clip_bounding_box(context);
    let (top, bottom) = (needed.origin.y as f32, needed.max().y as f32);
    for shape in &drawing.shapes {
        // Only what is in this strip.
        match shape {
            Shape::Outline(steps, look) => {
                let (first, last) = reach(steps);
                if last + look.width >= top && first - look.width <= bottom {
                    draw_outline(context, steps, look);
                }
            }
            Shape::Label(label) => {
                let is_level = label.angle.abs() < 0.1;
                if !is_level || (label.y + label.size >= top && label.y - 2.0 * label.size <= bottom) {
                    draw_label(context, label);
                }
            }
        }
    }
}

/// The highest and the lowest point.
fn reach(steps: &[Step]) -> (f32, f32) {
    steps.iter().fold((f32::MAX, f32::MIN), |(low, high), step| match *step {
        Step::Move(_, y) | Step::Line(_, y) => (low.min(y), high.max(y)),
        Step::Curve(_, a, _, b, _, y) => (low.min(a).min(b).min(y), high.max(a).max(b).max(y)),
        Step::Close => (low, high),
    })
}

fn draw_outline(context: Option<&CGContext>, steps: &[Step], look: &Look) {
    let n = |v: f32| f64::from(v);
    CGContext::begin_path(context);
    for step in steps {
        match *step {
            Step::Move(x, y) => CGContext::move_to_point(context, n(x), n(y)),
            Step::Line(x, y) => CGContext::add_line_to_point(context, n(x), n(y)),
            Step::Curve(a, b, c, d, x, y) => CGContext::add_curve_to_point(context, n(a), n(b), n(c), n(d), n(x), n(y)),
            Step::Close => CGContext::close_path(context),
        }
    }
    let parts = |c: Color| c.map(|v| f64::from(v) / 255.0);
    if let Some([r, g, b, a]) = look.fill.map(parts) {
        CGContext::set_rgb_fill_color(context, r, g, b, a);
    }
    if let Some([r, g, b, a]) = look.stroke.map(parts) {
        CGContext::set_rgb_stroke_color(context, r, g, b, a);
        CGContext::set_line_width(context, n(look.width));
        CGContext::set_line_cap(context, if look.is_round { CGLineCap::Round } else { CGLineCap::Butt });
        CGContext::set_line_join(context, if look.is_round { CGLineJoin::Round } else { CGLineJoin::Miter });
        let dash: Vec<f64> = look.dash.iter().copied().map(n).collect();
        unsafe { CGContext::set_line_dash(context, 0.0, if dash.is_empty() { std::ptr::null() } else { dash.as_ptr() }, dash.len()) };
    }
    let mode = match (look.fill, look.stroke) {
        (Some(_), Some(_)) => CGPathDrawingMode::FillStroke,
        (Some(_), None) => CGPathDrawingMode::Fill,
        (None, Some(_)) => CGPathDrawingMode::Stroke,
        (None, None) => return,
    };
    CGContext::draw_path(context, mode);
}

fn draw_label(context: Option<&CGContext>, label: &Label) {
    let text = NSMutableAttributedString::new();
    let mut height = 0.0_f64;
    for part in &label.parts {
        // The font that the layout was worked out for.
        let name = match (part.is_bold, part.is_italic) {
            (false, false) => "Helvetica",
            (true, false) => "Helvetica-Bold",
            (false, true) => "Helvetica-Oblique",
            (true, true) => "Helvetica-BoldOblique",
        };
        let size = f64::from(label.size);
        let font = NSFont::fontWithName_size(&NSString::from_str(name), size).unwrap_or_else(|| NSFont::systemFontOfSize(size));
        height = height.max(font.ascender());
        let [r, g, b, a] = part.color.map(|v| f64::from(v) / 255.0);
        let color = NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, a);
        let keys = unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
        let values: [Retained<AnyObject>; 2] = [font.into_super().into_super(), color.into_super().into_super()];
        let look = NSDictionary::from_retained_objects(&keys, &values);
        let part = unsafe { NSAttributedString::new_with_attributes(&NSString::from_str(&part.text), &look) };
        text.appendAttributedString(&part);
    }
    let width = text.size().width;
    let left = match label.anchor {
        Anchor::Start => 0.0,
        Anchor::Middle => -width / 2.0,
        Anchor::End => -width,
    };
    CGContext::save_g_state(context);
    CGContext::translate_ctm(context, label.x.into(), label.y.into());
    CGContext::rotate_ctm(context, f64::from(label.angle).to_radians());
    text.drawAtPoint(NSPoint::new(left, -height));
    CGContext::restore_g_state(context);
}
