//! Rewrites SVG text so macOS draws it as a browser would. Its SVG support has
//! no embedded fonts, reads only the first name in a list of fonts, and ignores
//! `dominant-baseline`. Diagram tools such as Excalidraw rely on all three.

use std::ops::Range;

/// A font macOS can use.
#[derive(Debug, Clone, PartialEq)]
pub struct Font {
    pub name: String,
    /// Height of the middle of the text above its baseline, as a share of the size.
    pub middle: f64,
}

/// Fonts stored inside the file: the name each is given, and its data in base64.
pub fn embedded_fonts(svg: &str) -> Vec<(&str, &str)> {
    font_faces(svg)
        .filter_map(|range| {
            let face = &svg[range];
            let family = face.split_once("font-family:")?.1;
            let family = unquote(&family[..family.find([';', '}'])?]);
            let data = face.split_once("base64,")?.1;
            let end = data.find(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '+' | '/' | '='))?;
            Some((family, &data[..end]))
        })
        .collect()
}

/// Rewrites the text. `pick` finds a font by one of the names in the file.
pub fn adapt(svg: &str, pick: impl Fn(&str) -> Option<Font>) -> String {
    let mut out = String::with_capacity(svg.len());
    let mut at = 0;
    for face in font_faces(svg) {
        out.push_str(&svg[at..face.start]);
        at = face.end;
    }
    out.push_str(&svg[at..]);
    // Fonts come last, because centering needs the original names.
    replace_fonts(&center_text(&out, &pick), &pick)
}

/// Width and height in points, from the first `<svg>` tag.
pub fn size(svg: &str) -> Option<(f64, f64)> {
    let mut rest = svg;
    let tag = loop {
        rest = &rest[rest.find('<')?..];
        if rest.starts_with("<!--") {
            rest = &rest[rest.find("-->")?..];
        } else if rest.starts_with("<svg") {
            break &rest[..rest.find('>')?];
        } else {
            rest = &rest[1..];
        }
    };
    let length = |name| {
        let value = &tag[attribute(tag, name)?];
        value.trim().trim_end_matches("px").parse::<f64>().ok()
    };
    let view = attribute(tag, "viewBox").and_then(|r| {
        let mut sides = tag[r].split([' ', ',']).filter(|p| !p.is_empty()).skip(2).map(str::parse::<f64>);
        Some((sides.next()?.ok()?, sides.next()?.ok()?)).filter(|(w, h)| *w > 0.0 && *h > 0.0)
    });
    let size = match (length("width"), length("height"), view) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some(v)) => (w, w * v.1 / v.0),
        (None, Some(h), Some(v)) => (h * v.0 / v.1, h),
        (None, None, Some(v)) => v,
        // What browsers use when the file does not say.
        (w, h, None) => (w.unwrap_or(300.0), h.unwrap_or(150.0)),
    };
    Some(size).filter(|(w, h)| *w > 0.0 && *h > 0.0)
}

/// Where each `@font-face { … }` is.
fn font_faces(svg: &str) -> impl Iterator<Item = Range<usize>> {
    svg.match_indices("@font-face").filter_map(|(start, _)| Some(start..start + svg[start..].find('}')? + 1))
}

/// Where the value of an attribute is inside a tag.
fn attribute(tag: &str, name: &str) -> Option<Range<usize>> {
    tag.match_indices(name).find_map(|(at, _)| {
        if !tag[..at].ends_with(|c: char| c.is_ascii_whitespace()) {
            return None;
        }
        let value = tag[at + name.len()..].strip_prefix('=')?;
        let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let start = at + name.len() + 2;
        Some(start..start + tag[start..].find(quote)?)
    })
}

/// Moves text down where the file asks for its middle to be at `y`.
fn center_text(svg: &str, pick: &impl Fn(&str) -> Option<Font>) -> String {
    let mut out = String::with_capacity(svg.len());
    let mut at = 0;
    for (start, _) in svg.match_indices("<text") {
        let Some(len) = svg[start..].find('>') else { break };
        let tag = &svg[start..start + len];
        let value = |name| attribute(tag, name).map(|r| &tag[r]);
        let number = |name| value(name).and_then(|v| v.trim_end_matches("px").parse::<f64>().ok());
        let (Some(y), Some(size), Some("central" | "middle")) = (number("y"), number("font-size"), value("dominant-baseline"))
        else {
            continue;
        };
        let middle = value("font-family").and_then(|list| first_font(list, pick)).map_or(0.35, |f| f.middle);
        let y_at = attribute(tag, "y").map_or(0..0, |r| start + r.start..start + r.end);
        out.push_str(&svg[at..y_at.start]);
        let y = ((y + size * middle) * 100.0).round() / 100.0;
        out.push_str(&y.to_string());
        at = y_at.end;
    }
    out.push_str(&svg[at..]);
    out
}

/// Replaces lists of fonts, in attributes and in styles, with one that exists.
fn replace_fonts(svg: &str, pick: &impl Fn(&str) -> Option<Font>) -> String {
    let mut out = String::with_capacity(svg.len());
    let mut at = 0;
    for (start, name) in svg.match_indices("font-family") {
        let rest = &svg[start + name.len()..];
        let list = if let Some(value) = rest.strip_prefix("=\"") {
            value.find('"').map(|len| (2, len))
        } else if let Some(value) = rest.strip_prefix("='") {
            value.find('\'').map(|len| (2, len))
        } else {
            rest.strip_prefix(':').map(|value| (1, style_value_len(value)))
        };
        let Some((skip, len)) = list else { continue };
        let from = start + name.len() + skip;
        if let Some(font) = first_font(&svg[from..from + len], pick) {
            out.push_str(&svg[at..from]);
            out.push_str(&font.name);
            at = from + len;
        }
    }
    out.push_str(&svg[at..]);
    out
}

/// Length of a value in a style, which may contain names in quotes and may
/// itself sit inside a quoted attribute.
fn style_value_len(value: &str) -> usize {
    let mut at = 0;
    while let Some(next) = value[at..].find([';', '}', '<', '>', '"', '\'']) {
        at += next;
        let quote = &value[at..=at];
        if !matches!(quote, "\"" | "'") {
            return at;
        }
        match value[at + 1..].find(quote) {
            Some(len) if !value[at + 1..][..len].contains(['=', ';', '}', '<', '>']) => at += len + 2,
            _ => return at,
        }
    }
    value.len()
}

fn first_font(list: &str, pick: &impl Fn(&str) -> Option<Font>) -> Option<Font> {
    list.split(',').map(unquote).filter(|n| !n.is_empty()).find_map(pick)
}

fn unquote(name: &str) -> &str {
    let name = name.trim();
    let name = name.strip_prefix("&quot;").and_then(|n| n.strip_suffix("&quot;")).unwrap_or(name);
    name.trim_matches(['"', '\'']).trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FACE: &str = "@font-face{font-family:Hand;src:url(data:font/woff2;base64,QUJD) format('woff2');}";

    fn pick(name: &str) -> Option<Font> {
        match name {
            "Hand" => Some(Font { name: "Hand3".into(), middle: 0.25 }),
            "Menlo" => Some(Font { name: "Menlo".into(), middle: 0.3 }),
            _ => None,
        }
    }

    #[test]
    fn finds_embedded_fonts() {
        let svg = format!("<svg><style>{FACE} @font-face {{ font-family: \"B c\"; src: url(\"data:x;base64,REVG\"); }}</style></svg>");
        assert_eq!(embedded_fonts(&svg), [("Hand", "QUJD"), ("B c", "REVG")]);
        assert_eq!(embedded_fonts("<style>@font-face{font-family:A;src:url(https://a.com/f)}</style>"), []);
        assert_eq!(embedded_fonts("@font-face{font-family:A;src:url(data:x;base64,AB"), []);
    }

    #[test]
    fn drops_font_data_and_names_a_font_macos_has() {
        let svg = format!("<svg><style>{FACE}.a{{fill:red}}</style><text font-family=\"Hand, 'X', cursive\">t</text></svg>");
        assert_eq!(adapt(&svg, pick), "<svg><style>.a{fill:red}</style><text font-family=\"Hand3\">t</text></svg>");
    }

    #[test]
    fn skips_missing_fonts_in_a_list() {
        assert_eq!(adapt("<text font-family=\"Nope, Menlo\">", pick), "<text font-family=\"Menlo\">");
        assert_eq!(adapt("<text font-family=\"Nope, Other\">", pick), "<text font-family=\"Nope, Other\">");
        assert_eq!(adapt("<style>.a{font-family: 'Nope', Menlo; x:y}</style>", pick), "<style>.a{font-family:Menlo; x:y}</style>");
        assert_eq!(adapt("<text style='font-family:\"Nope\",Menlo'>", pick), "<text style='font-family:Menlo'>");
    }

    #[test]
    fn centers_text_by_moving_it_down() {
        let text = |attrs: &str| adapt(&format!("<text {attrs}>t</text>"), pick);
        assert_eq!(
            text(r#"x="1" y="100" font-family="Hand" font-size="20" dominant-baseline="central""#),
            r#"<text x="1" y="105" font-family="Hand3" font-size="20" dominant-baseline="central">t</text>"#
        );
        // Without a known font, a third of the size is close for most.
        assert_eq!(text(r#"y="10" font-size="10px" dominant-baseline="middle""#), r#"<text y="13.5" font-size="10px" dominant-baseline="middle">t</text>"#);
        assert_eq!(text(r#"y="10" font-size="10""#), r#"<text y="10" font-size="10">t</text>"#);
        assert_eq!(text(r#"y="2em" font-size="10" dominant-baseline="middle""#), r#"<text y="2em" font-size="10" dominant-baseline="middle">t</text>"#);
    }

    #[test]
    fn reads_the_size() {
        assert_eq!(size("<?xml?><!-- <svg width='1'> --><svg viewBox=\"18 31 828 602\" width=\"414\" height=\"301px\">"), Some((414.0, 301.0)));
        assert_eq!(size("<svg viewBox='0 0 80,40' width='100%'>"), Some((80.0, 40.0)));
        assert_eq!(size("<svg viewBox='0 0 80 40' width='160'>"), Some((160.0, 80.0)));
        assert_eq!(size("<svg stroke-width='3'>"), Some((300.0, 150.0)));
        assert_eq!(size("<html>"), None);
        assert_eq!(size("<svg width='0' height='5'>"), None);
    }

    #[test]
    fn broken_input_is_left_alone() {
        for svg in ["", "<", "<text", "<text y=", "<text y=\"", "@font-face", "@font-face{", "font-family:", "font-family=\"", "\u{e9}<text \u{e9}=\"\u{e9}\"\u{e9}>\u{e9}"] {
            assert_eq!(adapt(svg, pick), svg);
            embedded_fonts(svg);
            size(svg);
        }
    }
}
