//! Turns markdown text into a [`Document`].

use std::collections::HashMap;
use std::ops::Range;

use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

use crate::doc::{Align, Block, BlockKind, Cell, Document, ImageRef, ListItem, Span, Style};

pub fn parse(src: &str) -> Document {
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH;
    let mut b = Builder::default();
    for (event, range) in Parser::new_ext(src, options).into_offset_iter() {
        b.event(event, range);
    }
    b.finish()
}

/// Something that holds blocks while its closing tag has not been seen yet.
struct Open {
    kind: OpenKind,
    blocks: Vec<Block>,
    start: usize,
}

enum OpenKind {
    Quote,
    List { start: Option<u64>, items: Vec<ListItem> },
    Item { task: Option<bool>, loose: bool },
}

#[derive(Default)]
struct Table {
    align: Vec<Align>,
    header: Vec<Cell>,
    rows: Vec<Vec<Cell>>,
    row: Vec<Cell>,
}

#[derive(Default)]
struct Builder {
    done: Vec<Block>,
    open: Vec<Open>,
    /// Text of the paragraph, heading or table cell being read.
    spans: Vec<Span>,
    spans_src: Option<Range<usize>>,
    bold: u32,
    italic: u32,
    strike: u32,
    links: Vec<String>,
    image: Option<ImageRef>,
    code: Option<(Option<String>, String)>,
    table: Option<Table>,
    slugs: HashMap<String, usize>,
}

impl Builder {
    fn event(&mut self, event: Event, range: Range<usize>) {
        match event {
            Event::Start(tag) => self.start(tag, range),
            Event::End(tag) => self.end(tag, range),
            Event::Text(t) => match (&mut self.code, &mut self.image) {
                (Some((_, code)), _) => code.push_str(&t),
                (_, Some(image)) => image.alt.push_str(&t),
                _ => self.push_text(&t, Style::default(), range),
            },
            Event::Code(t) => match &mut self.image {
                Some(image) => image.alt.push_str(&t),
                None => self.push_text(&t, Style { code: true, ..Style::default() }, range),
            },
            Event::SoftBreak => self.push_text(" ", Style::default(), range),
            Event::HardBreak => self.push_text("\n", Style::default(), range),
            Event::Rule => {
                self.flush();
                self.push_block(BlockKind::Rule, range);
            }
            _ => {}
        }
    }

    fn start(&mut self, tag: Tag, range: Range<usize>) {
        match tag {
            Tag::Emphasis => self.italic += 1,
            Tag::Strong => self.bold += 1,
            Tag::Strikethrough => self.strike += 1,
            Tag::Link { dest_url, .. } => self.links.push(dest_url.into_string()),
            Tag::Image { dest_url, .. } => {
                self.image = Some(ImageRef { src: dest_url.into_string(), alt: String::new(), width: None });
            }
            Tag::TableHead | Tag::TableRow | Tag::TableCell => {}
            block => {
                // Text directly inside a list item ends where a nested block starts.
                self.flush();
                match block {
                    Tag::CodeBlock(kind) => {
                        let lang = match kind {
                            CodeBlockKind::Fenced(info) => {
                                info.split([' ', ',', '{']).next().filter(|l| !l.is_empty()).map(str::to_owned)
                            }
                            CodeBlockKind::Indented => None,
                        };
                        self.code = Some((lang, String::new()));
                    }
                    Tag::Table(align) => {
                        self.table = Some(Table { align: align.iter().map(to_align).collect(), ..Table::default() });
                    }
                    Tag::BlockQuote(_) => self.push_open(OpenKind::Quote, range),
                    Tag::List(start) => self.push_open(OpenKind::List { start, items: Vec::new() }, range),
                    Tag::Item => self.push_open(OpenKind::Item { task: None, loose: false }, range),
                    _ => {}
                }
            }
        }
    }

    fn end(&mut self, tag: TagEnd, range: Range<usize>) {
        match tag {
            TagEnd::Emphasis => self.italic -= 1,
            TagEnd::Strong => self.bold -= 1,
            TagEnd::Strikethrough => self.strike -= 1,
            TagEnd::Link => {
                self.links.pop();
            }
            TagEnd::Image => {
                if let Some(image) = self.image.take() {
                    self.grow_src(range);
                    let link = self.links.last().cloned();
                    self.spans.push(Span { image: Some(image), link, ..Span::default() });
                }
            }
            TagEnd::Heading(level) => {
                let text = self.take_spans();
                let slug = self.slug(&spans_text(&text));
                self.push_block(BlockKind::Heading { level: level as u8, text, slug }, range);
            }
            TagEnd::Paragraph => {
                // Items of a tight list hold bare text, with no paragraph around it.
                if let Some(Open { kind: OpenKind::Item { loose, .. }, .. }) = self.open.last_mut() {
                    *loose = true;
                }
                self.spans_src = Some(range);
                self.flush();
            }
            TagEnd::CodeBlock => {
                if let Some((lang, mut text)) = self.code.take() {
                    if text.ends_with('\n') {
                        text.pop();
                    }
                    self.push_block(BlockKind::Code { lang, text }, range);
                }
            }
            TagEnd::TableCell => {
                let cell = self.take_spans();
                if let Some(t) = &mut self.table {
                    t.row.push(cell);
                }
            }
            TagEnd::TableHead => {
                if let Some(t) = &mut self.table {
                    t.header = std::mem::take(&mut t.row);
                }
            }
            TagEnd::TableRow => {
                if let Some(t) = &mut self.table {
                    let row = std::mem::take(&mut t.row);
                    t.rows.push(row);
                }
            }
            TagEnd::Table => {
                if let Some(Table { align, header, rows, .. }) = self.table.take() {
                    self.push_block(BlockKind::Table { align, header, rows }, range);
                }
            }
            TagEnd::BlockQuote(_) | TagEnd::List(_) | TagEnd::Item => {
                self.flush();
                self.close(range.end);
            }
            _ => {}
        }
    }

    fn push_open(&mut self, kind: OpenKind, range: Range<usize>) {
        self.open.push(Open { kind, blocks: Vec::new(), start: range.start });
    }

    fn close(&mut self, end: usize) {
        let Some(Open { kind, blocks, start }) = self.open.pop() else { return };
        match kind {
            OpenKind::Quote => self.push_block(BlockKind::Quote(blocks), start..end),
            OpenKind::List { start: number, items } => {
                self.push_block(BlockKind::List { start: number, items }, start..end);
            }
            OpenKind::Item { task, loose } => {
                if let Some(Open { kind: OpenKind::List { items, .. }, .. }) = self.open.last_mut() {
                    items.push(ListItem { task, loose, blocks });
                }
            }
        }
    }

    fn push_text(&mut self, text: &str, style: Style, range: Range<usize>) {
        self.grow_src(range);
        let style = Style {
            bold: self.bold > 0,
            italic: self.italic > 0,
            strike: self.strike > 0,
            ..style
        };
        let link = self.links.last();
        if let Some(last) = self.spans.last_mut()
            && last.style == style
            && last.link.as_ref() == link
            && last.image.is_none()
        {
            last.text.push_str(text);
            return;
        }
        self.spans.push(Span { text: text.to_owned(), style, link: link.cloned(), image: None });
    }

    fn grow_src(&mut self, range: Range<usize>) {
        match &mut self.spans_src {
            Some(src) => src.end = src.end.max(range.end),
            None => self.spans_src = Some(range),
        }
    }

    fn take_spans(&mut self) -> Vec<Span> {
        self.spans_src = None;
        std::mem::take(&mut self.spans)
    }

    /// Ends the current run of text as a paragraph, if there is one.
    fn flush(&mut self) {
        let src = self.spans_src.clone().unwrap_or(0..0);
        let text = self.take_spans();
        if !text.is_empty() {
            self.push_block(BlockKind::Paragraph { text, align: Align::Left }, src);
        }
    }

    fn push_block(&mut self, kind: BlockKind, src: Range<usize>) {
        let blocks = self.open.last_mut().map_or(&mut self.done, |o| &mut o.blocks);
        blocks.push(Block { kind, src });
    }

    /// The anchor name GitHub and VS Code give a heading.
    fn slug(&mut self, text: &str) -> String {
        let base: String = text
            .trim()
            .to_lowercase()
            .chars()
            .filter_map(|c| match c {
                ' ' => Some('-'),
                c if c.is_alphanumeric() || c == '-' || c == '_' => Some(c),
                _ => None,
            })
            .collect();
        let seen = self.slugs.entry(base.clone()).or_insert(0);
        let slug = if *seen == 0 { base } else { format!("{base}-{seen}") };
        *seen += 1;
        slug
    }

    fn finish(mut self) -> Document {
        self.flush();
        Document { blocks: self.done }
    }
}

fn to_align(a: &Alignment) -> Align {
    match a {
        Alignment::None | Alignment::Left => Align::Left,
        Alignment::Center => Align::Center,
        Alignment::Right => Align::Right,
    }
}

fn spans_text(spans: &[Span]) -> String {
    spans.iter().map(|s| s.text.as_str()).collect()
}

impl Document {
    /// The words of the document without styling, one line per block.
    pub fn plain_text(&self) -> String {
        blocks_text(&self.blocks)
    }
}

fn blocks_text(blocks: &[Block]) -> String {
    join(blocks.iter().map(|b| match &b.kind {
        BlockKind::Heading { text, .. } | BlockKind::Paragraph { text, .. } => spans_text(text),
        BlockKind::Code { text, .. } => text.clone(),
        BlockKind::Quote(inner) => blocks_text(inner),
        BlockKind::List { items, .. } => join(items.iter().map(|i| blocks_text(&i.blocks))),
        BlockKind::Table { header, rows, .. } => {
            let line = |cells: &Vec<Cell>| cells.iter().map(|c| spans_text(c)).collect::<Vec<_>>().join("\t");
            join(std::iter::once(header).chain(rows).map(line))
        }
        BlockKind::Frontmatter(rows) => join(rows.iter().map(|(k, v)| format!("{k}\t{v}"))),
        BlockKind::Details { summary, body } => join([spans_text(summary), blocks_text(body)].into_iter()),
        BlockKind::Rule => String::new(),
    }))
}

fn join(parts: impl Iterator<Item = String>) -> String {
    parts.filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_have_level_and_slug() {
        let d = parse("# Getting Started!\n\n## Getting Started!");
        assert!(matches!(&d.blocks[0].kind, BlockKind::Heading { level: 1, slug, .. } if slug == "getting-started"));
        assert!(matches!(&d.blocks[1].kind, BlockKind::Heading { level: 2, slug, .. } if slug == "getting-started-1"));
    }

    #[test]
    fn table_keeps_cells_and_alignment() {
        let d = parse("| a | b |\n|---|--:|\n| 1 | **2** |");
        let BlockKind::Table { align, header, rows } = &d.blocks[0].kind else { panic!("{d:?}") };
        assert_eq!(align, &[Align::Left, Align::Right]);
        assert_eq!(header.len(), 2);
        assert!(rows[0][1][0].style.bold);
    }

    #[test]
    fn code_block_keeps_language_and_text() {
        let d = parse("```rust\nfn a() {}\n\nfn b() {}\n```");
        assert!(matches!(&d.blocks[0].kind, BlockKind::Code { lang: Some(l), text } if l == "rust" && text == "fn a() {}\n\nfn b() {}"));
    }

    #[test]
    fn blocks_know_their_source_range() {
        let src = "# A\n\ntext";
        assert_eq!(src[parse(src).blocks[1].src.clone()].trim(), "text");
    }

    #[test]
    fn inline_styles_nest() {
        let d = parse("a **b *c*** `d` [e](u)");
        let BlockKind::Paragraph { text, .. } = &d.blocks[0].kind else { panic!("{d:?}") };
        let find = |s: &str| text.iter().find(|x| x.text == s).unwrap_or_else(|| panic!("no {s} in {text:?}"));
        assert!(find("b ").style.bold && !find("b ").style.italic);
        assert!(find("c").style.bold && find("c").style.italic);
        assert!(find("d").style.code);
        assert_eq!(find("e").link.as_deref(), Some("u"));
    }

    #[test]
    fn tight_list_holds_text_and_nested_list() {
        let d = parse("3. one\n   - two\n4. three");
        let BlockKind::List { start: Some(3), items } = &d.blocks[0].kind else { panic!("{d:?}") };
        assert_eq!(items.len(), 2);
        assert!(matches!(&items[0].blocks[0].kind, BlockKind::Paragraph { text, .. } if text[0].text == "one"));
        assert!(matches!(&items[0].blocks[1].kind, BlockKind::List { start: None, .. }));
    }

    #[test]
    fn items_know_whether_their_list_is_spaced_out() {
        let loose = |src: &str| {
            let BlockKind::List { items, .. } = &parse(src).blocks[0].kind else { panic!("not a list") };
            items.iter().map(|i| i.loose).collect::<Vec<_>>()
        };
        assert_eq!(loose("- a\n  - b\n- c"), [false, false]);
        assert_eq!(loose("- a\n\n- c"), [true, true]);
    }

    #[test]
    fn plain_text_joins_blocks_with_newlines() {
        assert_eq!(parse("# A\n\n> q\n\n---\n\nb\nc").plain_text(), "A\nq\nb c");
    }
}
