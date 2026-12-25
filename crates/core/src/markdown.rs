//! Turns markdown text into a [`Document`].

use std::collections::HashMap;
use std::ops::Range;

use pulldown_cmark::{Alignment, BlockQuoteKind, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

use crate::doc::{Align, Block, BlockKind, Cell, Document, ImageRef, ListItem, Span, Style, spans_text};
use crate::frontmatter;
use crate::html::{Token, tokens};

/// Blocks nested deeper than this are shown at this depth instead. Drawing is
/// recursive, so without a limit a hostile file could overflow the stack.
const MAX_DEPTH: usize = 64;

pub fn parse(src: &str) -> Document {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_MATH
        | Options::ENABLE_GFM;
    let mut b = Builder::default();
    let mut body = 0;
    if let Some((rows, len)) = frontmatter::split(src) {
        b.push_block(BlockKind::Frontmatter(rows), 0..len);
        body = len;
    }
    for (event, range) in Parser::new_ext(&src[body..], options).into_offset_iter() {
        let range = range.start + body..range.end + body;
        let event = match event {
            // The second sign belongs to what follows, as in `$5-$10`.
            Event::InlineMath(t) if src[range.end..].starts_with(|c: char| c.is_alphanumeric()) => Event::Text(format!("${t}$").into()),
            event => event,
        };
        b.event(event, range);
    }
    b.finish(src.len())
}

/// Whether the text between two dollar signs is a formula, and not money, a
/// variable of a shell or plain words.
fn is_formula(text: &str) -> bool {
    const FUNCTIONS: [&str; 14] = ["sin", "cos", "tan", "log", "exp", "max", "min", "lim", "det", "mod", "gcd", "sup", "inf", "arg"];
    let bytes = text.as_bytes();
    let is_letter = |i: usize| bytes.get(i).is_some_and(u8::is_ascii_alphanumeric);
    let has_mark = bytes.iter().enumerate().any(|(i, b)| match b {
        b'\\' => bytes.get(i + 1).is_some_and(u8::is_ascii_alphabetic),
        b'^' => true,
        // `x_i` and `x_{i}`, but not `MY_NAME`.
        b'_' => bytes.get(i + 1) == Some(&b'{') || (is_letter(i + 1) && !is_letter(i + 2)),
        _ => false,
    });
    let is_plain = |c: char| c.is_ascii_alphanumeric() || " +-*/=<>()[]{}.,|!:;'%~&".contains(c);
    let mut words = text.split(|c: char| !c.is_ascii_alphabetic());
    has_mark || (text.chars().all(is_plain) && words.all(|w| w.len() < 3 || FUNCTIONS.contains(&w)))
}

/// Something that holds blocks while its closing tag has not been seen yet.
struct Open {
    kind: OpenKind,
    blocks: Vec<Block>,
    start: usize,
    /// The tag that opened this, when it came from HTML.
    html: Option<String>,
}

enum OpenKind {
    Quote,
    List { start: Option<u64>, items: Vec<ListItem> },
    Item { task: Option<bool>, loose: bool },
    Footnote(String),
    Details { summary: Vec<Span> },
    Div { align: Option<Align> },
    Heading(u8),
}

struct Table {
    align: Vec<Align>,
    header: Vec<Cell>,
    rows: Vec<Vec<Cell>>,
    row: Vec<Cell>,
    start: usize,
    /// Set for tables written in HTML, whose cells can hold other blocks.
    html: Option<HtmlTable>,
}

#[derive(Default)]
struct HtmlTable {
    /// Number of open containers around the table.
    depth: usize,
    cell: Option<Vec<Span>>,
    header_row: bool,
}

/// What an inline HTML tag does to the text inside it.
#[derive(PartialEq)]
enum Effect {
    Bold,
    Italic,
    Code,
    Kbd,
    Sub,
    Sup,
    Link(String),
    None,
}

#[derive(Default)]
struct Builder {
    done: Vec<Block>,
    open: Vec<Open>,
    /// Containers not opened because they were nested too deep.
    skipped: usize,
    /// Text of the paragraph, heading or table cell being read.
    spans: Vec<Span>,
    spans_src: Option<Range<usize>>,
    bold: u32,
    italic: u32,
    strike: u32,
    links: Vec<String>,
    image: Option<ImageRef>,
    code: Option<(Option<String>, String)>,
    tables: Vec<Table>,
    slugs: HashMap<String, usize>,
    html_block: Option<String>,
    inline_html: Vec<(String, Effect)>,
    /// Name of the script or style tag being passed over.
    hiding: Option<String>,
    in_summary: bool,
    display_math: bool,
    /// Footnote labels in the order they are first used.
    notes: Vec<String>,
    footnotes: Vec<(String, Vec<Block>)>,
}

impl Builder {
    fn event(&mut self, event: Event, range: Range<usize>) {
        match event {
            Event::Start(tag) => self.start(tag, range),
            Event::End(tag) => self.end(tag, range),
            Event::Html(t) => match &mut self.html_block {
                Some(html) => html.push_str(&t),
                None => self.html(&t, range),
            },
            Event::InlineHtml(t) => self.html(&t, range),
            _ if self.hiding.is_some() => {}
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
            Event::TaskListMarker(done) => {
                if let Some(Open { kind: OpenKind::Item { task, .. }, .. }) = self.open.last_mut() {
                    *task = Some(done);
                }
            }
            // Dollar signs are often money, so not everything between two is math.
            Event::InlineMath(t) => self.push_text(&format!("${t}$"), Style { math: is_formula(&t), ..Style::default() }, range),
            Event::DisplayMath(t) => {
                self.display_math = true;
                self.push_text(t.trim(), Style { math: true, code: true, ..Style::default() }, range);
            }
            Event::FootnoteReference(label) => {
                let n = self.notes.iter().position(|l| **l == *label).unwrap_or_else(|| {
                    self.notes.push(label.into_string());
                    self.notes.len() - 1
                });
                self.links.push(format!("#footnote-{}", n + 1));
                self.push_text(&(n + 1).to_string(), Style { sup: true, ..Style::default() }, range);
                self.links.pop();
            }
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
                self.start_block(block, range);
            }
        }
    }

    fn start_block(&mut self, tag: Tag, range: Range<usize>) {
        match tag {
            Tag::HtmlBlock => self.html_block = Some(String::new()),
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
                let align = align.iter().map(to_align).collect();
                self.tables.push(Table {
                    align,
                    header: Vec::new(),
                    rows: Vec::new(),
                    row: Vec::new(),
                    start: range.start,
                    html: None,
                });
            }
            Tag::BlockQuote(kind) => {
                let src = range.clone();
                self.push_open(OpenKind::Quote, range);
                if let Some(kind) = kind {
                    let style = Style { bold: true, ..Style::default() };
                    let text = vec![Span { text: alert_title(kind).to_owned(), style, ..Span::default() }];
                    self.push_block(BlockKind::Paragraph { text, align: Align::Left }, src);
                }
            }
            Tag::List(start) => self.push_open(OpenKind::List { start, items: Vec::new() }, range),
            Tag::Item => self.push_open(OpenKind::Item { task: None, loose: false }, range),
            Tag::FootnoteDefinition(label) => self.push_open(OpenKind::Footnote(label.into_string()), range),
            _ => {}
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
                    self.push_image(image, range);
                }
            }
            TagEnd::Heading(level) => {
                let text = self.take_spans();
                self.push_heading(level as u8, text, range);
                self.end_inline_html();
            }
            TagEnd::Paragraph => {
                // Items of a tight list hold bare text, with no paragraph around it.
                if let Some(Open { kind: OpenKind::Item { loose, .. }, .. }) = self.open.last_mut() {
                    *loose = true;
                }
                self.spans_src = Some(range);
                self.flush();
                self.end_inline_html();
            }
            TagEnd::HtmlBlock => {
                if let Some(html) = self.html_block.take() {
                    self.html(&html, range);
                    self.flush();
                    self.end_inline_html();
                }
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
                self.end_inline_html();
                if let Some(t) = self.tables.last_mut() {
                    t.row.push(cell);
                }
            }
            TagEnd::TableHead => {
                if let Some(t) = self.tables.last_mut() {
                    t.header = std::mem::take(&mut t.row);
                }
            }
            TagEnd::TableRow => {
                if let Some(t) = self.tables.last_mut() {
                    let row = std::mem::take(&mut t.row);
                    t.rows.push(row);
                }
            }
            TagEnd::Table => {
                if let Some(Table { align, header, rows, .. }) = self.tables.pop() {
                    self.push_block(BlockKind::Table { align, header, rows }, range);
                }
            }
            TagEnd::BlockQuote(_) | TagEnd::List(_) | TagEnd::Item | TagEnd::FootnoteDefinition => {
                self.flush();
                if self.skipped > 0 {
                    self.skipped -= 1;
                    return;
                }
                self.close_html(range.end);
                self.close(range.end);
            }
            _ => {}
        }
    }

    // Containers

    fn push_open(&mut self, kind: OpenKind, range: Range<usize>) {
        if self.open.len() >= MAX_DEPTH {
            self.skipped += 1;
            return;
        }
        self.open.push(Open { kind, blocks: Vec::new(), start: range.start, html: None });
    }

    fn close(&mut self, end: usize) {
        let Some(Open { kind, blocks, start, .. }) = self.open.pop() else { return };
        let src = start..end;
        match kind {
            OpenKind::Quote => self.push_block(BlockKind::Quote(blocks), src),
            OpenKind::List { start: number, mut items } => {
                // Only happens when the items themselves were nested too deep.
                if !blocks.is_empty() {
                    items.push(ListItem { task: None, loose: false, blocks });
                }
                self.push_block(BlockKind::List { start: number, items }, src);
            }
            OpenKind::Item { task, loose } => {
                if let Some(Open { kind: OpenKind::List { items, .. }, .. }) = self.open.last_mut() {
                    items.push(ListItem { task, loose, blocks });
                }
            }
            OpenKind::Footnote(label) => self.footnotes.push((label, blocks)),
            OpenKind::Details { summary } => self.push_block(BlockKind::Details { summary, body: blocks }, src),
            OpenKind::Div { .. } => blocks.into_iter().for_each(|b| self.push_block(b.kind, b.src)),
            OpenKind::Heading(level) => {
                let text = blocks.into_iter().flat_map(|b| into_spans(b.kind)).collect();
                self.push_heading(level, text, src);
            }
        }
    }

    // Text

    fn push_text(&mut self, text: &str, style: Style, range: Range<usize>) {
        self.grow_src(range);
        let has = |effect| self.inline_html.iter().any(|(_, e)| *e == effect);
        let style = Style {
            bold: self.bold > 0 || has(Effect::Bold),
            italic: self.italic > 0 || has(Effect::Italic),
            strike: self.strike > 0,
            code: style.code || has(Effect::Code),
            kbd: has(Effect::Kbd),
            sub: has(Effect::Sub),
            sup: style.sup || has(Effect::Sup),
            math: style.math,
        };
        let link = self.link();
        if let Some(last) = self.spans.last_mut()
            && last.style == style
            && last.link == link
            && last.image.is_none()
            && !style.math
        {
            last.text.push_str(text);
            return;
        }
        self.spans.push(Span { text: text.to_owned(), style, link, image: None });
    }

    fn push_image(&mut self, image: ImageRef, range: Range<usize>) {
        self.grow_src(range);
        let link = self.link();
        self.spans.push(Span { image: Some(image), link, ..Span::default() });
    }

    fn link(&self) -> Option<String> {
        let html = self.inline_html.iter().rev().find_map(|(_, e)| match e {
            Effect::Link(href) => Some(href),
            _ => None,
        });
        html.or(self.links.last()).cloned()
    }

    fn grow_src(&mut self, range: Range<usize>) {
        match &mut self.spans_src {
            Some(src) => src.end = src.end.max(range.end),
            None => self.spans_src = Some(range),
        }
    }

    fn take_spans(&mut self) -> Vec<Span> {
        self.spans_src = None;
        link_urls(std::mem::take(&mut self.spans))
    }

    /// Puts each large formula between the text before and after it.
    fn flush_formulas(&mut self) {
        let src = self.spans_src.clone().unwrap_or(0..0);
        for span in std::mem::take(&mut self.spans) {
            if span.style.math && span.style.code {
                self.flush_piece(&src);
                self.push_block(BlockKind::Code { lang: Some("math".to_owned()), text: span.text }, src.clone());
            } else {
                self.spans.push(span);
            }
        }
        self.flush_piece(&src);
    }

    /// Ends a part of a paragraph, without the space between it and the next.
    fn flush_piece(&mut self, src: &Range<usize>) {
        if let Some(first) = self.spans.first_mut() {
            first.text = first.text.trim_start().to_owned();
        }
        if let Some(last) = self.spans.last_mut() {
            last.text = last.text.trim_end().to_owned();
        }
        self.spans_src = Some(src.clone());
        self.flush();
    }

    /// Ends the current run of text and puts it where it belongs, usually in a
    /// paragraph of its own.
    fn flush(&mut self) {
        if std::mem::take(&mut self.display_math) {
            return self.flush_formulas();
        }
        let src = self.spans_src.clone().unwrap_or(0..0);
        let mut text = self.take_spans();
        // Spaces around HTML tags are only there to lay out the source.
        if text.iter().all(|s| s.image.is_none() && s.text.trim().is_empty()) {
            text.clear();
        }
        if self.in_summary
            && let Some(Open { kind: OpenKind::Details { summary }, .. }) = self.open.last_mut()
        {
            summary.append(&mut text);
        }
        self.in_summary = false;
        if !text.is_empty() {
            let align = self.open.iter().rev().find_map(|o| match o.kind {
                OpenKind::Div { align } => align,
                _ => None,
            });
            self.push_block(BlockKind::Paragraph { text, align: align.unwrap_or_default() }, src);
        }
    }

    fn push_heading(&mut self, level: u8, text: Vec<Span>, src: Range<usize>) {
        let slug = self.slug(&spans_text(&text));
        self.push_block(BlockKind::Heading { level, text, slug }, src);
    }

    fn push_block(&mut self, kind: BlockKind, src: Range<usize>) {
        let depth = self.open.len();
        if let Some(cell) = self.html_table(depth).and_then(|t| t.cell.as_mut()) {
            // Table cells hold only text, so other blocks are flattened into it.
            if !cell.is_empty() {
                cell.push(Span { text: "\n".to_owned(), ..Span::default() });
            }
            cell.extend(into_spans(kind));
            return;
        }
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

    fn finish(mut self, end: usize) -> Document {
        self.flush();
        self.close_html(end);
        let mut items = Vec::new();
        for label in &self.notes {
            if let Some(i) = self.footnotes.iter().position(|(l, _)| l == label) {
                items.push(self.footnotes.remove(i).1);
            }
        }
        items.extend(self.footnotes.drain(..).map(|(_, blocks)| blocks));
        let mut footnotes = None;
        if !items.is_empty() {
            let items = items.into_iter().map(|blocks| ListItem { task: None, loose: false, blocks }).collect();
            self.push_block(BlockKind::Rule, end..end);
            self.push_block(BlockKind::List { start: Some(1), items }, end..end);
            footnotes = Some(self.done.len() - 1);
        }
        Document { blocks: self.done, footnotes }
    }

    // HTML

    fn html(&mut self, html: &str, range: Range<usize>) {
        for token in tokens(html) {
            match token {
                Token::Close(name) if self.hiding.as_ref() == Some(&name) => self.hiding = None,
                _ if self.hiding.is_some() => {}
                Token::Text(text) => self.html_text(&text, range.clone()),
                Token::Open { name, attrs } => self.html_open(name, &attrs, range.clone()),
                Token::Close(name) => self.html_close(&name, range.end),
            }
        }
    }

    /// Any run of spaces and line breaks in HTML is a single space.
    fn html_text(&mut self, text: &str, range: Range<usize>) {
        let mut words = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if words.is_empty() || text.starts_with(char::is_whitespace) {
            let after_space = self.spans.last().is_none_or(|s| s.text.ends_with(char::is_whitespace));
            if !after_space {
                words.insert(0, ' ');
            }
        }
        if words.len() > 1 && text.ends_with(char::is_whitespace) {
            words.push(' ');
        }
        if !words.is_empty() {
            self.push_text(&words, Style::default(), range);
        }
    }

    fn html_open(&mut self, name: String, attrs: &[(String, String)], range: Range<usize>) {
        let attr = |n| Token::attr(attrs, n);
        let align = attr("align").and_then(|a| match a.to_ascii_lowercase().as_str() {
            "left" => Some(Align::Left),
            "center" => Some(Align::Center),
            "right" => Some(Align::Right),
            _ => None,
        });
        let effect = match name.as_str() {
            "script" | "style" => {
                self.hiding = Some(name);
                return;
            }
            "br" => return self.push_text("\n", Style::default(), range),
            "img" => {
                let src = attr("src").unwrap_or_default().to_owned();
                let width = attr("width").and_then(|w| w.trim_end_matches("px").parse().ok());
                let alt = attr("alt").unwrap_or_default().to_owned();
                return self.push_image(ImageRef { src, alt, width }, range);
            }
            "hr" => {
                self.flush();
                return self.push_block(BlockKind::Rule, range);
            }
            "strong" | "b" => Effect::Bold,
            "em" | "i" => Effect::Italic,
            "code" => Effect::Code,
            "kbd" => Effect::Kbd,
            "sub" => Effect::Sub,
            "sup" => Effect::Sup,
            "a" => attr("href").map_or(Effect::None, |href| Effect::Link(href.to_owned())),
            "summary" => {
                self.flush();
                self.in_summary = true;
                return;
            }
            "table" => {
                self.flush();
                let html = Some(HtmlTable { depth: self.open.len(), ..HtmlTable::default() });
                if self.tables.len() < MAX_DEPTH {
                    self.tables.push(Table {
                        align: Vec::new(),
                        header: Vec::new(),
                        rows: Vec::new(),
                        row: Vec::new(),
                        start: range.start,
                        html,
                    });
                }
                return;
            }
            "tr" => return self.end_row(range.end),
            "td" | "th" => {
                self.end_cell(range.end);
                let depth = self.open.len();
                if let Some(t) = self.html_table(depth) {
                    t.cell = Some(Vec::new());
                    t.header_row |= name == "th";
                }
                if let Some(t) = self.tables.last_mut().filter(|t| t.rows.is_empty() && t.header.is_empty()) {
                    t.align.push(align.unwrap_or_default());
                }
                return;
            }
            "p" | "div" | "center" => {
                let align = if name == "center" { Some(Align::Center) } else { align };
                return self.html_container(name, OpenKind::Div { align }, range);
            }
            "details" => return self.html_container(name, OpenKind::Details { summary: Vec::new() }, range),
            "blockquote" => return self.html_container(name, OpenKind::Quote, range),
            "ul" => return self.html_container(name, OpenKind::List { start: None, items: Vec::new() }, range),
            "ol" => return self.html_container(name, OpenKind::List { start: Some(1), items: Vec::new() }, range),
            "li" => return self.html_container(name, OpenKind::Item { task: None, loose: false }, range),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let level = name.as_bytes()[1] - b'0';
                return self.html_container(name, OpenKind::Heading(level), range);
            }
            _ => return,
        };
        self.inline_html.push((name, effect));
    }

    fn html_container(&mut self, name: String, kind: OpenKind, range: Range<usize>) {
        self.flush();
        // A new paragraph or list item ends the one before it.
        if matches!(name.as_str(), "p" | "li") && self.open.last().is_some_and(|o| o.html.as_ref() == Some(&name)) {
            self.close(range.start);
        }
        if name == "li" && !matches!(self.open.last(), Some(Open { kind: OpenKind::List { .. }, .. })) {
            return;
        }
        if self.open.len() < MAX_DEPTH {
            self.open.push(Open { kind, blocks: Vec::new(), start: range.start, html: Some(name) });
        }
    }

    fn html_close(&mut self, name: &str, end: usize) {
        if let Some(i) = self.inline_html.iter().rposition(|(n, _)| n == name) {
            self.inline_html.truncate(i);
            return;
        }
        match name {
            "summary" => self.flush(),
            "td" | "th" => self.end_cell(end),
            "tr" => self.end_row(end),
            "table" => {
                // Closes whatever was left open inside the table first.
                while self.open.last().is_some_and(|o| o.html.is_some())
                    && self.tables.last().and_then(|t| t.html.as_ref()).is_some_and(|t| t.depth < self.open.len())
                {
                    self.flush();
                    self.close(end);
                }
                self.end_table(end);
            }
            _ => {
                // Only closes tags opened inside the markdown block we are in.
                let inside = self.open.iter().rev().take_while(|o| o.html.is_some());
                let Some(up) = inside.map(|o| o.html.as_deref()).position(|n| n == Some(name)) else { return };
                let keep = self.open.len() - 1 - up;
                self.flush();
                while self.open.len() > keep {
                    self.end_table(end);
                    self.close(end);
                }
            }
        }
    }

    /// The innermost table, if it is written in HTML and directly around `depth`.
    fn html_table(&mut self, depth: usize) -> Option<&mut HtmlTable> {
        self.tables.last_mut()?.html.as_mut().filter(|t| t.depth == depth)
    }

    fn end_cell(&mut self, _: usize) {
        self.flush();
        let depth = self.open.len();
        let Some(cell) = self.html_table(depth).and_then(|t| t.cell.take()) else { return };
        if let Some(t) = self.tables.last_mut() {
            t.row.push(cell);
        }
    }

    fn end_row(&mut self, end: usize) {
        self.end_cell(end);
        let depth = self.open.len();
        let Some(is_header) = self.html_table(depth).map(|t| std::mem::take(&mut t.header_row)) else { return };
        let Some(t) = self.tables.last_mut().filter(|t| !t.row.is_empty()) else { return };
        let row = std::mem::take(&mut t.row);
        if is_header && t.header.is_empty() && t.rows.is_empty() {
            t.header = row;
        } else {
            t.rows.push(row);
        }
    }

    fn end_table(&mut self, end: usize) {
        self.end_row(end);
        let depth = self.open.len();
        if self.html_table(depth).is_none() {
            return;
        }
        if let Some(Table { align, header, rows, start, .. }) = self.tables.pop()
            && !(header.is_empty() && rows.is_empty())
        {
            self.push_block(BlockKind::Table { align, header, rows }, start..end);
        }
    }

    /// Closes every HTML tag still open inside the current markdown block.
    fn close_html(&mut self, end: usize) {
        loop {
            self.end_table(end);
            if self.open.last().is_none_or(|o| o.html.is_none()) {
                return;
            }
            self.flush();
            self.close(end);
        }
    }

    /// Inline tags never reach past the paragraph they are in.
    fn end_inline_html(&mut self) {
        self.inline_html.clear();
        self.hiding = None;
    }
}

fn to_align(a: &Alignment) -> Align {
    match a {
        Alignment::None | Alignment::Left => Align::Left,
        Alignment::Center => Align::Center,
        Alignment::Right => Align::Right,
    }
}

fn alert_title(kind: BlockQuoteKind) -> &'static str {
    match kind {
        BlockQuoteKind::Note => "Note",
        BlockQuoteKind::Tip => "Tip",
        BlockQuoteKind::Important => "Important",
        BlockQuoteKind::Warning => "Warning",
        BlockQuoteKind::Caution => "Caution",
    }
}

fn into_spans(kind: BlockKind) -> Vec<Span> {
    match kind {
        BlockKind::Paragraph { text, .. } | BlockKind::Heading { text, .. } => text,
        other => {
            let doc = Document { blocks: vec![Block { kind: other, src: 0..0 }], footnotes: None };
            vec![Span { text: doc.plain_text(), ..Span::default() }]
        }
    }
}

/// Turns web addresses in plain text into links.
fn link_urls(spans: Vec<Span>) -> Vec<Span> {
    let plain = |s: &Span| s.link.is_none() && !s.style.code && s.image.is_none() && s.text.contains("://");
    if !spans.iter().any(plain) {
        return spans;
    }
    let mut out = Vec::with_capacity(spans.len() + 2);
    for span in spans {
        if !plain(&span) {
            out.push(span);
            continue;
        }
        let mut rest = span.text.as_str();
        let mut push = |text: &str, link: Option<String>| {
            if !text.is_empty() {
                out.push(Span { text: text.to_owned(), style: span.style, link, image: None });
            }
        };
        while let Some(url) = find_url(rest) {
            push(&rest[..url.start], None);
            push(&rest[url.clone()], Some(rest[url.clone()].to_owned()));
            rest = &rest[url.end..];
        }
        push(rest, None);
    }
    out
}

fn find_url(s: &str) -> Option<Range<usize>> {
    let mut from = 0;
    loop {
        let start = from + ["http://", "https://"].iter().filter_map(|p| s[from..].find(p)).min()?;
        let host = start + s[start..].find("://")? + 3;
        let stop = |c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`');
        let mut url = &s[start..s[start..].find(stop).map_or(s.len(), |n| start + n)];
        // Punctuation after an address belongs to the sentence around it.
        loop {
            let unpaired = url.ends_with(')') && url.matches(')').count() > url.matches('(').count();
            if !unpaired && !url.ends_with(['.', ',', ';', ':', '!', '?', '\'', '*']) {
                break;
            }
            url = &url[..url.len() - 1];
        }
        let end = start + url.len();
        if end > host && !s[..start].ends_with(char::is_alphanumeric) {
            return Some(start..end);
        }
        from = host;
    }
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

    fn kind(src: &str, i: usize) -> BlockKind {
        parse(src).blocks[i].kind.clone()
    }

    #[test]
    fn task_items() {
        let BlockKind::List { items, .. } = kind("- [ ] a\n- [x] b\n- c", 0) else { panic!() };
        assert_eq!(items.iter().map(|i| i.task).collect::<Vec<_>>(), [Some(false), Some(true), None]);
    }

    #[test]
    fn frontmatter_rows() {
        let src = "---\ntitle: \"Plan\"\ntags:\n  - a\n  - b\n---\n# Hi";
        assert_eq!(
            kind(src, 0),
            BlockKind::Frontmatter(vec![("title".into(), "Plan".into()), ("tags".into(), "- a\n- b".into())])
        );
        assert_eq!(&src[parse(src).blocks[1].src.clone()], "# Hi");
    }

    #[test]
    fn details_of_a_pull_request_are_rows_too() {
        // As `gh pr view` prints it for other programs.
        let text = "title:\tAdd a flag: --quiet\nstate:\tMERGED\nassignees:\t\nauto-merge:\tdisabled\n--\n## Why\n\nIt is loud.\n";
        let doc = parse(text);
        let row = |key: &str, value: &str| (key.to_owned(), value.to_owned());
        let rows = vec![row("title", "Add a flag: --quiet"), row("state", "MERGED"), row("auto-merge", "disabled")];
        assert_eq!(doc.blocks[0].kind, BlockKind::Frontmatter(rows));
        assert_eq!(&text[doc.blocks[0].src.clone()], text.split("## Why").next().unwrap());
        assert!(matches!(&doc.blocks[1].kind, BlockKind::Heading { level: 2, slug, .. } if slug == "why"));
        // Without a description, and with the line ends of Windows.
        assert!(matches!(&parse("title:\tA\r\n--\r\n").blocks[..], [Block { kind: BlockKind::Frontmatter(rows), .. }] if rows.len() == 1));
        // Everything else stays what it was.
        for other in ["title:\tA\nstate:\tB\n", "title: A\n--\n", "title:\tA\nsome words\n--\n", "Title\n--\n", "note:\tA\n--\n"] {
            assert!(!matches!(parse(other).blocks[0].kind, BlockKind::Frontmatter(_)), "{other}");
        }
    }

    #[test]
    fn rules_are_not_frontmatter() {
        assert_eq!(kind("---\n\ntext", 0), BlockKind::Rule);
        assert_eq!(kind("---\n\ntext\n\n---\n\nmore", 0), BlockKind::Rule);
        assert!(!matches!(kind("text\n\n---\na: b\n---\n", 1), BlockKind::Frontmatter(_)));
    }

    #[test]
    fn bare_url_links_without_trailing_dot() {
        let BlockKind::Paragraph { text, .. } = kind("see https://a.com/x_y_z. (http://b.c/d)", 0) else { panic!() };
        let links: Vec<_> = text.iter().filter_map(|s| s.link.as_deref()).collect();
        assert_eq!(links, ["https://a.com/x_y_z", "http://b.c/d"]);
        assert_eq!(spans_text(&text), "see https://a.com/x_y_z. (http://b.c/d)");
        let BlockKind::Paragraph { text, .. } = kind("`https://a.com`", 0) else { panic!() };
        assert_eq!(text[0].link, None);
    }

    #[test]
    fn formulas_are_told_from_prices_and_shell_variables() {
        let formulas = |src: &str| {
            let doc = parse(src);
            let found: Vec<_> = doc.formulas().iter().map(|f| f.tex.clone()).collect();
            // Until it is drawn, all of it is shown as written.
            assert_eq!(doc.plain_text(), src);
            found
        };
        for tex in ["x", "x^2", "x_i", "x_{ij}", "\\frac{a}{b}", "O(n)", "k = 10", "n \\times d", "a, b", "\\theta", "f(x) = 2x + 1", "\\log n", "sin x", "3 < 5", "100", "|S|"] {
            assert_eq!(formulas(&format!("so ${tex}$ it is")), [tex], "{tex}");
        }
        for text in ["costs $5-$10", "from $5 to $10 each", "a $PATH$ b", "set $HOME/bin:$PATH", "$MY_VAR$", "US$5/US$10", "$ x $", "just $one here", "$5 and 10$", "the $name$ of", "`$x$`", "\\$x$"] {
            assert_eq!(parse(text).formulas().len(), 0, "{text}");
        }
        // Anywhere in a document, each with the size it is shown at.
        let all = parse("# $a$\n\n- $b$\n\n> $c$\n\n|$d$|\n|-|\n|$e$|\n\n$$f$$\n\n<details><summary>More</summary>\n\n$h$\n\n</details>\n\n**$i$**\n\n```math\nj\n```\n");
        let all: Vec<_> = all.formulas().into_iter().map(|f| (f.tex, f.is_display)).collect();
        let wanted: Vec<_> = "abcdefhij".chars().map(|c| (c.to_string(), matches!(c, 'f' | 'j'))).collect();
        assert_eq!(all, wanted);
    }

    #[test]
    fn display_formulas_are_blocks_of_their_own() {
        let is_math = |b: &Block, wanted: &str| matches!(&b.kind, BlockKind::Code { lang, text } if text == wanted && lang.as_deref() == Some("math"));
        let blocks = |src: &str| parse(src).blocks;
        assert!(is_math(&blocks("$$\nx^2\n$$")[0], "x^2"));
        let words = |b: &Block| Document { blocks: vec![b.clone()], ..Document::default() }.plain_text();
        let b = blocks("First\n$$\na = b\n$$\nwhere $a$ is **it**.");
        assert_eq!((b.len(), words(&b[0]), words(&b[2])), (3, "First".to_owned(), "where $a$ is it.".to_owned()));
        assert!(is_math(&b[1], "a = b"));
        assert_eq!(blocks("$$a$$ $$b$$").len(), 2);
        // In a list or a table it stays where it is.
        assert!(matches!(&blocks("- $$a$$")[0].kind, BlockKind::List { items, .. } if is_math(&items[0].blocks[0], "a")));
        assert_eq!(parse("|a|\n|-|\n|$$x$$|").formulas()[0].tex, "x");
    }

    #[test]
    fn details_wraps_markdown() {
        let src = "<details>\n<summary>More</summary>\n\n**bold**\n\n- item\n\n</details>\n\nafter";
        let BlockKind::Details { summary, body } = kind(src, 0) else { panic!() };
        assert_eq!(summary[0].text, "More");
        assert!(matches!(&body[0].kind, BlockKind::Paragraph { text, .. } if text[0].style.bold));
        assert_eq!(body.len(), 2);
        assert_eq!(parse(src).blocks.len(), 2);
    }

    #[test]
    fn centered_image_with_width() {
        let src = r#"<p align="center"><img src="a.png" width="200" alt="Logo"></p>"#;
        let BlockKind::Paragraph { text, align } = kind(src, 0) else { panic!() };
        assert_eq!(align, Align::Center);
        assert_eq!(text[0].image, Some(ImageRef { src: "a.png".into(), alt: "Logo".into(), width: Some(200) }));
    }

    #[test]
    fn scripts_vanish_unknown_tags_keep_text_unclosed_is_safe() {
        assert_eq!(parse("a\n\n<script>alert(1)</script>\n\nb").plain_text(), "a\nb");
        assert_eq!(parse("a <script>alert(1)</script> b").plain_text(), "a  b");
        assert_eq!(parse("x <foo>y</foo> z").plain_text(), "x y z");
        assert_eq!(parse("<div>\n\ntext").plain_text(), "text");
        assert_eq!(parse("a <!-- hidden --> b").plain_text(), "a  b");
        assert_eq!(parse("- a\n\n  </details>\n- b").plain_text(), "a\nb");
    }

    #[test]
    fn html_table_becomes_a_table() {
        let src = "<table>\n<tr><th>a</th><th>b</th></tr>\n<tr><td>1 &amp; 2</td><td>\n\n**x**\n\n</td></tr>\n</table>";
        let BlockKind::Table { header, rows, .. } = kind(src, 0) else { panic!("{:?}", parse(src)) };
        assert_eq!(header.iter().map(|c| spans_text(c)).collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(spans_text(&rows[0][0]), "1 & 2");
        assert!(rows[0][1][0].style.bold);
    }

    #[test]
    fn inline_html_styles_text() {
        let BlockKind::Paragraph { text, .. } = kind("a <b>b</b><br><kbd>K</kbd> <a href=\"u\">l</a>", 0) else { panic!() };
        let find = |s: &str| text.iter().find(|x| x.text.contains(s)).unwrap();
        assert!(find("b").style.bold);
        assert!(find("K").style.kbd);
        assert_eq!(find("l").link.as_deref(), Some("u"));
        assert!(spans_text(&text).contains('\n'));
    }

    #[test]
    fn footnotes_go_to_the_end() {
        let d = parse("a[^x]\n\n[^x]: note\n\nb");
        assert!(d.plain_text().ends_with("b\nnote"), "{}", d.plain_text());
        let BlockKind::Paragraph { text, .. } = &d.blocks[0].kind else { panic!() };
        assert_eq!((text[1].text.as_str(), text[1].style.sup), ("1", true));
        assert_eq!((text[1].link.as_deref(), d.footnotes), (Some("#footnote-1"), Some(3)));
    }

    #[test]
    fn alerts_get_a_title() {
        assert_eq!(parse("> [!NOTE]\n> text").plain_text(), "Note\ntext");
    }

    #[test]
    fn absurd_nesting_is_safe() {
        assert!(parse(&format!("{}x", "> ".repeat(5000))).plain_text().contains('x'));
        assert!(parse(&"<div>".repeat(5000)).plain_text().is_empty());
        assert!(parse(&format!("{}x", "<details>\n\n".repeat(5000))).plain_text().contains('x'));
    }
}
