//! The styled document that markdown is parsed into.

use std::ops::Range;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Document {
    pub blocks: Vec<Block>,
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRef {
    pub src: String,
    pub alt: String,
    pub width: Option<u32>,
}
