//! Which files were opened, and how they were when someone last looked.
//!
//! Kept in the app's own folder: a list of all files, and next to it a small file for
//! each document with the prints of its parts. No text is stored.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::changes::Prints;
use crate::files::{FileStamp, stamp, write_private};

/// How many files are remembered. The one that was opened first goes first.
const MOST: usize = 1000;
const LIST: &str = "seen.json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeenFile {
    pub path: PathBuf,
    pub stamp: FileStamp,
    /// When the file was last changed, in nanoseconds. A file with the same date and
    /// length does not have to be read. 0 if that is not known.
    pub date: u64,
}

/// How a file is now, compared with how it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Now {
    /// It has this content, and this date.
    Is(FileStamp, u64),
    /// It has the same date and length as before.
    Same,
    Gone,
}

/// Compares a file with how it was. Reads it only if its date or length is different.
pub fn compare(file: &SeenFile) -> Now {
    let Some(info) = fs::metadata(&file.path).ok().filter(|i| i.is_file()) else { return Now::Gone };
    let date = date_of(&info);
    if date != 0 && date == file.date && info.len() == file.stamp.len {
        return Now::Same;
    }
    stamp(&file.path).map_or(Now::Gone, |stamp| Now::Is(stamp, date))
}

/// When a file was last changed, or 0. Ask before reading it, so that a change in
/// between is noticed the next time.
pub fn date(path: &Path) -> u64 {
    fs::metadata(path).map_or(0, |info| date_of(&info))
}

fn date_of(info: &fs::Metadata) -> u64 {
    let since = info.modified().ok().and_then(|date| date.duration_since(SystemTime::UNIX_EPOCH).ok());
    since.map_or(0, |d| d.as_nanos() as u64)
}

#[derive(Debug, Default)]
pub struct Seen {
    files: Vec<SeenFile>,
}

impl Seen {
    /// Reads the list, which is empty if there is none that can be read.
    pub fn load(dir: &Path) -> Self {
        let bytes = fs::read(dir.join(LIST)).ok();
        Self { files: bytes.and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default() }
    }

    /// The list as it is saved, for [`Self::write`] on another thread.
    pub fn to_bytes(&self) -> io::Result<Vec<u8>> {
        Ok(serde_json::to_vec(&self.files)?)
    }

    pub fn write(dir: &Path, list: &[u8]) -> io::Result<()> {
        write_private(&dir.join(LIST), list)
    }

    pub fn get(&self, path: &Path) -> Option<&SeenFile> {
        self.files.iter().find(|f| f.path == path)
    }

    pub fn inside<'a>(&'a self, folder: &'a Path) -> impl Iterator<Item = &'a SeenFile> {
        self.files.iter().filter(move |f| f.path.starts_with(folder))
    }

    /// Notes how a file is. Returns the one that is forgotten for it, if any.
    pub fn set(&mut self, file: SeenFile) -> Option<PathBuf> {
        self.files.retain(|f| f.path != file.path);
        self.files.push(file);
        (self.files.len() > MOST).then(|| self.files.remove(0).path)
    }

    /// Notes another date for a file that is still the same.
    pub fn touch(&mut self, path: &Path, date: u64) {
        self.files.iter_mut().filter(|f| f.path == path).for_each(|f| f.date = date);
    }

    /// Follows a file or a folder to its new place. Returns the old and new path of
    /// each file.
    pub fn moved(&mut self, from: &Path, to: &Path) -> Vec<(PathBuf, PathBuf)> {
        let new = |path: &Path| path.strip_prefix(from).ok().map(|rest| if rest.as_os_str().is_empty() { to.to_owned() } else { to.join(rest) });
        let moved: Vec<_> = self.files.iter().filter_map(|f| Some((f.path.clone(), new(&f.path)?))).collect();
        self.files.retain(|f| moved.iter().all(|(_, to)| f.path != *to));
        for file in &mut self.files {
            if let Some((_, to)) = moved.iter().find(|(from, _)| *from == file.path) {
                file.path = to.clone();
            }
        }
        moved
    }
}

/// The prints of a document as it was seen, if there are any.
pub fn read_prints(dir: &Path, path: &Path) -> Option<Prints> {
    let bytes = fs::read(prints_file(dir, path)).ok()?;
    Some(bytes.as_chunks().0.iter().map(|b| u32::from_le_bytes(*b)).collect())
}

pub fn write_prints(dir: &Path, path: &Path, prints: &[u32]) -> io::Result<()> {
    let bytes: Vec<u8> = prints.iter().flat_map(|p| p.to_le_bytes()).collect();
    write_private(&prints_file(dir, path), &bytes)
}

pub fn forget_prints(dir: &Path, path: &Path) {
    let _ = fs::remove_file(prints_file(dir, path));
}

pub fn move_prints(dir: &Path, from: &Path, to: &Path) {
    let _ = fs::rename(prints_file(dir, from), prints_file(dir, to));
}

fn prints_file(dir: &Path, path: &Path) -> PathBuf {
    let name = FileStamp::of(path.as_os_str().as_encoded_bytes());
    dir.join("seen").join(format!("{:016x}-{}", name.hash, name.len))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("peekabyte-seen-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn file(path: &str, hash: u64) -> SeenFile {
        SeenFile { path: path.into(), stamp: FileStamp { len: 1, hash }, date: u64::MAX }
    }

    #[test]
    fn the_list_comes_back() {
        let dir = Dir::new("list");
        let mut seen = Seen::load(&dir.0);
        assert_eq!(seen.files, []);
        assert_eq!(seen.set(file("/x/a.md", 1)), None);
        assert_eq!(seen.set(file("/x/docs/b.md", u64::MAX)), None);
        assert_eq!(seen.set(file("/x/a.md", 3)), None);
        Seen::write(&dir.0, &seen.to_bytes().unwrap()).unwrap();
        let seen = Seen::load(&dir.0);
        // The one that was looked at last is the last one.
        assert_eq!(seen.files, [file("/x/docs/b.md", u64::MAX), file("/x/a.md", 3)]);
        assert_eq!(seen.get(Path::new("/x/a.md")), Some(&file("/x/a.md", 3)));
        assert_eq!(seen.inside(Path::new("/x/docs")).count(), 1);
        assert_eq!(seen.inside(Path::new("/x")).count(), 2);
        fs::write(dir.0.join("seen.json"), "[{").unwrap();
        assert_eq!(Seen::load(&dir.0).files, []);
    }

    #[test]
    fn the_oldest_is_forgotten() {
        let mut seen = Seen::default();
        for i in 0..MOST {
            assert_eq!(seen.set(file(&format!("/{i}"), 0)), None);
        }
        assert_eq!(seen.set(file("/0", 1)), None);
        assert_eq!(seen.set(file("/new", 0)), Some("/1".into()));
        assert_eq!(seen.files.len(), MOST);
    }

    #[test]
    fn prints_are_kept_for_each_file() {
        let dir = Dir::new("prints");
        let (a, b) = (Path::new("/x/a.md"), Path::new("/x/b.md"));
        assert_eq!(read_prints(&dir.0, a), None);
        let prints: Prints = vec![1, 2, u32::MAX].into();
        write_prints(&dir.0, a, &prints).unwrap();
        assert_eq!(read_prints(&dir.0, a), Some(prints.clone()));
        assert_eq!(read_prints(&dir.0, b), None);
        let kept: Vec<_> = fs::read_dir(dir.0.join("seen")).unwrap().map(|e| e.unwrap()).collect();
        assert_eq!((kept.len(), kept[0].metadata().unwrap().permissions().mode() & 0o777), (1, 0o600));
        move_prints(&dir.0, a, b);
        assert_eq!((read_prints(&dir.0, a), read_prints(&dir.0, b)), (None, Some(prints)));
        forget_prints(&dir.0, b);
        forget_prints(&dir.0, b);
        assert_eq!(read_prints(&dir.0, b), None);
        // An empty document is something else than none.
        write_prints(&dir.0, a, &[]).unwrap();
        assert_eq!(read_prints(&dir.0, a).map(|p| p.len()), Some(0));
    }

    #[test]
    fn files_move_along_with_their_folder() {
        let mut seen = Seen::default();
        seen.set(file("/x/a.md", 1));
        seen.set(file("/x/ab.md", 2));
        seen.set(file("/x/docs/c.md", 3));
        assert_eq!(seen.moved(Path::new("/x/a.md"), Path::new("/x/b.md")), [("/x/a.md".into(), "/x/b.md".into())]);
        assert_eq!(seen.moved(Path::new("/x/docs"), Path::new("/x/notes")), [("/x/docs/c.md".into(), "/x/notes/c.md".into())]);
        assert_eq!(seen.moved(Path::new("/y"), Path::new("/z")), []);
        // In place of a file that was there before.
        assert_eq!(seen.moved(Path::new("/x/b.md"), Path::new("/x/ab.md")).len(), 1);
        assert_eq!(seen.files, [file("/x/ab.md", 1), file("/x/notes/c.md", 3)]);
    }

    #[test]
    fn a_file_is_read_only_if_it_may_have_changed() {
        let dir = Dir::new("compare");
        let path = dir.0.join("a.md");
        fs::write(&path, "one").unwrap();
        let seen = |stamp| SeenFile { path: path.clone(), stamp, date: date(&path) };
        let before = seen(stamp(&path).unwrap());
        assert_eq!(compare(&before), Now::Same);
        // This one is wrong, which nobody can know without reading the file.
        assert_eq!(compare(&seen(FileStamp { len: 3, hash: 0 })), Now::Same);
        let unknown = SeenFile { date: 0, ..before.clone() };
        assert_eq!(compare(&unknown), Now::Is(before.stamp, before.date));
        // Just as long, but newer.
        fs::write(&path, "two").unwrap();
        fs::File::options().write(true).open(&path).unwrap().set_modified(SystemTime::now() + Duration::from_secs(9)).unwrap();
        assert_eq!(compare(&before), Now::Is(stamp(&path).unwrap(), date(&path)));
        fs::remove_file(&path).unwrap();
        assert_eq!((compare(&before), date(&path)), (Now::Gone, 0));
        fs::create_dir(&path).unwrap();
        assert_eq!(compare(&before), Now::Gone);
    }
}
