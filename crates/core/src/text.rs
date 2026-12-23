//! The text of a file being edited, with undo.

use std::collections::VecDeque;
use std::ops::Range;

/// How much undo history a tab keeps, in bytes. The last step is always kept.
pub const UNDO_LIMIT: usize = 1 << 20;

/// One change to the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    /// Where it starts, in UTF-16 units as macOS counts.
    pub at: usize,
    pub removed: String,
    pub inserted: String,
}

impl Edit {
    fn reversed(&self) -> Self {
        Self { at: self.at, removed: self.inserted.clone(), inserted: self.removed.clone() }
    }

    fn size(&self) -> usize {
        self.removed.len() + self.inserted.len()
    }

    /// Applies `next` to the end of what this edit inserted, if it falls there.
    fn replace_end(&mut self, next: &Edit) -> bool {
        let Some(kept) = self.inserted.strip_suffix(next.removed.as_str()) else { return false };
        if next.at != self.at + utf16_len(kept) {
            return false;
        }
        self.inserted.truncate(kept.len());
        self.inserted.push_str(&next.inserted);
        true
    }

    /// Adds `next` to this edit if both are part of the same typing or deleting.
    fn absorb(&mut self, next: &Edit) -> bool {
        let is_typing = self.removed.is_empty() && next.removed.is_empty();
        if is_typing && next.at == self.at + utf16_len(&self.inserted) && !next.inserted.contains('\n') && !self.inserted.contains('\n') {
            self.inserted.push_str(&next.inserted);
            return true;
        }
        let is_deleting = self.inserted.is_empty() && next.inserted.is_empty();
        if is_deleting && next.at == self.at {
            self.removed.push_str(&next.removed);
            return true;
        }
        if is_deleting && next.at + utf16_len(&next.removed) == self.at {
            self.removed.insert_str(0, &next.removed);
            self.at = next.at;
            return true;
        }
        false
    }
}

/// An edit between two versions of the text.
#[derive(Debug, Clone, PartialEq)]
struct Step {
    edit: Edit,
    before: u64,
    after: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextBuffer {
    text: String,
    undo: VecDeque<Step>,
    redo: Vec<Step>,
    /// Bytes held by `undo`.
    size: usize,
    /// Every version of the text has a number, which tells whether it is saved.
    version: u64,
    saved: u64,
    last_version: u64,
    is_broken: bool,
}

impl TextBuffer {
    pub fn new(text: String) -> Self {
        Self { text, undo: VecDeque::new(), redo: Vec::new(), size: 0, version: 0, saved: 0, last_version: 0, is_broken: false }
    }

    /// Text with edits from an earlier run of the app, which no undo can take back.
    pub fn unsaved(text: String) -> Self {
        Self { saved: u64::MAX, ..Self::new(text) }
    }

    /// Changes with every edit.
    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Replaces part of the text, given in UTF-16 units.
    pub fn replace(&mut self, at_utf16: usize, len_utf16: usize, with: &str) {
        self.change(at_utf16, len_utf16, with, false);
    }

    /// Like `replace`, for text an input method is still working on. All of its
    /// changes become one undo step.
    pub fn compose(&mut self, at_utf16: usize, len_utf16: usize, with: &str) {
        self.change(at_utf16, len_utf16, with, true);
    }

    fn change(&mut self, at_utf16: usize, len_utf16: usize, with: &str, composing: bool) {
        let range = self.byte_range(at_utf16, len_utf16);
        if &self.text[range.clone()] == with {
            return;
        }
        let at = utf16_len(&self.text[..range.start]);
        let edit = Edit { at, removed: self.text[range.clone()].to_owned(), inserted: with.to_owned() };
        self.text.replace_range(range, with);
        self.redo.clear();

        let before = self.version;
        self.last_version += 1;
        self.version = self.last_version;
        // A saved version stays a step of its own, so undo can return to it.
        let can_join = !std::mem::take(&mut self.is_broken) && before != self.saved;
        let mut change = edit.size() as isize;
        let joined = self.undo.back_mut().filter(|_| can_join).is_some_and(|step| {
            let old = step.edit.size() as isize;
            let joined = step.edit.absorb(&edit) || (composing && step.edit.replace_end(&edit));
            if joined {
                step.after = self.version;
                change = step.edit.size() as isize - old;
            }
            joined
        });
        if !joined {
            self.undo.push_back(Step { edit, before, after: self.version });
        }
        self.size = self.size.saturating_add_signed(change);
        while self.size > UNDO_LIMIT && self.undo.len() > 1 {
            self.size -= self.undo.pop_front().map_or(0, |s| s.edit.size());
        }
    }

    /// Takes back the last step and returns the change that did so.
    pub fn undo(&mut self) -> Option<Edit> {
        let step = self.undo.pop_back()?;
        self.size -= step.edit.size();
        let edit = step.edit.reversed();
        self.apply(&edit);
        self.version = step.before;
        self.redo.push(step);
        self.is_broken = true;
        Some(edit)
    }

    pub fn redo(&mut self) -> Option<Edit> {
        let step = self.redo.pop()?;
        self.size += step.edit.size();
        let edit = step.edit.clone();
        self.apply(&edit);
        self.version = step.after;
        self.undo.push_back(step);
        self.is_broken = true;
        Some(edit)
    }

    /// Makes the next edit start a new undo step.
    pub fn break_group(&mut self) {
        self.is_broken = true;
    }

    /// Whether the text differs from what was last saved.
    pub fn is_dirty(&self) -> bool {
        self.version != self.saved
    }

    pub fn has_history(&self) -> bool {
        !self.undo.is_empty() || !self.redo.is_empty()
    }

    pub fn mark_saved(&mut self) {
        self.saved = self.version;
    }

    fn apply(&mut self, edit: &Edit) {
        let range = self.byte_range(edit.at, utf16_len(&edit.removed));
        self.text.replace_range(range, &edit.inserted);
    }

    fn byte_range(&self, at: usize, len: usize) -> Range<usize> {
        let start = byte_offset(&self.text, at, false);
        let used = utf16_len(&self.text[..start]);
        let end = start + byte_offset(&self.text[start..], (at + len).saturating_sub(used), true);
        start..end
    }
}

/// What one level of indent looks like in a text.
pub fn indent_unit(text: &str) -> &'static str {
    let spaces = |line: &str| line.len() - line.trim_start_matches(' ').len();
    let mut least = usize::MAX;
    for line in text.lines().take(2000) {
        if line.starts_with('\t') {
            return "\t";
        }
        // A single space is text that was moved a little, not a level.
        least = least.min(Some(spaces(line)).filter(|n| *n > 1).unwrap_or(usize::MAX));
    }
    if least == 2 { "  " } else { "    " }
}

pub fn utf16_len(text: &str) -> usize {
    // Plain ASCII, which is most text, needs no counting.
    if text.is_ascii() { text.len() } else { text.encode_utf16().count() }
}

/// Byte offset of a UTF-16 offset. One inside a character moves to its start,
/// or to its end with `round_up`.
pub fn byte_offset(text: &str, utf16: usize, round_up: bool) -> usize {
    if text.is_ascii() {
        return utf16.min(text.len());
    }
    let mut seen = 0;
    for (at, c) in text.char_indices() {
        if seen >= utf16 {
            return at;
        }
        seen += c.len_utf16();
        if seen > utf16 && !round_up {
            return at;
        }
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(at: usize, removed: &str, inserted: &str) -> Option<Edit> {
        Some(Edit { at, removed: removed.into(), inserted: inserted.into() })
    }

    #[test]
    fn offsets_are_utf16() {
        let mut b = TextBuffer::new("\u{1F600}a".into());
        b.replace(2, 1, "b");
        assert_eq!(b.text(), "\u{1F600}b");
        // Offsets inside a character or past the end move to the nearest edge.
        b.replace(1, 99, "\u{e9}");
        assert_eq!(b.text(), "\u{e9}");
    }

    #[test]
    fn typing_is_one_undo_step_and_undo_clears_dirty() {
        let mut b = TextBuffer::new(String::new());
        b.replace(0, 0, "h");
        b.replace(1, 0, "i");
        assert!(b.is_dirty());
        assert_eq!(b.undo(), edit(0, "hi", ""));
        assert_eq!(b.text(), "");
        assert!(!b.is_dirty());
        assert_eq!(b.redo(), edit(0, "", "hi"));
        assert_eq!(b.text(), "hi");
        assert_eq!(b.redo(), None);
    }

    #[test]
    fn deleting_is_one_step_in_both_directions() {
        let mut b = TextBuffer::new("abcdef".into());
        b.replace(3, 1, "");
        b.replace(2, 1, "");
        assert_eq!(b.undo(), edit(2, "", "cd"));
        b.break_group();
        b.replace(1, 1, "");
        b.replace(1, 1, "");
        assert_eq!(b.text(), "adef");
        assert_eq!(b.undo(), edit(1, "", "bc"));
    }

    #[test]
    fn a_new_line_a_jump_or_a_pause_starts_a_new_step() {
        let mut b = TextBuffer::new(String::new());
        for (at, text) in [(0, "a"), (1, "\n"), (2, "b"), (0, "c")] {
            b.replace(at, 0, text);
        }
        b.break_group();
        b.replace(1, 0, "d");
        let mut seen = Vec::new();
        while b.undo().is_some() {
            seen.push(b.text().to_owned());
        }
        assert_eq!(seen, ["ca\nb", "a\nb", "a\n", "a", ""]);
    }

    #[test]
    fn saving_in_the_middle_of_typing_is_remembered() {
        let mut b = TextBuffer::new(String::new());
        b.replace(0, 0, "a");
        b.mark_saved();
        assert!(!b.is_dirty());
        b.replace(1, 0, "b");
        assert!(b.is_dirty());
        b.undo();
        assert_eq!((b.text(), b.is_dirty()), ("a", false));
        b.undo();
        assert_eq!((b.text(), b.is_dirty()), ("", true));
        b.replace(0, 0, "z");
        assert!(b.redo().is_none() && b.is_dirty());
    }

    #[test]
    fn undo_history_is_capped() {
        let mut b = TextBuffer::new(String::new());
        for _ in 0..20 {
            b.replace(0, 0, &"x".repeat(100_000));
            b.break_group();
        }
        let mut steps = 0;
        while b.undo().is_some() {
            steps += 1;
        }
        assert!((1..=10).contains(&steps), "{steps}");
        assert!(b.is_dirty(), "the oldest steps are gone, so the saved text can't come back");
        // The last step can always be undone, however large.
        b.replace(0, 0, &"y".repeat(3 * UNDO_LIMIT));
        assert!(b.undo().is_some());
    }

    #[test]
    fn replacing_with_the_same_text_changes_nothing() {
        let mut b = TextBuffer::new("abc".into());
        b.replace(1, 1, "b");
        assert!(!b.is_dirty() && b.undo().is_none());
    }

    #[test]
    fn random_edits_undo_and_redo_exactly() {
        let mut seed = 7u64;
        let mut random = |below: usize| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as usize % below
        };
        let pieces = ["a", "bc", "\n", "\u{e9}", "\u{1F600}", "", "x\r\ny"];
        for round in 0..200 {
            let start = "a\u{1F600}b\n\u{e9}c".repeat(round % 4);
            let mut b = TextBuffer::new(start.clone());
            // The same edits, done the slow way on UTF-16 text.
            let mut plain: Vec<char> = start.chars().collect();
            for _ in 0..40 {
                let at = random(plain.len() + 1);
                let len = random(3).min(plain.len() - at);
                let piece = pieces[random(pieces.len())];
                let units = |chars: &[char]| chars.iter().map(|c| c.len_utf16()).sum::<usize>();
                b.replace(units(&plain[..at]), units(&plain[at..at + len]), piece);
                plain.splice(at..at + len, piece.chars());
                assert_eq!(b.text(), plain.iter().collect::<String>());
                if random(5) == 0 {
                    b.break_group();
                }
            }
            let end = b.text().to_owned();
            while b.undo().is_some() {}
            assert_eq!((b.text(), b.is_dirty()), (start.as_str(), false));
            while b.redo().is_some() {}
            assert_eq!(b.text(), end);
        }
    }

    #[test]
    fn an_input_method_makes_one_step() {
        let mut b = TextBuffer::new("ab".into());
        b.replace(1, 0, "x");
        // Typing n, i, then choosing a character.
        b.compose(2, 0, "n");
        b.compose(2, 1, "ni");
        b.compose(2, 2, "\u{4f60}");
        b.break_group();
        assert_eq!(b.text(), "ax\u{4f60}b");
        b.undo();
        assert!(["ab", "axb"].contains(&b.text()), "{}", b.text());
        b.redo();
        assert_eq!(b.text(), "ax\u{4f60}b");
    }

    #[test]
    fn indents_like_the_file() {
        assert_eq!(indent_unit("a\n\tb\n"), "\t");
        assert_eq!(indent_unit("a:\n  b:\n    c\n"), "  ");
        assert_eq!(indent_unit("a\n    b\n        c"), "    ");
        assert_eq!(indent_unit("a\n b\n"), "    ");
    }

    #[test]
    fn recovered_text_is_unsaved() {
        let mut b = TextBuffer::unsaved("a".into());
        assert!(b.is_dirty());
        b.replace(1, 0, "b");
        b.undo();
        assert!(b.is_dirty());
        b.mark_saved();
        assert!(!b.is_dirty());
    }
}
