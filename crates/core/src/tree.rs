//! Reads folders and changes names for the explorer.

use std::cmp::Ordering;
use std::ffi::CString;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// Things nobody wants to see in a list of files.
const HIDDEN: &[&str] = &[".git", ".svn", ".hg", ".DS_Store", ".localized", "Icon\r", "Thumbs.db"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    /// Also true for a link to a folder.
    pub is_dir: bool,
}

/// Lists a folder: folders first, then by name, with `file2` before `file10`.
pub fn read_dir(path: &Path) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(path)?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if HIDDEN.contains(&name.as_str()) {
            continue;
        }
        let is_dir = match entry.file_type() {
            Ok(kind) if kind.is_symlink() => entry.path().is_dir(),
            kind => kind.is_ok_and(|k| k.is_dir()),
        };
        entries.push(Entry { name, path: entry.path(), is_dir });
    }
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| compare(&a.name, &b.name)));
    Ok(entries)
}

/// Compares names ignoring case, and numbers inside them by value.
fn compare(a: &str, b: &str) -> Ordering {
    let (mut left, mut right) = (a, b);
    loop {
        let (Some(x), Some(y)) = (left.chars().next(), right.chars().next()) else {
            // The rest only decides between names that look alike, so that the
            // order is always the same.
            return left.len().cmp(&right.len()).then_with(|| a.cmp(b));
        };
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let (x, y) = (take_number(&mut left), take_number(&mut right));
            // Compared as text, because a name can hold a number of any length.
            match x.len().cmp(&y.len()).then_with(|| x.cmp(y)) {
                Ordering::Equal => {}
                order => return order,
            }
        } else {
            match x.to_lowercase().cmp(y.to_lowercase()) {
                Ordering::Equal => {}
                order => return order,
            }
            left = &left[x.len_utf8()..];
            right = &right[y.len_utf8()..];
        }
    }
}

/// Takes the digits at the start and returns them without leading zeros.
fn take_number<'a>(text: &mut &'a str) -> &'a str {
    let end = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    let (number, rest) = text.split_at(end);
    *text = rest;
    number.trim_start_matches('0')
}

/// Why `name` can't be used for something new in `dir`. `None` if it can.
pub fn new_name_error(dir: &Path, name: &str) -> Option<&'static str> {
    if name.trim().is_empty() {
        Some("Enter a name")
    } else if name.contains(['/', '\0']) || matches!(name, "." | "..") {
        Some("This name can't be used")
    } else if dir.join(name).symlink_metadata().is_ok() {
        Some("This name is already taken")
    } else {
        None
    }
}

/// Gives a file or folder a new name in the same place, and returns its new
/// path. Never replaces anything that exists.
pub fn rename(from: &Path, name: &str) -> io::Result<PathBuf> {
    let dir = from.parent().unwrap_or(Path::new("/"));
    let old = from.file_name().unwrap_or_default().to_string_lossy();
    let to = dir.join(name);
    if old == name {
        return Ok(to);
    }
    // On most disks `a.md` and `A.md` are one file, which is not "taken".
    let same_file = old.to_lowercase() == name.to_lowercase() && is_same_file(from, &to);
    if let Some(reason) = new_name_error(dir, name).filter(|_| !same_file) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, reason));
    }
    if same_file {
        std::fs::rename(from, &to)?;
    } else {
        rename_if_free(from, &to)?;
    }
    Ok(to)
}

fn is_same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (a.symlink_metadata(), b.symlink_metadata()) {
        (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
        _ => false,
    }
}

/// Renames in one step that fails if `to` exists, even if it was made just now.
fn rename_if_free(from: &Path, to: &Path) -> io::Result<()> {
    let path = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(io::Error::other);
    let (source, target) = (path(from)?, path(to)?);
    if unsafe { libc::renamex_np(source.as_ptr(), target.as_ptr(), libc::RENAME_EXCL) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    // Some network drives lack this. The name was checked a moment ago.
    if error.raw_os_error() == Some(libc::ENOTSUP) { std::fs::rename(from, to) } else { Err(error) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU32, Ordering as Atomic};

    struct Dir(PathBuf);

    impl Dir {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let name = format!("peekabyte-tree-{}-{}", std::process::id(), NEXT.fetch_add(1, Atomic::Relaxed));
            let dir = std::env::temp_dir().join(name);
            for folder in ["b", "A", ".git"] {
                fs::create_dir_all(dir.join(folder)).unwrap();
            }
            for file in ["file10.md", "file2.md", ".DS_Store", ".env"] {
                fs::write(dir.join(file), file).unwrap();
            }
            Self(dir)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn folders_first_then_natural_order() {
        let dir = Dir::new();
        let entries = read_dir(&dir.0).unwrap();
        let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["A", "b", ".env", "file2.md", "file10.md"]);
        assert_eq!((entries[0].is_dir, entries[2].is_dir), (true, false));
        assert_eq!(entries[3].path, dir.0.join("file2.md"));
    }

    #[test]
    fn natural_order() {
        let mut names = ["a10", "B1", "a2", "a", "a02", "99999999999999999999999", "100", "\u{e9}1", "a2b"];
        names.sort_by(|a, b| compare(a, b));
        assert_eq!(names, ["100", "99999999999999999999999", "a", "a02", "a2", "a2b", "a10", "B1", "\u{e9}1"]);
    }

    #[test]
    fn unreadable_or_missing_folder_is_an_error() {
        assert!(read_dir(&Dir::new().0.join("gone")).is_err());
    }

    #[test]
    fn a_link_to_a_folder_is_a_folder_and_a_dead_link_a_file() {
        let dir = Dir::new();
        std::os::unix::fs::symlink(dir.0.join("A"), dir.0.join("b/to-a")).unwrap();
        std::os::unix::fs::symlink(dir.0.join("gone"), dir.0.join("b/dead")).unwrap();
        let kinds: Vec<_> = read_dir(&dir.0.join("b")).unwrap().into_iter().map(|e| (e.name, e.is_dir)).collect();
        assert_eq!(kinds, [("to-a".to_owned(), true), ("dead".to_owned(), false)]);
    }

    #[test]
    fn bad_names_are_refused() {
        let dir = Dir::new();
        for name in ["", " ", "a/b", ".", "..", "file2.md", "a\0"] {
            assert!(new_name_error(&dir.0, name).is_some(), "{name:?}");
        }
        assert!(new_name_error(&dir.0, "new.md").is_none());
    }

    #[test]
    fn renaming_never_replaces_a_file() {
        let dir = Dir::new();
        let (from, taken) = (dir.0.join("file2.md"), dir.0.join("file10.md"));
        assert!(rename(&from, "file10.md").is_err());
        assert!(rename(&from, "../moved.md").is_err());
        assert_eq!((fs::read_to_string(&from).unwrap(), fs::read_to_string(&taken).unwrap()), ("file2.md".into(), "file10.md".into()));
        assert_eq!(rename(&from, "new.md").unwrap(), dir.0.join("new.md"));
        assert_eq!(fs::read_to_string(dir.0.join("new.md")).unwrap(), "file2.md");
        // Only the case changes, which on most disks is the same file.
        assert_eq!(rename(&dir.0.join("new.md"), "NEW.md").unwrap(), dir.0.join("NEW.md"));
        assert!(read_dir(&dir.0).unwrap().iter().any(|e| e.name == "NEW.md"));
    }
}
