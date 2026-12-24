//! Shows a PDF in very little memory.
//!
//! Only one picture is kept, of what is on screen, and macOS shows it without
//! copying it. The document itself is let go as soon as scrolling pauses,
//! because macOS keeps every font and every image that it has drawn from it.

use std::cell::{Cell, OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::ptr::{NonNull, null_mut};
use std::time::Duration;

use dispatch2::{DispatchQueue, DispatchTime, MainThreadBound};
use objc2::rc::{Retained, Weak};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSEvent, NSScrollView, NSView, NSViewBoundsDidChangeNotification, NSViewFrameDidChangeNotification,
};
use objc2_core_foundation::{CFRetained, CFURL, CGAffineTransform};
use objc2_core_graphics::{
    CGContext, CGPDFArray, CGPDFBox, CGPDFDictionary, CGPDFDictionaryRef, CGPDFDocument, CGPDFPage,
};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSPoint, NSRect, NSSize, NSURL};
use wisp_core::pages::Pages;
use wisp_core::theme::{Rgba, is_light, theme};

use crate::decode::file_url;
use crate::memory::{footprint, release_soon};
use crate::picture::Picture;
use crate::render::color;

/// How much macOS may keep of what it has drawn while scrolling goes on. Less
/// makes scans stutter, because each of their pages is a large image.
const CACHE: u64 = 48 << 20;
const PAUSE: Duration = Duration::from_millis(300);
const LINE: f64 = 40.0;

/// Why a file can't be shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Locked,
    Damaged,
}

/// What is on screen, and where it is in the document, in pixels.
struct Shown {
    picture: Picture,
    left: isize,
    top: isize,
    scale: f64,
    is_light: bool,
}

pub struct State {
    path: PathBuf,
    /// Width and height of each page, in points.
    sizes: Vec<(f64, f64)>,
    zoom: Cell<f64>,
    pages: RefCell<Pages>,
    /// Open only while pages are being drawn.
    doc: RefCell<Option<CFRetained<CGPDFDocument>>>,
    /// Memory in use when the document was opened.
    base: Cell<u64>,
    canvas: OnceCell<Retained<Canvas>>,
    shown: RefCell<Option<Shown>>,
    /// The picture before that, to draw the next one in.
    spare: RefCell<Option<Picture>>,
    /// Counts what was drawn, to notice a pause.
    drawn: Cell<u64>,
    /// How long each picture took, in milliseconds.
    #[cfg(feature = "drive")]
    took: RefCell<Vec<f64>>,
}

define_class!(
    /// As large as all pages together. It draws nothing and so has no memory of
    /// its own.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "WispPdf"]
    #[ivars = State]
    pub struct PdfPages;

    impl PdfPages {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        /// Otherwise macOS scrolls ahead of what is drawn.
        #[unsafe(method(isCompatibleWithResponsiveScrolling))]
        fn scrolls_ahead() -> bool {
            false
        }

        #[unsafe(method(scrolled:))]
        fn scrolled(&self, _: &NSNotification) {
            self.follow();
        }

        #[unsafe(method(resized:))]
        fn resized(&self, _: &NSNotification) {
            let place = self.place();
            self.arrange();
            self.go_to(place);
        }

        #[unsafe(method(viewDidChangeBackingProperties))]
        fn moved_to_other_screen(&self) {
            self.redraw();
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let page = self.visibleRect().size.height - LINE;
            let key = event.charactersIgnoringModifiers().map(|c| c.to_string());
            let by = match key.as_deref() {
                Some("\u{f700}") => -LINE,
                Some("\u{f701}") => LINE,
                Some("\u{f72c}") => -page,
                Some("\u{f72d}" | " ") => page,
                Some("\u{f729}") => f64::NEG_INFINITY,
                Some("\u{f72b}") => f64::INFINITY,
                Some("\u{1b}") => {
                    let app = NSApplication::sharedApplication(self.mtm());
                    unsafe { app.sendAction_to_from(sel!(putFindAway:), None, Some(self)) };
                    return;
                }
                _ => return unsafe { msg_send![super(self), keyDown: event] },
            };
            self.scroll_by(by);
        }
    }
);

define_class!(
    /// Shows the picture of the part that can be seen.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "WispPdfCanvas"]
    struct Canvas;

    impl Canvas {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(wantsUpdateLayer))]
        fn has_its_own_picture(&self) -> bool {
            true
        }

        #[unsafe(method(updateLayer))]
        fn update_layer(&self) {
            if let Some(pages) = unsafe { self.superview() }.and_then(|v| v.downcast::<PdfPages>().ok()) {
                pages.paint(self);
            }
        }
    }
);

impl PdfPages {
    /// Runs `with` with the document, opening it if needed.
    fn with_doc<R>(&self, with: impl FnOnce(Option<&CGPDFDocument>) -> R) -> R {
        let state = self.ivars();
        if state.doc.borrow().is_none() {
            state.base.set(footprint());
            *state.doc.borrow_mut() = open(&state.path);
        }
        with(state.doc.borrow().as_deref())
    }

    fn scroll_view(&self) -> Option<Retained<NSScrollView>> {
        self.enclosingScrollView()
    }

    /// Lays the pages out for the width of the window and the zoom.
    fn arrange(&self) {
        let Some(scroll) = self.scroll_view() else { return };
        let (state, room) = (self.ivars(), scroll.contentView().bounds().size);
        let pages = Pages::new(&state.sizes, room.width, state.zoom.get());
        let size = NSSize::new(pages.width.max(room.width), pages.height.max(room.height));
        *state.pages.borrow_mut() = pages;
        self.setFrameSize(size);
        self.follow();
    }

    /// Moves the canvas to what can be seen now.
    fn follow(&self) {
        let (Some(canvas), Some(scroll)) = (self.ivars().canvas.get(), self.scroll_view()) else { return };
        let (seen, all) = (scroll.contentView().bounds(), self.frame().size.width);
        // Beside the pages there is nothing to draw.
        let column = self.ivars().pages.borrow().width.min(all);
        let left = (((all - column) / 2.0).floor()).max(seen.origin.x);
        let right = (((all + column) / 2.0).ceil()).min(seen.origin.x + seen.size.width);
        canvas.setFrame(NSRect::new(NSPoint::new(left, seen.origin.y), NSSize::new((right - left).max(0.0), seen.size.height)));
        canvas.setNeedsDisplay(true);
    }

    /// Draws everything on screen again.
    fn redraw(&self) {
        self.ivars().shown.borrow_mut().take();
        self.follow();
    }

    /// Makes the picture of what can be seen, from the last one if possible.
    fn paint(&self, canvas: &Canvas) {
        #[cfg(feature = "drive")]
        let started = std::time::Instant::now();
        let state = self.ivars();
        let (frame, dots) = (canvas.frame(), self.window().map_or(1.0, |w| w.backingScaleFactor()));
        let pixels = |points: f64| (points * dots).round() as isize;
        let (width, height) = (pixels(frame.size.width) as usize, pixels(frame.size.height) as usize);
        let (left, top, scale) = (pixels(frame.origin.x), pixels(frame.origin.y), state.pages.borrow().scale * dots);
        let old = state.shown.borrow_mut().take();
        let spare = state.spare.borrow_mut().take().filter(|p| p.is_free(width, height));
        let Some(picture) = spare.or_else(|| Picture::new(width.max(1), height.max(1))) else { return };
        let same = old.as_ref().filter(|o| o.left == left && o.scale == scale && o.is_light == is_light());
        let rows = same.map_or(0..height, |old| picture.take_moved(&old.picture, top - old.top));
        if !rows.is_empty() {
            let area = NSRect::new(
                NSPoint::new(left as f64 / dots, (top + rows.start as isize) as f64 / dots),
                NSSize::new(width as f64 / dots, rows.len() as f64 / dots),
            );
            picture.draw(dots, |context| {
                CGContext::translate_ctm(Some(context), -(left as f64) / dots, -(top as f64) / dots);
                CGContext::clip_to_rect(Some(context), area);
                self.draw(context, area);
            });
        }
        if let Some(layer) = canvas.layer() {
            picture.show_in(&layer, dots);
        }
        *state.spare.borrow_mut() = old.map(|o| o.picture);
        *state.shown.borrow_mut() = Some(Shown { picture, left, top, scale, is_light: is_light() });
        if footprint() > state.base.get() + CACHE {
            state.doc.borrow_mut().take();
        }
        #[cfg(feature = "drive")]
        state.took.borrow_mut().push(started.elapsed().as_secs_f64() * 1000.0);
        self.rest_soon();
    }

    fn draw(&self, context: &CGContext, area: NSRect) {
        let state = self.ivars();
        fill(context, theme().content_bg, area);
        let (pages, middle) = (state.pages.borrow(), self.frame().size.width / 2.0);
        self.with_doc(|doc| {
            for i in pages.between(area.origin.y, area.origin.y + area.size.height) {
                let (top, width, height) = pages.page(i);
                let place = NSRect::new(NSPoint::new((middle - width / 2.0).round(), top), NSSize::new(width, height));
                // Paper is white in every theme.
                fill(context, theme().paper, place);
                let Some(page) = CGPDFDocument::page(doc, i + 1) else { continue };
                let (own_width, own_height) = state.sizes[i];
                CGContext::save_g_state(Some(context));
                CGContext::clip_to_rect(Some(context), place);
                // Pages count from the bottom left.
                CGContext::translate_ctm(Some(context), place.origin.x, place.origin.y + height);
                CGContext::scale_ctm(Some(context), width / own_width, -height / own_height);
                let own = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(own_width, own_height));
                // Turns pages that are stored sideways.
                let turn: CGAffineTransform = CGPDFPage::drawing_transform(Some(&page), CGPDFBox::CropBox, own, 0, true);
                CGContext::concat_ctm(Some(context), turn);
                CGContext::draw_pdf_page(Some(context), Some(&page));
                CGContext::restore_g_state(Some(context));
            }
        });
    }

    /// Lets go of everything but the picture on screen once scrolling pauses.
    fn rest_soon(&self) {
        let drawn = self.ivars().drawn.get() + 1;
        self.ivars().drawn.set(drawn);
        let pages = MainThreadBound::new(Weak::from(self), self.mtm());
        let _ = DispatchQueue::main().after(DispatchTime::try_from(PAUSE).unwrap_or(DispatchTime::NOW), move || {
            let mtm = MainThreadMarker::new().expect("the main queue runs on the main thread");
            if let Some(pages) = pages.get(mtm).load().filter(|p| p.ivars().drawn.get() == drawn) {
                pages.rest();
            }
        });
    }

    fn rest(&self) {
        let state = self.ivars();
        state.doc.borrow_mut().take();
        state.spare.borrow_mut().take();
        let mut shown = state.shown.borrow_mut();
        let layer = state.canvas.get().and_then(|c| c.layer());
        if let (Some(shown), Some(layer), Some(window)) = (&mut *shown, layer, self.window())
            && let Some(gray) = shown.picture.without_color()
        {
            gray.show_in(&layer, window.backingScaleFactor());
            shown.picture = gray;
        }
        release_soon();
    }

    fn place(&self) -> usize {
        self.ivars().pages.borrow().place(self.visibleRect().origin.y)
    }

    fn go_to(&self, place: usize) {
        let y = self.ivars().pages.borrow().y_of(place);
        self.scrollPoint(NSPoint::new(self.visibleRect().origin.x, y.round()));
    }

    fn scroll_by(&self, points: f64) {
        let (seen, height) = (self.visibleRect(), self.frame().size.height);
        let y = (seen.origin.y + points).clamp(0.0, (height - seen.size.height).max(0.0));
        self.scrollPoint(NSPoint::new(seen.origin.x, y.round()));
    }
}

fn fill(context: &CGContext, c: Rgba, area: NSRect) {
    let part = |v: u8| f64::from(v) / 255.0;
    CGContext::set_rgb_fill_color(Some(context), part(c.0), part(c.1), part(c.2), part(c.3));
    CGContext::fill_rect(Some(context), area);
}

fn open(path: &Path) -> Option<CFRetained<CGPDFDocument>> {
    let url: Retained<NSURL> = file_url(path);
    // The two kinds of address are the same thing to macOS.
    let url: &CFURL = unsafe { &*std::ptr::from_ref(&*url).cast() };
    CGPDFDocument::with_url(Some(url))
}

/// Whether a page has something on top that macOS leaves out when it draws the
/// page: filled-in forms, marked text, notes.
fn has_extras(page: &CGPDFPage) -> bool {
    let dictionary = CGPDFPage::dictionary(Some(page));
    let mut notes = null_mut();
    if !unsafe { CGPDFDictionary::array(dictionary, NonNull::from(c"Annots").cast(), &mut notes) } {
        return false;
    }
    (0..unsafe { CGPDFArray::count(notes) }).any(|i| {
        let mut note: CGPDFDictionaryRef = null_mut();
        let mut kind = std::ptr::null();
        unsafe {
            CGPDFArray::dictionary(notes, i, &mut note)
                && CGPDFDictionary::name(note, NonNull::from(c"Subtype").cast(), &mut kind)
                && !kind.is_null()
                // Links have no look of their own, and pop-ups belong to notes.
                && !matches!(std::ffi::CStr::from_ptr(kind).to_bytes(), b"Link" | b"Popup")
        }
    })
}

pub struct PdfView {
    scroll: Retained<NSScrollView>,
    pages: Retained<PdfPages>,
    /// Whether something in the document is not shown.
    pub is_incomplete: bool,
}

impl PdfView {
    pub fn new(mtm: MainThreadMarker, frame: NSRect, path: &Path, zoom: f64) -> Result<Self, Refusal> {
        let doc = open(path).ok_or(Refusal::Damaged)?;
        // Many files are locked against changes only, and open without a password.
        if CGPDFDocument::is_encrypted(Some(&doc)) && !CGPDFDocument::is_unlocked(Some(&doc)) {
            return Err(Refusal::Locked);
        }
        let mut is_incomplete = false;
        let sizes: Vec<_> = (1..=CGPDFDocument::number_of_pages(Some(&doc)))
            .map(|i| {
                let Some(page) = CGPDFDocument::page(Some(&doc), i) else { return (612.0, 792.0) };
                is_incomplete = is_incomplete || has_extras(&page);
                let size = CGPDFPage::box_rect(Some(&page), CGPDFBox::CropBox).size;
                let is_sideways = CGPDFPage::rotation_angle(Some(&page)) % 180 != 0;
                if is_sideways { (size.height, size.width) } else { (size.width, size.height) }
            })
            .map(|(w, h)| if w >= 1.0 && h >= 1.0 { (w, h) } else { (612.0, 792.0) })
            .collect();
        if sizes.is_empty() {
            return Err(Refusal::Damaged);
        }
        let state = State {
            path: path.to_owned(),
            sizes,
            zoom: Cell::new(zoom),
            pages: RefCell::default(),
            doc: RefCell::default(),
            base: Cell::default(),
            canvas: OnceCell::new(),
            shown: RefCell::default(),
            spare: RefCell::default(),
            drawn: Cell::default(),
            #[cfg(feature = "drive")]
            took: RefCell::default(),
        };
        let pages: Retained<PdfPages> = unsafe { msg_send![super(PdfPages::alloc(mtm).set_ivars(state)), initWithFrame: frame] };
        let canvas: Retained<Canvas> = unsafe { msg_send![Canvas::alloc(mtm), initWithFrame: frame] };
        pages.addSubview(&canvas);
        let _ = pages.ivars().canvas.set(canvas);
        let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), frame);
        scroll.setHasVerticalScroller(true);
        scroll.setHasHorizontalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setDocumentView(Some(&pages));
        let clip = scroll.contentView();
        clip.setPostsBoundsChangedNotifications(true);
        clip.setPostsFrameChangedNotifications(true);
        let center = NSNotificationCenter::defaultCenter();
        unsafe {
            center.addObserver_selector_name_object(&pages, sel!(scrolled:), Some(NSViewBoundsDidChangeNotification), Some(&clip));
            center.addObserver_selector_name_object(&pages, sel!(resized:), Some(NSViewFrameDidChangeNotification), Some(&clip));
        }
        pages.arrange();
        let view = Self { scroll, pages, is_incomplete };
        view.restyle();
        Ok(view)
    }

    pub fn view(&self) -> &NSView {
        &self.scroll
    }

    /// The view that takes the keyboard.
    pub fn pages(&self) -> &PdfPages {
        &self.pages
    }

    /// Takes the background of the theme in use.
    pub fn restyle(&self) {
        self.scroll.setBackgroundColor(&color(theme().content_bg));
        self.pages.redraw();
    }

    /// What is at the top, as a number that stays right at another size.
    pub fn place(&self) -> usize {
        self.pages.place()
    }

    pub fn go_to(&self, place: usize) {
        self.pages.go_to(place);
    }

    pub fn set_zoom(&self, zoom: f64) {
        let place = self.place();
        self.pages.ivars().zoom.set(zoom);
        self.pages.arrange();
        self.go_to(place);
    }

    /// Forgets how long pictures took so far.
    #[cfg(feature = "drive")]
    pub fn time_again(&self) {
        self.pages.ivars().took.borrow_mut().clear();
    }

    #[cfg(feature = "drive")]
    pub fn scroll_by(&self, points: f64) {
        self.pages.scroll_by(points);
    }

    #[cfg(feature = "drive")]
    pub fn scroll_to(&self, share: f64) {
        let height = self.pages.frame().size.height - self.pages.visibleRect().size.height;
        self.pages.scrollPoint(NSPoint::new(0.0, (height * share).round()));
    }

    /// Draws a part right away, and tells whether anything is on the paper there.
    #[cfg(feature = "drive")]
    pub fn draws_something(&self, share: f64) -> bool {
        self.scroll_to(share);
        self.pages.paint(self.pages.ivars().canvas.get().expect("made in new"));
        let shown = self.pages.ivars().shown.borrow();
        let picture = &shown.as_ref().expect("just drawn").picture;
        let (plain, paper) = (theme().content_bg, theme().paper);
        let name = |c: Rgba| format!("{:02x}{:02x}{:02x}", c.0, c.1, c.2);
        let (plain, paper) = (name(plain), name(paper));
        let mut places = (0..picture.height).step_by(3).flat_map(|y| (0..picture.width).step_by(5).map(move |x| (x, y)));
        places.any(|(x, y)| ![&plain, &paper].contains(&&picture.color_at(x, y)))
    }

    #[cfg(feature = "drive")]
    pub fn state(&self) -> serde_json::Value {
        let state = self.pages.ivars();
        let shown = state.shown.borrow();
        let pages = state.pages.borrow();
        let (seen, all) = (self.pages.visibleRect(), self.pages.frame().size);
        let mut took = state.took.borrow().clone();
        took.sort_by(f64::total_cmp);
        serde_json::json!({
            "pictures": took.len(),
            "median_ms": took.get(took.len() / 2),
            "slow_ms": took.get(took.len() * 95 / 100),
            "pages": pages.count(),
            "page": Pages::page_of(self.place()),
            "scale": pages.scale,
            "y": seen.origin.y,
            "is_at_end": seen.origin.y + seen.size.height >= all.height - 1.0,
            "is_document_open": state.doc.borrow().is_some(),
            "has_spare": state.spare.borrow().is_some(),
            "picture_bytes": shown.as_ref().map(|s| s.picture.bytes()),
            "pixels": shown.as_ref().map(|s| s.picture.width * s.picture.height),
            // Left edge, middle and right edge, half way down.
            "colors": shown.as_ref().map(|s| [0, s.picture.width / 2, s.picture.width - 1].map(|x| s.picture.color_at(x, s.picture.height / 2))),
        })
    }
}
