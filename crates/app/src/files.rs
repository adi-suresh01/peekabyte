//! Looks at files on disk, and hands some of them to other apps.

use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use mdview_core::kind::{FileKind, classify};
use objc2_foundation::NSFileManager;

use crate::decode::file_url;

/// Moves a file or folder to the macOS Trash. Nothing is ever deleted for good.
pub fn trash(path: &Path) -> io::Result<()> {
    // Test runs use a folder of their own instead of the user's Trash.
    #[cfg(feature = "drive")]
    if let Some(bin) = std::env::var_os("MDVIEW_TRASH") {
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
    Ok(classify(path, &head, info.permissions().mode() & 0o111 != 0))
}
