//! The text of a PDF page: which letter is where, and what was found in it.

use std::ops::Range;

/// Left, top, right and bottom, in points from the top left of an upright page.
pub type Area = [f32; 4];

/// The letters of one page. They are counted in UTF-16 units, as macOS does.
#[derive(Debug, Default)]
pub struct PageText {
    units: Vec<u16>,
    areas: Vec<Area>,
}

impl PageText {
    /// `areas` has one entry for each unit.
    pub fn new(units: Vec<u16>, areas: Vec<Area>) -> Self {
        debug_assert_eq!(units.len(), areas.len());
        Self { units, areas }
    }

    pub fn len(&self) -> usize {
        self.units.len()
    }

    pub fn is_empty(&self) -> bool {
        self.units.is_empty()
    }

    /// The letters that can be seen.
    fn visible(&self, range: Range<usize>) -> impl Iterator<Item = (usize, Area)> {
        let has_area = |a: &Area| a[2] > a[0] && a[3] > a[1];
        range.map(|i| (i, self.areas[i])).filter(move |(i, a)| !is_break(self.units[*i]) && has_area(a))
    }

    /// The letter closest to a point. One further away in the same line is closer
    /// than one in the line above, but not than one in the same column.
    fn nearest(&self, x: f32, y: f32) -> Option<(usize, Area)> {
        let distance = |[left, top, right, bottom]: Area| {
            let aside = (left - x).max(x - right).max(0.0);
            let away = (top - y).max(y - bottom).max(0.0);
            // Lines reach into the space between them.
            let beyond = (away - (bottom - top) / 4.0).max(0.0);
            aside + 10.0 * away + 50.0 * beyond
        };
        self.visible(0..self.len()).min_by(|a, b| distance(a.1).total_cmp(&distance(b.1)))
    }

    /// The gap between two letters that is closest to a point.
    pub fn caret(&self, x: f32, y: f32) -> usize {
        self.nearest(x, y).map_or(0, |(i, [left, _, right, _])| if x > (left + right) / 2.0 { i + 1 } else { i })
    }

    /// The part around a letter where `belongs` is true.
    fn around(&self, at: usize, belongs: impl Fn(usize) -> bool) -> Range<usize> {
        let start = (0..at).rev().take_while(|i| belongs(*i)).last().unwrap_or(at);
        start..(at + 1..self.len()).take_while(|i| belongs(*i)).last().unwrap_or(at) + 1
    }

    /// The word closest to a point. Between words, the space there.
    pub fn word(&self, x: f32, y: f32) -> Range<usize> {
        let Some((at, _)) = self.nearest(x, y) else { return 0..0 };
        let is_letter = |i: usize| self.units.get(i).is_some_and(|u| is_letter(*u));
        let is_in_word = |i: usize| {
            // As in "it's".
            let joins = matches!(self.units[i], 0x27 | 0x2019) && i > 0 && is_letter(i - 1) && is_letter(i + 1);
            is_letter(i) || joins
        };
        let is_space = |i: usize| char::from_u32(self.units[i].into()).is_some_and(|c| c.is_whitespace() && !is_break(self.units[i]));
        if is_in_word(at) {
            self.around(at, is_in_word)
        } else if is_space(at) {
            self.around(at, is_space)
        } else {
            at..at + 1
        }
    }

    /// The line closest to a point.
    pub fn line(&self, x: f32, y: f32) -> Range<usize> {
        self.nearest(x, y).map_or(0..0, |(at, _)| self.around(at, |i| !is_break(self.units[i])))
    }

    /// What there is of a range.
    fn clamp(&self, range: Range<usize>) -> Range<usize> {
        let end = range.end.min(self.len());
        range.start.min(end)..end
    }

    /// The areas that cover some letters, one for each line or part of a line.
    pub fn pieces(&self, range: Range<usize>) -> Vec<Area> {
        let mut pieces: Vec<Area> = Vec::new();
        for (_, [left, top, right, bottom]) in self.visible(self.clamp(range)) {
            if let Some(last) = pieces.last_mut() {
                let height = (bottom - top).min(last[3] - last[1]);
                let is_beside = bottom.min(last[3]) - top.max(last[1]) > height / 2.0;
                // Text can also run to the left.
                let gap = (left - last[2]).max(last[0] - right);
                if is_beside && gap < 2.0 * height {
                    *last = [last[0].min(left), last[1].min(top), last[2].max(right), last[3].max(bottom)];
                    continue;
                }
            }
            pieces.push([left, top, right, bottom]);
        }
        pieces
    }

    pub fn text(&self, range: Range<usize>) -> String {
        cut(&self.units, range)
    }
}

/// A piece of text by its place in UTF-16 units, never with half a letter.
pub fn cut(units: &[u16], range: Range<usize>) -> String {
    let mut end = range.end.min(units.len());
    let mut start = range.start.min(end);
    // Letters outside the usual ones take two units.
    let is_second = |i: usize| units.get(i).is_some_and(|u| (0xDC00..0xE000).contains(u));
    if is_second(start) {
        start = start.saturating_sub(1);
    }
    if is_second(end) {
        end += 1;
    }
    String::from_utf16_lossy(&units[start..end])
}

fn is_break(unit: u16) -> bool {
    matches!(unit, 0x0A | 0x0D)
}

fn is_letter(unit: u16) -> bool {
    // Half of a letter counts as one.
    char::from_u32(unit.into()).is_none_or(|c| c.is_alphanumeric() || c == '_')
}

/// A match: its page, counted from 0, and the letters on that page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    pub page: u32,
    pub at: u32,
    pub len: u32,
}

/// Everything found so far, in order, while pages come in one after the other.
#[derive(Debug, Default)]
pub struct Found {
    places: Vec<Place>,
    current: usize,
}

impl Found {
    /// Adds what was found on a page, as start and length. The match at hand
    /// stays the same one.
    pub fn add(&mut self, page: u32, matches: &[(u32, u32)]) {
        let at = self.places.partition_point(|p| p.page < page);
        if at <= self.current && !self.places.is_empty() {
            self.current += matches.len();
        }
        self.places.splice(at..at, matches.iter().map(|(start, len)| Place { page, at: *start, len: *len }));
    }

    /// Goes to the first match at or after a letter. Without one, goes to the very
    /// first and returns false.
    pub fn go_from(&mut self, page: u32, at: u32) -> bool {
        let i = self.places.partition_point(|p| (p.page, p.at) < (page, at));
        let is_there = i < self.places.len();
        self.current = if is_there { i } else { 0 };
        is_there
    }

    /// Goes some matches on or back, and around at the ends.
    pub fn step(&mut self, by: isize) {
        if !self.places.is_empty() {
            self.current = (self.current as isize + by).rem_euclid(self.places.len() as isize) as usize;
        }
    }

    pub fn current(&self) -> Option<Place> {
        self.places.get(self.current).copied()
    }

    /// The number of the match at hand, counted from 1.
    pub fn number(&self) -> usize {
        self.places.len().min(self.current + 1)
    }

    pub fn len(&self) -> usize {
        self.places.len()
    }

    pub fn is_empty(&self) -> bool {
        self.places.is_empty()
    }

    pub fn on_page(&self, page: u32) -> &[Place] {
        let start = self.places.partition_point(|p| p.page < page);
        &self.places[start..start + self.places[start..].partition_point(|p| p.page == page)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lines of text at a left edge and a top. Letters are 10 wide and 20 high.
    fn page(lines: &[(f32, f32, &str)]) -> PageText {
        let (mut units, mut areas) = (Vec::new(), Vec::new());
        for (i, (left, top, text)) in lines.iter().enumerate() {
            if i > 0 {
                // macOS gives a line break the place of the letter before it.
                areas.push(*areas.last().unwrap());
                units.push(u16::from(b'\n'));
            }
            for (i, unit) in text.encode_utf16().enumerate() {
                units.push(unit);
                let left = left + 10.0 * i as f32;
                areas.push([left, *top, left + 10.0, top + 20.0]);
            }
        }
        PageText::new(units, areas)
    }

    #[test]
    fn a_point_is_between_two_letters() {
        let p = page(&[(100.0, 100.0, "hello world"), (100.0, 130.0, "next")]);
        assert_eq!((p.caret(100.0, 110.0), p.caret(104.0, 110.0), p.caret(106.0, 110.0)), (0, 0, 1));
        // Beside a line, above and below everything.
        assert_eq!((p.caret(0.0, 110.0), p.caret(500.0, 110.0)), (0, 11));
        assert_eq!((p.caret(0.0, 135.0), p.caret(500.0, 135.0)), (12, 16));
        assert_eq!((p.caret(0.0, 0.0), p.caret(500.0, 700.0)), (0, 16));
        // Right of a short line, although a letter of the line above is closer.
        assert_eq!(p.caret(205.0, 128.0 + 6.0), 16);
        assert_eq!(page(&[]).caret(5.0, 5.0), 0);
    }

    #[test]
    fn columns_stay_apart() {
        // The lines of the second column are a little lower.
        let p = page(&[(0.0, 100.0, "aaa"), (0.0, 130.0, "bbb"), (300.0, 112.0, "ccc"), (300.0, 142.0, "ddd")]);
        // Between two lines of the second one, at the height of a line of the first.
        assert_eq!(p.caret(300.0, 136.0), 8);
        assert_eq!(p.caret(300.0, 140.0), 12);
        assert_eq!(p.caret(45.0, 120.0), 3);
    }

    #[test]
    fn words_and_lines_are_found_around_a_point() {
        let p = page(&[(0.0, 0.0, "it's a naïve co_op, no?"), (0.0, 30.0, "x")]);
        let word = |x: f32| p.text(p.word(x, 10.0));
        assert_eq!((word(1.0), word(39.0), word(55.0)), ("it's".to_owned(), "it's".to_owned(), "a".to_owned()));
        assert_eq!((word(85.0), word(135.0), word(185.0)), ("naïve".to_owned(), "co_op".to_owned(), ",".to_owned()));
        assert_eq!((word(45.0), word(999.0)), (" ".to_owned(), "?".to_owned()));
        assert_eq!((p.text(p.line(50.0, 10.0)), p.text(p.line(50.0, 40.0))), ("it's a naïve co_op, no?".to_owned(), "x".to_owned()));
        assert_eq!((page(&[]).word(1.0, 1.0), page(&[]).line(1.0, 1.0)), (0..0, 0..0));
    }

    #[test]
    fn a_range_is_covered_line_by_line() {
        let p = page(&[(100.0, 100.0, "hello world"), (100.0, 130.0, "next")]);
        assert_eq!(p.pieces(6..14), [[160.0, 100.0, 210.0, 120.0], [100.0, 130.0, 120.0, 150.0]]);
        assert_eq!((p.pieces(3..3).len(), p.pieces(11..12).len(), p.pieces(90..99).len()), (0, 0, 0));
        // Everything, as `Select All` asks for it.
        assert_eq!(p.pieces(0..usize::MAX).len(), 2);
        // Small letters beside large ones are on the same line. Far apart, as in a
        // table, they are covered on their own.
        let mixed = PageText::new(
            "aBc".encode_utf16().collect(),
            vec![[0.0, 10.0, 5.0, 20.0], [5.0, 2.0, 15.0, 22.0], [200.0, 10.0, 205.0, 20.0]],
        );
        assert_eq!(mixed.pieces(0..3), [[0.0, 2.0, 15.0, 22.0], [200.0, 10.0, 205.0, 20.0]]);
    }

    #[test]
    fn text_is_cut_at_whole_letters() {
        let p = page(&[(0.0, 0.0, "a😀b")]);
        assert_eq!((p.len(), p.text(0..4), p.text(0..999)), (4, "a😀b".to_owned(), "a😀b".to_owned()));
        assert_eq!((p.text(1..2), p.text(2..3)), ("😀".to_owned(), "😀".to_owned()));
        assert_eq!((p.text(5..9), p.text(Range { start: 3, end: 1 })), (String::new(), String::new()));
    }

    #[test]
    fn matches_stay_in_order_while_pages_come_in() {
        let place = |page, at| Place { page, at, len: 2 };
        let mut found = Found::default();
        assert_eq!((found.current(), found.number(), found.go_from(0, 0)), (None, 0, false));
        // Reading starts at the page on show, here the sixth.
        found.add(5, &[(1, 2), (7, 2)]);
        assert!(found.go_from(5, 3));
        assert_eq!((found.current(), found.number()), (Some(place(5, 7)), 2));
        found.add(6, &[(0, 2)]);
        found.add(0, &[(4, 2), (9, 2)]);
        found.add(1, &[]);
        assert_eq!((found.current(), found.number(), found.len()), (Some(place(5, 7)), 4, 5));
        found.step(1);
        assert_eq!(found.current(), Some(place(6, 0)));
        found.step(1);
        assert_eq!((found.current(), found.number()), (Some(place(0, 4)), 1));
        found.step(-1);
        assert_eq!(found.number(), 5);
        assert_eq!((found.on_page(5).len(), found.on_page(1).len(), found.on_page(6)), (2, 0, &[place(6, 0)][..]));
        // Nothing after that: around to the first.
        assert!(!found.go_from(7, 0));
        assert_eq!(found.number(), 1);
    }
}
