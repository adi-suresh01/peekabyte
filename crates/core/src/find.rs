//! Finds text, whether letters are upper or lower case.

use std::ops::Range;

use memchr::memchr2;

use crate::text::utf16_len;

/// Looks for one query in many texts.
pub struct Finder {
    /// In lower case.
    query: String,
}

impl Finder {
    /// `None` for an empty query, which would be everywhere.
    pub fn new(query: &str) -> Option<Self> {
        let query: String = query.chars().flat_map(char::to_lowercase).collect();
        (!query.is_empty()).then_some(Self { query })
    }

    /// The first `limit` places in `text`, in bytes. They never overlap.
    pub fn all(&self, text: &str, limit: usize) -> Vec<Range<usize>> {
        if self.query.is_ascii() { self.ascii(text.as_bytes(), limit) } else { self.any(text, limit) }
    }

    /// Quickly rules out most texts, before anything is known about them.
    pub fn may_be_in(&self, bytes: &[u8]) -> bool {
        !self.query.is_ascii() || !self.ascii(bytes, 1).is_empty()
    }

    /// The most bytes a match can have, if `may_be_in` can tell.
    pub fn longest(&self) -> usize {
        self.query.len()
    }

    /// Jumps from one appearance of the query's rarest letter to the next.
    fn ascii(&self, text: &[u8], limit: usize) -> Vec<Range<usize>> {
        let query = self.query.as_bytes();
        let rarest = (0..query.len()).min_by_key(|i| how_common(query[*i])).unwrap_or(0);
        let (lower, upper) = (query[rarest], query[rarest].to_ascii_uppercase());
        let mut found = Vec::new();
        // Where the rarest letter may be next, and the end of the last match.
        let (mut at, mut end) = (rarest, 0);
        while found.len() < limit
            && let Some(i) = text.get(at..).and_then(|rest| memchr2(lower, upper, rest))
        {
            let start = at + i - rarest;
            at += i + 1;
            if start >= end && text.get(start..start + query.len()).is_some_and(|t| t.eq_ignore_ascii_case(query)) {
                end = start + query.len();
                found.push(start..end);
                at = end + rarest;
            }
        }
        found
    }

    /// The same for a query with other letters than the English ones.
    fn any(&self, text: &str, limit: usize) -> Vec<Range<usize>> {
        let Some(first) = self.query.chars().next() else { return Vec::new() };
        let mut found: Vec<Range<usize>> = Vec::new();
        let mut at = 0;
        while found.len() < limit {
            // Most letters are English and can be told apart by one byte.
            let may_start = |b: &u8| if b.is_ascii() { b.eq_ignore_ascii_case(&(first as u8)) && first.is_ascii() } else { text_starts(*b) };
            let Some(skip) = text.as_bytes()[at..].iter().position(may_start) else { break };
            at += skip;
            match self.length_at(&text[at..]) {
                Some(len) => {
                    found.push(at..at + len);
                    at += len;
                }
                None => at += text[at..].chars().next().map_or(1, char::len_utf8),
            }
        }
        found
    }

    /// Length of the match at the start of `text`, if there is one. It can differ
    /// from that of the query, because some letters change their length.
    fn length_at(&self, text: &str) -> Option<usize> {
        let mut wanted = self.query.chars();
        for (at, c) in text.char_indices() {
            if wanted.as_str().is_empty() {
                return Some(at);
            }
            for c in c.to_lowercase() {
                if wanted.next() != Some(c) {
                    return None;
                }
            }
        }
        wanted.as_str().is_empty().then_some(text.len())
    }
}

/// Whether a byte is the first of a letter that has several.
fn text_starts(byte: u8) -> bool {
    byte >= 0xC0
}

/// Roughly how often a letter appears. Only the order matters.
fn how_common(letter: u8) -> usize {
    b"zqxjkvbpygfwmucldrhsnioate ".iter().position(|l| *l == letter).map_or(0, |i| i + 1)
}

/// Turns sorted places in bytes into start and length in UTF-16 units, which is
/// how macOS counts.
pub fn in_utf16(text: &str, places: &[Range<usize>]) -> Vec<(u32, u32)> {
    let (mut byte, mut unit) = (0, 0);
    let mut count = |to: usize| {
        unit += utf16_len(&text[byte..to]);
        byte = to;
        unit as u32
    };
    places.iter().map(|p| (count(p.start), count(p.end))).map(|(start, end)| (start, end - start)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn found(text: &str, query: &str) -> Vec<String> {
        let finder = Finder::new(query).unwrap();
        finder.all(text, usize::MAX).into_iter().map(|r| format!("{}:{}", r.start, &text[r.clone()])).collect()
    }

    #[test]
    fn case_does_not_matter() {
        assert_eq!(found("Wisp wisp WISP whisper", "wIsp"), ["0:Wisp", "5:wisp", "10:WISP"]);
        assert_eq!(found("a-B_c 1.5", "b_C 1"), ["2:B_c 1"]);
        assert_eq!(found("nothing here", "x"), Vec::<String>::new());
        assert_eq!(found("", "x"), Vec::<String>::new());
        assert_eq!(found("short", "much longer than that"), Vec::<String>::new());
        assert!(Finder::new("").is_none());
    }

    #[test]
    fn letters_beyond_english_are_matched_too() {
        assert_eq!(found("Über ÜBER uber", "über"), ["0:Über", "6:ÜBER"]);
        assert_eq!(found("ПРИВЕТ, привет", "Привет").len(), 2);
        assert_eq!(found("na\u{ef}ve 😀 smile", "😀 S"), ["7:😀 s"]);
        // Nothing may be cut in the middle of a letter.
        assert_eq!(found("日本語", "本"), ["3:本"]);
        // This letter becomes two in lower case.
        assert_eq!(found("İstanbul", "i\u{307}s"), ["0:İs"]);
        assert_eq!(found("xİ", "xi"), Vec::<String>::new());
        // An English query in a text with other letters.
        assert_eq!(found("é é cafe É CAFE", "cafe"), ["6:cafe", "14:CAFE"]);
    }

    #[test]
    fn places_do_not_overlap_and_can_be_limited() {
        assert_eq!(found("aaaaa", "aa"), ["0:aa", "2:aa"]);
        assert_eq!(Finder::new("a").unwrap().all("aaaaa", 3).len(), 3);
        // The rarest letter is in the middle, close to both ends of the text.
        assert_eq!(found("eqe", "eqe"), ["0:eqe"]);
        assert_eq!(found("qe eqe q", "eqe"), ["3:eqe"]);
    }

    /// Compares with the obvious way, for many short texts of few letters.
    #[test]
    fn agrees_with_a_plain_search() {
        let letters = ['a', 'B', 'b', 'é', 'É', ' ', 'q'];
        let mut seed = 7_u32;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 16) as usize % n
        };
        for _ in 0..20_000 {
            let text: String = (0..next(12)).map(|_| letters[next(7)]).collect();
            let query: String = (0..next(3) + 1).map(|_| letters[next(7)]).collect();
            // These letters keep their length in lower case.
            let (lower, wanted) = (text.to_lowercase(), query.to_lowercase());
            let mut expected = Vec::new();
            let mut at = 0;
            while let Some(i) = lower[at..].find(&wanted) {
                expected.push(at + i..at + i + wanted.len());
                at += i + wanted.len();
            }
            assert_eq!(Finder::new(&query).unwrap().all(&text, usize::MAX), expected, "{query:?} in {text:?}");
        }
    }

    #[test]
    fn places_count_as_macos_does() {
        let text = "é😀x Y x";
        let places = Finder::new("x").unwrap().all(text, usize::MAX);
        assert_eq!(in_utf16(text, &places), [(3, 1), (7, 1)]);
        assert_eq!(in_utf16("ab ab", &[0..2, 3..5]), [(0, 2), (3, 2)]);
        assert_eq!(in_utf16("x", &[]), []);
    }

    #[test]
    fn five_megabytes_take_no_noticeable_time() {
        let text = "The quick brown fox jumps over the lazy dog, again and again.\n".repeat(80_000);
        for query in ["zebra", "e", "again and against", "é"] {
            let find = |_| {
                let started = Instant::now();
                let _ = Finder::new(query).unwrap().all(&text, 20_000);
                started.elapsed()
            };
            // The fastest of three, because a busy computer slows down any of them.
            let took = (0..3).map(find).min().unwrap();
            // Generous, because tests are not built to be fast.
            assert!(took < Duration::from_millis(600), "{query}: {took:?}");
        }
    }
}
