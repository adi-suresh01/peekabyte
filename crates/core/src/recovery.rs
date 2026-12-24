//! Copies of unsaved edits, kept outside the project until they are saved.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::files::{FileStamp, write_private};

/// Unsaved text, and what is needed to go on editing it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recovered {
    pub path: PathBuf,
    /// The file on disk when the edits began, to notice if it changed since.
    pub base: FileStamp,
    pub crlf: bool,
    pub bom: bool,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct RecoveryStore {
    dir: PathBuf,
}

impl RecoveryStore {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// Keeps a copy, in place of an earlier one for the same file.
    pub fn write(&self, copy: &Recovered) -> io::Result<()> {
        write_private(&self.file(&copy.path), &serde_json::to_vec(copy)?)
    }

    pub fn remove(&self, path: &Path) -> io::Result<()> {
        match fs::remove_file(self.file(path)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// Every copy that can be read, in order of path.
    pub fn load_all(&self) -> Vec<Recovered> {
        let Ok(entries) = fs::read_dir(&self.dir) else { return Vec::new() };
        let files = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "json"));
        let mut copies: Vec<Recovered> =
            files.filter_map(|p| serde_json::from_slice(&fs::read(p).ok()?).ok()).collect();
        copies.sort_by(|a, b| a.path.cmp(&b.path));
        copies
    }

    fn file(&self, path: &Path) -> PathBuf {
        let name = FileStamp::of(path.as_os_str().as_encoded_bytes());
        self.dir.join(format!("{:016x}-{}.json", name.hash, name.len))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const BASE: FileStamp = FileStamp { len: 3, hash: u64::MAX };

    fn store(name: &str) -> RecoveryStore {
        let dir = std::env::temp_dir().join(format!("peekabyte-recovery-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        RecoveryStore::new(dir)
    }

    fn copy(path: &str, text: &str) -> Recovered {
        Recovered { path: path.into(), base: BASE, crlf: true, bom: false, text: text.into() }
    }

    #[test]
    fn copies_come_back_and_can_be_removed() {
        let store = store("round");
        assert_eq!(store.load_all(), []);
        store.write(&copy("/x/a.md", "one")).unwrap();
        store.write(&copy("/x/b.md", "\u{1F600}\r\n\"\0")).unwrap();
        store.write(&copy("/x/a.md", "two")).unwrap();
        assert_eq!(store.load_all(), [copy("/x/a.md", "two"), copy("/x/b.md", "\u{1F600}\r\n\"\0")]);
        store.remove(Path::new("/x/a.md")).unwrap();
        store.remove(Path::new("/x/a.md")).unwrap();
        assert_eq!(store.load_all(), [copy("/x/b.md", "\u{1F600}\r\n\"\0")]);
        // Only the user may read what they were writing.
        assert_eq!(store.dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        fs::remove_dir_all(&store.dir).unwrap();
    }

    #[test]
    fn damaged_copies_are_skipped() {
        let store = store("damaged");
        store.write(&copy("/x/a.md", "one")).unwrap();
        fs::write(store.dir.join("bad.json"), "{\"path\": \"/x").unwrap();
        fs::write(store.dir.join("other.txt"), "x").unwrap();
        assert_eq!(store.load_all(), [copy("/x/a.md", "one")]);
        fs::remove_dir_all(&store.dir).unwrap();
    }
}
