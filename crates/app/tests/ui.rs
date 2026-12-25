//! Runs the real app through its test driver and checks what it shows.
//!
//! `cargo test -p peekabyte --features drive`
#![cfg(feature = "drive")]

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;

/// A temporary folder that is removed afterwards. With the second field set, the
/// app starts with what it remembered in the run before.
struct Folder(PathBuf, bool);

impl Folder {
    fn new(files: &[(&str, &str)]) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("peekabyte-ui-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let dir = std::env::temp_dir().canonicalize().unwrap().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        for (path, text) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let folder = Self(dir, false);
        std::fs::create_dir_all(folder.own("trash")).unwrap();
        folder
    }

    /// Files of the test itself, kept out of the folder the app shows.
    fn own(&self, name: &str) -> PathBuf {
        self.0.with_extension("own").join(name)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn make_executable(&self, name: &str) {
        std::fs::set_permissions(self.path(name), std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Runs `script` in this folder and returns the state at the end.
    fn drive(&self, script: &str) -> Value {
        self.drive_with(&[], script)
    }

    /// The same, for an app that is started with some files.
    fn drive_with(&self, files: &[&str], script: &str) -> Value {
        let (status, state) = self.run_with(files, script);
        assert!(status.success(), "the app failed ({status}): {script}");
        serde_json::from_str(&std::fs::read_to_string(state).unwrap()).unwrap()
    }

    /// Starts the app, returns its state and kills it, so that unsaved edits stay.
    fn peek(&self) -> Value {
        let state = self.own("state.json");
        self.run(&format!("wait 100\nstate {}\nkill", state.display()));
        serde_json::from_str(&std::fs::read_to_string(state).unwrap()).unwrap()
    }

    /// Lets each run start where the one before ended.
    fn remembering(mut self) -> Self {
        self.1 = true;
        self
    }

    fn copies(&self) -> usize {
        std::fs::read_dir(self.own("support/unsaved")).map_or(0, Iterator::count)
    }

    fn run(&self, script: &str) -> (std::process::ExitStatus, PathBuf) {
        self.run_with(&[], script)
    }

    fn run_with(&self, files: &[&str], script: &str) -> (std::process::ExitStatus, PathBuf) {
        let state = self.own("state.json");
        let _ = std::fs::remove_file(&state);
        let commands = self.own("drive");
        std::fs::write(&commands, format!("{script}\nstate {}\nquit", state.display())).unwrap();
        if !self.1 {
            let _ = std::fs::remove_dir_all(self.own("support"));
        }
        let mut app = Command::new(env!("CARGO_BIN_EXE_peekabyte"))
            .args(files)
            .current_dir(&self.0)
            // Always, because saving the session also happens while people work.
            .env("PEEKABYTE_SUPPORT_DIR", self.own("support"))
            .env("PEEKABYTE_DRIVE", &commands)
            .env("PEEKABYTE_TRASH", self.own("trash"))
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
        (status, state)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.own(""));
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
    let s = drive(&[("a.md", "x")], "open a.md\nfind");
    assert_eq!((&s["find"]["open"], &s["focus"]), (&Value::from(true), &Value::from("find")));
}

/// The query, the number of the match it is at, and how many there are.
fn found(state: &Value) -> (String, u64, u64) {
    let f = &state["find"];
    (f["label"].as_str().unwrap_or("none").to_owned(), f["current"].as_u64().unwrap_or(0), f["total"].as_u64().unwrap_or(0))
}

fn hits(label: &str, current: u64, total: u64) -> (String, u64, u64) {
    (label.to_owned(), current, total)
}

#[test]
fn find_counts_and_goes_up_and_down() {
    let folder = Folder::new(&[("a.md", "one Fox\n\n| a | fox |\n|---|---|\n| b | **fo**x |\n"), ("b.txt", "fox")]);
    let find = |script: &str| found(&folder.drive(&format!("open a.md\nfind\nfind-type fox\n{script}")));
    assert_eq!(find(""), hits("1 of 3", 1, 3));
    assert_eq!(find("find-key down"), hits("2 of 3", 2, 3));
    assert_eq!(find("find-click Next Match\nfind-click Next Match"), hits("3 of 3", 3, 3));
    // Round to the other end.
    assert_eq!(find("find-key up"), hits("3 of 3", 3, 3));
    assert_eq!(find("find-click Previous Match\nfind-key return"), hits("1 of 3", 1, 3));
    assert_eq!(find("find-type foxes"), hits("No results", 0, 0));
    assert_eq!(find("find-type "), hits("", 0, 0));
    // The other tab has matches of its own.
    assert_eq!(find("open b.txt"), hits("1 of 1", 1, 1));
}

#[test]
fn the_find_bar_has_arrows_that_point_up_and_down() {
    let s = drive(&[("a.md", "x")], "open a.md\nfind");
    assert_eq!(s["find"]["buttons"], serde_json::json!(["arrow.up", "arrow.down", "xmark"]));
    let size = &s["find"]["size"];
    assert!(size[0].as_f64().unwrap() >= 420.0 && size[1].as_f64().unwrap() >= 40.0, "{size}");
    // It never sticks out of a small window.
    let s = drive(&[("a.md", "x")], "resize 400 270\nopen a.md\nfind");
    let edges = &s["find"]["edges"];
    assert!(edges[0].as_f64().unwrap() >= 0.0 && edges[1].as_f64().unwrap() <= edges[2].as_f64().unwrap(), "{edges}");
}

#[test]
fn a_match_far_away_is_scrolled_to_and_marked() {
    for (name, text) in [("a.md", long("a").replace("paragraph 250", "needle")), ("a.txt", long("a").replace("paragraph 250", "needle"))] {
        let folder = Folder::new(&[(name, &text)]);
        let before = folder.drive(&format!("open {name}\nfind\nwait 50"));
        assert_eq!((before["find"]["marked"].as_bool(), before["find"]["on_screen"].as_bool()), (Some(false), None), "{name}");
        let s = folder.drive(&format!("open {name}\nfind\nfind-type needle\nwait 50"));
        assert_eq!((s["find"]["marked"].as_bool(), s["find"]["on_screen"].as_bool()), (Some(true), Some(true)), "{name}: {}", s["find"]);
        // Closing leaves the match selected and the keyboard with the content.
        let s = folder.drive(&format!("open {name}\nfind\nfind-type needle\nfind-key escape\nwait 50"));
        assert_eq!((s["find"]["open"].as_bool(), s["find"]["marked"].as_bool()), (Some(false), Some(false)), "{name}");
        assert_eq!(s["selected"], "needle");
        assert_eq!(s["focus"], if name == "a.md" { "page" } else { "editor" });
    }
}

#[test]
fn find_starts_from_where_you_are_and_goes_on_without_the_bar() {
    let text = "cat 1\n".repeat(3) + &long("x") + "cat 2\n" + &long("x") + "cat 3\n";
    let folder = Folder::new(&[("a.txt", &text)]);
    let from_middle = format!("open a.txt\ncursor {}\nscroll-to {}\nfind\nfind-type cat", 200, 200);
    assert_eq!(found(&folder.drive(&from_middle)), hits("4 of 5", 4, 5));
    let s = folder.drive(&format!("{from_middle}\nfind-key escape\nfind-next"));
    assert_eq!(s["find"]["open"], false);
    assert_eq!(s["selected_at"].as_u64().unwrap() as usize, text.rfind("cat 3").unwrap());
    // What is selected is what to look for.
    let s = folder.drive("open a.txt\nselect 0 5\nfind");
    assert_eq!((s["find"]["query"].as_str(), found(&s)), (Some("cat 1"), hits("1 of 3", 1, 3)));
}

#[test]
fn matches_follow_what_is_typed() {
    let folder = Folder::new(&[("a.txt", "cat dog cat")]);
    assert_eq!(found(&folder.drive("open a.txt\nfind\nfind-type cat\ncursor 0\ntype cat ")), hits("1 of 3", 1, 3));
    assert_eq!(found(&folder.drive("open a.txt\nfind\nfind-type cat\ncursor 0\ntype cat \nundo\nundo\nundo\nundo")).2, 2);
}

#[test]
fn replacing_one_or_all() {
    let folder = Folder::new(&[("a.txt", "cat\r\ndog Cat\ncat"), ("b.md", "cat")]);
    let start = "open a.txt\nfind-replace\nfind-type cat\nreplace-with cow";
    let s = folder.drive(&format!("{start}\nfind-click Replace"));
    assert_eq!(s["text"], "cow\r\ndog Cat\ncat");
    assert_eq!(found(&s), hits("1 of 2", 1, 2));
    let s = folder.drive(&format!("{start}\nfind-click Replace All"));
    assert_eq!((s["text"].as_str(), found(&s)), (Some("cow\r\ndog cow\ncow"), hits("No results", 0, 0)));
    // One undo brings all of them back.
    assert_eq!(folder.drive(&format!("{start}\nfind-click Replace All\nundo"))["text"], "cat\r\ndog Cat\ncat");
    // The new text may contain the old.
    assert_eq!(folder.drive("open a.txt\nfind-replace\nfind-type cat\nreplace-with cat cat\nfind-click Replace All")["text"], "cat cat\r\ndog cat cat\ncat cat");
    // A rendered page can't be changed.
    assert_eq!(folder.drive("open b.md\nfind-replace")["find"]["buttons"], serde_json::json!(["arrow.up", "arrow.down", "xmark"]));
}

#[test]
fn find_survives_whatever_happens_to_the_content() {
    let folder = Folder::new(&[("a.md", "cat\n\n<details>\n<summary>s</summary>\n\ncat\n\n</details>\n"), ("p.png", "not a picture")]);
    let start = "open a.md\nfind\nfind-type cat";
    assert_eq!(found(&folder.drive(&format!("{start}\nclick-link 0"))), hits("1 of 2", 1, 2));
    assert_eq!(found(&folder.drive(&format!("{start}\ntoggle"))), hits("1 of 2", 1, 2));
    assert_eq!(found(&folder.drive(&format!("{start}\nzoom in\ntheme light"))), hits("1 of 1", 1, 1));
    assert_eq!(found(&folder.drive(&format!("{start}\nwrite a.md dog\nwait 600"))), hits("No results", 0, 0));
    assert_eq!(found(&folder.drive(&format!("{start}\nclose"))), hits("No results", 0, 0));
    assert_eq!(folder.drive(&format!("{start}\nopen p.png\nfind-next\nfind-key escape"))["find"]["open"], false);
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

const SVG: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='2000' height='1000'><rect width='2000' height='1000' fill='#ff0000'/></svg>";

#[test]
fn images_show_and_missing_ones_show_their_description() {
    let page = "![big](a.svg)\n\n![gone away](no.png)\n\n![broken](b.png)\n\n![plain](http://a.com/x.png)\n\nend";
    let folder = Folder::new(&[("a.md", page), ("a.svg", SVG), ("b.png", "not an image")]);
    let s = folder.drive("open a.md\nwait-images");
    let text = s["text"].as_str().unwrap();
    for words in ["gone away", "broken", "plain"] {
        assert!(text.contains(words), "{words}: {text}");
    }
    assert!(!text.contains("big"), "{text}");
    assert_eq!((s["images"]["shown"].as_u64(), s["images"]["failed"].as_u64()), (Some(1), Some(0)));
    // Twice as wide as high, and as wide as the page.
    let height = s["page_width"].as_f64().unwrap() / 2.0;
    let text_height = s["text_height"].as_f64().unwrap();
    assert!((height + 150.0..height + 200.0).contains(&text_height), "{text_height} with an image {height} high");
}

#[test]
fn images_stay_inside_lists_quotes_and_tables() {
    let page = "- a\n\n  ![x](a.svg)\n\n> ![x](a.svg)\n\n| a | b |\n|---|---|\n| ![x](a.svg) | text |";
    let folder = Folder::new(&[("a.md", page), ("a.svg", SVG)]);
    let s = folder.drive("open a.md\nwait-images");
    let page = s["page_width"].as_f64().unwrap();
    let edges: Vec<(f64, f64)> = serde_json::from_value(s["image_edges"].clone()).unwrap();
    assert_eq!(edges.len(), 3);
    assert!(edges.iter().all(|e| e.1 <= page + 0.5), "page {page}: {edges:?}");
    assert_eq!((edges[0].0, edges[1].0), (40.0, 15.0));
}

#[test]
fn image_width_is_respected() {
    let folder = Folder::new(&[("a.md", "<img src=\"a.svg\" width=\"200\">"), ("a.svg", SVG)]);
    let s = folder.drive("open a.md\nwait-images");
    assert_eq!(s["image_edges"], serde_json::json!([[0.0, 200.0]]));
}

#[test]
fn hidden_pages_hold_no_images() {
    let folder = Folder::new(&[("a.md", "![x](a.svg)"), ("b.md", "b"), ("a.svg", SVG)]);
    let s = folder.drive("open a.md\nwait-images\nopen b.md");
    assert_eq!(s["images"]["shown"], 0);
}

#[test]
fn links_to_files_open_as_tabs() {
    let folder = Folder::new(&[("a.md", "[b](sub/b%20c.md#two) [m](sub/b%20c)"), ("sub/b c.md", &format!("# One\n\n{}# Two\n\n{}", "x\n\n".repeat(200), "x\n\n".repeat(200)))]);
    let s = folder.drive("open a.md\nclick-link 0");
    assert!(s["active"].as_str().unwrap().ends_with("sub/b c.md"), "{s}");
    assert!(s["scroll"].as_f64().unwrap() > 1000.0, "{s}");
    let s = folder.drive("open a.md\nclick-link 1");
    assert!(s["active"].as_str().unwrap().ends_with("sub/b c.md"), "the ending may be left out: {s}");
}

#[test]
fn links_never_run_programs() {
    let page = "[run](run.command) [tool](tool) [app](X.app) [gone](gone.md) [doc](a.docx) [web](https://a.com) [js](javascript:x)";
    let folder = Folder::new(&[("a.md", page), ("run.command", "#!/bin/sh\ntouch ran\n"), ("tool", "\0\0"), ("X.app/x", ""), ("a.docx", "PK")]);
    folder.make_executable("run.command");
    folder.make_executable("tool");
    let click = |n: usize| folder.drive(&format!("open a.md\nclick-link {n}\nwait 200"));
    let script = click(0);
    assert!(script["active"].as_str().unwrap().ends_with("run.command"));
    assert!(script["text"].as_str().unwrap().contains("touch ran"), "shown as text: {script}");
    for n in [1, 2] {
        let s = click(n);
        assert_eq!(s["notice"], "Peekabyte can't show this file", "{s}");
        assert_eq!((s["tabs"].as_array().unwrap().len(), s["opened_outside"].as_array().unwrap().len()), (1, 0));
    }
    let gone = click(3);
    assert!(gone["notice"].as_str().unwrap().starts_with("Not found: "), "{gone}");
    assert_eq!(gone["tabs"].as_array().unwrap().len(), 1);
    // The test build records what it would have opened, and opens nothing.
    assert!(click(4)["opened_outside"][0].as_str().unwrap().ends_with("a.docx"));
    assert_eq!(click(5)["opened_outside"][0], "https://a.com");
    assert_eq!(click(6)["opened_outside"].as_array().unwrap().len(), 0);
    assert!(!folder.path("ran").exists());
}

#[test]
fn image_tabs_fit_zoom_and_drop_their_pixels() {
    let folder = Folder::new(&[("a.svg", SVG), ("b.md", "b")]);
    let s = folder.drive("open a.svg\nwait-images");
    let fit = s["image_zoom"].as_f64().unwrap();
    assert!(fit > 0.2 && fit < 1.0, "{s}");
    let s = folder.drive("open a.svg\nwait-images\nzoom in\nwait-images");
    assert!(s["image_zoom"].as_f64().unwrap() > fit);
    let s = folder.drive("open a.svg\nwait-images\nzoom in\nzoom reset\nwait-images");
    assert_eq!(s["image_zoom"].as_f64().unwrap(), fit);
    let s = folder.drive("open a.svg\nwait-images\nopen b.md");
    assert_eq!((s["images"]["shown"].as_u64(), s["text"].as_str()), (Some(0), Some("b\n")));
}

#[test]
fn pictures_never_use_double_memory() {
    // macOS picks 16 bits per color channel unless told otherwise in time.
    let folder = Folder::new(&[("a.md", "a"), ("a.svg", SVG)]);
    for script in ["open a.md", "open a.svg\nwait-images", "open a.md\nopen a.svg\nwait-images\nclose"] {
        assert_eq!(folder.drive(&format!("{script}\nwait 200"))["is_8_bit"], true, "{script}");
    }
}

fn tree(state: &Value) -> Vec<&str> {
    state["tree"].as_array().unwrap().iter().map(|r| r.as_str().unwrap()).collect()
}

fn project() -> Folder {
    Folder::new(&[("a.md", "a"), ("b.md", "b"), ("docs/c.md", "c"), ("docs/deep/d.md", "d"), (".git/x", "")])
}

#[test]
fn a_folder_lists_its_files_and_opens_on_request() {
    let folder = project();
    let s = folder.drive("folder .");
    assert_eq!(tree(&s), [">docs", "a.md", "b.md"]);
    let s = folder.drive("folder .\nexpand docs");
    assert_eq!(tree(&s), ["vdocs", "  >deep", "  c.md", "a.md", "b.md"]);
    let s = folder.drive("folder .\nexpand docs\nclick docs");
    assert_eq!(tree(&s), [">docs", "a.md", "b.md"]);
}

#[test]
fn opening_a_file_shows_it_in_the_tree() {
    let s = project().drive("folder .\nopen docs/deep/d.md");
    assert_eq!(tree(&s), ["vdocs", "  vdeep", "    d.md", "  c.md", "a.md", "b.md"]);
    assert!(s["chosen"].as_str().unwrap().ends_with("/docs/deep/d.md"));
}

#[test]
fn one_click_reuses_a_tab_and_two_keep_it() {
    let folder = project();
    assert_eq!(names(&folder.drive("folder .\nclick a.md\nclick b.md")), ["b.md"]);
    let s = folder.drive("folder .\ndouble-click a.md\ndouble-click b.md");
    assert_eq!(names(&s), ["a.md", "b.md"]);
    assert_eq!(s["tabs"][0]["temporary"], false);
}

#[test]
fn renaming_updates_the_tree_and_open_tabs() {
    let folder = project();
    let s = folder.drive("folder .\nopen a.md\nopen docs/c.md\nrename a.md z.md\nrename docs notes");
    assert_eq!(names(&s), ["z.md", "c.md"]);
    assert!(s["active"].as_str().unwrap().ends_with("/notes/c.md"));
    assert_eq!(tree(&s), ["vnotes", "  >deep", "  c.md", "b.md", "z.md"]);
    assert!(folder.path("z.md").exists() && !folder.path("a.md").exists());
    let s = folder.drive("folder .\nrename z.md b.md");
    assert_eq!(s["notice"], "This name is already taken");
    assert_eq!(std::fs::read_to_string(folder.path("b.md")).unwrap(), "b");
}

#[test]
fn new_files_and_folders_appear() {
    let folder = project();
    let s = folder.drive("folder .\nnew-file docs n.md\nnew-folder . empty");
    assert_eq!(names(&s), ["n.md"]);
    assert_eq!(tree(&s), ["vdocs", "  >deep", "  c.md", "  n.md", ">empty", "a.md", "b.md"]);
    assert!(folder.path("empty").is_dir());
    let s = folder.drive("folder .\nnew-file . a.md");
    assert_eq!(s["notice"], "This name is already taken");
    assert_eq!(std::fs::read_to_string(folder.path("a.md")).unwrap(), "a");
}

#[test]
fn trashed_files_leave_the_tree_and_their_tabs() {
    let folder = project();
    let s = folder.drive("folder .\nopen a.md\nopen docs/c.md\ntrash docs\ntrash a.md");
    assert_eq!((names(&s), tree(&s)), (vec![], vec!["b.md"]));
    assert_eq!(std::fs::read_to_string(folder.own("trash/a.md")).unwrap(), "a");
}

#[test]
fn a_folder_that_disappears_does_no_harm() {
    let folder = Folder::new(&[("root/a.md", "a"), ("root/sub/b.md", "b")]);
    std::fs::rename(folder.path("root"), folder.path("moved")).unwrap();
    // Before the app hears of it, and after.
    let s = folder.drive("folder moved\nmove moved gone && click a.md && expand sub && click sub");
    assert!(s["notice"].as_str().unwrap().starts_with("Not found: "));
    std::fs::rename(folder.path("gone"), folder.path("moved")).unwrap();
    let s = folder.drive("folder moved\nmove moved gone\nwait 400");
    assert_eq!(tree(&s), ["Can't read this folder"]);
    let s = folder.drive("folder nowhere");
    assert_eq!(tree(&s), ["Can't read this folder"]);
}

#[test]
fn links_to_folders_open_them_in_the_tree() {
    let folder = Folder::new(&[("a.md", "[d](docs)"), ("docs/c.md", "c")]);
    let s = folder.drive("folder .\nopen a.md\nclick-link 0");
    assert_eq!(tree(&s), ["vdocs", "  c.md", "a.md"]);
    assert_eq!(names(&s), ["a.md"]);
}

#[test]
fn the_sidebar_keeps_its_width_and_hides() {
    let folder = project();
    let normal = folder.drive("folder .");
    let wide = folder.drive("folder .\nresize 1700 800");
    // Names may use the whole width, less a little for a scroll bar.
    assert!(normal["name_width"].as_f64().unwrap() > 235.0, "{normal}");
    assert_eq!((normal["sidebar_width"].as_f64(), wide["sidebar_width"].as_f64()), (Some(260.0), Some(260.0)));
    let hidden = folder.drive("folder .\nopen a.md\nsidebar");
    assert_eq!(hidden["sidebar_width"], 0.0);
    assert!(hidden["page_width"].as_f64().unwrap() > normal["page_width"].as_f64().unwrap() + 200.0);
    assert_eq!(folder.drive("folder .\nsidebar\nsidebar")["sidebar_width"], 260.0);
}

#[test]
fn names_are_typed_in_place() {
    let folder = project();
    let s = folder.drive("folder .\nexpand docs\ntype-escape a.md\ntype-escape-new docs\nwait 50");
    assert_eq!(tree(&s), ["vdocs", "  >deep", "  c.md", "a.md", "b.md"]);
    assert_eq!(s["notice"], Value::Null);
    let s = folder.drive("folder .\ntype-name a.md z.md\ntype-new docs/ new.md\ntype-new b.md beside.md\nwait 50");
    assert_eq!(tree(&s), ["vdocs", "  >deep", "  c.md", "  new.md", "b.md", "beside.md", "z.md"]);
    let s = folder.drive("folder .\ntype-name z.md b.md\nwait 50");
    assert_eq!((s["notice"].as_str(), tree(&s).len()), (Some("This name is already taken"), 4));
}

#[test]
fn edit_save_round_trip() {
    let folder = Folder::new(&[("a.md", "# old\n")]);
    let s = folder.drive("open-temp a.md\ntoggle\ntype X\nsave");
    assert_eq!(std::fs::read_to_string(folder.path("a.md")).unwrap(), "X# old\n");
    assert_eq!((&s["tabs"][0]["dirty"], &s["tabs"][0]["temporary"]), (&false.into(), &false.into()));
}

#[test]
fn rendered_view_shows_unsaved_edits() {
    let folder = Folder::new(&[("a.md", "old\n")]);
    let s = folder.drive("open a.md\ntoggle\ntype NEW \ntoggle");
    assert_eq!((s["text"].as_str(), &s["tabs"][0]["dirty"]), (Some("NEW old\n"), &true.into()));
    assert_eq!(std::fs::read_to_string(folder.path("a.md")).unwrap(), "old\n");
}

#[test]
fn undo_survives_tab_and_mode_switches() {
    let folder = Folder::new(&[("a.md", "old\n"), ("b.md", "b")]);
    let typed = "open a.md\ntoggle\ntype X\nopen b.md\nactivate a.md\ntoggle\ntoggle\nundo";
    let s = folder.drive(typed);
    assert_eq!((s["text"].as_str(), &s["tabs"][0]["dirty"]), (Some("old\n"), &false.into()));
    assert_eq!(folder.drive(&format!("{typed}\nredo"))["text"], "Xold\n");
}

#[test]
fn line_endings_follow_the_file() {
    let folder = Folder::new(&[("a.md", "a\r\n"), ("b.txt", "b\n"), ("c.py", "  if x:\n")]);
    folder.drive("open a.md\ntoggle\ntype x\\n\nsave\nopen b.txt\npaste 1\\r\\n2\\r\\n\nsave");
    assert_eq!(std::fs::read(folder.path("a.md")).unwrap(), b"x\r\na\r\n");
    assert_eq!(std::fs::read(folder.path("b.txt")).unwrap(), b"1\n2\nb\n");
    // A new line starts as far in as the one before.
    let s = folder.drive("open c.py\ncursor 7\ntype \\ny");
    assert_eq!(s["text"], "  if x:\n  y\n");
}

#[test]
fn typing_is_never_changed_behind_your_back() {
    let folder = Folder::new(&[("a.txt", "")]);
    let words = "\"it's\" -- teh (c) ... http://a.com ";
    folder.drive(&format!("open a.txt\ntype {words}\nwait 300\nsave"));
    assert_eq!(std::fs::read_to_string(folder.path("a.txt")).unwrap(), words);
}

#[test]
fn closing_unsaved_edits_asks() {
    let folder = Folder::new(&[("a.md", "old")]);
    let close = |answer: &str| folder.drive(&format!("open a.md\ntoggle\ntype X\nanswer {answer}\nclose"));
    let s = close("cancel");
    assert_eq!((names(&s), &s["tabs"][0]["dirty"], s["text"].as_str()), (vec!["a.md"], &true.into(), Some("Xold")));
    assert_eq!(names(&close("discard")).len(), 0);
    assert_eq!(std::fs::read_to_string(folder.path("a.md")).unwrap(), "old");
    assert_eq!(names(&close("save")).len(), 0);
    assert_eq!(std::fs::read_to_string(folder.path("a.md")).unwrap(), "Xold");
}

#[test]
fn quitting_with_unsaved_edits_asks() {
    let folder = Folder::new(&[("a.md", "old"), ("b.md", "old")]);
    let edit = "open a.md\ntoggle\ntype X\nopen b.md\ntoggle\ntype Y";
    // Cancelled, so the app is still there to report its state.
    let s = folder.drive(&format!("{edit}\nanswer save\nanswer cancel\nquit\nwait 100\nanswer discard"));
    assert_eq!(names(&s), ["a.md", "b.md"]);
    assert_eq!((&s["tabs"][0]["dirty"], &s["tabs"][1]["dirty"]), (&false.into(), &true.into()));
    let read = |name: &str| std::fs::read_to_string(folder.path(name)).unwrap();
    assert_eq!((read("a.md"), read("b.md")), ("Xold".into(), "old".into()));
}

#[test]
fn a_failed_save_keeps_the_edits() {
    let folder = Folder::new(&[("a.md", "old")]);
    std::fs::set_permissions(folder.path("a.md"), std::fs::Permissions::from_mode(0o444)).unwrap();
    let s = folder.drive("open a.md\ntoggle\ntype X\nsave\nanswer discard");
    assert!(s["notice"].as_str().unwrap().starts_with("Couldn't save a.md: "), "{s}");
    assert_eq!((s["text"].as_str(), &s["tabs"][0]["dirty"]), (Some("Xold"), &true.into()));
}

#[test]
fn toggle_keeps_the_place() {
    let page: String = (0..400).map(|i| format!("## Part {i}\n\nSome *words* and `code` in part {i}.\n\n")).collect();
    let folder = Folder::new(&[("a.md", &page)]);
    for script in ["toggle", "toggle\ntoggle"] {
        let s = folder.drive(&format!("open a.md\nscroll-to 10000\n{script}"));
        let at = s["anchor"].as_u64().unwrap();
        assert!((9_900..10_100).contains(&at), "{script}: {at}");
    }
}

#[test]
fn files_that_cant_be_edited_say_so() {
    let folder = Folder::new(&[("a.txt", "x")]);
    std::fs::write(folder.path("latin.txt"), b"caf\xe9").unwrap();
    std::fs::write(folder.path("big.txt"), "0123456789\n".repeat(500_000)).unwrap();
    let s = folder.drive("open latin.txt\ntype X");
    assert_eq!((s["notice"].as_str(), s["text"].as_str()), (Some("Read-only: not valid UTF-8"), Some("caf\u{fffd}")));
    let s = folder.drive("open big.txt\ntype X\nsave");
    assert_eq!(s["notice"], "Read-only: showing the first 5MB");
    assert_eq!((&s["tabs"][0]["dirty"], s["text"].as_str().unwrap().len()), (&false.into(), 5 << 20));
}

#[test]
fn trashing_a_file_keeps_its_unsaved_edits() {
    let folder = Folder::new(&[("a.md", "old"), ("b.md", "b")]);
    let s = folder.drive("folder .\nopen a.md\ntoggle\ntype X\ntrash a.md\nanswer discard");
    assert_eq!((names(&s), s["text"].as_str()), (vec!["a.md"], Some("Xold")));
}

#[test]
fn outside_changes_refresh_the_page_in_place() {
    let page = long("a");
    let target = page.find("a paragraph 150").unwrap();
    let folder = Folder::new(&[("a.md", &page), ("new.txt", &format!("{page}the end"))]);
    let s = folder.drive(&format!("open a.md\nscroll-to {target}\ncopy-over new.txt a.md\nwait 500"));
    assert!(s["text"].as_str().unwrap().ends_with("the end\n"));
    assert_eq!(s["anchor"], target);
    // Saving through a new file, as most editors do, is not a delete.
    let s = drive(&[("a.md", "old"), ("n.txt", "new")], "open a.md\nmove n.txt a.md\nwait 500");
    assert_eq!((s["text"].as_str(), &s["tabs"][0]["deleted"]), (Some("new\n"), &false.into()));
}

#[test]
fn hidden_tabs_and_raw_text_follow_the_disk_too() {
    let folder = Folder::new(&[("a.md", "old"), ("b.md", "b"), ("out/c.txt", "old")]);
    let s = folder.drive("folder .\nopen a.md\ntoggle\nopen b.md\nwrite a.md new\nwait 500\nactivate a.md");
    assert_eq!(s["text"], "new");
    let s = folder.drive("folder .\nopen a.md\ntoggle\nwrite a.md newer\nwait 500");
    assert_eq!(s["text"], "newer");
    // A file from outside the folder on show.
    let s = Folder::new(&[("in/x.md", "x"), ("out/c.txt", "old")]).drive("folder in\nopen out/c.txt\nwrite out/c.txt new\nwait 500");
    assert_eq!(s["text"], "new");
}

#[test]
fn unsaved_edits_win_over_the_disk() {
    let folder = Folder::new(&[("a.md", "old")]);
    let edit = "open a.md\ntoggle\ntype X\nwrite a.md new\nwait 500";
    let s = folder.drive(edit);
    assert_eq!((s["text"].as_str(), s["notice"].as_str()), (Some("Xold"), Some("a.md changed on disk. Your edits are kept.")));

    let read = || std::fs::read_to_string(folder.path("a.md")).unwrap();
    let after = |answer: &str| {
        std::fs::write(folder.path("a.md"), "old").unwrap();
        folder.drive(&format!("{edit}\nanswer {answer}\nsave"))
    };
    let s = after("cancel");
    assert_eq!((s["text"].as_str(), read().as_str(), &s["tabs"][0]["dirty"]), (Some("Xold"), "new", &true.into()));
    let s = after("reload");
    assert_eq!((s["text"].as_str(), read().as_str(), &s["tabs"][0]["dirty"]), (Some("new"), "new", &false.into()));
    let s = after("overwrite");
    assert_eq!((s["text"].as_str(), read().as_str(), &s["tabs"][0]["dirty"]), (Some("Xold"), "Xold", &false.into()));
}

#[test]
fn a_change_just_before_saving_is_noticed() {
    let folder = Folder::new(&[("a.md", "old")]);
    folder.drive("open a.md\ntoggle\ntype X\nwrite a.md new\nanswer cancel\nsave");
    assert_eq!(std::fs::read_to_string(folder.path("a.md")).unwrap(), "new");
}

#[test]
fn deleted_files_keep_their_tab_and_can_come_back() {
    let folder = Folder::new(&[("a.md", "old")]);
    let s = folder.drive("open a.md\ndelete a.md\nwait 500");
    assert_eq!((names(&s), &s["tabs"][0]["deleted"], s["text"].as_str()), (vec!["a.md"], &true.into(), Some("old\n")));
    std::fs::write(folder.path("a.md"), "old").unwrap();
    let s = folder.drive("open a.md\ndelete a.md\nwait 500\nwrite a.md again\nwait 500");
    assert_eq!((&s["tabs"][0]["deleted"], s["text"].as_str()), (&false.into(), Some("again\n")));
    std::fs::write(folder.path("a.md"), "old").unwrap();
    let s = folder.drive("open a.md\ntoggle\ntype X\ndelete a.md\nwait 500\nsave\nwait 300");
    assert_eq!((&s["tabs"][0]["deleted"], &s["tabs"][0]["dirty"]), (&false.into(), &false.into()));
    assert_eq!(std::fs::read_to_string(folder.path("a.md")).unwrap(), "Xold");
}

#[test]
fn the_tree_follows_the_disk() {
    let folder = project();
    let s = folder.drive("folder .\nexpand docs\nwrite n.md n\nwrite docs/deep/e.md e\nmove docs/c.md docs/z.md\nwait 500\nexpand docs/deep");
    assert_eq!(tree(&s), ["vdocs", "  vdeep", "    d.md", "    e.md", "  z.md", "a.md", "b.md", "n.md"]);
}

#[test]
fn changes_on_disk_do_not_interrupt_typing_a_name() {
    let s = project().drive("folder .\nstart-name a.md\nwrite n.md n\nwait 400\nfinish-name z.md\nwait 300");
    assert_eq!(tree(&s), [">docs", "b.md", "n.md", "z.md"]);
}

#[test]
fn a_picture_that_changes_is_drawn_again() {
    let small = SVG.replace("2000", "20").replace("1000", "10");
    let folder = Folder::new(&[("a.md", "![x](a.svg)"), ("a.svg", &small), ("new.txt", SVG)]);
    let s = folder.drive("open a.md\nwait-images\ncopy-over new.txt a.svg\nwait 500\nwait-images");
    assert!(s["image_edges"][0][1].as_f64().unwrap() > 100.0, "{}", s["image_edges"]);
    let s = folder.drive("open a.svg\nwait-images\ndelete a.svg\nwait 400");
    assert_eq!(s["tabs"][0]["deleted"], true);
}

#[test]
fn edits_survive_a_kill() {
    let folder = Folder::new(&[("a.md", "old\r\n"), ("b.md", "b")]).remembering();
    let (status, _) = folder.run("folder .\nopen b.md\nopen a.md\ntoggle\ntype X\nwait 2500\nkill");
    assert!(!status.success());
    let s = folder.peek();
    assert_eq!((names(&s), s["text"].as_str()), (vec!["b.md", "a.md"], Some("Xold\r\n")));
    assert_eq!((&s["tabs"][1]["dirty"], &s["notice"]), (&true.into(), &Value::Null));
    assert_eq!(std::fs::read_to_string(folder.path("a.md")).unwrap(), "old\r\n");
    // Still there after that second kill, and gone once saved.
    folder.drive("save\nwait 300");
    assert_eq!(std::fs::read_to_string(folder.path("a.md")).unwrap(), "Xold\r\n");
    assert_eq!(folder.copies(), 0);
}

#[test]
fn nonstop_typing_is_copied_too() {
    let folder = Folder::new(&[("a.md", "")]).remembering();
    let typing = "type abc\nwait 300\n".repeat(12);
    folder.run(&format!("open a.md\ntoggle\n{typing}kill"));
    let s = folder.drive("wait 50");
    assert!(s["text"].as_str().unwrap().len() >= 12, "{}", s["text"]);
}

#[test]
fn copies_go_away_with_the_edits() {
    let after = |end: &str| {
        let folder = Folder::new(&[("a.md", "old")]).remembering();
        folder.run(&format!("open a.md\ntoggle\ntype X\nwait 2300\n{end}\nwait 200\nkill"));
        folder.copies()
    };
    // Side by side, because each waits for the copy to be written.
    std::thread::scope(|scope| {
        scope.spawn(|| assert_eq!(after("wait 1"), 1));
        for end in ["answer discard\nclose", "undo\nwait 2300", "save", "answer discard\nquit"] {
            scope.spawn(move || assert_eq!(after(end), 0, "{end}"));
        }
    });
}

#[test]
fn a_recovered_edit_of_a_changed_file_is_a_conflict() {
    let folder = Folder::new(&[("a.md", "old")]).remembering();
    folder.run("open a.md\ntoggle\ntype X\nwait 2500\nkill");
    std::fs::write(folder.path("a.md"), "new").unwrap();
    let s = folder.peek();
    assert_eq!((s["text"].as_str(), s["notice"].as_str()), (Some("Xold"), Some("a.md changed on disk. Your edits are kept.")));
    folder.run("answer cancel\nsave\nkill");
    assert_eq!(std::fs::read_to_string(folder.path("a.md")).unwrap(), "new");
    std::fs::remove_file(folder.path("a.md")).unwrap();
    let s = folder.drive("wait 100");
    assert_eq!((s["text"].as_str(), &s["tabs"][0]["deleted"]), (Some("Xold"), &true.into()));
}

#[test]
fn the_next_launch_looks_like_the_last() {
    let page = long("b");
    let target = page.find("b paragraph 150").unwrap();
    let folder = Folder::new(&[("a.md", "a"), ("b.md", &page), ("gone.md", "g"), ("docs/c.md", "c")]).remembering();
    folder.drive(&format!("folder .\nexpand docs\nopen a.md\ntoggle\nopen gone.md\nopen b.md\nscroll-to {target}\nzoom in\nresize 900 700\nopen docs/c.md\nactivate b.md"));
    std::fs::remove_file(folder.path("gone.md")).unwrap();
    let s = folder.drive("wait 50");
    assert_eq!(names(&s), ["a.md", "b.md", "c.md"]);
    assert!(s["active"].as_str().unwrap().ends_with("/b.md"));
    assert_eq!((s["anchor"].as_u64().unwrap() as usize, s["zoom"].as_f64(), &s["tabs"][0]["raw"]), (target, Some(1.1), &true.into()));
    assert_eq!(tree(&s), ["vdocs", "  c.md", "a.md", "b.md"]);
    assert_eq!(s["window_size"], serde_json::json!([900.0, 700.0]));
}

#[test]
fn a_window_comes_back_on_the_screen_it_was_on() {
    // Says little on a computer with one screen.
    let folder = Folder::new(&[("a.md", "a")]).remembering();
    let screens: Vec<[f64; 4]> = serde_json::from_value(folder.drive("wait 1")["screens"].clone()).unwrap();
    let launch = |frame: [f64; 4]| -> [f64; 4] {
        let session = serde_json::json!({ "windows": [{ "folder": folder.path(""), "frame": frame }] });
        std::fs::write(folder.own("support/session.json"), session.to_string()).unwrap();
        serde_json::from_value(folder.drive("wait 1")["frame"].clone()).unwrap()
    };
    for [x, y, width, height] in &screens {
        let frame = [x + width / 2.0 - 250.0, y + height / 2.0 - 150.0, 500.0, 300.0].map(f64::round);
        assert_eq!(launch(frame), frame, "{screens:?}");
    }
    // The screen it was on is gone.
    let [x, y, ..] = launch([90_000.0, 90_000.0, 500.0, 300.0]);
    assert!(screens.iter().any(|s| x < s[0] + s[2] && y < s[1] + s[3]), "{x} {y}");
}

#[test]
fn a_first_launch_offers_to_open_a_folder() {
    let folder = Folder::new(&[("a.md", "a")]).remembering();
    assert_eq!(folder.drive("wait 50")["offers_folder"], true);
    assert_eq!(folder.drive("folder .")["offers_folder"], false);
    // The folder is gone the next time.
    std::fs::write(folder.own("support/session.json"), r#"{"windows": [{"folder": "/nonexistent/x"}]}"#).unwrap();
    assert_eq!(folder.drive("wait 50")["offers_folder"], true);
}

#[test]
fn quick_open_finds_a_file_by_its_name() {
    let folder = Folder::new(&[("docs/plan.md", "the plan"), ("plan/other.md", "x"), ("node_modules/plan.md", "x")]);
    let s = folder.drive("folder .\nquick-open\nwait-files\nquick-type plan");
    assert_eq!((names(&s), &s["tabs"][0]["temporary"], &s["quick_open"]), (vec!["plan.md"], &false.into(), &false.into()));
    assert!(s["active"].as_str().unwrap().ends_with("/docs/plan.md"));
    let s = folder.drive("folder .\nquick-open\nwait-files\nquick-type zzz");
    assert_eq!((names(&s).len(), &s["quick_open"]), (0, &true.into()));
    // Closing it before the files are listed is fine too.
    let s = folder.drive("folder .\nquick-open\nquick-escape\nwait 100");
    assert_eq!(s["quick_open"], false);
}

#[test]
fn each_folder_has_one_window() {
    let folder = Folder::new(&[("one/a.md", "a"), ("one/sub/b.md", "b"), ("two/c.md", "c")]);
    let windows = |script: &str| -> Vec<(String, usize)> {
        let s = folder.drive(script);
        let list = s["windows"].as_array().unwrap();
        list.iter().map(|w| (w["folder"].as_str().unwrap().rsplit('/').next().unwrap().to_owned(), w["tabs"].as_u64().unwrap() as usize)).collect()
    };
    let w = |name: &str, tabs| (name.to_owned(), tabs);
    // The first folder takes the empty window. The front window comes last.
    assert_eq!(windows("open-path one"), [w("one", 0)]);
    assert_eq!(windows("open-path one\nopen-path two\nopen-path one"), [w("two", 0), w("one", 0)]);
    // A file goes to the window of its folder, or to a new one.
    assert_eq!(windows("open-path one\nopen-path two\nopen-path one/sub/b.md"), [w("two", 0), w("one", 1)]);
    assert_eq!(windows("open-path one\nopen-path two/c.md"), [w("one", 0), w("two", 1)]);
    assert_eq!(windows("open-path one\nopen-path one/sub\nopen-path one/sub/b.md"), [w("one", 0), w("sub", 1)]);
}

#[test]
fn several_windows_come_back() {
    let folder = Folder::new(&[("one/a.md", "a"), ("two/c.md", "c")]).remembering();
    folder.run("open-path one/a.md\nopen-path two/c.md\ntoggle\ntype X\nwait 2500\nkill");
    let s = folder.peek();
    let folders: Vec<_> = s["windows"].as_array().unwrap().iter().map(|w| (w["tabs"].as_u64(), w["dirty"].as_bool())).collect();
    assert_eq!(folders, [(Some(1), Some(false)), (Some(1), Some(true))]);
}

#[test]
fn starting_with_a_file_brings_the_last_windows_back_too() {
    let folder = Folder::new(&[("one/a.md", "a"), ("one/b.md", "b"), ("two/c.md", "c"), ("gone/d.md", "d")]).remembering();
    let windows = |s: &Value| -> Vec<String> {
        let list = s["windows"].as_array().unwrap();
        list.iter().map(|w| format!("{} {}", w["folder"].as_str().unwrap_or("none").rsplit('/').next().unwrap(), w["tabs"])).collect()
    };
    folder.drive("open-path one/a.md\nopen-path gone/d.md");
    std::fs::remove_dir_all(folder.path("gone")).unwrap();
    // The file is in front, and no empty window stands for what is not there any more.
    let s = folder.drive_with(&["two/c.md"], "wait 50");
    assert_eq!((windows(&s), names(&s)), (vec!["one 1".to_owned(), "two 1".to_owned()], vec!["c.md"]));
    // In the window of its folder, next to what was open there.
    let s = folder.drive_with(&["one/b.md"], "wait 50");
    assert_eq!((windows(&s), names(&s)), (vec!["two 1".to_owned(), "one 2".to_owned()], vec!["a.md", "b.md"]));
    assert_eq!(s["active"], folder.path("one/b.md").to_str().unwrap());
    // Edits that were not saved come back with their window.
    folder.run("open-path one/a.md\ntoggle\ntype X\nwait 2500\nkill");
    let s = folder.drive_with(&["two/c.md"], "wait 50");
    let dirty = |s: &Value| s["windows"].as_array().unwrap().iter().map(|w| w["dirty"].as_bool().unwrap()).collect::<Vec<_>>();
    assert_eq!((windows(&s), dirty(&s)), (vec!["one 2".to_owned(), "two 1".to_owned()], vec![true, false]));
    // With nothing to bring back, there is only the file.
    let new = Folder::new(&[("two/c.md", "c")]);
    assert_eq!(windows(&new.drive_with(&["two/c.md"], "wait 50")), ["two 1"]);
}

#[test]
fn a_file_without_permission_says_so() {
    let folder = Folder::new(&[("a.md", "a")]);
    std::fs::set_permissions(folder.path("a.md"), std::fs::Permissions::from_mode(0o000)).unwrap();
    let s = folder.drive("open a.md");
    assert_eq!((names(&s).len(), s["notice"].as_str()), (0, Some("No permission to read a.md")));
}

#[test]
fn a_huge_table_is_complete_and_its_end_can_be_reached() {
    let row = format!("|{}\n", " some cell text |".repeat(9));
    let page = format!("{row}|{}\n{}\n# End\n\nlast words\n", "---|".repeat(9), row.repeat(1200));
    let end = page.find("# End").unwrap();
    let s = drive(&[("a.md", &page)], &format!("open a.md\nscroll-to {end}"));
    assert!(s["height"].as_f64().unwrap() > 1200.0 * 30.0, "{}", s["height"]);
    assert!(s["scroll"].as_f64().unwrap() > 1200.0 * 25.0, "{}", s["scroll"]);
}

#[test]
fn nested_lists_look_as_in_vs_code() {
    let s = drive(&[("a.md", "- a\n  - b\n    - c\n      - d\n\n1. e\n   - f")], "open a.md");
    let text = s["text"].as_str().unwrap();
    for item in ["\u{2022}\ta", "\u{25e6}\tb", "\u{25aa}\tc", "\u{25aa}\td", "1.\te", "\u{25e6}\tf"] {
        assert!(text.contains(item), "{item:?} in {text:?}");
    }
    // A nested list leaves a gap before the next item, once, however deep it is.
    let height = |page: &str| drive(&[("a.md", page)], "resize 900 100\nopen a.md")["text_height"].as_f64().unwrap();
    let flat = height("- a\n- b\n- c\n- d");
    for nested in ["- a\n  - b\n- c\n- d", "- a\n  - b\n    - c\n- d"] {
        let gap = height(nested) - flat;
        assert!((9.0..11.0).contains(&gap), "{nested:?}: {gap}");
    }
}

#[test]
fn edits_are_never_dropped_silently() {
    // The session is saved a second after a file is opened, and other things
    // also happen before the first key is pressed.
    let files = [("a.txt", "old"), ("b.txt", "b"), ("docs/c.md", "c")];
    std::thread::scope(|scope| {
        for before in ["wait 1500", "wait 1500\ntype Y\nundo\nwait 1500", "open b.txt\nactivate a.txt\ntrash b.txt", "expand docs\nwait 1500"] {
            scope.spawn(move || {
                let folder = Folder::new(&files);
                let edit = format!("folder .\nopen a.txt\n{before}\ntype X");
                let s = folder.drive(&edit);
                assert_eq!((s["text"].as_str(), &s["tabs"][0]["dirty"]), (Some("Xold"), &true.into()), "{before}");
                let folder = Folder::new(&files);
                folder.drive(&format!("{edit}\nsave"));
                assert_eq!(std::fs::read_to_string(folder.path("a.txt")).unwrap(), "Xold", "{before}");
            });
        }
        // Raw text that was already open at launch.
        scope.spawn(|| {
            let folder = Folder::new(&[("a.md", "old")]).remembering();
            folder.drive("open a.md\ntoggle");
            folder.drive("wait 1500\ntype X\nsave");
            assert_eq!(std::fs::read_to_string(folder.path("a.md")).unwrap(), "Xold");
        });
    });
}

#[test]
fn text_that_turns_into_something_else_is_no_longer_editable() {
    let folder = Folder::new(&[("a.txt", "old"), ("new", "\0\0\0")]);
    let s = folder.drive("open a.txt\ncopy-over new a.txt\nwait 500");
    assert_eq!(s["text"].as_str().map(str::trim), Some("Peekabyte can't show this file."));
}

#[test]
fn a_recovered_edit_is_shown_wherever_the_file_is() {
    let folder = Folder::new(&[("in/a.md", "a"), ("out/b.txt", "old")]).remembering();
    folder.run("folder in\nopen out/b.txt\ntype X\nwait 2500\nkill");
    let s = folder.peek();
    assert_eq!((names(&s), s["text"].as_str(), &s["tabs"][0]["dirty"]), (vec!["b.txt"], Some("Xold"), &true.into()));
    folder.drive("type Y\nsave");
    assert_eq!(std::fs::read_to_string(folder.path("out/b.txt")).unwrap(), "YXold");
}

#[test]
fn a_document_that_leads_to_something_else_is_not_opened() {
    let page = "[link](report.docx) [real](real.docx) [linked](linked.docx) [notes](notes)";
    let folder = Folder::new(&[("a.md", page), ("x/run.terminal", "<plist/>"), ("real.docx", "PK"), ("notes.md", "n")]);
    for (from, to) in [("report.docx", "x/run.terminal"), ("linked.docx", "real.docx"), ("notes", "notes.md")] {
        std::os::unix::fs::symlink(to, folder.path(from)).unwrap();
    }
    let click = |n: usize| folder.drive(&format!("open a.md\nclick-link {n}"));
    let s = click(0);
    assert_eq!((s["notice"].as_str(), s["opened_outside"].as_array().unwrap().len()), (Some("Peekabyte can't show this file"), 0));
    // macOS is given the file itself, never a link to it.
    for n in [1, 2] {
        assert!(click(n)["opened_outside"][0].as_str().unwrap().ends_with("/real.docx"));
    }
    assert_eq!(names(&click(3)), ["a.md", "notes"]);
}

#[test]
fn an_image_in_a_tiny_window_does_no_harm() {
    let folder = Folder::new(&[("a.svg", SVG)]);
    for size in ["100 100", "200 800", "900 35"] {
        let s = folder.drive(&format!("open a.svg\nresize {size}\nzoom in\nzoom reset\nresize 900 700\nwait-images"));
        assert!(s["image_zoom"].as_f64().unwrap() > 0.2, "{size}: {s}");
    }
    // macOS keeps to this while the edge of the window is dragged.
    assert_eq!(folder.drive("wait 1")["least_size"], serde_json::json!([400.0, 270.0]));
}

/// A picture that takes little space on disk and four bytes per pixel in memory.
fn bmp(width: u32, height: u32) -> Vec<u8> {
    let row = width.div_ceil(32) * 4;
    let mut out = b"BM".to_vec();
    for n in [62 + row * height, 0, 62, 40, width, height, 1 | 1 << 16, 0, row * height, 2835, 2835, 2, 2, 0xff_0000, 0x00_00ff] {
        out.extend(n.to_le_bytes());
    }
    out.resize((62 + row * height) as usize, 0);
    out
}

#[test]
fn images_load_once_and_then_rest() {
    let tall = SVG.replace("2000", "800").replace("1000", "6000");
    let files = [("tall.md", "![x](tall.svg)"), ("tall.svg", tall.as_str()), ("two.md", "![x](1.bmp) ![x](2.bmp)")];
    std::thread::scope(|scope| {
        for (script, most) in [("open tall.md", 1), ("open two.md", 1), ("open tall.svg\nzoom in\nzoom in\nzoom in", 4), ("open two.md\nscroll-y 3900", 2)] {
            scope.spawn(move || {
                let folder = Folder::new(&files);
                std::fs::write(folder.path("1.bmp"), bmp(1700, 8000)).unwrap();
                std::fs::write(folder.path("2.bmp"), bmp(1700, 8001)).unwrap();
                let s = folder.drive(&format!("{script}\nwait 2000"));
                assert!(s["images"]["loads"].as_u64().unwrap() <= most, "{script}: {}", s["images"]);
            });
        }
    });
}

#[test]
fn scrolling_takes_little_memory() {
    // The graphics chip would draw faster, but takes 100 MB for it.
    let part = format!("{}![x](a.svg)\n\n", "Some `code` and [a link](b.md) in a line of text.\n\n".repeat(20));
    let folder = Folder::new(&[("a.md", &part.repeat(12)), ("a.svg", SVG)]);
    let steps: String = (1..200).map(|i| format!("scroll-y {}\n", i * 50)).collect();
    let s = folder.drive(&format!("open a.md\nwait-images\n{steps}"));
    assert!(s["scroll"].as_f64().unwrap() > 9000.0, "{}", s["scroll"]);
    let most = s["most_mb"].as_u64().unwrap();
    assert!((10..90).contains(&most), "{most} MB");
}

#[test]
fn a_flicked_page_is_not_kept_several_times() {
    // As from a finger on a trackpad. macOS holds on to three pictures of whatever is
    // drawn again with each step, and more while the screen still shows them.
    let part = format!("{}![x](a.svg)\n\n", "Some `code` and [a link](b.md) in a line of text.\n\n".repeat(20));
    let folder = Folder::new(&[("a.md", &part.repeat(40)), ("a.svg", SVG)]);
    let s = folder.drive(&format!("open a.md\nwait-images\n{}", "flick 300\nwait-flick\n".repeat(2)));
    if !s["may_flick"].as_bool().unwrap() {
        return eprintln!("skipped: macOS does not let this terminal send events");
    }
    assert!(s["scroll"].as_f64().unwrap() > 9000.0, "{}", s["scroll"]);
    let pictures = s["pictures"].as_f64().unwrap();
    assert!((1.0..2.0).contains(&pictures), "{pictures} times what is seen");
}

#[test]
fn only_a_page_that_rushes_past_is_less_sharp() {
    // Each step then needs new pictures of all that is seen, while the screen still
    // shows the last few. Nobody can read it, so it gets a quarter of the pixels.
    let text = "Some `code` and [a link](b.md) in a line of text.\n\n".repeat(4000);
    let flick = &|script: &str| {
        let s = Folder::new(&[("a.md", &text)]).drive(&format!("open a.md\n{script}"));
        let sharp = |key: &str| s[key].as_f64().unwrap();
        (s["may_flick"].as_bool().unwrap() && sharp("scale") > 1.0).then(|| (sharp("least_sharp"), sharp("sharpness"), sharp("scroll")))
    };
    let scripts = [
        "flick 1500\nwait-flick\nwait 300",
        "flick 1500\nwait-flick\nflick -900\nwait-flick\nwait 300",
        "flick 60\nwait-flick",
        "scroll-y 9000\nwait 200\nscroll-y 30000\nwait-flick",
    ];
    let done: Vec<_> = std::thread::scope(|s| {
        let runs = scripts.map(|script| s.spawn(move || flick(script)));
        runs.into_iter().map(|run| run.join().unwrap()).collect()
    });
    let [Some(rushing), Some(back), Some(reading), Some(jumping)] = done[..] else {
        return eprintln!("skipped: it takes a sharp screen and a terminal that may send events");
    };
    assert!(rushing.2 > 9000.0 && back.2 > 1000.0 && reading.2 > 500.0 && jumping.2 > 9000.0, "they all moved");
    assert_eq!((rushing.0, rushing.1), (0.5, 1.0), "less sharp on the way, and sharp again after");
    assert_eq!((back.0, back.1), (0.5, 1.0));
    assert_eq!((reading.0, reading.1), (1.0, 1.0));
    assert_eq!((jumping.0, jumping.1), (1.0, 1.0));
}

#[test]
fn drawings_are_not_kept_as_pixels_unless_they_are_slow() {
    let dot = |i: u32| format!("<circle cx='{}' cy='{}' r='9' fill='none' stroke='#ff0000'/>", i % 1999, i % 997);
    let slow = SVG.replace("</svg>", &((0..60_000).map(dot).collect::<String>() + "</svg>"));
    let folder = Folder::new(&[("quick.md", "![x](quick.svg)"), ("quick.svg", SVG), ("slow.md", "![x](slow.svg)"), ("slow.svg", &slow), ("b.md", "b")]);
    let show = |script: &str| {
        let s = folder.drive(&format!("{script}\nwait-images\nwait 100\nfind-color ff0000"));
        assert!(s["color_at"].is_array(), "{script}: it is on screen: {s}");
        s["images"]["bytes"].as_u64().unwrap()
    };
    assert_eq!(show("open quick.md"), 0);
    assert_eq!(show("open quick.svg\nwait-images\nzoom in"), 0);
    assert_eq!(show("open quick.md\nwait-images\nopen b.md\nopen quick.md"), 0);
    assert!(show("open slow.md") > 1_000_000);
}

#[test]
fn drawings_out_of_sight_are_let_go_without_a_pause() {
    // The second time past, they are made right when they are drawn.
    let names: Vec<_> = (0..30).map(|i| format!("{i}.svg")).collect();
    let page: String = names.iter().map(|n| format!("![x]({n})\n\n{}", "Text.\n\n".repeat(20))).collect();
    let tall = SVG.replacen("<svg", "<svg id='tall'", 1);
    let mut files = vec![("a.md", page.as_str())];
    files.extend(names.iter().map(|n| (n.as_str(), tall.as_str())));
    let past = |wait: &str| (0..80).map(|i| format!("scroll-y {}{wait}\n", i * 500)).collect::<String>();
    let s = Folder::new(&files).drive(&format!("open a.md\nwait-images\n{}{}", past("\nwait-images"), past("")));
    assert_eq!(s["images"]["loads"], 30, "all of them were seen");
    let kept = s["images"]["shown"].as_u64().unwrap();
    assert!((1..=8).contains(&kept), "{kept} are kept");
}

#[test]
fn images_out_of_sight_are_let_go() {
    let names: Vec<_> = (0..12).map(|i| format!("{i}.bmp")).collect();
    let page: String = names.iter().map(|n| format!("![x]({n})\n\n")).collect();
    let folder = Folder::new(&[("a.md", &page)]);
    for (i, name) in names.iter().enumerate() {
        std::fs::write(folder.path(name), bmp(1700, 1000 + i as u32)).unwrap();
    }
    let steps: String = (0..12).map(|i| format!("scroll-y {}\nwait-images\n", i * 400)).collect();
    let s = folder.drive(&format!("resize 900 700\nopen a.md\n{steps}wait 2500"));
    let (shown, loads) = (s["images"]["shown"].as_u64().unwrap(), s["images"]["loads"].as_u64().unwrap());
    // What is on screen, and one more screen on each side.
    assert!((2..=5).contains(&shown), "{}", s["images"]);
    assert!(loads >= 9, "{}", s["images"]);
    // Going a little back and forth loads nothing again.
    let back = folder.drive(&format!("resize 900 700\nopen a.md\n{steps}wait 2500\nscroll-y 4200\nwait 200\nscroll-y 4400\nwait 300"));
    assert_eq!(back["images"]["loads"], loads);
}

#[test]
fn the_keyboard_stays_with_the_content() {
    let folder = Folder::new(&[("a.md", "a"), ("b.txt", "b")]);
    let focus = |script: &str| folder.drive(script)["focus"].as_str().unwrap().to_owned();
    assert_eq!(focus("open a.md\ntoggle\nzoom in"), "editor");
    assert_eq!(focus("open a.md\ntoggle\nwrite a.md new\nwait 500"), "editor");
    assert_eq!(focus("open b.txt\nopen a.md\ntoggle\nactivate b.txt"), "editor");
    assert_eq!(focus("open a.md\ntoggle\nopen b.txt\nclose\ntoggle"), "page");
    // A click in the list leaves the arrow keys there.
    assert_eq!(focus("folder .\nfocus-sidebar\nclick a.md\nclick b.txt\nzoom in"), "other");
}

#[test]
fn a_closed_window_stops_its_moving_image() {
    let folder = Folder::new(&[("one/a.md", "a"), ("two/b.md", "b")]);
    // Two frames of 2 by 1 pixels, for ever.
    let frame = b"!\xf9\x04\0\x05\0\0\0,\0\0\0\0\x02\0\x01\0\0\x02\x02D\x01\0";
    let head = b"GIF89a\x02\0\x01\0\x80\0\0\0\0\0\xff\xff\xff!\xff\x0bNETSCAPE2.0\x03\x01\0\0\0";
    std::fs::write(folder.path("two/m.gif"), [head.as_slice(), frame, frame, b";"].concat()).unwrap();
    let open = "open-path one\nopen-path two/m.gif\nwait 200\nwatch-image";
    assert_eq!(folder.drive(open)["image_alive"], true);
    assert_eq!(folder.drive(&format!("{open}\nclose-window\nwait 300"))["image_alive"], false);
}

#[test]
fn the_plus_button_opens_what_is_picked() {
    let folder = Folder::new(&[("one/a.md", "a"), ("two/b.md", "b")]);
    let after = |pick: &str| -> Vec<(String, u64)> {
        let s = folder.drive(&format!("open-path one\n{pick}\nclick-plus"));
        let name = |w: &Value| w["folder"].as_str().unwrap().rsplit('/').next().unwrap().to_owned();
        s["windows"].as_array().unwrap().iter().map(|w| (name(w), w["tabs"].as_u64().unwrap())).collect()
    };
    let w = |name: &str, tabs| (name.to_owned(), tabs);
    assert_eq!(after("pick two"), [w("one", 0), w("two", 0)]);
    assert_eq!(after("pick one/a.md"), [w("one", 1)]);
    // Cancelled.
    assert_eq!(after("wait 1"), [w("one", 0)]);
    // An empty window is used, not left behind.
    let s = folder.drive("pick two\nclick-plus");
    assert_eq!((s["windows"].as_array().unwrap().len(), tree(&s)), (1, vec!["b.md"]));
}

#[test]
fn a_button_hides_the_sidebar_and_brings_it_back() {
    let folder = project();
    let open = "folder .\nclick a.md\nfocus-sidebar";
    let before = folder.drive(open);
    let hidden = folder.drive(&format!("{open}\nclick-sidebar-button"));
    assert_eq!((hidden["sidebar_width"].as_f64(), before["sidebar_width"].as_f64()), (Some(0.0), Some(260.0)));
    assert!(hidden["page_width"].as_f64().unwrap() > before["page_width"].as_f64().unwrap() + 200.0);
    // The arrow keys would do nothing in a list that can't be seen.
    assert_eq!((before["focus"].as_str(), hidden["focus"].as_str()), (Some("other"), Some("page")));
    let back = folder.drive(&format!("{open}\nclick-sidebar-button\nclick-sidebar-button"));
    assert_eq!((&back["sidebar_width"], tree(&back)), (&before["sidebar_width"], tree(&before)));
}

#[test]
fn no_line_is_left_where_the_sidebar_was() {
    let folder = Folder::new(&[("a.md", "")]);
    let lines = |script: &str| folder.drive(&format!("folder .\nopen a.md\n{script}wait 100"))["lines_across"].clone();
    assert_eq!(lines(""), serde_json::json!([260, 261]));
    assert_eq!(lines("sidebar\n"), serde_json::json!([]));
    assert_eq!(lines("sidebar\nresize 1000 700\nsidebar\n"), serde_json::json!([260, 261]));
}

#[test]
fn a_sidebar_hidden_at_launch_comes_back_whole() {
    let folder = Folder::new(&[("a.md", "")]).remembering();
    folder.drive("folder .\nopen a.md\nsidebar");
    let hidden = folder.drive("wait 100");
    assert_eq!((&hidden["lines_across"], hidden["sidebar_width"].as_f64()), (&serde_json::json!([]), Some(0.0)));
    let shown = folder.drive("sidebar\nwait 100");
    assert_eq!((&shown["lines_across"], shown["sidebar_width"].as_f64()), (&serde_json::json!([260, 261]), Some(260.0)));
    assert_eq!(tree(&shown), ["a.md"]);
}

#[test]
fn the_light_theme_colors_everything_and_is_remembered() {
    let folder = Folder::new(&[("a.md", "text"), ("b.rs", "fn main() {}")]).remembering();
    let ends = |s: &Value| (s["edge_colors"][0].as_str().unwrap().to_owned(), s["edge_colors"][1].as_str().unwrap().to_owned());
    let dark = ("181818".to_owned(), "1f1f1f".to_owned());
    let light = ("f8f8f8".to_owned(), "ffffff".to_owned());
    assert_eq!(ends(&folder.drive("folder .\nopen a.md\nwait 100")), dark);
    // Both the page and raw text, while they are on show.
    assert_eq!(ends(&folder.drive("theme light\nwait 100")), light);
    assert_eq!(ends(&folder.drive("open b.rs\nwait 100")), light);
    assert_eq!(ends(&folder.drive("theme dark\nwait 100")), dark);
}

#[test]
fn the_theme_can_follow_the_system() {
    let folder = Folder::new(&[("a.md", "text")]);
    let page = |script: &str| folder.drive(&format!("open a.md\n{script}\nwait 100"))["edge_colors"][1].clone();
    assert_eq!(page("system light"), "1f1f1f");
    assert_eq!(page("theme system\nsystem light"), "ffffff");
    assert_eq!(page("system light\ntheme system\nsystem dark"), "1f1f1f");
}

#[test]
fn changing_the_theme_loses_nothing() {
    let folder = Folder::new(&[("a.txt", &long("a")), ("docs/b.md", "b")]);
    let s = folder.drive("folder .\nexpand docs\nopen a.txt\ncursor 2100\nscroll-to 2000\ntype new\ntheme light");
    assert!(s["text"].as_str().unwrap().contains("new"), "{s}");
    assert_eq!(s["tabs"][0]["dirty"], true);
    assert!(s["anchor"].as_u64().unwrap() > 1800, "{}", s["anchor"]);
    assert_eq!(tree(&s), ["vdocs", "  b.md", "a.txt"]);
    assert!(s["chosen"].as_str().unwrap().ends_with("/a.txt"), "{}", s["chosen"]);
}

/// The line numbers on show, and which of them stands out.
fn numbers(state: &Value) -> (Vec<u64>, u64) {
    let shown = state["lines"]["shown"].as_array().unwrap_or(&Vec::new()).iter().map(|n| n.as_u64().unwrap()).collect();
    (shown, state["lines"]["active"].as_u64().unwrap_or(0))
}

#[test]
fn raw_text_has_line_numbers() {
    let folder = Folder::new(&[("a.rs", "fn a() {\n}\n\nfn b() {}\n"), ("b.md", "# Title\n\ntext"), ("empty.txt", "")]);
    // The empty line after the last line break counts, as in VS Code.
    assert_eq!(numbers(&folder.drive("open a.rs")), (vec![1, 2, 3, 4, 5], 1));
    assert_eq!(numbers(&folder.drive("open a.rs\ncursor 11")), (vec![1, 2, 3, 4, 5], 3));
    assert_eq!(numbers(&folder.drive("open empty.txt")), (vec![1], 1));
    // A rendered page has none, its raw text does.
    assert_eq!(numbers(&folder.drive("open b.md")), (vec![], 0));
    assert_eq!(numbers(&folder.drive("open b.md\ntoggle")), (vec![1, 2, 3], 1));
}

#[test]
fn line_numbers_follow_typing_and_scrolling() {
    let folder = Folder::new(&[("a.txt", "one\ntwo\n"), ("long.txt", &"line\n".repeat(20_000)), ("huge.txt", &"another line\n".repeat(60_000))]);
    assert_eq!(numbers(&folder.drive("open a.txt\ncursor 3\ntype \\nnew")), (vec![1, 2, 3, 4], 2));
    assert_eq!(numbers(&folder.drive("open a.txt\ncursor 3\ntype \\nnew\nundo\nundo\nundo\nundo")).0, [1, 2, 3]);
    assert_eq!(numbers(&folder.drive("open a.txt\nselect 0 8\npaste x")).0, [1]);
    for (name, width) in [("long.txt", 5), ("huge.txt", 13)] {
        let s = folder.drive(&format!("open {name}\nscroll-to {}", 10_000 * width));
        let (shown, _) = numbers(&s);
        // The line scrolled to is the 10,001st.
        assert!(shown[0].abs_diff(10_001) <= 1 && shown.len() > 20, "{name}: {shown:?}");
        assert!(shown.windows(2).all(|w| w[1] == w[0] + 1), "{name}: {shown:?}");
    }
}

#[test]
fn a_wrapped_line_has_one_number_and_every_number_its_line() {
    let text = format!("short\n{}\nlast", "many words ".repeat(60));
    let folder = Folder::new(&[("a.txt", &text), ("wide.rs", &format!("a\n{}\nb", "x".repeat(5000)))]);
    for zoom in ["", "\nzoom in\nzoom in\nzoom in"] {
        let s = folder.drive(&format!("resize 900 700\nopen a.txt{zoom}"));
        assert_eq!(numbers(&s).0, [1, 2, 3]);
        // Each number is level with the first row of its line.
        assert_eq!(s["lines"]["tops"], s["lines"]["text_tops"], "{}", s["lines"]);
        let tops = s["lines"]["tops"].as_array().unwrap();
        let gap = |i: usize| tops[i + 1].as_f64().unwrap() - tops[i].as_f64().unwrap();
        assert!(gap(1) > 3.0 * gap(0), "{tops:?}");
    }
    // They stay in place while a long line scrolls sideways.
    let s = folder.drive("open wide.rs\nselect 3000 1\nfind\nfind-type b\nselect 4000 5\nshow-selection");
    assert!(s["lines"]["scrolled_right"].as_f64().unwrap() > 1000.0, "{}", s["lines"]);
    assert_eq!((s["lines"]["left"].as_f64(), numbers(&s).0), (Some(0.0), vec![1, 2, 3]));
}

#[test]
fn line_numbers_make_room_for_themselves() {
    let width = |lines: usize| {
        let s = drive(&[("a.txt", &"x\n".repeat(lines))], "open a.txt");
        s["lines"]["width"].as_f64().unwrap()
    };
    assert_eq!(width(5), width(500));
    assert!(width(20_000) > width(500));
    // Also while typing.
    let s = drive(&[("a.txt", &"x\n".repeat(9_998))], "open a.txt\ntype \\n\\n\\n");
    assert_eq!(s["lines"]["width"].as_f64().unwrap(), width(20_000));
}

fn library() -> Folder {
    let filler = long("other");
    Folder::new(&[
        ("a.md", &format!("# Harbor\n\n{filler}The [harbor](harbor.md) is *here*. A harbor.\n\n{filler}")),
        ("docs/b.rs", &format!("{}    let harbor = 1;\n{}", "// line\n".repeat(300), "// line\n".repeat(300))),
        ("docs/c.txt", "nothing"),
        ("z.txt", "HARBOR"),
    ])
}

fn results(state: &Value) -> Vec<&str> {
    state["search"]["rows"].as_array().unwrap().iter().map(|r| r.as_str().unwrap()).collect()
}

#[test]
fn searching_the_folder_lists_every_match_by_file() {
    let s = library().drive("folder .\nsearch-folder\nsearch-type harbor\nwait-search");
    assert_eq!(results(&s), [
        "v a.md  4", "  # [Harbor]", "  The [[harbor]](harbor.md) is *here*. A harbor.", "  The [harbor]([harbor].md) is *here*. A harbor.",
        "  \u{2026}he [harbor](harbor.md) is *here*. A [harbor].", "v b.rs docs 1", "  let [harbor] = 1;", "v z.txt  1", "  [HARBOR]",
    ]);
    assert_eq!((s["search"]["status"].as_str(), s["focus"].as_str()), (Some("6 results in 3 files"), Some("search")));
    let s = library().drive("folder .\nsearch-folder\nsearch-type nowhere\nwait-search");
    assert_eq!((s["search"]["status"].as_str(), results(&s).len()), (Some("No results"), 0));
    let s = library().drive("folder .\nsearch-folder\nsearch-type harbor\nwait-search\nsearch-type \nwait-search");
    assert_eq!((s["search"]["status"].as_str(), results(&s).len()), (Some(""), 0));
}

#[test]
fn a_result_opens_its_file_at_the_match() {
    let folder = library();
    let start = "folder .\nsearch-folder\nsearch-type harbor\nwait-search";
    // Raw text: the third match of the list is the first in this file.
    let s = folder.drive(&format!("{start}\nsearch-click 6"));
    assert_eq!((names(&s), s["tabs"][0]["temporary"].as_bool()), (vec!["b.rs"], Some(true)));
    assert_eq!((s["find"]["current"].as_u64(), s["find"]["on_screen"].as_bool(), s["find"]["marked"].as_bool()), (Some(1), Some(true), Some(true)), "{}", s["find"]);
    assert!(numbers(&s).0.contains(&301), "{}", s["lines"]);
    // The keyboard stays with the list, so that the next one is a key away.
    assert_eq!(s["focus"], "search");
    assert_eq!(folder.drive(&format!("{start}\nsearch-double-click 6"))["tabs"][0]["temporary"], false);
    // A page: the address of the link is not on it, so its three matches are
    // the title, the link and the last word.
    for (row, at) in [(1, 1), (2, 2), (4, 3)] {
        let s = folder.drive(&format!("{start}\nsearch-click {row}"));
        assert_eq!((s["find"]["current"].as_u64(), s["find"]["total"].as_u64(), s["find"]["on_screen"].as_bool()), (Some(at), Some(3), Some(true)), "row {row}: {}", s["find"]);
    }
    // From one result to another in the same file.
    let s = folder.drive(&format!("{start}\nsearch-click 4\nsearch-click 1"));
    assert_eq!((s["find"]["current"].as_u64(), s["scroll"].as_f64()), (Some(1), Some(0.0)));
}

#[test]
fn the_keyboard_walks_through_the_results() {
    let folder = library();
    let start = "folder .\nsearch-folder\nsearch-type harbor\nwait-search";
    let chosen = |keys: &str| folder.drive(&format!("{start}{keys}"))["search"]["chosen"].as_i64().unwrap();
    // Only matches are stops, not the names of files.
    assert_eq!(chosen(""), -1);
    assert_eq!(chosen("\nsearch-key down"), 1);
    assert_eq!(chosen(&"\nsearch-key down".repeat(5)), 6);
    assert_eq!(chosen("\nsearch-key up"), 8);
    assert_eq!(names(&folder.drive(&format!("{start}\nsearch-key return"))), ["a.md"]);
    assert_eq!(names(&folder.drive(&format!("{start}\nsearch-key up\nsearch-key return"))), ["z.txt"]);
    // A folded file is passed over.
    let s = folder.drive(&format!("{start}\nsearch-click 0\nsearch-key down"));
    assert_eq!((results(&s)[..3].to_vec(), s["search"]["chosen"].as_i64()), (vec!["> a.md  4", "v b.rs docs 1", "  let [harbor] = 1;"], Some(2)));
    let s = folder.drive(&format!("{start}\nsearch-key escape"));
    assert_eq!((s["search"]["open"].as_bool(), s["focus"].as_str(), tree(&s).len()), (Some(false), Some("page"), 3));
}

#[test]
fn the_last_query_wins_and_is_remembered() {
    let folder = library();
    let s = folder.drive("folder .\nsearch-folder\nsearch-type h && search-type ha && search-type nothing\nwait-search\nwait 200");
    assert_eq!(results(&s), ["v c.txt docs 1", "  [nothing]"]);
    let s = folder.drive("folder .\nsearch-folder\nsearch-type nothing\nwait-search\nsearch-key escape\nsearch-folder\nwait-search");
    assert_eq!((s["search"]["query"].as_str(), results(&s).len()), (Some("nothing"), 2));
    // What is selected in the text is what to look for.
    let s = folder.drive("folder .\nopen z.txt\nselect 0 4\nsearch-folder\nwait-search");
    assert_eq!((s["search"]["query"].as_str(), s["search"]["status"].as_str()), (Some("HARB"), Some("6 results in 3 files")));
}

#[test]
fn search_has_a_button_and_the_explorer_comes_back() {
    let folder = library();
    let s = folder.drive("folder .\nclick-search-button");
    assert_eq!((s["search"]["open"].as_bool(), s["focus"].as_str()), (Some(true), Some("search")));
    let s = folder.drive("folder .\nclick-search-button\nclick-explorer-button");
    assert_eq!((s["search"]["open"].as_bool(), tree(&s).len()), (Some(false), 3));
    // Also when the sidebar is hidden.
    let s = folder.drive("folder .\nsidebar\nsearch-folder");
    assert!(s["sidebar_width"].as_f64().unwrap() > 100.0);
    // Without a folder there is nothing to search.
    let s = folder.drive("search-folder");
    assert_eq!((s["search"]["open"].as_bool(), s["notice"].as_str()), (Some(false), Some("Open a folder to search in it")));
    // Another folder has other results.
    assert_eq!(folder.drive("folder .\nsearch-folder\nfolder docs")["search"]["open"], false);
}

#[test]
fn search_sees_unsaved_edits() {
    let folder = Folder::new(&[("a.txt", "one\ntwo\n"), ("b.txt", "three")]);
    let s = folder.drive("folder .\nopen a.txt\ntype fresh \nsearch-folder\nsearch-type fresh\nwait-search\nsearch-click 1");
    assert_eq!((results(&s), s["find"]["current"].as_u64()), (vec!["v a.txt  1", "  [fresh] one"], Some(1)));
    // Typing on takes the marks away.
    let s = folder.drive("folder .\nopen a.txt\nsearch-folder\nsearch-type two\nwait-search\nsearch-click 1\ntype x");
    assert_eq!(s["find"]["total"], 0);
}

#[test]
fn a_result_that_is_gone_does_no_harm() {
    let folder = library();
    let start = "folder .\nsearch-folder\nsearch-type harbor\nwait-search";
    let s = folder.drive(&format!("{start}\ndelete z.txt\nsearch-click 8"));
    assert!(s["notice"].as_str().unwrap().starts_with("Not found"), "{}", s["notice"]);
    folder.drive(&format!("{start}\nwrite docs/b.rs é\nsearch-click 6"));
    let s = folder.drive(&format!("{start}\nwrite a.md é harbor\nsearch-click 4\nzoom in\ntheme light"));
    assert_eq!(s["find"]["current"], 1);
}

#[test]
fn far_too_many_results_are_cut() {
    let folder = Folder::new(&[("a.txt", &"e\n".repeat(12_000)), ("b.txt", "e")]);
    let s = folder.drive("folder .\nsearch-folder\nsearch-type e\nwait-search");
    assert_eq!(s["search"]["status"], "More than 10000 results. Only the first are shown.");
}

#[test]
fn escape_in_the_text_puts_find_away() {
    let folder = library();
    for file in ["a.md", "z.txt"] {
        let s = folder.drive(&format!("open {file}\nfind\nfind-type harbor\nfocus-content\npress-escape"));
        assert_eq!((s["find"]["open"].as_bool(), s["find"]["total"].as_u64()), (Some(false), Some(0)), "{file}");
    }
    let s = folder.drive("folder .\nsearch-folder\nsearch-type harbor\nwait-search\nsearch-click 1\nfocus-content\npress-escape");
    assert_eq!((s["find"]["total"].as_u64(), s["search"]["open"].as_bool()), (Some(0), Some(true)));
}

/// A PDF with one page for each size, filled with its color. The last part goes
/// into the description of the page.
fn pdf(pages: &[(u32, u32, &str, &str)]) -> String {
    let look = |(width, height, color, more): &(u32, u32, &str, &str)| {
        (format!("/MediaBox[0 0 {width} {height}]{more}"), format!("{color} rg 0 0 {width} {height} re f"))
    };
    pdf_of(&pages.iter().map(look).collect::<Vec<_>>())
}

/// A PDF with pages of 600x800 that have lines of text, 30 apart. The first is
/// 300 from the top and 100 from the left, and the letters take 4 to 15.
fn text_pdf(pages: &[(&str, &str)]) -> String {
    let look = |(text, more): &(&str, &str)| {
        let lines: String = text.lines().map(|l| format!("({l}) Tj 0 -30 Td ")).collect();
        let font = "/Resources<</Font<</F<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>>>>>";
        (format!("/MediaBox[0 0 600 800]{font}{more}"), format!("BT /F 20 Tf 100 500 Td {lines}ET"))
    };
    pdf_of(&pages.iter().map(look).collect::<Vec<_>>())
}

/// A PDF from the description and the content of each page. The first page is
/// object 3, the next is 5.
fn pdf_of(pages: &[(String, String)]) -> String {
    let kids: String = (0..pages.len()).map(|i| format!("{} 0 R ", 3 + 2 * i)).collect();
    let mut objects = vec!["<</Type/Catalog/Pages 2 0 R>>".to_owned(), format!("<</Type/Pages/Count {}/Kids[{kids}]>>", pages.len())];
    for (i, (about, content)) in pages.iter().enumerate() {
        objects.push(format!("<</Type/Page/Parent 2 0 R/Contents {} 0 R{about}>>", 4 + 2 * i));
        objects.push(format!("<</Length {}>>stream\n{content}\nendstream", content.len()));
    }
    let mut out = "%PDF-1.4\n".to_owned();
    let mut places = String::new();
    for (i, object) in objects.iter().enumerate() {
        places += &format!("{:010} 00000 n \n", out.len());
        out += &format!("{} 0 obj{object}endobj\n", i + 1);
    }
    let start = out.len();
    out + &format!("xref\n0 {}\n0000000000 65535 f \n{places}trailer<</Size {0}/Root 1 0 R>>\nstartxref\n{start}\n%%EOF", objects.len() + 1)
}

const RED: &str = "1 0 0";
const GRAY: &str = "0.5 0.5 0.5";

#[test]
fn a_pdf_shows_its_pages() {
    let folder = Folder::new(&[("a.pdf", &pdf(&[(600, 800, RED, ""), (600, 800, "0 0 1", ""), (600, 800, GRAY, "")]))]);
    let s = folder.drive("resize 1000 700\nopen a.pdf\nwait 50");
    assert_eq!((s["pdf"]["pages"].as_u64(), s["pdf"]["page"].as_u64()), (Some(3), Some(1)));
    // The space beside the page, and the page.
    assert_eq!(s["pdf"]["colors"], serde_json::json!(["1f1f1f", "ff0000", "1f1f1f"]));
    let s = folder.drive("resize 1000 700\nopen a.pdf\npdf-scroll 0.5\nwait 50");
    assert_eq!((s["pdf"]["page"].as_u64(), s["pdf"]["colors"][1].as_str()), (Some(2), Some("0000ff")));
    let s = folder.drive("resize 1000 700\nopen a.pdf\ntheme light\npdf-scroll 1\nwait 50");
    assert_eq!((s["pdf"]["is_at_end"].as_bool(), s["pdf"]["colors"][0].as_str()), (Some(true), Some("ffffff")));
    // Nothing of it stays behind.
    let s = folder.drive("open a.pdf\nclose\nwait 50");
    assert_eq!((&s["pdf"], s["tabs"].as_array().unwrap().len()), (&Value::Null, 0));
}

#[test]
fn a_pdf_at_rest_holds_one_picture_and_nothing_else() {
    let folder = Folder::new(&[("gray.pdf", &pdf(&[(600, 800, GRAY, ""); 9])), ("red.pdf", &pdf(&[(600, 800, RED, ""); 9]))]);
    let moving = folder.drive("open gray.pdf\nwait-drawn\npdf-step 30 && pdf-step 30");
    assert_eq!((moving["pdf"]["is_document_open"].as_bool(), moving["pdf"]["has_spare"].as_bool()), (Some(true), Some(true)));
    let per_pixel = |s: &Value| s["pdf"]["picture_bytes"].as_f64().unwrap() / s["pdf"]["pixels"].as_f64().unwrap();
    assert!(per_pixel(&moving) >= 4.0);
    for (file, most) in [("gray.pdf", 1.2), ("red.pdf", 4.2)] {
        let s = folder.drive(&format!("open {file}\npdf-step 30\npdf-step 30\nwait 600"));
        assert_eq!((s["pdf"]["is_document_open"].as_bool(), s["pdf"]["has_spare"].as_bool()), (Some(false), Some(false)));
        assert!(per_pixel(&s) <= most, "{file}: {}", per_pixel(&s));
        // Going on from there looks the same.
        let color = s["pdf"]["colors"][1].clone();
        assert_eq!(folder.drive(&format!("open {file}\nwait 600\npdf-step 90\npdf-step -20"))["pdf"]["colors"][1], color);
    }
}

#[test]
fn a_pdf_keeps_its_place() {
    let folder = Folder::new(&[("a.pdf", &pdf(&[(600, 800, GRAY, ""); 20])), ("b.md", "text")]).remembering();
    let page = |script: &str| folder.drive(&format!("resize 1000 700\nopen a.pdf\npdf-scroll 0.5{script}"))["pdf"]["page"].as_u64().unwrap();
    let start = page("");
    assert!((10..=11).contains(&start));
    for script in ["\nzoom in\nzoom in", "\nresize 600 500", "\nsidebar", "\ntheme light", "\nopen b.md\nactivate a.pdf", "\nclose\nreopen"] {
        assert_eq!(page(script), start, "{script}");
    }
    // Also in the next session.
    assert_eq!(folder.drive("wait 50")["pdf"]["page"], start);
    let scale = |script: &str| folder.drive(&format!("resize 1000 700\nopen a.pdf{script}"))["pdf"]["scale"].as_f64().unwrap();
    assert!((scale("\nzoom reset\nzoom in") / scale("\nzoom reset") - 1.1).abs() < 0.001);
}

#[test]
fn a_pdf_scrolls_with_the_keyboard() {
    let folder = Folder::new(&[("a.pdf", &pdf(&[(600, 800, GRAY, ""); 9]))]);
    let y = |keys: &str| folder.drive(&format!("resize 1000 700\nopen a.pdf\nfocus-content{keys}"))["pdf"]["y"].as_f64().unwrap();
    assert_eq!((y(""), y("\npress down\npress down\npress up")), (0.0, 40.0));
    assert!(y("\npress space") > 400.0);
    assert_eq!(folder.drive("open a.pdf\nfocus-content\npress end")["pdf"]["is_at_end"], true);
    assert_eq!(y("\npress end\npress home"), 0.0);
}

#[test]
fn sideways_pages_and_odd_sizes_are_drawn_whole() {
    let pages = [(400, 800, RED, "/Rotate 90"), (400, 800, RED, "/Rotate 180"), (3000, 200, RED, ""), (10, 10, RED, "")];
    let folder = Folder::new(&[("a.pdf", &pdf(&pages))]);
    let s = folder.drive("resize 1400 900\nopen a.pdf");
    assert_eq!(s["pdf"]["pages"], 4);
    // Turned, the first page is wide: the middle of it is as red as its edge.
    let one = Folder::new(&[("a.pdf", &pdf(&pages[..1]))]).drive("resize 1400 900\nsidebar\nopen a.pdf");
    assert_eq!(one["pdf"]["colors"][1], "ff0000");
    assert!(one["pdf"]["scale"].as_f64().unwrap() > 1.0);
}

#[test]
fn a_pdf_that_cant_be_shown_says_why() {
    let folder = Folder::new(&[("broken.pdf", "%PDF-1.4 nothing"), ("empty.pdf", ""), ("ok.pdf", &pdf(&[(600, 800, RED, "")]))]);
    std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/locked.pdf"), folder.path("locked.pdf")).unwrap();
    let text = |file: &str| folder.drive(&format!("open ok.pdf\nopen {file}"))["text"].as_str().unwrap().trim().to_owned();
    assert_eq!(text("broken.pdf"), "This PDF can't be read.");
    assert_eq!(text("empty.pdf"), "This PDF can't be read.");
    assert_eq!(text("locked.pdf"), "This PDF needs a password. Peekabyte can't open it.");
    assert_eq!(folder.drive("open broken.pdf\nopen ok.pdf")["pdf"]["pages"], 1);
}

#[test]
fn a_pdf_with_a_form_says_that_it_is_not_all_there() {
    let note = |kind: &str| pdf(&[(600, 800, RED, &format!("/Annots[<</Type/Annot/Subtype/{kind}/Rect[0 0 9 9]>>]"))]);
    let folder = Folder::new(&[("form.pdf", &note("Widget")), ("link.pdf", &note("Link"))]);
    assert_eq!(folder.drive("open form.pdf")["notice"], "Form fields and notes of this PDF are not shown");
    assert_eq!(folder.drive("open link.pdf")["notice"], Value::Null);
}

#[test]
fn a_pdf_that_changes_is_drawn_again_in_place() {
    let folder = Folder::new(&[("a.pdf", &pdf(&[(600, 800, RED, ""); 9])), ("new", &pdf(&[(600, 800, "0 1 0", ""); 9]))]);
    let s = folder.drive("resize 1000 700\nopen a.pdf\npdf-scroll 0.5\nwait 100\ncopy-over new a.pdf\nwait 700");
    assert_eq!((s["pdf"]["page"].as_u64(), s["pdf"]["colors"][1].as_str()), (Some(5), Some("00ff00")));
    // Find, search and saving have nothing to do here and do no harm.
    let s = folder.drive("folder .\nopen a.pdf\nfind\nfind-type a\nfind-key escape\nsearch-folder\nsearch-type obj\nwait-search\nsave\ntoggle\ncopy-all");
    assert!(results(&s).iter().all(|r| !r.contains("a.pdf")), "{:?}", results(&s)[0]);
    let s = folder.drive("open a.pdf\ndelete a.pdf\nwait 600\npdf-step 50");
    assert_eq!(s["tabs"][0]["deleted"], true);
}

#[test]
fn the_count_of_many_matches_can_be_read() {
    let folder = Folder::new(&[("a.md", &"e ".repeat(30_000))]);
    let s = folder.drive("open a.md\nfind\nfind-type e\nfind-key up");
    assert_eq!(s["find"]["label"], "20000 of 20000+");
    assert_eq!(s["find"]["is_label_cut"], false);
}

/// Two pages with text and one without.
fn book() -> Folder {
    let pages = [("Hello wide world\nsecond line", ""), ("Hello again", ""), ("", "")];
    Folder::new(&[("a.pdf", &text_pdf(&pages)), ("b.md", "text")])
}

#[test]
fn text_in_a_pdf_can_be_selected_and_copied() {
    let folder = book();
    let run = |script: &str| folder.drive(&format!("resize 1000 700\nopen a.pdf\n{script}"));
    let selected = |script: &str| run(script)["pdf"]["selected"].clone();
    assert_eq!(selected("pdf-drag 1 98 297 1 500 330"), "Hello wide world\nsecond line");
    // Backwards, and into the next page.
    assert_eq!(selected("pdf-drag 1 193 297 1 153 297"), "wide");
    assert_eq!(selected("resize 600 700\npdf-drag 1 98 330 2 146 297"), "second line\nHello");
    // Past the edge of the window, the pages scroll along.
    let s = run("pdf-drag 1 98 330 2 146 297");
    assert!(s["pdf"]["y"].as_f64().unwrap() > 20.0 && s["pdf"]["selected"].as_str().unwrap().starts_with("second line\nHello"));
    assert_eq!(selected("pdf-click 1 103 297 2"), "Hello");
    assert_eq!(selected("pdf-click 1 103 297 3"), "Hello wide world");
    // A click elsewhere ends it, one with Shift moves its end.
    assert_eq!(selected("pdf-click 1 103 297 2\npdf-click 1 300 100 1"), Value::Null);
    assert_eq!(selected("pdf-drag 1 98 297 1 146 297\npdf-click 1 193 297 1 shift"), "Hello wide");
    assert_eq!(selected("pdf-click 1 400 100 1"), Value::Null);
    assert_eq!(selected("focus-content\npress-select-all"), "Hello wide world\nsecond line\nHello again\n");
    // What is copied is plain text, also of pages that were never on show.
    assert_eq!(run("focus-content\npress-select-all\npdf-copy")["clipboard_text"], "Hello wide world\nsecond line\nHello again\n");
    assert_eq!(run("pdf-copy")["clipboard_text"], Value::Null);
    // It survives zoom and scrolling, but not another file.
    assert_eq!(selected("pdf-click 1 103 297 2\nzoom in\npdf-scroll 1\npdf-scroll 0"), "Hello");
    assert_eq!(selected("pdf-click 1 103 297 2\nopen b.md\nactivate a.pdf"), Value::Null);
}

#[test]
fn text_on_turned_and_cut_pages_is_where_it_looks() {
    let text = "Hello wide world";
    let cut = "/CropBox[50 50 550 700]";
    let turned = format!("{cut}/Rotate 270");
    let pages = [(text, "/Rotate 90"), (text, "/Rotate 180"), (text, cut), (text, turned.as_str())];
    let folder = Folder::new(&[("a.pdf", &text_pdf(&pages))]);
    for (page, x, y) in [(1, 505, 105), (2, 493, 505), (3, 57, 195), (4, 195, 443)] {
        let s = folder.drive(&format!("resize 1000 700\nopen a.pdf\npdf-page {page}\npdf-click {page} {x} {y} 2"));
        assert_eq!(s["pdf"]["selected"], "Hello", "page {page}");
        // The mark is around the point that was clicked.
        let area: Vec<f64> = serde_json::from_value(s["pdf"]["marked"][0].clone()).unwrap();
        let (x, y) = (f64::from(x), f64::from(y));
        assert!(area[0] < x && x < area[2] && area[1] < y && y < area[3], "page {page}: {area:?}");
    }
}

#[test]
fn what_is_selected_in_a_pdf_is_marked_on_screen() {
    let folder = book();
    let s = folder.drive("resize 1000 700\nopen a.pdf\npdf-click 1 103 297 2\nwait 600");
    // Where the letters are on screen, and where the color is.
    let (word, color) = (&s["pdf"]["marked_on_screen"], &s["pdf"]["color_on_screen"]);
    for i in 0..4 {
        let (word, color) = (word[i].as_f64().unwrap(), color[i].as_f64().unwrap());
        assert!((word - color).abs() <= 2.0, "{word} {color} ({i})");
    }
    // At rest there is only the picture, and Apple's part is gone.
    assert_eq!((s["pdf"]["is_document_open"].as_bool(), s["pdf"]["is_text_open"].as_bool()), (Some(false), Some(false)));
    assert_eq!(folder.drive("open a.pdf\nwait 600")["pdf"]["has_read_text"], false);
}

#[test]
fn a_pdf_can_be_searched() {
    let folder = book();
    let run = |script: &str| folder.drive(&format!("resize 1000 700\nopen a.pdf\nfind\nfind-type {script}"));
    let count = |s: &Value| (s["find"]["label"].as_str().unwrap().to_owned(), s["pdf"]["page"].as_u64().unwrap());
    let s = run("hello\nwait-find");
    assert_eq!((count(&s), s["find"]["on_screen"].as_bool(), s["focus"].as_str()), (("1 of 2".to_owned(), 1), Some(true), Some("find")));
    let s = run("hello\nwait-find\nfind-key down");
    assert_eq!((count(&s).0.as_str(), s["find"]["on_screen"].as_bool(), s["pdf"]["y"].as_f64().unwrap() > 300.0), ("2 of 2", Some(true), true));
    // Around at both ends.
    assert_eq!(count(&run("hello\nwait-find\nfind-key down\nfind-key down")).0, "1 of 2");
    assert_eq!(count(&run("hello\nwait-find\nfind-key up")).0, "2 of 2");
    // Lines end where the page does, not the sentence.
    assert_eq!(count(&run("WORLD second\nwait-find")).0, "1 of 1");
    assert_eq!(count(&run("nowhere\nwait-find")).0, "No results");
    assert_eq!(count(&run("hello\nwait-find\nfind-type again\nwait-find")).0, "1 of 1");
    // The match is selected afterwards, and nothing else is kept.
    let s = run("again\nwait-find\nfind-key escape\nwait 600");
    assert_eq!((s["pdf"]["selected"].as_str(), s["pdf"]["has_read_text"].as_bool(), s["focus"].as_str()), (Some("again"), Some(false), Some("page")));
    // What is selected is what to look for, and Find Next goes on from there.
    let s = folder.drive("resize 1000 700\nopen a.pdf\npdf-click 1 103 297 2\nfind\nwait-find");
    assert_eq!((s["find"]["query"].as_str(), count(&s).0.as_str()), (Some("Hello"), "1 of 2"));
    let s = folder.drive("resize 1000 700\nopen a.pdf\npdf-click 1 103 297 2\nfind\nwait-find\nfind-key escape\nfind-next\nwait-find");
    assert_eq!((count(&s).0.as_str(), s["find"]["page"].as_u64()), ("2 of 2", Some(2)));
    // Another file and back, with the bar open.
    let s = run("hello\nwait-find\nopen b.md\nactivate a.pdf\nwait-find");
    assert_eq!(count(&s).0, "1 of 2");
}

#[test]
fn searching_a_long_pdf_starts_at_the_page_on_show() {
    let texts: Vec<String> = (1..=140).map(|i| format!("Page {i}{}", if i % 70 == 0 { " treasure" } else { "" })).collect();
    let pages: Vec<_> = texts.iter().map(|t| (t.as_str(), "")).collect();
    let folder = Folder::new(&[("a.pdf", &text_pdf(&pages)), ("new", &text_pdf(&pages[..80]))]);
    let run = |script: &str| folder.drive(&format!("resize 1000 700\nopen a.pdf\n{script}"));
    let at = |s: &Value| (s["find"]["label"].as_str().unwrap().to_owned(), s["find"]["page"].as_u64().unwrap(), s["find"]["on_screen"].as_bool().unwrap());
    assert_eq!(at(&run("find\nfind-type treasure\nwait-find")), ("1 of 2".to_owned(), 70, true));
    assert_eq!(at(&run("pdf-scroll 0.6\nfind\nfind-type treasure\nwait-find")), ("2 of 2".to_owned(), 140, true));
    assert_eq!(at(&run("pdf-scroll 1\nfind\nfind-type page 1\nwait-find")).1, 140);
    // Nothing from there to the end, so it starts over.
    assert_eq!(at(&run("pdf-scroll 0.8\nfind\nfind-type page 70\nwait-find")), ("1 of 1".to_owned(), 70, true));
    assert_eq!(at(&run("find\nfind-type page\nwait-find")).0, "1 of 140");
    // The file changes while the bar is open.
    let s = run("find\nfind-type treasure\nwait-find\ncopy-over new a.pdf\nwait 700\nwait-find");
    assert_eq!((s["find"]["label"].as_str(), s["pdf"]["pages"].as_u64()), (Some("1 of 1"), Some(80)));
}

#[test]
fn a_pdf_of_pictures_says_that_there_is_no_text() {
    let folder = Folder::new(&[("a.pdf", &pdf(&[(600, 800, RED, ""); 3]))]);
    let s = folder.drive("open a.pdf\nfind\nfind-type a\nwait-find");
    assert_eq!(s["find"]["label"], "No text");
    let s = folder.drive("open a.pdf\npdf-drag 1 50 50 1 300 300");
    assert_eq!((&s["pdf"]["selected"], s["notice"].as_str()), (&Value::Null, Some("This page has no text to select")));
    // A click alone means nothing.
    assert_eq!(folder.drive("open a.pdf\npdf-click 1 50 50 1")["notice"], Value::Null);
}

#[test]
fn links_in_a_pdf_can_be_clicked() {
    let link = |top: u32, action: &str| format!("<</Type/Annot/Subtype/Link/Rect[100 {} 300 {}]{action}>>", 780 - top, 800 - top);
    let links = [
        link(100, "/A<</S/URI/URI(https://example.com/a?b=c)>>"),
        link(150, "/Dest[5 0 R/XYZ 0 500 0]"),
        link(200, "/A<</S/GoTo/D[5 0 R/Fit]>>"),
        link(250, "/A<</S/URI/URI(notes/b.md)>>"),
        link(350, "/A<</S/Launch/F(/System/Applications/Calculator.app)>>"),
        link(400, "/A<</S/JavaScript/JS(app.alert\\(1\\))>>"),
    ];
    let page = ("Hello wide world", &*format!("/Annots[{}]", links.concat()));
    let folder = Folder::new(&[("a.pdf", &text_pdf(&[page, ("two", ""), ("three", "")])), ("notes/b.md", "text")]);
    let run = |script: &str| folder.drive(&format!("resize 1000 700\nopen a.pdf\n{script}"));
    let s = run("pdf-click 1 150 110 1");
    assert_eq!(s["opened_outside"], serde_json::json!(["https://example.com/a?b=c"]));
    // To a height on a page, and to a whole page.
    assert_eq!(run("pdf-click 1 150 160 1")["pdf"]["top_of_page"], serde_json::json!([2, 300]));
    assert_eq!(run("pdf-click 1 150 210 1")["pdf"]["top_of_page"], serde_json::json!([2, 0]));
    assert_eq!(names(&run("pdf-click 1 150 260 1")), ["a.pdf", "b.md"]);
    // These could run something.
    for y in [360, 410] {
        let s = run(&format!("pdf-click 1 150 {y} 1"));
        assert_eq!((s["opened_outside"].as_array().unwrap().len(), names(&s).len(), s["pdf"]["y"].as_f64()), (0, 1, Some(0.0)));
    }
    // Selecting across a link does not follow it, and neither does a click beside it.
    for script in ["pdf-drag 1 150 110 1 250 115", "pdf-click 1 90 110 1", "pdf-click 1 150 110 2"] {
        let count = run(script)["opened_outside"].as_array().unwrap().len();
        assert_eq!(count, usize::from(script.ends_with('2')), "{script}");
    }
    let pointer = |x: u32, y: u32| run(&format!("pdf-hover 1 {x} {y}"))["pdf"]["pointer"].as_str().unwrap().to_owned();
    assert_eq!((pointer(150, 110), pointer(150, 300), pointer(0, 300)), ("link".to_owned(), "text".to_owned(), "text".to_owned()));
}

#[test]
fn a_pdf_that_forbids_copying_is_respected() {
    let folder = Folder::new(&[]);
    std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/no-copying.pdf"), folder.path("a.pdf")).unwrap();
    let s = folder.drive("open a.pdf\nfocus-content\npress-select-all\npdf-copy");
    assert_eq!((&s["clipboard_text"], s["notice"].as_str()), (&Value::Null, Some("This PDF does not allow copying")));
}

/// A document that names files in a few ways, and most of these files.
fn naming() -> Folder {
    let code: String = (1..=400).map(|i| format!("line {i}\n")).collect();
    let text = "See `src/main.rs:300-302`, `find.rs`, `src/old.rs` and `Node.js`.\n\n\
        [link](../src/main.rs#L200) [other](../src/main.rs:7) [gone](gone.md) [web](https://example.com/x.md)\n\n`long.md:900`";
    let long: String = (1..=500).map(|i| format!("Paragraph {i}\n\n")).collect();
    Folder::new(&[("docs/a.md", text), ("src/main.rs", &code), ("deep/er/find.rs", "found"), ("docs/long.md", &long)])
}

fn references(s: &Value) -> Vec<(&str, &str)> {
    let all = s["references"].as_array().unwrap();
    all.iter().map(|r| (r[0].as_str().unwrap(), r[1].as_str().unwrap())).collect()
}

#[test]
fn files_named_in_a_document_are_found_or_marked() {
    let folder = naming();
    let s = folder.drive("folder .\nopen docs/a.md\nwait-references");
    assert_eq!(references(&s), [
        ("src/main.rs:300-302", "src/main.rs"), ("find.rs", "deep/er/find.rs"), ("src/old.rs", "missing"), ("Node.js", "unknown"),
        ("link", "src/main.rs"), ("other", "src/main.rs"), ("gone", "missing"), ("long.md:900", "docs/long.md"),
    ]);
    // The words stay the same.
    assert!(s["text"].as_str().unwrap().starts_with("See src/main.rs:300-302, find.rs, src/old.rs and Node.js."));
    // The file is there when one comes back to the window, and then it is gone again.
    let s = folder.drive("folder .\nopen docs/a.md\nwait-references\nwrite src/old.rs x\nfocus-window\nwait-references");
    assert_eq!(references(&s)[2], ("src/old.rs", "src/old.rs"));
    let s = folder.drive("folder .\nopen docs/a.md\nwait-references\ndelete src/old.rs\nfocus-window\nwait-references");
    assert_eq!(references(&s)[2], ("src/old.rs", "missing"));
}

#[test]
fn a_file_named_in_a_document_opens_at_its_line() {
    let folder = naming();
    let run = |script: &str| folder.drive(&format!("resize 1000 700\nfolder .\nopen docs/a.md\nwait-references\n{script}"));
    let s = run("click-link 0");
    assert_eq!((names(&s), s["marked_text"].as_str(), s["find"]["on_screen"].as_bool()), (vec!["a.md", "main.rs"], Some("line 300\nline 301\nline 302"), Some(true)));
    // The search bar has nothing to do with it.
    assert_eq!(s["find"]["open"], false);
    assert_eq!(run("click-link 1")["text"].as_str().unwrap().trim(), "found");
    // Links are followed the same way.
    assert_eq!(run("click-link 2")["marked_text"], "line 200");
    assert_eq!(run("click-link 3")["marked_text"], "line 7");
    // The file may be open already, somewhere else in it.
    assert_eq!(run("open src/main.rs\nactivate docs/a.md\nwait-references\nclick-link 0")["marked_text"], "line 300\nline 301\nline 302");
    // A page has no lines, so it goes to that part of it.
    let s = run("click-link 6");
    assert!(names(&s).contains(&"long.md") && s["scroll"].as_f64().unwrap() > 5000.0, "{}", s["scroll"]);
    // Escape and typing take the mark away.
    assert_eq!(run("click-link 0\nfocus-content\npress-escape")["marked_text"], Value::Null);
    assert_eq!(run("click-link 0\ncursor 0\ntype x")["marked_text"], Value::Null);
    // It is not mixed up with an earlier search.
    let s = run("find\nfind-type see\nfind-key escape\nclick-link 0\nzoom in");
    assert_eq!(s["marked_text"], "line 300\nline 301\nline 302");
}

#[test]
fn the_sidebar_button_follows_the_name_of_the_folder() {
    let endless = "a-folder-with-a-name-".repeat(8);
    let folder = Folder::new(&[("ab/a.md", "a"), ("interview-notes/a.md", "a"), (&format!("{endless}/a.md"), "a")]);
    let bar = |script: &str| folder.drive(&format!("resize 1000 700\n{script}\ncount-memory"))["title_bar"].clone();
    let at = |bar: &Value, what: &str| bar[what].as_f64().unwrap_or_else(|| panic!("{what} in {bar}"));
    let [none, short, usual] = ["wait 1", "folder ab", "folder ab\nfolder interview-notes"].map(bar);
    for (bar, name) in [(&none, "Peekabyte"), (&short, "ab"), (&usual, "interview-notes")] {
        assert_eq!((bar["name"].as_str(), &bar["is_cut"]), (Some(name), &false.into()));
        // After the three buttons of the window, and with the same space each time.
        assert!((70.0..95.0).contains(&at(bar, "name_left")), "{bar}");
        assert!((2.0..10.0).contains(&(at(bar, "button_left") - at(bar, "name_right"))), "{bar}");
        assert!((980.0..=1000.0).contains(&at(bar, "memory_right")), "{bar}");
        let level: Vec<_> = bar["level"].as_array().unwrap().iter().map(|y| y.as_f64().unwrap()).collect();
        assert!(level.iter().all(|y| (y - level[0]).abs() <= 1.0), "{bar}");
    }
    assert!(at(&usual, "button_left") > at(&short, "button_left") + 50.0, "{short} {usual}");
    // A name that is too long gives way to the rest, and gets its room back.
    let long = format!("folder {endless}");
    let narrow = bar(&format!("{long}\nresize 400 400"));
    assert!(narrow["is_cut"] == true && at(&narrow, "button_right") + 8.0 <= at(&narrow, "memory_left"), "{narrow}");
    let wide = bar(&format!("{long}\nresize 400 400\nresize 1000 700"));
    assert!(at(&wide, "button_right") > 800.0 && at(&wide, "button_right") + 8.0 <= at(&wide, "memory_left"), "{wide}");
}

#[test]
fn the_window_shows_what_memory_it_takes() {
    let folder = Folder::new(&[("a.md", "text")]).remembering();
    let s = folder.drive("open a.md\ncount-memory");
    let label = s["memory_label"].as_str().unwrap();
    let mb: f64 = label.strip_suffix(" MB").unwrap().parse().unwrap();
    // It changes from one moment to the next while macOS starts the app.
    assert!((5.0..400.0).contains(&mb), "{label}");
    assert_eq!(s["title_bar"]["is_memory_cut"], false);
    // It can be put away, also for the next session.
    assert_eq!(folder.drive("toggle-memory\ncount-memory\nwait 50")["memory_label"], Value::Null);
    assert_eq!(folder.drive("count-memory")["memory_label"], Value::Null);
    assert!(folder.drive("toggle-memory\ncount-memory")["memory_label"].is_string());
}

const FLOW: &str = "```mermaid\nflowchart TD\n  A[Start] --> B{Is it cached?}\n  B -->|yes| C[Show]\n  style C fill:#ff0000\n```\n";

fn count(s: &Value, what: &str) -> usize {
    s[what].as_array().unwrap().len()
}

#[test]
fn diagrams_are_drawn_in_place_of_their_text() {
    let text = format!("# Title\n\n{FLOW}\nafter\n\n```rust\nlet a = 1;\n```\n");
    let folder = Folder::new(&[("a.md", &text), ("b.md", "text")]);
    let s = folder.drive("resize 1000 800\nopen a.md\nwait-diagrams\nfind-color ff0000");
    assert_eq!((count(&s, "diagrams"), count(&s, "image_edges")), (1, 1));
    let shown = s["text"].as_str().unwrap();
    assert!(!shown.contains("flowchart") && shown.contains("let a = 1;"), "{shown}");
    // The box that is red, and where the page has room for it.
    let red: Vec<f64> = serde_json::from_value(s["color_at"].clone()).unwrap();
    assert!(red[2] - red[0] > 30.0 && red[3] - red[1] > 20.0, "{red:?}");
    // In the middle of the page.
    let (left, right) = (s["image_edges"][0][0].as_f64().unwrap(), s["image_edges"][0][1].as_f64().unwrap());
    assert!((left + right - s["page_width"].as_f64().unwrap()).abs() < 4.0, "{left} {right}");
    // The raw text is still there, and so it is when the page is copied.
    assert!(folder.drive("open a.md\ntoggle")["text"].as_str().unwrap().contains("flowchart TD"));
    let copied = folder.drive("open a.md\nwait-diagrams\ncopy-all")["clipboard_text"].as_str().unwrap().to_owned();
    assert!(copied.contains(FLOW.trim_end()) && copied.contains("after"), "{copied}");
    // Nothing of it stays behind.
    assert_eq!(count(&folder.drive("open a.md\nwait-diagrams\nopen b.md"), "diagrams"), 0);
}

#[test]
fn diagrams_follow_the_theme_the_zoom_and_the_width() {
    let wide: String = (0..30).map(|i| format!("  n{i}[Step number {i}] --> n{}[Step number {}]\n", i + 1, i + 1)).collect();
    let folder = Folder::new(&[("a.md", FLOW), ("wide.md", &format!("```mermaid\nflowchart LR\n{wide}```\n"))]);
    let width = |script: &str| {
        let s = folder.drive(&format!("resize 1000 800\n{script}\nwait-diagrams"));
        s["image_edges"][0][1].as_f64().unwrap() - s["image_edges"][0][0].as_f64().unwrap()
    };
    assert!((width("open a.md\nzoom in\nzoom in") / width("open a.md") - 1.2).abs() < 0.02);
    let s = folder.drive("resize 1000 800\nopen wide.md\nwait-diagrams");
    assert!(s["image_edges"][0][1].as_f64().unwrap() <= s["page_width"].as_f64().unwrap() + 0.5);
    assert!(s["diagrams"][0][0].as_f64().unwrap() > 3000.0);
    // The boxes have the color of code, which each theme has its own of.
    for (theme, color) in [("dark", "2b2b2b"), ("light", "f8f8f8")] {
        let s = folder.drive(&format!("resize 1000 800\nopen a.md\ntheme {theme}\nwait-diagrams\nfind-color {color}"));
        assert_eq!((count(&s, "diagrams"), s["color_at"].is_array()), (1, true), "{theme}");
    }
}

#[test]
fn a_diagram_opens_large() {
    let wide: String = (0..30).map(|i| format!("  n{i}[Step number {i}] --> n{}[Step number {}]\n", i + 1, i + 1)).collect();
    let text = format!("{}\n```mermaid\nflowchart LR\n{wide}```\n\n{FLOW}", long("a"));
    let folder = Folder::new(&[("a.md", &text), ("b.md", "text"), ("new", &format!("{text}\nmore"))]);
    let run = |script: &str| folder.drive(&format!("resize 1000 800\nopen a.md\nwait-diagrams\nscroll-y 900\n{script}"));
    // In its own size, although there is not room for all of it.
    let s = run("click-link 0\nwait 50");
    assert_eq!((s["image_zoom"].as_f64(), s["focus"].as_str()), (Some(1.0), Some("other")));
    assert_eq!(run("click-link 0\nzoom in")["image_zoom"], 1.5);
    assert!(run("click-link 0\nzoom reset")["image_zoom"].as_f64().unwrap() < 0.3);
    // One that fits is not made larger than it is.
    assert_eq!(run("click-link 1")["image_zoom"], 1.0);
    // Escape goes back to the same place, and so do other ways out.
    for out in ["press-escape", "theme light", "find", "write c.md x\nopen b.md\nactivate a.md\nwait-diagrams", "copy-over new a.md\nwait 700\nwait-diagrams"] {
        let s = run(&format!("click-link 0\n{out}\nwait 50"));
        assert_eq!((&s["image_zoom"], s["scroll"].as_f64().map(|y| (y / 60.0).round())), (&Value::Null, Some(15.0)), "{out}");
    }
    assert_eq!(run("click-link 0\npress-escape")["focus"], "page");
}

#[test]
fn diagrams_are_found_wherever_they_are() {
    let inside = |before: &str, first: &str| FLOW.lines().enumerate().map(|(i, l)| format!("{}{l}\n", if i == 0 { first } else { before })).collect::<String>();
    let text = format!("{}\n{}\n<details open>\n<summary>More</summary>\n\n{FLOW}\n</details>\n", inside("> ", "> "), inside("  ", "- "));
    let s = drive(&[("a.md", &text)], "resize 1000 900\nopen a.md\nwait-diagrams\nclick-link 2");
    // They are the same, so it is only worked out once.
    assert_eq!((count(&s, "diagrams"), count(&s, "image_edges")), (1, 3));
}

#[test]
fn a_bad_diagram_is_shown_as_text_and_stops_no_other() {
    let bad = |text: &str| format!("```mermaid\n{text}\n```\n\n");
    let other = FLOW.replace("Start", "Begin");
    let text = format!("{}{FLOW}\n{}{}{other}", bad("nonsense [["), bad("flowchart TD\n %% crash\n  A --> B"), bad(""));
    let folder = Folder::new(&[("a.md", &text), ("slow.md", &format!("{FLOW}\n{}{other}", bad("flowchart TD\n %% hang")))]);
    let s = folder.drive("open a.md\nwait-diagrams");
    assert_eq!((count(&s, "diagrams"), count(&s, "image_edges")), (2, 2));
    let shown = s["text"].as_str().unwrap();
    assert!(shown.contains("nonsense [[") && shown.contains("%% crash"), "{shown}");
    // One that takes forever: the page is there at once, and the others come later.
    let s = folder.drive("open slow.md");
    assert_eq!(count(&s, "image_edges"), 0);
    assert!(s["open_ms"].as_u64().unwrap() < 600, "{}", s["open_ms"]);
    let s = folder.drive("open slow.md\nwait-diagrams");
    assert_eq!((count(&s, "image_edges"), s["text"].as_str().unwrap().contains("%% hang")), (2, true));
    // Closed in the meantime.
    assert_eq!(count(&folder.drive("open slow.md\nclose\nwait 2800"), "tabs"), 0);
}

#[test]
fn formulas_are_drawn_in_their_line_and_on_their_own() {
    let text = "Set $\\theta \\in \\mathbb{R}^d$ for $5, or $PATH.\n\n$$\nx = \\frac{a}{b}\n$$\n\n|a|\n|-|\n|$x_1$|\n\n- $x_1$\n";
    let folder = Folder::new(&[("a.md", text), ("b.md", "text")]);
    let s = folder.drive("open a.md\nwait-diagrams");
    // Two of the four are the same.
    assert_eq!((s["formulas"].as_u64(), count(&s, "image_edges")), (Some(3), 4));
    let shown = s["text"].as_str().unwrap();
    assert!(!shown.contains("theta") && !shown.contains("frac") && shown.contains("for $5, or $PATH."), "{shown}");
    // Copied as it was written, and so is the raw text.
    let copied = folder.drive("open a.md\nwait-diagrams\ncopy-all")["clipboard_text"].as_str().unwrap().to_owned();
    assert!(copied.contains("Set $\\theta \\in \\mathbb{R}^d$ for $5") && copied.contains("$$\nx = \\frac{a}{b}\n$$"), "{copied}");
    assert_eq!(folder.drive("open a.md\ntoggle")["text"].as_str().unwrap(), text);
    // Nothing of it stays behind.
    assert_eq!(folder.drive("open a.md\nwait-diagrams\nopen b.md")["formulas"], 0);
}

#[test]
fn a_formula_does_not_disturb_its_line() {
    let height = |text: &str| drive(&[("a.md", text)], "open a.md\nwait-diagrams")["text_height"].as_f64().unwrap();
    let plain = height("a line with x in it\n\nafter");
    assert_eq!(height("a line with $x_1$ in it\n\nafter"), plain);
    // One that is too high for the line gets the room it needs.
    let tall = height("a line with $\\frac{\\frac{a}{b}}{\\frac{c}{d}}$ in it\n\nafter");
    assert!(tall > plain + 5.0 && tall < plain + 60.0, "{tall} {plain}");
    // It has the size of the text around it, and follows the zoom.
    let width = |text: &str, script: &str| {
        let s = drive(&[("a.md", text)], &format!("open a.md\nwait-diagrams\n{script}"));
        s["image_edges"][0][1].as_f64().unwrap() - s["image_edges"][0][0].as_f64().unwrap()
    };
    let usual = width("$x + y$", "");
    assert!((width("# $x + y$", "") / usual - 2.0).abs() < 0.05);
    assert!((width("$x + y$", "zoom in\nzoom in") / usual - 1.2).abs() < 0.05);
    // A long one is made to fit.
    let sum = (0..60).map(|i| format!("x_{{{i}}}")).collect::<Vec<_>>().join(" + ");
    let s = drive(&[("a.md", &format!("```math\n{sum}\n```\n"))], "resize 700 500\nopen a.md\nwait-diagrams");
    assert!(s["image_edges"][0][1].as_f64().unwrap() <= s["page_width"].as_f64().unwrap() + 0.5);
}

#[test]
fn a_formula_that_makes_no_sense_stays_as_it_is_written() {
    let text = "One $\\frac{a}{$ and $\\nosuchthing{x}$, but $x^2$.\n\n```math\nx^2 %% crash\n```\n\nand $y^2$\n";
    let s = drive(&[("a.md", text)], "open a.md\nwait-diagrams");
    assert_eq!((s["formulas"].as_u64(), count(&s, "image_edges")), (Some(2), 2), "{}", s["text"]);
    let shown = s["text"].as_str().unwrap();
    assert!(shown.contains("$\\frac{a}{$") && shown.contains("$\\nosuchthing{x}$") && shown.contains("%% crash"), "{shown}");
}

#[test]
fn copied_text_can_say_where_it_is_from() {
    let page = "# Title\n\nFirst words\ngo on here.\n\n- one\n- two\n  - three\n\n```rs\nfn a() {}\n```\n\n| h |\n|---|\n| c |\n\nEnd";
    let code: String = (1..=20).map(|i| format!("line {i}\n")).collect();
    let folder = Folder::new(&[("docs/a.md", page), ("src/main.rs", &code), ("docs/b.md", page), ("out/c.md", "Outside")]);
    let copied = |script: &str| folder.drive(&format!("folder .\n{script}\ncopy-source"))["clipboard_text"].as_str().unwrap().to_owned();
    assert_eq!(copied("open docs/a.md\nselect-words Title"), "docs/a.md:1\n\nTitle");
    // Whole paragraphs, and the items of a list on their own.
    assert_eq!(copied("open docs/a.md\nselect-words words"), "docs/a.md:3-4\n\nwords");
    assert_eq!(copied("open docs/a.md\nselect-words three"), "docs/a.md:8\n\nthree");
    assert_eq!(copied("open docs/a.md\nselect-words two .. fn a"), "docs/a.md:7-12\n\ntwo\n\u{25e6} three\nfn a");
    assert_eq!(copied("open docs/a.md\nselect-words c .. End"), "docs/a.md:14-18\n\nc\nEnd");
    // Exact lines where the text is as in the file.
    assert_eq!(copied("open src/main.rs\nselect-words ne 7 .. line 9"), "src/main.rs:7-9\n\nne 7\nline 8\nline 9");
    assert_eq!(copied("open src/main.rs\nselect 0 7"), "src/main.rs:1\n\nline 1\n");
    // Edits that are not saved count, on the page too.
    assert_eq!(copied("open docs/a.md\ntoggle\ncursor 0\ntype x\\ny\\n\ntoggle\nselect-words Title"), "docs/a.md:3\n\nTitle");
    // Outside of the folder on show, the name is all of the path.
    let outside = folder.path("out/c.md");
    assert_eq!(copied(&format!("folder src\nopen {}\nselect-words Out", outside.display())), format!("{}:1\n\nOut", outside.display()));
}

#[test]
fn copying_with_source_needs_a_selection() {
    let folder = book();
    let s = folder.drive("open b.md\ncopy-source");
    assert_eq!((&s["clipboard_text"], s["notice"].as_str()), (&Value::Null, Some("Select some text first")));
    // A PDF has pages instead of lines.
    let copied = |script: &str| folder.drive(&format!("resize 1000 700\nopen a.pdf\n{script}\ncopy-source"))["clipboard_text"].clone();
    assert_eq!(copied("pdf-click 1 103 297 2"), "a.pdf, page 1\n\nHello");
    assert_eq!(copied("resize 600 700\npdf-drag 1 98 330 2 146 297"), "a.pdf, pages 1-2\n\nsecond line\nHello");
    assert_eq!(copied("wait 1"), Value::Null);
}

/// The parts of the page with a bar next to them.
fn news(s: &Value) -> Vec<&str> {
    s["news"].as_array().unwrap().iter().map(|n| n.as_str().unwrap()).collect()
}

/// The rows of the sidebar with a dot.
fn dots(s: &Value) -> Vec<&str> {
    s["dots"].as_array().unwrap().iter().map(|n| n.as_str().unwrap()).collect()
}

const DAY: &str = "# Day\n\none\n\ntwo\n\n- three\n- four\n\n| a |\n|---|\n| 5 |\n| 6 |\n\n<details><summary>More</summary>\n\nhidden\n\n</details>\n";

#[test]
fn what_changed_while_the_app_was_closed_is_marked() {
    let folder = Folder::new(&[("a.md", DAY), ("b.md", "b"), ("docs/c.md", "c"), ("docs/d.rs", "d")]).remembering();
    let s = folder.drive("folder .\nopen a.md\nopen docs/c.md\nopen docs/d.rs\nclose\nclose\nwait 300");
    assert_eq!((news(&s), dots(&s), &s["notice"]), (vec![], vec![], &Value::Null));
    let now = DAY.replace("two", "2").replace("- three", "- 3").replace("| 6 |", "| 7 |").replace("hidden", "found");
    for (name, text) in [("a.md", now.as_str()), ("b.md", "never opened"), ("docs/c.md", "c!"), ("docs/d.rs", "e")] {
        std::fs::write(folder.path(name), text).unwrap();
    }
    // The one on show is looked at right away. Folders have dots for what is in them.
    let s = folder.drive("wait-images");
    assert_eq!((names(&s), news(&s)), (vec!["a.md"], vec!["2\n\u{2022} 3", "7", "\u{25b8} More"]));
    // Two lines with a gap, one row of a table, and one line that stands for what it hides.
    let bars: Vec<_> = s["bars"].as_array().unwrap().iter().map(|h| h.as_u64().unwrap()).collect();
    assert!(matches!(bars[..], [55..=62, 19..=22, 19..=22]), "{bars:?}");
    assert_eq!(s["notice"], "3 changes since you last looked. \u{2325}\u{2318}\u{2193} goes to the next.");
    let s = folder.drive("wait 300\nexpand docs");
    assert_eq!((news(&s), dots(&s)), (vec![], vec!["docs", "c.md", "d.rs"]));
    // Looking takes the dot away, and so does putting back what was there.
    let s = folder.drive("wait 300\nopen docs/c.md\nwait 100");
    assert_eq!((news(&s), dots(&s), s["notice"].as_str()), (vec!["c!"], vec!["docs", "d.rs"], Some("1 change since you last looked. \u{2325}\u{2318}\u{2193} goes there.")));
    let s = folder.drive("wait 300\nwrite docs/d.rs d\nwait 400");
    assert_eq!(dots(&s), [""; 0]);
}

#[test]
fn what_changes_while_one_is_away_is_marked_until_there_is_more() {
    let folder = Folder::new(&[("a.md", "one"), ("b.md", "one\n\ntwo"), ("c.md", "one\n\ntwo\n\nthree"), ("d.md", "three")]);
    let away = "folder .\nopen a.md\nleave-window\ncopy-over b.md a.md\nwait 400";
    let s = folder.drive(away);
    assert_eq!((news(&s), dots(&s), &s["notice"]), (vec!["two"], vec!["a.md"], &Value::Null));
    let reset = || std::fs::write(folder.path("a.md"), "one").unwrap();
    reset();
    let s = folder.drive(&format!("{away}\nfocus-window\nwait 100"));
    assert_eq!((news(&s), dots(&s), s["notice"].as_str()), (vec!["two"], vec![], Some("1 change since you last looked. \u{2325}\u{2318}\u{2193} goes there.")));
    // While one looks, more is added, and nothing has to be said.
    reset();
    let s = folder.drive("folder .\nopen a.md\ncopy-over b.md a.md\nwait 400\ncopy-over c.md a.md\nwait 400");
    assert_eq!((news(&s), dots(&s), &s["notice"]), (vec!["two\nthree"], vec![], &Value::Null));
    // The next time, what was seen before is old.
    reset();
    let s = folder.drive(&format!("{away}\nfocus-window\nleave-window\ncopy-over c.md a.md\nwait 400"));
    assert_eq!(news(&s), ["three"]);
    // A tab that is not on show is not looked at either. Going back and forth keeps the bars.
    reset();
    let hidden = "folder .\nopen a.md\nopen d.md\ncopy-over b.md a.md\nwait 400";
    assert_eq!(dots(&folder.drive(hidden)), ["a.md"]);
    reset();
    let s = folder.drive(&format!("{hidden}\nactivate a.md\nactivate d.md\nactivate a.md\nzoom in\nwait 100"));
    assert_eq!((news(&s), dots(&s)), (vec!["two"], vec![]));
    // Nor while a picture is on show that was seen before.
    std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/screenshots/tabs.png"), folder.path("p.png")).unwrap();
    reset();
    let s = folder.drive("folder .\nopen p.png\nopen a.md\ncopy-over b.md a.md\nwait 400\nopen p.png\ncopy-over c.md a.md\nwait 400\nopen a.md");
    assert_eq!((news(&s), s["notice"].as_str().is_some()), (vec!["three"], true));
    // Text that is gone can't be marked.
    std::fs::write(folder.path("a.md"), "one\n\ntwo\n\nthree").unwrap();
    let s = folder.drive(&format!("{away}\nfocus-window"));
    assert_eq!((news(&s), s["notice"].as_str()), (vec![], Some("Some text was removed since you last looked")));
}

#[test]
fn what_one_writes_oneself_is_not_news() {
    let folder = Folder::new(&[("a.md", "one\n\ntwo"), ("b.md", "one\n\ntwo\n\nthree")]).remembering();
    let own = "folder .\nopen a.md\ntoggle\ncursor 0\ntype mine\\n\\n\n";
    let s = folder.drive(&format!("{own}toggle"));
    assert_eq!((news(&s), s["text"].as_str().unwrap().trim()), (vec![], "mine\none\ntwo"));
    let s = folder.drive(&format!("{own}save\nwait 400\ntoggle\nwait 100"));
    assert_eq!((news(&s), dots(&s), &s["notice"]), (vec![], vec![], &Value::Null));
    assert_eq!(news(&folder.drive("open a.md\nwait 300")), [""; 0]);
    // What others wrote stays marked.
    std::fs::write(folder.path("a.md"), "one\n\ntwo\n\nthree").unwrap();
    let s = folder.drive(own.trim_end());
    assert_eq!(s["tabs"][0]["dirty"], true);
    std::fs::write(folder.path("a.md"), "one\n\ntwo\n\nthree\n\nfour").unwrap();
    // It comes back as raw text.
    let own = own.replace("toggle\n", "");
    assert_eq!(news(&folder.drive(&format!("{own}save\ntoggle"))), ["four"]);
}

#[test]
fn one_can_go_from_change_to_change() {
    let page = |changed: &[usize]| (0..200).map(|i| format!("{} {i}\n\n", if changed.contains(&i) { "New" } else { "Old" })).collect::<String>();
    let folder = Folder::new(&[("a.md", &page(&[])), ("b.md", &page(&[20, 100, 101, 180]))]);
    let run = |script: &str| {
        let s = folder.drive(&format!("folder .\nresize 900 600\nopen a.md\nleave-window\ncopy-over b.md a.md\nwait 400\nfocus-window\n{script}"));
        std::fs::write(folder.path("a.md"), page(&[])).unwrap();
        assert_eq!(news(&s), ["New 20", "New 100\nNew 101", "New 180"]);
        // Without the space below a paragraph.
        let bars: Vec<_> = s["bars"].as_array().unwrap().iter().map(|h| h.as_u64().unwrap()).collect();
        assert_eq!(bars.len(), s["news_on_screen"].as_array().unwrap().len());
        assert!(bars.iter().all(|h| (19..=22).contains(h) || (57..=60).contains(h)), "{bars:?}");
        s["news_on_screen"].as_array().unwrap().iter().map(|n| n.as_u64().unwrap()).collect::<Vec<_>>()
    };
    assert_eq!(run("wait 1"), [0; 0]);
    assert_eq!(run("next-change"), [0]);
    assert_eq!(run("next-change\nnext-change"), [1]);
    assert_eq!(run("next-change\nnext-change\nnext-change"), [2]);
    // Around the end, and back.
    assert_eq!(run("next-change\nnext-change\nnext-change\nnext-change"), [0]);
    assert_eq!(run("previous-change"), [2]);
    assert_eq!(run("previous-change\nprevious-change"), [1]);
}

#[test]
fn a_file_that_is_renamed_is_still_known() {
    let folder = Folder::new(&[("docs/a.md", "one")]).remembering();
    folder.drive("folder .\nopen docs/a.md\nrename docs/a.md b.md\nrename docs notes\nclose\nwait 100");
    std::fs::write(folder.path("notes/b.md"), "one\n\ntwo").unwrap();
    let s = folder.drive("folder .\nwait 300");
    assert_eq!(dots(&s), ["notes"]);
    // So is one in a folder that is closed.
    let s = folder.drive("folder .\nopen notes/b.md\nfolder .\nwait 300\nwrite notes/b.md three\nwait 400");
    assert_eq!((dots(&s), news(&s)), (vec![], vec!["three"]));
    let s = folder.drive("folder .\nclose\nwait 300\nwrite notes/b.md four\nwait 400");
    assert_eq!(dots(&s), ["notes"]);
}
