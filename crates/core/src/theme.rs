//! Every color in the app. A theme is one value of [`Theme`], and [`theme`] is the
//! one in use.

use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

/// Red, green, blue, alpha.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba(pub u8, pub u8, pub u8, pub u8);

impl Rgba {
    pub const fn solid(red: u8, green: u8, blue: u8) -> Self {
        Self(red, green, blue, 255)
    }

    /// As it is written on the web, such as `#1f1f1fff`.
    pub fn for_web(self) -> String {
        let Self(r, g, b, a) = self;
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    }
}

const fn rgb(hex: u32) -> Rgba {
    Rgba((hex >> 16) as u8, (hex >> 8) as u8, hex as u8, 255)
}

const fn white(alpha: u8) -> Rgba {
    Rgba(255, 255, 255, alpha)
}

const fn black(alpha: u8) -> Rgba {
    Rgba(0, 0, 0, alpha)
}

/// What the user chose.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    #[default]
    Dark,
    Light,
    /// As the rest of macOS.
    System,
}

impl Appearance {
    pub fn is_light(self, system_is_light: bool) -> bool {
        match self {
            Self::Dark => false,
            Self::Light => true,
            Self::System => system_is_light,
        }
    }
}

static IS_LIGHT: AtomicBool = AtomicBool::new(false);

/// The colors to draw with.
pub fn theme() -> &'static Theme {
    if is_light() { &LIGHT_MODERN } else { &DARK_MODERN }
}

pub fn is_light() -> bool {
    IS_LIGHT.load(Ordering::Relaxed)
}

/// Changes the colors for what is drawn from now on. Returns whether they are
/// different from before.
pub fn set_light(light: bool) -> bool {
    IS_LIGHT.swap(light, Ordering::Relaxed) != light
}

#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    pub sidebar_bg: Rgba,
    pub content_bg: Rgba,
    /// Behind the pages of a PDF.
    pub paper: Rgba,
    pub text: Rgba,
    pub tab_active_text: Rgba,
    pub accent: Rgba,
    pub tab_inactive_text: Rgba,
    pub border: Rgba,
    pub link: Rgba,
    pub code_bg: Rgba,
    pub code_border: Rgba,
    pub inline_code_text: Rgba,
    pub inline_code_bg: Rgba,
    pub quote_bg: Rgba,
    pub quote_bar: Rgba,
    /// The match that find is at, and all the others.
    pub find_match: Rgba,
    pub find_others: Rgba,
    pub line_number: Rgba,
    pub line_number_active: Rgba,
    pub error: Rgba,
    /// Names of files that are not there, also on the background of code.
    pub missing: Rgba,
    /// What is new since one last looked: dots in the sidebar, bars on the page.
    pub changed: Rgba,
    pub heading_rule: Rgba,
    pub table_header_rule: Rgba,
    pub table_row_rule: Rgba,
    /// The chosen row in the sidebar, with and without the keyboard focus.
    pub row_focused: Rgba,
    pub row_chosen: Rgba,
    pub input_bg: Rgba,
    pub input_border: Rgba,
    /// Boxes that float over the page.
    pub panel_bg: Rgba,
    pub panel_border: Rgba,
    pub icon_markdown: Rgba,
    pub icon_image: Rgba,
    pub icon_other: Rgba,
    pub code: CodeColors,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CodeColors {
    pub comment: Rgba,
    pub string: Rgba,
    pub number: Rgba,
    pub keyword: Rgba,
    pub control: Rgba,
    pub function: Rgba,
    pub type_: Rgba,
    pub variable: Rgba,
}

/// VS Code's Dark Modern.
pub static DARK_MODERN: Theme = Theme {
    sidebar_bg: rgb(0x181818),
    content_bg: rgb(0x1F1F1F),
    paper: rgb(0xFFFFFF),
    text: rgb(0xCCCCCC),
    tab_active_text: rgb(0xFFFFFF),
    accent: rgb(0x0078D4),
    tab_inactive_text: rgb(0x9D9D9D),
    border: rgb(0x2B2B2B),
    link: rgb(0x4DAAFC),
    code_bg: rgb(0x2B2B2B),
    code_border: rgb(0x313131),
    inline_code_text: rgb(0xD0D0D0),
    inline_code_bg: rgb(0x3C3C3C),
    quote_bg: rgb(0x2B2B2B),
    quote_bar: rgb(0x616161),
    find_match: rgb(0x9E6A03),
    find_others: Rgba(0xEA, 0x5C, 0x00, 0x55),
    line_number: rgb(0x6E7681),
    line_number_active: rgb(0xCCCCCC),
    error: rgb(0xF85149),
    missing: rgb(0xFF7B72),
    changed: rgb(0x0078D4),
    heading_rule: white(46),
    table_header_rule: white(176),
    table_row_rule: white(46),
    row_focused: rgb(0x04395E),
    row_chosen: rgb(0x37373D),
    input_bg: rgb(0x313131),
    input_border: rgb(0x3C3C3C),
    panel_bg: rgb(0x202020),
    panel_border: rgb(0x454545),
    icon_markdown: rgb(0x519ABA),
    icon_image: rgb(0xA074C4),
    icon_other: rgb(0x9D9D9D),
    code: CodeColors {
        comment: rgb(0x6A9955),
        string: rgb(0xCE9178),
        number: rgb(0xB5CEA8),
        keyword: rgb(0x569CD6),
        control: rgb(0xC586C0),
        function: rgb(0xDCDCAA),
        type_: rgb(0x4EC9B0),
        variable: rgb(0x9CDCFE),
    },
};

/// VS Code's Light Modern.
pub static LIGHT_MODERN: Theme = Theme {
    sidebar_bg: rgb(0xF8F8F8),
    content_bg: rgb(0xFFFFFF),
    paper: rgb(0xFFFFFF),
    text: rgb(0x3B3B3B),
    tab_active_text: rgb(0x3B3B3B),
    accent: rgb(0x005FB8),
    tab_inactive_text: rgb(0x616161),
    border: rgb(0xE5E5E5),
    link: rgb(0x005FB8),
    code_bg: rgb(0xF8F8F8),
    code_border: rgb(0xE5E5E5),
    inline_code_text: rgb(0x3B3B3B),
    inline_code_bg: rgb(0xE0E0E0),
    quote_bg: rgb(0xF8F8F8),
    quote_bar: rgb(0xE5E5E5),
    find_match: rgb(0xA8AC94),
    find_others: Rgba(0xEA, 0x5C, 0x00, 0x55),
    line_number: rgb(0x6E7681),
    line_number_active: rgb(0x171184),
    error: rgb(0xC72E0F),
    missing: rgb(0xB3200A),
    changed: rgb(0x005FB8),
    heading_rule: black(46),
    table_header_rule: black(176),
    table_row_rule: black(46),
    row_focused: rgb(0xE8E8E8),
    row_chosen: rgb(0xE4E6F1),
    input_bg: rgb(0xFFFFFF),
    input_border: rgb(0xCECECE),
    panel_bg: rgb(0xF8F8F8),
    panel_border: rgb(0xC8C8C8),
    icon_markdown: rgb(0x498BA7),
    icon_image: rgb(0x9068B0),
    icon_other: rgb(0x868686),
    code: CodeColors {
        comment: rgb(0x008000),
        string: rgb(0xA31515),
        number: rgb(0x098658),
        keyword: rgb(0x0000FF),
        control: rgb(0xAF00DB),
        function: rgb(0x795E26),
        type_: rgb(0x267F99),
        variable: rgb(0x001080),
    },
};

/// Laid over a page of a PDF, which is white in both themes: what is selected,
/// the match that find is at, and all the others.
pub const PAPER_SELECTION: Rgba = Rgba(0x00, 0x78, 0xD4, 0x4D);
pub const PAPER_MATCH: Rgba = Rgba(0xFF, 0x78, 0x00, 0x80);
pub const PAPER_OTHERS: Rgba = Rgba(0xFF, 0xD6, 0x00, 0x66);

#[cfg(test)]
mod tests {
    use super::*;

    /// Contrast of two solid colors, as the web guidelines define it.
    fn contrast(a: Rgba, b: Rgba) -> f64 {
        let part = |v: u8| {
            let v = f64::from(v) / 255.0;
            if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        let light = |c: Rgba| 0.2126 * part(c.0) + 0.7152 * part(c.1) + 0.0722 * part(c.2) + 0.05;
        let (a, b) = (light(a), light(b));
        a.max(b) / a.min(b)
    }

    #[test]
    fn text_can_be_read_in_both_themes() {
        for t in [&DARK_MODERN, &LIGHT_MODERN] {
            let c = &t.code;
            for (what, text, behind) in [
                ("text", t.text, t.content_bg),
                ("sidebar", t.text, t.sidebar_bg),
                ("chosen row", t.text, t.row_focused),
                ("chosen row without focus", t.text, t.row_chosen),
                ("other tabs", t.tab_inactive_text, t.sidebar_bg),
                ("link", t.link, t.content_bg),
                ("inline code", t.inline_code_text, t.inline_code_bg),
                ("file named in code", t.link, t.inline_code_bg),
                ("missing file named in code", t.missing, t.inline_code_bg),
                ("link to a missing file", t.missing, t.content_bg),
                ("input", t.text, t.input_bg),
                ("line numbers", t.line_number, t.content_bg),
                ("error", t.error, t.panel_bg),
                ("found", t.text, t.find_match),
                ("comment", c.comment, t.code_bg),
                ("string", c.string, t.code_bg),
                ("number", c.number, t.code_bg),
                ("keyword", c.keyword, t.code_bg),
                ("control", c.control, t.code_bg),
                ("function", c.function, t.code_bg),
                ("type", c.type_, t.code_bg),
                ("variable", c.variable, t.code_bg),
            ] {
                let is = contrast(text, behind);
                // Two colors of VS Code that are weak on purpose.
                let least = if what == "found" || what == "line numbers" { 2.8 } else { 4.0 };
                assert!(is >= least, "{what}: {is:.2}");
            }
        }
    }

    #[test]
    fn marks_on_paper_leave_the_text_readable() {
        let over = |c: Rgba, v: u8| {
            let part = |c: u8, a: u8| ((u32::from(c) * u32::from(a) + u32::from(v) * (255 - u32::from(a))) / 255) as u8;
            Rgba(part(c.0, c.3), part(c.1, c.3), part(c.2, c.3), 0xFF)
        };
        for mark in [PAPER_SELECTION, PAPER_MATCH, PAPER_OTHERS] {
            assert!(contrast(over(mark, 0), over(mark, 0xFF)) >= 4.5);
        }
    }

    #[test]
    fn the_choice_decides_unless_it_is_left_to_the_system() {
        assert!(!Appearance::Dark.is_light(true));
        assert!(Appearance::Light.is_light(false));
        assert!(Appearance::System.is_light(true));
        assert!(!Appearance::System.is_light(false));
    }
}
