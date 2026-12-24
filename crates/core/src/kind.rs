//! Decides how a file is shown and where a link leads. Nothing here opens
//! anything, and nothing that could be a program is ever handed to macOS.

use std::path::{Component, Path, PathBuf};

use crate::refs::{has_ending, lines};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Markdown,
    Image,
    Pdf,
    Text,
    /// Opens in its default app.
    External,
    /// Not shown and not opened: a program, or a format Peekabyte does not know.
    Blocked,
}

/// Documents and media whose default apps only display them.
const EXTERNAL: &[&str] = &[
    "doc", "docx", "xls", "xlsx", "ppt", "pptx", "pages", "numbers", "key", "rtf", "epub", "mp3", "m4a", "wav",
    "aac", "flac", "aiff", "mp4", "m4v", "mov", "avi", "mkv", "webm",
];

/// Picks how to show a file from its name, its first 8KB, and whether it is
/// marked as executable.
pub fn classify(path: &Path, head: &[u8], executable: bool) -> FileKind {
    let extension = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase());
    match extension.as_deref().unwrap_or("") {
        "md" | "markdown" | "mdx" | "mdown" => FileKind::Markdown,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic" | "svg" | "bmp" | "tiff" | "tif" | "ico" => FileKind::Image,
        "pdf" => FileKind::Pdf,
        e if EXTERNAL.contains(&e) => {
            if executable { FileKind::Blocked } else { FileKind::External }
        }
        _ if head.contains(&0) => FileKind::Blocked,
        _ => FileKind::Text,
    }
}

/// Which of the open folders a file belongs to: the deepest one around it.
pub fn window_for(path: &Path, roots: &[PathBuf]) -> Option<usize> {
    let around = roots.iter().enumerate().filter(|(_, root)| path.starts_with(root));
    around.max_by_key(|(_, root)| root.components().count()).map(|(i, _)| i)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Heading(String),
    File { path: PathBuf, heading: Option<String> },
    /// `http`, `https` or `mailto`.
    Web(String),
    Ignored,
}

/// Where a link in a file inside `base_dir` leads.
pub fn resolve_link(href: &str, base_dir: &Path) -> Target {
    let href = href.trim();
    let mut rest = href;
    // `main.rs:42`, which would otherwise be an address of the kind `main.rs`.
    if let Some((path, line)) = href.split_once(':')
        && has_ending(path)
        && !path.is_empty()
        && line.starts_with(|c: char| c.is_ascii_digit())
        && lines(&href[path.len()..]).is_some()
    {
        return Target::File { path: join(base_dir, &decode(path)), heading: Some(format!("L{line}")) };
    }
    match scheme(href).as_deref() {
        Some("http" | "https" | "mailto") => return Target::Web(href.to_owned()),
        // A host name means another computer, so only `file:///` is a path here.
        Some("file") if href[5..].starts_with("///") => rest = &href[7..],
        Some(_) => return Target::Ignored,
        None => {}
    }
    let (path, heading) = rest.split_once('#').map_or((rest, None), |(p, h)| (p, Some(h)));
    let heading = heading.filter(|h| !h.is_empty()).map(decode);
    match (path, heading) {
        ("", Some(heading)) => Target::Heading(heading),
        ("", None) => Target::Ignored,
        (path, heading) => Target::File { path: join(base_dir, &decode(path)), heading },
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ImageSource {
    File(PathBuf),
    /// Always `https`.
    Web(String),
    Unsupported,
}

/// Where an image in a file inside `base_dir` comes from.
pub fn resolve_image(src: &str, base_dir: &Path) -> ImageSource {
    let src = src.trim();
    if scheme(src).as_deref() == Some("https") {
        return ImageSource::Web(src.to_owned());
    }
    match resolve_link(src.split('?').next().unwrap_or(src), base_dir) {
        Target::File { path, .. } => ImageSource::File(path),
        _ => ImageSource::Unsupported,
    }
}

fn scheme(href: &str) -> Option<String> {
    let name = href.split_once(':')?.0;
    let valid = name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    valid.then(|| name.to_ascii_lowercase())
}

/// Replaces `%20` and the like. Text that is not valid that way stays as it is.
fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = |i: usize| bytes.get(i).and_then(|b| char::from(*b).to_digit(16));
        match (bytes[at], hex(at + 1), hex(at + 2)) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                at += 3;
            }
            (b, ..) => {
                out.push(b);
                at += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

/// Joins two paths and works out `.` and `..`.
pub(crate) fn join(base: &Path, path: &str) -> PathBuf {
    let mut out = PathBuf::new();
    for part in base.join(path).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> &Path {
        Path::new(s)
    }

    fn file(path: &str, heading: Option<&str>) -> Target {
        Target::File { path: path.into(), heading: heading.map(str::to_owned) }
    }

    #[test]
    fn programs_are_never_handed_to_macos() {
        assert_eq!(classify(p("tool"), b"\xcf\xfa\xed\xfe\0\0", true), FileKind::Blocked);
        assert_eq!(classify(p("x.pkg"), b"xar!\0", false), FileKind::Blocked);
        assert_eq!(classify(p("run.command"), b"#!/bin/sh\n", true), FileKind::Text);
        assert_eq!(classify(p("a.workflow"), b"<?xml", false), FileKind::Text);
        assert_eq!(classify(p("a.docx"), b"PK\0", false), FileKind::External);
        assert_eq!(classify(p("a.docx"), b"PK\0", true), FileKind::Blocked);
        // Shown by the app itself, so it does not matter what macOS would do.
        assert_eq!(classify(p("a.PDF"), b"%PDF-1.7\0", true), FileKind::Pdf);
        assert_eq!(classify(p("a.pdf.app"), b"\0", false), FileKind::Blocked);
    }

    #[test]
    fn common_kinds() {
        assert_eq!(classify(p("A.MD"), b"", false), FileKind::Markdown);
        assert_eq!(classify(p("a.webp"), b"RIFF\0", false), FileKind::Image);
        assert_eq!(classify(p("a.svg"), b"<svg", false), FileKind::Image);
        assert_eq!(classify(p("Makefile"), b"all:\n", false), FileKind::Text);
        assert_eq!(classify(p(".gitignore"), b"", false), FileKind::Text);
        assert_eq!(classify(p("a.html"), b"<p>", false), FileKind::Text);
        assert_eq!(classify(p("a.zip"), b"PK\x03\x04\0", false), FileKind::Blocked);
    }

    #[test]
    fn links_resolve() {
        let b = p("/x/docs");
        assert_eq!(resolve_link("../my%20plan.md#goals", b), file("/x/my plan.md", Some("goals")));
        assert_eq!(resolve_link("my plan.md", b), file("/x/docs/my plan.md", None));
        assert_eq!(resolve_link("./a/./b.md#", b), file("/x/docs/a/b.md", None));
        assert_eq!(resolve_link("/etc/hosts", b), file("/etc/hosts", None));
        assert_eq!(resolve_link("file:///a/b%20c.md", b), file("/a/b c.md", None));
        assert_eq!(resolve_link("50%.md", b), file("/x/docs/50%.md", None));
        assert_eq!(resolve_link("caf%C3%A9.md", b), file("/x/docs/caf\u{e9}.md", None));
        assert_eq!(resolve_link("#a%20b", b), Target::Heading("a b".into()));
        assert_eq!(resolve_link("../../../../a.md", b), file("/a.md", None));
        assert_eq!(resolve_link("../src/a.rs#L4-L9", b), file("/x/src/a.rs", Some("L4-L9")));
        assert_eq!(resolve_link("a.rs:4-9", b), file("/x/docs/a.rs", Some("L4-9")));
        assert_eq!(resolve_link("tel:123", b), Target::Ignored);
    }

    #[test]
    fn only_web_and_mail_links_leave_the_app() {
        let b = p("/x");
        for web in ["https://a.com/b#c", "HTTP://a.com", "mailto:a@b.c"] {
            assert_eq!(resolve_link(web, b), Target::Web(web.into()));
        }
        for other in ["javascript:alert(1)", "vscode://x", "ssh://h", "x-apple.systempreferences:", "", "file://host/a"] {
            assert_eq!(resolve_link(other, b), Target::Ignored, "{other}");
        }
    }

    #[test]
    fn image_sources() {
        let b = p("/x");
        assert_eq!(resolve_image("http://a.com/x.png", b), ImageSource::Unsupported);
        assert_eq!(resolve_image("https://a.com/x.png?s=1", b), ImageSource::Web("https://a.com/x.png?s=1".into()));
        assert_eq!(resolve_image("a%20b/x.png?raw=true", b), ImageSource::File("/x/a b/x.png".into()));
        assert_eq!(resolve_image("data:image/png;base64,AA", b), ImageSource::Unsupported);
        assert_eq!(resolve_image("", b), ImageSource::Unsupported);
    }

    #[test]
    fn deepest_open_folder_wins() {
        let roots = [PathBuf::from("/a"), "/a/b".into()];
        assert_eq!(window_for(p("/a/b/c.md"), &roots), Some(1));
        assert_eq!(window_for(p("/a/c.md"), &roots), Some(0));
        assert_eq!(window_for(p("/ab/c.md"), &roots), None);
    }
}
