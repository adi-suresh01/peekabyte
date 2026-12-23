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
