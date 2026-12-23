//! Looks at files on disk, and hands some of them to other apps.

use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use mdview_core::kind::{FileKind, classify};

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
