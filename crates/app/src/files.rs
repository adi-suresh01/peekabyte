//! Looks at files on disk, and hands some of them to other apps.

use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use objc2_foundation::{NSFileManager, NSNumber, NSURLIsAliasFileKey};
use peekabyte_core::kind::{FileKind, classify};

use crate::decode::file_url;
use crate::watch::real_path;

/// Moves a file or folder to the macOS Trash. Nothing is ever deleted for good.
pub fn trash(path: &Path) -> io::Result<()> {
    // Test runs use a folder of their own instead of the user's Trash.
    #[cfg(feature = "drive")]
    if let Some(bin) = std::env::var_os("PEEKABYTE_TRASH") {
        return std::fs::rename(path, Path::new(&bin).join(path.file_name().unwrap_or_default()));
    }
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&file_url(path), None)
        .map_err(|e| io::Error::other(e.localizedDescription().to_string()))
}

/// How to show a file. Fails if it is missing or can't be read.
pub fn kind_of(path: &Path) -> io::Result<FileKind> {
    let info = std::fs::metadata(path)?;
    if !info.is_file() {
        // Folders, app bundles and devices.
        return Ok(FileKind::Blocked);
    }
    let mut head = Vec::new();
    std::fs::File::open(path)?.take(8192).read_to_end(&mut head)?;
    let kind = |path: &Path| classify(path, &head, info.permissions().mode() & 0o111 != 0);
    // macOS would open what a link or an alias leads to, whatever its own name.
    if kind(path) == FileKind::External && (kind(&path.canonicalize()?) != FileKind::External || is_alias(path)) {
        return Ok(FileKind::Blocked);
    }
    Ok(kind(path))
}

/// Whether macOS takes the file for a Finder alias. Links do not count.
fn is_alias(path: &Path) -> bool {
    let url = file_url(&real_path(path));
    let mut value = None;
    let key = unsafe { NSURLIsAliasFileKey };
    let known = unsafe { url.getResourceValue_forKey_error(&mut value, key) }.is_ok();
    !known || value.and_then(|v| v.downcast::<NSNumber>().ok()).is_none_or(|v| v.as_bool())
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_foundation::{NSURL, NSURLBookmarkCreationOptions};

    #[test]
    fn only_a_real_document_opens_in_another_app() {
        let dir = std::env::temp_dir().join(format!("peekabyte-kind-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let place = |name: &str| dir.join(name);
        std::fs::write(place("real.docx"), "PK").unwrap();
        std::fs::write(place("run.terminal"), "<plist/>").unwrap();
        std::os::unix::fs::symlink("run.terminal", place("link.docx")).unwrap();
        std::os::unix::fs::symlink("real.docx", place("fine.docx")).unwrap();
        // What Finder makes with "Make Alias".
        let options = NSURLBookmarkCreationOptions::SuitableForBookmarkFile;
        let target = file_url(&place("run.terminal"));
        let data = target.bookmarkDataWithOptions_includingResourceValuesForKeys_relativeToURL_error(options, None, None).unwrap();
        NSURL::writeBookmarkData_toURL_options_error(&data, &file_url(&place("alias.docx")), 0).unwrap();

        let kinds = ["real.docx", "fine.docx", "link.docx", "alias.docx"].map(|name| kind_of(&place(name)).unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(kinds, [FileKind::External, FileKind::External, FileKind::Blocked, FileKind::Blocked]);
    }
}
