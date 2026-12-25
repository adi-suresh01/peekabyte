//! The block of settings between `---` lines at the start of a file, and the details that
//! `gh` puts before the text of a pull request or an issue.

/// Returns the settings and where the rest of the file starts.
pub fn split(src: &str) -> Option<(Vec<(String, String)>, usize)> {
    if src.starts_with("title:\t") {
        return details(src);
    }
    let mut lines = src.split_inclusive('\n');
    let first = lines.next()?;
    if first.trim_end() != "---" {
        return None;
    }
    let mut len = first.len();
    let mut body = Vec::new();
    loop {
        let line = lines.next()?;
        len += line.len();
        match line.trim_end() {
            "---" | "..." => break,
            text => body.push(text),
        }
    }
    // A rule at the top followed by ordinary text is not a settings block.
    let start = body.first()?;
    if key(start).is_none() && !start.starts_with('#') {
        return None;
    }
    Some((rows(&body), len))
}

/// Lines of a name, a tab and what it is, up to a line with `--`. Those with nothing to
/// tell are left out.
fn details(src: &str) -> Option<(Vec<(String, String)>, usize)> {
    let (mut rows, mut len) = (Vec::new(), 0);
    for line in src.split_inclusive('\n') {
        len += line.len();
        if line.trim_end() == "--" {
            return Some((rows, len));
        }
        let (key, value) = line.split_once(":\t").filter(|(k, _)| k.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'))?;
        if !value.trim().is_empty() {
            rows.push((key.to_owned(), value.trim().to_owned()));
        }
    }
    None
}

fn key(line: &str) -> Option<(&str, &str)> {
    if line.starts_with([' ', '\t', '-', '#']) {
        return None;
    }
    let (key, value) = line.split_once(':')?;
    (!key.is_empty() && (value.is_empty() || value.starts_with([' ', '\t']))).then(|| (key.trim(), value.trim()))
}

/// Reads top-level keys. Anything nested below a key is kept as plain text.
fn rows(body: &[&str]) -> Vec<(String, String)> {
    let mut rows: Vec<(String, Vec<&str>)> = Vec::new();
    for line in body.iter().filter(|l| !l.starts_with('#')) {
        match (key(line), rows.last_mut()) {
            (Some((key, value)), _) => {
                // `|` and `>` only say that the text follows on the next lines.
                let value = Some(value).filter(|v| !matches!(*v, "" | "|" | ">" | "|-" | ">-"));
                rows.push((unquote(key).to_owned(), value.into_iter().collect()));
            }
            (None, Some((_, lines))) => lines.push(line),
            (None, None) => {}
        }
    }
    rows.into_iter().map(|(key, lines)| (key, dedent(&lines))).collect()
}

fn dedent(lines: &[&str]) -> String {
    let indent = |l: &&str| l.len() - l.trim_start().len();
    let shift = lines.iter().filter(|l| !l.trim().is_empty()).map(indent).min().unwrap_or(0);
    let lines: Vec<_> = lines.iter().map(|l| unquote(l.get(shift..).unwrap_or(""))).collect();
    lines.join("\n").trim_end().to_owned()
}

fn unquote(s: &str) -> &str {
    let inner = |q| s.strip_prefix(q).and_then(|s: &str| s.strip_suffix(q));
    inner('"').or_else(|| inner('\'')).unwrap_or(s)
}
