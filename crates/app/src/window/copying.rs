//! Copying what is selected together with the file and the lines that it is from.

use std::path::Path;

use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
use objc2_foundation::NSString;
use peekabyte_core::changes::lines;
use peekabyte_core::files::{self, Loaded};
use peekabyte_core::lines::Lines;

use super::Window;

impl Window {
    /// Copies the selected text, under a line such as `docs/notes.md:12-30`.
    pub fn copy_with_source(&self, board: &NSPasteboard) {
        let Some(path) = self.tabs.borrow().active().map(|t| t.path.clone()) else { return };
        let found = if let Some(pdf) = &*self.pdf.borrow() {
            let Some(pages) = pdf.selected_pages() else { return self.ask_for_selection() };
            // It has said why if there is none.
            let Some(text) = pdf.text_to_copy() else { return };
            Some((pages_of(pages), text))
        } else if self.image.borrow().is_some() {
            None
        } else if let Some(editor) = &*self.editor.borrow() {
            let (all, range) = (editor.text_view().string(), editor.text_view().selectedRange());
            (range.length > 0).then(|| {
                let places = Lines::new(&all.to_string());
                let lines = (places.at(range.location) + 1, places.at(range.location + range.length - 1) + 1);
                (lines_of(lines), all.substringWithRange(range).to_string())
            })
        } else {
            let range = self.md.page().selectedRange();
            (range.length > 0).then(|| (self.source_lines(&path).map_or(String::new(), lines_of), self.md.page().plain_text(range)))
        };
        let Some((place, text)) = found else { return self.ask_for_selection() };
        let folder = self.folder();
        let name = folder.as_ref().and_then(|f| path.strip_prefix(f).ok()).unwrap_or(&path).display();
        board.clearContents();
        board.setString_forType(&NSString::from_str(&format!("{name}{place}\n\n{text}")), unsafe { NSPasteboardTypeString });
    }

    fn ask_for_selection(&self) {
        self.notify("Select some text first", None);
    }

    /// The lines that the selected text of a page is from. The page does not keep its
    /// source, so this reads the file again. `None` if it is different by now.
    fn source_lines(&self, path: &Path) -> Option<(usize, usize)> {
        let source = self.md.selected_source()?;
        if let Some(file) = self.tabs.borrow().active().and_then(|t| t.file.as_ref()) {
            return Some(lines(file.buffer.text(), source));
        }
        match files::load(path).ok()? {
            Loaded::Editable { text, stamp, .. } => (Some(stamp) == self.shown_stamp.get()).then(|| lines(&text, source)),
            Loaded::ReadOnly { text, .. } => Some(lines(&text, source)),
        }
    }

    /// Selects from one text to the end of the next, on a page or in raw text.
    #[cfg(feature = "drive")]
    pub fn select_words(&self, from: &str, to: &str) {
        use objc2_app_kit::NSTextView;
        let editor = self.editor.borrow();
        let view: &NSTextView = editor.as_ref().map_or(self.md.page(), |e| e.text_view());
        let text = view.string();
        let start = text.rangeOfString(&NSString::from_str(from)).location;
        let end = text.rangeOfString(&NSString::from_str(to));
        view.setSelectedRange(objc2_foundation::NSRange::new(start, end.location + end.length - start));
    }
}

fn lines_of((from, to): (usize, usize)) -> String {
    if from == to { format!(":{from}") } else { format!(":{from}-{to}") }
}

fn pages_of((from, to): (u32, u32)) -> String {
    if from == to { format!(", page {from}") } else { format!(", pages {from}-{to}") }
}
