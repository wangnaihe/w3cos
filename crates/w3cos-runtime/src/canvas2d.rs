//! W3C Canvas 2D Context API
//!
//! Mirrors the HTML Canvas 2D Context specification:
//! https://html.spec.whatwg.org/multipage/canvas.html
//!
//! This module provides a `CanvasRenderingContext2D` backed by `tiny-skia`
//! for CPU rendering and exposes the standard W3C API surface so that
//! third-party libraries (Monaco, CodeMirror, xterm.js, etc.) can render
//! onto a w3cos canvas element without modification.
//!
//! # Example
//! ```ignore
//! let mut ctx = CanvasRenderingContext2D::new(800, 600);
//! ctx.set_fill_style("#1e1e1e");
//! ctx.fill_rect(0.0, 0.0, 800.0, 600.0);
//! ctx.set_font("14px monospace");
//! ctx.set_fill_style("#d4d4d4");
//! ctx.fill_text("Hello, w3cos!", 10.0, 20.0, None);
//! let pixels = ctx.get_image_data(0, 0, 800, 600);
//! ```

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

/// Immutable canvas pixels consumed by retained paint backends.
#[derive(Clone)]
pub struct CanvasSnapshot {
    pub width: u32,
    pub height: u32,
    pub pixels: Arc<Vec<u8>>,
    pub revision: u64,
}

impl CanvasSnapshot {
    /// Identity of the published pixel buffer. Skia/Vello texture caches key off
    /// this so an unchanged canvas reuses the last uploaded image across frames.
    pub(crate) fn pixels_id(&self) -> usize {
        Arc::as_ptr(&self.pixels) as usize
    }
}

thread_local! {
    static SURFACES: RefCell<HashMap<usize, CanvasSnapshot>> = RefCell::new(HashMap::new());
    static PAINT_CLIENT: Cell<usize> = const { Cell::new(usize::MAX) };
}

/// Paint-node index of the canvas currently being drawn.
///
/// CPU and GPU renderers do not thread the client index into `render_node`,
/// so the paint loop records it here for the canvas snapshot lookup.
pub(crate) fn set_paint_client(index: usize) {
    PAINT_CLIENT.with(|cell| cell.set(index));
}

pub(crate) fn paint_client() -> usize {
    PAINT_CLIENT.with(Cell::get)
}

/// Publish the latest pixels for a retained canvas display client.
///
/// The client id is the retained `PaintArtifact` display client (the stable
/// flattened node index), keeping Canvas 2D state independent from a
/// particular raster backend.
pub fn publish_surface(client_id: usize, snapshot: CanvasSnapshot) {
    SURFACES.with(|surfaces| {
        surfaces.borrow_mut().insert(client_id, snapshot);
    });
}

pub fn surface_snapshot(client_id: usize) -> Option<CanvasSnapshot> {
    SURFACES.with(|surfaces| surfaces.borrow().get(&client_id).cloned())
}

pub fn remove_surface(client_id: usize) {
    SURFACES.with(|surfaces| {
        if let Some(snapshot) = surfaces.borrow_mut().remove(&client_id) {
            drop_renderer_texture(snapshot.pixels_id());
        }
    });
}

/// Drop retained canvas snapshots under OS memory pressure.
pub fn clear_surfaces() {
    SURFACES.with(|surfaces| {
        let mut surfaces = surfaces.borrow_mut();
        for snapshot in surfaces.values() {
            drop_renderer_texture(snapshot.pixels_id());
        }
        surfaces.clear();
    });
}

fn drop_renderer_texture(pixels_id: usize) {
    #[cfg(feature = "gpu")]
    crate::render_gpu::invalidate_image_texture(pixels_id);
    #[cfg(feature = "skia")]
    crate::render_skia::invalidate_image_texture(pixels_id);
}

// ── Color / Style ──────────────────────────────────────────────────────────

/// A paint style — color string, gradient, or pattern.
/// Mirrors `CanvasRenderingContext2D.fillStyle` / `strokeStyle`.
#[derive(Debug, Clone)]
pub enum CanvasStyle {
    Color(u8, u8, u8, u8), // r, g, b, a
    Transparent,
    Gradient(CanvasGradientPaint),
    Pattern(CanvasPatternPaint),
    /// Recorded gradient/pattern whose source cannot be sampled.
    /// Painting must warn and leave destination pixels unchanged.
    UnsupportedPaint,
}

/// Color stop recorded by `CanvasGradient.addColorStop()`.
#[derive(Debug, Clone, Copy)]
pub struct CanvasColorStop {
    pub offset: f32,
    pub color: (u8, u8, u8, u8),
}

/// Linear, radial, or conic gradient geometry plus ordered stops.
#[derive(Debug, Clone)]
pub struct CanvasGradientPaint {
    pub kind: CanvasGradientKind,
    pub stops: Vec<CanvasColorStop>,
}

#[derive(Debug, Clone, Copy)]
pub enum CanvasGradientKind {
    Linear {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
    },
    Radial {
        x0: f32,
        y0: f32,
        r0: f32,
        x1: f32,
        y1: f32,
        r1: f32,
    },
    Conic {
        start_angle: f32,
        x: f32,
        y: f32,
    },
}

/// Pattern repetition recorded by `createPattern()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatternRepetition {
    Repeat,
    RepeatX,
    RepeatY,
    NoRepeat,
}

impl PatternRepetition {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "repeat" => Some(Self::Repeat),
            "repeat-x" => Some(Self::RepeatX),
            "repeat-y" => Some(Self::RepeatY),
            "no-repeat" => Some(Self::NoRepeat),
            _ => None,
        }
    }
}

/// Raster pattern sampled from a canvas-backed source.
#[derive(Debug, Clone)]
pub struct CanvasPatternPaint {
    pub pixels: Arc<[u8]>,
    pub width: u32,
    pub height: u32,
    pub repetition: PatternRepetition,
    /// Pattern-space → user-space matrix `[a, b, c, d, e, f]`.
    pub transform: [f32; 6],
}

impl CanvasGradientPaint {
    pub fn linear(x0: f32, y0: f32, x1: f32, y1: f32, stops: Vec<CanvasColorStop>) -> Self {
        Self {
            kind: CanvasGradientKind::Linear { x0, y0, x1, y1 },
            stops,
        }
    }

    pub fn radial(
        x0: f32,
        y0: f32,
        r0: f32,
        x1: f32,
        y1: f32,
        r1: f32,
        stops: Vec<CanvasColorStop>,
    ) -> Self {
        Self {
            kind: CanvasGradientKind::Radial {
                x0,
                y0,
                r0,
                x1,
                y1,
                r1,
            },
            stops,
        }
    }

    pub fn conic(start_angle: f32, x: f32, y: f32, stops: Vec<CanvasColorStop>) -> Self {
        Self {
            kind: CanvasGradientKind::Conic { start_angle, x, y },
            stops,
        }
    }

    fn sample(&self, x: f32, y: f32) -> Option<(u8, u8, u8, u8)> {
        let t = match self.kind {
            CanvasGradientKind::Linear { x0, y0, x1, y1 } => {
                sample_linear_offset(x0, y0, x1, y1, x, y)?
            }
            CanvasGradientKind::Radial {
                x0,
                y0,
                r0,
                x1,
                y1,
                r1,
            } => sample_radial_offset(x0, y0, r0, x1, y1, r1, x, y)?,
            CanvasGradientKind::Conic {
                start_angle,
                x: cx,
                y: cy,
            } => sample_conic_offset(start_angle, cx, cy, x, y),
        };
        interpolate_color_stops(&self.stops, t)
    }
}

impl CanvasPatternPaint {
    pub fn new(pixels: Vec<u8>, width: u32, height: u32, repetition: PatternRepetition) -> Self {
        Self {
            pixels: Arc::from(pixels),
            width,
            height,
            repetition,
            transform: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        }
    }

    pub fn with_transform(mut self, transform: [f32; 6]) -> Self {
        self.transform = transform;
        self
    }

    fn sample(&self, x: f32, y: f32) -> Option<(u8, u8, u8, u8)> {
        if self.width == 0
            || self.height == 0
            || self.pixels.len() < (self.width * self.height * 4) as usize
        {
            return None;
        }
        let (u, v) = inverse_transform_point(self.transform, x, y)?;
        let width = self.width as f32;
        let height = self.height as f32;
        let (sample_x, sample_y) = match self.repetition {
            PatternRepetition::Repeat => (u.rem_euclid(width), v.rem_euclid(height)),
            PatternRepetition::RepeatX => {
                if !(0.0..height).contains(&v) {
                    return Some((0, 0, 0, 0));
                }
                (u.rem_euclid(width), v)
            }
            PatternRepetition::RepeatY => {
                if !(0.0..width).contains(&u) {
                    return Some((0, 0, 0, 0));
                }
                (u, v.rem_euclid(height))
            }
            PatternRepetition::NoRepeat => {
                if !(0.0..width).contains(&u) || !(0.0..height).contains(&v) {
                    return Some((0, 0, 0, 0));
                }
                (u, v)
            }
        };
        let px = (sample_x.floor() as i32).clamp(0, self.width as i32 - 1) as u32;
        let py = (sample_y.floor() as i32).clamp(0, self.height as i32 - 1) as u32;
        let index = ((py * self.width + px) * 4) as usize;
        Some((
            self.pixels[index],
            self.pixels[index + 1],
            self.pixels[index + 2],
            self.pixels[index + 3],
        ))
    }
}

fn sample_linear_offset(x0: f32, y0: f32, x1: f32, y1: f32, x: f32, y: f32) -> Option<f32> {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let length_sq = dx * dx + dy * dy;
    if length_sq <= f32::EPSILON {
        return None;
    }
    Some((((x - x0) * dx + (y - y0) * dy) / length_sq).clamp(0.0, 1.0))
}

#[allow(clippy::too_many_arguments)]
fn sample_radial_offset(
    x0: f32,
    y0: f32,
    r0: f32,
    x1: f32,
    y1: f32,
    r1: f32,
    x: f32,
    y: f32,
) -> Option<f32> {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let dr = r1 - r0;
    let px = x - x0;
    let py = y - y0;
    let a = dx * dx + dy * dy - dr * dr;
    let b = -2.0 * (px * dx + py * dy + r0 * dr);
    let c = px * px + py * py - r0 * r0;
    let root_ok = |t: f32| r0 + t * dr >= -1.0e-6;
    let t = if a.abs() <= 1.0e-6 {
        if b.abs() <= 1.0e-6 {
            return None;
        }
        let t = -c / b;
        if !root_ok(t) {
            return None;
        }
        t
    } else {
        let disc = b * b - 4.0 * a * c;
        if disc < 0.0 {
            return None;
        }
        let sqrt_disc = disc.sqrt();
        let t1 = (-b + sqrt_disc) / (2.0 * a);
        let t2 = (-b - sqrt_disc) / (2.0 * a);
        match (root_ok(t1), root_ok(t2)) {
            (true, true) => t1.max(t2),
            (true, false) => t1,
            (false, true) => t2,
            (false, false) => return None,
        }
    };
    Some(t.clamp(0.0, 1.0))
}

fn sample_conic_offset(start_angle: f32, cx: f32, cy: f32, x: f32, y: f32) -> f32 {
    const TAU: f32 = std::f32::consts::TAU;
    let angle = (y - cy).atan2(x - cx) - start_angle;
    let wrapped = angle.rem_euclid(TAU);
    wrapped / TAU
}

fn interpolate_color_stops(stops: &[CanvasColorStop], t: f32) -> Option<(u8, u8, u8, u8)> {
    if stops.is_empty() {
        return None;
    }
    if t <= stops[0].offset {
        return Some(stops[0].color);
    }
    if let Some(last) = stops.last() {
        if t >= last.offset {
            return Some(last.color);
        }
    }
    for window in stops.windows(2) {
        let start = window[0];
        let end = window[1];
        if t >= start.offset && t <= end.offset {
            if (end.offset - start.offset).abs() <= f32::EPSILON {
                return Some(end.color);
            }
            let u = (t - start.offset) / (end.offset - start.offset);
            return Some(lerp_rgba(start.color, end.color, u));
        }
    }
    stops.last().map(|stop| stop.color)
}

fn lerp_rgba(start: (u8, u8, u8, u8), end: (u8, u8, u8, u8), t: f32) -> (u8, u8, u8, u8) {
    let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
    (
        mix(start.0, end.0),
        mix(start.1, end.1),
        mix(start.2, end.2),
        mix(start.3, end.3),
    )
}

fn inverse_transform_point(transform: [f32; 6], x: f32, y: f32) -> Option<(f32, f32)> {
    let [a, b, c, d, e, f] = transform;
    let det = a * d - b * c;
    if !det.is_finite() || det.abs() <= f32::EPSILON {
        return None;
    }
    let u = (d * x - c * y + (c * f - d * e)) / det;
    let v = (-b * x + a * y + (b * e - a * f)) / det;
    if !u.is_finite() || !v.is_finite() {
        return None;
    }
    Some((u, v))
}

thread_local! {
    static UNPAINTABLE_STYLE_WARNED: Cell<bool> = const { Cell::new(false) };
}

fn warn_unpaintable_paint_style() {
    let first = UNPAINTABLE_STYLE_WARNED.with(|cell| {
        let previous = cell.get();
        cell.set(true);
        !previous
    });
    if first {
        eprintln!(
            "[w3cos] warning: CanvasGradient and CanvasPattern raster paint skipped because the \
             paint source is missing or unsupported; pixels are left unchanged"
        );
    }
}

pub(crate) fn take_unpaintable_paint_warning() -> bool {
    UNPAINTABLE_STYLE_WARNED.with(|cell| cell.replace(false))
}

impl CanvasStyle {
    /// Parse a CSS color string into a `CanvasStyle`.
    /// Supports: `#rgb`, `#rrggbb`, `#rrggbbaa`, `rgb(r,g,b)`, `rgba(r,g,b,a)`,
    /// `transparent`, and the 16 basic CSS named colors.
    pub fn from_str(s: &str) -> Self {
        let s = s.trim();
        if s == "transparent" {
            return Self::Transparent;
        }
        if let Some(hex) = s.strip_prefix('#') {
            return Self::parse_hex(hex);
        }
        if s.starts_with("rgba(") {
            return Self::parse_rgba(s);
        }
        if s.starts_with("rgb(") {
            return Self::parse_rgb(s);
        }
        Self::parse_named(s)
    }

    fn parse_hex(hex: &str) -> Self {
        match hex.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1].repeat(2), 16).unwrap_or(0);
                let g = u8::from_str_radix(&hex[1..2].repeat(2), 16).unwrap_or(0);
                let b = u8::from_str_radix(&hex[2..3].repeat(2), 16).unwrap_or(0);
                Self::Color(r, g, b, 255)
            }
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).unwrap_or(0);
                let g = u8::from_str_radix(&hex[2..4], 16).unwrap_or(0);
                let b = u8::from_str_radix(&hex[4..6], 16).unwrap_or(0);
                Self::Color(r, g, b, 255)
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).unwrap_or(0);
                let g = u8::from_str_radix(&hex[2..4], 16).unwrap_or(0);
                let b = u8::from_str_radix(&hex[4..6], 16).unwrap_or(0);
                let a = u8::from_str_radix(&hex[6..8], 16).unwrap_or(255);
                Self::Color(r, g, b, a)
            }
            _ => Self::Color(0, 0, 0, 255),
        }
    }

    fn parse_rgb(s: &str) -> Self {
        let inner = s.trim_start_matches("rgb(").trim_end_matches(')');
        let parts: Vec<&str> = inner.split(',').collect();
        if parts.len() >= 3 {
            let r = parts[0].trim().parse::<u8>().unwrap_or(0);
            let g = parts[1].trim().parse::<u8>().unwrap_or(0);
            let b = parts[2].trim().parse::<u8>().unwrap_or(0);
            Self::Color(r, g, b, 255)
        } else {
            Self::Color(0, 0, 0, 255)
        }
    }

    fn parse_rgba(s: &str) -> Self {
        let inner = s.trim_start_matches("rgba(").trim_end_matches(')');
        let parts: Vec<&str> = inner.split(',').collect();
        if parts.len() >= 4 {
            let r = parts[0].trim().parse::<u8>().unwrap_or(0);
            let g = parts[1].trim().parse::<u8>().unwrap_or(0);
            let b = parts[2].trim().parse::<u8>().unwrap_or(0);
            let a_f: f32 = parts[3].trim().parse().unwrap_or(1.0);
            let a = (a_f.clamp(0.0, 1.0) * 255.0) as u8;
            Self::Color(r, g, b, a)
        } else {
            Self::Color(0, 0, 0, 255)
        }
    }

    fn parse_named(s: &str) -> Self {
        match s {
            "black" => Self::Color(0, 0, 0, 255),
            "white" => Self::Color(255, 255, 255, 255),
            "red" => Self::Color(255, 0, 0, 255),
            "green" => Self::Color(0, 128, 0, 255),
            "blue" => Self::Color(0, 0, 255, 255),
            "yellow" => Self::Color(255, 255, 0, 255),
            "cyan" | "aqua" => Self::Color(0, 255, 255, 255),
            "magenta" | "fuchsia" => Self::Color(255, 0, 255, 255),
            "orange" => Self::Color(255, 165, 0, 255),
            "purple" => Self::Color(128, 0, 128, 255),
            "gray" | "grey" => Self::Color(128, 128, 128, 255),
            "silver" => Self::Color(192, 192, 192, 255),
            "lime" => Self::Color(0, 255, 0, 255),
            "maroon" => Self::Color(128, 0, 0, 255),
            "navy" => Self::Color(0, 0, 128, 255),
            "teal" => Self::Color(0, 128, 128, 255),
            _ => Self::Color(0, 0, 0, 255),
        }
    }

    pub fn to_rgba(&self) -> (u8, u8, u8, u8) {
        match self {
            Self::Color(r, g, b, a) => (*r, *g, *b, *a),
            Self::Transparent | Self::UnsupportedPaint => (0, 0, 0, 0),
            Self::Gradient(gradient) => gradient
                .stops
                .first()
                .map(|stop| stop.color)
                .unwrap_or((0, 0, 0, 255)),
            Self::Pattern(pattern) => pattern.sample(0.5, 0.5).unwrap_or((0, 0, 0, 0)),
        }
    }

    fn sample(&self, x: f32, y: f32) -> Option<(u8, u8, u8, u8)> {
        match self {
            Self::Color(r, g, b, a) => Some((*r, *g, *b, *a)),
            Self::Transparent => Some((0, 0, 0, 0)),
            Self::Gradient(gradient) => gradient.sample(x, y),
            Self::Pattern(pattern) => pattern.sample(x, y),
            Self::UnsupportedPaint => None,
        }
    }

    fn is_sampled_paint(&self) -> bool {
        matches!(
            self,
            Self::Gradient(_) | Self::Pattern(_) | Self::UnsupportedPaint
        )
    }
}

// ── TextAlign / TextBaseline ───────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Start,
    End,
    Left,
    Right,
    Center,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextBaseline {
    Top,
    Hanging,
    Middle,
    Alphabetic,
    Ideographic,
    Bottom,
}

// ── LineCap / LineJoin ─────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineCap {
    Butt,
    Round,
    Square,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineJoin {
    Miter,
    Round,
    Bevel,
}

// ── CompositeOperation ─────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompositeOperation {
    SourceOver,
    SourceIn,
    SourceOut,
    SourceAtop,
    DestinationOver,
    DestinationIn,
    DestinationOut,
    DestinationAtop,
    Lighter,
    Copy,
    Xor,
}

// ── ImageData ─────────────────────────────────────────────────────────────

/// W3C `ImageData` — raw RGBA pixel buffer.
#[derive(Debug, Clone)]
pub struct ImageData {
    pub data: Vec<u8>, // RGBA, row-major
    pub width: u32,
    pub height: u32,
}

impl ImageData {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            data: vec![0u8; (width * height * 4) as usize],
            width,
            height,
        }
    }

    pub fn from_bytes(data: Vec<u8>, width: u32, height: u32) -> Self {
        Self {
            data,
            width,
            height,
        }
    }
}

// ── TextMetrics ────────────────────────────────────────────────────────────

/// W3C `TextMetrics` — result of `measureText()`.
#[derive(Debug, Clone)]
pub struct TextMetrics {
    pub width: f32,
    pub actual_bounding_box_ascent: f32,
    pub actual_bounding_box_descent: f32,
    pub font_bounding_box_ascent: f32,
    pub font_bounding_box_descent: f32,
}

// ── Path2D ─────────────────────────────────────────────────────────────────

/// W3C `Path2D` — a reusable path object.
#[derive(Debug, Clone)]
pub enum PathOp {
    MoveTo(f32, f32),
    LineTo(f32, f32),
    QuadraticCurveTo(f32, f32, f32, f32),
    BezierCurveTo(f32, f32, f32, f32, f32, f32),
    Arc(f32, f32, f32, f32, f32, bool),
    ArcTo(f32, f32, f32, f32, f32),
    Rect(f32, f32, f32, f32),
    Ellipse(f32, f32, f32, f32, f32, f32, f32, bool),
    ClosePath,
}

#[derive(Debug, Clone, Default)]
pub struct Path2D {
    pub ops: Vec<PathOp>,
}

impl Path2D {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn move_to(&mut self, x: f32, y: f32) {
        self.ops.push(PathOp::MoveTo(x, y));
    }
    pub fn line_to(&mut self, x: f32, y: f32) {
        self.ops.push(PathOp::LineTo(x, y));
    }
    pub fn close_path(&mut self) {
        self.ops.push(PathOp::ClosePath);
    }
    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.ops.push(PathOp::Rect(x, y, w, h));
    }
    pub fn arc(&mut self, x: f32, y: f32, r: f32, start: f32, end: f32, ccw: bool) {
        self.ops.push(PathOp::Arc(x, y, r, start, end, ccw));
    }
    pub fn quadratic_curve_to(&mut self, cpx: f32, cpy: f32, x: f32, y: f32) {
        self.ops.push(PathOp::QuadraticCurveTo(cpx, cpy, x, y));
    }
    pub fn bezier_curve_to(&mut self, cp1x: f32, cp1y: f32, cp2x: f32, cp2y: f32, x: f32, y: f32) {
        self.ops
            .push(PathOp::BezierCurveTo(cp1x, cp1y, cp2x, cp2y, x, y));
    }
    pub fn ellipse(
        &mut self,
        x: f32,
        y: f32,
        rx: f32,
        ry: f32,
        rot: f32,
        start: f32,
        end: f32,
        ccw: bool,
    ) {
        self.ops
            .push(PathOp::Ellipse(x, y, rx, ry, rot, start, end, ccw));
    }
}

// ── State snapshot (for save/restore) ─────────────────────────────────────

#[derive(Debug, Clone)]
pub struct ContextState {
    pub fill_style: CanvasStyle,
    pub stroke_style: CanvasStyle,
    pub line_width: f32,
    pub line_cap: LineCap,
    pub line_join: LineJoin,
    pub miter_limit: f32,
    pub line_dash: Vec<f32>,
    pub line_dash_offset: f32,
    pub global_alpha: f32,
    pub global_composite_operation: CompositeOperation,
    pub font_size: f32,
    pub font_family: String,
    pub text_align: TextAlign,
    pub text_baseline: TextBaseline,
    pub shadow_blur: f32,
    pub shadow_offset_x: f32,
    pub shadow_offset_y: f32,
    pub shadow_color: CanvasStyle,
    pub transform: [f32; 6],
}

impl Default for ContextState {
    fn default() -> Self {
        Self {
            fill_style: CanvasStyle::Color(0, 0, 0, 255),
            stroke_style: CanvasStyle::Color(0, 0, 0, 255),
            line_width: 1.0,
            line_cap: LineCap::Butt,
            line_join: LineJoin::Miter,
            miter_limit: 10.0,
            line_dash: Vec::new(),
            line_dash_offset: 0.0,
            global_alpha: 1.0,
            global_composite_operation: CompositeOperation::SourceOver,
            font_size: 10.0,
            font_family: "sans-serif".into(),
            text_align: TextAlign::Start,
            text_baseline: TextBaseline::Alphabetic,
            shadow_blur: 0.0,
            shadow_offset_x: 0.0,
            shadow_offset_y: 0.0,
            shadow_color: CanvasStyle::Transparent,
            transform: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        }
    }
}

// ── CanvasRenderingContext2D ───────────────────────────────────────────────

/// W3C `CanvasRenderingContext2D` — the 2D drawing API for `<canvas>` elements.
///
/// Backed by a software pixel buffer (`Vec<u8>`, RGBA). The GPU renderer
/// can upload this buffer as a texture each frame. Third-party libraries
/// (Monaco, CodeMirror, xterm.js) call the standard W3C API and w3cos
/// handles the native rendering — no browser required.
pub struct CanvasRenderingContext2D {
    pub width: u32,
    pub height: u32,
    pixels: Vec<u8>, // RGBA row-major pixel buffer
    current_path: Path2D,
    pub state: ContextState,
    state_stack: VecDeque<ContextState>,
    revision: u64,
    /// Set by any pixel-mutating 2D API (draw/clear/put/resize). Cleared on publish.
    dirty: bool,
    /// Last Arc handed to the surface registry; reused until `dirty`.
    published_pixels: Option<Arc<Vec<u8>>>,
}

impl CanvasRenderingContext2D {
    /// Create a new 2D context with a blank (transparent black) pixel buffer.
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![0u8; (width * height * 4) as usize],
            current_path: Path2D::new(),
            state: ContextState::default(),
            state_stack: VecDeque::new(),
            revision: 0,
            // Blank buffer still needs an initial snapshot when first published.
            dirty: true,
            published_pixels: None,
        }
    }

    /// Snapshot this context into the retained canvas resource registry.
    ///
    /// Unchanged canvases reuse the previous `Arc` / revision so paint backends
    /// can keep the last uploaded Skia image / Vello brush by identity.
    pub fn publish_to_surface(&mut self, client_id: usize) {
        if !self.dirty {
            if let Some(existing) = surface_snapshot(client_id) {
                if existing.revision == self.revision
                    && existing.width == self.width
                    && existing.height == self.height
                    && self
                        .published_pixels
                        .as_ref()
                        .is_some_and(|pixels| Arc::ptr_eq(&existing.pixels, pixels))
                {
                    return;
                }
            }
            if let Some(pixels) = self.published_pixels.clone() {
                publish_surface(
                    client_id,
                    CanvasSnapshot {
                        width: self.width,
                        height: self.height,
                        pixels,
                        revision: self.revision,
                    },
                );
                return;
            }
        }

        self.revision = self.revision.wrapping_add(1);
        let pixels = Arc::new(self.pixels.clone());
        self.published_pixels = Some(pixels.clone());
        self.dirty = false;
        publish_surface(
            client_id,
            CanvasSnapshot {
                width: self.width,
                height: self.height,
                pixels,
                revision: self.revision,
            },
        );
    }

    #[cfg(test)]
    pub(crate) fn snapshot_revision(&self) -> u64 {
        self.revision
    }

    #[cfg(test)]
    pub(crate) fn is_pixels_dirty(&self) -> bool {
        self.dirty
    }

    fn mark_pixels_dirty(&mut self) {
        self.dirty = true;
    }

    // ── State ──────────────────────────────────────────────────────────────

    /// `ctx.save()` — push current state onto the stack.
    pub fn save(&mut self) {
        self.state_stack.push_back(self.state.clone());
    }

    /// `ctx.restore()` — pop and restore the last saved state.
    pub fn restore(&mut self) {
        if let Some(s) = self.state_stack.pop_back() {
            self.state = s;
        }
    }

    // ── Style setters ──────────────────────────────────────────────────────

    pub fn set_fill_style(&mut self, style: &str) {
        self.state.fill_style = CanvasStyle::from_str(style);
    }
    pub fn set_fill_paint(&mut self, style: CanvasStyle) {
        self.state.fill_style = style;
    }
    pub fn set_stroke_style(&mut self, style: &str) {
        self.state.stroke_style = CanvasStyle::from_str(style);
    }
    pub fn set_stroke_paint(&mut self, style: CanvasStyle) {
        self.state.stroke_style = style;
    }
    pub fn set_line_width(&mut self, w: f32) {
        self.state.line_width = w;
    }
    pub fn set_line_dash(&mut self, mut segments: Vec<f32>) {
        if segments
            .iter()
            .any(|value| !value.is_finite() || *value < 0.0)
        {
            return;
        }
        if segments.len() % 2 == 1 {
            segments.extend_from_within(..);
        }
        self.state.line_dash = segments;
    }
    pub fn get_line_dash(&self) -> Vec<f32> {
        self.state.line_dash.clone()
    }
    pub fn set_line_dash_offset(&mut self, offset: f32) {
        if offset.is_finite() {
            self.state.line_dash_offset = offset;
        }
    }
    pub fn set_global_alpha(&mut self, a: f32) {
        self.state.global_alpha = a.clamp(0.0, 1.0);
    }
    pub fn set_font(&mut self, font: &str) {
        // Parse "14px monospace" style font shorthand
        let parts: Vec<&str> = font.trim().splitn(2, ' ').collect();
        if parts.len() == 2 {
            let size_str = parts[0].trim_end_matches("px");
            if let Ok(sz) = size_str.parse::<f32>() {
                self.state.font_size = sz;
            }
            self.state.font_family = parts[1].to_string();
        }
    }
    pub fn set_text_align(&mut self, align: &str) {
        self.state.text_align = match align {
            "center" => TextAlign::Center,
            "right" => TextAlign::Right,
            "end" => TextAlign::End,
            "start" => TextAlign::Start,
            _ => TextAlign::Left,
        };
    }
    pub fn set_text_baseline(&mut self, baseline: &str) {
        self.state.text_baseline = match baseline {
            "top" => TextBaseline::Top,
            "hanging" => TextBaseline::Hanging,
            "middle" => TextBaseline::Middle,
            "ideographic" => TextBaseline::Ideographic,
            "bottom" => TextBaseline::Bottom,
            _ => TextBaseline::Alphabetic,
        };
    }
    pub fn set_shadow_blur(&mut self, blur: f32) {
        self.state.shadow_blur = blur;
    }
    pub fn set_shadow_offset_x(&mut self, x: f32) {
        self.state.shadow_offset_x = x;
    }
    pub fn set_shadow_offset_y(&mut self, y: f32) {
        self.state.shadow_offset_y = y;
    }
    pub fn set_shadow_color(&mut self, color: &str) {
        self.state.shadow_color = CanvasStyle::from_str(color);
    }

    // ── Transform ─────────────────────────────────────────────────────────

    /// `ctx.setTransform(a, b, c, d, e, f)`
    pub fn set_transform(&mut self, a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) {
        self.state.transform = [a, b, c, d, e, f];
    }
    /// `ctx.resetTransform()`
    pub fn reset_transform(&mut self) {
        self.state.transform = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    }
    /// `ctx.translate(x, y)`
    pub fn translate(&mut self, x: f32, y: f32) {
        self.state.transform[4] += x;
        self.state.transform[5] += y;
    }
    /// `ctx.scale(sx, sy)`
    pub fn scale(&mut self, sx: f32, sy: f32) {
        self.state.transform[0] *= sx;
        self.state.transform[3] *= sy;
    }

    // ── Path API ──────────────────────────────────────────────────────────

    pub fn begin_path(&mut self) {
        self.current_path = Path2D::new();
    }
    pub fn close_path(&mut self) {
        self.current_path.close_path();
    }
    pub fn move_to(&mut self, x: f32, y: f32) {
        self.current_path.move_to(x, y);
    }
    pub fn line_to(&mut self, x: f32, y: f32) {
        self.current_path.line_to(x, y);
    }
    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.current_path.rect(x, y, w, h);
    }
    pub fn arc(&mut self, x: f32, y: f32, r: f32, start: f32, end: f32, ccw: bool) {
        self.current_path.arc(x, y, r, start, end, ccw);
    }
    pub fn quadratic_curve_to(&mut self, cpx: f32, cpy: f32, x: f32, y: f32) {
        self.current_path.quadratic_curve_to(cpx, cpy, x, y);
    }
    pub fn bezier_curve_to(&mut self, cp1x: f32, cp1y: f32, cp2x: f32, cp2y: f32, x: f32, y: f32) {
        self.current_path
            .bezier_curve_to(cp1x, cp1y, cp2x, cp2y, x, y);
    }
    pub fn ellipse(
        &mut self,
        x: f32,
        y: f32,
        rx: f32,
        ry: f32,
        rot: f32,
        start: f32,
        end: f32,
        ccw: bool,
    ) {
        self.current_path
            .ellipse(x, y, rx, ry, rot, start, end, ccw);
    }

    // ── Rectangle drawing ─────────────────────────────────────────────────

    /// `ctx.fillRect(x, y, w, h)`
    pub fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let style = self.state.fill_style.clone();
        let [_ta, _tb, _tc, _td, tx, ty] = self.state.transform;
        let x0 = (x + tx) as i32;
        let y0 = (y + ty) as i32;
        let x1 = (x + w + tx) as i32;
        let y1 = (y + h + ty) as i32;
        self.fill_rect_with_style(x0, y0, x1, y1, &style);
    }

    /// `ctx.clearRect(x, y, w, h)` — set pixels to transparent black.
    pub fn clear_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.mark_pixels_dirty();
        let [_ta, _tb, _tc, _td, tx, ty] = self.state.transform;
        let x0 = (x + tx) as i32;
        let y0 = (y + ty) as i32;
        let x1 = (x + w + tx) as i32;
        let y1 = (y + h + ty) as i32;
        for py in y0.max(0)..y1.min(self.height as i32) {
            for px in x0.max(0)..x1.min(self.width as i32) {
                let idx = ((py as u32 * self.width + px as u32) * 4) as usize;
                self.pixels[idx] = 0;
                self.pixels[idx + 1] = 0;
                self.pixels[idx + 2] = 0;
                self.pixels[idx + 3] = 0;
            }
        }
    }

    /// `ctx.strokeRect(x, y, w, h)` — draw rectangle outline.
    pub fn stroke_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let lw = self.state.line_width.max(1.0);
        let style = self.state.stroke_style.clone();
        let [_ta, _tb, _tc, _td, tx, ty] = self.state.transform;
        let x0 = x + tx;
        let y0 = y + ty;
        let x1 = x + w + tx;
        let y1 = y + h + ty;
        self.draw_line(x0, y0, x1, y0, lw, &style);
        self.draw_line(x1, y0, x1, y1, lw, &style);
        self.draw_line(x1, y1, x0, y1, lw, &style);
        self.draw_line(x0, y1, x0, y0, lw, &style);
    }

    // ── Fill / Stroke path ────────────────────────────────────────────────

    /// `ctx.fill()` — fill the current path.
    pub fn fill(&mut self) {
        let path = self.current_path.clone();
        self.fill_path(&path);
    }

    /// `ctx.stroke()` — stroke the current path.
    pub fn stroke(&mut self) {
        let path = self.current_path.clone();
        self.stroke_path(&path);
    }

    /// `ctx.fill(path)` — fill a `Path2D` object.
    pub fn fill_path(&mut self, path: &Path2D) {
        let style = self.state.fill_style.clone();
        let [_ta, _tb, _tc, _td, tx, ty] = self.state.transform;
        // Rasterise path ops — rect is the common case for editors
        for op in &path.ops {
            if let PathOp::Rect(x, y, w, h) = op {
                let x0 = (*x + tx) as i32;
                let y0 = (*y + ty) as i32;
                let x1 = (*x + *w + tx) as i32;
                let y1 = (*y + *h + ty) as i32;
                self.fill_rect_with_style(x0, y0, x1, y1, &style);
            }
        }
    }

    /// `ctx.stroke(path)` — stroke a `Path2D` object.
    pub fn stroke_path(&mut self, path: &Path2D) {
        let style = self.state.stroke_style.clone();
        let [_ta, _tb, _tc, _td, tx, ty] = self.state.transform;
        let lw = self.state.line_width.max(1.0);
        let mut cur_x = 0.0f32;
        let mut cur_y = 0.0f32;
        for op in &path.ops {
            match op {
                PathOp::MoveTo(x, y) => {
                    cur_x = *x;
                    cur_y = *y;
                }
                PathOp::LineTo(x, y) => {
                    self.draw_line(cur_x + tx, cur_y + ty, *x + tx, *y + ty, lw, &style);
                    cur_x = *x;
                    cur_y = *y;
                }
                PathOp::Rect(x, y, w, h) => {
                    let x0 = *x + tx;
                    let y0 = *y + ty;
                    let x1 = x0 + *w;
                    let y1 = y0 + *h;
                    self.draw_line(x0, y0, x1, y0, lw, &style);
                    self.draw_line(x1, y0, x1, y1, lw, &style);
                    self.draw_line(x1, y1, x0, y1, lw, &style);
                    self.draw_line(x0, y1, x0, y0, lw, &style);
                }
                _ => {}
            }
        }
    }

    // ── Text ──────────────────────────────────────────────────────────────

    /// `ctx.fillText(text, x, y[, maxWidth])` — draw filled text.
    /// Uses a simple bitmap glyph approximation; replace with fontdue/parley
    /// integration for production-quality text rendering.
    pub fn fill_text(&mut self, text: &str, x: f32, y: f32, _max_width: Option<f32>) {
        let style = self.state.fill_style.clone();
        let [_ta, _tb, _tc, _td, tx, ty] = self.state.transform;
        let char_w = (self.state.font_size * 0.6) as i32;
        let char_h = self.state.font_size as i32;
        let baseline_offset = match self.state.text_baseline {
            TextBaseline::Top => 0,
            TextBaseline::Middle => -char_h / 2,
            TextBaseline::Bottom => -char_h,
            _ => -(char_h as f32 * 0.8) as i32,
        };
        let mut cx = (x + tx) as i32;
        let cy = (y + ty) as i32 + baseline_offset;
        for _ in text.chars() {
            // Placeholder: draw a filled rectangle per character.
            // Real implementation hooks into fontdue/parley glyph cache.
            self.fill_rect_with_style(cx, cy, cx + char_w - 1, cy + char_h, &style);
            cx += char_w;
        }
    }

    /// `ctx.strokeText(text, x, y[, maxWidth])` — draw stroked text outline.
    pub fn stroke_text(&mut self, text: &str, x: f32, y: f32, max_width: Option<f32>) {
        // Delegate to fill_text with stroke style for now
        let saved = self.state.fill_style.clone();
        self.state.fill_style = self.state.stroke_style.clone();
        self.fill_text(text, x, y, max_width);
        self.state.fill_style = saved;
    }

    /// `ctx.measureText(text)` — estimate text metrics.
    pub fn measure_text(&self, text: &str) -> TextMetrics {
        let char_w = self.state.font_size * 0.6;
        let width = text.chars().count() as f32 * char_w;
        let ascent = self.state.font_size * 0.8;
        let descent = self.state.font_size * 0.2;
        TextMetrics {
            width,
            actual_bounding_box_ascent: ascent,
            actual_bounding_box_descent: descent,
            font_bounding_box_ascent: ascent,
            font_bounding_box_descent: descent,
        }
    }

    // ── ImageData ─────────────────────────────────────────────────────────

    /// `ctx.getImageData(sx, sy, sw, sh)` — extract a pixel region.
    pub fn get_image_data(&self, sx: u32, sy: u32, sw: u32, sh: u32) -> ImageData {
        let mut data = vec![0u8; (sw * sh * 4) as usize];
        for row in 0..sh {
            for col in 0..sw {
                let src_x = sx + col;
                let src_y = sy + row;
                if src_x < self.width && src_y < self.height {
                    let src = ((src_y * self.width + src_x) * 4) as usize;
                    let dst = ((row * sw + col) * 4) as usize;
                    data[dst..dst + 4].copy_from_slice(&self.pixels[src..src + 4]);
                }
            }
        }
        ImageData::from_bytes(data, sw, sh)
    }

    /// `ctx.putImageData(imageData, dx, dy)` — write pixels to the canvas.
    pub fn put_image_data(&mut self, image_data: &ImageData, dx: i32, dy: i32) {
        self.mark_pixels_dirty();
        for row in 0..image_data.height {
            for col in 0..image_data.width {
                let dst_x = dx + col as i32;
                let dst_y = dy + row as i32;
                if dst_x >= 0
                    && dst_y >= 0
                    && (dst_x as u32) < self.width
                    && (dst_y as u32) < self.height
                {
                    let src = ((row * image_data.width + col) * 4) as usize;
                    let dst = ((dst_y as u32 * self.width + dst_x as u32) * 4) as usize;
                    self.pixels[dst..dst + 4].copy_from_slice(&image_data.data[src..src + 4]);
                }
            }
        }
    }

    /// Draw an RGBA image source with nearest-neighbour sampling.
    ///
    /// This is the pixel backend for the 3, 5, and 9 argument `drawImage()`
    /// overloads. Source and destination rectangles are normalized like the
    /// HTML canvas algorithm: negative dimensions grow in the opposite
    /// direction without flipping the image.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_image_rgba(
        &mut self,
        source: &[u8],
        source_width: u32,
        source_height: u32,
        mut sx: f32,
        mut sy: f32,
        mut sw: f32,
        mut sh: f32,
        mut dx: f32,
        mut dy: f32,
        mut dw: f32,
        mut dh: f32,
    ) {
        self.mark_pixels_dirty();
        if source_width == 0
            || source_height == 0
            || source.len() < (source_width * source_height * 4) as usize
            || ![sx, sy, sw, sh, dx, dy, dw, dh]
                .into_iter()
                .all(f32::is_finite)
            || sw == 0.0
            || sh == 0.0
            || dw == 0.0
            || dh == 0.0
        {
            return;
        }
        if sw < 0.0 {
            sx += sw;
            sw = -sw;
        }
        if sh < 0.0 {
            sy += sh;
            sh = -sh;
        }
        if dw < 0.0 {
            dx += dw;
            dw = -dw;
        }
        if dh < 0.0 {
            dy += dh;
            dh = -dh;
        }

        let [_a, _b, _c, _d, tx, ty] = self.state.transform;
        let dst_x0 = (dx + tx).floor() as i32;
        let dst_y0 = (dy + ty).floor() as i32;
        let dst_x1 = (dx + dw + tx).ceil() as i32;
        let dst_y1 = (dy + dh + ty).ceil() as i32;
        for dst_y in dst_y0.max(0)..dst_y1.min(self.height as i32) {
            let v = ((dst_y as f32 + 0.5) - (dy + ty)) / dh;
            let source_y = (sy + v * sh).floor() as i32;
            if source_y < 0 || source_y >= source_height as i32 {
                continue;
            }
            for dst_x in dst_x0.max(0)..dst_x1.min(self.width as i32) {
                let u = ((dst_x as f32 + 0.5) - (dx + tx)) / dw;
                let source_x = (sx + u * sw).floor() as i32;
                if source_x < 0 || source_x >= source_width as i32 {
                    continue;
                }
                let source_index =
                    ((source_y as u32 * source_width + source_x as u32) * 4) as usize;
                let source_alpha =
                    source[source_index + 3] as f32 / 255.0 * self.state.global_alpha;
                self.blend_pixel(
                    dst_x as u32,
                    dst_y as u32,
                    source[source_index],
                    source[source_index + 1],
                    source[source_index + 2],
                    source_alpha.clamp(0.0, 1.0),
                );
            }
        }
    }

    /// `ctx.createImageData(sw, sh)` — create a blank `ImageData`.
    pub fn create_image_data(sw: u32, sh: u32) -> ImageData {
        ImageData::new(sw, sh)
    }

    /// Raw pixel buffer access — used by the renderer to upload as a texture.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Resize the canvas, clearing all content.
    pub fn resize(&mut self, width: u32, height: u32) {
        self.width = width;
        self.height = height;
        self.pixels = vec![0u8; (width * height * 4) as usize];
        self.published_pixels = None;
        self.mark_pixels_dirty();
    }

    // ── Internal helpers ──────────────────────────────────────────────────

    fn fill_rect_with_style(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, style: &CanvasStyle) {
        if matches!(style, CanvasStyle::UnsupportedPaint) {
            warn_unpaintable_paint_style();
            return;
        }
        if style.is_sampled_paint() {
            self.mark_pixels_dirty();
            let tx = self.state.transform[4];
            let ty = self.state.transform[5];
            let global_alpha = self.state.global_alpha;
            let w = self.width as i32;
            let h = self.height as i32;
            for py in y0.max(0)..y1.min(h) {
                for px in x0.max(0)..x1.min(w) {
                    let Some((r, g, b, a)) =
                        style.sample(px as f32 + 0.5 - tx, py as f32 + 0.5 - ty)
                    else {
                        continue;
                    };
                    let alpha = (a as f32 / 255.0 * global_alpha).clamp(0.0, 1.0);
                    if alpha > 0.0 {
                        self.blend_pixel(px as u32, py as u32, r, g, b, alpha);
                    }
                }
            }
            return;
        }
        let (r, g, b, a) = style.to_rgba();
        let alpha = (a as f32 / 255.0 * self.state.global_alpha).clamp(0.0, 1.0);
        self.fill_rect_pixels(x0, y0, x1, y1, r, g, b, alpha);
    }

    fn fill_rect_pixels(
        &mut self,
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        r: u8,
        g: u8,
        b: u8,
        alpha: f32,
    ) {
        self.mark_pixels_dirty();
        let w = self.width as i32;
        let h = self.height as i32;
        for py in y0.max(0)..y1.min(h) {
            for px in x0.max(0)..x1.min(w) {
                self.blend_pixel(px as u32, py as u32, r, g, b, alpha);
            }
        }
    }

    /// Alpha-composite a single pixel (Porter-Duff source-over).
    fn blend_pixel(&mut self, x: u32, y: u32, r: u8, g: u8, b: u8, src_alpha: f32) {
        let idx = ((y * self.width + x) * 4) as usize;
        if idx + 3 >= self.pixels.len() {
            return;
        }
        let dst_a = self.pixels[idx + 3] as f32 / 255.0;
        let out_a = src_alpha + dst_a * (1.0 - src_alpha);
        if out_a < f32::EPSILON {
            self.pixels[idx] = 0;
            self.pixels[idx + 1] = 0;
            self.pixels[idx + 2] = 0;
            self.pixels[idx + 3] = 0;
            return;
        }
        let blend = |src: u8, dst: u8| -> u8 {
            let s = src as f32 / 255.0;
            let d = dst as f32 / 255.0;
            ((s * src_alpha + d * dst_a * (1.0 - src_alpha)) / out_a * 255.0) as u8
        };
        self.pixels[idx] = blend(r, self.pixels[idx]);
        self.pixels[idx + 1] = blend(g, self.pixels[idx + 1]);
        self.pixels[idx + 2] = blend(b, self.pixels[idx + 2]);
        self.pixels[idx + 3] = (out_a * 255.0) as u8;
    }

    /// Bresenham line drawing with line width.
    fn draw_line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, lw: f32, style: &CanvasStyle) {
        let dx = (x1 - x0).abs();
        let dy = (y1 - y0).abs();
        let steps = dx.max(dy) as i32;
        if steps == 0 {
            return;
        }
        let half = (lw / 2.0) as i32;
        let pattern = self.state.line_dash.clone();
        let pattern_length: f32 = pattern.iter().sum();
        let segment_length = ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt();
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            if pattern_length > 0.0 {
                let mut position =
                    (segment_length * t + self.state.line_dash_offset).rem_euclid(pattern_length);
                let mut draw = true;
                for dash in &pattern {
                    if position < *dash {
                        break;
                    }
                    position -= *dash;
                    draw = !draw;
                }
                if !draw {
                    continue;
                }
            }
            let px = (x0 + t * (x1 - x0)) as i32;
            let py = (y0 + t * (y1 - y0)) as i32;
            self.fill_rect_with_style(px - half, py - half, px + half + 1, py + half + 1, style);
        }
    }
}

// ── Tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_rect_sets_pixels() {
        let mut ctx = CanvasRenderingContext2D::new(10, 10);
        ctx.set_fill_style("#ff0000");
        ctx.fill_rect(0.0, 0.0, 5.0, 5.0);
        let px = ctx.get_image_data(0, 0, 1, 1);
        assert_eq!(px.data[0], 255); // R
        assert_eq!(px.data[1], 0); // G
        assert_eq!(px.data[2], 0); // B
        assert_eq!(px.data[3], 255); // A
    }

    #[test]
    fn clear_rect_transparent() {
        let mut ctx = CanvasRenderingContext2D::new(10, 10);
        ctx.set_fill_style("#ffffff");
        ctx.fill_rect(0.0, 0.0, 10.0, 10.0);
        ctx.clear_rect(0.0, 0.0, 5.0, 5.0);
        let px = ctx.get_image_data(0, 0, 1, 1);
        assert_eq!(px.data[3], 0); // transparent
    }

    #[test]
    fn line_dash_state_and_rasterization() {
        let mut ctx = CanvasRenderingContext2D::new(12, 5);
        ctx.set_line_dash(vec![2.0]);
        assert_eq!(ctx.get_line_dash(), vec![2.0, 2.0]);
        ctx.begin_path();
        ctx.move_to(0.0, 2.0);
        ctx.line_to(10.0, 2.0);
        ctx.stroke();

        assert_eq!(ctx.get_image_data(0, 2, 1, 1).data[3], 255);
        assert_eq!(ctx.get_image_data(3, 2, 1, 1).data[3], 0);
        assert_eq!(ctx.get_image_data(5, 2, 1, 1).data[3], 255);
    }

    #[test]
    fn draw_image_crops_scales_and_applies_global_alpha() {
        let source = vec![
            255, 0, 0, 255, 0, 255, 0, 255, //
            0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let mut ctx = CanvasRenderingContext2D::new(4, 2);
        ctx.draw_image_rgba(&source, 2, 2, 0.0, 0.0, 1.0, 2.0, 0.0, 0.0, 2.0, 2.0);
        assert_eq!(ctx.get_image_data(0, 0, 1, 1).data, [255, 0, 0, 255]);
        assert_eq!(ctx.get_image_data(1, 1, 1, 1).data, [0, 0, 255, 255]);

        ctx.set_global_alpha(0.5);
        ctx.draw_image_rgba(&source, 2, 2, 1.0, 0.0, 1.0, 1.0, 2.0, 0.0, 2.0, 2.0);
        let green = ctx.get_image_data(2, 0, 1, 1);
        assert_eq!(&green.data[..3], &[0, 255, 0]);
        assert!((126..=128).contains(&green.data[3]));
    }

    #[test]
    fn color_parsing() {
        let c = CanvasStyle::from_str("#1e1e1e");
        assert!(matches!(c, CanvasStyle::Color(0x1e, 0x1e, 0x1e, 255)));
        let c2 = CanvasStyle::from_str("rgba(255,0,128,0.5)");
        let (r, g, b, a) = c2.to_rgba();
        assert_eq!(r, 255);
        assert_eq!(g, 0);
        assert_eq!(b, 128);
        assert!((a as f32 - 127.5).abs() < 2.0);
    }

    #[test]
    fn publish_reuses_snapshot_arc_until_pixels_dirtied() {
        let mut ctx = CanvasRenderingContext2D::new(4, 4);
        ctx.set_fill_style("#ff0000");
        ctx.fill_rect(0.0, 0.0, 4.0, 4.0);
        assert!(ctx.is_pixels_dirty());

        ctx.publish_to_surface(42);
        let first = surface_snapshot(42).expect("published");
        assert!(!ctx.is_pixels_dirty());
        assert_eq!(ctx.snapshot_revision(), first.revision);
        let first_id = first.pixels_id();

        // Style-only / path-only mutations must not force a new snapshot.
        ctx.set_fill_style("#00ff00");
        ctx.begin_path();
        ctx.rect(0.0, 0.0, 1.0, 1.0);
        assert!(!ctx.is_pixels_dirty());
        ctx.publish_to_surface(42);
        let second = surface_snapshot(42).expect("republished");
        assert_eq!(second.revision, first.revision);
        assert_eq!(second.pixels_id(), first_id);
        assert!(Arc::ptr_eq(&first.pixels, &second.pixels));

        ctx.fill_rect(0.0, 0.0, 1.0, 1.0);
        assert!(ctx.is_pixels_dirty());
        ctx.publish_to_surface(42);
        let third = surface_snapshot(42).expect("dirty publish");
        assert_ne!(third.revision, first.revision);
        assert_ne!(third.pixels_id(), first_id);

        ctx.resize(8, 8);
        assert!(ctx.is_pixels_dirty());
        ctx.publish_to_surface(42);
        let resized = surface_snapshot(42).expect("resize publish");
        assert_eq!(resized.width, 8);
        assert_eq!(resized.height, 8);
        assert_ne!(resized.pixels_id(), third.pixels_id());

        remove_surface(42);
    }

    #[test]
    fn measure_text_proportional() {
        let mut ctx = CanvasRenderingContext2D::new(100, 100);
        ctx.set_font("14px monospace");
        let m4 = ctx.measure_text("abcd");
        let m8 = ctx.measure_text("abcdefgh");
        assert!((m8.width - m4.width * 2.0).abs() < 1.0);
    }

    #[test]
    fn save_restore_state() {
        let mut ctx = CanvasRenderingContext2D::new(10, 10);
        ctx.set_fill_style("#ff0000");
        ctx.save();
        ctx.set_fill_style("#00ff00");
        ctx.restore();
        let (r, g, b, _) = ctx.state.fill_style.to_rgba();
        assert_eq!(r, 255);
        assert_eq!(g, 0);
        assert_eq!(b, 0);
    }

    fn red_blue_stops() -> Vec<CanvasColorStop> {
        vec![
            CanvasColorStop {
                offset: 0.0,
                color: (255, 0, 0, 255),
            },
            CanvasColorStop {
                offset: 1.0,
                color: (0, 0, 255, 255),
            },
        ]
    }

    #[test]
    fn linear_gradient_fill_and_stroke_paint_pixels() {
        let mut ctx = CanvasRenderingContext2D::new(8, 1);
        ctx.set_fill_paint(CanvasStyle::Gradient(CanvasGradientPaint::linear(
            0.0,
            0.0,
            8.0,
            0.0,
            red_blue_stops(),
        )));
        ctx.fill_rect(0.0, 0.0, 8.0, 1.0);
        let left = ctx.get_image_data(0, 0, 1, 1).data;
        let right = ctx.get_image_data(7, 0, 1, 1).data;
        assert!(
            left[0] > 200 && left[2] < 80,
            "start of linear gradient is red, got {left:?}"
        );
        assert!(
            right[2] > 200 && right[0] < 80,
            "end of linear gradient is blue, got {right:?}"
        );

        let mut stroke = CanvasRenderingContext2D::new(8, 3);
        stroke.set_stroke_paint(CanvasStyle::Gradient(CanvasGradientPaint::linear(
            0.0,
            0.0,
            8.0,
            0.0,
            red_blue_stops(),
        )));
        stroke.set_line_width(1.0);
        stroke.stroke_rect(0.0, 1.0, 8.0, 1.0);
        let stroke_left = stroke.get_image_data(0, 1, 1, 1).data;
        let stroke_right = stroke.get_image_data(7, 1, 1, 1).data;
        assert!(stroke_left[0] > 200 && stroke_left[3] > 0);
        assert!(stroke_right[2] > 200 && stroke_right[3] > 0);
    }

    #[test]
    fn radial_and_conic_gradients_paint_distinct_pixels() {
        let mut radial = CanvasRenderingContext2D::new(16, 16);
        radial.set_fill_paint(CanvasStyle::Gradient(CanvasGradientPaint::radial(
            8.0,
            8.0,
            0.0,
            8.0,
            8.0,
            8.0,
            red_blue_stops(),
        )));
        radial.fill_rect(0.0, 0.0, 16.0, 16.0);
        let center = radial.get_image_data(8, 8, 1, 1).data;
        let edge = radial.get_image_data(15, 8, 1, 1).data;
        assert!(
            center[0] > 200 && center[2] < 80,
            "radial center is red, got {center:?}"
        );
        assert!(
            edge[2] > 200 && edge[0] < 80,
            "radial edge is blue, got {edge:?}"
        );

        let mut conic = CanvasRenderingContext2D::new(16, 16);
        conic.set_fill_paint(CanvasStyle::Gradient(CanvasGradientPaint::conic(
            0.0,
            8.0,
            8.0,
            red_blue_stops(),
        )));
        conic.fill_rect(0.0, 0.0, 16.0, 16.0);
        let east = conic.get_image_data(15, 8, 1, 1).data;
        let west = conic.get_image_data(0, 8, 1, 1).data;
        assert!(
            east[0] > 200 && east[2] < 80,
            "conic east (angle 0) is red, got {east:?}"
        );
        assert!(
            west[2] > east[2] && west[0] < east[0],
            "conic west is bluer than east, east={east:?} west={west:?}"
        );
    }

    #[test]
    fn pattern_repetition_modes_paint_source_pixels() {
        let source = vec![255, 0, 0, 255, 0, 0, 255, 255];
        let mut repeat = CanvasRenderingContext2D::new(4, 2);
        repeat.set_fill_paint(CanvasStyle::Pattern(CanvasPatternPaint::new(
            source.clone(),
            2,
            1,
            PatternRepetition::Repeat,
        )));
        repeat.fill_rect(0.0, 0.0, 4.0, 2.0);
        assert_eq!(repeat.get_image_data(0, 0, 1, 1).data, [255, 0, 0, 255]);
        assert_eq!(repeat.get_image_data(1, 0, 1, 1).data, [0, 0, 255, 255]);
        assert_eq!(repeat.get_image_data(2, 1, 1, 1).data, [255, 0, 0, 255]);
        assert_eq!(repeat.get_image_data(3, 1, 1, 1).data, [0, 0, 255, 255]);

        let mut repeat_x = CanvasRenderingContext2D::new(4, 2);
        repeat_x.set_fill_paint(CanvasStyle::Pattern(CanvasPatternPaint::new(
            source.clone(),
            2,
            1,
            PatternRepetition::RepeatX,
        )));
        repeat_x.fill_rect(0.0, 0.0, 4.0, 2.0);
        assert_eq!(repeat_x.get_image_data(2, 0, 1, 1).data, [255, 0, 0, 255]);
        assert_eq!(repeat_x.get_image_data(0, 1, 1, 1).data, [0, 0, 0, 0]);

        let mut repeat_y = CanvasRenderingContext2D::new(4, 2);
        repeat_y.set_fill_paint(CanvasStyle::Pattern(CanvasPatternPaint::new(
            source.clone(),
            2,
            1,
            PatternRepetition::RepeatY,
        )));
        repeat_y.fill_rect(0.0, 0.0, 4.0, 2.0);
        assert_eq!(repeat_y.get_image_data(0, 1, 1, 1).data, [255, 0, 0, 255]);
        assert_eq!(repeat_y.get_image_data(2, 0, 1, 1).data, [0, 0, 0, 0]);

        let mut no_repeat = CanvasRenderingContext2D::new(4, 2);
        no_repeat.set_fill_paint(CanvasStyle::Pattern(CanvasPatternPaint::new(
            source,
            2,
            1,
            PatternRepetition::NoRepeat,
        )));
        no_repeat.fill_rect(0.0, 0.0, 4.0, 2.0);
        assert_eq!(no_repeat.get_image_data(1, 0, 1, 1).data, [0, 0, 255, 255]);
        assert_eq!(no_repeat.get_image_data(2, 0, 1, 1).data, [0, 0, 0, 0]);
        assert_eq!(no_repeat.get_image_data(0, 1, 1, 1).data, [0, 0, 0, 0]);
    }

    #[test]
    fn pattern_transform_and_unpaintable_style_warning() {
        let source = vec![255, 0, 0, 255, 0, 255, 0, 255];
        let mut ctx = CanvasRenderingContext2D::new(4, 1);
        ctx.set_fill_paint(CanvasStyle::Pattern(
            CanvasPatternPaint::new(source, 2, 1, PatternRepetition::Repeat)
                .with_transform([2.0, 0.0, 0.0, 1.0, 0.0, 0.0]),
        ));
        ctx.fill_rect(0.0, 0.0, 4.0, 1.0);
        assert_eq!(ctx.get_image_data(0, 0, 1, 1).data, [255, 0, 0, 255]);
        assert_eq!(ctx.get_image_data(1, 0, 1, 1).data, [255, 0, 0, 255]);
        assert_eq!(ctx.get_image_data(2, 0, 1, 1).data, [0, 255, 0, 255]);

        let _ = take_unpaintable_paint_warning();
        ctx.set_fill_style("#ffffff");
        ctx.fill_rect(0.0, 0.0, 4.0, 1.0);
        ctx.set_fill_paint(CanvasStyle::UnsupportedPaint);
        ctx.fill_rect(0.0, 0.0, 4.0, 1.0);
        assert_eq!(ctx.get_image_data(0, 0, 1, 1).data, [255, 255, 255, 255]);
        assert!(
            take_unpaintable_paint_warning(),
            "missing/unsupported paint sources must emit an explicit warning"
        );
        ctx.set_stroke_paint(CanvasStyle::UnsupportedPaint);
        ctx.stroke_rect(0.0, 0.0, 4.0, 1.0);
        assert_eq!(ctx.get_image_data(1, 0, 1, 1).data, [255, 255, 255, 255]);
    }

    #[test]
    fn empty_gradient_does_not_invent_pixels() {
        let _ = take_unpaintable_paint_warning();
        let mut ctx = CanvasRenderingContext2D::new(2, 2);
        ctx.set_fill_style("#00ff00");
        ctx.fill_rect(0.0, 0.0, 2.0, 2.0);
        ctx.set_fill_paint(CanvasStyle::Gradient(CanvasGradientPaint::linear(
            0.0,
            0.0,
            2.0,
            0.0,
            Vec::new(),
        )));
        ctx.fill_rect(0.0, 0.0, 2.0, 2.0);
        assert_eq!(ctx.get_image_data(0, 0, 1, 1).data, [0, 255, 0, 255]);
        assert!(
            !take_unpaintable_paint_warning(),
            "empty stops are transparent, not an unsupported-source warning"
        );
    }
}
