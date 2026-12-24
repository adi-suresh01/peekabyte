//! What was open when the app quit.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::files::write_private;
use crate::theme::Appearance;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub windows: Vec<WindowState>,
    pub zoom: f64,
    pub appearance: Appearance,
    /// Whether the title bar leaves out how much memory the app takes.
    pub hides_memory: bool,
}

impl Default for Session {
    fn default() -> Self {
        Self { windows: Vec::new(), zoom: 1.0, appearance: Appearance::default(), hides_memory: false }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowState {
    pub folder: Option<PathBuf>,
    pub tabs: Vec<TabState>,
    /// Which of the tabs was on screen.
    pub active: usize,
    /// Left, bottom, width and height. All zero when unknown.
    pub frame: [f64; 4],
    pub sidebar_width: f64,
    pub sidebar_visible: bool,
    pub expanded: Vec<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TabState {
    pub path: PathBuf,
    pub temporary: bool,
    pub raw: bool,
    pub anchor: usize,
}

const FILE: &str = "session.json";

impl Session {
    /// The last session, or an empty one if there is none that can be read.
    pub fn load(dir: &Path) -> Self {
        let bytes = std::fs::read(dir.join(FILE)).ok();
        bytes.and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        write_private(&dir.join(FILE), &serde_json::to_vec(self)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_comes_back_and_a_damaged_one_is_empty() {
        let dir = std::env::temp_dir().join(format!("peekabyte-session-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(Session::load(&dir), Session::default());
        let tab = TabState { path: "/x/a.md".into(), temporary: true, raw: true, anchor: 7 };
        let window = WindowState {
            folder: Some("/x".into()),
            tabs: vec![tab],
            active: 0,
            frame: [1.0, 2.0, 3.5, 4.0],
            sidebar_width: 260.0,
            sidebar_visible: false,
            expanded: vec!["/x/docs".into()],
        };
        let session = Session { windows: vec![window], zoom: 1.2, appearance: Appearance::Light, hides_memory: true };
        session.save(&dir).unwrap();
        assert_eq!(Session::load(&dir), session);
        // An older or newer version of the app may know other fields.
        std::fs::write(dir.join("session.json"), r#"{"windows": [{"folder": "/x", "new": 1}]}"#).unwrap();
        assert_eq!(Session::load(&dir).windows[0].folder, Some("/x".into()));
        std::fs::write(dir.join("session.json"), "{\"windows\": [").unwrap();
        assert_eq!(Session::load(&dir), Session::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
