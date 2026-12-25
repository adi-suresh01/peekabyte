//! Shows a rendered document. One text view holds everything, so selection,
//! copy and find work across the whole document.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSCursor, NSCursorAttributeName, NSForegroundColorAttributeName, NSLinkAttributeName, NSScrollView,
    NSStrikethroughStyleAttributeName, NSTextContainer, NSTextStorage, NSToolTipAttributeName, NSView,
};
use objc2_foundation::{NSAttributedString, NSDictionary, NSNumber, NSPoint, NSRange, NSRect, NSSize, NSString, ns_string};
use peekabyte_core::changes::Part;
use peekabyte_core::refs::Outcome;
use peekabyte_core::theme::theme;

use crate::drawings::Drawings;
use crate::images::Images;
#[cfg(feature = "drive")]
use crate::layout::{BAR_GAP, BAR_WIDTH};
use crate::layout::TextLayout;
use crate::page::{PageView, rect_of, reveal, scroll_to_char, top_char};
pub use crate::render::Named;
use crate::render::{FILE_LINK, Rendered, color};

const SIDE_PADDING: f64 = 26.0;
const TOP_PADDING: f64 = 14.0;

pub struct MdView {
    scroll: Retained<NSScrollView>,
    page: Retained<PageView>,
    /// The text view does not keep its storage alive when built this way.
    storage: Retained<NSTextStorage>,
    layout: Retained<TextLayout>,
    shown: RefCell<Shown>,
    images: Images,
    drawings: Drawings,
}

/// What is known about the document on screen, besides its text.
#[derive(Default)]
struct Shown {
    blocks: Vec<crate::render::BlockPlace>,
    anchors: Vec<(String, usize)>,
    /// Files that the document names, and what is shown about them.
    named: Vec<(NSRange, Named, Outcome)>,
    /// Where each part is on the page, as start and length, and where its source is.
    parts: Vec<((u32, u32), Range<u32>)>,
}

impl MdView {
    pub fn new(mtm: MainThreadMarker, frame: NSRect) -> Self {
        // Building the layout manager by hand selects TextKit 1, which is what
        // draws text blocks and tables.
        let storage = NSTextStorage::new();
        let layout = TextLayout::create();
        // Laying out only what is visible makes macOS guess the rest, and the
        // page then jumps while scrolling. A 140KB file takes about 50ms in full.
        layout.setAllowsNonContiguousLayout(false);
        storage.addLayoutManager(&layout);
        let container = NSTextContainer::initWithSize(
            NSTextContainer::alloc(),
            NSSize::new(frame.size.width - 2.0 * SIDE_PADDING, f64::MAX),
        );
        container.setWidthTracksTextView(true);
        container.setLineFragmentPadding(0.0);
        layout.addTextContainer(&container);

        let page = PageView::new(mtm, frame, &container);
        page.setEditable(false);
        page.setSelectable(true);
        page.setVerticallyResizable(true);
        page.setHorizontallyResizable(false);
        page.setMinSize(NSSize::new(0.0, frame.size.height));
        page.setMaxSize(NSSize::new(f64::MAX, f64::MAX));
        page.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        page.setTextContainerInset(NSSize::new(SIDE_PADDING, TOP_PADDING));
        // Links already carry their color, so only the pointer is set here.
        let hand: Retained<AnyObject> = NSCursor::pointingHandCursor().into_super().into_super();
        let link = NSDictionary::from_retained_objects(&[unsafe { NSCursorAttributeName }], &[hand]);
        unsafe { page.setLinkTextAttributes(Some(&link)) };

        let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), frame);
        scroll.setHasVerticalScroller(true);
        // One that comes and goes changes the width of the page, and then all of
        // it has to be laid out a second time.
        scroll.setAutohidesScrollers(false);
        scroll.setDrawsBackground(true);
        scroll.setDocumentView(Some(&page));
        page.follow(&scroll.contentView());
        let view = Self { scroll, page, storage, layout, shown: RefCell::default(), images: Images::new(mtm), drawings: Drawings::new(mtm) };
        view.restyle();
        view
    }

    /// Takes the background of the theme in use. The text has its own colors.
    pub fn restyle(&self) {
        let background = color(theme().content_bg);
        self.page.setBackgroundColor(&background);
        self.scroll.setBackgroundColor(&background);
    }

    pub fn view(&self) -> &NSView {
        &self.scroll
    }

    pub fn images(&self) -> &Images {
        &self.images
    }

    pub fn drawings(&self) -> &Drawings {
        &self.drawings
    }

    pub fn page(&self) -> &PageView {
        &self.page
    }

    pub fn layout(&self) -> &TextLayout {
        &self.layout
    }

    /// Shows a page whose source has these `parts`.
    pub fn show(&self, rendered: Rendered, parts: &[Part]) {
        self.layout.set_marks(Vec::new(), 0);
        self.layout.set_bars(Vec::new());
        self.page.set_tables(rendered.tables);
        self.storage.setAttributedString(&rendered.text);
        #[cfg(feature = "drive")]
        self.layout.has_drawn().set(false);
        let named = rendered.named.into_iter().map(|(at, n)| (at, n, Outcome::Unknown)).collect();
        debug_assert_eq!(rendered.parts.len(), parts.len());
        let parts = rendered.parts.into_iter().zip(parts.iter().map(|p| p.src.start as u32..p.src.end as u32)).collect();
        *self.shown.borrow_mut() = Shown { blocks: rendered.blocks, anchors: rendered.anchors, named, parts };
        self.page.lay_out();
    }

    /// Puts bars next to the parts that are new. Those that follow each other share one.
    pub fn show_news(&self, news: &[bool]) {
        let mut bars: Vec<(u32, u32)> = Vec::new();
        let mut was_new = false;
        for (((start, len), _), is_new) in self.shown.borrow().parts.iter().zip(news) {
            match bars.last_mut().filter(|_| was_new) {
                Some(bar) if *is_new => bar.1 = bar.1.max(start + len - bar.0),
                _ if *is_new => bars.push((*start, *len)),
                _ => {}
            }
            was_new = *is_new;
        }
        if bars != self.layout.bars() {
            self.layout.set_bars(bars);
            self.page.setNeedsDisplay(true);
        }
    }

    /// Goes to the next bar that is out of sight, or to the one before. Starts over at
    /// the end.
    pub fn step_news(&self, by: isize) {
        let bars = self.layout.bars();
        let seen = self.page.visibleRect();
        let place = |bar: &&(u32, u32)| rect_of(&self.page, (bar.0, 1));
        let is_below = |bar: &&(u32, u32)| place(bar).is_some_and(|r| r.max().y > seen.max().y);
        let is_above = |bar: &&(u32, u32)| place(bar).is_some_and(|r| r.origin.y < seen.origin.y);
        let next = if by > 0 { bars.iter().find(is_below).or(bars.first()) } else { bars.iter().rev().find(is_above).or(bars.last()) };
        if let Some(bar) = next {
            reveal(&self.page, (bar.0, 1), 0.0);
        }
    }

    /// Where the selected text and all of the parts it is in are in the source.
    pub fn selected_source(&self) -> Option<Range<usize>> {
        let selected = self.page.selectedRange();
        let (from, to) = (selected.location as u32, (selected.location + selected.length) as u32);
        let shown = self.shown.borrow();
        let parts = shown.parts.iter().filter(|((start, len), _)| *start < to && start + len > from).map(|(_, src)| src);
        parts.cloned().reduce(|a, b| a.start.min(b.start)..a.end.max(b.end)).map(|src| src.start as usize..src.end as usize)
    }

    /// The files that the document names, each once.
    pub fn named(&self) -> Vec<Named> {
        let shown = self.shown.borrow();
        let all: HashSet<_> = shown.named.iter().map(|n| &n.1).collect();
        all.into_iter().cloned().collect()
    }

    /// Makes links of the files that are there, and marks those that are not.
    pub fn show_outcomes(&self, known: &HashMap<Named, Outcome>) {
        let mut shown = self.shown.borrow_mut();
        let changed = shown.named.iter_mut().filter_map(|(at, named, old)| {
            let new = known.get(named).filter(|new| *new != old)?;
            *old = new.clone();
            Some((*at, named, new))
        });
        // Together, so that the page is only laid out again once.
        self.storage.beginEditing();
        for (at, named, outcome) in changed {
            self.show_outcome(at, named, outcome);
        }
        self.storage.endEditing();
    }

    fn show_outcome(&self, at: NSRange, named: &Named, outcome: &Outcome) {
        let set = |name, value: &AnyObject| unsafe { self.storage.addAttribute_value_range(name, value, at) };
        let unset = |name| self.storage.removeAttribute_range(name, at);
        let (link, hint, line) = unsafe { (NSLinkAttributeName, NSToolTipAttributeName, NSStrikethroughStyleAttributeName) };
        let is_code = matches!(named, Named::Code(_));
        if *outcome == Outcome::Missing {
            set(line, &NSNumber::new_i32(1));
            set(hint, ns_string!("There is no such file"));
        } else {
            unset(line);
            unset(hint);
        }
        let text_color = match outcome {
            Outcome::Missing => theme().missing,
            Outcome::Unknown if is_code => theme().inline_code_text,
            _ => theme().link,
        };
        set(unsafe { NSForegroundColorAttributeName }, &color(text_color));
        if let (Named::Code(reference), Outcome::Found(path)) = (named, outcome) {
            let (from, to) = reference.lines.unwrap_or((0, 0));
            set(link, &NSString::from_str(&format!("{FILE_LINK}{from}-{to}:{}", path.display())));
            set(hint, &NSString::from_str(&path.display().to_string()));
        } else if is_code {
            unset(link);
        }
    }

    /// Drops the document, so a hidden or empty view holds no content.
    pub fn clear(&self) {
        self.layout.set_marks(Vec::new(), 0);
        self.layout.set_bars(Vec::new());
        self.page.set_tables(Vec::new());
        self.storage.setAttributedString(&NSAttributedString::new());
        *self.shown.borrow_mut() = Shown::default();
        self.images.clear();
        self.drawings.clear();
        self.page.clear();
    }

    /// Source offset of whatever is at the top of the view.
    pub fn anchor(&self) -> usize {
        let Some(char) = top_char(&self.page) else { return 0 };
        let blocks = &self.shown.borrow().blocks;
        let at = blocks.partition_point(|b| b.text.location <= char).saturating_sub(1);
        blocks.get(at).map_or(0, |b| {
            b.src.start + scale(char.saturating_sub(b.text.location), b.text.length, b.src.len())
        })
    }

    pub fn scroll_to_anchor(&self, anchor: usize) {
        let blocks = &self.shown.borrow().blocks;
        let at = blocks.partition_point(|b| b.src.start <= anchor).saturating_sub(1);
        let Some(b) = blocks.get(at).filter(|_| anchor > 0) else {
            return self.page.scrollPoint(NSPoint::new(0.0, 0.0));
        };
        let inside = anchor.saturating_sub(b.src.start).min(b.src.len());
        scroll_to_char(&self.page, b.text.location + scale(inside, b.src.len(), b.text.length.saturating_sub(1)));
    }

    /// Which of the `marks` on the page belongs to a match in its source. `places`
    /// are all matches in the source, in bytes. Not every one of them is on the
    /// page, which does not show the addresses of links, for example.
    pub fn match_at(&self, places: &[usize], index: usize, marks: &[(u32, u32)]) -> Option<usize> {
        let shown = self.shown.borrow();
        let at = shown.blocks.partition_point(|b| b.src.start <= places[index]).checked_sub(1)?;
        let block = &shown.blocks[at];
        let range_of = |from: usize, to: usize| marks.partition_point(|m| (m.0 as usize) < from)..marks.partition_point(|m| (m.0 as usize) < to);
        let on_page = range_of(block.text.location, block.text.location + block.text.length);
        let in_source: Vec<_> = (0..places.len()).filter(|i| block.src.contains(&places[*i])).collect();
        if on_page.is_empty() {
            // Not shown at all, so go to the nearest one after it.
            return (on_page.start < marks.len()).then_some(on_page.start);
        }
        let nth = in_source.iter().position(|i| *i == index).unwrap_or(0);
        // One to one if all of them are shown, or else counted by how far along.
        let nth = if in_source.len() == on_page.len() { nth } else { nearest(block, places[index], &marks[on_page.clone()]) };
        Some(on_page.start + nth.min(on_page.len() - 1))
    }

    /// Scrolls to a heading or footnote by its link name.
    pub fn scroll_to_name(&self, name: &str) {
        let anchors = &self.shown.borrow().anchors;
        let find = |name: &str| anchors.iter().find(|(n, _)| n == name);
        if let Some((_, char)) = find(name).or_else(|| find(&name.to_lowercase())) {
            scroll_to_char(&self.page, *char);
        }
    }

    pub fn scroll_y(&self) -> f64 {
        self.scroll.contentView().bounds().origin.y
    }

    pub fn set_scroll_y(&self, y: f64) {
        self.page.scrollPoint(NSPoint::new(0.0, y));
    }
}

#[cfg(feature = "drive")]
impl MdView {
    pub fn height(&self) -> f64 {
        self.page.frame().size.height
    }

    pub fn text(&self) -> String {
        self.page.string().to_string()
    }

    /// The text next to each bar.
    pub fn news(&self) -> Vec<String> {
        let text = self.page.string();
        let piece = |(start, len): (u32, u32)| text.substringWithRange(NSRange::new(start as usize, len as usize)).to_string();
        self.layout.bars().into_iter().map(|b| piece(b).replace(['\t', '\u{200b}'], "").replace("\u{2022}", "\u{2022} ").trim().to_owned()).collect()
    }

    /// Where bars are in the window, from its left.
    pub fn bar_x(&self) -> f64 {
        self.page.convertPoint_toView(NSPoint::new(SIDE_PADDING - BAR_GAP - BAR_WIDTH / 2.0, 0.0), None).x
    }

    /// Which of the bars can be seen.
    pub fn news_on_screen(&self) -> Vec<usize> {
        let seen = self.page.visibleRect();
        let is_seen = |bar: &(u32, u32)| rect_of(&self.page, (bar.0, 1)).is_some_and(|r| r.origin.y < seen.max().y && r.max().y > seen.origin.y);
        self.layout.bars().iter().enumerate().filter(|(_, b)| is_seen(b)).map(|(i, _)| i).collect()
    }

    /// Each file that the document names, as written, and what is known of it.
    pub fn references(&self, folder: Option<&std::path::Path>) -> Vec<(String, String)> {
        let text = self.page.string();
        let shown = self.shown.borrow();
        let outcome = |o: &Outcome| match o {
            Outcome::Found(path) => folder.and_then(|f| path.strip_prefix(f).ok()).unwrap_or(path).display().to_string(),
            Outcome::Missing => "missing".to_owned(),
            Outcome::Unknown => "unknown".to_owned(),
        };
        shown.named.iter().map(|(at, _, o)| (text.substringWithRange(*at).to_string(), outcome(o))).collect()
    }

    /// Left and right edge of each image, as laid out.
    pub fn image_edges(&self) -> Vec<(f64, f64)> {
        let layout = unsafe { self.page.layoutManager() }.expect("created with a layout manager");
        let container = unsafe { self.page.textContainer() }.expect("created with a container");
        let chars = self.text().encode_utf16().collect::<Vec<_>>();
        let images = chars.iter().enumerate().filter(|(_, c)| **c == 0xfffc);
        images
            .map(|(at, _)| {
                let glyphs = objc2_foundation::NSRange::new(layout.glyphIndexForCharacterAtIndex(at), 1);
                let r = layout.boundingRectForGlyphRange_inTextContainer(glyphs, &container);
                (r.origin.x, r.origin.x + r.size.width)
            })
            .collect()
    }

    /// Clicks the `n`th link on the page.
    pub fn click_link(&self, n: usize) {
        let text = &self.storage;
        let (mut at, mut seen) = (0, 0);
        while at < text.length() {
            let mut run = objc2_foundation::NSRange::new(0, 0);
            let all = objc2_foundation::NSRange::new(0, text.length());
            let name = unsafe { objc2_app_kit::NSLinkAttributeName };
            let link = unsafe { text.attribute_atIndex_longestEffectiveRange_inRange(name, at, &mut run, all) };
            if let Some(link) = link {
                if seen == n {
                    return unsafe { self.page.clickedOnLink_atIndex(&link, at) };
                }
                seen += 1;
            }
            at = run.location + run.length;
        }
        panic!("the page has only {seen} links");
    }
}

/// The mark that is as far along the block as `place` is in its source.
fn nearest(block: &crate::render::BlockPlace, place: usize, marks: &[(u32, u32)]) -> usize {
    let guess = block.text.location + scale(place.saturating_sub(block.src.start), block.src.len(), block.text.length);
    (0..marks.len()).min_by_key(|i| (marks[*i].0 as usize).abs_diff(guess)).unwrap_or(0)
}

/// `n` out of `from`, as a share of `to`.
fn scale(n: usize, from: usize, to: usize) -> usize {
    if from == 0 { 0 } else { (n as u64 * to as u64 / from as u64) as usize }
}
