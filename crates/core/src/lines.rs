//! Where the lines of a text start, to number them.

use crate::text::utf16_len;

/// Counts in UTF-16 units, as macOS does.
#[derive(Debug, Clone, PartialEq)]
pub struct Lines {
    starts: Vec<u32>,
}

impl Lines {
    pub fn new(text: &str) -> Self {
        let mut starts = vec![0];
        starts.extend(after_breaks(text, 0));
        Self { starts }
    }

    pub fn count(&self) -> usize {
        self.starts.len()
    }

    /// Which line a place is in, counted from 0.
    pub fn at(&self, place: usize) -> usize {
        self.starts.partition_point(|s| *s as usize <= place).saturating_sub(1)
    }

    pub fn start(&self, line: usize) -> Option<usize> {
        self.starts.get(line).map(|s| *s as usize)
    }

    /// Follows a change of the text: `removed` units at `at` became `inserted`.
    pub fn change(&mut self, at: usize, removed: usize, inserted: &str) {
        // A line starts after its break, so one that starts at `at` stays.
        let first = self.starts.partition_point(|s| *s as usize <= at);
        let last = self.starts.partition_point(|s| *s as usize <= at + removed);
        let added = utf16_len(inserted) as u32;
        for start in &mut self.starts[last..] {
            *start = *start - removed as u32 + added;
        }
        self.starts.splice(first..last, after_breaks(inserted, at));
    }
}

/// The places after each line break in `text`, which itself starts at `at`.
fn after_breaks(text: &str, at: usize) -> Vec<u32> {
    let mut unit = at;
    let lines = text.split_inclusive('\n').filter(|l| l.ends_with('\n'));
    lines.map(|line| { unit += utf16_len(line); unit as u32 }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_line_has_a_start() {
        let lines = Lines::new("one\ntwo\r\n\n😀 four");
        assert_eq!(lines.starts, [0, 4, 9, 10]);
        assert_eq!(lines.count(), 4);
        assert_eq!([0, 3, 4, 8, 9, 10, 99].map(|c| lines.at(c)), [0, 0, 1, 1, 2, 3, 3]);
        assert_eq!((lines.start(2), lines.start(4)), (Some(9), None));
        // The line after the last break is there, even though it is empty.
        assert_eq!(Lines::new("a\n").starts, [0, 2]);
        assert_eq!(Lines::new("").starts, [0]);
    }

    /// Makes many changes and compares with counting again from nothing.
    #[test]
    fn changes_keep_it_right() {
        let mut seed = 3_u32;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 16) as usize % n
        };
        let pieces = ["", "a", "\n", "x\ny", "\n\n", "long line", "\r\n"];
        let mut text = String::from("one\ntwo\nthree");
        let mut lines = Lines::new(&text);
        for _ in 0..5000 {
            let at = next(text.len() + 1);
            let removed = next((text.len() - at).min(6) + 1);
            let inserted = pieces[next(pieces.len())];
            text.replace_range(at..at + removed, inserted);
            lines.change(at, removed, inserted);
            assert_eq!(lines, Lines::new(&text), "{text:?}");
        }
    }
}
