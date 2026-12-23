//! Colors code. Small hand-written scanners, because full grammars would cost
//! more memory than the rest of the app.

use std::ops::Range;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Comment,
    String,
    Number,
    Keyword,
    Control,
    Function,
    Type,
    Variable,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    /// Byte range in the text.
    pub range: Range<usize>,
    pub kind: TokenKind,
}

pub const LANGS: [&str; 17] = [
    "bash", "python", "yaml", "json", "rust", "c", "cpp", "swift", "toml", "go", "js", "ts", "sql", "xml", "html",
    "css", "markdown",
];

/// Colors `text`. Languages it does not know give no tokens.
pub fn highlight(lang: &str, text: &str) -> Vec<Token> {
    let Some(lang) = canonical(&lang.to_ascii_lowercase()) else { return Vec::new() };
    let mut scan = Scan { src: text, at: 0, out: Vec::new() };
    match lang {
        "bash" => shell(&mut scan),
        "yaml" => yaml(&mut scan),
        "xml" | "html" => markup(&mut scan),
        "markdown" => markdown(&mut scan),
        "css" => css(&mut scan),
        _ => code(&mut scan, rules(lang)),
    }
    scan.out
}

pub fn lang_for_path(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    if matches!(name.as_str(), ".zshrc" | ".bashrc" | ".zprofile" | ".bash_profile" | ".profile" | ".zshenv") {
        return Some("bash");
    }
    canonical(name.rsplit_once('.')?.1)
}

/// Maps the names people write after ``` and file extensions to one name.
fn canonical(name: &str) -> Option<&'static str> {
    Some(match name {
        "bash" | "sh" | "shell" | "zsh" | "console" | "shellsession" | "shell-session" => "bash",
        "python" | "py" | "python3" | "pyi" => "python",
        "yaml" | "yml" => "yaml",
        "json" | "jsonc" | "json5" | "jsonl" => "json",
        "rust" | "rs" => "rust",
        "c" | "h" => "c",
        "cpp" | "c++" | "cc" | "cxx" | "hpp" | "hh" | "cuda" | "metal" => "cpp",
        "swift" => "swift",
        "toml" => "toml",
        "go" | "golang" => "go",
        "js" | "javascript" | "jsx" | "mjs" | "cjs" => "js",
        "ts" | "typescript" | "tsx" | "mts" => "ts",
        "sql" => "sql",
        "xml" | "svg" | "plist" => "xml",
        "html" | "htm" | "vue" => "html",
        "css" | "scss" | "less" => "css",
        "markdown" | "md" | "mdx" => "markdown",
        _ => return None,
    })
}

/// What a C-like or Python-like language is made of.
struct Rules {
    line_comment: &'static [&'static str],
    block_comment: Option<(&'static str, &'static str)>,
    /// Opening and closing marks, and whether the string may span lines.
    /// Longer marks come first.
    strings: &'static [(&'static str, &'static str, bool)],
    keywords: &'static str,
    control: &'static str,
    types: &'static str,
    /// A name or string followed by this is a key.
    key_mark: Option<char>,
    ignore_case: bool,
}

const PLAIN: Rules = Rules {
    line_comment: &["//"],
    block_comment: Some(("/*", "*/")),
    strings: &[("\"", "\"", false), ("'", "'", false)],
    keywords: "",
    control: "",
    types: "",
    key_mark: None,
    ignore_case: false,
};

static PYTHON: Rules = Rules {
    line_comment: &["#"],
    block_comment: None,
    strings: &[("\"\"\"", "\"\"\"", true), ("'''", "'''", true), ("\"", "\"", false), ("'", "'", false)],
    keywords: "and class def False global in is lambda None nonlocal not or True self cls",
    control: "as assert async await break case continue del elif else except finally for from if import match pass raise return try while with yield",
    types: "int float str bool bytes list dict set tuple object type",
    ..PLAIN
};

static JSON: Rules = Rules { strings: &[("\"", "\"", false)], keywords: "true false null", key_mark: Some(':'), ..PLAIN };

static TOML: Rules = Rules {
    line_comment: &["#"],
    block_comment: None,
    strings: &[("\"\"\"", "\"\"\"", true), ("'''", "'''", true), ("\"", "\"", false), ("'", "'", false)],
    keywords: "true false inf nan",
    key_mark: Some('='),
    ..PLAIN
};

static RUST: Rules = Rules {
    strings: &[("r#\"", "\"#", true), ("\"", "\"", true)],
    keywords: "as async const crate dyn enum extern false fn impl let mod move mut pub ref self Self static struct super trait true type union unsafe use where",
    control: "await break continue else for if in loop match return while yield",
    types: "bool char f32 f64 i8 i16 i32 i64 i128 isize str u8 u16 u32 u64 u128 usize",
    ..PLAIN
};

static C: Rules = Rules {
    keywords: "auto const enum extern false inline NULL register restrict signed sizeof static struct true typedef union unsigned void volatile",
    control: "break case continue default do else for goto if return switch while #include #define #if #ifdef #ifndef #else #elif #endif #pragma #undef",
    types: "bool char double float int long short int8_t int16_t int32_t int64_t uint8_t uint16_t uint32_t uint64_t size_t ssize_t ptrdiff_t",
    ..PLAIN
};

static CPP: Rules = Rules {
    keywords: "alignas auto class concept const constexpr const_cast decltype delete dynamic_cast enum explicit export extern false final friend inline mutable namespace new noexcept nullptr operator override private protected public reinterpret_cast requires signed sizeof static static_cast struct template this true typedef typename union unsigned using virtual void volatile NULL",
    control: "break case catch continue co_await co_return co_yield default do else for goto if return switch throw try while #include #define #if #ifdef #ifndef #else #elif #endif #pragma #undef",
    types: C.types,
    ..PLAIN
};

static SWIFT: Rules = Rules {
    strings: &[("\"\"\"", "\"\"\"", true), ("\"", "\"", false)],
    keywords: "actor any as associatedtype class deinit enum extension false fileprivate final func import in indirect init inout internal is lazy let mutating nil nonisolated open operator override private protocol public required self Self some static struct subscript super true typealias unowned var weak",
    control: "async await break case catch continue default defer do else fallthrough for guard if repeat return switch throw throws try where while",
    ..PLAIN
};

static GO: Rules = Rules {
    strings: &[("`", "`", true), ("\"", "\"", false), ("'", "'", false)],
    keywords: "chan const false func interface iota map nil package struct true type var",
    control: "break case continue default defer else fallthrough for go goto if import range return select switch",
    types: "any bool byte complex64 complex128 error float32 float64 int int8 int16 int32 int64 rune string uint uint8 uint16 uint32 uint64 uintptr",
    ..PLAIN
};

static JS: Rules = Rules {
    strings: &[("`", "`", true), ("\"", "\"", false), ("'", "'", false)],
    keywords: "abstract any as class const constructor declare delete enum extends false function get implements in infer instanceof interface is keyof let namespace new null of private protected public readonly satisfies set static super this true type typeof undefined unknown var void",
    control: "async await break case catch continue default do else export finally for from if import return switch throw try while yield",
    types: "bigint boolean never number object string symbol",
    ..PLAIN
};

static SQL: Rules = Rules {
    line_comment: &["--"],
    keywords: "add all alter and any as asc auto_increment begin between by cascade case check column commit constraint create cross database default delete desc distinct drop else end exists explain false foreign from full function grant group having if in index inner insert into is join key left like limit not null offset on or order outer over partition primary references returning right rollback row select set table then transaction trigger true truncate union unique update using values view when where window with",
    types: "bigint blob bool boolean char date datetime decimal double float int integer interval json jsonb numeric real serial smallint text time timestamp timestamptz uuid varchar",
    ignore_case: true,
    ..PLAIN
};

fn rules(lang: &str) -> &'static Rules {
    match lang {
        "python" => &PYTHON,
        "json" => &JSON,
        "toml" => &TOML,
        "rust" => &RUST,
        "c" => &C,
        "cpp" => &CPP,
        "swift" => &SWIFT,
        "go" => &GO,
        "sql" => &SQL,
        _ => &JS,
    }
}

struct Scan<'a> {
    src: &'a str,
    at: usize,
    out: Vec<Token>,
}

impl<'a> Scan<'a> {
    fn rest(&self) -> &'a str {
        &self.src[self.at..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn before(&self) -> Option<char> {
        self.src[..self.at].chars().next_back()
    }

    fn skip(&mut self) {
        self.at += self.peek().map_or(0, char::len_utf8);
    }

    /// Moves past everything `f` accepts and returns it.
    fn take_while(&mut self, f: impl Fn(char) -> bool) -> &'a str {
        let rest = self.rest();
        let len = rest.find(|c| !f(c)).unwrap_or(rest.len());
        self.at += len;
        &rest[..len]
    }

    fn line_end(&self) -> usize {
        self.rest().find('\n').map_or(self.src.len(), |n| self.at + n)
    }

    /// Colors everything from `start` to the current position.
    fn push(&mut self, start: usize, kind: TokenKind) {
        if self.at > start {
            self.out.push(Token { range: start..self.at, kind });
        }
    }

    fn push_to(&mut self, end: usize, kind: TokenKind) {
        let start = self.at;
        self.at = end;
        self.push(start, kind);
    }

    /// Reads a string whose opening mark is at the current position. A string
    /// that is never closed ends with its line, or the text if it may span lines.
    fn string(&mut self, open: &str, close: &str, lines: bool, kind: TokenKind) {
        let start = self.at;
        self.at += open.len();
        while let Some(c) = self.peek() {
            if self.rest().starts_with(close) {
                self.at += close.len();
                break;
            }
            if c == '\n' && !lines {
                break;
            }
            self.skip();
            if c == '\\' && self.peek().is_some_and(|c| c != '\n') {
                self.skip();
            }
        }
        self.push(start, kind);
    }

    fn number(&mut self) {
        let start = self.at;
        loop {
            self.take_while(|c| c.is_ascii_alphanumeric() || c == '_');
            let mut after = self.rest().chars();
            // `1.5` is one number, `1..5` is two, and `1.max()` is a call.
            if after.next() != Some('.') || !after.next().is_some_and(|c| c.is_ascii_digit()) {
                break;
            }
            self.at += 1;
        }
        self.push(start, TokenKind::Number);
    }
}

fn has(words: &str, word: &str) -> bool {
    words.split(' ').any(|w| w == word)
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn code(s: &mut Scan, rules: &Rules) {
    let rust = std::ptr::eq(rules, &RUST);
    let decorators = std::ptr::eq(rules, &PYTHON) || std::ptr::eq(rules, &JS);
    while let Some(c) = s.peek() {
        let rest = s.rest();
        if rules.line_comment.iter().any(|m| rest.starts_with(m)) {
            s.push_to(s.line_end(), TokenKind::Comment);
        } else if let Some((open, close)) = rules.block_comment.filter(|(open, _)| rest.starts_with(open)) {
            let end = rest[open.len()..].find(close).map_or(rest.len(), |n| open.len() + n + close.len());
            s.push_to(s.at + end, TokenKind::Comment);
        } else if let Some((open, close, lines)) = rules.strings.iter().find(|(open, ..)| rest.starts_with(open)) {
            let start = s.at;
            s.string(open, close, *lines, TokenKind::String);
            let end = s.rest().trim_start();
            if rules.key_mark.is_some_and(|mark| end.starts_with(mark))
                && let Some(last) = s.out.last_mut().filter(|t| t.range.start == start)
            {
                last.kind = TokenKind::Variable;
            }
        } else if rust && c == '\'' {
            rust_quote(s);
        } else if c == '[' && std::ptr::eq(rules, &TOML) && s.before().is_none_or(|b| b == '\n') {
            s.push_to(s.line_end(), TokenKind::Type);
        } else if c == '@' && decorators {
            let start = s.at;
            s.skip();
            s.take_while(|c| is_word(c) || c == '.');
            if s.at > start + 1 {
                s.push(start, TokenKind::Function);
            }
        } else if c.is_ascii_digit() {
            s.number();
        } else if is_word(c) || (c == '#' && rules.control.contains("#include")) {
            word(s, rules);
        } else {
            s.skip();
        }
    }
}

fn word(s: &mut Scan, rules: &Rules) {
    let start = s.at;
    s.skip();
    // Bare keys may contain dashes, as in `dev-dependencies = 1`.
    let dashes = rules.key_mark == Some('=');
    let word = &s.src[start..start + (s.at - start) + s.take_while(|c| is_word(c) || (dashes && matches!(c, '-' | '.'))).len()];
    let lower;
    let word = if rules.ignore_case {
        lower = word.to_ascii_lowercase();
        lower.as_str()
    } else {
        word
    };
    let next = s.rest().trim_start_matches([' ', '\t']);
    let kind = if rules.key_mark.is_some_and(|mark| next.starts_with(mark)) {
        TokenKind::Variable
    } else if has(rules.control, word) {
        TokenKind::Control
    } else if has(rules.keywords, word) {
        TokenKind::Keyword
    } else if has(rules.types, word) {
        TokenKind::Type
    } else if s.rest().starts_with('(') {
        TokenKind::Function
    } else if word.starts_with(char::is_uppercase) && !rules.ignore_case {
        TokenKind::Type
    } else {
        return;
    };
    s.push(start, kind);
}

/// A quote in Rust starts either a character or a lifetime.
fn rust_quote(s: &mut Scan) {
    let mut chars = s.rest().char_indices().skip(1);
    let first = chars.next().map(|(_, c)| c);
    let end = match first {
        Some('\\') => s.rest()[2..].char_indices().skip(1).find(|(_, c)| matches!(c, '\'' | '\n')).map(|(i, c)| (i + 2, c)),
        Some(c) if c != '\n' => chars.next(),
        _ => None,
    };
    match end {
        Some((i, '\'')) => s.push_to(s.at + i + 1, TokenKind::String),
        _ => {
            s.skip();
            s.take_while(is_word);
        }
    }
}

fn shell(s: &mut Scan) {
    const CONTROL: &str = "if then else elif fi for while until do done case esac in return break continue function select";
    const KEYWORDS: &str = "export local readonly declare unset alias source set shift trap exit";
    // True where the next word is the name of a command.
    let mut command = true;
    while let Some(c) = s.peek() {
        let start = s.at;
        match c {
            '#' if s.before().is_none_or(char::is_whitespace) => s.push_to(s.line_end(), TokenKind::Comment),
            '\'' => {
                // Backslashes mean nothing inside single quotes.
                let rest = &s.rest()[1..];
                let end = rest.find('\'').map_or(rest.len(), |n| n + 1);
                s.push_to(s.at + 1 + end, TokenKind::String);
                command = false;
            }
            '"' => {
                s.string("\"", "\"", true, TokenKind::String);
                command = false;
            }
            '$' => {
                s.skip();
                if s.rest().starts_with('{') {
                    let rest = s.rest();
                    s.at += rest.find(['}', '\n']).map_or(rest.len(), |n| n + usize::from(rest[n..].starts_with('}')));
                } else {
                    s.take_while(is_word);
                }
                if s.at > start + 1 {
                    s.push(start, TokenKind::Variable);
                    command = false;
                }
            }
            '\\' => {
                // Also steps over an escaped line break, which continues the command.
                s.skip();
                s.skip();
            }
            '\n' | ';' | '|' | '&' | '(' | '`' | '{' => {
                s.skip();
                command = true;
            }
            c if c.is_whitespace() || matches!(c, ')' | '<' | '>' | '}') => s.skip(),
            _ => {
                let stop = |c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '$' | ';' | '|' | '&' | '(' | ')' | '<' | '>' | '`' | '\\');
                let word = s.take_while(|c| !stop(c));
                let name = word.split('=').next().unwrap_or("");
                if command && has(CONTROL, word) {
                    s.push(start, TokenKind::Control);
                    command = !matches!(word, "for" | "case" | "select" | "function" | "return");
                } else if command && has(KEYWORDS, word) {
                    s.push(start, TokenKind::Keyword);
                    command = false;
                } else if command && name.len() < word.len() && !name.is_empty() && name.chars().all(is_word) {
                    let end = s.at;
                    s.at = start + name.len();
                    s.push(start, TokenKind::Variable);
                    s.at = end;
                } else if command {
                    s.push(start, TokenKind::Function);
                    command = false;
                } else if has("do then in", word) {
                    s.push(start, TokenKind::Control);
                    command = word != "in";
                }
            }
        }
    }
}

fn yaml(s: &mut Scan) {
    // Indent of the key whose text follows on the next lines, after `|` or `>`.
    let mut block: Option<usize> = None;
    while s.at < s.src.len() {
        let end = s.line_end();
        let line = &s.src[s.at..end];
        let indent = line.len() - line.trim_start().len();
        if let Some(outer) = block {
            if line.trim().is_empty() || indent > outer {
                s.at += indent.min(line.len());
                s.push_to(end, TokenKind::String);
                s.skip();
                continue;
            }
            block = None;
        }
        s.take_while(|c| c == ' ' || c == '\t');
        while s.rest().starts_with("- ") && s.at < end {
            s.at += 2;
            s.take_while(|c| c == ' ');
        }
        let line = &s.src[s.at..end.max(s.at)];
        let quoted = line.starts_with(['"', '\'']);
        let key = line.match_indices(':').map(|(i, _)| i).find(|i| line[i + 1..].is_empty() || line[i + 1..].starts_with([' ', '\r']));
        if let Some(len) = key.filter(|_| !quoted && !line.starts_with(['#', '{', '['])) {
            s.push_to(s.at + len, TokenKind::Keyword);
            s.at += 1;
        }
        s.take_while(|c| c == ' ' || c == '\t' || c == '\r');
        let line = &s.src[s.at..end.max(s.at)];
        if line.starts_with(['|', '>']) && key.is_some() {
            block = Some(indent);
            s.at = end;
        }
        yaml_value(s, end);
        s.at = end;
        s.skip();
    }
}

fn yaml_value(s: &mut Scan, end: usize) {
    while s.at < end {
        let line = &s.src[s.at..end];
        let c = s.peek().unwrap_or(' ');
        if c == '#' && s.before().is_none_or(char::is_whitespace) {
            s.push_to(end, TokenKind::Comment);
        } else if c == '"' || c == '\'' {
            let mark = if c == '"' { "\"" } else { "'" };
            s.string(mark, mark, false, TokenKind::String);
        } else if c.is_whitespace() || matches!(c, '[' | ']' | '{' | '}' | ',') {
            s.skip();
        } else {
            let comment = line.find(" #").unwrap_or(line.len());
            let len = line[..comment].find([',', ']', '}']).unwrap_or(comment);
            let value = line[..len].trim_end();
            let kind = match value {
                "true" | "false" | "null" | "~" | "yes" | "no" => TokenKind::Keyword,
                v if v.parse::<f64>().is_ok() => TokenKind::Number,
                _ => TokenKind::String,
            };
            s.push_to(s.at + value.len(), kind);
            if value.is_empty() {
                s.skip();
            }
        }
    }
}

fn markup(s: &mut Scan) {
    while let Some(open) = s.rest().find('<') {
        s.at += open;
        if s.rest().starts_with("<!--") {
            let end = s.rest().find("-->").map_or(s.src.len(), |n| s.at + n + 3);
            s.push_to(end, TokenKind::Comment);
            continue;
        }
        s.skip();
        s.take_while(|c| matches!(c, '/' | '!' | '?'));
        let name = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | ':' | '.');
        let start = s.at;
        s.take_while(name);
        s.push(start, TokenKind::Keyword);
        while let Some(c) = s.peek().filter(|c| !matches!(c, '>' | '<')) {
            let start = s.at;
            match c {
                '"' => s.string("\"", "\"", true, TokenKind::String),
                '\'' => s.string("'", "'", true, TokenKind::String),
                c if name(c) => {
                    s.take_while(name);
                    s.push(start, TokenKind::Variable);
                }
                _ => s.skip(),
            }
        }
    }
}

fn css(s: &mut Scan) {
    let mut depth = 0u32;
    let name = |c: char| is_word(c) || c == '-';
    while let Some(c) = s.peek() {
        let start = s.at;
        if s.rest().starts_with("/*") {
            let end = s.rest().find("*/").map_or(s.src.len(), |n| s.at + n + 2);
            s.push_to(end, TokenKind::Comment);
        } else if c == '"' || c == '\'' {
            let mark = if c == '"' { "\"" } else { "'" };
            s.string(mark, mark, false, TokenKind::String);
        } else if c == '@' {
            s.skip();
            s.take_while(name);
            s.push(start, TokenKind::Control);
        } else if c.is_ascii_digit() || (c == '#' && depth > 0) {
            s.skip();
            s.take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '%'));
            s.push(start, TokenKind::Number);
        } else if name(c) || (matches!(c, '.' | '#' | '$') && s.rest()[1..].starts_with(name)) {
            s.skip();
            s.take_while(name);
            if s.rest().starts_with('(') {
                s.push(start, TokenKind::Function);
            } else if depth > 0 && s.rest().trim_start().starts_with(':') {
                s.push(start, TokenKind::Variable);
            } else if depth == 0 {
                s.push(start, TokenKind::Function);
            }
        } else {
            depth = match c {
                '{' => depth + 1,
                '}' => depth.saturating_sub(1),
                _ => depth,
            };
            s.skip();
        }
    }
}

fn markdown(s: &mut Scan) {
    let mut fence: Option<&str> = None;
    while s.at < s.src.len() {
        let end = s.line_end();
        let line = &s.src[s.at..end];
        let text = line.trim_start();
        let mark = ["```", "~~~"].into_iter().find(|m| text.starts_with(m));
        s.at += line.len() - text.len();
        if fence.is_some() || mark.is_some() {
            // Only the marks are colored, so code inside stays readable.
            if mark.is_some() && (fence.is_none() || fence == mark) {
                fence = if fence.is_none() { mark } else { None };
                s.push_to(end, TokenKind::String);
            }
        } else if text.starts_with('#') {
            s.push_to(end, TokenKind::Keyword);
        } else {
            markdown_line(s, end);
        }
        s.at = end;
        s.skip();
    }
}

fn markdown_line(s: &mut Scan, end: usize) {
    let text = &s.src[s.at..end];
    if text.starts_with('>') {
        s.push_to(s.at + 1, TokenKind::Comment);
    } else if text.starts_with("- ") || text.starts_with("* ") || text.starts_with("+ ") {
        s.push_to(s.at + 1, TokenKind::Keyword);
    }
    while s.at < end {
        let rest = &s.src[s.at..end];
        // Length of the piece that starts here, if it is closed on this line.
        let closed = |open: &str, close: &str| {
            let inner = rest.strip_prefix(open)?;
            inner.find(close).filter(|n| *n > 0).map(|n| open.len() + n + close.len())
        };
        if let Some(len) = closed("`", "`") {
            s.push_to(s.at + len, TokenKind::String);
        } else if let Some(len) = closed("**", "**") {
            s.push_to(s.at + len, TokenKind::Keyword);
        } else if let Some(len) = closed("<!--", "-->") {
            s.push_to(s.at + len, TokenKind::Comment);
        } else if let Some(len) = closed("](", ")") {
            s.at += 1;
            s.push_to(s.at + len - 1, TokenKind::String);
        } else {
            s.skip();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::TokenKind::*;
    use super::*;

    fn toks<'a>(lang: &str, src: &'a str) -> Vec<(&'a str, TokenKind)> {
        highlight(lang, src).into_iter().map(|t| (&src[t.range], t.kind)).collect()
    }

    #[test]
    fn rust_line() {
        assert_eq!(toks("rust", "let x = 1; // hi"), [("let", Keyword), ("1", Number), ("// hi", Comment)]);
        assert_eq!(toks("rs", "fn f(a: &'a str) { 'x' }")[..2], [("fn", Keyword), ("f", Function)]);
        assert_eq!(toks("rust", "&'a T, 'x', '\\n'"), [("T", Type), ("'x'", String), ("'\\n'", String)]);
        assert_eq!(toks("rust", "0..10"), [("0", Number), ("10", Number)]);
    }

    #[test]
    fn shell_words() {
        assert_eq!(toks("bash", "echo a#b # c"), [("echo", Function), ("# c", Comment)]);
        assert_eq!(toks("sh", "echo $HOME")[1], ("$HOME", Variable));
        assert_eq!(toks("zsh", "A=1 ls | grep 'x'"), [("A", Variable), ("ls", Function), ("grep", Function), ("'x'", String)]);
        assert_eq!(toks("bash", "if true; then ls; fi")[0], ("if", Control));
        assert_eq!(toks("bash", "a \\\n  b"), [("a", Function)]);
    }

    #[test]
    fn python_strings_and_defs() {
        assert_eq!(toks("python", "\"\"\"a\nb\"\"\""), [("\"\"\"a\nb\"\"\"", String)]);
        assert_eq!(toks("py", "def f(): return None"), [("def", Keyword), ("f", Function), ("return", Control), ("None", Keyword)]);
        assert_eq!(toks("python", "@dataclass\nclass A:")[0], ("@dataclass", Function));
    }

    #[test]
    fn json_keys_differ_from_values() {
        assert_eq!(toks("json", r#"{"a": "b", "c": true}"#), [
            ("\"a\"", Variable), ("\"b\"", String), ("\"c\"", Variable), ("true", Keyword)
        ]);
    }

    #[test]
    fn yaml_and_toml() {
        assert_eq!(toks("yaml", "a: b # c\n- d: 1\ne: |\n  x: y\n"), [
            ("a", Keyword), ("b", String), ("# c", Comment), ("d", Keyword), ("1", Number), ("e", Keyword), ("x: y", String)
        ]);
        assert_eq!(toks("toml", "[a.b]\nk = \"v\""), [("[a.b]", Type), ("k", Variable), ("\"v\"", String)]);
    }

    #[test]
    fn markup() {
        assert_eq!(toks("html", "<a href=\"u\">t</a><!-- c -->"), [
            ("a", Keyword), ("href", Variable), ("\"u\"", String), ("a", Keyword), ("<!-- c -->", Comment)
        ]);
        assert_eq!(toks("markdown", "# T\na **b** `c` [d](e)\n> q"), [
            ("# T", Keyword), ("**b**", Keyword), ("`c`", String), ("(e)", String), (">", Comment)
        ]);
    }

    #[test]
    fn css_and_sql() {
        assert_eq!(toks("css", ".a { color: red; }")[..2], [(".a", Function), ("color", Variable)]);
        assert_eq!(toks("sql", "select a FROM b -- c"), [("select", Keyword), ("FROM", Keyword), ("-- c", Comment)]);
    }

    #[test]
    fn unclosed_string_stops_at_line_end() {
        assert_eq!(toks("rust", "'\nlet y"), [("let", Keyword)]);
        assert_eq!(toks("js", "\"abc\nlet y"), [("\"abc", String), ("let", Keyword)]);
    }

    #[test]
    fn unknown_language_is_plain() {
        assert!(highlight("klingon", "let x").is_empty());
        assert!(highlight("text", "let x").is_empty());
    }

    #[test]
    fn tokens_are_ordered_and_on_char_boundaries() {
        let samples = [
            "// h\u{e9}llo \u{1F600}\n\"\u{1F600}\" 'x' $a # \u{e9} <b> `c` /* \u{1F600}",
            "\u{1F600}'\u{1F600}'\\\u{1F600}$\u{1F600}${\u{1F600}} @\u{e9} \"\\\u{1F600}",
            "<\u{e9} \u{e9}=\u{e9}>&\u{e9}; - \u{e9}: |\n \u{e9}\n**\u{e9} [\u{e9}](\u{e9}",
            "", "\\", "\"", "'", "`", "$", "@", "<", "<!--", "/*", "```", "- ", "a:", "[",
        ];
        for lang in LANGS {
            for src in samples {
                let mut end = 0;
                for t in highlight(lang, src) {
                    assert!(t.range.start >= end && t.range.end > t.range.start, "{lang}: {src:?}");
                    assert!(src.get(t.range.clone()).is_some(), "{lang}: {src:?}");
                    end = t.range.end;
                }
            }
        }
    }

    #[test]
    fn language_comes_from_the_file_name() {
        assert_eq!(lang_for_path("a/b.rs".as_ref()), Some("rust"));
        assert_eq!(lang_for_path("X.YML".as_ref()), Some("yaml"));
        assert_eq!(lang_for_path(".zshrc".as_ref()), Some("bash"));
        assert_eq!(lang_for_path("notes.txt".as_ref()), None);
    }
}
