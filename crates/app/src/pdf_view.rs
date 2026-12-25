//! Shows a PDF in very little memory.
//!
//! Only one picture is kept, of what is on screen, and macOS shows it without
//! copying it. The document itself is let go as soon as scrolling pauses,
//! because macOS keeps every font and every image that it has drawn from it.

mod finding;
mod marks;
mod selecting;

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::ptr::{NonNull, null_mut};
use std::rc::Rc;
use std::time::Duration;

use dispatch2::{DispatchQueue, DispatchTime, MainThreadBound};
use objc2::rc::{Retained, Weak, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSCursor, NSEvent, NSMenu, NSMenuItem, NSPasteboard, NSScrollView, NSView, NSViewBoundsDidChangeNotification,
    NSViewFrameDidChangeNotification,
};
use objc2_core_foundation::{CFRetained, CFURL};
use objc2_core_graphics::{
    CGContext, CGPDFArray, CGPDFBox, CGPDFDictionary, CGPDFDictionaryRef, CGPDFDocument, CGPDFPage,
};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSPoint, NSRect, NSSize, NSURL};
use peekabyte_core::page_text::{Area, PageText};
use peekabyte_core::pages::Pages;
use peekabyte_core::theme::{Rgba, is_light, theme};

use crate::decode::file_url;
use crate::memory::{footprint, release_soon};
use crate::pdf_text::{PART, TextDoc, turn, upright};
use crate::picture::Picture;
use crate::render::color;
pub use finding::{Count, Go, MAX_MATCHES};
use finding::Finding;
use marks::{Mark, Marks};
use selecting::Selecting;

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

pub enum PdfEvent {
    /// A link to somewhere outside the document was clicked.
    Link(String),
    /// More was found, or the search has ended.
    Found,
    /// Something the user should know.
    Notice(&'static str),
}

/// A page and a letter on it, both counted from 0.
type Spot = (u32, u32);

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
    /// Counts what was drawn or read, to notice a pause.
    drawn: Cell<u64>,
    /// The page and the area of each link, in order of the pages.
    links: Vec<(usize, Area)>,
    /// Open only while text is being read, and how many pages were read from it.
    text_doc: RefCell<Option<TextDoc>>,
    read: Cell<usize>,
    /// The letters of pages on screen that have marks.
    texts: RefCell<HashMap<usize, Rc<PageText>>>,
    marks: Marks,
    selecting: Selecting,
    finding: Finding,
    on_event: Box<dyn Fn(PdfEvent)>,
    /// How long each picture took, in milliseconds.
    #[cfg(feature = "drive")]
    took: RefCell<Vec<f64>>,
}

define_class!(
    /// As large as all pages together. It draws nothing and so has no memory of
    /// its own.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PeekabytePdf"]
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

        /// Clicks go to the pages, not to the picture on top.
        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> Option<Retained<NSView>> {
            let hit: Option<Retained<NSView>> = unsafe { msg_send![super(self), hitTest: point] };
            hit.map(|_| self.retain().into_super())
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.press(event);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            self.drag(event);
        }

        #[unsafe(method(dragOn:))]
        fn mouse_rests(&self, event: &NSEvent) {
            self.drag_on(event);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            // A link can lead to a file that takes the place of this one.
            let _keep = self.retain();
            self.release(event);
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            let () = unsafe { msg_send![super(self), updateTrackingAreas] };
            self.watch_mouse();
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            self.set_pointer(event);
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, event: &NSEvent) {
            self.set_pointer(event);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _: &NSEvent) {
            NSCursor::arrowCursor().set();
        }

        #[unsafe(method(copy:))]
        fn copy(&self, _: Option<&AnyObject>) {
            self.copy_to(&NSPasteboard::generalPasteboard());
        }

        #[unsafe(method(selectAll:))]
        fn select_all(&self, _: Option<&AnyObject>) {
            self.select_everything();
        }

        #[unsafe(method(validateMenuItem:))]
        fn validate(&self, item: &NSMenuItem) -> bool {
            item.action() != Some(sel!(copy:)) || self.selection().is_some()
        }

        #[unsafe(method_id(menuForEvent:))]
        fn menu_for(&self, _: &NSEvent) -> Option<Retained<NSMenu>> {
            Some(self.menu())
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
    #[name = "PeekabytePdfCanvas"]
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

    /// Runs `with` with a document to read text from, opening it if needed.
    fn with_text<R>(&self, with: impl FnOnce(Option<&TextDoc>) -> R) -> R {
        let state = self.ivars();
        let read = state.read.get() + 1;
        state.read.set(read);
        if read > PART || state.text_doc.borrow().is_none() {
            state.read.set(1);
            state.text_doc.borrow_mut().take();
            *state.text_doc.borrow_mut() = TextDoc::open(&state.path);
        }
        self.rest_soon();
        with(state.text_doc.borrow().as_ref())
    }

    /// The letters of a page.
    fn page_text(&self, page: usize) -> Rc<PageText> {
        let state = self.ivars();
        let known = state.texts.borrow().get(&page).cloned();
        known.unwrap_or_else(|| {
            let size = state.sizes[page];
            let text = autoreleasepool(|_| self.with_text(|doc| doc.map_or_else(PageText::default, |d| d.read(page, size))));
            let text = Rc::new(text);
            state.texts.borrow_mut().insert(page, text.clone());
            text
        })
    }

    fn tell(&self, event: PdfEvent) {
        (self.ivars().on_event)(event);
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
        self.show_marks();
    }

    /// Where a page is.
    fn frame_of(&self, page: usize) -> NSRect {
        let (top, width, height) = self.ivars().pages.borrow().page(page);
        let left = (self.frame().size.width / 2.0 - width / 2.0).round();
        NSRect::new(NSPoint::new(left, top), NSSize::new(width, height))
    }

    /// Where a part of a page is.
    fn place_of(&self, page: usize, [left, top, right, bottom]: Area) -> NSRect {
        let (frame, (width, height)) = (self.frame_of(page), self.ivars().sizes[page]);
        let (x, y) = (frame.size.width / width, frame.size.height / height);
        NSRect::new(
            NSPoint::new(frame.origin.x + f64::from(left) * x, frame.origin.y + f64::from(top) * y),
            NSSize::new(f64::from(right - left) * x, f64::from(bottom - top) * y),
        )
    }

    /// The page at a point, or the closest one, and where the point is on it.
    fn on_page(&self, point: NSPoint) -> (usize, f32, f32) {
        let page = self.ivars().pages.borrow().nearest(point.y);
        let (frame, (width, height)) = (self.frame_of(page), self.ivars().sizes[page]);
        let x = (point.x - frame.origin.x) * width / frame.size.width;
        let y = (point.y - frame.origin.y) * height / frame.size.height;
        (page, x as f32, y as f32)
    }

    /// The areas to mark on pages that can be seen.
    fn marked(&self) -> Vec<(Mark, usize, Area)> {
        let (state, seen) = (self.ivars(), self.visibleRect());
        let pages = state.pages.borrow().between(seen.origin.y, seen.max().y);
        state.texts.borrow_mut().retain(|page, _| pages.contains(page));
        let mut marked = Vec::new();
        for page in pages {
            let number = page as u32;
            let mut mark = |mark, from: u32, to: u32| {
                let pieces = self.page_text(page).pieces(from as usize..to as usize);
                marked.extend(pieces.into_iter().map(|p| (mark, page, p)));
            };
            if let Some((from, to)) = self.selection().filter(|(from, to)| from.0 <= number && number <= to.0) {
                let end = if to.0 == number { to.1 } else { u32::MAX };
                mark(Mark::Selection, if from.0 == number { from.1 } else { 0 }, end);
            }
            let found = self.found();
            for place in found.on_page(number) {
                let is_current = found.current() == Some(*place);
                mark(if is_current { Mark::Match } else { Mark::Other }, place.at, place.at + place.len);
            }
        }
        marked
    }

    fn show_marks(&self) {
        let Some(canvas) = self.ivars().canvas.get() else { return };
        let Some(layer) = canvas.layer() else { return };
        let areas: Vec<_> = self.marked().into_iter().map(|(mark, page, area)| (mark, self.place_of(page, area))).collect();
        self.ivars().marks.show(&layer, canvas.frame().origin, &areas);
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
        let pages = state.pages.borrow().between(area.origin.y, area.max().y);
        self.with_doc(|doc| {
            for i in pages {
                let place = self.frame_of(i);
                // Paper is white in every theme.
                fill(context, theme().paper, place);
                let Some(page) = CGPDFDocument::page(doc, i + 1) else { continue };
                let (own_width, own_height) = state.sizes[i];
                CGContext::save_g_state(Some(context));
                CGContext::clip_to_rect(Some(context), place);
                // Pages count from the bottom left.
                CGContext::translate_ctm(Some(context), place.origin.x, place.max().y);
                CGContext::scale_ctm(Some(context), place.size.width / own_width, -place.size.height / own_height);
                // Turns pages that are stored sideways.
                CGContext::concat_ctm(Some(context), turn(Some(&page), state.sizes[i]));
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
        state.text_doc.borrow_mut().take();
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
        self.scroll_to_height(self.visibleRect().origin.y + points);
    }

    fn scroll_to_height(&self, y: f64) {
        let (seen, height) = (self.visibleRect(), self.frame().size.height);
        let y = y.clamp(0.0, (height - seen.size.height).max(0.0));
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

/// Calls `on_link` with the area of each link of a page. Returns whether the page
/// has something else on top that macOS leaves out when it draws the page:
/// filled-in forms, marked text, notes.
fn look_through_notes(page: &CGPDFPage, mut on_link: impl FnMut(NSRect)) -> bool {
    let dictionary = CGPDFPage::dictionary(Some(page));
    let mut notes = null_mut();
    if !unsafe { CGPDFDictionary::array(dictionary, NonNull::from(c"Annots").cast(), &mut notes) } {
        return false;
    }
    let mut has_others = false;
    for i in 0..unsafe { CGPDFArray::count(notes) } {
        let mut note: CGPDFDictionaryRef = null_mut();
        let mut kind = std::ptr::null();
        let has_kind = unsafe {
            CGPDFArray::dictionary(notes, i, &mut note)
                && CGPDFDictionary::name(note, NonNull::from(c"Subtype").cast(), &mut kind)
                && !kind.is_null()
        };
        match if has_kind { unsafe { std::ffi::CStr::from_ptr(kind) }.to_bytes() } else { b"" } {
            b"Link" => area_of(note).into_iter().for_each(&mut on_link),
            // They belong to notes.
            b"Popup" | b"" => {}
            _ => has_others = true,
        }
    }
    has_others
}

fn area_of(note: CGPDFDictionaryRef) -> Option<NSRect> {
    let mut sides = null_mut();
    if !unsafe { CGPDFDictionary::array(note, NonNull::from(c"Rect").cast(), &mut sides) } {
        return None;
    }
    let mut side = [0.0; 4];
    for (i, side) in side.iter_mut().enumerate() {
        if !unsafe { CGPDFArray::number(sides, i, side) } {
            return None;
        }
    }
    // Any two opposite corners will do.
    let [a, b, c, d] = side;
    Some(NSRect::new(NSPoint::new(a.min(c), b.min(d)), NSSize::new((a - c).abs(), (b - d).abs())))
}

pub struct PdfView {
    scroll: Retained<NSScrollView>,
    pages: Retained<PdfPages>,
    /// Whether something in the document is not shown.
    pub is_incomplete: bool,
}

impl PdfView {
    pub fn new(mtm: MainThreadMarker, frame: NSRect, path: &Path, zoom: f64, on_event: impl Fn(PdfEvent) + 'static) -> Result<Self, Refusal> {
        let doc = open(path).ok_or(Refusal::Damaged)?;
        // Many files are locked against changes only, and open without a password.
        if CGPDFDocument::is_encrypted(Some(&doc)) && !CGPDFDocument::is_unlocked(Some(&doc)) {
            return Err(Refusal::Locked);
        }
        let (mut is_incomplete, mut links) = (false, Vec::new());
        let sizes: Vec<_> = (0..CGPDFDocument::number_of_pages(Some(&doc)))
            .map(|i| {
                let usual = (612.0, 792.0);
                let Some(page) = CGPDFDocument::page(Some(&doc), i + 1) else { return usual };
                let size = CGPDFPage::box_rect(Some(&page), CGPDFBox::CropBox).size;
                let is_sideways = CGPDFPage::rotation_angle(Some(&page)) % 180 != 0;
                let size = if is_sideways { (size.height, size.width) } else { (size.width, size.height) };
                let size = if size.0 >= 1.0 && size.1 >= 1.0 { size } else { usual };
                let on_link = |area| links.push((i, upright(area, turn(Some(&page), size), size.1)));
                is_incomplete |= look_through_notes(&page, on_link);
                size
            })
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
            links,
            text_doc: RefCell::default(),
            read: Cell::default(),
            texts: RefCell::default(),
            marks: Marks::default(),
            selecting: Selecting::default(),
            finding: Finding::default(),
            on_event: Box::new(on_event),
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

    /// Starts the next search at the selection, or at what is on screen.
    pub fn find_from(&self, is_after: bool) {
        self.pages.find_from(is_after);
    }

    /// Marks what is found. `covered` is how much of the top something else hides.
    pub fn look_for(&self, query: &str, go: Go, covered: f64) {
        self.pages.look_for(query, go, covered);
    }

    /// Goes some matches on or back.
    pub fn step(&self, by: isize) {
        self.pages.step(by);
    }

    pub fn count_found(&self) -> Count {
        self.pages.count_found()
    }

    /// Takes the marks away and selects the match at hand.
    pub fn end_finding(&self) {
        self.pages.end_finding();
    }

    /// The selected text, if it is within one page and no longer than `most`.
    pub fn short_selection(&self, most: u32) -> Option<String> {
        self.pages.selection().filter(|(from, to)| from.0 == to.0 && to.1 - from.1 <= most)?;
        self.pages.selected_text()
    }

    /// The first and last page with selected text, counted from 1.
    pub fn selected_pages(&self) -> Option<(u32, u32)> {
        self.pages.selection().map(|(from, to)| (from.0 + 1, to.0 + 1))
    }

    /// The selected text for use elsewhere. Says why if the PDF does not allow that.
    pub fn text_to_copy(&self) -> Option<String> {
        self.pages.text_to_copy()
    }

    #[cfg(feature = "drive")]
    pub fn copy_to(&self, board: &NSPasteboard) {
        self.pages.copy_to(board);
    }

    /// Where a point of a page, counted from 1, is in the window.
    #[cfg(feature = "drive")]
    pub fn in_window(&self, page: usize, x: f32, y: f32) -> NSPoint {
        self.pages.in_window(page - 1, x, y)
    }

    #[cfg(feature = "drive")]
    pub fn finding_state(&self, covered: f64) -> serde_json::Value {
        self.pages.finding_state(covered)
    }

    /// Reads three pages letter by letter and looks up some links, without
    /// following them. Tells how much there was.
    #[cfg(feature = "drive")]
    pub fn try_text(&self) -> String {
        let (state, last) = (self.pages.ivars(), self.pages.ivars().sizes.len() - 1);
        let (mut letters, mut outside) = (0, 0);
        for page in [0, last / 2, last] {
            let (text, (width, height)) = (self.pages.page_text(page), state.sizes[page]);
            let pieces = text.pieces(0..usize::MAX);
            letters += text.len();
            let is_outside = |p: &&Area| p[2] < 0.0 || p[3] < 0.0 || f64::from(p[0]) > width || f64::from(p[1]) > height;
            outside += pieces.iter().filter(is_outside).count();
        }
        let (mut leads, mut dead) = (0, 0);
        for (page, [left, top, right, bottom]) in state.links.iter().take(20) {
            let (x, y) = ((left + right) / 2.0, (top + bottom) / 2.0);
            let link = autoreleasepool(|_| self.pages.with_text(|d| d?.link(*page, state.sizes[*page], x, y)));
            *(if link.is_some() { &mut leads } else { &mut dead }) += 1;
        }
        format!("{letters}_letters_{outside}_outside_{leads}_links_{dead}_dead")
    }

    /// Shows the top of a page, counted from 1.
    #[cfg(feature = "drive")]
    pub fn go_to_page(&self, page: usize) {
        self.pages.scroll_to_height(self.pages.frame_of(page - 1).origin.y);
    }

    #[cfg(feature = "drive")]
    pub fn is_drawn(&self) -> bool {
        self.pages.ivars().shown.borrow().is_some()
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
        // Before the questions below, which read text.
        let is_text_open = state.text_doc.borrow().is_some();
        let marked = self.pages.marked();
        let on_screen = |r: NSRect| {
            let r = self.pages.convertRect_toView(r, None);
            [r.origin.x, r.origin.y, r.max().x, r.max().y]
        };
        let (page, _, top) = self.pages.on_page(seen.origin);
        serde_json::json!({
            "is_text_open": is_text_open,
            "has_read_text": self.pages.count_found().has_text,
            "marked": marked.iter().map(|m| m.2).collect::<Vec<_>>(),
            "marked_on_screen": marked.first().map(|m| on_screen(self.pages.place_of(m.1, m.2))),
            "selected": self.pages.selected_text(),
            "pointer": self.pages.pointer(),
            "top_of_page": [page as i64 + 1, top.round() as i64],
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
