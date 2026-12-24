//! Loads and saves text files without ever damaging them.

use std::ffi::CString;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::SystemTime;

/// Larger files can be read but not edited.
pub const MAX_EDIT: u64 = 5 * 1024 * 1024;

pub(crate) const BOM: &str = "\u{feff}";

/// How the lines of a file end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Eol {
    Lf,
    CrLf,
}

/// Tells whether a file still has the content it had before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FileStamp {
    pub len: u64,
    /// FNV-1a, which stays the same between builds of the app.
    pub hash: u64,
}

impl FileStamp {
    pub(crate) fn of(bytes: &[u8]) -> Self {
        let mut stamp = Self::EMPTY;
        stamp.add(bytes);
        stamp
    }

    const EMPTY: Self = Self { len: 0, hash: 0xcbf2_9ce4_8422_2325 };

    fn add(&mut self, bytes: &[u8]) {
        self.len += bytes.len() as u64;
        for b in bytes {
            self.hash = (self.hash ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadOnly {
    TooLarge,
    NotUtf8,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Loaded {
    Editable {
        text: String,
        eol: Eol,
        /// The file starts with a byte order mark, which is not part of `text`.
        bom: bool,
        stamp: FileStamp,
    },
    /// Of a file that is too large, only the start.
    ReadOnly { text: String, reason: ReadOnly },
}

pub fn load(path: &Path) -> io::Result<Loaded> {
    let mut bytes = Vec::new();
    // One byte more than allowed shows that a file is too large, even if it grew
    // since its size was read.
    File::open(path)?.take(MAX_EDIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_EDIT {
        bytes.truncate(MAX_EDIT as usize);
        if let Err(error) = std::str::from_utf8(&bytes)
            && error.error_len().is_none()
        {
            // The cut went through a character.
            bytes.truncate(error.valid_up_to());
        }
        return Ok(Loaded::ReadOnly { text: String::from_utf8_lossy(&bytes).into_owned(), reason: ReadOnly::TooLarge });
    }
    let stamp = FileStamp::of(&bytes);
    let mut text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => {
            let text = String::from_utf8_lossy(error.as_bytes()).into_owned();
            return Ok(Loaded::ReadOnly { text, reason: ReadOnly::NotUtf8 });
        }
    };
    let bom = text.starts_with(BOM);
    if bom {
        text.drain(..BOM.len());
    }
    let first_line = text.split_inclusive('\n').next().unwrap_or("");
    let eol = if first_line.ends_with("\r\n") { Eol::CrLf } else { Eol::Lf };
    Ok(Loaded::Editable { text, eol, bom, stamp })
}

pub fn stamp(path: &Path) -> io::Result<FileStamp> {
    let mut file = File::open(path)?;
    let info = file.metadata()?;
    if info.len() > MAX_EDIT {
        // Reading gigabytes takes seconds. The date is enough for a file that
        // can't be edited anyway.
        let date = info.modified()?.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
        return Ok(FileStamp { len: info.len(), hash: date });
    }
    let mut stamp = FileStamp::EMPTY;
    let mut buffer = vec![0; 64 * 1024];
    loop {
        match file.read(&mut buffer)? {
            0 => return Ok(stamp),
            n => stamp.add(&buffer[..n]),
        }
    }
}

/// Writes the text to a new file and then puts that in place of the old one, so
/// that a crash or a full disk leaves either the old text or the new, never half.
pub fn save(path: &Path, text: &str, bom: bool) -> io::Result<FileStamp> {
    // Through a link, so that the link itself stays.
    let target = match path.canonicalize() {
        Ok(target) => {
            // Replacing a file only takes rights to its folder. Ask for the
            // file's own, so that a read-only file stays as it is.
            File::options().write(true).open(&target)?;
            Some(target)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let place = target.clone().unwrap_or_else(|| path.to_owned());
    let dir = place.parent().unwrap_or(Path::new("/"));
    if target.is_none() {
        fs::create_dir_all(dir)?;
    }

    static NEXT: AtomicU32 = AtomicU32::new(0);
    let name = place.file_name().unwrap_or_default().to_string_lossy();
    let draft = dir.join(format!(".{name}.peekabyte-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let start = if bom { BOM } else { "" };
    let written = write_draft(&draft, &[start, text], target.as_deref()).and_then(|()| fs::rename(&draft, &place));
    if let Err(error) = written {
        let _ = fs::remove_file(&draft);
        return Err(error);
    }
    let mut stamp = FileStamp::of(start.as_bytes());
    stamp.add(text.as_bytes());
    Ok(stamp)
}

fn write_draft(draft: &Path, parts: &[&str], like: Option<&Path>) -> io::Result<()> {
    let mut file = File::create_new(draft)?;
    for part in parts {
        file.write_all(part.as_bytes())?;
    }
    if let Some(like) = like {
        copy_metadata(like, draft)?;
        // The copy includes the old date, and git and make look at the date to
        // see whether a file has changed.
        file.set_modified(SystemTime::now())?;
    }
    file.sync_all()
}

/// Writes a file of the app itself, which only the user may read. Leaves either
/// the old content or the new, never half.
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    if let Some(dir) = path.parent() {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    }
    let draft = path.with_extension("draft");
    let mut file = File::options().write(true).create(true).truncate(true).mode(0o600).open(&draft)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(&draft, path)
}

/// Copies permissions, access rules and extended attributes such as Finder tags.
fn copy_metadata(from: &Path, to: &Path) -> io::Result<()> {
    let path = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(io::Error::other);
    let (from, to) = (path(from)?, path(to)?);
    let result = unsafe { libc::copyfile(from.as_ptr(), to.as_ptr(), std::ptr::null_mut(), libc::COPYFILE_METADATA) };
    if result == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// What to do about an open file that may have changed on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskChange {
    None,
    /// Show the new content.
    Reload,
    /// Both the file and the text in the app have changed.
    Conflict,
    Deleted,
}

/// `base` is the file as it was loaded or saved, `now` as it is on disk.
pub fn disk_change(dirty: bool, base: FileStamp, now: Option<FileStamp>) -> DiskChange {
    match now {
        None => DiskChange::Deleted,
        Some(now) if now == base => DiskChange::None,
        Some(_) if dirty => DiskChange::Conflict,
        Some(_) => DiskChange::Reload,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::Permissions;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::path::PathBuf;
    use std::time::Duration;

    struct Dir(PathBuf);

    impl Dir {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let name = format!("peekabyte-files-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
            let dir = std::env::temp_dir().join(name);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            fs::write(&path, bytes).unwrap();
            path
        }

        fn names(&self) -> Vec<String> {
            let mut names: Vec<_> = fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
            names.sort();
            names
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.0, Permissions::from_mode(0o755));
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn crlf_and_bom_survive_a_save() {
        let dir = Dir::new();
        let f = dir.file("a.txt", b"\xEF\xBB\xBFa\r\nb\r\n");
        let Loaded::Editable { text, eol: Eol::CrLf, bom: true, stamp: before } = load(&f).unwrap() else { panic!() };
        assert_eq!(text, "a\r\nb\r\n");
        let after = save(&f, &text.replace('b', "c"), true).unwrap();
        assert_eq!(fs::read(&f).unwrap(), b"\xEF\xBB\xBFa\r\nc\r\n");
        assert_ne!(before, after);
        assert_eq!(stamp(&f).unwrap(), after);
    }

    #[test]
    fn plain_files_load_as_they_are() {
        let dir = Dir::new();
        for text in ["", "a", "a\nb\r\n", "\u{e9}\u{1F600}\n"] {
            let f = dir.file("a.txt", text.as_bytes());
            let Loaded::Editable { text: loaded, eol, bom, stamp: s } = load(&f).unwrap() else { panic!() };
            assert_eq!((loaded.as_str(), eol, bom), (text, Eol::Lf, false));
            assert_eq!(s, stamp(&f).unwrap());
        }
    }

    #[test]
    fn huge_file_loads_only_the_start() {
        let dir = Dir::new();
        let f = dir.0.join("huge");
        // Sparse, so it takes no real space.
        File::create(&f).unwrap().set_len(3 << 30).unwrap();
        let Loaded::ReadOnly { text, reason: ReadOnly::TooLarge } = load(&f).unwrap() else { panic!() };
        assert!(text.len() as u64 <= MAX_EDIT);
        // The cut never splits a character.
        let f = dir.file("wide", "\u{20ac}".repeat(2_000_000).as_bytes());
        let Loaded::ReadOnly { text, .. } = load(&f).unwrap() else { panic!() };
        assert!(text.chars().all(|c| c == '\u{20ac}'));
    }

    #[test]
    fn other_encodings_are_read_only() {
        let dir = Dir::new();
        let f = dir.file("latin1.txt", b"caf\xe9\n");
        assert_eq!(load(&f).unwrap(), Loaded::ReadOnly { text: "caf\u{fffd}\n".into(), reason: ReadOnly::NotUtf8 });
    }

    #[test]
    fn save_keeps_mode_xattrs_and_symlink() {
        let dir = Dir::new();
        let f = dir.file("a.txt", b"old");
        set_mode(&f, 0o640);
        let xattr = |args: &[&str]| std::process::Command::new("xattr").args(args).arg(&f).output().unwrap();
        assert!(xattr(&["-w", "user.t", "1"]).status.success());
        let link = dir.0.join("link.txt");
        symlink("a.txt", &link).unwrap();
        // An old date, which the save must not keep.
        let old = SystemTime::now() - Duration::from_secs(3600);
        File::options().write(true).open(&f).unwrap().set_modified(old).unwrap();

        save(&link, "new", false).unwrap();
        assert!(link.symlink_metadata().unwrap().is_symlink());
        assert_eq!(fs::read_to_string(&f).unwrap(), "new");
        let info = f.metadata().unwrap();
        assert_eq!(info.mode() & 0o777, 0o640);
        assert_eq!(xattr(&["-p", "user.t"]).stdout, b"1\n");
        assert!(info.modified().unwrap() > old + Duration::from_secs(3000), "git and make look at the date");
        assert_eq!(dir.names(), ["a.txt", "link.txt"]);
    }

    #[test]
    fn failed_save_leaves_the_original() {
        let dir = Dir::new();
        let f = dir.file("a.txt", b"old");
        set_mode(&dir.0, 0o555);
        assert!(save(&f, "new", false).is_err());
        set_mode(&dir.0, 0o755);
        assert_eq!((fs::read_to_string(&f).unwrap(), dir.names()), ("old".into(), vec!["a.txt".to_owned()]));
        // A read-only file is not replaced, although its folder would allow it.
        set_mode(&f, 0o444);
        assert_eq!(save(&f, "new", false).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!((fs::read_to_string(&f).unwrap(), dir.names()), ("old".into(), vec!["a.txt".to_owned()]));
    }

    #[test]
    fn saving_a_deleted_file_brings_it_back() {
        let dir = Dir::new();
        let f = dir.0.join("gone/a.txt");
        save(&f, "text", false).unwrap();
        assert_eq!(fs::read_to_string(&f).unwrap(), "text");
    }

    #[test]
    fn a_change_to_a_huge_file_is_noticed_at_once() {
        let dir = Dir::new();
        let f = dir.0.join("huge.log");
        File::create(&f).unwrap().set_len(1 << 30).unwrap();
        let started = std::time::Instant::now();
        let before = stamp(&f).unwrap();
        assert_eq!(stamp(&f).unwrap(), before);
        // Longer, and then only newer.
        File::options().write(true).open(&f).unwrap().set_len((1 << 30) + 9).unwrap();
        let longer = stamp(&f).unwrap();
        File::options().write(true).open(&f).unwrap().set_modified(SystemTime::now() + Duration::from_secs(9)).unwrap();
        let newer = stamp(&f).unwrap();
        assert!(before != longer && longer != newer);
        assert!(started.elapsed() < Duration::from_millis(200), "{:?}", started.elapsed());
    }

    #[test]
    fn disk_change_rules() {
        const A: FileStamp = FileStamp { len: 1, hash: 1 };
        const B: FileStamp = FileStamp { len: 1, hash: 2 };
        assert_eq!(disk_change(true, A, Some(A)), DiskChange::None);
        assert_eq!(disk_change(false, A, Some(B)), DiskChange::Reload);
        assert_eq!(disk_change(true, A, Some(B)), DiskChange::Conflict);
        assert_eq!(disk_change(true, A, None), DiskChange::Deleted);
        assert_eq!(disk_change(false, A, None), DiskChange::Deleted);
    }

    #[test]
    fn private_files_are_replaced_whole() {
        let dir = Dir::new();
        let f = dir.0.join("deep/state.json");
        write_private(&f, b"one").unwrap();
        write_private(&f, b"two").unwrap();
        assert_eq!(fs::read(&f).unwrap(), b"two");
        assert_eq!(f.metadata().unwrap().mode() & 0o777, 0o600);
        assert_eq!(f.parent().unwrap().metadata().unwrap().mode() & 0o777, 0o700);
        assert_eq!(fs::read_dir(f.parent().unwrap()).unwrap().count(), 1);
    }
}
