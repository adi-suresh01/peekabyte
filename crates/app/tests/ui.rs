//! Runs the real app through its test driver and checks what it shows.
//!
//! `cargo test -p mdview --features drive`
#![cfg(feature = "drive")]

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;

/// A temporary folder that is removed afterwards.
struct Folder(PathBuf);

impl Folder {
    fn new(files: &[(&str, &str)]) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("mdview-ui-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let dir = std::env::temp_dir().canonicalize().unwrap().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        for (path, text) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        Self(dir)
    }

    /// Runs `script` in this folder and returns the state at the end.
    fn drive(&self, script: &str) -> Value {
        let state = self.0.join(".state.json");
        let _ = std::fs::remove_file(&state);
        let commands = self.0.join(".drive");
        std::fs::write(&commands, format!("{script}\nstate {}\nquit", state.display())).unwrap();
        let mut app = Command::new(env!("CARGO_BIN_EXE_mdview"))
            .current_dir(&self.0)
            .env("MDVIEW_DRIVE", &commands)
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let started = Instant::now();
        let status = loop {
            if let Some(status) = app.try_wait().unwrap() {
                break status;
            }
            if started.elapsed() > Duration::from_secs(30) {
                app.kill().unwrap();
                panic!("the app did not finish: {script}");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(status.success(), "the app failed ({status}): {script}");
        serde_json::from_str(&std::fs::read_to_string(&state).unwrap()).unwrap()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn drive(files: &[(&str, &str)], script: &str) -> Value {
    Folder::new(files).drive(script)
}

fn names(state: &Value) -> Vec<&str> {
    let tabs = state["tabs"].as_array().unwrap();
    tabs.iter().map(|t| t["path"].as_str().unwrap().rsplit('/').next().unwrap()).collect()
}

fn long(name: &str) -> String {
    (0..300).map(|i| format!("{name} paragraph {i}\n\n")).collect()
}

#[test]
fn tabs_show_their_own_file() {
    let files = [("a.md", "alpha"), ("b.md", "beta")];
    let s = drive(&files, "open a.md\nopen b.md");
    assert_eq!((names(&s), s["text"].as_str().unwrap().trim()), (vec!["a.md", "b.md"], "beta"));
    let s = drive(&files, "open a.md\nopen b.md\nactivate a.md");
    assert_eq!(s["text"].as_str().unwrap().trim(), "alpha");
}

#[test]
fn closing_every_tab_empties_the_view() {
    let s = drive(&[("a.md", "alpha")], "open a.md\nclose");
    assert_eq!((names(&s), s["text"].as_str().unwrap()), (vec![], ""));
}

#[test]
fn switching_back_returns_to_the_same_place() {
    let a = long("a");
    let target = a.find("a paragraph 150").unwrap();
    let s = drive(
        &[("a.md", &a), ("b.md", "beta")],
        &format!("open a.md\nscroll-to {target}\nopen b.md\nactivate a.md"),
    );
    assert_eq!(s["anchor"].as_u64().unwrap() as usize, target);
}

#[test]
fn a_long_page_has_its_full_height_at_once() {
    let section = "## Heading\n\ntext\n\n```\ncode\nmore\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n- one\n- two\n\n";
    let page = section.repeat(300);
    let folder = Folder::new(&[("a.md", &page)]);
    let opened = folder.drive("open a.md")["height"].as_f64().unwrap();
    let visited: String = (0..=20).map(|i| format!("\nscroll-to {}", i * (page.len() - 1) / 20)).collect();
    let scrolled = folder.drive(&format!("open a.md{visited}"))["height"].as_f64().unwrap();
    assert_eq!(opened, scrolled);
}

#[test]
fn every_nesting_of_blocks_draws() {
    let s = drive(&[("n.md", include_str!("../../../fixtures/nesting.md"))], "open n.md\nwait 100");
    assert!(s["text"].as_str().unwrap().contains("heading last"));
}

#[test]
fn copying_everything_gives_clean_plain_text() {
    let page = "# T\n\n- one\n- two\n\n| h | i |\n|---|---|\n| c | d |\n\n```\n\tcode\tx\n```\n\nend  \nlast";
    let s = drive(&[("a.md", page)], "open a.md\ncopy-all");
    assert_eq!(s["clipboard_text"], "T\n\u{2022} one\n\u{2022} two\nh\ti\nc\td\n\tcode\tx\nend\nlast\n");
}

#[test]
fn details_start_closed_and_open_on_click() {
    let files = [("a.md", "<details>\n<summary>More</summary>\n\nhidden\n\n</details>")];
    let text = |script: &str| drive(&files, script)["text"].as_str().unwrap().to_owned();
    let closed = text("open a.md");
    assert!(closed.contains("More") && !closed.contains("hidden"), "{closed}");
    assert!(text("open a.md\nclick-link 0").contains("hidden"));
    assert!(!text("open a.md\nclick-link 0\nclick-link 0").contains("hidden"));
}

#[test]
fn heading_link_scrolls() {
    let page = format!("[go](#target)\n\n{}# Target\n\n{}", "text\n\n".repeat(200), "more\n\n".repeat(200));
    let s = drive(&[("a.md", &page)], "open a.md\nclick-link 0");
    assert_eq!(s["anchor"].as_u64().unwrap() as usize, page.find("# Target").unwrap());
}

#[test]
fn footnote_link_scrolls_to_the_note() {
    let page = format!("a[^1]\n\n[^1]: the note\n\n{}", "text\n\n".repeat(200));
    let s = drive(&[("a.md", &page)], "open a.md\nclick-link 0");
    assert!(s["scroll"].as_f64().unwrap() > 1000.0, "{s}");
}

#[test]
fn zoom_changes_size_and_keeps_the_place() {
    let page = long("a");
    let target = page.find("a paragraph 150").unwrap();
    let folder = Folder::new(&[("a.md", &page)]);
    let place = format!("open a.md\nscroll-to {target}");
    let normal = folder.drive(&place);
    let bigger = folder.drive(&format!("{place}\nzoom in\nzoom in"));
    assert!(bigger["height"].as_f64().unwrap() > normal["height"].as_f64().unwrap() * 1.1);
    assert_eq!(bigger["anchor"], target);
    let back = folder.drive(&format!("{place}\nzoom in\nzoom out\nzoom in\nzoom reset"));
    assert_eq!(back["height"], normal["height"]);
    let least = folder.drive(&format!("open a.md{}", "\nzoom out".repeat(30)));
    assert_eq!(least["zoom"], 0.5);
}

#[test]
fn resizing_keeps_the_place_and_the_height_right() {
    let page: String = (0..200).map(|i| format!("{i} {}\n\n", "some words that wrap ".repeat(12))).collect();
    let target = page.find("\n150 ").unwrap() + 1;
    let folder = Folder::new(&[("a.md", &page)]);
    let resized = folder.drive(&format!("open a.md\nscroll-to {target}\nresize 700 600"));
    let opened = folder.drive("resize 700 600\nopen a.md");
    assert_eq!(resized["height"], opened["height"]);
    assert_eq!(resized["anchor"], target);
}

#[test]
fn find_opens_the_find_bar() {
    assert_eq!(drive(&[("a.md", "x")], "open a.md\nfind")["finding"], true);
}

#[test]
fn every_kind_of_block_leaves_a_gap_below() {
    let fence = "```\ncode\n```";
    let blocks = ["text", "| a |\n|---|\n| b |", fence, "> quote", "- item", "<details>\n<summary>s</summary>\n\nx\n\n</details>"];
    for block in blocks {
        // The same block, with and without something after it. What is added has
        // to be the height of a line of text plus a gap.
        let alone = drive(&[("a.md", block)], "resize 900 100\nopen a.md")["text_height"].as_f64().unwrap();
        let followed = drive(&[("a.md", &format!("{block}\n\nend"))], "resize 900 100\nopen a.md")["text_height"].as_f64().unwrap();
        assert!(followed - alone >= 22.0 + 8.0, "{block:?}: {alone} then {followed}");
    }
}

#[test]
fn tables_fit_their_content_and_never_pass_the_page_edge() {
    let small = "| a | b |\n|---|---|\n| c | d |\n\n";
    let long = "words that go on ".repeat(30);
    let wide = format!("| key | text | more |\n|---|---|---|\n| k | {long} | {long} |\n\n");
    let page = format!("{small}{wide}- item\n\n  {}\n> {}\n---\nt: v\n---\n", small.replace('\n', "\n  "), wide.replace('\n', "\n> "));
    let folder = Folder::new(&[("a.md", &page), ("f.md", "---\nt: v\n---\n")]);
    let edges = |script: &str| -> (Vec<(f64, f64)>, f64) {
        let s = folder.drive(script);
        (serde_json::from_value(s["tables"].clone()).unwrap(), s["page_width"].as_f64().unwrap())
    };
    let (at_900, at_700) = (edges("resize 900 600\nopen a.md"), edges("resize 900 600\nopen a.md\nresize 700 600"));
    assert!(at_700.1 < at_900.1 - 100.0);
    for (tables, page) in [at_900, at_700] {
        assert_eq!(tables.len(), 4, "{tables:?}");
        assert!(tables[0].1 < 100.0, "small: {tables:?}");
        assert!(tables[1].1 > page - 6.0 && tables[1].1 <= page, "wide, page {page}: {tables:?}");
        assert_eq!(tables[2].1, tables[0].1 + 40.0, "in a list: {tables:?}");
        assert!(tables[3].0 == 15.0 && tables[3].1 > page - 22.0 && tables[3].1 <= page - 16.0, "in a quote: {tables:?}");
    }
    assert!(edges("open f.md").0[0].1 < 120.0);
}
