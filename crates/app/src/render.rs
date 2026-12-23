//! Turns a [`Document`] into one attributed string.
//!
//! Boxes, bars and rules are `NSTextBlock`s and tables are `NSTextTable`s, so
//! macOS lays them out and draws them, and the text stays selectable.

use std::collections::HashMap;
use std::ops::Range;

use mdview_core::doc::{Align, Block, BlockKind, Cell, Document, ListItem, Span, Style};
use mdview_core::theme::{DARK_MODERN, Rgba};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, Message};
use objc2_app_kit::{
    NSBackgroundColorAttributeName, NSBaselineOffsetAttributeName, NSColor, NSFont, NSFontAttributeName,
    NSFontDescriptorSymbolicTraits, NSFontWeight, NSFontWeightBold, NSFontWeightRegular, NSFontWeightSemibold,
    NSForegroundColorAttributeName, NSMutableParagraphStyle, NSParagraphStyleAttributeName,
    NSStrikethroughStyleAttributeName, NSTextAlignment, NSTextBlock, NSTextBlockLayer, NSTextBlockValueType,
    NSTextBlockVerticalAlignment, NSTextTab, NSTextTable, NSTextTableBlock,
};
use objc2_foundation::{
    NSArray, NSAttributedString, NSDictionary, NSMutableAttributedString, NSNumber, NSRange, NSRectEdge, NSString,
};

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

pub struct RenderOptions {
    pub zoom: f64,
}

pub struct Rendered {
    pub text: Retained<NSMutableAttributedString>,
    pub blocks: Vec<BlockPlace>,
}

/// Ties a top-level block in the text view to its markdown source.
pub struct BlockPlace {
    pub text: NSRange,
    pub src: Range<usize>,
}

pub fn render(doc: &Document, options: &RenderOptions) -> Rendered {
    let mut r = Renderer {
        out: NSMutableAttributedString::new(),
        len: 0,
        zoom: options.zoom,
        fonts: HashMap::new(),
        colors: HashMap::new(),
    };
    let mut places = Vec::with_capacity(doc.blocks.len());
    r.blocks(&doc.blocks, &Place::default(), Some(&mut places));
    Rendered { text: r.out, blocks: places }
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
    /// Space below, already merged with the space above the next block.
    gap: f64,
    /// Space below paragraphs here, when it differs from the usual.
    text_gap: Option<f64>,
    /// Bullet or number to put before the first line.
    marker: Option<String>,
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

struct Renderer {
    out: Retained<NSMutableAttributedString>,
    /// Length of `out` in UTF-16 units.
    len: usize,
    zoom: f64,
    fonts: HashMap<(u64, Weight, bool, bool), Retained<NSFont>>,
    colors: HashMap<(u8, u8, u8, u8), Retained<NSColor>>,
}

impl Renderer {
    fn blocks(&mut self, blocks: &[Block], place: &Place, mut places: Option<&mut Vec<BlockPlace>>) {
        for (i, block) in blocks.iter().enumerate() {
            let start = self.len;
            let next = blocks.get(i + 1);
            let gap = next.map_or(place.gap, |n| place.gap_below(&block.kind).max(gap_above(&n.kind)));
            let marker = if i == 0 { place.marker.clone() } else { None };
            self.block(block, &Place { gap, marker, ..place.clone() });
            if let Some(places) = places.as_deref_mut() {
                places.push(BlockPlace { text: NSRange::new(start, self.len - start), src: block.src.clone() });
            }
        }
    }

    fn block(&mut self, block: &Block, place: &Place) {
        match &block.kind {
            BlockKind::Heading { level, text, .. } => self.heading(*level, text, place),
            BlockKind::Paragraph { text, align } => self.paragraph(text, Look { align: *align, ..BODY }, place),
            BlockKind::Code { text, .. } => self.code(text, place),
            BlockKind::Quote(inner) => self.quote(inner, place),
            BlockKind::List { start, items } => self.list(*start, items, place),
            BlockKind::Table { align, header, rows } => self.table(align, header, rows, place),
            BlockKind::Rule => self.rule(place),
            BlockKind::Frontmatter(_) | BlockKind::Details { .. } => {}
        }
    }

    fn heading(&mut self, level: u8, text: &[Span], place: &Place) {
        let em = heading_size(level);
        let look = Look { size: em, line_height: em * 1.25, weight: Weight::Semibold, align: Align::Left };
        if level > 2 {
            return self.paragraph(text, look, place);
        }
        let look_of_box = BoxLook { line_below: Some(DARK_MODERN.heading_rule), ..BoxLook::default() };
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
            let style = Span { text: format!("\t{marker}\t"), ..Span::default() };
            self.spans(&[style], look);
        }
    }

    fn spans(&mut self, spans: &[Span], look: Look) {
        for span in spans {
            let text = match &span.image {
                Some(image) => &image.alt,
                None => &span.text,
            };
            let start = self.len;
            // A line separator breaks the line without starting a new paragraph.
            self.push(&text.replace('\n', "\u{2028}"));
            self.style(start, span, look);
        }
    }

    fn style(&mut self, start: usize, span: &Span, look: Look) {
        let Style { bold, italic, strike, code, .. } = span.style;
        let weight = if bold { Weight::Bold } else { look.weight };
        let font = self.font(look.size, weight, italic, code);
        let natural = font.ascender() - font.descender() + font.leading();
        let lift = ((look.line_height * self.zoom - natural) / 2.0).max(0.0);
        self.set(start, unsafe { NSFontAttributeName }, &font);
        // Extra line height goes above the text, so lift it to the middle.
        self.set(start, unsafe { NSBaselineOffsetAttributeName }, &NSNumber::new_f64(lift));
        let text_color = match (&span.link, code) {
            (Some(_), _) => DARK_MODERN.link,
            (None, true) => DARK_MODERN.inline_code_text,
            (None, false) => DARK_MODERN.text,
        };
        let text_color = self.color(text_color);
        self.set(start, unsafe { NSForegroundColorAttributeName }, &text_color);
        if code {
            let background = self.color(DARK_MODERN.inline_code_bg);
            self.set(start, unsafe { NSBackgroundColorAttributeName }, &background);
        }
        if strike {
            self.set(start, unsafe { NSStrikethroughStyleAttributeName }, &NSNumber::new_i32(1));
        }
    }

    fn code(&mut self, text: &str, place: &Place) {
        let place = &self.lone_marker(place);
        let look_of_box = BoxLook {
            fill: Some(DARK_MODERN.code_bg),
            outline: Some(DARK_MODERN.code_border),
            radius: 3.0,
            ..BoxLook::default()
        };
        let frame = self.new_box(place, look_of_box);
        for edge in EDGES {
            self.width(&frame, CODE_PADDING, NSTextBlockLayer::Padding, edge);
        }
        let look = Look { line_height: CODE_LINE_HEIGHT, ..BODY };
        let start = self.len;
        self.push(text);
        self.push("\n");
        let font = self.font(look.size, Weight::Regular, false, true);
        self.set(start, unsafe { NSFontAttributeName }, &font);
        let text_color = self.color(DARK_MODERN.text);
        self.set(start, unsafe { NSForegroundColorAttributeName }, &text_color);
        // One box shared by every line; a box per line would be drawn per line.
        self.paragraph_style(start, look, &inside(place, frame));
    }

    fn quote(&mut self, inner: &[Block], place: &Place) {
        let place = &self.lone_marker(place);
        let look_of_box = BoxLook {
            fill: Some(DARK_MODERN.quote_bg),
            bar: Some((5.0, DARK_MODERN.quote_bar)),
            radius: 2.0,
            grow_top: overhang(inner, End::Top) * self.zoom,
            ..BoxLook::default()
        };
        let frame = self.new_box(place, look_of_box);
        self.width(&frame, 15.0, NSTextBlockLayer::Padding, NSRectEdge::MinX);
        self.width(&frame, 16.0, NSTextBlockLayer::Padding, NSRectEdge::MaxX);
        self.width(&frame, overhang(inner, End::Bottom), NSTextBlockLayer::Padding, NSRectEdge::MaxY);
        self.blocks(inner, &inside(place, frame), None);
    }

    fn list(&mut self, start: Option<u64>, items: &[ListItem], place: &Place) {
        let place = &self.lone_marker(place);
        for (i, item) in items.iter().enumerate() {
            let marker = match start {
                Some(n) => format!("{}.", n + i as u64),
                None => "\u{2022}".to_owned(),
            };
            let last = i + 1 == items.len();
            let text_gap = if item.loose { SMALL_GAP } else { 0.0 };
            let gap = if last { place.gap } else { text_gap };
            let place = Place {
                boxes: place.boxes.clone(),
                indent: place.indent + LIST_INDENT,
                gap,
                text_gap: Some(text_gap),
                marker: Some(marker),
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
        let place = &self.lone_marker(place);
        let table = NSTextTable::new();
        table.setNumberOfColumns(header.len());
        // Merged borders make macOS crash when the table sits inside another box.
        // Cells only draw the line below them, so there is nothing to merge.
        table.setCollapsesBorders(false);
        self.width(&table, place.gap, NSTextBlockLayer::Margin, NSRectEdge::MaxY);
        self.width(&table, place.indent, NSTextBlockLayer::Margin, NSRectEdge::MinX);
        for (r, cells) in std::iter::once(header).chain(rows.iter().map(Vec::as_slice)).enumerate() {
            for (c, cell) in cells.iter().enumerate() {
                let frame = NSTextTableBlock::initWithTable_startingRow_rowSpan_startingColumn_columnSpan(
                    NSTextTableBlock::alloc(),
                    &table,
                    r as isize,
                    1,
                    c as isize,
                    1,
                );
                for edge in [NSRectEdge::MinX, NSRectEdge::MaxX] {
                    self.width(&frame, 10.0, NSTextBlockLayer::Padding, edge);
                }
                for edge in [NSRectEdge::MinY, NSRectEdge::MaxY] {
                    self.width(&frame, CELL_PADDING, NSTextBlockLayer::Padding, edge);
                }
                frame.setVerticalAlignment(NSTextBlockVerticalAlignment::MiddleAlignment);
                if r == 0 {
                    self.border(&frame, NSRectEdge::MaxY, 1.0, DARK_MODERN.table_header_rule);
                } else if r < rows.len() {
                    self.border(&frame, NSRectEdge::MaxY, 1.0, DARK_MODERN.table_row_rule);
                }
                let weight = if r == 0 { Weight::Bold } else { Weight::Regular };
                let look = Look { weight, align: align.get(c).copied().unwrap_or_default(), ..BODY };
                let mut boxes = place.boxes.clone();
                boxes.push(frame.into_super());
                self.paragraph(cell, look, &Place { boxes, ..Place::default() });
            }
        }
    }

    fn rule(&mut self, place: &Place) {
        let place = &self.lone_marker(place);
        let look_of_box = BoxLook { line_below: Some(DARK_MODERN.heading_rule), ..BoxLook::default() };
        let line = self.new_box(place, look_of_box);
        self.paragraph(&[], Look { size: 1.0, line_height: 1.0, ..BODY }, &inside(place, line));
    }

    /// A full-width box at `place`, carrying the gap below it.
    fn new_box(&self, place: &Place, look: BoxLook) -> Retained<NSTextBlock> {
        let b = TextBox::new(look);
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
        style.setMaximumLineHeight(height);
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
    Place { boxes, ..Place::default() }
}

impl Place {
    fn gap_below(&self, kind: &BlockKind) -> f64 {
        match kind {
            BlockKind::Paragraph { .. } => self.text_gap.unwrap_or(PARAGRAPH_GAP),
            BlockKind::Heading { .. } | BlockKind::Quote(_) | BlockKind::Frontmatter(_) => PARAGRAPH_GAP,
            BlockKind::Code { .. } => BODY_SIZE,
            BlockKind::List { .. } | BlockKind::Table { .. } => SMALL_GAP,
            BlockKind::Details { .. } => 0.0,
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
    use mdview_core::markdown::parse;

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
}
