//! The styled document that markdown is parsed into.

use std::ops::Range;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Document {
    pub blocks: Vec<Block>,
    /// Which block is the list of footnotes. Links to them are `#footnote-1` and up.
    pub footnotes: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub kind: BlockKind,
    /// Byte range of this block in the markdown source.
    pub src: Range<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BlockKind {
    Heading { level: u8, text: Vec<Span>, slug: String },
    Paragraph { text: Vec<Span>, align: Align },
    Code { lang: Option<String>, text: String },
    Quote(Vec<Block>),
    List { start: Option<u64>, items: Vec<ListItem> },
    Table { align: Vec<Align>, header: Vec<Cell>, rows: Vec<Vec<Cell>> },
    Frontmatter(Vec<(String, String)>),
    Details { summary: Vec<Span>, body: Vec<Block> },
    Rule,
}

pub type Cell = Vec<Span>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ListItem {
    /// `Some` for task list items, holding whether the box is ticked.
    pub task: Option<bool>,
    /// Blank lines in the source space this item's paragraphs apart.
    pub loose: bool,
    pub blocks: Vec<Block>,
}

/// A run of text with one style. A hard line break is a `\n` inside `text`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Span {
    pub text: String,
    pub style: Style,
    pub link: Option<String>,
    pub image: Option<ImageRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub kbd: bool,
    pub sub: bool,
    pub sup: bool,
    /// A formula, with the dollar signs around it. One that is shown large has none
    /// and is `code` as well.
    pub math: bool,
}

/// A formula in TeX.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Formula {
    pub tex: String,
    /// Shown large, and not in a line of text.
    pub is_display: bool,
}

impl Span {
    pub fn formula(&self) -> Option<Formula> {
        let tex = if self.style.code { &self.text } else { self.text.strip_prefix('$')?.strip_suffix('$')? };
        self.style.math.then(|| Formula { tex: tex.to_owned(), is_display: self.style.code })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRef {
    pub src: String,
    pub alt: String,
    pub width: Option<u32>,
}

impl Document {
    /// A document with one line of text.
    pub fn message(text: &str) -> Self {
        let text = vec![Span { text: text.to_owned(), ..Span::default() }];
        Self { blocks: vec![Block { kind: BlockKind::Paragraph { text, align: Align::Left }, src: 0..0 }], footnotes: None }
    }

    /// All formulas, in order.
    pub fn formulas(&self) -> Vec<Formula> {
        fn look(blocks: &[Block], found: &mut Vec<Formula>) {
            let spans = |spans: &[Span], found: &mut Vec<Formula>| found.extend(spans.iter().filter_map(Span::formula));
            for block in blocks {
                match &block.kind {
                    BlockKind::Heading { text, .. } | BlockKind::Paragraph { text, .. } => spans(text, found),
                    BlockKind::Code { lang, text } if is_math(lang.as_deref()) => found.push(Formula { tex: text.clone(), is_display: true }),
                    BlockKind::Quote(inner) => look(inner, found),
                    BlockKind::List { items, .. } => items.iter().for_each(|i| look(&i.blocks, found)),
                    BlockKind::Table { header, rows, .. } => header.iter().chain(rows.iter().flatten()).for_each(|c| spans(c, found)),
                    BlockKind::Details { summary, body } => {
                        spans(summary, found);
                        look(body, found);
                    }
                    BlockKind::Code { .. } | BlockKind::Frontmatter(_) | BlockKind::Rule => {}
                }
            }
        }
        let mut found = Vec::new();
        look(&self.blocks, &mut found);
        found
    }

    /// The texts of all Mermaid diagrams.
    pub fn diagrams(&self) -> Vec<&str> {
        fn look<'a>(blocks: &'a [Block], found: &mut Vec<&'a str>) {
            for block in blocks {
                match &block.kind {
                    BlockKind::Code { lang, text } if is_diagram(lang.as_deref()) => found.push(text),
                    BlockKind::Quote(inner) | BlockKind::Details { body: inner, .. } => look(inner, found),
                    BlockKind::List { items, .. } => items.iter().for_each(|i| look(&i.blocks, found)),
                    _ => {}
                }
            }
        }
        let mut found = Vec::new();
        look(&self.blocks, &mut found);
        found
    }

    /// The words of the document without styling, one line per block.
    pub fn plain_text(&self) -> String {
        blocks_text(&self.blocks)
    }
}

pub fn is_math(lang: Option<&str>) -> bool {
    lang == Some("math")
}

pub fn is_diagram(lang: Option<&str>) -> bool {
    lang.is_some_and(|l| l.eq_ignore_ascii_case("mermaid"))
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

pub(crate) fn spans_text(spans: &[Span]) -> String {
    spans.iter().map(|s| s.text.as_str()).collect()
}
