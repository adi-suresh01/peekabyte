//! Every color in the app. To change the theme, change or replace [`DARK_MODERN`].

/// Red, green, blue, alpha.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba(pub u8, pub u8, pub u8, pub u8);

const fn rgb(hex: u32) -> Rgba {
    Rgba((hex >> 16) as u8, (hex >> 8) as u8, hex as u8, 255)
}

const fn white(alpha: u8) -> Rgba {
    Rgba(255, 255, 255, alpha)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    pub sidebar_bg: Rgba,
    pub content_bg: Rgba,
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
    pub find_match: Rgba,
    pub heading_rule: Rgba,
    pub table_header_rule: Rgba,
    pub table_row_rule: Rgba,
    /// The chosen row in the sidebar, with and without the keyboard focus.
    pub row_focused: Rgba,
    pub row_chosen: Rgba,
    pub input_bg: Rgba,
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
    heading_rule: white(46),
    table_header_rule: white(176),
    table_row_rule: white(46),
    row_focused: rgb(0x04395E),
    row_chosen: rgb(0x37373D),
    input_bg: rgb(0x313131),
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
