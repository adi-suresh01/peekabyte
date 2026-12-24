//! Mermaid diagrams and formulas on a page. They are drawn as lines and letters
//! right where they are, so there is no picture of them in memory, and they stay
//! sharp at any zoom.

use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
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
use objc2_core_foundation::{CFRetained, CGAffineTransform};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGDataProvider, CGFont, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo, CGLineCap,
    CGLineJoin, CGPathDrawingMode, kCGColorSpaceSRGB,
};
use objc2_foundation::{NSAttributedString, NSDictionary, NSIntersectionRect, NSMutableAttributedString, NSPoint, NSRect, NSSize, NSString};
use peekabyte_core::drawing::{Anchor, Color, Drawing, Label, Look, Request, Shape, Source, Step};
use peekabyte_core::theme::is_light;

use crate::images::draw_pixels;

/// How long a page may wait for its diagrams. After that it is shown without
/// them, and they come in later.
const WAIT: Duration = Duration::from_millis(120);
/// Height of the strips that diagrams are drawn in, in points.
const STRIP: f64 = 128.0;
/// Longer texts are shown as they are.
const MAX_TEXT: usize = 100_000;

type Known = HashMap<Source, Option<Rc<Drawing>>>;

#[derive(Clone)]
pub struct Drawings(Rc<Inner>);

struct Inner {
    mtm: MainThreadMarker,
    /// `None` for one that can't be drawn.
    known: RefCell<Known>,
    /// Whether they have the colors of the light theme.
    is_light: std::cell::Cell<bool>,
    on_arrival: OnceCell<Box<dyn Fn()>>,
    /// How many times the helper is at work.
    #[cfg(feature = "drive")]
    waiting: std::cell::Cell<usize>,
}

impl Drawings {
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

    /// Gets the drawings of a page ready, and forgets all others.
    pub fn prepare(&self, sources: Vec<Source>) {
        let is_light = is_light();
        let is_other_theme = self.0.is_light.replace(is_light) != is_light;
        let mut known = self.0.known.borrow_mut();
        let mut wanted: HashSet<&Source> = sources.iter().filter(|s| s.text().len() <= MAX_TEXT).collect();
        known.retain(|source, _| !is_other_theme && wanted.contains(source));
        wanted.retain(|source| !known.contains_key(*source));
        // In the order of the page, each once.
        let new: Vec<Source> = sources.iter().filter(|s| wanted.remove(s)).cloned().collect();
        drop(known);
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

    pub fn get(&self, source: &Source) -> Option<Rc<Drawing>> {
        self.0.known.borrow().get(source).cloned().flatten()
    }

    /// A drawing to put in text, `lift` points above the line it stands on.
    pub fn attachment(&self, drawing: Rc<Drawing>, scale: f64, lift: f64) -> Retained<NSTextAttachment> {
        let cell = DrawingCell::alloc(self.0.mtm).set_ivars(CellState { drawing, scale, lift });
        let cell: Retained<DrawingCell> = unsafe { msg_send![super(cell), init] };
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

    /// How many formulas there are.
    #[cfg(feature = "drive")]
    pub fn formulas(&self) -> usize {
        self.0.known.borrow().iter().filter(|(s, d)| matches!(s, Source::Formula(_)) && d.is_some()).count()
    }

    /// Width, height and number of shapes of each diagram.
    #[cfg(feature = "drive")]
    pub fn state(&self) -> Vec<(f32, f32, usize)> {
        let known = self.0.known.borrow();
        let diagrams = known.iter().filter(|(s, _)| matches!(s, Source::Diagram(_)));
        diagrams.filter_map(|(_, d)| d.as_ref()).map(|d| (d.width, d.height, d.shapes.len())).collect()
    }
}

impl Inner {
    fn add(&self, drawn: Vec<(Source, Option<Drawing>)>) {
        self.known.borrow_mut().extend(drawn.into_iter().map(|(source, d)| (source, d.map(Rc::new))));
    }
}

/// Has a helper program work out how the drawings look. If one of them makes it
/// fail, it is started again for those after that.
fn draw(sources: Vec<Source>, is_light: bool) -> Vec<(Source, Option<Drawing>)> {
    let mut drawn: Vec<Option<Drawing>> = Vec::with_capacity(sources.len());
    while drawn.len() < sources.len() {
        let request = Request { is_light, sources: sources[drawn.len()..].to_vec() };
        if ask(&request, &mut drawn).is_none() {
            break;
        }
        // Got stuck at the next one.
        if drawn.len() < sources.len() {
            drawn.push(None);
        }
    }
    drawn.resize(sources.len(), None);
    sources.into_iter().zip(drawn).collect()
}

/// Adds the answers that came. `None` if the helper can't be started.
fn ask(request: &Request, drawn: &mut Vec<Option<Drawing>>) -> Option<()> {
    let helper = std::env::current_exe().ok()?.with_file_name("peekabyte-draw");
    let mut child = Command::new(helper).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    // It reads all of this before it answers. If it does not, the answers end.
    let _ = child.stdin.take()?.write_all(&serde_json::to_vec(request).ok()?);
    let answers = BufReader::new(child.stdout.take()?).lines();
    drawn.extend(answers.map_while(|line| serde_json::from_str(&line.ok()?).ok()).take(request.sources.len()));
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
    scale: f64,
    /// How far above the line of the text its own line is.
    lift: f64,
}

define_class!(
    /// A diagram or a formula, no wider than the space it is in.
    #[unsafe(super(NSTextAttachmentCell))]
    #[thread_kind = MainThreadOnly]
    #[name = "PeekabyteDrawingCell"]
    #[ivars = CellState]
    pub struct DrawingCell;

    impl DrawingCell {
        #[unsafe(method(cellSize))]
        fn cell_size(&self) -> NSSize {
            self.size()
        }

        #[unsafe(method(cellBaselineOffset))]
        fn cell_baseline_offset(&self) -> NSPoint {
            NSPoint::new(0.0, self.offset(1.0))
        }

        #[unsafe(method(cellFrameForTextContainer:proposedLineFragment:glyphPosition:characterIndex:))]
        fn cell_frame(&self, _: &NSTextContainer, line: NSRect, _: NSPoint, _: usize) -> NSRect {
            let size = self.size();
            let ratio = (line.size.width / size.width).min(1.0);
            NSRect::new(NSPoint::new(0.0, self.offset(ratio)), NSSize::new(size.width * ratio, size.height * ratio))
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

impl DrawingCell {
    fn size(&self) -> NSSize {
        let CellState { drawing, scale, .. } = self.ivars();
        NSSize::new(f64::from(drawing.width) * scale, f64::from(drawing.height) * scale)
    }

    /// Where its lower edge is, above the line of the text.
    fn offset(&self, ratio: f64) -> f64 {
        let CellState { drawing, scale, lift, .. } = self.ivars();
        lift - f64::from(drawing.depth) * scale * ratio
    }
}

/// Draws into the current view, which has its origin at the top.
///
/// Lines go through a strip of pixels that is thrown away at once. Drawn on the
/// page itself, they would be left to the graphics chip, and macOS keeps several
/// megabytes for that as long as the window is open. It also keeps each strip
/// until that part of the page is drawn again, so there should not be hundreds of
/// them. Formulas have only letters and bars, which are drawn directly.
pub fn draw_in(drawing: &Drawing, frame: NSRect) {
    let Some(page) = NSGraphicsContext::currentContext().map(|c| c.CGContext()) else { return };
    if drawing.shapes.iter().all(|s| matches!(s, Shape::Glyph { .. }) || bar(s).is_some()) {
        let scale = frame.size.width / f64::from(drawing.width);
        CGContext::save_g_state(Some(&page));
        CGContext::translate_ctm(Some(&page), frame.origin.x, frame.origin.y);
        CGContext::scale_ctm(Some(&page), scale, scale);
        draw_shapes(drawing, &page);
        return CGContext::restore_g_state(Some(&page));
    }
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

/// The area and the color of a shape that is nothing but a filled rectangle.
fn bar(shape: &Shape) -> Option<(NSRect, Color)> {
    let Shape::Outline(steps, Look { fill: Some(color), stroke: None, .. }) = shape else { return None };
    let [Step::Move(left, top), Step::Line(right, a), Step::Line(b, bottom), Step::Line(c, d), Step::Close] = steps[..] else { return None };
    let is_level = a == top && b == right && c == left && d == bottom;
    let size = NSSize::new((right - left).abs().into(), (bottom - top).abs().into());
    is_level.then(|| (NSRect::new(NSPoint::new(left.min(right).into(), top.min(bottom).into()), size), *color))
}

/// The font of the formulas. It has the same numbers for its letters as the one
/// that the helper lays formulas out with.
fn math_font() -> Option<CFRetained<CGFont>> {
    static BYTES: &[u8] = include_bytes!("../fonts/STIXTwoMath-Regular-subset.otf");
    thread_local!(static FONT: OnceCell<Option<CFRetained<CGFont>>> = const { OnceCell::new() });
    FONT.with(|font| {
        let load = || {
            // Not copied, so it only takes memory where it is read.
            let data = unsafe { CGDataProvider::with_data(null_mut(), BYTES.as_ptr().cast(), BYTES.len(), None) }?;
            CGFont::with_data_provider(&data)
        };
        font.get_or_init(load).clone()
    })
}

fn draw_shapes(drawing: &Drawing, context: &CGContext) {
    let context = Some(context);
    let needed = CGContext::clip_bounding_box(context);
    let (top, bottom) = (needed.origin.y as f32, needed.max().y as f32);
    for shape in &drawing.shapes {
        if let Some((area, color)) = bar(shape) {
            let [r, g, b, a] = color.map(|v| f64::from(v) / 255.0);
            CGContext::set_rgb_fill_color(context, r, g, b, a);
            CGContext::fill_rect(context, area);
            continue;
        }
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
            Shape::Glyph { id, x, y, size, color } => {
                let [r, g, b, a] = color.map(|v| f64::from(v) / 255.0);
                CGContext::save_g_state(context);
                CGContext::set_rgb_fill_color(context, r, g, b, a);
                CGContext::set_font(context, math_font().as_deref());
                CGContext::set_font_size(context, (*size).into());
                // Letters count upwards.
                CGContext::translate_ctm(context, (*x).into(), (*y).into());
                CGContext::scale_ctm(context, 1.0, -1.0);
                unsafe {
                    CGContext::set_text_matrix(context, CGAffineTransform { a: 1.0, b: 0.0, c: 0.0, d: 1.0, tx: 0.0, ty: 0.0 });
                    CGContext::show_glyphs_at_positions(context, id, &NSPoint::new(0.0, 0.0), 1);
                }
                CGContext::restore_g_state(context);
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The helper names letters by their number in its own copy of the font. After an
    /// update of its library, the copy in the app has to be the same one.
    #[test]
    fn the_font_is_the_one_that_formulas_are_laid_out_with() {
        let made = mathra::convert(r"\sqrt{\frac{\alpha + x}{2}} \in \mathbb{R} \sum_i \mathcal{L} \text{ab}", &mathra::Options::default()).unwrap();
        let font = math_font().unwrap();
        assert_eq!(CGFont::units_per_em(Some(&font)), 1000);
        let mut count = 0;
        for definition in made.svg.split("<path id=\"").skip(1) {
            let (name, rest) = definition.split_once('"').unwrap();
            let id: u16 = name.rsplit_once("-g").unwrap().1.parse().unwrap();
            let outline = rest.split_once("d=\"").unwrap().1.split_once('"').unwrap().0;
            // As large as the letter in the font, give or take what curves bend out.
            let mut own = peekabyte_core::drawing::read(&format!("<svg viewBox=\"0 0 9 9\"><path d=\"{outline}\"/></svg>")).unwrap();
            own.trim(0.0);
            let mut area = NSRect::ZERO;
            assert!(unsafe { CGFont::glyph_b_boxes(Some(&font), (&id).into(), 1, (&mut area).into()) });
            let differs = |a: f32, b: f64| (f64::from(a) - b).abs() > 40.0;
            assert!(!differs(own.width, area.size.width) && !differs(own.height, area.size.height), "{id}: {} {} {area:?}", own.width, own.height);
            count += 1;
        }
        assert!(count > 10, "{count}");
    }
}
