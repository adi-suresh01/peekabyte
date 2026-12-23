//! The theme can be changed in one place only as long as no other file names a
//! color.

use std::path::{Path, PathBuf};

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Whether a line of code holds a color such as `#1F1F1F`, `0x1F1F1F` or `Rgba(…)`.
fn names_a_color(line: &str) -> bool {
    let hex = |mark: &str| {
        line.match_indices(mark).any(|(at, _)| {
            let digits = line[at + mark.len()..].chars().take_while(char::is_ascii_hexdigit).count();
            digits == 6
        })
    };
    hex("#") || hex("0x") || line.contains("Rgba(") || line.contains("whiteColor()") || line.contains("blackColor()")
}

#[test]
fn only_the_theme_names_colors() {
    let mut files = Vec::new();
    for dir in ["src", "../app/src"] {
        sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join(dir), &mut files);
    }
    assert!(files.len() > 20);
    for file in files.iter().filter(|f| !f.ends_with("theme.rs")) {
        let text = std::fs::read_to_string(file).unwrap();
        // Tests may use colors in what they feed the app.
        let code = text.split("#[cfg(test)]").next().unwrap();
        for (i, line) in code.lines().enumerate() {
            assert!(!names_a_color(line), "{}:{}: {line}", file.display(), i + 1);
        }
    }
}

#[test]
fn the_check_itself_works() {
    for line in ["fill(0x1F1F1F)", "\"#9E6A03\"", "Rgba(1, 2, 3, 4)", "NSColor::blackColor()"] {
        assert!(names_a_color(line), "{line}");
    }
    for line in ["0xcbf2_9ce4", "#[derive(Debug)]", "c: Rgba)", "0x0100_0000_01b3"] {
        assert!(!names_a_color(line), "{line}");
    }
}
