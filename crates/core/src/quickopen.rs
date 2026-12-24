//! Finds files in a folder by a few letters of their name.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use ignore::WalkBuilder;

/// Stops here in a folder with more files than anyone looks through.
pub const MAX_FILES: usize = 200_000;

/// Folders full of files that nobody opens by hand.
const HEAVY: &[&str] = &[".git", "node_modules", "target", ".venv", "venv", "__pycache__", ".build", "DerivedData"];

/// Goes through everything under `root` except what git ignores.
pub(crate) fn walk(root: &Path) -> WalkBuilder {
    let mut walk = WalkBuilder::new(root);
    walk.hidden(false)
        .require_git(false)
        .follow_links(false)
        .filter_entry(|e| !e.file_name().to_str().is_some_and(|n| HEAVY.contains(&n) || n == ".DS_Store"));
    walk
}

/// Lists the files under `root`, relative to it, without those that git
/// ignores. Ends early, with nothing, once `stop` is set.
pub fn list_files(root: &Path, stop: &AtomicBool) -> Vec<String> {
    let mut files = Vec::new();
    for entry in walk(root).build().flatten() {
        if stop.load(Ordering::Relaxed) {
            return Vec::new();
        }
        if entry.file_type().is_some_and(|t| t.is_file())
            && let Some(path) = entry.path().strip_prefix(root).ok().and_then(Path::to_str)
        {
            files.push(path.to_owned());
            if files.len() == MAX_FILES {
                break;
            }
        }
    }
    files.sort_unstable();
    files
}

/// The best `limit` matches for `query`, best first, as places in `files`.
pub fn rank(query: &str, files: &[String], limit: usize) -> Vec<usize> {
    let query: String = query.to_lowercase().split_whitespace().collect();
    let mut found: Vec<(i32, usize)> = Vec::new();
    let mut lower = String::new();
    for (i, file) in files.iter().enumerate() {
        lower.clear();
        lower.extend(file.chars().flat_map(char::to_lowercase));
        if let Some(score) = score(&query, &lower) {
            found.push((-score, i));
        }
    }
    // Only the best few need to be in order.
    if found.len() > limit {
        found.select_nth_unstable(limit);
        found.truncate(limit);
    }
    found.sort_unstable();
    found.into_iter().map(|(_, i)| i).collect()
}

/// How well a path matches. A match in the file name always beats one that
/// needs the folders, and among equals the shorter path wins.
fn score(query: &str, path: &str) -> Option<i32> {
    let name = &path[path.rfind('/').map_or(0, |i| i + 1)..];
    let length = path.len().min(400) as i32;
    if let Some(at) = name.find(query) {
        let starts_word = at == 0 || !name[..at].ends_with(char::is_alphanumeric);
        return Some(if at == 0 { 6000 } else if starts_word { 5000 } else { 4000 } - length);
    }
    let gaps = |text| gaps(query, text).map(|g| g.min(400) as i32);
    if let Some(gaps) = gaps(name) {
        return Some(3000 - gaps - length);
    }
    if path.contains(query) {
        return Some(2000 - length);
    }
    gaps(path).map(|gaps| 1000 - gaps - length)
}

/// Letters skipped between those of `query`, if they all appear in order.
fn gaps(query: &str, text: &str) -> Option<usize> {
    let mut rest = text;
    let mut skipped = 0;
    for (i, c) in query.chars().enumerate() {
        let at = rest.find(c)?;
        if i > 0 {
            skipped += at;
        }
        rest = &rest[at + c.len_utf8()..];
    }
    Some(skipped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn best<'a>(query: &str, files: &[&'a str]) -> Vec<&'a str> {
        let owned: Vec<String> = files.iter().map(|f| (*f).to_owned()).collect();
        rank(query, &owned, 10).into_iter().map(|i| files[i]).collect()
    }

    #[test]
    fn skips_ignored_and_heavy_folders() {
        let dir = std::env::temp_dir().join(format!("peekabyte-quickopen-{}", std::process::id()));
        for (path, text) in [("a.md", ""), ("node_modules/x.md", ""), ("target/y.md", ""), (".git/z", ""), (".gitignore", "skip/"), ("skip/s.md", ""), ("d/e/f.md", "")] {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        std::os::unix::fs::symlink(&dir, dir.join("loop")).unwrap();
        assert_eq!(list_files(&dir, &AtomicBool::new(false)), [".gitignore", "a.md", "d/e/f.md"]);
        assert!(list_files(&dir, &AtomicBool::new(true)).is_empty());
        assert!(list_files(&dir.join("gone"), &AtomicBool::new(false)).is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn file_name_matches_beat_folder_matches() {
        assert_eq!(best("plan", &["plan/readme.md", "docs/plan.md", "docs/other.md"]), ["docs/plan.md", "plan/readme.md"]);
        assert_eq!(best("plan", &["a/myplan.md", "a/my-plan.md", "a/planning.md"]), ["a/planning.md", "a/my-plan.md", "a/myplan.md"]);
    }

    #[test]
    fn letters_match_in_order_ignoring_case() {
        assert_eq!(best("RDM", &["readme.md", "mdr.txt"]), ["readme.md"]);
        assert_eq!(best("docs pl", &["docs/plan.md", "plan.md"]), ["docs/plan.md"]);
        assert_eq!(best("\u{c9}T", &["\u{e9}t\u{e9}.md"]), ["\u{e9}t\u{e9}.md"]);
    }

    #[test]
    fn limits_and_empty_queries() {
        let files: Vec<String> = (0..1000).map(|i| format!("{i}.md")).collect();
        assert_eq!(rank("", &files, 3), [0, 1, 2]);
        assert_eq!(rank("7", &files, 2), [7, 70]);
        assert!(rank("7", &files, 0).is_empty());
    }
}
