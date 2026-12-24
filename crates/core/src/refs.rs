//! Files of a project that a document names, such as `src/main.rs:42`.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use crate::kind::join;
use crate::quickopen::{MAX_FILES, walk};

/// No name of a file is longer than this.
const LONGEST: usize = 300;
/// Folders in the home folder that macOS asks about before an app may look
/// into them.
const GUARDED: &[&str] = &["Desktop", "Documents", "Downloads", "Library", "Movies", "Music", "Pictures"];

/// A file that a document names, and the lines of it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Reference {
    pub path: String,
    /// First and last line, counted from 1.
    pub lines: Option<(u32, u32)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Found(PathBuf),
    /// It should be there, and is not.
    Missing,
    /// May not even be the name of a file.
    Unknown,
}

/// Reads a piece of code as the name of a file, if it looks like one.
pub fn parse(code: &str) -> Option<Reference> {
    if code.len() > LONGEST {
        return None;
    }
    let end = code.find([':', '#']).unwrap_or(code.len());
    let (path, rest) = code.split_at(end);
    let lines = if rest.is_empty() { None } else { Some(lines(rest)?) };
    let path = path.strip_suffix('/').unwrap_or(path);
    let inner = path.strip_prefix("~/").or(path.strip_prefix('/')).unwrap_or(path);
    let is_plain = |c: char| c.is_alphanumeric() || "_@.+()[]-".contains(c);
    let is_name = |part: &str| !part.is_empty() && part.chars().all(is_plain);
    let name = inner.rsplit('/').next()?;
    let is_path = inner.split('/').all(is_name) && !name.ends_with('.') && !inner.starts_with('-');
    // A lone word is only the name of a file if it has an ending.
    (is_path && (has_ending(name) || (inner.contains('/') && lines.is_none()))).then(|| Reference { path: path.to_owned(), lines })
}

/// Reads `:42`, `:42-50`, `:42:7`, `#L42` and `#L42-L50`.
pub fn lines(text: &str) -> Option<(u32, u32)> {
    let text = text.strip_prefix(':').or(text.strip_prefix("#L"))?;
    let number = |t: &str| {
        let end = t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len());
        t[..end].parse::<u32>().ok().map(|n| (n.max(1), end))
    };
    let (first, end) = number(text)?;
    let rest = &text[end..];
    if !rest.chars().all(|c| c.is_ascii_digit() || "-\u{2013}:,L ".contains(c)) {
        return None;
    }
    let last = rest.strip_prefix(['-', '\u{2013}']).and_then(|r| number(r.strip_prefix('L').unwrap_or(r)));
    let last = last.map_or(first, |(n, _)| n);
    Some((first.min(last), first.max(last)))
}

/// Whether a name ends like that of a file, as in `.rs`, but not in `v1.2`.
pub(crate) fn has_ending(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, end)| {
        end.len() <= 12 && end.starts_with(|c: char| c.is_ascii_alphabetic()) && end.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// Where to look for the files that a document names.
pub struct Project {
    /// The folder of the document, and those around it up to the project.
    around: Vec<PathBuf>,
    home: Option<PathBuf>,
}

impl Project {
    /// The project is the closest folder with a `.git`, or else `open`, which is
    /// the folder on show, or else the folder of the document.
    pub fn of(document: &Path, open: Option<&Path>, home: Option<PathBuf>) -> Self {
        let own = document.parent().unwrap_or(Path::new("/"));
        let has_history = |dir: &&Path| dir.join(".git").exists() && home.as_deref() != Some(*dir);
        let root = own.ancestors().find(has_history).or(open.filter(|o| own.starts_with(o))).unwrap_or(own);
        let around = own.ancestors().take_while(|a| a.starts_with(root)).map(Path::to_owned).collect();
        Self { around, home }
    }

    pub fn root(&self) -> &Path {
        self.around.last().map_or(Path::new("/"), PathBuf::as_path)
    }

    /// Whether looking at a place can neither reach another computer nor make
    /// macOS ask the user for permission.
    fn may_look_at(&self, path: &Path) -> bool {
        if path.starts_with(self.root()) {
            return true;
        }
        let Some(home) = &self.home else { return false };
        let guard = |p: &Path| {
            let first = p.strip_prefix(home).ok()?.components().next()?.as_os_str().to_str()?;
            GUARDED.iter().find(|g| **g == first)
        };
        path.starts_with(home) && guard(path).is_none_or(|g| guard(self.root()) == Some(g))
    }

    /// Looks beside the document and in the folders around it.
    pub fn near(&self, reference: &Reference) -> Option<PathBuf> {
        let is_there = |path: &PathBuf| self.may_look_at(path) && path.exists();
        if let Some(rest) = reference.path.strip_prefix("~/") {
            return self.home.as_ref().map(|h| join(h, rest)).filter(is_there);
        }
        // For one that starts with a slash, the folder makes no difference.
        self.around.iter().map(|dir| join(dir, &reference.path)).find(is_there)
    }

    /// Looks for all of them: near the document first, and then in the whole
    /// project, for no longer than `patience`.
    pub fn find(&self, wanted: &[Reference], patience: Duration) -> Vec<Outcome> {
        let mut found: Vec<Vec<PathBuf>> = wanted.iter().map(|w| self.near(w).into_iter().collect()).collect();
        let mut left: HashMap<&OsStr, Vec<(usize, &Path)>> = HashMap::new();
        for (i, wanted) in wanted.iter().enumerate().filter(|(i, _)| found[*i].is_empty()) {
            let path = Path::new(wanted.path.strip_prefix("./").unwrap_or(&wanted.path));
            let is_inside = path.components().all(|c| matches!(c, Component::Normal(_))) && !path.starts_with("~");
            if let Some(name) = path.file_name().filter(|n| is_inside && n.to_str().is_some_and(has_ending)) {
                left.entry(name).or_default().push((i, path));
            }
        }
        let is_sure = left.is_empty() || self.search(&left, &mut found, patience);
        let outcome = |(wanted, mut found): (&Reference, Vec<PathBuf>)| match found.len() {
            1 => Outcome::Found(found.remove(0)),
            0 if is_sure && self.should_have(wanted) => Outcome::Missing,
            _ => Outcome::Unknown,
        };
        wanted.iter().zip(found).map(outcome).collect()
    }

    /// Whether the file that a link leads to is there.
    pub fn link(&self, path: &Path) -> Outcome {
        if !self.may_look_at(path) {
            return Outcome::Unknown;
        }
        // Notes often link to each other without the ending.
        if path.exists() || path.with_extension("md").exists() {
            return Outcome::Found(path.to_owned());
        }
        let is_file = path.file_name().and_then(OsStr::to_str).is_some_and(has_ending);
        if is_file { Outcome::Missing } else { Outcome::Unknown }
    }

    /// Goes through the project once. Returns whether it saw all of it.
    fn search(&self, left: &HashMap<&OsStr, Vec<(usize, &Path)>>, found: &mut [Vec<PathBuf>], patience: Duration) -> bool {
        let started = Instant::now();
        // Also what git ignores, because a file that is there is not missing.
        let mut all = walk(self.root());
        all.standard_filters(false);
        for (seen, entry) in all.build().flatten().enumerate() {
            if seen == MAX_FILES || started.elapsed() >= patience {
                return false;
            }
            let Some(named) = left.get(entry.file_name()).filter(|_| entry.file_type().is_some_and(|t| t.is_file())) else { continue };
            for (i, path) in named {
                // More than two tell nothing new.
                if found[*i].len() < 2 && entry.path().ends_with(path) {
                    found[*i].push(entry.path().to_owned());
                }
            }
        }
        true
    }

    /// Whether a file that was not found belongs to this project for certain,
    /// because the folder it should be in, or one around that, is there.
    fn should_have(&self, wanted: &Reference) -> bool {
        let path = Path::new(&wanted.path);
        if path.is_absolute() || path.starts_with("~") || !path.to_str().is_some_and(has_ending) {
            return false;
        }
        let is_in_folder = |dir: &PathBuf| {
            let inside = join(dir, &wanted.path);
            let mut parts = inside.strip_prefix(dir).or(inside.strip_prefix(self.root())).ok()?.components();
            let base = if inside.starts_with(dir) { dir.as_path() } else { self.root() };
            let first = parts.next()?;
            parts.next().map(|_| base.join(first).is_dir())
        };
        self.around.iter().any(|dir| is_in_folder(dir) == Some(true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(code: &str) -> Option<(String, Option<(u32, u32)>)> {
        parse(code).map(|r| (r.path, r.lines))
    }

    fn path(p: &str) -> Option<(String, Option<(u32, u32)>)> {
        Some((p.to_owned(), None))
    }

    #[test]
    fn names_of_files_are_told_from_other_code() {
        for name in ["src/main.rs", "./a.md", "../x/y.tsx", "README.md", ".gitignore", ".github/workflows/ci.yml", "app/[id]/(main)/page.tsx", "docs/plans", "~/notes/a.md", "/etc/hosts.conf", "a-b_c@2x.png"] {
            assert_eq!(read(name), path(name), "{name}");
        }
        for other in ["", ".", "..", "/", "npm run build", "x", "main", "v1.2.3", "3.14", "foo()", "foo.bar()", "a = b.c", "src/*.rs", "https://a.com/b.md", "e.g.", "$HOME/a.md", "{a,b}.rs", "a\nb.rs", "&str", "//", "a//b.rs", "key: value.md", "-la", "--out=a.md"] {
            assert_eq!(read(other), None, "{other}");
        }
        assert_eq!(read(&"a/".repeat(5000)), None);
    }

    #[test]
    fn lines_are_read_in_every_usual_way() {
        let at = |a, b| Some(("src/a.rs".to_owned(), Some((a, b))));
        for (code, wanted) in [
            ("src/a.rs:42", at(42, 42)),
            ("src/a.rs:42:7", at(42, 42)),
            ("src/a.rs:42-50", at(42, 50)),
            ("src/a.rs:42\u{2013}50", at(42, 50)),
            ("src/a.rs#L42", at(42, 42)),
            ("src/a.rs#L42-L50", at(42, 50)),
            ("src/a.rs#L42-50", at(42, 50)),
            ("src/a.rs:42,60", at(42, 42)),
            // The wrong way around, and before the first line.
            ("src/a.rs:50-42", at(42, 50)),
            ("src/a.rs:0", at(1, 1)),
        ] {
            assert_eq!(read(code), wanted, "{code}");
        }
        for other in ["src/a.rs:", "src/a.rs:x", "src/a.rs#top", "localhost:3000", "12:30", "src/a.rs:99999999999"] {
            assert_eq!(read(other), None, "{other}");
        }
    }

    struct Folder(PathBuf);

    impl Folder {
        fn new(files: &[&str]) -> Self {
            use std::sync::atomic::{AtomicU32, Ordering};
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let name = format!("peekabyte-refs-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
            let dir = std::env::temp_dir().canonicalize().unwrap().join(name);
            for file in files {
                std::fs::create_dir_all(dir.join(file).parent().unwrap()).unwrap();
                std::fs::write(dir.join(file), "x").unwrap();
            }
            Self(dir)
        }

        fn find(&self, document: &str, names: &[&str]) -> Vec<Outcome> {
            let wanted: Vec<_> = names.iter().map(|n| parse(n).expect("a name")).collect();
            Project::of(&self.0.join(document), Some(&self.0), None).find(&wanted, Duration::from_secs(5))
        }

        fn at(&self, path: &str) -> Outcome {
            Outcome::Found(self.0.join(path))
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn files_are_found_beside_above_and_anywhere_in_the_project() {
        let f = Folder::new(&["docs/a.md", "docs/b.md", "src/main.rs", "crates/core/src/find.rs", "crates/x/mod.rs", "crates/y/mod.rs", "b.md"]);
        let found = f.find("docs/a.md", &["b.md", "src/main.rs:3", "../src/main.rs", "find.rs", "src/find.rs", "crates/core", "mod.rs", "x/mod.rs"]);
        assert_eq!(found[..6], [f.at("docs/b.md"), f.at("src/main.rs"), f.at("src/main.rs"), f.at("crates/core/src/find.rs"), f.at("crates/core/src/find.rs"), f.at("crates/core")]);
        // Two files have that name, so it could be either.
        assert_eq!(found[6..], [Outcome::Unknown, f.at("crates/x/mod.rs")]);
    }

    #[test]
    fn only_what_should_be_there_is_missing() {
        let f = Folder::new(&["docs/a.md", "src/main.rs"]);
        let found = f.find("docs/a.md", &["src/old.rs", "src/old.rs:12", "src/old/x.rs", "Node.js", "old.rs", "lib/old.rs", "src/old", "/src/old.rs"]);
        assert_eq!(found[..3], [Outcome::Missing, Outcome::Missing, Outcome::Missing]);
        assert_eq!(found[3..], [const { Outcome::Unknown }; 5]);
        // One that git ignores is there all the same.
        let f = Folder::new(&["docs/a.md", "src/out/data.json"]);
        std::fs::write(f.0.join(".gitignore"), "out\n").unwrap();
        assert_eq!(f.find("docs/a.md", &["data.json", "src/data.json"]), [f.at("src/out/data.json"), Outcome::Missing]);
        // Without the time to look everywhere, nothing can be said to be missing.
        let wanted = [parse("src/old.rs").unwrap()];
        let project = Project::of(&f.0.join("docs/a.md"), Some(&f.0), None);
        assert_eq!(project.find(&wanted, Duration::ZERO), [Outcome::Unknown]);
    }

    #[test]
    fn links_lead_to_a_file_or_nowhere() {
        let f = Folder::new(&["docs/a.md", "docs/b.md"]);
        let project = Project::of(&f.0.join("docs/a.md"), Some(&f.0), None);
        let link = |path: &str| project.link(&f.0.join(path));
        assert_eq!((link("docs/b.md"), link("docs/b"), link("docs/c.md")), (f.at("docs/b.md"), f.at("docs/b"), Outcome::Missing));
        // Websites are often written without the ending.
        assert_eq!((link("docs/guide"), project.link(Path::new("/guide.html"))), (Outcome::Unknown, Outcome::Unknown));
    }

    #[test]
    fn the_project_ends_where_its_history_does() {
        let f = Folder::new(&["one/.git/HEAD", "one/docs/a.md", "one/x.rs", "two/x.rs", "two/y.rs", "two/b.md"]);
        assert_eq!(Project::of(&f.0.join("one/docs/a.md"), Some(&f.0), None).root(), f.0.join("one"));
        assert_eq!(f.find("one/docs/a.md", &["x.rs", "y.rs"]), [f.at("one/x.rs"), Outcome::Unknown]);
        // Without a history, the open folder is the project, if the document is in it.
        assert_eq!(Project::of(&f.0.join("two/b.md"), Some(&f.0), None).root(), f.0);
        assert_eq!(Project::of(&f.0.join("two/b.md"), Some(&f.0.join("one")), None).root(), f.0.join("two"));
    }

    #[test]
    fn nothing_is_looked_up_outside_the_project_and_the_home_folder() {
        let f = Folder::new(&["home/notes/a.md", "work/docs/a.md", "secret.md"]);
        let project = Project::of(&f.0.join("work/docs/a.md"), Some(&f.0.join("work")), Some(f.0.join("home")));
        let near = |name: &str| project.near(&parse(name).unwrap());
        assert_eq!(near("~/notes/a.md"), Some(f.0.join("home/notes/a.md")));
        assert_eq!(near(f.0.join("home/notes/a.md").to_str().unwrap()), Some(f.0.join("home/notes/a.md")));
        // Asking for some places makes macOS connect to other computers, and for
        // others it asks the user first.
        assert_eq!(near("../../secret.md"), None);
        for dir in ["home/Documents", "home/Music", "home/Desktop/one", "home/Desktop/two"] {
            std::fs::create_dir_all(f.0.join(dir)).unwrap();
            std::fs::write(f.0.join(dir).join("a.md"), "").unwrap();
        }
        assert_eq!(near("~/Documents/a.md"), None);
        let own = Project::of(&f.0.join("home/Desktop/one/a.md"), None, Some(f.0.join("home")));
        assert!(own.near(&parse("~/Desktop/two/a.md").unwrap()).is_some() && own.near(&parse("~/Music/a.md").unwrap()).is_none());
        assert_eq!(near(f.0.join("secret.md").to_str().unwrap()), None);
    }
}
