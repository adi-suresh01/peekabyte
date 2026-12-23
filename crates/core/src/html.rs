//! Splits HTML into tags and text. What the tags mean is decided in `markdown`.

#[derive(Debug, PartialEq)]
pub enum Token {
    Open { name: String, attrs: Vec<(String, String)> },
    Close(String),
    Text(String),
}

impl Token {
    pub fn attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
        attrs.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }
}

/// Comments and declarations are dropped. Broken HTML never fails; it gives
/// whatever tags can be made out.
pub fn tokens(html: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut rest = html;
    while !rest.is_empty() {
        let tag = rest.find('<').unwrap_or(rest.len());
        if tag > 0 {
            out.push(Token::Text(decode(&rest[..tag])));
            rest = &rest[tag..];
            continue;
        }
        if let Some(comment) = rest.strip_prefix("<!--") {
            rest = comment.split_once("-->").map_or("", |(_, after)| after);
        } else if rest.starts_with("<!") || rest.starts_with("<?") {
            rest = rest.split_once('>').map_or("", |(_, after)| after);
        } else if let Some(name) = name_at(rest.strip_prefix("</").unwrap_or("")) {
            out.push(Token::Close(name));
            rest = rest.split_once('>').map_or("", |(_, after)| after);
        } else if let Some(name) = name_at(&rest[1..]) {
            let (attrs, after) = attributes(&rest[1 + name.len()..]);
            rest = after;
            let raw = matches!(name.as_str(), "script" | "style");
            let close = format!("</{name}");
            out.push(Token::Open { name, attrs });
            if raw {
                let end = rest.to_ascii_lowercase().find(&close).unwrap_or(rest.len());
                out.push(Token::Text(rest[..end].to_owned()));
                rest = &rest[end..];
            }
        } else {
            out.push(Token::Text("<".to_owned()));
            rest = &rest[1..];
        }
    }
    out
}

fn name_at(s: &str) -> Option<String> {
    let end = s.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(s.len());
    s.starts_with(|c: char| c.is_ascii_alphabetic()).then(|| s[..end].to_ascii_lowercase())
}

/// Reads attributes up to the closing `>` and returns what follows it.
fn attributes(mut s: &str) -> (Vec<(String, String)>, &str) {
    let mut attrs = Vec::new();
    loop {
        s = s.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        if let Some(after) = s.strip_prefix('>') {
            return (attrs, after);
        }
        if s.is_empty() {
            return (attrs, "");
        }
        let end = s.find(|c: char| c.is_whitespace() || matches!(c, '=' | '>' | '/')).unwrap_or(s.len());
        // A stray `=` would otherwise be an empty name and never move on.
        let end = end.max(s.chars().next().map_or(0, char::len_utf8));
        let name = s[..end].to_ascii_lowercase();
        s = s[end..].trim_start();
        let mut value = "";
        if let Some(after) = s.strip_prefix('=') {
            let after = after.trim_start();
            let quote = after.chars().next().filter(|c| matches!(c, '"' | '\''));
            (value, s) = match quote {
                Some(q) => after[1..].split_once(q).unwrap_or((&after[1..], "")),
                None => after.split_at(after.find(|c: char| c.is_whitespace() || c == '>').unwrap_or(after.len())),
            };
        }
        attrs.push((name, decode(value)));
    }
}

/// Replaces the character references people actually write.
pub fn decode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.bytes().take(12).position(|b| b == b';');
        match end.and_then(|end| Some((reference(&rest[1..end])?, end))) {
            Some((c, end)) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

fn reference(name: &str) -> Option<char> {
    if let Some(number) = name.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => number.parse().ok()?,
        };
        return char::from_u32(code);
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        "copy" => '\u{a9}',
        "reg" => '\u{ae}',
        "trade" => '\u{2122}',
        "mdash" => '\u{2014}',
        "ndash" => '\u{2013}',
        "hellip" => '\u{2026}',
        "bull" => '\u{2022}',
        "middot" => '\u{b7}',
        "larr" => '\u{2190}',
        "rarr" => '\u{2192}',
        "times" => '\u{d7}',
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attributes_in_every_quoting() {
        let Token::Open { name, attrs } = &tokens(r#"<IMG src="a b.png" alt='x > y' width=20 hidden/>"#)[0] else { panic!() };
        assert_eq!(name, "img");
        let get = |n| Token::attr(attrs, n);
        assert_eq!((get("src"), get("alt"), get("width")), (Some("a b.png"), Some("x > y"), Some("20")));
        assert_eq!(get("hidden"), Some(""));
    }

    #[test]
    fn broken_html_always_ends() {
        for s in ["<", "<a", "<a href=", "<a =\">", "</", "<!--", "a < b", "<a \u{e9}=1>", "&#xFFFFFFFF; &; &\u{e9};"] {
            tokens(s);
        }
        assert_eq!(tokens("a < b"), [Token::Text("a ".into()), Token::Text("<".into()), Token::Text(" b".into())]);
    }

    #[test]
    fn references_are_decoded() {
        assert_eq!(decode("a &amp; b &#65;&#x42; &nope; &"), "a & b AB &nope; &");
    }
}
