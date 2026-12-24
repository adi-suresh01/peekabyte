//! Parses and colors every markdown file under a folder, and reports crashes and slow files.
//! Only reads.
//!
//! `cargo run --profile corpus -p peekabyte-core --example corpus -- ~/Desktop`

use std::panic::catch_unwind;
use std::path::{Path, PathBuf};
use std::time::Instant;

use peekabyte_core::doc::{Block, BlockKind};
use peekabyte_core::highlight::highlight;
use peekabyte_core::markdown::parse;

const SKIP: [&str; 4] = [".git", "node_modules", "target", ".venv"];

fn main() {
    let root = std::env::args_os().nth(1).expect("usage: corpus FOLDER");
    let mut files = Vec::new();
    collect(Path::new(&root), &mut files);

    let (mut panics, mut unreadable, mut times) = (0, 0, Vec::new());
    for file in &files {
        let Ok(bytes) = std::fs::read(file) else {
            unreadable += 1;
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        let started = Instant::now();
        let work = || {
            let doc = parse(&text);
            color(&doc.blocks) + highlight("markdown", &text).len() + doc.plain_text().len()
        };
        if catch_unwind(work).is_err() {
            println!("PANIC {}", file.display());
            panics += 1;
        }
        times.push((started.elapsed(), bytes.len(), file));
    }
    times.sort_by(|a, b| b.0.cmp(&a.0));
    println!("files: {}  unreadable: {unreadable}  panics: {panics}", files.len());
    for (time, size, file) in times.iter().take(5) {
        println!("{:>6.1} ms  {:>5} KB  {}", time.as_secs_f64() * 1000.0, size / 1024, file.display());
    }
}

fn color(blocks: &[Block]) -> usize {
    let one = |b: &Block| match &b.kind {
        BlockKind::Code { lang: Some(lang), text } => highlight(lang, text).len(),
        BlockKind::Quote(inner) | BlockKind::Details { body: inner, .. } => color(inner),
        BlockKind::List { items, .. } => items.iter().map(|i| color(&i.blocks)).sum(),
        _ => 0,
    };
    blocks.iter().map(one).sum()
}

fn collect(folder: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        let path = entry.path();
        if kind.is_dir() && !SKIP.iter().any(|s| entry.file_name() == *s) {
            collect(&path, files);
        } else if kind.is_file()
            && path.extension().is_some_and(|e| ["md", "markdown", "mdx"].iter().any(|m| e.eq_ignore_ascii_case(m)))
        {
            files.push(path);
        }
    }
}
