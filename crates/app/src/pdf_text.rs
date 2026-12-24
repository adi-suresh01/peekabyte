//! Text and links of a PDF, read by Apple's PDFKit.
//!
//! PDFKit is loaded when text is needed for the first time, so that looking at a
//! PDF never pays for it. It keeps everything it has read, so a document should
//! be let go after a few pages.

use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use dispatch2::{DispatchQueue, MainThreadBound};
use objc2::rc::{Allocated, Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{MainThreadMarker, msg_send, sel};
use objc2_core_foundation::CGAffineTransform;
use objc2_core_graphics::{CGAffineTransformInvert, CGPDFBox, CGPDFPage, CGPointApplyAffineTransform, CGRectApplyAffineTransform};
use objc2_foundation::{NSArray, NSPoint, NSRange, NSRect, NSSize, NSString, NSURL};
use peekabyte_core::page_text::{Area, PageText};

use crate::decode::file_url;

/// How many pages to read from a document before opening it again. All 300 pages
/// of a book at once would take 150 MB, and in parts it is just as fast.
pub const PART: usize = 25;

/// Where a link leads.
pub enum Link {
    /// A page, counted from 0, and a height on it from its top.
    Page(usize, f64),
    Address(String),
}

pub struct TextDoc(Retained<AnyObject>);

impl TextDoc {
    pub fn open(path: &Path) -> Option<Self> {
        let kit = c"/System/Library/Frameworks/PDFKit.framework/PDFKit";
        // Does nothing from the second time on.
        if unsafe { libc::dlopen(kit.as_ptr(), libc::RTLD_LAZY) }.is_null() {
            return None;
        }
        let new: Allocated<AnyObject> = unsafe { msg_send![AnyClass::get(c"PDFDocument")?, alloc] };
        let doc: Option<Retained<AnyObject>> = unsafe { msg_send![new, initWithURL: &*file_url(path)] };
        doc.map(Self)
    }

    fn page(&self, i: usize) -> Option<Retained<AnyObject>> {
        // The file may have fewer pages than it had, and asking for one that is
        // not there would end the app.
        let count: usize = unsafe { msg_send![&self.0, pageCount] };
        if i < count { unsafe { msg_send![&self.0, pageAtIndex: i] } } else { None }
    }

    /// The text of a page in UTF-16 units.
    pub fn units(&self, page: usize) -> Vec<u16> {
        self.page(page).map_or_else(Vec::new, |p| units(&p))
    }

    /// The text of a page with the place of each letter, on a page of this size.
    pub fn read(&self, page: usize, size: (f64, f64)) -> PageText {
        let Some(page) = self.page(page) else { return PageText::default() };
        let (units, turn) = (units(&page), turn_of(&page, size));
        let areas = (0..units.len()).map(|i| {
            // PDFKit can also tell the place of a letter directly, but then it does
            // not count line breaks and is off by one more letter with each line.
            let letter: Option<Retained<AnyObject>> = unsafe { msg_send![&page, selectionForRange: NSRange::new(i, 1)] };
            letter.map_or(Area::default(), |l| upright(unsafe { msg_send![&l, boundsForPage: &*page] }, turn, size.1))
        });
        let areas = areas.collect();
        PageText::new(units, areas)
    }

    /// Where the link at a point of a page leads. `None` for one that would run
    /// something.
    pub fn link(&self, page: usize, size: (f64, f64), x: f32, y: f32) -> Option<Link> {
        let page = self.page(page)?;
        let back = CGAffineTransformInvert(turn_of(&page, size));
        let point = CGPointApplyAffineTransform(NSPoint::new(x.into(), size.1 - f64::from(y)), back);
        let notes: Retained<NSArray<AnyObject>> = unsafe { msg_send![&page, annotations] };
        let note = notes.iter().find(|note| {
            let kind: Option<Retained<NSString>> = unsafe { msg_send![note, type] };
            let area: NSRect = unsafe { msg_send![note, bounds] };
            let (low, high) = (area.origin, area.max());
            let is_inside = low.x <= point.x && point.x <= high.x && low.y <= point.y && point.y <= high.y;
            is_inside && kind.is_some_and(|k| k.to_string() == "Link")
        })?;
        let address: Option<Retained<NSURL>> = unsafe { msg_send![&note, URL] };
        if let Some(address) = address.and_then(|a| a.absoluteString()) {
            return Some(Link::Address(address.to_string()));
        }
        let goal: Option<Retained<AnyObject>> = unsafe { msg_send![&note, destination] };
        let goal = goal.or_else(|| {
            let action: Option<Retained<AnyObject>> = unsafe { msg_send![&note, action] };
            let action = action.filter(|a| unsafe { msg_send![a, respondsToSelector: sel!(destination)] })?;
            unsafe { msg_send![&action, destination] }
        })?;
        let to: Option<Retained<AnyObject>> = unsafe { msg_send![&goal, page] };
        let to = to?;
        let number: usize = unsafe { msg_send![&self.0, indexForPage: &*to] };
        let point: NSPoint = unsafe { msg_send![&goal, point] };
        let area: NSRect = unsafe { msg_send![&to, boundsForBox: 1_isize] };
        // Without a height, it is a number beyond every page.
        let is_on_page = (area.origin.y..=area.max().y).contains(&point.y);
        Some(Link::Page(number, if is_on_page { area.max().y - point.y } else { 0.0 }))
    }
}

fn units(page: &AnyObject) -> Vec<u16> {
    let text: Option<Retained<NSString>> = unsafe { msg_send![page, string] };
    let Some(text) = text else { return Vec::new() };
    let mut units = vec![0_u16; text.length()];
    if let Some(first) = NonNull::new(units.as_mut_ptr()) {
        unsafe { text.getCharacters_range(first, NSRange::new(0, units.len())) };
    }
    units
}

/// Turns places on a page as it is stored into those on the page as it is shown.
fn turn_of(page: &AnyObject, size: (f64, f64)) -> CGAffineTransform {
    let page: *const CGPDFPage = unsafe { msg_send![page, pageRef] };
    turn(unsafe { page.as_ref() }, size)
}

pub fn turn(page: Option<&CGPDFPage>, (width, height): (f64, f64)) -> CGAffineTransform {
    let all = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, height));
    CGPDFPage::drawing_transform(page, CGPDFBox::CropBox, all, 0, true)
}

/// A place on a page as it is stored, which counts from the bottom, as one on
/// the page as it is shown, which counts from the top.
pub fn upright(area: NSRect, turn: CGAffineTransform, height: f64) -> Area {
    let area = CGRectApplyAffineTransform(area, turn);
    let (low, high) = (area.origin, area.max());
    [low.x as f32, (height - high.y) as f32, high.x as f32, (height - low.y) as f32]
}

/// Reads the text of all pages on another thread, starting at `first`, until
/// `stop` is set. Hands it over in parts on the main thread, in that order, and
/// says with each whether it is the last. Line breaks become spaces, because a
/// sentence goes on in the next line.
pub fn read_all(
    mtm: MainThreadMarker,
    path: PathBuf,
    count: usize,
    first: usize,
    stop: Arc<AtomicBool>,
    arrived: impl Fn(Vec<(usize, Box<str>)>, bool) + 'static,
) {
    let arrived = Arc::new(MainThreadBound::new(arrived, mtm));
    std::thread::spawn(move || {
        let send = |new: Vec<_>, is_last| {
            let (arrived, stop) = (arrived.clone(), stop.clone());
            DispatchQueue::main().exec_async(move || {
                let mtm = MainThreadMarker::new().expect("the main queue runs on the main thread");
                if !stop.load(Ordering::Relaxed) {
                    arrived.get(mtm)(new, is_last);
                }
            });
        };
        let (mut new, mut sent) = (Vec::new(), Instant::now());
        let pages: Vec<_> = (first..count).chain(0..first).collect();
        for part in pages.chunks(PART) {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            autoreleasepool(|_| {
                let doc = TextDoc::open(&path);
                for page in part {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    let mut units = autoreleasepool(|_| doc.as_ref().map_or_else(Vec::new, |d| d.units(*page)));
                    units.iter_mut().filter(|u| matches!(u, 0x0A | 0x0D)).for_each(|u| *u = 0x20);
                    new.push((*page, String::from_utf16_lossy(&units).into_boxed_str()));
                    if sent.elapsed() > Duration::from_millis(30) {
                        send(std::mem::take(&mut new), false);
                        sent = Instant::now();
                    }
                }
            });
        }
        send(new, true);
    });
}
