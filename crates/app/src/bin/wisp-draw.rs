//! Works out how Mermaid diagrams and formulas look, for the app.
//!
//! It is a program of its own that runs for a few milliseconds. The app never
//! pays for its memory, and a diagram that makes it fail or hang does no harm.

use std::collections::HashSet;
use std::io::{Read, Write};

use mermaid_svg::Theme;
use wisp_core::doc::Formula;
use wisp_core::drawing::{Color, Drawing, Request, Shape, Source, read};
use wisp_core::theme::{DARK_MODERN, LIGHT_MODERN, Rgba};

/// Seconds that one drawing may take.
const PATIENCE: u32 = 2;
/// Space around a diagram.
const MARGIN: f32 = 6.0;
/// Size of the letters of a formula, in points. They look as large as those of the
/// text around them, whose size is 14.
const LETTERS: f32 = 15.7;

fn main() {
    let mut input = Vec::new();
    let _ = std::io::stdin().read_to_end(&mut input);
    let Ok(request) = serde_json::from_slice::<Request>(&input) else { return };
    let text = if request.is_light { LIGHT_MODERN.text } else { DARK_MODERN.text }.for_web();
    let theme = theme(request.is_light);
    // Letters that the app has already.
    let mut sent = HashSet::new();
    let mut out = std::io::stdout().lock();
    for source in &request.sources {
        // macOS ends the program when the time is up, whatever it is doing.
        unsafe { libc::alarm(PATIENCE) };
        #[cfg(feature = "drive")]
        misbehave(source.text());
        let mut drawing = match source {
            Source::Diagram(source) => diagram(source, &theme),
            Source::Formula(source) => formula(source, &text),
        };
        if let Some(drawing) = &mut drawing {
            drawing.glyphs.retain(|(id, _)| sent.insert(*id));
        }
        // Each on its own line, so that those before a failure are not lost.
        let is_written = serde_json::to_writer(&mut out, &drawing).is_ok() && out.write_all(b"\n").is_ok() && out.flush().is_ok();
        if !is_written {
            return;
        }
    }
}

fn formula(source: &Formula, color: &str) -> Option<Drawing> {
    let options = mathra::Options { display: source.is_display, ..Default::default() };
    let made = mathra::convert(&source.tex, &options).ok()?;
    // Rather the text as it was written than one with something left out.
    if !made.warnings.is_empty() {
        return None;
    }
    let mut drawing = read(&made.svg.replace("currentColor", color))?;
    // One on a line of its own is a little larger.
    drawing.scale(LETTERS / 1000.0 * if source.is_display { 1.15 } else { 1.0 });
    Some(drawing)
}

fn diagram(text: &str, theme: &Theme) -> Option<Drawing> {
    let mut svg = mermaid_svg::render_with(text, theme).ok()?;
    // Hollow arrows are white in every theme.
    if let Some(end) = svg.find("</defs>") {
        let hollow = svg[..end].replace("fill=\"#fff\"", &format!("fill=\"{}\"", theme.bg));
        svg.replace_range(..end, &hollow);
    }
    let mut drawing = read(&svg)?;
    drawing.trim(MARGIN);
    // Charts have colors that no theme changes, many of them purple. Those that
    // someone chose stay as they are.
    let has_own_colors = ["fill:", "stroke:", "themeVariables"].iter().any(|own| text.contains(own));
    if !has_own_colors {
        for shape in &mut drawing.shapes {
            match shape {
                Shape::Outline(_, look) => [&mut look.fill, &mut look.stroke].into_iter().flatten().for_each(turn_blue),
                Shape::Label(label) => label.parts.iter_mut().for_each(|p| turn_blue(&mut p.color)),
                Shape::Glyph { color, .. } => turn_blue(color),
            }
        }
    }
    Some(drawing)
}

/// Turns purple into a blue that is as light and as strong.
fn turn_blue(color: &mut Color) {
    let [r, g, b] = [0, 1, 2].map(|i| i32::from(color[i]));
    let (high, low) = (r.max(g).max(b), r.min(g).min(b));
    // Blue is strongest, and there is about as much red as green, or more.
    if b == high && high - low > 8 && r * 10 >= g * 9 {
        *color = [low as u8, ((low + high) / 2) as u8, high as u8, color[3]];
    }
}

/// The colors of the app, instead of those of Mermaid.
fn theme(is_light: bool) -> Theme {
    let (own, base) = if is_light { (&LIGHT_MODERN, Theme::default_theme()) } else { (&DARK_MODERN, Theme::dark()) };
    let c = |color: Rgba| color.for_web().into();
    Theme {
        fg: c(own.text),
        fg_muted: c(own.tab_inactive_text),
        bg: c(own.content_bg),
        actor_fill: c(own.code_bg),
        actor_stroke: c(own.link),
        lifeline: c(own.quote_bar),
        arrow_stroke: c(own.tab_inactive_text),
        note_fill: c(own.inline_code_bg),
        note_stroke: c(own.quote_bar),
        activation_fill: c(own.inline_code_bg),
        activation_stroke: c(own.link),
        frame_label_fill: c(own.inline_code_bg),
        flow_node_fill: c(own.code_bg),
        flow_node_stroke: c(own.link),
        flow_edge_stroke: c(own.tab_inactive_text),
        flow_label_bg: c(own.content_bg),
        flow_cluster_fill: c(own.sidebar_bg),
        flow_cluster_stroke: c(own.quote_bar),
        ..base
    }
}

/// Fails on purpose, to test that the app can take it.
#[cfg(feature = "drive")]
fn misbehave(text: &str) {
    if text.contains("%% crash") {
        std::process::abort();
    }
    while text.contains("%% hang") {
        std::hint::spin_loop();
    }
}
