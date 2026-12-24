//! Lines, areas and labels of a diagram, read from the kind of SVG that
//! diagram tools write. A drawing takes a few kilobytes, where a picture of it
//! would take many megabytes.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::doc::Formula;

/// More would take too long to draw.
const MAX_SHAPES: usize = 20_000;

/// Red, green, blue and how solid it is.
pub type Color = [u8; 4];

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Drawing {
    pub width: f32,
    pub height: f32,
    /// How much of a formula is below the line that its letters stand on.
    pub depth: f32,
    /// From the bottom up.
    pub shapes: Vec<Shape>,
    /// The letters that `Shape::Glyph` uses, by number. They count upwards.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub glyphs: Vec<(u32, Vec<Step>)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Shape {
    Outline(Vec<Step>, Look),
    Label(Label),
    /// A letter of a formula. Its outline is shared by all places it is used in.
    Glyph { id: u32, x: f32, y: f32, scale: f32, color: Color },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Step {
    Move(f32, f32),
    Line(f32, f32),
    /// Two control points, then the end.
    Curve(f32, f32, f32, f32, f32, f32),
    Close,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Look {
    pub fill: Option<Color>,
    pub stroke: Option<Color>,
    pub width: f32,
    /// Lengths of the pieces of a broken line and the gaps between them.
    pub dash: Vec<f32>,
    pub is_round: bool,
}

/// A line of text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Label {
    pub x: f32,
    /// Where the letters stand.
    pub y: f32,
    pub anchor: Anchor,
    pub size: f32,
    /// In degrees, to the right, around the place above.
    pub angle: f32,
    pub parts: Vec<Part>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Anchor {
    #[default]
    Start,
    Middle,
    End,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Part {
    pub text: String,
    pub color: Color,
    pub is_bold: bool,
    pub is_italic: bool,
}

impl Drawing {
    /// Leaves this much space around what can be seen.
    pub fn trim(&mut self, margin: f32) {
        let (mut low, mut high) = ((f32::MAX, f32::MAX), (f32::MIN, f32::MIN));
        let mut add = |x: f32, y: f32, around: f32| {
            low = (low.0.min(x - around), low.1.min(y - around));
            high = (high.0.max(x + around), high.1.max(y + around));
        };
        for shape in &self.shapes {
            match shape {
                Shape::Outline(steps, look) => {
                    let around = if look.stroke.is_some() { look.width / 2.0 } else { 0.0 };
                    for step in steps {
                        match *step {
                            Step::Move(x, y) | Step::Line(x, y) => add(x, y, around),
                            Step::Curve(a, b, c, d, x, y) => [(a, b), (c, d), (x, y)].into_iter().for_each(|p| add(p.0, p.1, around)),
                            Step::Close => {}
                        }
                    }
                }
                // Fonts are only known where it is drawn, so this is a guess that is
                // rather too large.
                Shape::Label(label) => {
                    let letters: usize = label.parts.iter().map(|p| p.text.chars().count()).sum();
                    let width = letters as f32 * label.size * 0.62;
                    let start = match label.anchor {
                        Anchor::Start => 0.0,
                        Anchor::Middle => -width / 2.0,
                        Anchor::End => -width,
                    };
                    let (sin, cos) = label.angle.to_radians().sin_cos();
                    for (x, y) in [(start, -label.size), (start + width, -label.size), (start, label.size * 0.3), (start + width, label.size * 0.3)] {
                        add(label.x + cos * x - sin * y, label.y + sin * x + cos * y, 0.0);
                    }
                }
                // Only in formulas, which have no space around them.
                Shape::Glyph { x, y, .. } => add(*x, *y, 0.0),
            }
        }
        if low.0 > high.0 {
            return;
        }
        let shift = Matrix([1.0, 0.0, 0.0, 1.0, margin - low.0, margin - low.1]);
        for shape in &mut self.shapes {
            match shape {
                Shape::Outline(steps, _) => steps.iter_mut().for_each(|s| *s = shift.step(*s)),
                Shape::Label(label) => (label.x, label.y) = shift.apply(label.x, label.y),
                Shape::Glyph { x, y, .. } => (*x, *y) = shift.apply(*x, *y),
            }
        }
        (self.width, self.height) = (high.0 - low.0 + 2.0 * margin, high.1 - low.1 + 2.0 * margin);
        self.depth = 0.0;
    }

    /// Makes everything larger or smaller.
    pub fn scale(&mut self, by: f32) {
        let matrix = Matrix([by, 0.0, 0.0, by, 0.0, 0.0]);
        for shape in &mut self.shapes {
            match shape {
                Shape::Outline(steps, look) => {
                    steps.iter_mut().for_each(|s| *s = matrix.step(*s));
                    look.dash.iter_mut().for_each(|d| *d *= by);
                    look.width *= by;
                }
                Shape::Label(label) => {
                    (label.x, label.y) = matrix.apply(label.x, label.y);
                    label.size *= by;
                }
                Shape::Glyph { x, y, scale, .. } => {
                    (*x, *y) = matrix.apply(*x, *y);
                    *scale *= by;
                }
            }
        }
        for side in [&mut self.width, &mut self.height, &mut self.depth] {
            *side *= by;
        }
    }
}

/// What the app asks its helper to draw.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub is_light: bool,
    pub sources: Vec<Source>,
}

/// What a drawing is made from.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Source {
    /// Mermaid.
    Diagram(String),
    Formula(Formula),
}

impl Source {
    pub fn text(&self) -> &str {
        match self {
            Self::Diagram(text) => text,
            Self::Formula(formula) => &formula.tex,
        }
    }
}

/// Reads the SVG of a diagram. `None` if there is nothing to see in it.
pub fn read(svg: &str) -> Option<Drawing> {
    let mut reader = Reader::default();
    let mut rest = svg;
    while let Some(start) = rest.find('<') {
        reader.text(&rest[..start]);
        rest = &rest[start..];
        let end = if rest.starts_with("<!--") { rest.find("-->")? + 3 } else { end_of_tag(rest)? };
        reader.tag(&rest[1..end - 1]);
        rest = &rest[end..];
    }
    let Reader { width, height, depth, shapes, glyphs, .. } = reader;
    let is_seen = width > 0.0 && height > 0.0 && !shapes.is_empty() && shapes.len() <= MAX_SHAPES;
    is_seen.then_some(Drawing { width, height, depth, shapes, glyphs })
}

/// Where a tag ends. Its attributes may contain a `>`.
fn end_of_tag(text: &str) -> Option<usize> {
    let mut quote = None;
    text.char_indices().find_map(|(i, c)| match (quote, c) {
        (None, '>') => Some(i + 1),
        (None, '"' | '\'') => {
            quote = Some(c);
            None
        }
        (Some(q), c) if q == c => {
            quote = None;
            None
        }
        _ => None,
    })
}

/// What an element passes on to those inside it.
#[derive(Clone)]
struct Context {
    fill: Option<Color>,
    stroke: Option<Color>,
    /// How solid the inside, the line, and both are.
    solid: [f32; 3],
    width: f32,
    dash: Vec<f32>,
    is_round: bool,
    size: f32,
    is_bold: bool,
    is_italic: bool,
    anchor: Anchor,
    matrix: Matrix,
}

impl Default for Context {
    fn default() -> Self {
        Self {
            fill: Some([0, 0, 0, 255]),
            stroke: None,
            solid: [1.0; 3],
            width: 1.0,
            dash: Vec::new(),
            is_round: false,
            size: 16.0,
            is_bold: false,
            is_italic: false,
            anchor: Anchor::Start,
            matrix: Matrix::default(),
        }
    }
}

/// An arrow, to be put at the end of lines.
#[derive(Default)]
struct Marker {
    scale: f32,
    /// The place in it that touches the end of the line.
    at: (f32, f32),
    turns_at_start: bool,
    shapes: Vec<(Vec<Step>, Look)>,
}

#[derive(Default)]
struct Reader {
    width: f32,
    height: f32,
    depth: f32,
    shapes: Vec<Shape>,
    glyphs: Vec<(u32, Vec<Step>)>,
    open: Vec<Context>,
    /// Outlines that are only drawn where something refers to them, by name.
    defined: HashMap<String, Vec<Step>>,
    is_defining: bool,
    /// How many open elements are not drawn, such as titles.
    hidden: usize,
    marker: Option<(String, Marker)>,
    markers: HashMap<String, Marker>,
    fade: Option<(String, Vec<Color>)>,
    fades: HashMap<String, Color>,
    /// The lines of the text being read, and where the next one starts.
    label: Option<(Vec<Label>, f32)>,
}

struct Tag<'a>(Vec<(&'a str, &'a str)>);

impl<'a> Tag<'a> {
    fn read(text: &'a str) -> Self {
        let mut attributes = Vec::new();
        let mut rest = text;
        while let Some((name, value)) = rest.split_once('=') {
            let value = value.trim_start();
            let Some(quote) = value.chars().next().filter(|c| matches!(c, '"' | '\'')) else { break };
            let Some((value, after)) = value[1..].split_once(quote) else { break };
            attributes.push((name.trim(), value));
            rest = after;
        }
        Self(attributes)
    }

    fn get(&self, name: &str) -> Option<&'a str> {
        self.0.iter().find(|(n, _)| *n == name).map(|(_, v)| *v)
    }

    fn number(&self, name: &str) -> Option<f32> {
        self.get(name)?.trim().trim_end_matches("px").parse::<f32>().ok().filter(|n| n.is_finite())
    }

    fn numbers(&self, name: &str) -> Vec<f32> {
        self.get(name).map_or_else(Vec::new, numbers)
    }
}

impl Reader {
    fn top(&self) -> Context {
        self.open.last().cloned().unwrap_or_default()
    }

    fn tag(&mut self, text: &str) {
        if let Some(name) = text.strip_prefix('/') {
            return self.close(name.trim());
        }
        let (text, is_empty) = text.strip_suffix('/').map_or((text, false), |t| (t, true));
        let end = text.find(char::is_whitespace).unwrap_or(text.len());
        let (name, tag) = (&text[..end], Tag::read(&text[end..]));
        if matches!(name, "clipPath" | "title" | "desc" | "metadata" | "filter" | "style" | "script" | "mask" | "pattern") || self.hidden > 0 {
            self.hidden += usize::from(!is_empty);
            return;
        }
        let context = self.inherit(&tag);
        match name {
            "svg" => return self.start(&tag, context),
            "marker" => {
                let wide = tag.numbers("viewBox").get(2).copied().filter(|w| *w > 0.0).unwrap_or(1.0);
                let marker = Marker {
                    scale: tag.number("markerWidth").unwrap_or(3.0) / wide,
                    at: (tag.number("refX").unwrap_or(0.0), tag.number("refY").unwrap_or(0.0)),
                    turns_at_start: tag.get("orient") == Some("auto-start-reverse"),
                    shapes: Vec::new(),
                };
                self.marker = Some((tag.get("id").unwrap_or("").to_owned(), marker));
                self.open.push(Context::default());
                return;
            }
            "linearGradient" | "radialGradient" => self.fade = Some((tag.get("id").unwrap_or("").to_owned(), Vec::new())),
            "stop" => {
                if let (Some((_, colors)), Some(color)) = (&mut self.fade, tag.get("stop-color").and_then(color)) {
                    colors.push(color);
                }
            }
            "defs" => self.is_defining = !is_empty,
            "path" if self.is_defining && self.marker.is_none() => {
                let steps = steps_of(name, &tag);
                self.defined.insert(tag.get("id").unwrap_or("").to_owned(), steps);
            }
            "use" => self.place(&tag, &context),
            "text" => {
                let (x, y) = (tag.number("x").unwrap_or(0.0), tag.number("y").unwrap_or(0.0));
                self.label = Some((vec![new_label(x, y, &context)], y));
            }
            "tspan" => {
                if let Some((lines, y)) = &mut self.label
                    && (tag.get("x").is_some() || tag.get("dy").is_some())
                {
                    *y = tag.number("y").unwrap_or(*y) + tag.number("dy").unwrap_or(0.0);
                    let x = tag.number("x").unwrap_or(lines.last().map_or(0.0, |l| l.x));
                    lines.push(new_label(x, *y, &context));
                }
            }
            _ => self.outline(steps_of(name, &tag), &tag, &context),
        }
        if !is_empty {
            self.open.push(context);
        } else if name == "text" {
            self.label = None;
        }
    }

    fn start(&mut self, tag: &Tag, mut context: Context) {
        if let [x, y, width, height] = tag.numbers("viewBox")[..] {
            (self.width, self.height, self.depth) = (width, height, y + height);
            context.matrix = Matrix([1.0, 0.0, 0.0, 1.0, -x, -y]);
        }
        self.open.push(context);
    }

    fn close(&mut self, name: &str) {
        if self.hidden > 0 {
            self.hidden -= 1;
            return;
        }
        self.open.pop();
        match name {
            "marker" => self.markers.extend(self.marker.take()),
            "defs" => self.is_defining = false,
            "linearGradient" | "radialGradient" => {
                if let Some((id, colors)) = self.fade.take().filter(|f| !f.1.is_empty()) {
                    let middle = |part: usize| (colors.iter().map(|c| u32::from(c[part])).sum::<u32>() / colors.len() as u32) as u8;
                    self.fades.insert(id, [0, 1, 2, 3].map(middle));
                }
            }
            "text" => {
                for mut label in self.label.take().map_or_else(Vec::new, |l| l.0) {
                    if let Some(first) = label.parts.first_mut() {
                        first.text = first.text.trim_start().to_owned();
                    }
                    if let Some(last) = label.parts.last_mut() {
                        last.text = last.text.trim_end().to_owned();
                    }
                    label.parts.retain(|p| !p.text.is_empty());
                    if !label.parts.is_empty() {
                        self.shapes.push(Shape::Label(label));
                    }
                }
            }
            _ => {}
        }
    }

    fn text(&mut self, text: &str) {
        let context = self.top();
        if let Some((lines, _)) = &mut self.label
            && let Some(line) = lines.last_mut()
            && self.hidden == 0
            && !text.is_empty()
            && let Some(color) = context.fill
        {
            // Once for the SVG, and once more because labels are HTML.
            let text = plain(&plain(text));
            line.parts.push(Part { text, color, is_bold: context.is_bold, is_italic: context.is_italic });
        }
    }

    fn inherit(&self, tag: &Tag) -> Context {
        let mut c = self.top();
        let paint = |name, old| match tag.get(name) {
            None => old,
            Some(value) => match value.strip_prefix("url(#").and_then(|v| v.strip_suffix(')')) {
                Some(id) => self.fades.get(id).copied(),
                None => color(value),
            },
        };
        c.fill = paint("fill", c.fill);
        c.stroke = paint("stroke", c.stroke);
        for (i, name) in ["fill-opacity", "stroke-opacity", "opacity"].into_iter().enumerate() {
            if let Some(solid) = tag.number(name) {
                c.solid[i] = solid.clamp(0.0, 1.0) * if i == 2 { c.solid[2] } else { 1.0 };
            }
        }
        c.width = tag.number("stroke-width").unwrap_or(c.width);
        if tag.get("stroke-dasharray").is_some() {
            c.dash = tag.numbers("stroke-dasharray");
        }
        c.is_round = tag.get("stroke-linecap").map_or(c.is_round, |v| v == "round");
        c.size = tag.number("font-size").unwrap_or(c.size);
        c.is_bold = tag.get("font-weight").map_or(c.is_bold, |v| matches!(v, "bold" | "600" | "700" | "800"));
        c.is_italic = tag.get("font-style").map_or(c.is_italic, |v| v == "italic");
        c.anchor = match tag.get("text-anchor") {
            Some("middle") => Anchor::Middle,
            Some("end") => Anchor::End,
            Some(_) => Anchor::Start,
            None => c.anchor,
        };
        if let Some(transform) = tag.get("transform") {
            c.matrix = c.matrix.then(Matrix::read(transform));
        }
        c
    }

    /// Draws an outline that was defined before.
    fn place(&mut self, tag: &Tag, context: &Context) {
        let Some(name) = tag.get("href").or(tag.get("xlink:href")).and_then(|h| h.strip_prefix('#')) else { return };
        let Some(steps) = self.defined.get(name) else { return };
        let mut context = context.clone();
        context.matrix = context.matrix.then(Matrix([1.0, 0.0, 0.0, 1.0, tag.number("x").unwrap_or(0.0), tag.number("y").unwrap_or(0.0)]));
        // The number of a letter in its font.
        let id = name.rsplit_once("-g").and_then(|(_, n)| n.parse::<u32>().ok());
        let [a, b, c, d, x, y] = context.matrix.0;
        let is_upright = b == 0.0 && c == 0.0 && a > 0.0 && a == -d;
        if let (Some(id), Some(color), true) = (id, look(&context).fill, is_upright && context.stroke.is_none()) {
            if !self.glyphs.iter().any(|g| g.0 == id) {
                self.glyphs.push((id, steps.clone()));
            }
            self.shapes.push(Shape::Glyph { id, x, y, scale: a, color });
        } else {
            let steps = steps.clone();
            self.outline(steps, tag, &context);
        }
    }

    fn outline(&mut self, steps: Vec<Step>, tag: &Tag, context: &Context) {
        if steps.len() < 2 {
            return;
        }
        let steps: Vec<_> = steps.into_iter().map(|s| context.matrix.step(s)).collect();
        let look = look(context);
        if let Some((_, marker)) = &mut self.marker {
            return marker.shapes.push((steps, look));
        }
        let ends = [("marker-start", true), ("marker-end", false)].into_iter().filter_map(|(name, is_start)| {
            let id = tag.get(name)?.strip_prefix("url(#")?.strip_suffix(')')?;
            let marker = self.markers.get(id)?;
            let (at, mut angle) = end_of(&steps, is_start)?;
            if is_start && marker.turns_at_start {
                angle += std::f32::consts::PI;
            }
            // The standard has arrows grow with the line, which is too much for
            // thick ones.
            let (scale, (sin, cos)) = (marker.scale * context.matrix.scale(), angle.sin_cos());
            let turn = Matrix([cos * scale, sin * scale, -sin * scale, cos * scale, at.0, at.1]);
            let matrix = turn.then(Matrix([1.0, 0.0, 0.0, 1.0, -marker.at.0, -marker.at.1]));
            Some(marker.shapes.iter().map(move |(steps, look)| {
                let steps = steps.iter().map(|s| matrix.step(*s)).collect();
                Shape::Outline(steps, Look { width: look.width * scale, ..look.clone() })
            }))
        });
        let ends: Vec<_> = ends.flatten().collect();
        self.shapes.push(Shape::Outline(steps, look));
        self.shapes.extend(ends);
    }
}

fn look(c: &Context) -> Look {
    let paint = |color: Option<Color>, solid: f32| {
        color.map(|[r, g, b, a]| [r, g, b, (f32::from(a) * solid * c.solid[2]).round() as u8])
    };
    let scale = c.matrix.scale();
    let stroke = paint(c.stroke, c.solid[1]).filter(|_| c.width > 0.0);
    // One that has no length at all would make macOS refuse to draw it.
    let is_broken = c.dash.iter().all(|d| *d >= 0.0) && c.dash.iter().sum::<f32>() > 0.0;
    let dash = if is_broken { c.dash.iter().map(|d| d * scale).collect() } else { Vec::new() };
    Look { fill: paint(c.fill, c.solid[0]), stroke, width: c.width * scale, dash, is_round: c.is_round }
}

fn new_label(x: f32, y: f32, c: &Context) -> Label {
    let (x, y) = c.matrix.apply(x, y);
    let [a, b, ..] = c.matrix.0;
    Label { x, y, anchor: c.anchor, size: c.size * c.matrix.scale(), angle: b.atan2(a).to_degrees(), parts: Vec::new() }
}

/// Where a line starts or ends, and in which direction it goes there.
fn end_of(steps: &[Step], is_start: bool) -> Option<((f32, f32), f32)> {
    let points: Vec<(f32, f32)> = steps
        .iter()
        .flat_map(|s| match *s {
            Step::Move(x, y) | Step::Line(x, y) => vec![(x, y)],
            Step::Curve(a, b, c, d, x, y) => vec![(a, b), (c, d), (x, y)],
            Step::Close => vec![],
        })
        .collect();
    let is_apart = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() + (a.1 - b.1).abs() > 0.01;
    let (at, from, to) = if is_start {
        let at = *points.first()?;
        (at, at, *points.iter().find(|p| is_apart(**p, at))?)
    } else {
        let at = *points.last()?;
        (at, *points.iter().rev().find(|p| is_apart(**p, at))?, at)
    };
    Some((at, (to.1 - from.1).atan2(to.0 - from.0)))
}

/// Moves, turns and scales, as in `matrix(a b c d e f)`.
#[derive(Clone, Copy)]
struct Matrix([f32; 6]);

impl Default for Matrix {
    fn default() -> Self {
        Self([1.0, 0.0, 0.0, 1.0, 0.0, 0.0])
    }
}

impl Matrix {
    fn read(text: &str) -> Self {
        let mut all = Self::default();
        for part in text.split_inclusive(')') {
            let Some((name, values)) = part.split_once('(') else { continue };
            let v = numbers(values.trim_end_matches(')'));
            let at = |i: usize, usual: f32| v.get(i).copied().unwrap_or(usual);
            let next = match name.trim().trim_start_matches(',').trim() {
                "translate" => Self([1.0, 0.0, 0.0, 1.0, at(0, 0.0), at(1, 0.0)]),
                "scale" => Self([at(0, 1.0), 0.0, 0.0, at(1, at(0, 1.0)), 0.0, 0.0]),
                "rotate" => {
                    let ((sin, cos), (x, y)) = (at(0, 0.0).to_radians().sin_cos(), (at(1, 0.0), at(2, 0.0)));
                    Self([cos, sin, -sin, cos, x - cos * x + sin * y, y - sin * x - cos * y])
                }
                "matrix" if v.len() == 6 => Self([v[0], v[1], v[2], v[3], v[4], v[5]]),
                _ => continue,
            };
            all = all.then(next);
        }
        all
    }

    /// First `inner`, then this.
    fn then(self, inner: Self) -> Self {
        let ([a, b, c, d, e, f], [g, h, i, j, k, l]) = (self.0, inner.0);
        Self([a * g + c * h, b * g + d * h, a * i + c * j, b * i + d * j, a * k + c * l + e, b * k + d * l + f])
    }

    fn apply(&self, x: f32, y: f32) -> (f32, f32) {
        let [a, b, c, d, e, f] = self.0;
        (a * x + c * y + e, b * x + d * y + f)
    }

    fn scale(&self) -> f32 {
        let [a, b, c, d, ..] = self.0;
        (a * d - b * c).abs().sqrt()
    }

    fn step(&self, step: Step) -> Step {
        match step {
            Step::Move(x, y) => {
                let (x, y) = self.apply(x, y);
                Step::Move(x, y)
            }
            Step::Line(x, y) => {
                let (x, y) = self.apply(x, y);
                Step::Line(x, y)
            }
            Step::Curve(a, b, c, d, x, y) => {
                let ((a, b), (c, d), (x, y)) = (self.apply(a, b), self.apply(c, d), self.apply(x, y));
                Step::Curve(a, b, c, d, x, y)
            }
            Step::Close => Step::Close,
        }
    }
}

/// Control points at this share of the radius make a curve that looks like a
/// quarter of a circle.
const ROUND: f32 = 0.552_285;

fn steps_of(name: &str, tag: &Tag) -> Vec<Step> {
    let n = |name| tag.number(name).unwrap_or(0.0);
    match name {
        "path" => path(tag.get("d").unwrap_or("")).unwrap_or_default(),
        "line" => vec![Step::Move(n("x1"), n("y1")), Step::Line(n("x2"), n("y2"))],
        "circle" => ellipse(n("cx"), n("cy"), n("r"), n("r")),
        "ellipse" => ellipse(n("cx"), n("cy"), n("rx"), n("ry")),
        "polygon" | "polyline" => {
            let points = tag.numbers("points");
            let mut steps: Vec<_> = points.chunks_exact(2).map(|p| Step::Line(p[0], p[1])).collect();
            if let Some(Step::Line(x, y)) = steps.first().copied() {
                steps[0] = Step::Move(x, y);
            }
            if name == "polygon" {
                steps.push(Step::Close);
            }
            steps
        }
        "rect" => rectangle(n("x"), n("y"), n("width"), n("height"), tag.number("rx").or(tag.number("ry")).unwrap_or(0.0)),
        _ => Vec::new(),
    }
}

fn rectangle(x: f32, y: f32, width: f32, height: f32, radius: f32) -> Vec<Step> {
    if width <= 0.0 || height <= 0.0 {
        return Vec::new();
    }
    let (right, bottom) = (x + width, y + height);
    let r = radius.clamp(0.0, width.min(height) / 2.0);
    if r == 0.0 {
        return vec![Step::Move(x, y), Step::Line(right, y), Step::Line(right, bottom), Step::Line(x, bottom), Step::Close];
    }
    let k = r * (1.0 - ROUND);
    vec![
        Step::Move(x + r, y),
        Step::Line(right - r, y),
        Step::Curve(right - k, y, right, y + k, right, y + r),
        Step::Line(right, bottom - r),
        Step::Curve(right, bottom - k, right - k, bottom, right - r, bottom),
        Step::Line(x + r, bottom),
        Step::Curve(x + k, bottom, x, bottom - k, x, bottom - r),
        Step::Line(x, y + r),
        Step::Curve(x, y + k, x + k, y, x + r, y),
        Step::Close,
    ]
}

fn ellipse(x: f32, y: f32, rx: f32, ry: f32) -> Vec<Step> {
    if rx <= 0.0 || ry <= 0.0 {
        return Vec::new();
    }
    let (kx, ky) = (rx * ROUND, ry * ROUND);
    vec![
        Step::Move(x + rx, y),
        Step::Curve(x + rx, y + ky, x + kx, y + ry, x, y + ry),
        Step::Curve(x - kx, y + ry, x - rx, y + ky, x - rx, y),
        Step::Curve(x - rx, y - ky, x - kx, y - ry, x, y - ry),
        Step::Curve(x + kx, y - ry, x + rx, y - ky, x + rx, y),
        Step::Close,
    ]
}

/// Reads the steps of a path. `None` if any of it makes no sense.
fn path(text: &str) -> Option<Vec<Step>> {
    let mut steps = Vec::new();
    let (mut at, mut start) = ((0.0, 0.0), (0.0, 0.0));
    let mut rest = text.trim_start();
    while let Some(letter) = rest.chars().next() {
        if !letter.is_ascii_alphabetic() {
            return None;
        }
        rest = &rest[1..];
        // `e` is part of a number, as in `1e-5`.
        let end = rest.find(|c: char| c.is_ascii_alphabetic() && c != 'e').unwrap_or(rest.len());
        let values = numbers(&rest[..end]);
        rest = rest[end..].trim_start();
        let is_relative = letter.is_ascii_lowercase();
        let count = match letter.to_ascii_uppercase() {
            'M' | 'L' | 'T' => 2,
            'H' | 'V' => 1,
            'C' => 6,
            'S' | 'Q' => 4,
            'A' => 7,
            'Z' => {
                steps.push(Step::Close);
                at = start;
                continue;
            }
            _ => return None,
        };
        if values.is_empty() || values.len() % count != 0 {
            return None;
        }
        for (i, v) in values.chunks_exact(count).enumerate() {
            let from = if is_relative { at } else { (0.0, 0.0) };
            let point = |i: usize| (from.0 + v[i], from.1 + v[i + 1]);
            let end = match count {
                1 if letter.eq_ignore_ascii_case(&'H') => (from.0 + v[0], at.1),
                1 => (at.0, from.1 + v[0]),
                _ => point(count - 2),
            };
            match letter.to_ascii_uppercase() {
                'M' if i == 0 => {
                    start = end;
                    steps.push(Step::Move(end.0, end.1));
                }
                'C' => {
                    let ((a, b), (c, d)) = (point(0), point(2));
                    steps.push(Step::Curve(a, b, c, d, end.0, end.1));
                }
                // Not quite the same curve as before, but between the same points.
                'S' | 'Q' => {
                    let (a, b) = point(0);
                    steps.push(Step::Curve(a, b, a, b, end.0, end.1));
                }
                'A' => arc(at, end, (v[0].abs(), v[1].abs()), v[2].to_radians(), v[3] != 0.0, v[4] != 0.0, &mut steps),
                _ => steps.push(Step::Line(end.0, end.1)),
            }
            at = end;
        }
    }
    matches!(steps.first(), Some(Step::Move(..))).then_some(steps)
}

/// Adds a part of an ellipse from one point to another, as the SVG standard
/// works it out.
fn arc(from: (f32, f32), to: (f32, f32), (mut rx, mut ry): (f32, f32), turn: f32, is_large: bool, is_right: bool, steps: &mut Vec<Step>) {
    if rx < 0.001 || ry < 0.001 || from == to {
        return steps.push(Step::Line(to.0, to.1));
    }
    let (sin, cos) = turn.sin_cos();
    let (dx, dy) = ((from.0 - to.0) / 2.0, (from.1 - to.1) / 2.0);
    let (x, y) = (cos * dx + sin * dy, cos * dy - sin * dx);
    // Too small to reach, so as large as needed.
    let reach = (x / rx).powi(2) + (y / ry).powi(2);
    if reach > 1.0 {
        rx *= reach.sqrt();
        ry *= reach.sqrt();
    }
    let below = (rx * y).powi(2) + (ry * x).powi(2);
    let k = (((rx * ry).powi(2) - below) / below).max(0.0).sqrt() * if is_large == is_right { -1.0 } else { 1.0 };
    let (cx, cy) = (k * rx * y / ry, -k * ry * x / rx);
    let first = ((y - cy) / ry).atan2((x - cx) / rx);
    let mut sweep = ((-y - cy) / ry).atan2((-x - cx) / rx) - first;
    let whole = std::f32::consts::TAU;
    if is_right && sweep < 0.0 {
        sweep += whole;
    } else if !is_right && sweep > 0.0 {
        sweep -= whole;
    }
    let middle = (cos * cx - sin * cy + (from.0 + to.0) / 2.0, sin * cx + cos * cy + (from.1 + to.1) / 2.0);
    let place = |x: f32, y: f32| (cos * rx * x - sin * ry * y + middle.0, sin * rx * x + cos * ry * y + middle.1);
    // In pieces of a quarter at most.
    let count = (sweep.abs() / (whole / 4.0) - 0.001).ceil().max(1.0);
    let piece = sweep / count;
    let k = 4.0 / 3.0 * (piece / 4.0).tan();
    for i in 0..count as usize {
        let (a, b) = (first + piece * i as f32, first + piece * (i + 1) as f32);
        let ((sa, ca), (sb, cb)) = (a.sin_cos(), b.sin_cos());
        let (one, two) = (place(ca - k * sa, sa + k * ca), place(cb + k * sb, sb - k * cb));
        let end = if i + 1 == count as usize { to } else { place(cb, sb) };
        steps.push(Step::Curve(one.0, one.1, two.0, two.1, end.0, end.1));
    }
}

/// The numbers in a text, such as `1.5,-2 3e2-4`. Empty if one is not a number
/// that can be drawn.
fn numbers(text: &str) -> Vec<f32> {
    let mut out = Vec::new();
    let mut start = None;
    let (mut last, mut has_dot) = (' ', false);
    let mut parts = Vec::new();
    for (i, c) in text.char_indices().chain([(text.len(), ' ')]) {
        let is_new = match c {
            '-' | '+' => !matches!(last, 'e' | 'E'),
            '.' => has_dot,
            c => c.is_whitespace() || c == ',',
        };
        if is_new && let Some(from) = start.take() {
            parts.push(&text[from..i]);
        }
        if !c.is_whitespace() && c != ',' {
            if start.is_none() {
                start = Some(i);
                has_dot = false;
            }
            has_dot |= c == '.';
        }
        last = c;
    }
    for part in parts {
        match part.trim_end_matches("px").parse::<f32>() {
            Ok(n) if n.is_finite() => out.push(n),
            _ => return Vec::new(),
        }
    }
    out
}

fn color(text: &str) -> Option<Color> {
    let text = text.trim().to_ascii_lowercase();
    if let Some(hex) = text.strip_prefix('#').filter(|h| h.is_ascii()) {
        let digits: Vec<u8> = hex.chars().map(|c| c.to_digit(16).map(|d| d as u8)).collect::<Option<_>>()?;
        return match digits[..] {
            [r, g, b] => Some([r * 17, g * 17, b * 17, 255]),
            [r, g, b, a] => Some([r * 17, g * 17, b * 17, a * 17]),
            [r, s, g, h, b, c] => Some([r * 16 + s, g * 16 + h, b * 16 + c, 255]),
            [r, s, g, h, b, c, a, d] => Some([r * 16 + s, g * 16 + h, b * 16 + c, a * 16 + d]),
            _ => None,
        };
    }
    if let Some(values) = text.strip_prefix("rgb") {
        let v = numbers(values.trim_start_matches('a').trim_start_matches('(').trim_end_matches(')'));
        let part = |i: usize| v.get(i).map(|n| n.clamp(0.0, 255.0) as u8);
        return Some([part(0)?, part(1)?, part(2)?, (v.get(3).unwrap_or(&1.0).clamp(0.0, 1.0) * 255.0).round() as u8]);
    }
    let (_, [r, g, b]) = NAMES.iter().find(|(name, _)| *name == text)?;
    Some([*r, *g, *b, 255])
}

/// The names of colors that people use in diagrams.
const NAMES: &[(&str, [u8; 3])] = &[
    ("black", [0, 0, 0]),
    // What the text around it has, which is not known here.
    ("currentcolor", [0, 0, 0]),
    ("white", [255, 255, 255]),
    ("red", [255, 0, 0]),
    ("green", [0, 128, 0]),
    ("blue", [0, 0, 255]),
    ("yellow", [255, 255, 0]),
    ("orange", [255, 165, 0]),
    ("purple", [128, 0, 128]),
    ("pink", [255, 192, 203]),
    ("brown", [165, 42, 42]),
    ("gray", [128, 128, 128]),
    ("grey", [128, 128, 128]),
    ("lightgray", [211, 211, 211]),
    ("lightgrey", [211, 211, 211]),
    ("darkgray", [169, 169, 169]),
    ("cyan", [0, 255, 255]),
    ("magenta", [255, 0, 255]),
    ("lime", [0, 255, 0]),
    ("teal", [0, 128, 128]),
    ("navy", [0, 0, 128]),
    ("maroon", [128, 0, 0]),
    ("olive", [128, 128, 0]),
    ("silver", [192, 192, 192]),
    ("gold", [255, 215, 0]),
    ("tomato", [255, 99, 71]),
    ("salmon", [250, 128, 114]),
    ("coral", [255, 127, 80]),
    ("lightblue", [173, 216, 230]),
    ("lightgreen", [144, 238, 144]),
    ("lightyellow", [255, 255, 224]),
    ("skyblue", [135, 206, 235]),
    ("steelblue", [70, 130, 180]),
    ("darkblue", [0, 0, 139]),
    ("darkgreen", [0, 100, 0]),
    ("darkred", [139, 0, 0]),
    ("indigo", [75, 0, 130]),
    ("violet", [238, 130, 238]),
    ("beige", [245, 245, 220]),
];

/// Replaces `&lt;` and the like by what they stand for.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out += &rest[..start];
        rest = &rest[start..];
        let end = rest.find(';').filter(|e| *e <= 9);
        let found = end.and_then(|end| {
            let letter = match &rest[1..end] {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
                name => {
                    let number = name.strip_prefix('#')?;
                    let code = number.strip_prefix(['x', 'X']).map_or_else(|| number.parse().ok(), |h| u32::from_str_radix(h, 16).ok());
                    char::from_u32(code?)?
                }
            };
            Some((letter, end + 1))
        });
        let (letter, length) = found.unwrap_or(('&', 1));
        out.push(letter);
        rest = &rest[length..];
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Color = [255, 0, 0, 255];

    fn draw(inside: &str) -> Vec<Shape> {
        read(&format!("<svg xmlns='x' width=\"100%\" viewBox=\"0 0 200 100\" font-size=\"14\">{inside}</svg>")).map_or(Vec::new(), |d| d.shapes)
    }

    fn outline(inside: &str) -> (Vec<Step>, Look) {
        match draw(inside).remove(0) {
            Shape::Outline(steps, look) => (steps, look),
            other => panic!("{other:?}"),
        }
    }

    fn labels(inside: &str) -> Vec<Label> {
        draw(inside).into_iter().filter_map(|s| if let Shape::Label(l) = s { Some(l) } else { None }).collect()
    }

    #[test]
    fn the_size_comes_from_the_view() {
        let d = read("<svg width=\"100%\" viewBox=\"-10 -20 200 100\"><line x1=\"0\" y1=\"0\" x2=\"5\" y2=\"5\" stroke=\"red\"/></svg>").unwrap();
        assert_eq!((d.width, d.height), (200.0, 100.0));
        assert!(matches!(&d.shapes[0], Shape::Outline(s, _) if s[..] == [Step::Move(10.0, 20.0), Step::Line(15.0, 25.0)]));
        for nothing in ["", "text", "<svg viewBox=\"0 0 9 9\"></svg>", "<svg viewBox=\"0 0 0 0\"><rect width=\"5\" height=\"5\"/></svg>", "<svg"] {
            assert_eq!(read(nothing), None, "{nothing}");
        }
    }

    #[test]
    fn shapes_become_outlines() {
        let (steps, look) = outline("<rect x=\"10\" y=\"20\" width=\"30\" height=\"40\" fill=\"#f00\" stroke=\"#0000ff80\" stroke-width=\"2\" stroke-dasharray=\"6 4\"/>");
        assert_eq!(steps, [Step::Move(10.0, 20.0), Step::Line(40.0, 20.0), Step::Line(40.0, 60.0), Step::Line(10.0, 60.0), Step::Close]);
        assert_eq!(look, Look { fill: Some(RED), stroke: Some([0, 0, 255, 128]), width: 2.0, dash: vec![6.0, 4.0], is_round: false });
        // Rounded corners, circles and arcs are curves.
        let curves = |s: &str| outline(s).0.iter().filter(|s| matches!(s, Step::Curve(..))).count();
        assert_eq!(curves("<rect width=\"30\" height=\"40\" rx=\"5\"/>"), 4);
        assert_eq!(curves("<circle cx=\"9\" cy=\"9\" r=\"5\"/>"), 4);
        assert_eq!(curves("<ellipse cx=\"9\" cy=\"9\" rx=\"5\" ry=\"3\"/>"), 4);
        let (steps, _) = outline("<path d=\"M10,10 H30 V20 L5 5C1 2 3 4 5 6 z\"/>");
        assert_eq!(steps, [Step::Move(10.0, 10.0), Step::Line(30.0, 10.0), Step::Line(30.0, 20.0), Step::Line(5.0, 5.0), Step::Curve(1.0, 2.0, 3.0, 4.0, 5.0, 6.0), Step::Close]);
        // Half a circle above a line: up to the top and down again.
        let (steps, _) = outline("<path d=\"M0 50A50 50 0 0 1 100 50\"/>");
        let Step::Curve(.., x, y) = steps[1] else { panic!() };
        assert!((x - 50.0).abs() < 0.01 && y.abs() < 0.01 && steps.len() == 3, "{steps:?}");
        assert!(matches!(steps[2], Step::Curve(.., x, y) if (x - 100.0).abs() < 0.01 && (y - 50.0).abs() < 0.01));
    }

    #[test]
    fn colors_are_read_in_every_usual_way() {
        let fill = |c: &str| outline(&format!("<rect width=\"5\" height=\"5\" stroke=\"red\" fill=\"{c}\"/>")).1.fill;
        assert_eq!([fill("red"), fill("RED"), fill("#f00"), fill("#ff0000"), fill("rgb(255, 0, 0)"), fill("rgba(255,0,0,1)")], [Some(RED); 6]);
        assert_eq!((fill("none"), fill("transparent"), fill("rgba(0,0,0,0.5)")), (None, None, Some([0, 0, 0, 128])));
        assert_eq!(outline("<rect width=\"5\" height=\"5\"/>").1.fill, Some([0, 0, 0, 255]));
        assert_eq!(outline("<rect width=\"5\" height=\"5\" fill=\"#f00\" fill-opacity=\"0.5\" opacity=\"0.5\"/>").1.fill, Some([255, 0, 0, 64]));
        // The middle of the colors that a fade goes through.
        let faded = "<defs><linearGradient id=\"g\"><stop offset=\"0\" stop-color=\"#000000\"/><stop offset=\"1\" stop-color=\"#ffffff\"/></linearGradient></defs><rect width=\"5\" height=\"5\" fill=\"url(#g)\"/>";
        assert_eq!(outline(faded).1.fill, Some([127, 127, 127, 255]));
    }

    #[test]
    fn groups_pass_on_their_look_and_place() {
        let (steps, look) = outline("<g fill=\"#f00\" stroke-width=\"3\" transform=\"translate(10 20) scale(2)\"><path d=\"M1 1L2 2\"/></g>");
        assert_eq!((steps, look.fill), (vec![Step::Move(12.0, 22.0), Step::Line(14.0, 24.0)], Some(RED)));
        assert_eq!(draw("<g transform=\"translate(5 5)\"><circle r=\"1\"/></g><path d=\"M0 0L1 1\"/>").len(), 2);
        assert!(matches!(&draw("<g transform=\"translate(5 5)\"></g><path d=\"M0 0L1 1\"/>")[0], Shape::Outline(s, _) if s[0] == Step::Move(0.0, 0.0)));
    }

    #[test]
    fn lines_get_their_arrows() {
        let marker = "<defs><marker id=\"a\" viewBox=\"0 0 10 10\" refX=\"10\" refY=\"5\" markerWidth=\"10\" markerHeight=\"10\" orient=\"auto-start-reverse\"><path d=\"M0 0L10 5L0 10z\" fill=\"#f00\"/></marker></defs>";
        let near = |s: &Step, (x, y): (f32, f32)| matches!(s, Step::Move(a, b) | Step::Line(a, b) if (a - x).abs() < 0.01 && (b - y).abs() < 0.01);
        // To the right: the tip is where the line ends. As large for a thick line.
        let shapes = draw(&format!("{marker}<line x1=\"0\" y1=\"50\" x2=\"100\" y2=\"50\" stroke=\"red\" stroke-width=\"2\" marker-end=\"url(#a)\"/>"));
        let Shape::Outline(arrow, look) = &shapes[1] else { panic!() };
        assert!(near(&arrow[0], (90.0, 45.0)) && near(&arrow[1], (100.0, 50.0)) && near(&arrow[2], (90.0, 55.0)), "{arrow:?}");
        assert_eq!((shapes.len(), look.fill), (2, Some(RED)));
        // Along the end of a curve, and out of the start.
        let shapes = draw(&format!("{marker}<path d=\"M50 10C50 20 50 30 50 90\" stroke=\"red\" marker-end=\"url(#a)\" marker-start=\"url(#a)\"/>"));
        let tips: Vec<_> = shapes[1..].iter().map(|s| if let Shape::Outline(a, _) = s { a[1] } else { panic!() }).collect();
        assert!(tips.iter().any(|t| near(t, (50.0, 90.0))) && tips.iter().any(|t| near(t, (50.0, 10.0))), "{tips:?}");
        let Shape::Outline(first, _) = &shapes[1] else { panic!() };
        // The back of the arrow at the start is inside the line.
        assert!(matches!(first[0], Step::Move(_, y) if (y - 20.0).abs() < 0.01), "{first:?}");
    }

    #[test]
    fn labels_have_a_line_each() {
        let text = labels("<text x=\"50\" y=\"60\" text-anchor=\"middle\" fill=\"#f00\" font-weight=\"bold\">a &amp;amp; b &lt;c&gt; &amp;quot;d&amp;quot;</text>");
        let part = Part { text: "a & b <c> \"d\"".into(), color: RED, is_bold: true, is_italic: false };
        assert_eq!(text, [Label { x: 50.0, y: 60.0, anchor: Anchor::Middle, size: 14.0, angle: 0.0, parts: vec![part] }]);
        let text = labels("<text x=\"50\" y=\"60\" font-size=\"10\"><tspan x=\"50\" dy=\"-9\">one</tspan><tspan x=\"50\" dy=\"18\">two </tspan><tspan font-weight=\"bold\">three</tspan><tspan font-style=\"italic\"> four</tspan></text>");
        let lines: Vec<_> = text.iter().map(|l| (l.y, l.parts.iter().map(|p| p.text.as_str()).collect::<String>())).collect();
        assert_eq!(lines, [(51.0, "one".to_owned()), (69.0, "two three four".to_owned())]);
        assert_eq!(text[1].parts.iter().map(|p| (p.is_bold, p.is_italic)).collect::<Vec<_>>(), [(false, false), (true, false), (false, true)]);
        assert_eq!(labels("<text x=\"5\" y=\"6\" transform=\"rotate(-90 5 6)\">up</text>")[0].angle, -90.0);
        assert_eq!(labels("<text x=\"5\" y=\"6\">  </text><title>hint</title>"), []);
    }

    /// As the library for formulas writes them: 1000 units to the size of the
    /// letters, which stand at height 0 and count upwards.
    const FORMULA: &str = "<svg viewBox=\"-10 -800 2000 1100\"><title id=\"t\">E equals</title><metadata><a:source>E = <b>x</b></a:source></metadata><style>svg:root{color:#111}</style>\
        <defs><path id=\"m-ab12-g77\" d=\"M0 0 L500 0 L500 700 Z\"/><path id=\"other\" d=\"M0 0 L10 0 L10 10 Z\"/></defs>\
        <g fill=\"currentColor\" stroke=\"none\" transform=\"scale(1,-1)\"><use href=\"#m-ab12-g77\" x=\"100\" y=\"200\"/><use href=\"#m-ab12-g77\" fill=\"red\" transform=\"translate(900 -100) scale(0.5)\"/>\
        <use href=\"#other\" x=\"1\" y=\"2\"/><rect x=\"0\" y=\"250\" width=\"400\" height=\"40\"/></g><text x=\"0\" y=\"0\" fill=\"transparent\" aria-hidden=\"true\">E = x</text></svg>";

    #[test]
    fn letters_of_a_formula_are_shared() {
        let d = read(FORMULA).unwrap();
        assert_eq!((d.width, d.height, d.depth), (2000.0, 1100.0, 300.0));
        // Defined once, and only drawn where they are used.
        assert_eq!(d.glyphs, [(77, vec![Step::Move(0.0, 0.0), Step::Line(500.0, 0.0), Step::Line(500.0, 700.0), Step::Close])]);
        let black = [0, 0, 0, 255];
        assert_eq!(d.shapes[..2], [
            Shape::Glyph { id: 77, x: 110.0, y: 600.0, scale: 1.0, color: black },
            Shape::Glyph { id: 77, x: 910.0, y: 900.0, scale: 0.5, color: RED },
        ]);
        // One without a number, and a line, are like all other shapes.
        assert!(matches!(&d.shapes[2], Shape::Outline(s, look) if s[0] == Step::Move(11.0, 798.0) && look.fill == Some(black) && look.stroke.is_none()));
        assert!(matches!(&d.shapes[3], Shape::Outline(s, _) if s[0] == Step::Move(10.0, 550.0) && s[2] == Step::Line(410.0, 510.0)));
        assert_eq!(d.shapes.len(), 4);
    }

    #[test]
    fn a_drawing_can_be_made_smaller() {
        let mut d = read(FORMULA).unwrap();
        d.scale(0.01);
        assert_eq!((d.width, d.height, d.depth), (20.0, 11.0, 3.0));
        // The letters themselves stay as they are.
        assert!(matches!(d.shapes[1], Shape::Glyph { id: 77, x, y, scale, .. } if (x - 9.1).abs() < 0.001 && (y - 9.0).abs() < 0.001 && (scale - 0.005).abs() < 0.0001));
        assert_eq!(d.glyphs[0].1[1], Step::Line(500.0, 0.0));
        let mut d = read("<svg viewBox=\"0 0 100 100\"><rect width=\"10\" height=\"10\" stroke=\"red\" stroke-width=\"4\" stroke-dasharray=\"2 6\"/><text x=\"50\" y=\"60\" font-size=\"20\">a</text></svg>").unwrap();
        d.scale(0.5);
        assert!(matches!(&d.shapes[0], Shape::Outline(s, l) if s[1] == Step::Line(5.0, 0.0) && l.width == 2.0 && l.dash == [1.0, 3.0]));
        assert!(matches!(&d.shapes[1], Shape::Label(l) if (l.x, l.y, l.size) == (25.0, 30.0, 10.0)));
    }

    #[test]
    fn empty_space_around_is_cut_off() {
        let mut d = read("<svg viewBox=\"0 0 500 500\"><rect x=\"100\" y=\"200\" width=\"50\" height=\"60\" stroke=\"red\" stroke-width=\"2\"/><text x=\"125\" y=\"230\" text-anchor=\"middle\" font-size=\"10\">ab</text></svg>").unwrap();
        d.trim(8.0);
        assert_eq!((d.width, d.height), (68.0, 78.0));
        assert!(matches!(&d.shapes[0], Shape::Outline(s, _) if s[0] == Step::Move(9.0, 9.0)));
        assert!(matches!(&d.shapes[1], Shape::Label(l) if (l.x, l.y) == (34.0, 39.0)));
        // Text that is wider than everything else counts as well.
        let mut d = read("<svg viewBox=\"0 0 500 500\"><text x=\"100\" y=\"100\" font-size=\"10\">abcdefghij</text></svg>").unwrap();
        d.trim(0.0);
        assert_eq!((d.width.round(), d.height.round()), (62.0, 13.0));
    }

    #[test]
    fn odd_input_does_no_harm() {
        for odd in ["<path d=\"M\"/>", "<path d=\"L5 5\"/>", "<path d=\"M1 2 3 nonsense\"/>", "<rect width=\"-5\" height=\"NaN\"/>", "<text>", "</g></g>", "<g>", "<rect", "<a b=c>", "<path d=\"M0 0A0 0 0 0 1 5 5\"/>", "<line marker-end=\"url(#none)\"/>", "<!-- <rect/> -->", "\u{0}<\u{1F600}>"] {
            let _ = draw(odd);
        }
        for shape in draw("<path d=\"M1e999 5L5 5\" stroke=\"red\"/><circle r=\"inf\"/>") {
            assert!(!format!("{shape:?}").contains("inf"), "{shape:?}");
        }
    }
}
