//! What is new in a document since someone last looked at it.
//!
//! A document has parts: headings, paragraphs, blocks of code, rows of tables. Only a
//! short print of each is kept, so this takes a few kilobytes for a long document, and
//! no second copy of the text is stored. What was taken out can only be counted.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use crate::doc::{Block, BlockKind, Document, Span, Style};

/// A piece of a document that is new or not as a whole.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    /// Made from what the page shows. Breaking the lines of the source elsewhere
    /// makes no difference.
    pub print: u32,
    /// Where it is in the source. The rows of a table all have the whole table.
    pub src: Range<usize>,
}

/// The prints of a whole document, in order of size.
pub type Prints = Arc<[u32]>;

/// The parts of a document from top to bottom, also in sections that are closed.
pub fn parts(doc: &Document) -> Vec<Part> {
    parts_of(&doc.blocks)
}

pub fn parts_of(blocks: &[Block]) -> Vec<Part> {
    let mut parts = Vec::new();
    add(blocks, None, &mut parts);
    parts
}

/// `task` is whether the box in front of the first block is ticked.
fn add(blocks: &[Block], task: Option<bool>, parts: &mut Vec<Part>) {
    for (i, block) in blocks.iter().enumerate() {
        let mut one = |print: Print| parts.push(Part { print: print.end(), src: block.src.clone() });
        let print = |kind: u8| Print::new().byte(kind).byte(task.filter(|_| i == 0).map_or(0, |is_done| 1 + u8::from(is_done)));
        match &block.kind {
            BlockKind::Heading { level, text, .. } => one(print(*level).spans(text)),
            BlockKind::Paragraph { text, .. } => one(print(10).spans(text)),
            BlockKind::Code { lang, text } => one(print(11).text(lang.as_deref().unwrap_or("")).text(text)),
            BlockKind::Frontmatter(rows) => one(rows.iter().fold(print(12), |p, (key, value)| p.text(key).text(value))),
            BlockKind::Table { header, rows, .. } => {
                let header = Some(header).filter(|h| !h.is_empty());
                header.into_iter().chain(rows).for_each(|row| one(row.iter().fold(print(13), |p, cell| p.spans(cell).byte(0))));
            }
            BlockKind::Details { summary, body } => {
                one(print(14).spans(summary));
                add(body, None, parts);
            }
            BlockKind::Quote(inner) => add(inner, None, parts),
            BlockKind::List { items, .. } => items.iter().for_each(|item| add(&item.blocks, item.task, parts)),
            BlockKind::Rule => {}
        }
    }
}

/// FNV-1a, which stays the same between builds of the app.
struct Print(u64);

impl Print {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    fn byte(self, byte: u8) -> Self {
        Self((self.0 ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3))
    }

    /// No text has the byte at the end, so two texts never run together.
    fn text(self, text: &str) -> Self {
        text.bytes().fold(self, Self::byte).byte(0xFF)
    }

    fn spans(self, spans: &[Span]) -> Self {
        spans.iter().fold(self, |print, span| {
            let Style { bold, italic, strike, code, kbd, sub, sup, math } = span.style;
            let style = [bold, italic, strike, code, kbd, sub, sup, math].into_iter().fold(0, |bits, on| bits << 1 | u8::from(on));
            let print = print.byte(style).text(&span.text).text(span.link.as_deref().unwrap_or(""));
            match &span.image {
                Some(image) => print.text(&image.src).text(&image.alt).text(&image.width.map_or(String::new(), |w| w.to_string())),
                None => print,
            }
        })
    }

    fn end(self) -> u32 {
        (self.0 ^ self.0 >> 32) as u32
    }
}

pub fn prints(parts: &[Part]) -> Prints {
    let mut prints: Vec<u32> = parts.iter().map(|p| p.print).collect();
    prints.sort_unstable();
    prints.into()
}

/// What is in `all` and not in `known`. Of something that is in there more often, the rest.
fn without(all: &[u32], known: &[u32]) -> Vec<u32> {
    let mut known = known.iter().peekable();
    let mut left = all.to_vec();
    left.retain(|print| {
        while known.next_if(|k| *k < print).is_some() {}
        known.next_if_eq(&print).is_none()
    });
    left
}

/// What someone knows of a document that is open.
#[derive(Debug, Clone)]
pub struct Reading {
    /// Whatever is not in here counts as new.
    base: Prints,
    /// The document as it was when they last looked.
    seen: Prints,
}

impl Reading {
    /// `seen` is the document as it was when they last looked, maybe days ago.
    pub fn new(seen: Prints) -> Self {
        Self { base: seen.clone(), seen }
    }

    /// The file has this content now. `is_watching` says whether they were looking at
    /// it until now, and so know what was there before.
    pub fn load(&mut self, now: &Prints, is_watching: bool) {
        if !is_watching && *now != self.seen {
            self.base = self.seen.clone();
        }
    }

    /// They changed the document themselves, so what they wrote is not news.
    pub fn edit(&mut self, now: &Prints) {
        let own = without(now, &self.seen);
        if !own.is_empty() {
            let mut base = [&*self.base, &own].concat();
            base.sort_unstable();
            self.base = base.into();
        }
        self.look(now);
    }

    /// They are looking at this content. Returns whether it is new to them.
    pub fn look(&mut self, now: &Prints) -> bool {
        let is_new = *now != self.seen;
        if is_new {
            self.seen = now.clone();
        }
        is_new
    }

    /// Which parts are new.
    pub fn news(&self, parts: &[Part]) -> Vec<bool> {
        let mut known: HashMap<u32, usize> = HashMap::new();
        self.base.iter().for_each(|print| *known.entry(*print).or_default() += 1);
        let is_new = |part: &Part| known.get_mut(&part.print).filter(|left| **left > 0).map(|left| *left -= 1).is_none();
        parts.iter().map(is_new).collect()
    }

    /// Whether something was taken out.
    pub fn has_lost(&self, now: &Prints) -> bool {
        !without(&self.base, now).is_empty()
    }
}

/// The first and last line of a piece of a text, counted from 1. Empty lines at its
/// end do not count.
pub fn lines(text: &str, piece: Range<usize>) -> (usize, usize) {
    let bytes = text.as_bytes();
    let start = piece.start.min(bytes.len());
    let piece = bytes[start..piece.end.clamp(start, bytes.len())].trim_ascii_end();
    let breaks = |bytes: &[u8]| bytes.iter().filter(|b| **b == b'\n').count();
    let first = 1 + breaks(&bytes[..start]);
    (first, first + breaks(piece))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::parse;

    const DOC: &str = "---\ntitle: a\n---\n# Title\n\nSome text\nthat goes on.\n\n- one\n- [ ] two\n\n  more\n\n> quoted\n\n\
        ```rs\nfn a() {}\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n\n---\n\n\
        <details><summary>Sum</summary>\n\nhidden\n\n</details>\n\nEnd[^1]\n\n[^1]: note\n";

    fn all(text: &str) -> Vec<Part> {
        parts(&parse(text))
    }

    /// The source of the parts that are new in `now` for someone who saw `before`.
    fn new_in(before: &str, now: &str) -> Vec<String> {
        let mut reading = Reading::new(prints(&all(before)));
        let parts = all(now);
        reading.load(&prints(&parts), false);
        let news = reading.news(&parts);
        parts.iter().zip(news).filter(|(_, new)| *new).map(|(p, _)| now[p.src.clone()].trim_end().to_owned()).collect()
    }

    #[test]
    fn every_piece_of_text_is_a_part() {
        let texts: Vec<_> = all(DOC).into_iter().map(|p| DOC[p.src].trim_end().to_owned()).collect();
        let table = "| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |";
        assert_eq!(texts[0], "---\ntitle: a\n---");
        assert_eq!(texts[1..8], ["# Title", "Some text\nthat goes on.", "one", "two", "more", "quoted", "```rs\nfn a() {}\n```"]);
        assert_eq!(texts[8..11], [table; 3]);
        assert!(texts[11].starts_with("<details>"));
        assert_eq!(texts[12..], ["hidden", "End[^1]", "note"]);
    }

    #[test]
    fn only_what_changed_is_new() {
        assert_eq!(new_in(DOC, DOC), [""; 0]);
        assert_eq!(new_in(DOC, &DOC.replace("- one", "- uno")), ["uno"]);
        assert_eq!(new_in(DOC, &DOC.replace("hidden", "found")), ["found"]);
        assert_eq!(new_in(DOC, &DOC.replace("| 3 |", "| 5 |")).len(), 1);
        assert_eq!(new_in(DOC, &DOC.replace("End", "New\n\nEnd")), ["New"]);
        assert_eq!(new_in("", "a\n\nb"), ["a", "b"]);
        // Ticking a box, another address of a link, and bold are changes.
        assert_eq!(new_in(DOC, &DOC.replace("[ ]", "[x]")), ["two"]);
        assert_eq!(new_in("[a](b.md)", "[a](c.md)"), ["[a](c.md)"]);
        assert_eq!(new_in("a word", "a **word**"), ["a **word**"]);
        assert_eq!(new_in("![a](b.png)", "![a](c.png)"), ["![a](c.png)"]);
        assert_eq!(new_in("# a", "## a"), ["## a"]);
        assert_eq!(new_in("```sh\na\n```", "```sh\na\n  b\n```"), ["```sh\na\n  b\n```"]);
    }

    #[test]
    fn what_looks_the_same_is_not_new() {
        // Lines broken elsewhere, a wider table, another number, another place.
        assert_eq!(new_in("some words here", "some\nwords here"), [""; 0]);
        assert_eq!(new_in("| a |\n|---|\n| 1 |", "| a   |\n|-----|\n| 1   |"), [""; 0]);
        assert_eq!(new_in("1. a\n2. b", "1. b"), [""; 0]);
        assert_eq!(new_in("a\n\nb\n\nc", "c\n\na\n\nb"), [""; 0]);
        // A second one of the same is new.
        assert_eq!(new_in("a\n\nb", "a\n\nb\n\na"), ["a"]);
    }

    #[test]
    fn news_stay_until_there_are_newer_ones() {
        let mut reading = Reading::new(prints(&all("a")));
        let mut step = |text: &str, act: &dyn Fn(&mut Reading, &Prints)| {
            let parts = all(text);
            act(&mut reading, &prints(&parts));
            let news = reading.news(&parts);
            parts.iter().zip(news).filter(|(_, new)| *new).map(|(p, _)| text[p.src.clone()].trim_end()).collect::<Vec<_>>().join(",")
        };
        let away: &dyn Fn(&mut Reading, &Prints) = &|r, now| r.load(now, false);
        let watching: &dyn Fn(&mut Reading, &Prints) = &|r, now| {
            r.load(now, true);
            r.look(now);
        };
        let back: &dyn Fn(&mut Reading, &Prints) = &|r, now| {
            assert!(r.look(now));
            assert!(!r.look(now));
        };
        // Two changes while they are away.
        assert_eq!(step("a\n\nb", away), "b");
        assert_eq!(step("a\n\nb\n\nc", away), "b,c");
        // Looking does not take the marks away, and neither does loading it again.
        assert_eq!(step("a\n\nb\n\nc", back), "b,c");
        assert_eq!(step("a\n\nb\n\nc", watching), "b,c");
        // More while they look adds to it.
        assert_eq!(step("a\n\nb\n\nc\n\nd", watching), "b,c,d");
        assert_eq!(step("a\n\nb\n\nc\n\nd", away), "b,c,d");
        // The next time, only what they have not seen counts.
        assert_eq!(step("a\n\nb\n\nc\n\nd\n\ne", away), "e");
        assert_eq!(step("a\n\nb\n\nc\n\nd\n\ne", back), "e");
        // What they write themselves is never new, and the rest stays.
        let edit: &dyn Fn(&mut Reading, &Prints) = &|r, now| r.edit(now);
        assert_eq!(step("a\n\nb\n\nmine\n\nd\n\ne", edit), "e");
        assert_eq!(step("a\n\nb\n\nmine\n\nd\n\ne\n\nf", watching), "e,f");
    }

    #[test]
    fn removals_are_noticed() {
        let lost = |before: &str, now: &str| {
            let mut reading = Reading::new(prints(&all(before)));
            let now = prints(&all(now));
            reading.load(&now, false);
            reading.has_lost(&now)
        };
        assert!(lost("a\n\nb", "a"));
        assert!(lost("a\n\na", "a"));
        assert!(!lost("a", "a\n\nb"));
        assert!(!lost("a", "a"));
    }

    #[test]
    fn lines_count_from_one() {
        let text = "one\ntwo\n\nfour\n\n\nseven";
        assert_eq!(lines(text, 0..3), (1, 1));
        assert_eq!(lines(text, 0..4), (1, 1));
        assert_eq!(lines(text, 4..15), (2, 4));
        assert_eq!(lines(text, 5..5), (2, 2));
        assert_eq!(lines(text, 16..text.len()), (7, 7));
        assert_eq!(lines(text, 0..99), (1, 7));
        assert_eq!(lines("", 0..0), (1, 1));
    }
}
