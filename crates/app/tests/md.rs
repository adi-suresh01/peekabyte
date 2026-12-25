//! Runs the `md` command with a stand-in for `open`, which notes what it was given.

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

/// A home folder, and the command to run.
struct Shell(PathBuf, PathBuf);

impl Shell {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!("peekabyte-md-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        let open = dir.join("bin/open");
        std::fs::write(&open, "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$HOME/opened\"\n").unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self(dir, Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/md"))
    }

    /// The same, with the command as Homebrew installs it, and the app it comes with.
    fn from_homebrew() -> (Self, PathBuf) {
        let mut shell = Self::new();
        let kept = shell.0.join("opt/peekabyte/Peekabyte.app");
        make_app(&kept, "local.peekabyte", "one");
        let text = std::fs::read_to_string(&shell.1).unwrap();
        // What the formula does, which looks for this very line.
        assert!(text.contains("\nfrom=\n"));
        shell.1 = shell.0.join("md");
        std::fs::write(&shell.1, text.replace("\nfrom=\n", &format!("\nfrom={}\n", kept.display()))).unwrap();
        std::fs::set_permissions(&shell.1, std::fs::Permissions::from_mode(0o755)).unwrap();
        (shell, kept)
    }

    /// Runs `md` and returns whether it succeeded and what it gave to `open`,
    /// after the name of the app.
    fn md(&self, args: &[&str], input: Stdio, text: &[u8]) -> (bool, Vec<String>) {
        let _ = std::fs::remove_file(self.0.join("opened"));
        let mut child = Command::new(&self.1)
            .args(args)
            .env("HOME", &self.0)
            .env("TMPDIR", &self.0)
            .env("PATH", format!("{}:/usr/bin:/bin", self.0.join("bin").display()))
            .stdin(input)
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        if let Some(mut stdin) = child.stdin.take() {
            // Not all of it is read when a file was named.
            let _ = stdin.write_all(text);
        }
        let is_done = child.wait().unwrap().success();
        let opened = std::fs::read_to_string(self.0.join("opened")).unwrap_or_default();
        let mut opened = opened.lines().map(str::to_owned);
        if let Some(first) = opened.next() {
            assert_eq!((first.as_str(), opened.next()), ("-a", Some(format!("{}/Applications/Peekabyte.app", self.0.display()))));
        }
        (is_done, opened.collect())
    }

    /// Pipes a text into `md` and returns the file that it opened.
    fn pipe(&self, text: &str) -> PathBuf {
        let (is_done, opened) = self.md(&[], Stdio::piped(), text.as_bytes());
        assert!(is_done && opened.len() == 1, "{text:?}: {opened:?}");
        PathBuf::from(&opened[0])
    }

    fn ending(&self, text: &str) -> String {
        self.pipe(text).extension().unwrap().to_str().unwrap().to_owned()
    }
}

/// A folder that looks like an app, with `program` as its program.
fn make_app(path: &Path, id: &str, program: &str) {
    std::fs::create_dir_all(path.join("Contents/MacOS")).unwrap();
    let info = format!("<plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>{id}</string></dict></plist>");
    std::fs::write(path.join("Contents/Info.plist"), info).unwrap();
    std::fs::write(path.join("Contents/MacOS/peekabyte"), program).unwrap();
}

impl Drop for Shell {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn names_and_folders_go_straight_to_the_app() {
    let shell = Shell::new();
    assert_eq!(shell.md(&["a b.md", "."], Stdio::null(), b""), (true, vec!["a b.md".to_owned(), ".".to_owned()]));
    assert_eq!(shell.md(&[], Stdio::null(), b""), (true, vec![]));
    // As in a loop that reads a list of names.
    assert_eq!(shell.md(&["a.md"], Stdio::piped(), b"b.md\n"), (true, vec!["a.md".to_owned()]));
}

#[test]
fn text_from_another_command_opens_as_a_file() {
    let shell = Shell::new();
    let text = "# Title\n\ncaf\u{e9} `code` $HOME \\n %s\n";
    let first = shell.pipe(text);
    assert_eq!(std::fs::read_to_string(&first).unwrap(), text);
    assert_eq!(first.parent().unwrap(), shell.0.join("Peekabyte/From Terminal"));
    // Nobody else may read it, and it does not replace the one before.
    let mode = |path: &Path| path.metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&first), mode(first.parent().unwrap())), (0o600, 0o700));
    let second = shell.pipe("# Other\n");
    assert_ne!(first, second);
    assert_eq!(std::fs::read_to_string(&first).unwrap(), text);
    assert_eq!(std::fs::read_dir(first.parent().unwrap()).unwrap().count(), 2, "nothing else is left");
    // From a file, and when asked for.
    let file = std::fs::File::open(&first).unwrap();
    let (is_done, opened) = shell.md(&[], file.into(), b"");
    assert_eq!((is_done, std::fs::read_to_string(&opened[0]).unwrap().as_str()), (true, text));
    let (is_done, opened) = shell.md(&["-"], Stdio::piped(), b"# x");
    assert_eq!((is_done, std::fs::read_to_string(&opened[0]).unwrap().as_str()), (true, "# x"));
}

#[test]
fn no_text_opens_nothing() {
    let shell = Shell::new();
    assert_eq!(shell.md(&[], Stdio::piped(), b""), (false, vec![]));
    assert_eq!(std::fs::read_dir(shell.0.join("Peekabyte/From Terminal")).unwrap().count(), 0);
}

#[test]
fn markdown_becomes_a_page_and_lines_stay_lines() {
    let shell = Shell::new();
    for page in [
        "# Title\ntext",
        "Intro\n- one\n- two",
        "Steps\n1. one\n2. two",
        "| a | b |\n|---|:-:|\n| 1 | 2 |",
        "a | b\n--- | ---\n1 | 2",
        "Look\nat [this](https://example.com)",
        "Some **bold** words\nhere",
        "Run\n```\nls\n```",
        // A pull request without a description.
        "title:\tAdd a flag\nstate:\tMERGED\n--\n",
        // Nothing gets lost here, although nothing says that it is markdown.
        "One sentence.",
        "One paragraph.\n\nAnother one.\n",
    ] {
        assert_eq!(shell.ending(page), "md", "{page}");
    }
    for lines in [
        "total 8\n-rw-r--r--  1 me  staff  3 Dec 24 10:00 a\n-rw-r--r--  1 me  staff  3 Dec 24 10:00 b\n",
        "commit 1234\nAuthor: Me\nDate:   today\n\n    Fix the thing\n\n    - in detail\n",
        "error: no value `x`\n --> src/main.rs:3\n",
        " id | name \n----+------\n  1 | a\n",
        "+----+\n| id |\n+----+\n|  1 |\n+----+\n",
        "> app@1.0.0 build\n> vite build\n",
        "bytes that are not text: \u{1}\u{2}\nx\n",
    ] {
        assert_eq!(shell.ending(lines), "txt", "{lines}");
    }
    assert_eq!(shell.ending("{\n  \"a\": \"**b**\"\n}\n"), "json");
    assert_eq!(shell.ending("[1,\n2]"), "json");
    assert_eq!(shell.ending("[Docs](a.md) and\n- more"), "md");
    assert_eq!(shell.ending("diff --git a/a.md b/a.md\n--- a/a.md\n+++ b/a.md\n@@ -1,2 +1,2 @@\n # Title\n-old\n+new\n"), "diff");
}

#[test]
fn the_command_from_homebrew_puts_the_app_in_place() {
    let (shell, kept) = Shell::from_homebrew();
    let app = shell.0.join("Applications/Peekabyte.app");
    let program = || std::fs::read_to_string(app.join("Contents/MacOS/peekabyte")).unwrap();
    assert_eq!(shell.md(&["a.md"], Stdio::null(), b""), (true, vec!["a.md".to_owned()]));
    assert_eq!(program(), "one");
    // It is left alone while it is the same, and replaced as a whole when it is not.
    std::fs::write(app.join("Contents/extra"), "").unwrap();
    assert!(shell.md(&[], Stdio::null(), b"").0 && app.join("Contents/extra").exists());
    make_app(&kept, "local.peekabyte", "two");
    assert!(shell.md(&[], Stdio::null(), b"").0);
    assert_eq!((program().as_str(), app.join("Contents/extra").exists()), ("two", false));
    assert_eq!(std::fs::read_dir(shell.0.join("Applications")).unwrap().count(), 1, "nothing else is left");
    // Text from another command works as well.
    assert_eq!(shell.ending("# Title"), "md");
}

#[test]
fn a_different_app_of_that_name_is_not_replaced() {
    let (shell, _) = Shell::from_homebrew();
    let app = shell.0.join("Applications/Peekabyte.app");
    make_app(&app, "com.example.other", "other");
    assert_eq!(shell.md(&["a.md"], Stdio::null(), b""), (false, vec![]));
    assert_eq!(std::fs::read_to_string(app.join("Contents/MacOS/peekabyte")).unwrap(), "other");
}
