//! Turns a [`Document`] into one attributed string.
//!
//! Boxes, bars and rules are `NSTextBlock`s and tables are `NSTextTable`s, so
//! macOS lays them out and draws them, and the text stays selectable.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, Message};
use objc2_app_kit::{
    NSAttachmentAttributeName, NSAttributedStringNSStringDrawing, NSBackgroundColorAttributeName, NSBaselineOffsetAttributeName, NSColor, NSFont, NSFontAttributeName,
    NSFontDescriptorSymbolicTraits, NSFontWeight, NSFontWeightBold, NSFontWeightRegular, NSFontWeightSemibold,
    NSForegroundColorAttributeName, NSLinkAttributeName, NSMutableParagraphStyle, NSParagraphStyleAttributeName,
    NSStrikethroughStyleAttributeName, NSTextAlignment, NSTextBlock, NSTextBlockLayer, NSTextBlockValueType,
    NSTextBlockVerticalAlignment, NSTextTab, NSTextTable, NSTextTableBlock, NSToolTipAttributeName,
};
use objc2_foundation::{
    NSArray, NSAttributedString, NSDictionary, NSMutableAttributedString, NSNumber, NSRange, NSRectEdge, NSSize, NSString, ns_string,
};
use peekabyte_core::changes::parts_of;
use peekabyte_core::doc::{Align, Block, BlockKind, Cell, Document, Formula, ImageRef, ListItem, Span, Style, is_diagram, is_math};
use peekabyte_core::drawing::{Drawing, Source};
use peekabyte_core::highlight::{TokenKind, highlight};
use peekabyte_core::kind::{Target, resolve_image, resolve_link};
use peekabyte_core::refs::{Reference, parse as parse_reference};
use peekabyte_core::theme::{Rgba, theme};

use crate::drawings::Drawings;
use crate::images::{Images, attachment};
use crate::text_box::{BoxLook, TextBox};

const BODY_SIZE: f64 = 14.0;
const LINE_HEIGHT: f64 = 22.0;
const CODE_LINE_HEIGHT: f64 = 19.0;
const LIST_INDENT: f64 = 40.0;
const PARAGRAPH_GAP: f64 = 16.0;
const CODE_PADDING: f64 = 16.0;
const CELL_PADDING: f64 = 5.0;
const SMALL_GAP: f64 = 0.7 * BODY_SIZE;
const HEADING_SIZES: [f64; 6] = [2.0, 1.5, 1.25, 1.0, 0.875, 0.85];

/// Bullets by how deep a list is nested, as browsers draw them.
const BULLETS: [&str; 3] = ["\u{2022}", "\u{25e6}", "\u{25aa}"];

/// Starts the line of a list item, before the tab, marker and second tab.
pub const MARKER_START: &str = "\u{200b}\t";
/// Attribute on the line break that ends a table cell with another to its right.
pub const CELL_END: &str = "PeekabyteCellEnd";
/// Attribute on a diagram or a formula, holding the text it was made from.
pub const SOURCE: &str = "PeekabyteSource";
/// Links to a file that the document names in code start with this, followed by
/// the lines, as in `4-9`, a colon and the path.
pub const FILE_LINK: &str = "peekabyte-file:";
/// Clicks on a diagram lead to this, followed by its text.
pub const DIAGRAM_LINK: &str = "peekabyte-diagram:";
/// Links that open and close a section start with this.
pub const DETAILS_LINK: &str = "peekabyte-details:";

pub struct RenderOptions<'a> {
    pub zoom: f64,
    /// Source offsets of the `<details>` sections that are open.
    pub open_details: &'a HashSet<usize>,
    /// Folder of the document, which images are relative to.
    pub base_dir: &'a Path,
    pub images: &'a Images,
    pub drawings: &'a Drawings,
}

pub struct Rendered {
    pub text: Retained<NSMutableAttributedString>,
    pub blocks: Vec<BlockPlace>,
    /// Where headings and footnotes are, by link name.
    pub anchors: Vec<(String, usize)>,
    pub tables: Vec<TableFit>,
    /// Files that the document names, and where.
    pub named: Vec<(NSRange, Named)>,
    /// Start and length of each part of the document, in the order of
    /// [`peekabyte_core::changes::parts`].
    pub parts: Vec<(u32, u32)>,
}

/// A file that a document names in code, or links to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Named {
    Code(Reference),
    Link(PathBuf),
}

/// Ties a top-level block in the text view to its markdown source.
pub struct BlockPlace {
    pub text: NSRange,
    pub src: Range<usize>,
}

pub fn render(doc: &Document, options: &RenderOptions) -> Rendered {
    let mut r = Renderer::new(options);
    let mut places = Vec::with_capacity(doc.blocks.len());
    let body = doc.footnotes.unwrap_or(doc.blocks.len());
    r.blocks(&doc.blocks[..body], &Place::default(), Some(&mut places));
    r.in_footnotes = true;
    r.blocks(&doc.blocks[body..], &Place::default(), Some(&mut places));
    Rendered { text: r.out, blocks: places, anchors: r.anchors, tables: r.tables, named: r.named, parts: r.parts }
}

pub fn color(c: Rgba) -> Retained<NSColor> {
    let part = |v: u8| f64::from(v) / 255.0;
    NSColor::colorWithSRGBRed_green_blue_alpha(part(c.0), part(c.1), part(c.2), part(c.3))
}

/// Where a block sits: inside which boxes, and how far in from the left.
#[derive(Clone, Default)]
struct Place {
    boxes: Vec<Retained<NSTextBlock>>,
    indent: f64,
    /// Width taken by the sides of the boxes around it.
    outside: f64,
    /// Space below, already merged with the space above the next block.
    gap: f64,
    /// Space below paragraphs here, when it differs from the usual.
    text_gap: Option<f64>,
    /// Bullet or number to put before the first line.
    marker: Option<String>,
    /// How many lists it is in.
    depth: usize,
}

/// Look of the text in one paragraph.
#[derive(Clone, Copy)]
struct Look {
    size: f64,
    line_height: f64,
    weight: Weight,
    align: Align,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Weight {
    Regular,
    Semibold,
    Bold,
}

const BODY: Look = Look { size: BODY_SIZE, line_height: LINE_HEIGHT, weight: Weight::Regular, align: Align::Left };

struct Renderer<'a> {
    out: Retained<NSMutableAttributedString>,
    /// Length of `out` in UTF-16 units.
    len: usize,
    zoom: f64,
    fonts: HashMap<(u64, Weight, bool, bool), Retained<NSFont>>,
    colors: HashMap<(u8, u8, u8, u8), Retained<NSColor>>,
    anchors: Vec<(String, usize)>,
    tables: Vec<TableFit>,
    named: Vec<(NSRange, Named)>,
    parts: Vec<(u32, u32)>,
    /// The next list is the footnotes, whose items links can point to.
    in_footnotes: bool,
    /// Whether the paragraph being written holds an image.
    has_image: bool,
    options: &'a RenderOptions<'a>,
}

impl<'a> Renderer<'a> {
    fn new(options: &'a RenderOptions<'a>) -> Self {
        Self {
            out: NSMutableAttributedString::new(),
            len: 0,
            zoom: options.zoom,
            fonts: HashMap::new(),
            colors: HashMap::new(),
            anchors: Vec::new(),
            tables: Vec::new(),
            named: Vec::new(),
            parts: Vec::new(),
            in_footnotes: false,
            has_image: false,
            options,
        }
    }

    fn blocks(&mut self, blocks: &[Block], place: &Place, mut places: Option<&mut Vec<BlockPlace>>) {
        for (i, block) in blocks.iter().enumerate() {
            let start = self.len;
            let next = blocks.get(i + 1);
            let gap = next.map_or(place.gap, |n| place.gap_below(&block.kind).max(gap_above(&n.kind)));
            let marker = if i == 0 { place.marker.clone() } else { None };
            self.block(block, &Place { gap, marker, ..place.clone() });
            // The other kinds hold blocks or rows of their own, or nothing.
            if matches!(block.kind, BlockKind::Heading { .. } | BlockKind::Paragraph { .. } | BlockKind::Code { .. } | BlockKind::Frontmatter(_)) {
                self.part(start);
            }
            if let Some(places) = places.as_deref_mut() {
                places.push(BlockPlace { text: NSRange::new(start, self.len - start), src: block.src.clone() });
            }
        }
    }

    /// Notes that everything from `start` to the end is one part.
    fn part(&mut self, start: usize) {
        self.parts.push((start as u32, (self.len - start) as u32));
    }

    fn block(&mut self, block: &Block, place: &Place) {
        match &block.kind {
            BlockKind::Heading { level, text, slug } => {
                self.anchors.push((slug.clone(), self.len));
                self.heading(*level, text, place);
            }
            BlockKind::Paragraph { text, align } => self.paragraph(text, Look { align: *align, ..BODY }, place),
            BlockKind::Code { lang, text } => self.code(lang.as_deref(), text, place),
            BlockKind::Quote(inner) => self.quote(inner, place),
            BlockKind::List { start, items } => self.list(*start, items, place),
            BlockKind::Table { align, header, rows } => self.table(align, header, rows, place),
            BlockKind::Rule => self.rule(place),
            BlockKind::Frontmatter(rows) => self.frontmatter(rows, place),
            BlockKind::Details { summary, body } => self.details(block.src.start, summary, body, place),
        }
    }

    fn heading(&mut self, level: u8, text: &[Span], place: &Place) {
        let em = heading_size(level);
        let look = Look { size: em, line_height: em * 1.25, weight: Weight::Semibold, align: Align::Left };
        if level > 2 {
            return self.paragraph(text, look, place);
        }
        let look_of_box = BoxLook { line_below: Some(theme().heading_rule), ..BoxLook::default() };
        let rule = self.new_box(place, look_of_box);
        self.width(&rule, heading_padding(level), NSTextBlockLayer::Padding, NSRectEdge::MaxY);
        self.paragraph(text, look, &inside(place, rule));
    }

    fn paragraph(&mut self, text: &[Span], look: Look, place: &Place) {
        let start = self.len;
        self.marker(place, look);
        self.spans(text, look);
        self.push("\n");
        self.paragraph_style(start, look, place);
    }

    fn marker(&mut self, place: &Place, look: Look) {
        if let Some(marker) = &place.marker {
            let style = Span { text: format!("{MARKER_START}{marker}\t"), ..Span::default() };
            self.spans(&[style], look);
        }
    }

    fn spans(&mut self, spans: &[Span], look: Look) {
        for span in spans {
            let start = self.len;
            if self.formula(span, look) {
                continue;
            }
            let text = match &span.image {
                Some(image) if self.image(image) => {
                    if let Some(link) = &span.link {
                        self.set(start, unsafe { NSLinkAttributeName }, &NSString::from_str(link));
                    }
                    continue;
                }
                Some(image) if image.alt.is_empty() => &image.src,
                Some(image) => &image.alt,
                None => &span.text,
            };
            // A line separator breaks the line without starting a new paragraph.
            self.push(&text.replace('\n', "\u{2028}"));
            self.style(start, span, look);
            if let Some(named) = self.name_in(span) {
                self.named.push((NSRange::new(start, self.len - start), named));
            }
        }
    }

    /// The file that a piece of text names.
    fn name_in(&self, span: &Span) -> Option<Named> {
        match &span.link {
            None if span.style.code && !span.style.math => parse_reference(&span.text).map(Named::Code),
            Some(link) if span.image.is_none() && !link.starts_with(DETAILS_LINK) => match resolve_link(link, self.options.base_dir) {
                // One that starts with a slash is often meant for a website.
                Target::File { path, .. } if !link.starts_with('/') => Some(Named::Link(path)),
                _ => None,
            },
            _ => None,
        }
    }

    /// Adds a formula in a line of text. Returns false if there is none to show.
    fn formula(&mut self, span: &Span, look: Look) -> bool {
        let Some(formula) = span.formula() else { return false };
        let sign = if formula.is_display { "$$" } else { "$" };
        let text = format!("{sign}{}{sign}", formula.tex);
        let Some(drawing) = self.options.drawings.get(&Source::Formula(formula)) else { return false };
        let scale = look.size / BODY_SIZE * self.zoom;
        let font = self.font(look.size, look.weight, false, false);
        // On the same line as the letters around it.
        let lift = self.lift(&font, look);
        let height = f64::from(drawing.height) * scale;
        let start = self.len;
        self.push("\u{fffc}");
        self.set(start, unsafe { NSFontAttributeName }, &font);
        self.set(start, unsafe { NSAttachmentAttributeName }, &self.options.drawings.attachment(drawing, scale, lift));
        self.set(start, &NSString::from_str(SOURCE), &NSString::from_str(&text));
        // Lines only grow for those that do not fit.
        self.has_image |= height > look.line_height * self.zoom;
        true
    }

    /// How far letters are raised to be in the middle of their line.
    fn lift(&self, font: &NSFont, look: Look) -> f64 {
        let natural = font.ascender() - font.descender() + font.leading();
        ((look.line_height * self.zoom - natural) / 2.0).max(0.0)
    }

    /// Adds an image. Returns false if there is none to show.
    fn image(&mut self, image: &ImageRef) -> bool {
        let source = resolve_image(&image.src, self.options.base_dir);
        let Some(info) = self.options.images.info(&source) else { return false };
        let width = image.width.filter(|w| *w > 0).map_or(info.size.width, f64::from);
        let ratio = width / info.size.width * self.zoom;
        let size = NSSize::new(info.size.width * ratio, info.size.height * ratio);
        let start = self.len;
        self.push("\u{fffc}");
        self.set(start, unsafe { NSAttachmentAttributeName }, &attachment(self.options.images, source, &image.alt, size));
        self.has_image = true;
        true
    }

    fn style(&mut self, start: usize, span: &Span, look: Look) {
        let Style { bold, italic, strike, code, kbd, sub, sup, math: _ } = span.style;
        let weight = if bold { Weight::Bold } else { look.weight };
        let small = sub || sup;
        let size = if small { look.size * 0.75 } else { look.size };
        let font = self.font(size, weight, italic, code);
        let mut lift = self.lift(&font, look);
        if small {
            lift += look.size * self.zoom * if sup { 0.2 } else { -0.2 };
        }
        self.set(start, unsafe { NSFontAttributeName }, &font);
        // Extra line height goes above the text, so lift it to the middle.
        self.set(start, unsafe { NSBaselineOffsetAttributeName }, &NSNumber::new_f64(lift));
        let boxed = code || kbd;
        let is_section = span.link.as_ref().is_some_and(|l| l.starts_with(DETAILS_LINK));
        let text_color = match (&span.link, boxed) {
            (Some(_), _) if !is_section => theme().link,
            (_, true) => theme().inline_code_text,
            (_, false) => theme().text,
        };
        let text_color = self.color(text_color);
        self.set(start, unsafe { NSForegroundColorAttributeName }, &text_color);
        if let Some(link) = &span.link {
            self.set(start, unsafe { NSLinkAttributeName }, &NSString::from_str(link));
        }
        if boxed {
            let background = self.color(theme().inline_code_bg);
            self.set(start, unsafe { NSBackgroundColorAttributeName }, &background);
        }
        if strike {
            self.set(start, unsafe { NSStrikethroughStyleAttributeName }, &NSNumber::new_i32(1));
        }
    }

    /// Adds a diagram or a large formula in place of its text.
    fn drawing(&mut self, drawing: Rc<Drawing>, source: &Source, place: &Place) {
        let start = self.len;
        let look = Look { align: Align::Center, ..BODY };
        self.push("\u{fffc}");
        self.set(start, unsafe { NSAttachmentAttributeName }, &self.options.drawings.attachment(drawing, self.zoom, 0.0));
        let text = match source {
            Source::Diagram(text) => {
                self.set(start, unsafe { NSLinkAttributeName }, &NSString::from_str(&format!("{DIAGRAM_LINK}{text}")));
                self.set(start, unsafe { NSToolTipAttributeName }, ns_string!("Click to see it large"));
                format!("```mermaid\n{text}\n```")
            }
            Source::Formula(formula) => format!("$$\n{}\n$$", formula.tex),
        };
        self.set(start, &NSString::from_str(SOURCE), &NSString::from_str(&text));
        self.push("\n");
        let font = self.font(BODY_SIZE, Weight::Regular, false, false);
        self.set(start, unsafe { NSFontAttributeName }, &font);
        self.has_image = true;
        self.paragraph_style(start, look, place);
    }

    fn code(&mut self, lang: Option<&str>, text: &str, place: &Place) {
        let source = if is_diagram(lang) {
            Some(Source::Diagram(text.to_owned()))
        } else {
            is_math(lang).then(|| Source::Formula(Formula { tex: text.to_owned(), is_display: true }))
        };
        if let Some(source) = source
            && let Some(drawing) = self.options.drawings.get(&source)
        {
            let place = &self.lone_marker(place);
            return self.drawing(drawing, &source, place);
        }
        let place = &self.lone_marker(place);
        let look_of_box = BoxLook {
            fill: Some(theme().code_bg),
            outline: Some(theme().code_border),
            radius: 3.0,
            ..BoxLook::default()
        };
        let frame = self.new_box(place, look_of_box);
        for edge in EDGES {
            self.width(&frame, CODE_PADDING, NSTextBlockLayer::Padding, edge);
        }
        // One box shared by every line; a box per line would be drawn per line.
        let (look, place) = (Look { line_height: CODE_LINE_HEIGHT, ..BODY }, &inside(place, frame));
        let start = self.len;
        self.push(text);
        self.push("\n");
        let font = self.font(look.size, Weight::Regular, false, true);
        self.set(start, unsafe { NSFontAttributeName }, &font);
        let text_color = self.color(theme().text);
        self.set(start, unsafe { NSForegroundColorAttributeName }, &text_color);
        if let Some(lang) = lang {
            self.color_code(start, lang, text);
        }
        self.paragraph_style(start, look, place);
    }

    fn color_code(&mut self, start: usize, lang: &str, text: &str) {
        // Tokens count bytes and macOS counts UTF-16 units, so walk both together.
        let (mut byte, mut unit) = (0, start);
        for token in highlight(lang, text) {
            unit += text[byte..token.range.start].encode_utf16().count();
            let length = text[token.range.clone()].encode_utf16().count();
            let c = self.color(token_color(token.kind));
            let range = NSRange::new(unit, length);
            unsafe { self.out.addAttribute_value_range(NSForegroundColorAttributeName, &c, range) };
            unit += length;
            byte = token.range.end;
        }
    }

    fn details(&mut self, id: usize, summary: &[Span], body: &[Block], place: &Place) {
        let is_open = self.options.open_details.contains(&id);
        let link = format!("{DETAILS_LINK}{id}");
        let arrow = if is_open { "\u{25be} " } else { "\u{25b8} " };
        let mut line = vec![Span { text: arrow.to_owned(), ..Span::default() }];
        line.extend_from_slice(summary);
        if summary.is_empty() {
            line.push(Span { text: "Details".to_owned(), ..Span::default() });
        }
        for span in line.iter_mut().filter(|s| s.link.is_none()) {
            span.link = Some(link.clone());
        }
        let start = self.len;
        if !is_open || body.is_empty() {
            self.paragraph(&line, BODY, place);
            // This line stands for everything that it hides.
            return (0..=parts_of(body).len()).for_each(|_| self.part(start));
        }
        self.paragraph(&line, BODY, &Place { gap: SMALL_GAP, ..place.clone() });
        self.part(start);
        self.blocks(body, &Place { marker: None, ..place.clone() }, None);
    }

    fn quote(&mut self, inner: &[Block], place: &Place) {
        let place = &self.lone_marker(place);
        let look_of_box = BoxLook {
            fill: Some(theme().quote_bg),
            bar: Some((5.0, theme().quote_bar)),
            radius: 2.0,
            grow_top: overhang(inner, End::Top) * self.zoom,
            ..BoxLook::default()
        };
        let frame = self.new_box(place, look_of_box);
        let (left, right) = (15.0, 16.0);
        self.width(&frame, left, NSTextBlockLayer::Padding, NSRectEdge::MinX);
        self.width(&frame, right, NSTextBlockLayer::Padding, NSRectEdge::MaxX);
        self.width(&frame, overhang(inner, End::Bottom), NSTextBlockLayer::Padding, NSRectEdge::MaxY);
        let outside = place.outside + place.indent + left + right;
        self.blocks(inner, &Place { outside, ..inside(place, frame) }, None);
    }

    fn list(&mut self, start: Option<u64>, items: &[ListItem], place: &Place) {
        let place = &self.lone_marker(place);
        let named = std::mem::take(&mut self.in_footnotes);
        for (i, item) in items.iter().enumerate() {
            if named {
                self.anchors.push((format!("footnote-{}", i + 1), self.len));
            }
            let marker = match (item.task, start) {
                (Some(true), _) => "\u{2611}".to_owned(),
                (Some(false), _) => "\u{2610}".to_owned(),
                (None, Some(n)) => format!("{}.", n + i as u64),
                (None, None) => BULLETS[place.depth.min(BULLETS.len() - 1)].to_owned(),
            };
            let last = i + 1 == items.len();
            let text_gap = if item.loose { SMALL_GAP } else { 0.0 };
            let gap = if last { place.gap } else { text_gap };
            // The space below a nested list or box counts, but only once.
            let inner = Place { text_gap: Some(text_gap), ..Place::default() };
            let gap = item.blocks.last().map_or(gap, |b| gap.max(inner.gap_below(&b.kind)));
            let place = Place {
                boxes: place.boxes.clone(),
                indent: place.indent + LIST_INDENT,
                gap,
                text_gap: Some(text_gap),
                marker: Some(marker),
                outside: place.outside,
                depth: place.depth + 1,
            };
            if item.blocks.is_empty() {
                self.paragraph(&[], BODY, &place);
            }
            self.blocks(&item.blocks, &place, None);
        }
    }

    /// Puts a bullet on its own line when the item starts with something that
    /// has no line of text to share, such as a code block.
    fn lone_marker(&mut self, place: &Place) -> Place {
        if place.marker.is_some() {
            self.paragraph(&[], BODY, &Place { gap: 0.0, ..place.clone() });
        }
        Place { marker: None, ..place.clone() }
    }

    fn table(&mut self, align: &[Align], header: &[Cell], rows: &[Vec<Cell>], place: &Place) {
        let has_header = !header.is_empty();
        let rows: Vec<&[Cell]> = Some(header).filter(|_| has_header).into_iter().chain(rows.iter().map(Vec::as_slice)).collect();
        let columns = rows.iter().map(|r| r.len()).max().unwrap_or(0);
        let mut grid = self.new_grid(rows.len(), columns, (10.0, CELL_PADDING), place);
        for (r, cells) in rows.iter().enumerate() {
            let start = self.len;
            for c in 0..columns {
                let is_header = r == 0 && has_header;
                let weight = if is_header { Weight::Bold } else { Weight::Regular };
                let look = Look { weight, align: align.get(c).copied().unwrap_or_default(), ..BODY };
                let frame = self.cell(&mut grid, r, c, cells.get(c).map_or(&[], Vec::as_slice), look);
                frame.setVerticalAlignment(NSTextBlockVerticalAlignment::MiddleAlignment);
                if is_header {
                    self.border(&frame, NSRectEdge::MaxY, 1.0, theme().table_header_rule);
                } else if r + 1 < rows.len() {
                    self.border(&frame, NSRectEdge::MaxY, 1.0, theme().table_row_rule);
                }
            }
            self.part(start);
        }
        self.tables.push(grid.fit);
    }

    fn frontmatter(&mut self, rows: &[(String, String)], place: &Place) {
        let mut grid = self.new_grid(rows.len(), 2, (13.0, 6.0), place);
        for (r, (key, value)) in rows.iter().enumerate() {
            for (c, text) in [key, value].into_iter().enumerate() {
                let weight = if c == 0 { Weight::Semibold } else { Weight::Regular };
                let span = Span { text: text.clone(), ..Span::default() };
                let frame = self.cell(&mut grid, r, c, &[span], Look { weight, ..BODY });
                for edge in EDGES {
                    // Cells touch, so each line is drawn by only one of them.
                    let shared = (edge == NSRectEdge::MinX && c > 0) || (edge == NSRectEdge::MinY && r > 0);
                    if !shared {
                        self.border(&frame, edge, 1.0, theme().code_border);
                    }
                }
            }
        }
        self.tables.push(grid.fit);
    }

    fn new_grid(&mut self, rows: usize, columns: usize, padding: (f64, f64), place: &Place) -> Grid {
        let place = self.lone_marker(place);
        let table = NSTextTable::new();
        table.setNumberOfColumns(columns);
        // Merged borders make macOS crash when the table sits inside another box.
        // Each line is drawn by one cell only, so there is nothing to merge.
        table.setCollapsesBorders(false);
        let fit = TableFit {
            cells: Vec::with_capacity(rows * columns),
            columns: vec![(0.0, 0.0); columns],
            padding: 2.0 * padding.0 * self.zoom,
            outside: (place.outside + place.indent) * self.zoom,
            #[cfg(feature = "drive")]
            starts: Vec::new(),
        };
        Grid { table, rows, padding, place, fit }
    }

    fn cell(&mut self, grid: &mut Grid, row: usize, column: usize, text: &[Span], look: Look) -> Retained<NSTextTableBlock> {
        let frame = NSTextTableBlock::initWithTable_startingRow_rowSpan_startingColumn_columnSpan(
            NSTextTableBlock::alloc(),
            &grid.table,
            row as isize,
            1,
            column as isize,
            1,
        );
        for edge in EDGES {
            let across = matches!(edge, NSRectEdge::MinX | NSRectEdge::MaxX);
            self.width(&frame, if across { grid.padding.0 } else { grid.padding.1 }, NSTextBlockLayer::Padding, edge);
        }
        // macOS ignores margins on the table itself, so its outer cells carry them.
        if column == 0 {
            self.width(&frame, grid.place.indent, NSTextBlockLayer::Margin, NSRectEdge::MinX);
        }
        if row + 1 == grid.rows {
            self.width(&frame, grid.place.gap, NSTextBlockLayer::Margin, NSRectEdge::MaxY);
        }

        let start = self.len;
        self.spans(text, look);
        let (longest_word, longest_line) = grid.fit.columns[column];
        let line = self.text_width(start, self.len);
        // Measuring takes time, and no word is longer than its line.
        let word = if line > longest_word { self.longest_word(start, line) } else { 0.0 };
        grid.fit.columns[column] = (longest_word.max(word), longest_line.max(line));
        self.push("\n");
        let mut boxes = grid.place.boxes.clone();
        boxes.push(frame.clone().into_super());
        self.paragraph_style(start, look, &Place { boxes, ..Place::default() });
        if column + 1 < grid.fit.columns.len() {
            self.set(self.len - 1, &NSString::from_str(CELL_END), &NSNumber::new_bool(true));
        }
        grid.fit.cells.push(frame.clone());
        #[cfg(feature = "drive")]
        grid.fit.starts.push(start);
        frame
    }

    /// Width of the text between two places, on as many lines as it has.
    fn text_width(&self, start: usize, end: usize) -> f64 {
        if start == end {
            return 0.0;
        }
        self.out.attributedSubstringFromRange(NSRange::new(start, end - start)).size().width.ceil()
    }

    /// Width of the longest word from `start` to the end, where the whole line is `line` wide.
    fn longest_word(&self, start: usize, line: f64) -> f64 {
        let text = self.out.string().substringFromIndex(start).to_string();
        let (mut at, mut longest) = (start, start..start);
        for word in text.split_inclusive(char::is_whitespace) {
            let end = at + word.trim_end().encode_utf16().count();
            if end - at > longest.len() {
                longest = at..end;
            }
            at += word.encode_utf16().count();
        }
        if longest == (start..self.len) { line } else { self.text_width(longest.start, longest.end) }
    }

    fn rule(&mut self, place: &Place) {
        let place = &self.lone_marker(place);
        let look_of_box = BoxLook { line_below: Some(theme().heading_rule), ..BoxLook::default() };
        let line = self.new_box(place, look_of_box);
        self.paragraph(&[], Look { size: 1.0, line_height: 1.0, ..BODY }, &inside(place, line));
    }

    /// A full-width box at `place`, carrying the gap below it.
    fn new_box(&self, place: &Place, look: BoxLook) -> Retained<NSTextBlock> {
        let b = TextBox::create(look);
        self.width(&b, place.gap, NSTextBlockLayer::Margin, NSRectEdge::MaxY);
        self.width(&b, place.indent, NSTextBlockLayer::Margin, NSRectEdge::MinX);
        b
    }

    fn border(&mut self, b: &NSTextBlock, edge: NSRectEdge, width: f64, c: Rgba) {
        b.setWidth_type_forLayer_edge(width, NSTextBlockValueType::AbsoluteValueType, NSTextBlockLayer::Border, edge);
        let c = self.color(c);
        b.setBorderColor_forEdge(Some(&c), edge);
    }

    fn width(&self, b: &NSTextBlock, width: f64, layer: NSTextBlockLayer, edge: NSRectEdge) {
        b.setWidth_type_forLayer_edge(width * self.zoom, NSTextBlockValueType::AbsoluteValueType, layer, edge);
    }

    fn paragraph_style(&mut self, start: usize, look: Look, place: &Place) {
        let style = NSMutableParagraphStyle::new();
        let height = look.line_height * self.zoom;
        style.setMinimumLineHeight(height);
        // Lines grow to hold an image, and only then.
        style.setMaximumLineHeight(if std::mem::take(&mut self.has_image) { 0.0 } else { height });
        style.setParagraphSpacing(place.gap * self.zoom);
        style.setAlignment(match look.align {
            Align::Left => NSTextAlignment::Left,
            Align::Center => NSTextAlignment::Center,
            Align::Right => NSTextAlignment::Right,
        });
        let indent = place.indent * self.zoom;
        style.setHeadIndent(indent);
        style.setFirstLineHeadIndent(indent);
        if place.marker.is_some() {
            // Tab, marker, tab: the first stop right-aligns the marker in the gutter.
            let stop = |align, at| unsafe {
                NSTextTab::initWithTextAlignment_location_options(NSTextTab::alloc(), align, at, &NSDictionary::new())
            };
            style.setFirstLineHeadIndent((place.indent - LIST_INDENT) * self.zoom);
            style.setTabStops(Some(&NSArray::from_retained_slice(&[
                stop(NSTextAlignment::Right, indent - 8.0 * self.zoom),
                stop(NSTextAlignment::Left, indent),
            ])));
        }
        if !place.boxes.is_empty() {
            style.setTextBlocks(&NSArray::from_retained_slice(&place.boxes));
        }
        self.set(start, unsafe { NSParagraphStyleAttributeName }, &style);
    }

    fn push(&mut self, text: &str) {
        self.out.appendAttributedString(&NSAttributedString::from_nsstring(&NSString::from_str(text)));
        self.len += text.encode_utf16().count();
    }

    /// Sets an attribute on everything from `start` to the end.
    fn set(&self, start: usize, name: &NSString, value: &AnyObject) {
        if self.len > start {
            unsafe { self.out.addAttribute_value_range(name, value, NSRange::new(start, self.len - start)) };
        }
    }

    fn font(&mut self, size: f64, weight: Weight, italic: bool, mono: bool) -> Retained<NSFont> {
        let size = size * self.zoom;
        self.fonts.entry((size.to_bits(), weight, italic, mono)).or_insert_with(|| make_font(size, weight, italic, mono)).clone()
    }

    fn color(&mut self, c: Rgba) -> Retained<NSColor> {
        self.colors.entry((c.0, c.1, c.2, c.3)).or_insert_with(|| color(c)).clone()
    }
}

const EDGES: [NSRectEdge; 4] = [NSRectEdge::MinX, NSRectEdge::MaxX, NSRectEdge::MinY, NSRectEdge::MaxY];

/// `place` moved into `frame`, which now carries the indent and the gap.
fn inside(place: &Place, frame: Retained<NSTextBlock>) -> Place {
    let mut boxes = place.boxes.clone();
    boxes.push(frame);
    Place { boxes, depth: place.depth, ..Place::default() }
}

impl Place {
    fn gap_below(&self, kind: &BlockKind) -> f64 {
        match kind {
            BlockKind::Paragraph { .. } => self.text_gap.unwrap_or(PARAGRAPH_GAP),
            BlockKind::Heading { .. } | BlockKind::Quote(_) | BlockKind::Frontmatter(_) => PARAGRAPH_GAP,
            BlockKind::Code { .. } => BODY_SIZE,
            BlockKind::List { .. } | BlockKind::Table { .. } => SMALL_GAP,
            BlockKind::Details { .. } => SMALL_GAP,
            BlockKind::Rule => 0.5 * BODY_SIZE,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum End {
    Top,
    Bottom,
}

/// How far a box inside `blocks` sticks out past the first or last line of text.
///
/// macOS sizes an outer box from the lines inside it and forgets the padding
/// of inner boxes, so boxes that hold other blocks have to add this back.
fn overhang(blocks: &[Block], end: End) -> f64 {
    let block = if end == End::Top { blocks.first() } else { blocks.last() };
    match block.map(|b| &b.kind) {
        Some(BlockKind::Code { .. }) => CODE_PADDING,
        Some(BlockKind::Table { .. }) => CELL_PADDING,
        Some(BlockKind::Heading { level, .. }) if end == End::Bottom => heading_padding(*level),
        Some(BlockKind::Quote(inner)) => overhang(inner, end),
        // A list starts with the line that holds its first bullet.
        Some(BlockKind::List { items, .. }) if end == End::Bottom => {
            items.last().map_or(0.0, |i| overhang(&i.blocks, end))
        }
        _ => 0.0,
    }
}

/// A table while its cells are being added.
struct Grid {
    table: Retained<NSTextTable>,
    rows: usize,
    /// Space inside each cell: at the sides, then above and below.
    padding: (f64, f64),
    place: Place,
    fit: TableFit,
}

/// Sets the column widths of a table, which depend on the width of the page.
pub struct TableFit {
    /// Row by row.
    cells: Vec<Retained<NSTextTableBlock>>,
    /// Longest word and longest line in each column.
    columns: Vec<(f64, f64)>,
    /// Space at both sides of a cell's text.
    padding: f64,
    /// Space on the page taken by the indent and the boxes around the table.
    outside: f64,
    /// Where the text of each cell starts.
    #[cfg(feature = "drive")]
    starts: Vec<usize>,
}

impl TableFit {
    #[cfg(feature = "drive")]
    pub fn first_row(&self) -> impl Iterator<Item = (&Retained<NSTextTableBlock>, usize)> {
        self.cells.iter().zip(self.starts.iter().copied()).take(self.columns.len())
    }

    pub fn fit(&self, page_width: f64) {
        if self.columns.is_empty() {
            return;
        }
        // Side borders are one point each and exist only in some tables.
        let room = page_width - self.outside - (self.padding + 1.0) * self.columns.len() as f64 - 1.0;
        let widths = column_widths(&self.columns, room.max(self.columns.len() as f64));
        for row in self.cells.chunks(widths.len()) {
            for (cell, width) in row.iter().zip(&widths) {
                cell.setContentWidth_type(*width, NSTextBlockValueType::AbsoluteValueType);
            }
        }
    }
}

/// Splits `room` between columns the way browsers do. Each column has the width
/// of its longest word and of its longest line.
fn column_widths(columns: &[(f64, f64)], room: f64) -> Vec<f64> {
    let words: f64 = columns.iter().map(|c| c.0).sum();
    let lines: f64 = columns.iter().map(|c| c.1).sum();
    if lines <= room {
        return columns.iter().map(|c| c.1).collect();
    }
    if words <= room {
        let share = (room - words) / (lines - words);
        return columns.iter().map(|(word, line)| word + (line - word) * share).collect();
    }
    // Even the words do not fit, so cut the widest columns down to one width.
    let mut sorted: Vec<f64> = columns.iter().map(|c| c.0).collect();
    sorted.sort_by(f64::total_cmp);
    let (mut left, mut cap) = (room, 0.0);
    for (i, word) in sorted.iter().enumerate() {
        cap = left / (sorted.len() - i) as f64;
        if *word > cap {
            break;
        }
        left -= word;
    }
    columns.iter().map(|c| c.0.min(cap)).collect()
}

pub fn token_color(kind: TokenKind) -> Rgba {
    let c = &theme().code;
    match kind {
        TokenKind::Comment => c.comment,
        TokenKind::String => c.string,
        TokenKind::Number => c.number,
        TokenKind::Keyword => c.keyword,
        TokenKind::Control => c.control,
        TokenKind::Function => c.function,
        TokenKind::Type => c.type_,
        TokenKind::Variable => c.variable,
    }
}

fn heading_size(level: u8) -> f64 {
    HEADING_SIZES[usize::from(level.clamp(1, 6)) - 1] * BODY_SIZE
}

/// Space between the text of a large heading and the line under it.
fn heading_padding(level: u8) -> f64 {
    if level > 2 { 0.0 } else { 0.3 * heading_size(level) }
}

fn gap_above(kind: &BlockKind) -> f64 {
    match kind {
        BlockKind::Heading { .. } => 24.0,
        BlockKind::Rule => 0.5 * BODY_SIZE,
        _ => 0.0,
    }
}

fn make_font(size: f64, weight: Weight, italic: bool, mono: bool) -> Retained<NSFont> {
    let font = if mono {
        let name = if weight == Weight::Regular { "Menlo-Regular" } else { "Menlo-Bold" };
        NSFont::fontWithName_size(&NSString::from_str(name), size)
            .unwrap_or_else(|| NSFont::monospacedSystemFontOfSize_weight(size, ns_weight(weight)))
    } else {
        NSFont::systemFontOfSize_weight(size, ns_weight(weight))
    };
    if !italic {
        return font;
    }
    let descriptor = font.fontDescriptor();
    let traits = descriptor.symbolicTraits() | NSFontDescriptorSymbolicTraits::TraitItalic;
    NSFont::fontWithDescriptor_size(&descriptor.fontDescriptorWithSymbolicTraits(traits), size)
        .unwrap_or_else(|| font.retain())
}

fn ns_weight(weight: Weight) -> NSFontWeight {
    unsafe {
        match weight {
            Weight::Regular => NSFontWeightRegular,
            Weight::Semibold => NSFontWeightSemibold,
            Weight::Bold => NSFontWeightBold,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peekabyte_core::markdown::parse;

    #[test]
    fn overhang_follows_the_first_and_last_nested_box() {
        let ends = |src: &str| {
            let blocks = parse(src).blocks;
            (overhang(&blocks, End::Top), overhang(&blocks, End::Bottom))
        };
        assert_eq!(ends("text"), (0.0, 0.0));
        assert_eq!(ends("```\na\n```\n\ntext"), (CODE_PADDING, 0.0));
        assert_eq!(ends("text\n\n> > ```\n> > a\n> > ```"), (0.0, CODE_PADDING));
        assert_eq!(ends("- a\n\n  ```\n  b\n  ```"), (0.0, CODE_PADDING));
        assert_eq!(ends("|a|\n|-|\n|b|"), (CELL_PADDING, CELL_PADDING));
    }

    #[test]
    fn columns_fit_their_content_when_there_is_room() {
        assert_eq!(column_widths(&[(20.0, 50.0), (20.0, 100.0)], 400.0), [50.0, 100.0]);
        assert!(column_widths(&[], 200.0).is_empty());
    }

    #[test]
    fn long_columns_give_way_first() {
        assert_eq!(column_widths(&[(50.0, 50.0), (100.0, 500.0), (100.0, 300.0)], 550.0), [50.0, 300.0, 200.0]);
    }

    #[test]
    fn columns_never_exceed_the_room_there_is() {
        assert_eq!(column_widths(&[(300.0, 300.0), (50.0, 60.0)], 200.0), [150.0, 50.0]);
        assert_eq!(column_widths(&[(300.0, 400.0), (300.0, 300.0)], 200.0), [100.0, 100.0]);
    }
}
