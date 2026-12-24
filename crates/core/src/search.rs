//! Finds text in all files of a folder.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use ignore::WalkState;
use memchr::{memchr, memchr_iter, memrchr};

use crate::files::{BOM, MAX_EDIT};
use crate::find::Finder;
use crate::kind::{FileKind, classify};
use crate::quickopen::walk;

/// Longest piece of a line to show, in bytes, and how much of it may come before
/// the match.
const EXCERPT: usize = 240;
const BEFORE: usize = 36;
/// How much of a file is read at once while looking for a first match.
const PIECE: u64 = 128 << 10;

#[derive(Debug, Clone, PartialEq)]
pub struct FileMatches {
    /// Relative to the folder that was searched.
    pub path: String,
    pub matches: Vec<Match>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Match {
    /// Counted from 1.
    pub line: u32,
    /// Where it is in the text of the file, in bytes.
    pub at: u32,
    pub len: u32,
    /// The line around it, without the space at its start, or a part of that.
    pub excerpt: Box<str>,
    /// Where the match is in `excerpt`, in bytes.
    pub hit: Range<u32>,
}

/// Calls `on_file` for each file with matches, from several threads and in no
/// order. Files in `unsaved` are searched as they are there, not as on disk.
/// Stops after `limit` matches, and returns whether it did. Also ends, early and
/// with whatever was found, once `stop` is set.
pub fn search(
    root: &Path,
    query: &str,
    unsaved: &HashMap<PathBuf, String>,
    limit: usize,
    stop: &AtomicBool,
    on_file: &(dyn Fn(FileMatches) + Sync),
) -> bool {
    let Some(finder) = Finder::new(query) else { return false };
    let found = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(8));
    walk(root).threads(threads).build_parallel().run(|| {
        let mut bytes: Vec<u8> = Vec::new();
        let (finder, found) = (&finder, &found);
        Box::new(move |entry| {
            if stop.load(Ordering::Relaxed) || found.load(Ordering::Relaxed) >= limit {
                return WalkState::Quit;
            }
            let Some(entry) = entry.ok().filter(|e| e.file_type().is_some_and(|t| t.is_file())) else { return WalkState::Continue };
            let path = entry.path();
            let own = unsaved.get(path);
            let text = match own {
                Some(text) => Cow::Borrowed(text.as_str()),
                None if read(path, finder, &mut bytes) => decode(&bytes),
                None => return WalkState::Continue,
            };
            let left = limit.saturating_sub(found.load(Ordering::Relaxed));
            let matches = matches(&text, finder, left);
            drop(text);
            // One large file must not keep its size for the rest of the search.
            bytes.shrink_to(2 * PIECE as usize);
            if let Some(path) = path.strip_prefix(root).ok().and_then(Path::to_str).filter(|_| !matches.is_empty()) {
                // Several threads may get here at once, so take only what is left.
                let before = found.fetch_add(matches.len(), Ordering::Relaxed);
                let mut matches = matches;
                matches.truncate(limit.saturating_sub(before));
                if !matches.is_empty() {
                    on_file(FileMatches { path: path.to_owned(), matches });
                }
            }
            WalkState::Continue
        })
    });
    found.load(Ordering::Relaxed) >= limit
}

/// Reads a file if it is text and may have a match. Only one that does is ever
/// in memory as a whole.
fn read(path: &Path, finder: &Finder, bytes: &mut Vec<u8>) -> bool {
    bytes.clear();
    // Pictures and such are known by their name.
    if matches!(classify(path, b"", false), FileKind::Image | FileKind::Pdf | FileKind::External) {
        return false;
    }
    let Ok(file) = File::open(path) else { return false };
    // As much as the app shows of a file.
    let mut file = file.take(MAX_EDIT);
    // The start tells whether it is text.
    if file.by_ref().take(8 << 10).read_to_end(bytes).is_err() || memchr(0, bytes).is_some() {
        return false;
    }
    let mut is_whole = true;
    loop {
        let had = bytes.len();
        let Ok(new) = file.by_ref().take(PIECE).read_to_end(bytes) else { return false };
        if finder.may_be_in(bytes) {
            // The rest, or all of it if some is gone already.
            return if is_whole {
                file.read_to_end(bytes).is_ok()
            } else {
                bytes.clear();
                File::open(path).is_ok_and(|f| f.take(MAX_EDIT).read_to_end(bytes).is_ok())
            };
        }
        if new == 0 {
            return false;
        }
        // The end stays, because a match may go on in the next piece.
        let keep = (had + new).min(finder.longest() - 1);
        bytes.drain(..had + new - keep);
        is_whole = false;
    }
}

/// The text as `files::load` gives it to the app, so that places are the same.
fn decode(bytes: &[u8]) -> Cow<'_, str> {
    match std::str::from_utf8(bytes) {
        Ok(text) if bytes.len() as u64 == MAX_EDIT => Cow::Borrowed(text),
        Ok(text) => Cow::Borrowed(text.strip_prefix(BOM).unwrap_or(text)),
        // The end of a file that is too long can cut through a letter.
        Err(e) if e.error_len().is_none() && bytes.len() as u64 == MAX_EDIT => String::from_utf8_lossy(&bytes[..e.valid_up_to()]),
        Err(_) => String::from_utf8_lossy(bytes),
    }
}

fn matches(text: &str, finder: &Finder, limit: usize) -> Vec<Match> {
    let bytes = text.as_bytes();
    let (mut line, mut counted) = (1, 0);
    let describe = |place: Range<usize>| {
        line += memchr_iter(b'\n', &bytes[counted..place.start]).count() as u32;
        counted = place.start;
        let (excerpt, hit) = excerpt(text, &place);
        Match {
            line,
            at: place.start as u32,
            len: place.len() as u32,
            excerpt: excerpt.into(),
            hit: hit.start as u32..hit.end as u32,
        }
    };
    finder.all(text, limit).into_iter().map(describe).collect()
}

/// A piece of the line around a match that is short enough to show, and where
/// the match is in it.
fn excerpt(text: &str, place: &Range<usize>) -> (String, Range<usize>) {
    let bytes = text.as_bytes();
    // No further than needed, because a line can be megabytes long.
    let from = floor(text, place.start.saturating_sub(4 * EXCERPT));
    let to = floor(text, (place.end + EXCERPT).min(text.len()));
    let line_start = memrchr(b'\n', &bytes[from..place.start]).map_or(from, |i| from + i + 1);
    let line_end = memchr(b'\n', &bytes[place.end..to]).map_or(to, |i| place.end + i);
    let indent = text[line_start..place.start].len() - text[line_start..place.start].trim_start().len();
    let start = line_start + indent;
    let is_cut = place.start - start > BEFORE || (start == from && from > 0 && bytes[from - 1] != b'\n');
    let start = if is_cut { floor(text, place.start - BEFORE.min(place.start - start)) } else { start };
    let end = floor(text, line_end.min(start + EXCERPT)).max(place.end);
    let mark = if is_cut { "\u{2026}" } else { "" };
    // Tabs would leave wide holes in a narrow list.
    let piece = text[start..end].trim_end().replace(['\t', '\r', '\n'], " ");
    let hit = place.start - start + mark.len()..(place.end - start).min(piece.len()) + mark.len();
    (format!("{mark}{piece}"), hit)
}

/// The start of the letter that `at` is in.
fn floor(text: &str, at: usize) -> usize {
    (0..=at).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicU32;

    struct Folder(PathBuf);

    impl Folder {
        fn new(files: &[(&str, &[u8])]) -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let name = format!("peekabyte-search-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
            let dir = std::env::temp_dir().join(name);
            for (path, bytes) in files {
                fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
                fs::write(dir.join(path), bytes).unwrap();
            }
            Self(dir)
        }

        fn search(&self, query: &str) -> Vec<FileMatches> {
            self.search_with(query, &HashMap::new(), 1000).0
        }

        fn search_with(&self, query: &str, unsaved: &HashMap<PathBuf, String>, limit: usize) -> (Vec<FileMatches>, bool) {
            let found = Mutex::new(Vec::new());
            let is_cut = search(&self.0, query, unsaved, limit, &AtomicBool::new(false), &|f| found.lock().unwrap().push(f));
            let mut found = found.into_inner().unwrap();
            found.sort_by(|a, b| a.path.cmp(&b.path));
            (found, is_cut)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn paths(found: &[FileMatches]) -> Vec<&str> {
        found.iter().map(|f| f.path.as_str()).collect()
    }

    #[test]
    fn finds_every_match_in_every_folder() {
        let folder = Folder::new(&[
            ("a.md", b"# Title\n\nThe Harbor\r\n\n  another harbor, harbor\n"),
            ("deep/er/b.rs", b"harbor"),
            ("c.txt", b"nothing"),
        ]);
        let found = folder.search("harbor");
        assert_eq!(paths(&found), ["a.md", "deep/er/b.rs"]);
        let brief: Vec<_> = found[0].matches.iter().map(|m| (m.line, m.at, &m.excerpt[m.hit.start as usize..m.hit.end as usize], &*m.excerpt)).collect();
        assert_eq!(brief, [(3, 13, "Harbor", "The Harbor"), (5, 32, "harbor", "another harbor, harbor"), (5, 40, "harbor", "another harbor, harbor")]);
        assert!(folder.search("").is_empty());
    }

    #[test]
    fn leaves_out_what_nobody_wants_to_search() {
        let folder = Folder::new(&[
            (".gitignore", b"out\n"),
            ("out/a.txt", b"needle"),
            (".git/config", b"needle"),
            ("node_modules/x.js", b"needle"),
            ("program", b"\x7fELF\0\0needle"),
            ("photo.png", b"needle"),
            (".env.example", b"needle"),
            ("a.txt", b"needle"),
        ]);
        assert_eq!(paths(&folder.search("needle")), [".env.example", "a.txt"]);
    }

    #[test]
    fn places_are_those_in_the_text_the_app_shows() {
        let folder = Folder::new(&[("bom.txt", b"\xef\xbb\xbfab needle"), ("latin.txt", b"caf\xe9 needle"), ("utf.txt", "é 😀 needle".as_bytes())]);
        for file in folder.search("needle") {
            let text = match crate::files::load(&folder.0.join(&file.path)).unwrap() {
                crate::files::Loaded::Editable { text, .. } | crate::files::Loaded::ReadOnly { text, .. } => text,
            };
            let m = &file.matches[0];
            assert_eq!(&text[m.at as usize..(m.at + m.len) as usize], "needle", "{}", file.path);
        }
    }

    #[test]
    fn unsaved_text_counts_instead_of_the_file() {
        let folder = Folder::new(&[("a.txt", b"old words"), ("b.txt", b"old words")]);
        let unsaved = HashMap::from([(folder.0.join("a.txt"), "new words".to_owned())]);
        assert_eq!(paths(&folder.search_with("old", &unsaved, 10).0), ["b.txt"]);
        assert_eq!(paths(&folder.search_with("new", &unsaved, 10).0), ["a.txt"]);
    }

    #[test]
    fn stops_at_the_limit_or_when_told() {
        let text = "x\n".repeat(100);
        let files: Vec<_> = (0..20).map(|i| (format!("{i}.txt"), text.as_bytes())).collect();
        let folder = Folder::new(&files.iter().map(|(n, t)| (n.as_str(), *t)).collect::<Vec<_>>());
        let (found, is_cut) = folder.search_with("x", &HashMap::new(), 250);
        assert_eq!((found.iter().map(|f| f.matches.len()).sum::<usize>(), is_cut), (250, true));
        assert!(!folder.search_with("x", &HashMap::new(), 5000).1);
        let count = AtomicUsize::new(0);
        search(&folder.0, "x", &HashMap::new(), 5000, &AtomicBool::new(true), &|_| { count.fetch_add(1, Ordering::Relaxed); });
        assert_eq!(count.into_inner(), 0);
    }

    #[test]
    fn long_lines_are_cut_around_the_match() {
        let cut = |text: &str| {
            let place = Finder::new("needle").unwrap().all(text, 1).remove(0);
            let (line, hit) = excerpt(text, &place);
            assert_eq!(&line[hit], "needle", "{line}");
            assert!(line.len() <= EXCERPT + 8, "{}", line.len());
            line
        };
        assert_eq!(cut("\t\tlet needle\t= 1;\r\nnext"), "let needle = 1;");
        assert!(cut(&format!("{}needle{}", "é".repeat(5000), "ü".repeat(5000))).starts_with('\u{2026}'));
        assert!(cut(&format!("{} needle", " ".repeat(2000))).ends_with("needle"));
        assert_eq!(cut("needle"), "needle");
        assert_eq!(cut("before\n\nneedle\nafter"), "needle");
        cut(&format!("{}\nneedle{}", "a".repeat(9000), "b".repeat(9000)));
    }

    #[test]
    fn large_files_are_searched_to_the_end() {
        let mut large = "all work and no play\n".repeat(20_000).into_bytes();
        let end = large.len();
        for at in [0, 5000, 8 << 10, (8 << 10) - 3, (8 << 10) + PIECE as usize - 2, (8 << 10) + 2 * PIECE as usize - 5, end - 6] {
            let mut bytes = large.clone();
            bytes[at..at + 6].copy_from_slice(b"needle");
            let folder = Folder::new(&[("a.txt", &bytes)]);
            assert_eq!(folder.search("needle")[0].matches[0].at as usize, at);
        }
        large.extend("né dle".as_bytes());
        assert_eq!(Folder::new(&[("a.txt", &large)]).search("NÉ D")[0].matches[0].at as usize, end);
    }

    #[test]
    fn a_letter_cut_at_the_size_limit_does_no_harm() {
        let mut text = "a".repeat(MAX_EDIT as usize - 1);
        text += "é needle";
        text.replace_range(0..6, "needle");
        let folder = Folder::new(&[("big.txt", text.as_bytes())]);
        let found = folder.search("needle");
        // Only what the app shows of it is searched.
        assert_eq!((found[0].matches.len(), found[0].matches[0].at), (1, 0));
    }
}
