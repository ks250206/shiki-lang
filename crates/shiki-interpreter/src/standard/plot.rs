//! A publication figure is a closed sequence of paths and typeset labels.
//! Page coordinates are points. A browser and the CLI can share geometry
//! without accepting markup from a notebook cell or running any scripts.
use super::{Data, result, string, text};
use crate::value::Value as V;
use serde::{Deserialize, Serialize};
use shiki_syntax::{Fallible, Span};
use std::fmt::Write;

const PT: f64 = 72.0 / 25.4;
const INK: &str = "#202020";
/// Figure JSON and plot input size in bytes (32 MiB; SVG output may be 4x).
const LIMIT: usize = 32 * 1024 * 1024;
/// Points in one series (ADR 0388).
pub(crate) const POINTS: usize = 262_144;
/// Points in one panel, its inset included. std.plot counts the samples
/// before it cuts them. This bounds what is left, whatever the caller sent.
const PANEL_POINTS: usize = 2_097_152;
/// Series in one panel.
const SERIES: usize = 128;

#[derive(Deserialize)]
struct Article {
    title: String,
    style: Style,
    panels: Vec<Tile>,
}
#[derive(Deserialize)]
struct Style {
    width_mm: f64,
    height_mm: f64,
    font: String,
    pt: f64,
    columns: usize,
    palette: Vec<String>,
    legend: String,
    inward: bool,
    minor: usize,
}
#[derive(Deserialize)]
struct Tile {
    axes: Axes,
    label: String,
    inset: Option<Axes>,
}
#[derive(Deserialize)]
struct Axes {
    x: Axis,
    y: Axis,
    right: Option<Axis>,
    log_x: bool,
    log_y: bool,
    traces: Vec<Trace>,
    field: Option<Field>,
}
#[derive(Deserialize)]
struct Axis {
    label: String,
    low: f64,
    high: f64,
    intervals: usize,
}
#[derive(Deserialize)]
struct Trace {
    data: Series,
    bounds: String,
    lower: Vec<f64>,
    upper: Vec<f64>,
    right: bool,
    width: f64,
    marker: String,
    dash: String,
}
#[derive(Deserialize)]
struct Series {
    name: String,
    kind: String,
    x: Vec<f64>,
    y: Vec<f64>,
    x_unit: String,
    y_unit: String,
    edges: Vec<f64>,
    /// Gaps or clipping apply (ADR 0388). std.plot has already cut x and y to
    /// the visible points, possibly none, and paths holds the polylines.
    #[serde(default)]
    open: bool,
    #[serde(default)]
    paths: Vec<[Vec<f64>; 2]>,
    /// Bars may start at a limit when the axis excludes zero. Gaps alone do
    /// not set this.
    #[serde(default)]
    clip: bool,
}
#[derive(Deserialize)]
struct Field {
    rows: usize,
    columns: usize,
    z: Vec<f64>,
    heat: bool,
    levels: Vec<f64>,
    colors: Vec<String>,
    colorbar: bool,
}

#[derive(Serialize, Deserialize)]
struct Scene {
    shiki_plot: u8,
    title: String,
    width_mm: f64,
    height_mm: f64,
    font: String,
    shapes: Vec<Shape>,
}

#[derive(Serialize, Deserialize)]
enum Shape {
    // role, path data, color, width (0 = fill), dash, opacity
    Path(String, String, String, f64, String, f64),
    // x, y, runs with baseline shifts, size, alignment, rotation, bold
    Text(f64, f64, Vec<(String, i8)>, f64, String, i16, bool),
}

fn color(c: &str) -> bool {
    c.len() == 7 && c.starts_with('#') && c[1..].bytes().all(|b| b.is_ascii_hexdigit())
}
fn palette(colors: &[String]) -> bool {
    (1..=32).contains(&colors.len()) && colors.iter().all(|c| color(c))
}
fn page(w: f64, h: f64, font: &str) -> bool {
    (25.0..=500.0).contains(&w)
        && (25.0..=500.0).contains(&h)
        && !font.trim().is_empty()
        && font.len() <= 80
        && font
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | ' '))
}
fn label(s: &str) -> bool {
    s.chars().count() <= 256 && !s.chars().any(char::is_control)
}
fn valid_dash(dash: &str) -> bool {
    matches!(dash, "solid" | "dash" | "dot" | "dash-dot")
}

fn runs(s: &str) -> Vec<(String, i8)> {
    let mut out = vec![];
    let mut start = 0;
    for (index, c) in s.char_indices() {
        if index < start || !matches!(c, '_' | '^') {
            continue;
        }
        if let Some((part, rest)) = s[index + 1..]
            .strip_prefix('{')
            .and_then(|s| s.split_once('}'))
            && !part.is_empty()
            && !part.contains('{')
        {
            if index > start {
                out.push((s[start..index].into(), 0));
            }
            out.push((part.into(), if c == '^' { 1 } else { -1 }));
            start = s.len() - rest.len();
        }
    }
    if start < s.len() {
        out.push((s[start..].into(), 0));
    }
    out
}

fn escape(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.bytes().any(|b| matches!(b, b'&' | b'<' | b'>')) {
        return std::borrow::Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    std::borrow::Cow::Owned(out)
}

/// Validate the scene again at the export boundary. Return SVG and its
/// physical dimensions in millimetres, including the full page margins.
pub fn render_plot_json(input: &str) -> Data<(String, f64, f64)> {
    if input.len() > LIMIT {
        return Err("figure exceeds 32 MiB".into());
    }
    let fig: Scene =
        serde_json::from_str(input).map_err(|_| "expected a plot.publication figure")?;
    let (w, h) = (fig.width_mm, fig.height_mm);
    if fig.shiki_plot != 2
        || !page(w, h, &fig.font)
        || !label(&fig.title)
        || !(1..=65536).contains(&fig.shapes.len())
    {
        return Err("invalid plot page".into());
    }
    let mut svg = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='{w}mm' height='{h}mm' viewBox='0 0 {:.6} {:.6}' font-family='{}' fill='{INK}'>\n<title>{}</title>\n",
        w * PT,
        h * PT,
        fig.font,
        escape(&fig.title)
    );
    for shape in fig.shapes {
        match shape {
            Shape::Path(role, d, c, width, dash, alpha) => {
                if role.len() > 32
                    || !role.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
                    || !d
                        .bytes()
                        .all(|b| b.is_ascii_digit() || b"MLHVAZ .,-".contains(&b))
                    || !color(&c)
                    || !(0.0..=8.0).contains(&width)
                    || !(0.0..=1.0).contains(&alpha)
                {
                    return Err("invalid plot path".into());
                }
                let pattern = match dash.as_str() {
                    "solid" => "none",
                    "dash" => "4 2",
                    "dot" => "1 2",
                    "dash-dot" => "4 2 1 2",
                    _ => return Err("invalid plot stroke".into()),
                };
                write!(svg, "<path class='{role}' d='{d}' opacity='{alpha}' ").unwrap();
                if width == 0.0 {
                    writeln!(svg, "fill='{c}'/>").unwrap();
                } else {
                    writeln!(svg,"stroke='{c}' stroke-width='{width}' stroke-dasharray='{pattern}' fill='none'/>").unwrap();
                }
            }
            Shape::Text(x, y, parts, size, anchor, angle, bold) => {
                if !matches!(anchor.as_str(), "start" | "middle" | "end")
                    || !matches!(angle, 0 | -90 | 90)
                    || x.abs() > 4096.
                    || y.abs() > 4096.
                    || !(1.0..=48.0).contains(&size)
                    || parts.len() > 256
                {
                    return Err("invalid plot text".into());
                }
                let weight = if bold { "bold" } else { "normal" };
                write!(svg,"<text transform='translate({x} {y}) rotate({angle})' text-anchor='{anchor}' font-size='{size}' font-weight='{weight}'>").unwrap();
                for (part, shift) in parts {
                    if !label(&part) || !(-1..=1).contains(&shift) {
                        return Err("invalid plot label".into());
                    }
                    if shift == 0 {
                        svg.push_str(&escape(&part));
                    } else {
                        let baseline = if shift == 1 { "super" } else { "sub" };
                        write!(
                            svg,
                            "<tspan baseline-shift='{baseline}' font-size='70%'>{}</tspan>",
                            escape(&part)
                        )
                        .unwrap();
                    }
                }
                svg.push_str("</text>\n");
            }
        }
        if svg.len() > 4 * LIMIT {
            return Err("SVG too large".into());
        }
    }
    svg.push_str("</svg>");
    Ok((svg, w, h))
}

#[derive(Clone, Copy)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}
fn write_rect(out: &mut String, x: f64, y: f64, w: f64, h: f64) {
    let _ = write!(out, "M{x:.3} {y:.3}H{:.3}V{:.3}H{x:.3}Z", x + w, y + h);
}
fn rect(x: f64, y: f64, w: f64, h: f64) -> String {
    let mut s = String::with_capacity(48);
    write_rect(&mut s, x, y, w, h);
    s
}
fn round(n: f64) -> f64 {
    (n * 1000.).round() / 1000.
}
fn digit(n: f64) -> String {
    if n == 0. {
        return "0".into();
    }
    if !(0.001..1e4).contains(&n.abs()) {
        return format!("{n:.2e}");
    }
    format!("{n:.5}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .into()
}
impl Scene {
    fn stroke(&mut self, role: &str, path: String, c: &str, width: f64, dash: &str) {
        if !path.is_empty() {
            self.shapes.push(Shape::Path(
                role.into(),
                path,
                c.into(),
                width,
                dash.into(),
                1.,
            ));
        }
    }
    fn fill(&mut self, role: &str, path: String, c: &str, alpha: f64) {
        if !path.is_empty() {
            self.shapes.push(Shape::Path(
                role.into(),
                path,
                c.into(),
                0.,
                "solid".into(),
                alpha,
            ));
        }
    }
    fn text(&mut self, x: f64, y: f64, s: &str, size: f64, anchor: &str, angle: i16) {
        if !s.is_empty() {
            self.shapes.push(Shape::Text(
                round(x),
                round(y),
                runs(s),
                round(size),
                anchor.into(),
                angle,
                false,
            ));
        }
    }
    fn heading(&mut self, x: f64, y: f64, s: &str, size: f64, anchor: &str) {
        self.shapes.push(Shape::Text(
            round(x),
            round(y),
            runs(s),
            size,
            anchor.into(),
            0,
            true,
        ));
    }
}

impl Axis {
    /// Why the axis is invalid, if it is (`which` names it in the message).
    fn check(&self, which: &str, log: bool) -> Data<()> {
        if !label(&self.label) || self.label.chars().count() > 80 {
            return Err(format!(
                "{which} axis label must be at most 80 characters without control characters"
            ));
        }
        if self.low == self.high || !(self.high - self.low).is_finite() {
            return Err(format!(
                "{which} axis limits must be finite and distinct (low {}, high {})",
                self.low, self.high
            ));
        }
        if !(1..=12).contains(&self.intervals) {
            return Err(format!(
                "{which} axis must have 1 to 12 tick intervals (found {})",
                self.intervals
            ));
        }
        if log && !(self.low > 0.0 && self.high > 0.0 && self.low.ln() != self.high.ln()) {
            return Err(format!(
                "{which} axis is logarithmic, so its limits must be positive (low {}, high {})",
                self.low, self.high
            ));
        }
        Ok(())
    }
    // `low` maps to 0 and `high` to 1, so `low > high` reverses the axis.
    fn pos(&self, value: f64, log: bool) -> Data<f64> {
        if !(self.low.min(self.high)..=self.low.max(self.high)).contains(&value) {
            return Err(format!(
                "{value} is outside the axis range {}..{}",
                self.low, self.high
            ));
        }
        Ok(if log {
            (value.ln() - self.low.ln()) / (self.high.ln() - self.low.ln())
        } else {
            (value - self.low) / (self.high - self.low)
        })
    }
    fn tick(&self, t: f64, log: bool) -> String {
        digit(if t == 0. {
            self.low
        } else if t == 1. {
            self.high
        } else if log {
            (self.low.ln() + t * (self.high.ln() - self.low.ln())).exp()
        } else {
            self.low + t * (self.high - self.low)
        })
    }
}

struct Chart<'a> {
    axes: &'a Axes,
    style: &'a Style,
    area: Rect,
    size: f64,
}
impl Chart<'_> {
    fn ticks(&self, fig: &mut Scene, axis: &Axis, side: &str, log: bool, unit: &str) {
        let Rect { x, y, w, h } = self.area;
        let pt = self.size;
        let step = self.style.minor + 1;
        let n = axis.intervals * step;
        let sign = if self.style.inward { 1. } else { -1. };
        let mut major = String::new();
        let mut minor = String::new();
        let horizontal = side == "bottom";
        let left = side == "left";
        let edge = if left { x } else { x + w };
        let dir = if left { 1. } else { -1. };
        for i in 0..=n {
            let t = i as f64 / n as f64;
            let main = i % step == 0;
            let len = sign * pt * if main { 0.45 } else { 0.24 };
            let path = if main { &mut major } else { &mut minor };
            if horizontal {
                let xi = x + w * t;
                write!(path, "M{xi:.3} {:.3}V{:.3}", y + h, y + h - len).unwrap();
                if main {
                    fig.text(xi, y + h + 1.5 * pt, &axis.tick(t, log), pt, "middle", 0);
                }
            } else {
                let yi = y + h * (1. - t);
                write!(path, "M{edge:.3} {yi:.3}H{:.3}", edge + dir * len).unwrap();
                if main {
                    fig.text(
                        edge - dir * pt * 0.8,
                        yi + 0.33 * pt,
                        &axis.tick(t, log),
                        pt,
                        if left { "end" } else { "start" },
                        0,
                    );
                }
            }
        }
        let title = if unit.is_empty() {
            axis.label.clone()
        } else {
            format!("{} ({unit})", axis.label)
        };
        if horizontal {
            fig.text(x + w / 2., y + h + 3.2 * pt, &title, pt, "middle", 0);
        } else {
            fig.text(
                edge - dir * pt * 4.5,
                y + h / 2.,
                &title,
                pt,
                "middle",
                if left { -90 } else { 90 },
            );
        }
        fig.stroke("major", major, INK, 0.5, "solid");
        fig.stroke("minor", minor, INK, 0.35, "solid");
    }

    fn draw(&self, fig: &mut Scene, inset: bool) -> Data<()> {
        let a = self.axes;
        let Rect { x, y, w, h } = self.area;
        let pt = self.size;
        if w < 4. * pt || h < 4. * pt {
            return Err("plot area too small for layout".into());
        }
        a.x.check("x", a.log_x)?;
        a.y.check("y", a.log_y)?;
        if let Some(r) = &a.right {
            r.check("right", false)?;
        }
        if a.traces.len() > SERIES {
            return Err(format!(
                "a panel holds at most {SERIES} series (found {})",
                a.traces.len()
            ));
        }
        if a.traces.is_empty() && a.field.is_none() {
            return Err("a panel needs at least one series or a field".into());
        }
        if let Some(field) = &a.field {
            field.draw(fig, self.area, pt, a.right.is_some())?;
        }
        let x_unit = a.traces.first().map_or("", |t| &t.data.x_unit);
        let unit = |right| {
            a.traces
                .iter()
                .find(|t| t.right == right)
                .map_or("", |t| &t.data.y_unit)
        };
        let mut bins: Option<&[f64]> = None;
        for (i, t) in a.traces.iter().enumerate() {
            let s = &t.data;
            if s.x_unit != x_unit {
                return Err(format!(
                    "series '{}': x unit '{}' differs from '{x_unit}' of the first series",
                    s.name, s.x_unit
                ));
            }
            if s.y_unit != unit(t.right) {
                return Err(format!(
                    "series '{}': y unit '{}' differs from '{}' on the same axis",
                    s.name,
                    s.y_unit,
                    unit(t.right)
                ));
            }
            if s.kind == "histogram" {
                if bins.is_some_and(|e| e != s.edges) {
                    return Err("grouped histograms require identical bin boundaries".into());
                }
                bins = Some(&s.edges);
            }
            self.trace(fig, t, i)?;
        }
        fig.stroke("frame", rect(x, y, w, h), INK, 0.55, "solid");
        self.ticks(fig, &a.x, "bottom", a.log_x, x_unit);
        self.ticks(fig, &a.y, "left", a.log_y, unit(false));
        if let Some(r) = &a.right {
            self.ticks(fig, r, "right", false, unit(true));
        }
        if self.style.legend != "none" && !inset {
            let right = self.style.legend.ends_with("right");
            let base = if self.style.legend.starts_with("top") {
                y + pt * 1.4
            } else {
                y + h - (a.traces.len() as f64 - 0.4) * 1.3 * pt
            };
            let dir = if right { -1. } else { 1. };
            let x0 = if right {
                x + w - pt * 0.6
            } else {
                x + pt * 0.6
            };
            for (i, t) in a.traces.iter().enumerate() {
                let c = &self.style.palette[i % self.style.palette.len()];
                let cy = base + pt * 1.3 * i as f64;
                if t.data.kind != "scatter" {
                    fig.stroke(
                        "legend",
                        format!("M{x0:.3} {cy:.3}H{:.3}", x0 + dir * pt * 1.9),
                        c,
                        t.width,
                        &t.dash,
                    );
                }
                fig.fill(
                    "legend",
                    marker(&t.marker, x0 + dir * pt, cy, pt * 0.23),
                    c,
                    1.,
                );
                fig.text(
                    x0 + dir * pt * 2.5,
                    cy + 0.32 * pt,
                    &t.data.name,
                    pt,
                    if right { "end" } else { "start" },
                    0,
                );
            }
        }
        Ok(())
    }

    fn trace(&self, fig: &mut Scene, t: &Trace, index: usize) -> Data<()> {
        let a = self.axes;
        let s = &t.data;
        let n = s.x.len();
        let Rect { x, y, w, h } = self.area;
        let c = &self.style.palette[index % self.style.palette.len()];
        let hist = s.kind == "histogram";
        let bars = hist || s.kind == "bar";
        let bounded = t.bounds != "none";
        let band = t.bounds == "band";
        let name = &s.name;
        if !label(name) || name.chars().count() > 64 {
            return Err(format!(
                "series name '{name}' must be at most 64 characters without control characters"
            ));
        }
        if [&s.x_unit, &s.y_unit]
            .iter()
            .any(|u| !label(u) || u.chars().count() > 80)
        {
            return Err(format!(
                "series '{name}': units must be at most 80 characters without control characters"
            ));
        }
        if n > POINTS || (n == 0 && !s.open) {
            return Err(format!(
                "series '{name}' has {n} points; a series holds 1 to {POINTS} points"
            ));
        }
        if s.y.len() != n {
            return Err(format!(
                "series '{name}' has {n} x values but {} y values",
                s.y.len()
            ));
        }
        if let Some(i) = (0..n).find(|&i| !s.x[i].is_finite() || !s.y[i].is_finite()) {
            return Err(format!(
                "series '{name}': point {i} ({}, {}) is not finite",
                s.x[i], s.y[i]
            ));
        }
        if !matches!(s.kind.as_str(), "line" | "scatter" | "bar" | "histogram") {
            return Err(format!(
                "series '{name}': unknown kind '{}'; use line, scatter, bar or histogram",
                s.kind
            ));
        }
        if !(0.1..=8.).contains(&t.width) {
            return Err(format!(
                "series '{name}': line width {} pt is outside 0.1..8",
                t.width
            ));
        }
        if !valid_dash(&t.dash) {
            return Err(format!(
                "series '{name}': unknown line style '{}'; use solid, dash, dot or dash-dot",
                t.dash
            ));
        }
        if !matches!(
            t.marker.as_str(),
            "none" | "circle" | "triangle" | "square" | "diamond" | "plus"
        ) {
            return Err(format!(
                "series '{name}': unknown marker '{}'; use none, circle, triangle, square, diamond or plus",
                t.marker
            ));
        }
        if s.kind == "scatter" && t.marker == "none" {
            return Err(format!(
                "series '{name}': a scatter series needs a marker other than none"
            ));
        }
        if !matches!(t.bounds.as_str(), "none" | "error" | "band") {
            return Err(format!(
                "series '{name}': unknown bounds '{}'; use none, error or band",
                t.bounds
            ));
        }
        if bounded && (t.lower.len() != n || t.upper.len() != n) {
            return Err(format!(
                "series '{name}' has {n} points but {} lower and {} upper limits",
                t.lower.len(),
                t.upper.len()
            ));
        }
        if band && (bars || n < 2 || s.x.windows(2).any(|x| x[0] >= x[1])) {
            return Err(format!(
                "series '{name}': a band needs a line or scatter series of at least 2 points with increasing x"
            ));
        }
        if hist
            && n > 0
            && (s.edges.len() != n + 1 || s.edges.windows(2).any(|pair| pair[0] >= pair[1]))
        {
            return Err(format!(
                "series '{name}': a histogram needs {} increasing bin edges",
                n + 1
            ));
        }
        let axis = if t.right {
            a.right.as_ref().ok_or_else(|| {
                format!("series '{name}' uses the right axis, but the panel has none")
            })?
        } else {
            &a.y
        };
        let px = |v| a.x.pos(v, a.log_x).map(|u| x + w * u);
        let py = |v| axis.pos(v, !t.right && a.log_y).map(|u| y + h * (1. - u));
        let same = |other: &&Trace| other.data.kind == s.kind;
        let count = a.traces.iter().filter(same).count() as f64;
        let slot = a.traces[..index].iter().filter(same).count() as f64;
        let mut line = String::new();
        let mut marks = String::new();
        let mut limits = String::new();
        let radius = self.size * 0.24;
        let outside = |i: usize, e: String| {
            format!(
                "series '{name}': point {i} ({}, {}) lies outside the axis limits: {e}",
                s.x[i], s.y[i]
            )
        };
        // A clipped axis can exclude zero. Its bars then start at the limit.
        let zero = if bars && s.clip {
            0f64.max(axis.low.min(axis.high))
                .min(axis.low.max(axis.high))
        } else {
            0.
        };
        for i in 0..n {
            let mut xi = px(s.x[i]).map_err(|e| outside(i, e))?;
            let yi = py(s.y[i]).map_err(|e| outside(i, e))?;
            if bars {
                let (left, step) = if hist {
                    let lo = px(s.edges[i])?;
                    (lo, (px(s.edges[i + 1])? - lo) / count)
                } else {
                    (xi - self.size * 0.6, self.size * 1.2 / count)
                };
                xi = left + (slot + 0.5) * step;
                write_rect(&mut marks, xi - step * 0.45, yi, step * 0.9, py(zero)? - yi);
            } else {
                let op = if i == 0 { 'M' } else { 'L' };
                write!(line, "{op}{xi:.3} {yi:.3}").unwrap();
                write_marker(&mut marks, &t.marker, xi, yi, radius);
            }
            if bounded {
                if t.lower[i] > s.y[i] || t.upper[i] < s.y[i] {
                    return Err(format!(
                        "series '{name}': limits [{}, {}] of point {i} do not enclose y = {}",
                        t.lower[i], t.upper[i], s.y[i]
                    ));
                }
                let lo = py(t.lower[i])?;
                let hi = py(t.upper[i])?;
                if band {
                    let op = if i == 0 { 'M' } else { 'L' };
                    write!(limits, "{op}{xi:.3} {hi:.3}").unwrap();
                } else {
                    write!(limits, "M{xi:.3} {lo:.3}V{hi:.3}").unwrap();
                    for cap in [hi, lo] {
                        write!(limits, "M{:.3} {cap:.3}H{:.3}", xi - radius, xi + radius).unwrap();
                    }
                }
            }
        }
        if s.open {
            // A segment that enters and leaves the frame adds two vertices.
            if s.paths.iter().map(|[xs, _]| xs.len()).sum::<usize>() > 2 * POINTS {
                return Err(format!("series '{name}': too many polyline points"));
            }
            line.clear();
            for [xs, ys] in &s.paths {
                if xs.len() != ys.len() {
                    return Err(format!("series '{name}': invalid polyline"));
                }
                for (i, (&u, &v)) in xs.iter().zip(ys).enumerate() {
                    let op = if i == 0 { 'M' } else { 'L' };
                    write!(line, "{op}{:.3} {:.3}", px(u)?, py(v)?).unwrap();
                }
            }
        }
        if band {
            for i in (0..n).rev() {
                write!(limits, "L{:.3} {:.3}", px(s.x[i])?, py(t.lower[i])?).unwrap();
            }
            limits.push('Z');
            fig.fill("band", limits, c, 0.22);
        } else {
            fig.stroke("error", limits, c, t.width, "solid");
        }
        if s.kind == "line" {
            fig.stroke("line", line, c, t.width, &t.dash);
        }
        fig.fill(if bars { "bar" } else { "marker" }, marks, c, 1.);
        Ok(())
    }
}

fn write_marker(out: &mut String, kind: &str, x: f64, y: f64, r: f64) {
    let (a, b, u, v) = (x - r, x + r, y - r, y + r);
    match kind {
        "circle" => {
            let _ = write!(
                out,
                "M{a:.3} {y:.3}A{r:.3} {r:.3} 0 1 0 {b:.3} {y:.3}A{r:.3} {r:.3} 0 1 0 {a:.3} {y:.3}Z"
            );
        }
        "triangle" => {
            let _ = write!(out, "M{x:.3} {u:.3}L{a:.3} {v:.3}H{b:.3}Z");
        }
        "square" => write_rect(out, a, u, 2. * r, 2. * r),
        "diamond" => {
            let _ = write!(
                out,
                "M{a:.3} {y:.3}L{x:.3} {u:.3}L{b:.3} {y:.3}L{x:.3} {v:.3}Z"
            );
        }
        "plus" => {
            write_rect(out, a, y - r * 0.25, 2. * r, 0.5 * r);
            write_rect(out, x - r * 0.25, u, 0.5 * r, 2. * r);
        }
        _ => {}
    }
}

fn marker(kind: &str, x: f64, y: f64, r: f64) -> String {
    let mut s = String::new();
    write_marker(&mut s, kind, x, y, r);
    s
}

impl Field {
    fn draw(&self, fig: &mut Scene, area: Rect, pt: f64, right: bool) -> Data<()> {
        let (rows, cols) = (self.rows, self.columns);
        if !(2..=128).contains(&rows)
            || !(2..=128).contains(&cols)
            || self.z.len() != rows * cols
            || self.levels.len() > 24
            || (!self.heat && self.levels.is_empty())
            || !palette(&self.colors)
            || self.colors.len() < 2
            || self.levels.windows(2).any(|v| v[0] >= v[1])
        {
            return Err("invalid grid, colormap or contour levels".into());
        }
        let lo = self.z.iter().copied().fold(f64::INFINITY, f64::min);
        let hi = self.z.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        if hi <= lo || !(hi - lo).is_finite() || self.levels.iter().any(|z| *z < lo || *z > hi) {
            return Err("expected a finite field range containing contour levels".into());
        }
        let Rect { x, y, w, h } = area;
        let dx = w / cols as f64;
        let dy = h / rows as f64;
        let n = self.colors.len();
        let bin = |z: f64| (((z - lo) / (hi - lo) * n as f64) as usize).min(n - 1);
        if self.heat {
            let mut fills = vec![String::new(); n];
            for (i, z) in self.z.iter().enumerate() {
                write_rect(
                    &mut fills[bin(*z)],
                    x + dx * (i % cols) as f64,
                    y + h - dy * (i / cols + 1) as f64,
                    dx,
                    dy,
                );
            }
            for (path, c) in fills.into_iter().zip(&self.colors) {
                fig.fill("heat", path, c, 1.);
            }
        }
        let mut segments = 0;
        for &level in &self.levels {
            let mut path = String::new();
            for row in 0..rows - 1 {
                for col in 0..cols - 1 {
                    let i = row * cols + col;
                    let vertex = |j: usize| {
                        (
                            x + dx * ((j % cols) as f64 + 0.5),
                            y + h - dy * ((j / cols) as f64 + 0.5),
                            self.z[j],
                        )
                    };
                    let (a, b, c, d) = (
                        vertex(i),
                        vertex(i + 1),
                        vertex(i + cols + 1),
                        vertex(i + cols),
                    );
                    // Linear interpolation on the same diagonal for every cell.
                    // Half-open classification assigns an exact vertex once.
                    for vertices in [[a, b, c, a], [a, c, d, a]] {
                        let mut op = 'M';
                        for edge in vertices.windows(2) {
                            let ((x1, y1, z1), (x2, y2, z2)) = (edge[0], edge[1]);
                            if (z1 < level) != (z2 < level) {
                                let u = (level - z1) / (z2 - z1);
                                write!(
                                    path,
                                    "{op}{:.3} {:.3}",
                                    x1 + u * (x2 - x1),
                                    y1 + u * (y2 - y1)
                                )
                                .unwrap();
                                op = 'L';
                                segments += 1;
                                if segments > 48000 {
                                    return Err("too many contour crossings".into());
                                }
                            }
                        }
                    }
                }
            }
            fig.stroke(
                "contour",
                path,
                if self.heat {
                    INK
                } else {
                    &self.colors[bin(level)]
                },
                0.55,
                "solid",
            );
        }
        if self.colorbar {
            let x = x + w + if right { pt * 6. } else { pt };
            for (i, c) in self.colors.iter().enumerate() {
                let height = h / n as f64;
                fig.fill(
                    "colorbar",
                    rect(x, y + h - (i + 1) as f64 * height, pt, height),
                    c,
                    1.,
                );
            }
            fig.text(x + pt * 1.3, y + pt * 0.5, &digit(hi), pt, "start", 0);
            fig.text(x + pt * 1.3, y + h, &digit(lo), pt, "start", 0);
        }
        Ok(())
    }
}

fn paper(input: &str) -> Data<String> {
    if input.len() > LIMIT {
        return Err("plot input exceeds 32 MiB".into());
    }
    let Article {
        title,
        style: s,
        panels,
    } = serde_json::from_str(input).map_err(|_| "invalid plot data")?;
    if !page(s.width_mm, s.height_mm, &s.font) {
        return Err(format!(
            "page must be 25..500 mm on each side with a font name of letters, digits, '-' and spaces (got {} x {} mm, font '{}')",
            s.width_mm, s.height_mm, s.font
        ));
    }
    if !label(&title) {
        return Err("title must be at most 256 characters without control characters".into());
    }
    if !(1..=12).contains(&panels.len()) {
        return Err(format!(
            "a figure holds 1 to 12 panels (found {})",
            panels.len()
        ));
    }
    if !(1..=12).contains(&s.columns) {
        return Err(format!("columns must be 1 to 12 (found {})", s.columns));
    }
    if !(4.0..=24.0).contains(&s.pt) {
        return Err(format!("font size must be 4 to 24 pt (found {})", s.pt));
    }
    if s.minor > 9 {
        return Err(format!(
            "minor ticks must be 0 to 9 per interval (found {})",
            s.minor
        ));
    }
    if !palette(&s.palette) {
        return Err("palette must hold 1 to 32 colors written as #rrggbb".into());
    }
    if !matches!(
        s.legend.as_str(),
        "none" | "top-left" | "top-right" | "bottom-left" | "bottom-right"
    ) {
        return Err(format!(
            "unknown legend position '{}'; use none, top-left, top-right, bottom-left or bottom-right",
            s.legend
        ));
    }
    let mut fig = Scene {
        shiki_plot: 2,
        title: title.clone(),
        font: s.font.clone(),
        width_mm: s.width_mm,
        height_mm: s.height_mm,
        shapes: vec![],
    };
    let (width, height, pt) = (s.width_mm * PT, s.height_mm * PT, s.pt);
    fig.fill("page", rect(0., 0., width, height), "#ffffff", 1.);
    let top = if title.is_empty() {
        0.
    } else {
        fig.heading(width / 2., 1.45 * pt, &title, pt, "middle");
        2. * pt
    };
    let cols = s.columns.min(panels.len());
    let cell_w = width / cols as f64;
    let cell_h = (height - top) / panels.len().div_ceil(cols) as f64;
    for (i, tile) in panels.iter().enumerate() {
        if !label(&tile.label) {
            return Err("invalid panel label".into());
        }
        let held = |a: &Axes| a.traces.iter().map(|t| t.data.x.len()).sum::<usize>();
        if held(&tile.axes) + tile.inset.as_ref().map_or(0, held) > PANEL_POINTS {
            return Err(format!(
                "a panel holds at most {PANEL_POINTS} points in total"
            ));
        }
        let x = (i % cols) as f64 * cell_w;
        let y = top + (i / cols) as f64 * cell_h;
        let caption = if tile.label.is_empty() {
            char::from(b'a' + i as u8).to_string()
        } else {
            tile.label.clone()
        };
        if panels.len() > 1 || !tile.label.is_empty() {
            fig.heading(x + pt * 0.5, y + pt * 1.4, &caption, pt, "start");
        }
        let margin = |a: &Axes| {
            let right = if a.right.is_some() { 5.7 } else { 1.8 };
            right
                + if a.field.as_ref().is_some_and(|f| f.colorbar) {
                    5.
                } else {
                    0.
                }
        };
        let area = Rect {
            x: x + 5.7 * pt,
            y: y + pt * 1.6,
            w: cell_w - (5.7 + margin(&tile.axes)) * pt,
            h: cell_h - 5.7 * pt,
        };
        Chart {
            axes: &tile.axes,
            style: &s,
            area,
            size: pt,
        }
        .draw(&mut fig, false)?;
        if let Some(axes) = &tile.inset {
            let small = pt * 0.73;
            let w = area.w * 0.49;
            let h = area.h * 0.49;
            let x = area.x + area.w - w - pt;
            let y = area.y + pt;
            fig.fill("inset", rect(x, y, w, h), "#ffffff", 1.);
            let area = Rect {
                x: x + 5.7 * small,
                y: y + small,
                w: w - (5.7 + margin(axes)) * small,
                h: h - 5. * small,
            };
            Chart {
                axes,
                style: &s,
                area,
                size: small,
            }
            .draw(&mut fig, true)?;
        }
    }
    let encoded = serde_json::to_string(&fig).map_err(|e| e.to_string())?;
    if encoded.len() > LIMIT {
        return Err("figure exceeds 32 MiB".into());
    }
    Ok(encoded)
}

pub fn call(name: &str, args: &[V], span: Span) -> Fallible<V> {
    let input = text(&args[0]);
    let out = if name == "Plot.paper" {
        paper(input)
    } else {
        render_plot_json(input).map(|t| t.0)
    };
    result(out.map(string), span)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series(n: usize, extra: &str) -> String {
        let v = vec!["1.5"; n].join(",");
        format!(
            r#"{{"data":{{"name":"s","kind":"KIND","x":[{v}],"y":[{v}],"x_unit":"","y_unit":"","edges":[]{extra}}},"bounds":"none","lower":[],"upper":[],"right":false,"width":0.8,"marker":"circle","dash":"solid"}}"#
        )
    }

    fn axes(traces: &str) -> String {
        let axis = r#"{"label":"a","low":1,"high":2,"intervals":2}"#;
        format!(
            r#"{{"x":{axis},"y":{axis},"right":null,"log_x":false,"log_y":false,"traces":[{traces}],"field":null}}"#
        )
    }

    fn figure(main: &str, inset: &str) -> Data<String> {
        paper(&format!(
            r##"{{"title":"","style":{{"width_mm":89,"height_mm":65,"font":"Arial","pt":7,"columns":1,"palette":["#000000"],"legend":"none","inward":true,"minor":1}},"panels":[{{"axes":{},"label":"","inset":{inset}}}]}}"##,
            axes(main)
        ))
    }

    #[test]
    fn a_panel_total_includes_its_inset() {
        // Eight full series fill a panel. One more point in the inset fails.
        let full = vec![series(POINTS, ""); 8]
            .join(",")
            .replace("KIND", "scatter");
        let one = series(1, "").replace("KIND", "scatter");
        let error = "a panel holds at most 2097152 points in total";
        assert_eq!(figure(&full, &axes(&one)).unwrap_err(), error);
        assert_eq!(figure(&format!("{full},{one}"), "null").unwrap_err(), error);
        assert!(figure(&one, &axes(&one)).is_ok());
    }

    #[test]
    fn only_the_clip_flag_moves_the_bar_baseline() {
        let bar = |extra| series(1, extra).replace("KIND", "bar");
        assert!(figure(&bar(r#","open":true"#), "null").is_err());
        assert!(figure(&bar(r#","open":true,"clip":true"#), "null").is_ok());
    }
}
