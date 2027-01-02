//! Surface roughness designations (GOST 2.309, GOST 2789): signs, composition, layout.
//!
//! The sign is drawn with a thin solid stroke: two legs at 60° from the apex (the apex points
//! to the surface) with the long leg `H = height_ratio * h` (`1.5..=3 * h`). Three forms are
//! supported: the general sign without a process method, the closed triangle in the base for
//! material removal, and the inscribed circle in the base for no material removal.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use mcadr_math::Vec2;

use crate::dimension::draw_leader_ending;
use crate::font::{FontFace, TextStyle};
use crate::leader::LeaderShelfSide;
use crate::pdf::{Geometry, Stroke};
use crate::sheet::{Align, DimensionStyle, DrawingElement, PlacedText, RoughnessStyle, SheetRect};

/// Shape of the roughness sign (GOST 2.309, cl. 2.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RoughnessShape {
    /// Material removal method is not specified (open check mark, 60°).
    #[default]
    General,
    /// Material must be removed (closed triangle in the base).
    MaterialRemoval,
    /// Material must not be removed (circle in the base).
    NoMaterialRemoval,
}

/// Roughness parameter of GOST 2789.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RoughnessParameter {
    #[default]
    Ra,
    Rz,
    Rmax,
    Sm,
    S,
    Tp,
}

impl RoughnessParameter {
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Ra => "Ra",
            Self::Rz => "Rz",
            Self::Rmax => "Rmax",
            Self::Sm => "Sm",
            Self::S => "S",
            Self::Tp => "Tp",
        }
    }
}

/// Conventional direction of irregularities (GOST 2.309, table 1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RoughnessDirection {
    #[default]
    None,
    /// `=` parallel.
    Parallel,
    /// `⊥` perpendicular.
    Perpendicular,
    /// `X` crossed.
    Cross,
    /// `M` arbitrary.
    Arbitrary,
    /// `C` circular.
    Circular,
    /// `R` radial.
    Radial,
    /// `P` pointlike.
    Pointlike,
}

/// One parameter line of a roughness designation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoughnessEntry {
    #[serde(default)]
    pub parameter: RoughnessParameter,
    /// Override the style-wide `show_ra_prefix` for this entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_prefix: Option<bool>,
    /// Value, e.g. `1,6`.
    pub value: String,
    /// Optional upper bound of a range, e.g. `0,8–1,6`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upper: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoughnessDesignation {
    #[serde(default)]
    pub shape: RoughnessShape,
    /// Parameter lines, drawn as separate rows above the shelf.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<RoughnessEntry>,
    /// Method of treatment, above the shelf.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub processing: Option<String>,
    /// Base length, below the shelf.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_length: Option<String>,
    #[serde(default)]
    pub direction: RoughnessDirection,
    /// Additional note, below the shelf.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Circle at the sign bend: roughness applies to the closed contour.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all_around: bool,
    /// Enclose the designation in parentheses (exceptions to overall roughness).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub parenthesized: bool,
}

impl RoughnessDesignation {
    /// Formatted parameter entry lines (drawn under the top bar of the sign, GOST 2.309).
    pub fn entry_lines(&self, style: RoughnessStyle) -> Vec<String> {
        let mut lines = Vec::with_capacity(self.entries.len());
        for entry in &self.entries {
            let value = entry.value.trim();
            let upper = entry.upper.as_deref().map(str::trim).filter(|v| !v.is_empty());
            let show_prefix = entry.show_prefix.unwrap_or(match entry.parameter {
                RoughnessParameter::Ra => style.show_ra_prefix,
                _ => true,
            });
            let prefix = if show_prefix { entry.parameter.symbol() } else { "" };
            let body = match (value.is_empty(), upper) {
                (true, Some(upper)) => format!("{prefix}{upper}"),
                (false, Some(upper)) => format!("{prefix}{value}–{upper}"),
                (false, None) => format!("{prefix}{value}"),
                (true, None) => prefix.to_owned(),
            };
            lines.push(body);
        }
        lines
    }

    /// Canonical display text of all parameter lines (for comparison and tree rows).
    pub fn parameter_lines(&self, style: RoughnessStyle) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(process) = &self.processing {
            let text = process.trim();
            if !text.is_empty() {
                lines.push(text.to_owned());
            }
        }
        lines.extend(self.entry_lines(style));
        lines
    }

    /// Canonical comparison key for norm-control and exception matching.
    pub fn semantic_key(&self) -> String {
        let mut key = String::new();
        key.push_str(match self.shape {
            RoughnessShape::General => "g|",
            RoughnessShape::MaterialRemoval => "m|",
            RoughnessShape::NoMaterialRemoval => "n|",
        });
        let default_style = RoughnessStyle::default();
        for line in self.parameter_lines(default_style) {
            key.push_str(&line.replace(' ', ""));
            key.push(';');
        }
        for (label, value) in [("p", &self.processing), ("l", &self.base_length), ("n", &self.note)] {
            if let Some(text) = value.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
                key.push_str(label);
                key.push(':');
                key.push_str(&text.replace(' ', ""));
                key.push(';');
            }
        }
        key.push_str("d|");
        key.push_str(&format!("{:?}|", self.direction));
        key.push_str(if self.all_around { "a|" } else { "-|" });
        key.push_str(if self.parenthesized { "(|" } else { ")|" });
        key
    }

    pub fn is_blank(&self) -> bool {
        self.processing.as_deref().is_none_or(|s| s.trim().is_empty())
            && self.base_length.as_deref().is_none_or(|s| s.trim().is_empty())
            && self.note.as_deref().is_none_or(|s| s.trim().is_empty())
            && self.entries.iter().all(|entry| entry.value.trim().is_empty() && entry.upper.as_deref().is_none_or(|s| s.trim().is_empty()))
            && self.direction == RoughnessDirection::None
    }
}

/// How the sign is mounted to its support.
#[derive(Clone, Debug, PartialEq)]
pub enum RoughnessMount {
    /// Apex touches the surface/contour directly; `normal` is the outward unit normal of the surface.
    Direct { apex: [f64; 2], normal: [f64; 2] },
    /// The sign stands on a horizontal shelf at `placement`, connected to each tip by a leader.
    Leader { tips: Vec<[f64; 2]>, shelf_side: LeaderShelfSide },
    /// Independent horizontal shelf at `placement`, no leader.
    Standalone,
}

/// Whether a direct sign on a surface with outward `normal` is readable without a leader.
///
/// GOST 2.309: the sign turns to the surface (horizontal, inclined or vertical from the left);
/// the right-hand vertical and downward surfaces use a leader shelf instead.
pub fn allows_direct_mount(normal: [f64; 2]) -> bool {
    let len = libm::hypot(normal[0], normal[1]);
    if !(len > 0.0 && len.is_finite()) {
        return false;
    }
    let (nx, ny) = (normal[0] / len, normal[1] / len);
    ny > 1e-6 || (ny.abs() <= 1e-6 && nx < 0.0)
}

/// Default shelf point for a sign moved onto a leader from `tip` from outward `normal`.
pub fn auto_leader_placement(tip: [f64; 2], normal: [f64; 2], style: RoughnessStyle, text_style: &TextStyle) -> [f64; 2] {
    let m = LocalMetrics::new(style, text_style, 1.0);
    let len = libm::hypot(normal[0], normal[1]);
    let (nx, ny) = if len > 0.0 && len.is_finite() { (normal[0] / len, normal[1] / len) } else { (1.0, 0.0) };
    let tangent = [-ny, nx];
    let along_normal = (m.big_h * 0.75).max(4.5);
    let along_tangent = (m.big_h * 1.1).max(6.0);
    [tip[0] + nx * along_normal + tangent[0] * along_tangent, tip[1] + ny * along_normal + tangent[1] * along_tangent]
}

/// Rendered geometry of one roughness designation in sheet millimetres.
#[derive(Clone)]
pub struct RoughnessLayout {
    pub strokes: Vec<Stroke<'static>>,
    pub texts: Vec<PlacedText>,
    pub bbox: SheetRect,
    /// Horizontal shelf endpoints `[left, right]` when a shelf was drawn.
    pub shelf: Option<[[f64; 2]; 2]>,
    /// Apex of the sign.
    pub apex: [f64; 2],
    /// Placement point actually used (shelf anchor / direct apex).
    pub placement: [f64; 2],
}

fn empty_layout(placement: [f64; 2]) -> RoughnessLayout {
    RoughnessLayout {
        strokes: Vec::new(),
        texts: Vec::new(),
        bbox: SheetRect { x: placement[0], y: placement[1], w: 0.0, h: 0.0 },
        shelf: None,
        apex: placement,
        placement,
    }
}

fn layout_bbox(strokes: &[Stroke<'_>], texts: &[PlacedText], fallback: [f64; 2]) -> SheetRect {
    let mut lo = [f64::INFINITY; 2];
    let mut hi = [f64::NEG_INFINITY; 2];
    let mut include = |point: [f64; 2]| {
        if point.iter().all(|value| value.is_finite()) {
            for axis in 0..2 {
                lo[axis] = lo[axis].min(point[axis]);
                hi[axis] = hi[axis].max(point[axis]);
            }
        }
    };
    for stroke in strokes {
        match stroke.geometry {
            Geometry::Line { from, to } => {
                include(from);
                include(to);
            }
            Geometry::Arc { center, radius_mm, .. } => {
                include([center[0] - radius_mm, center[1] - radius_mm]);
                include([center[0] + radius_mm, center[1] + radius_mm]);
            }
            Geometry::Triangle { points } => {
                for point in points {
                    include(point);
                }
            }
        }
    }
    for text in texts {
        let angle = if text.style.angle_deg.is_finite() { text.style.angle_deg.to_radians() } else { 0.0 };
        let (sin, cos) = libm::sincos(angle);
        let [ax, ay] = text.anchor;
        let w = text.width_mm;
        let h = text.style.height_mm;
        for [x, y] in [[0.0, 0.0], [w, 0.0], [w, h], [0.0, h]] {
            include([ax + x * cos - y * sin, ay + x * sin + y * cos]);
        }
    }
    if lo[0].is_finite() && hi[0].is_finite() && lo[1].is_finite() && hi[1].is_finite() {
        SheetRect { x: lo[0], y: lo[1], w: hi[0] - lo[0], h: hi[1] - lo[1] }
    } else {
        SheetRect { x: fallback[0], y: fallback[1], w: 0.0, h: 0.0 }
    }
}

fn line_stroke(element: DrawingElement, from: [f64; 2], to: [f64; 2], width_mm: f64) -> Stroke<'static> {
    Stroke { element, geometry: Geometry::Line { from, to }, width_mm, dash_mm: &[], dash_phase_mm: 0.0, round_caps: false }
}

fn arc_stroke(element: DrawingElement, center: [f64; 2], radius_mm: f64, width_mm: f64) -> Stroke<'static> {
    Stroke {
        element,
        geometry: Geometry::Arc { center, radius_mm, start_rad: 0.0, sweep_rad: std::f64::consts::TAU },
        width_mm,
        dash_mm: &[],
        dash_phase_mm: 0.0,
        round_caps: false,
    }
}

/// Direction-of-irregularities glyph (GOST 2.309, table 1) in a square box `[x, y]..[x+size, y+size]`.
pub fn direction_glyph_segments(direction: RoughnessDirection, origin: [f64; 2], size: f64) -> Vec<[[f64; 2]; 2]> {
    if !(size.is_finite() && size > 0.0) || !origin.iter().all(|v| v.is_finite()) {
        return Vec::new();
    }
    let [x, y] = origin;
    let p = |u: f64, v: f64| [x + u * size, y + v * size];
    match direction {
        RoughnessDirection::None => Vec::new(),
        RoughnessDirection::Parallel => vec![[p(0.1, 0.35), p(0.9, 0.35)], [p(0.1, 0.65), p(0.9, 0.65)]],
        RoughnessDirection::Perpendicular => vec![[p(0.1, 0.1), p(0.9, 0.1)], [p(0.5, 0.1), p(0.5, 0.9)]],
        RoughnessDirection::Cross => vec![[p(0.12, 0.12), p(0.88, 0.88)], [p(0.12, 0.88), p(0.88, 0.12)]],
        RoughnessDirection::Arbitrary => {
            vec![[p(0.1, 0.1), p(0.1, 0.9)], [p(0.1, 0.9), p(0.5, 0.35)], [p(0.5, 0.35), p(0.9, 0.9)], [p(0.9, 0.9), p(0.9, 0.1)]]
        }
        RoughnessDirection::Circular => {
            const SIDES: usize = 12;
            let c = p(0.5, 0.5);
            let r = 0.38 * size;
            let mut segs: Vec<[[f64; 2]; 2]> = (0..SIDES)
                .map(|i| {
                    let a0 = std::f64::consts::TAU * i as f64 / SIDES as f64;
                    let a1 = std::f64::consts::TAU * (i + 1) as f64 / SIDES as f64;
                    [[c[0] + r * libm::cos(a0), c[1] + r * libm::sin(a0)], [c[0] + r * libm::cos(a1), c[1] + r * libm::sin(a1)]]
                })
                .collect();
            segs.push([p(0.5, 0.5), p(0.85, 0.5)]);
            segs.push([p(0.72, 0.6), p(0.85, 0.5)]);
            segs.push([p(0.72, 0.4), p(0.85, 0.5)]);
            segs
        }
        RoughnessDirection::Radial => {
            let c = p(0.5, 0.5);
            let mut segs = Vec::new();
            for k in 0..4 {
                let a = std::f64::consts::FRAC_PI_2 * f64::from(k) + std::f64::consts::FRAC_PI_4;
                let r = 0.4 * size;
                segs.push([c, [c[0] + r * libm::cos(a), c[1] + r * libm::sin(a)]]);
            }
            segs
        }
        RoughnessDirection::Pointlike => {
            let c = p(0.5, 0.5);
            let r = 0.14 * size;
            let mut segs = Vec::new();
            for k in 0..6 {
                let a0 = std::f64::consts::TAU * f64::from(k) / 6.0;
                let a1 = std::f64::consts::TAU * f64::from(k + 1) / 6.0;
                segs.push([[c[0] + r * libm::cos(a0), c[1] + r * libm::sin(a0)], [c[0] + r * libm::cos(a1), c[1] + r * libm::sin(a1)]]);
            }
            segs
        }
    }
}

struct LocalMetrics {
    scale: f64,
    h: f64,
    big_h: f64,
    text_h: f64,
    gap: f64,
    spacing: f64,
    padding: f64,
}

impl LocalMetrics {
    fn new(style: RoughnessStyle, text_style: &TextStyle, scale: f64) -> Self {
        let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        let factor = if style.text_height_factor.is_finite() && style.text_height_factor > 0.0 { style.text_height_factor } else { 1.0 };
        let text_h = (text_style.height_mm * factor * scale).max(0.1);
        let ratio = if style.height_ratio.is_finite() { style.height_ratio.clamp(1.5, 3.0) } else { 2.0 };
        let gap = if style.shelf_gap_mm.is_finite() { style.shelf_gap_mm.max(0.0) } else { 0.8 };
        let spacing = if style.line_spacing_factor.is_finite() && style.line_spacing_factor > 1.0 { style.line_spacing_factor } else { 1.35 };
        let padding = if style.shelf_padding_mm.is_finite() { style.shelf_padding_mm.max(0.0) } else { 1.5 };
        Self { scale, h: text_h, big_h: text_h * ratio, text_h, gap, spacing, padding }
    }

    fn short_x(&self) -> f64 {
        self.h / 3.0_f64.sqrt()
    }

    fn long_x(&self) -> f64 {
        self.big_h / 3.0_f64.sqrt()
    }
}

struct SignGeometry {
    top: [f64; 2],
    segments: Vec<[[f64; 2]; 2]>,
    inscribed: Option<([f64; 2], f64)>,
}

fn sign_points(apex: [f64; 2], m: &LocalMetrics, shape: RoughnessShape) -> SignGeometry {
    let sx = m.short_x();
    let lx = m.long_x();
    let local = |x: f64, y: f64| [apex[0] + x, apex[1] + y];
    let a = local(0.0, 0.0);
    let c = local(-sx, m.h);
    let b = local(lx, m.big_h);
    let mut segments = vec![[a, c], [a, b]];
    let mut inscribed = None;
    match shape {
        RoughnessShape::General => {}
        RoughnessShape::MaterialRemoval => {
            // A horizontal line closes the equilateral triangle at the base.
            let d = local(sx, m.h);
            segments.push([c, d]);
        }
        RoughnessShape::NoMaterialRemoval => {
            // Circle inscribed into the 60° base angle, tangent to both legs.
            let r = 0.25 * m.h;
            let center = local(0.0, 2.0 * r);
            inscribed = Some((center, r));
        }
    }
    SignGeometry { top: b, segments, inscribed }
}

fn sign_strokes(
    designation: &RoughnessDesignation,
    style: RoughnessStyle,
    apex: [f64; 2],
    m: &LocalMetrics,
    width_mm: f64,
    strokes: &mut Vec<Stroke<'static>>,
) -> [f64; 2] {
    let element = style.sign_element;
    let geometry = sign_points(apex, m, designation.shape);
    for [from, to] in geometry.segments {
        strokes.push(line_stroke(element, from, to, width_mm));
    }
    if let Some((center, radius)) = geometry.inscribed {
        strokes.push(arc_stroke(element, center, radius, width_mm));
    }
    if designation.all_around {
        let diameter = if style.all_around_diameter_mm.is_finite() { style.all_around_diameter_mm.clamp(4.0, 5.0) } else { 4.5 };
        strokes.push(arc_stroke(element, geometry.top, diameter * 0.5 * m.scale, width_mm));
    }
    geometry.top
}

fn text_style_for(base: &TextStyle, text_h: f64) -> TextStyle {
    TextStyle { height_mm: text_h, angle_deg: 0.0, ..base.clone() }
}

fn push_text(element: DrawingElement, text: &str, anchor: [f64; 2], base: &TextStyle, text_h: f64, face: &FontFace, texts: &mut Vec<PlacedText>) {
    let style = text_style_for(base, text_h);
    let width_mm = face.measure_width_mm(text, text_h, style.width_factor);
    texts.push(PlacedText { element, text: text.to_owned(), anchor, width_mm, style, align: Align::Left, compressed: false });
}

/// Lay out one roughness designation on a sheet.
///
/// `placement` is the shelf anchor for [`RoughnessMount::Leader`] and the apex for
/// [`RoughnessMount::Direct`] / [`RoughnessMount::Standalone`]. `scale` multiplies the sign/text
/// (overall roughness uses the style's 1.5× factor).
#[allow(clippy::too_many_arguments)]
pub fn layout_roughness(
    designation: &RoughnessDesignation,
    style: RoughnessStyle,
    dim_style: DimensionStyle,
    placement: [f64; 2],
    mount: RoughnessMount,
    width_mm: f64,
    text_style: &TextStyle,
    face: &FontFace,
    scale: f64,
) -> RoughnessLayout {
    let valid = match &mount {
        RoughnessMount::Direct { apex, normal } => {
            apex.iter().all(|v| v.is_finite()) && normal.iter().all(|v| v.is_finite()) && (normal[0] != 0.0 || normal[1] != 0.0)
        }
        RoughnessMount::Leader { tips, .. } => {
            placement.iter().all(|v| v.is_finite()) && !tips.is_empty() && tips.iter().flatten().all(|v| v.is_finite())
        }
        RoughnessMount::Standalone => placement.iter().all(|v| v.is_finite()),
    };
    if !valid {
        return empty_layout(placement);
    }
    let mut m = LocalMetrics::new(style, text_style, scale);
    let processing_line = designation.processing.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let param_lines: Vec<String> = designation.entry_lines(style).into_iter().filter(|line| !line.is_empty()).collect();
    let mut below_lines: Vec<String> = Vec::new();
    if let Some(base_length) = designation.base_length.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
        below_lines.push(base_length.to_owned());
    }
    if let Some(note) = designation.note.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
        below_lines.push(note.to_owned());
    }
    let spacing = m.spacing * m.text_h;
    if param_lines.len() > 1 {
        let needed = m.gap + m.text_h + (param_lines.len() - 1) as f64 * spacing + m.gap;
        m.big_h = m.big_h.max(needed);
    }
    let tstyle = text_style_for(text_style, m.text_h);
    let measure = |line: &str| face.measure_width_mm(line, m.text_h, tstyle.width_factor);
    let above_width = processing_line.map(measure).unwrap_or(0.0).max(param_lines.iter().map(|line| measure(line)).fold(0.0, f64::max));
    let below_width = below_lines.iter().map(|line| measure(line)).fold(0.0, f64::max);
    let dir_size = if designation.direction != RoughnessDirection::None { m.text_h } else { 0.0 };
    let dir_gap = if dir_size > 0.0 { 0.5 * m.text_h } else { 0.0 };
    let content_width = above_width.max(below_width) + dir_size + dir_gap;
    let paren = designation.parenthesized;
    let paren_width = if paren { measure("(") + 0.3 * m.text_h } else { 0.0 };
    let sx = m.short_x();
    let lx = m.long_x();
    let has_content = processing_line.is_some() || !param_lines.is_empty() || !below_lines.is_empty() || dir_size > 0.0;
    let min_shelf = if style.min_shelf_length_mm.is_finite() { style.min_shelf_length_mm.max(0.0) } else { 0.0 };

    let overrun = 0.5 * m.h;
    let shelf_mode = matches!(mount, RoughnessMount::Leader { .. } | RoughnessMount::Standalone);
    let has_bottom_shelf = shelf_mode;
    let block_width = m.padding + content_width + m.padding;
    let mut rotation_deg = 0.0;
    let mut leader_knees: Vec<([f64; 2], [f64; 2])> = Vec::new();
    let (apex, shelf_left, shelf_right, shelf_y, bottom_y, text_left, glyph_x, top_bar_drawn);
    match mount {
        RoughnessMount::Direct { apex: support, normal } => {
            let nlen = libm::hypot(normal[0], normal[1]);
            let (nx, ny) = (normal[0] / nlen, normal[1] / nlen);
            rotation_deg = if nx.abs() <= 1e-9 {
                if ny >= 0.0 { 0.0 } else { 180.0 }
            } else if ny.abs() <= 1e-9 {
                if nx < 0.0 { 90.0 } else { -90.0 }
            } else {
                libm::atan2(-nx, ny).to_degrees()
            };
            apex = support;
            let top_start = apex[0] + lx;
            let width = if has_content || paren { block_width.max(min_shelf) } else { 0.0 };
            shelf_left = top_start;
            shelf_right = top_start + width;
            shelf_y = apex[1] + m.big_h;
            bottom_y = apex[1];
            glyph_x = top_start + m.padding;
            text_left = glyph_x + dir_size + dir_gap;
            top_bar_drawn = has_content || paren;
        }
        RoughnessMount::Leader { tips, shelf_side } => {
            let total = overrun + lx + block_width.max(min_shelf);
            let mean_x = tips.iter().map(|tip| tip[0]).sum::<f64>() / tips.len() as f64;
            let dir = match shelf_side {
                LeaderShelfSide::Left => -1.0,
                LeaderShelfSide::Right => 1.0,
                LeaderShelfSide::Auto => {
                    if mean_x <= placement[0] {
                        1.0
                    } else {
                        -1.0
                    }
                }
            };
            let (mut left, mut right) = if dir > 0.0 { (placement[0], placement[0] + total) } else { (placement[0] - total, placement[0]) };
            let target_deg = if dim_style.leader_angle_deg > 30.0 && dim_style.leader_angle_deg < 90.0 { dim_style.leader_angle_deg } else { 45.0 };
            let max_run_factor = 1.0 / libm::tan(30.0_f64.to_radians()) * (1.0 - 1e-6);
            let target_run_factor = 1.0 / libm::tan(target_deg.to_radians());
            let mut knees = Vec::with_capacity(tips.len());
            for &tip in &tips {
                let edge = match shelf_side {
                    LeaderShelfSide::Left | LeaderShelfSide::Right => placement[0],
                    LeaderShelfSide::Auto => {
                        if (tip[0] - left).abs() <= (tip[0] - right).abs() {
                            left
                        } else {
                            right
                        }
                    }
                };
                let dy = placement[1] - tip[1];
                let mut knee_x = edge;
                if dy.abs() > 0.0 {
                    let dx = edge - tip[0];
                    let max_run = dy.abs() * max_run_factor;
                    if dx.abs() >= max_run {
                        let sign = if dx != 0.0 { dx.signum() } else { dir };
                        knee_x = tip[0] + sign * dy.abs() * target_run_factor;
                    }
                }
                knees.push([knee_x, placement[1]]);
                leader_knees.push((tip, [knee_x, placement[1]]));
            }
            if let Some(min_knee) = knees.iter().map(|knee| knee[0]).reduce(f64::min) {
                let max_knee = knees.iter().map(|knee| knee[0]).fold(f64::NEG_INFINITY, f64::max);
                if dir > 0.0 {
                    left = left.min(min_knee);
                    right = right.max(max_knee).max(left + total);
                } else {
                    right = right.max(max_knee);
                    left = left.min(min_knee).min(right - total);
                }
            }
            shelf_left = left;
            shelf_right = right;
            shelf_y = placement[1];
            bottom_y = placement[1];
            apex = [shelf_left + overrun, shelf_y];
            let top_start = apex[0] + lx;
            glyph_x = top_start + m.padding;
            text_left = glyph_x + dir_size + dir_gap;
            top_bar_drawn = true;
        }
        RoughnessMount::Standalone => {
            let total = overrun + lx + block_width.max(min_shelf);
            shelf_left = placement[0];
            shelf_right = placement[0] + total;
            shelf_y = placement[1];
            bottom_y = placement[1];
            apex = [shelf_left + overrun, shelf_y];
            let top_start = apex[0] + lx;
            glyph_x = top_start + m.padding;
            text_left = glyph_x + dir_size + dir_gap;
            top_bar_drawn = true;
        }
    }
    let top_start = apex[0] + lx;
    let shelf_top_y = apex[1] + m.big_h;

    let mut strokes = Vec::new();
    for (tip, knee) in &leader_knees {
        let dx = knee[0] - tip[0];
        let dy = knee[1] - tip[1];
        let len = libm::hypot(dx, dy);
        if len > 0.0 {
            let ray = [dx / len, dy / len];
            let drawn = draw_leader_ending(&mut strokes, *tip, ray, style.leader_ending, dim_style, dim_style.dot_diameter(), width_mm);
            if drawn.line_start != *knee {
                strokes.push(line_stroke(DrawingElement::DimensionLine, drawn.line_start, *knee, width_mm));
            }
        } else {
            let drawn = draw_leader_ending(&mut strokes, *tip, [0.0, 1.0], style.leader_ending, dim_style, dim_style.dot_diameter(), width_mm);
            let _ = drawn;
        }
    }
    // The leader / standalone shelf under the designation.
    let shelf = has_bottom_shelf.then_some([[shelf_left, shelf_y], [shelf_right, shelf_y]]);
    if has_bottom_shelf && shelf_right > shelf_left {
        strokes.push(line_stroke(style.sign_element, [shelf_left, shelf_y], [shelf_right, shelf_y], width_mm));
    }
    // GOST 2.309: the sign's own shelf (the top bar of the check mark) runs rightwards from
    // the top of the long leg, above the text. Direct signs rotate around the apex so it stays
    // parallel to the surface.
    let top_bar = top_bar_drawn.then_some([[top_start, shelf_top_y], [shelf_right, shelf_top_y]]);
    if top_bar_drawn && shelf_right > top_start {
        strokes.push(line_stroke(style.sign_element, [top_start, shelf_top_y], [shelf_right, shelf_top_y], width_mm));
    }
    sign_strokes(designation, style, apex, &m, width_mm, &mut strokes);

    let first_above_baseline = shelf_top_y - m.gap - m.text_h;
    if dir_size > 0.0 {
        for [from, to] in direction_glyph_segments(designation.direction, [glyph_x, first_above_baseline], dir_size) {
            strokes.push(line_stroke(style.sign_element, from, to, width_mm));
        }
    }
    let mut texts = Vec::new();
    // GOST 2.309: method of treatment sits above the sign's top bar; parameters sit below it.
    if let Some(process) = processing_line {
        push_text(style.text_element, process, [text_left, shelf_top_y + m.gap], text_style, m.text_h, face, &mut texts);
    }
    let mut baseline = first_above_baseline;
    for line in &param_lines {
        push_text(style.text_element, line, [text_left, baseline], text_style, m.text_h, face, &mut texts);
        baseline -= spacing;
    }
    let mut below_baseline = bottom_y - m.gap - m.text_h;
    for line in &below_lines {
        push_text(style.text_element, line, [text_left, below_baseline], text_style, m.text_h, face, &mut texts);
        below_baseline -= spacing;
    }
    if paren {
        let sign_left = apex[0] - sx;
        push_text(style.text_element, "(", [sign_left - paren_width, first_above_baseline], text_style, m.text_h, face, &mut texts);
        push_text(style.text_element, ")", [shelf_right + 0.1 * m.text_h, first_above_baseline], text_style, m.text_h, face, &mut texts);
    }
    let mut layout =
        RoughnessLayout { strokes, texts, bbox: SheetRect { x: 0.0, y: 0.0, w: 0.0, h: 0.0 }, shelf: shelf.or(top_bar), apex, placement };
    if rotation_deg != 0.0 {
        rotate_roughness_layout(&mut layout, apex, rotation_deg);
    }
    layout.bbox = layout_bbox(&layout.strokes, &layout.texts, apex);
    layout
}

fn rotate_point(point: [f64; 2], pivot: [f64; 2], sin: f64, cos: f64) -> [f64; 2] {
    let dx = point[0] - pivot[0];
    let dy = point[1] - pivot[1];
    [pivot[0] + dx * cos - dy * sin, pivot[1] + dx * sin + dy * cos]
}

fn rotate_roughness_layout(layout: &mut RoughnessLayout, pivot: [f64; 2], angle_deg: f64) {
    let (sin, cos) = libm::sincos(angle_deg.to_radians());
    for stroke in &mut layout.strokes {
        match &mut stroke.geometry {
            Geometry::Line { from, to } => {
                *from = rotate_point(*from, pivot, sin, cos);
                *to = rotate_point(*to, pivot, sin, cos);
            }
            Geometry::Arc { center, start_rad, .. } => {
                *center = rotate_point(*center, pivot, sin, cos);
                *start_rad += angle_deg.to_radians();
            }
            Geometry::Triangle { points } => {
                for point in points {
                    *point = rotate_point(*point, pivot, sin, cos);
                }
            }
        }
    }
    for text in &mut layout.texts {
        text.anchor = rotate_point(text.anchor, pivot, sin, cos);
        text.style.angle_deg += angle_deg;
    }
    if let Some(shelf) = &mut layout.shelf {
        for point in shelf {
            *point = rotate_point(*point, pivot, sin, cos);
        }
    }
}

/// Shift a laid-out designation by a sheet-space delta.
pub fn translate_roughness(mut layout: RoughnessLayout, delta: [f64; 2]) -> RoughnessLayout {
    if !delta.iter().all(|v| v.is_finite()) {
        return layout;
    }
    for stroke in &mut layout.strokes {
        match &mut stroke.geometry {
            Geometry::Line { from, to } => {
                from[0] += delta[0];
                from[1] += delta[1];
                to[0] += delta[0];
                to[1] += delta[1];
            }
            Geometry::Arc { center, .. } => {
                center[0] += delta[0];
                center[1] += delta[1];
            }
            Geometry::Triangle { points } => {
                for point in points {
                    point[0] += delta[0];
                    point[1] += delta[1];
                }
            }
        }
    }
    for text in &mut layout.texts {
        text.anchor[0] += delta[0];
        text.anchor[1] += delta[1];
    }
    layout.bbox.x += delta[0];
    layout.bbox.y += delta[1];
    if let Some(shelf) = &mut layout.shelf {
        for point in shelf {
            point[0] += delta[0];
            point[1] += delta[1];
        }
    }
    layout.apex[0] += delta[0];
    layout.apex[1] += delta[1];
    layout.placement[0] += delta[0];
    layout.placement[1] += delta[1];
    layout
}

/// Lay out a designation centred inside `rect` (used for the hole table roughness column).
#[allow(clippy::too_many_arguments)]
pub fn layout_roughness_centered(
    designation: &RoughnessDesignation,
    style: RoughnessStyle,
    dim_style: DimensionStyle,
    rect: SheetRect,
    width_mm: f64,
    text_style: &TextStyle,
    face: &FontFace,
) -> RoughnessLayout {
    let probe = layout_roughness(
        designation,
        style,
        dim_style,
        [0.0, 0.0],
        RoughnessMount::Direct { apex: [0.0, 0.0], normal: [0.0, 1.0] },
        width_mm,
        text_style,
        face,
        1.0,
    );
    let pad = 0.5;
    let avail_w = (rect.w - 2.0 * pad).max(0.1);
    let avail_h = (rect.h - 2.0 * pad).max(0.1);
    let mut scale = 1.0_f64;
    if probe.bbox.h > 0.0 {
        scale = scale.min((avail_h / probe.bbox.h).max(0.1));
    }
    if probe.bbox.w > 0.0 {
        scale = scale.min((avail_w / probe.bbox.w).max(0.1));
    }
    // Keep the table sign readable but within the cell.
    let scale = scale.clamp(0.15, 0.9);
    let laid = layout_roughness(
        designation,
        style,
        dim_style,
        [0.0, 0.0],
        RoughnessMount::Direct { apex: [0.0, 0.0], normal: [0.0, 1.0] },
        width_mm,
        text_style,
        face,
        scale,
    );
    let dx = rect.x + rect.w * 0.5 - (laid.bbox.x + laid.bbox.w * 0.5);
    let dy = rect.y + rect.h * 0.5 - (laid.bbox.y + laid.bbox.h * 0.5);
    translate_roughness(laid, [dx, dy])
}

/// Utility for the model: nearest point on a polyline boundary, used to attach an area sign.
pub fn nearest_point_on_polyline(points: &[[f64; 2]], target: [f64; 2]) -> Option<[f64; 2]> {
    if points.is_empty() || points.iter().flatten().any(|v| !v.is_finite()) || !target.iter().all(|v| v.is_finite()) {
        return None;
    }
    let mut best: Option<(f64, [f64; 2])> = None;
    let consider = |a: [f64; 2], b: [f64; 2], best: &mut Option<(f64, [f64; 2])>| {
        let (vx, vy) = (b[0] - a[0], b[1] - a[1]);
        let len2 = vx * vx + vy * vy;
        let t = if len2 > 0.0 { (((target[0] - a[0]) * vx + (target[1] - a[1]) * vy) / len2).clamp(0.0, 1.0) } else { 0.0 };
        let point = [a[0] + vx * t, a[1] + vy * t];
        let distance = libm::hypot(point[0] - target[0], point[1] - target[1]);
        if best.as_ref().is_none_or(|(current, _)| distance < *current) {
            *best = Some((distance, point));
        }
    };
    if points.len() == 1 {
        return Some(points[0]);
    }
    let closed = points.len() >= 3;
    for pair in points.windows(2) {
        consider(pair[0], pair[1], &mut best);
    }
    if closed {
        consider(points[points.len() - 1], points[0], &mut best);
    }
    best.map(|(_, p)| p)
}

/// Exact check that two points coincide within floating arithmetic's own rounding (no epsilon).
pub fn same_point(a: [f64; 2], b: [f64; 2]) -> bool {
    let pa = Vec2::new(a[0], a[1]);
    let pb = Vec2::new(b[0], b[1]);
    pa.x == pb.x && pa.y == pb.y
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::font::FontStore;
    use crate::sheet::RoughnessStyle;

    fn face() -> (FontStore, FontFace) {
        let store = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let style = TextStyle::gost(3.5);
        let face = store.resolve_style(&style).unwrap().clone();
        (store, face)
    }

    fn designation(shape: RoughnessShape, value: &str) -> RoughnessDesignation {
        RoughnessDesignation {
            shape,
            entries: vec![RoughnessEntry { parameter: RoughnessParameter::Ra, show_prefix: None, value: value.into(), upper: None }],
            ..Default::default()
        }
    }

    fn lines(layout: &RoughnessLayout) -> Vec<[[f64; 2]; 2]> {
        layout
            .strokes
            .iter()
            .filter_map(|s| match s.geometry {
                Geometry::Line { from, to } => Some([from, to]),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn three_sign_forms_have_expected_base_geometry() {
        let (_store, face) = face();
        let style = RoughnessStyle::default();
        let text_style = TextStyle::gost(3.5);
        let dim = DimensionStyle::default();
        let general = RoughnessDesignation { shape: RoughnessShape::General, ..Default::default() };
        let lay = |d: &RoughnessDesignation| {
            layout_roughness(
                d,
                style,
                dim,
                [0.0, 0.0],
                RoughnessMount::Direct { apex: [10.0, 20.0], normal: [0.0, 1.0] },
                0.35,
                &text_style,
                &face,
                1.0,
            )
        };
        let g = lay(&general);
        let segs = lines(&g);
        assert_eq!(segs.iter().filter(|[a, b]| a == b).count(), 0);
        let apex = [10.0, 20.0];
        let h = 3.5;
        let big = 2.0 * h;
        let sx = h / 3.0_f64.sqrt();
        let lx = big / 3.0_f64.sqrt();
        // Short leg left/up, long leg right/up, 60° between them.
        let short = [apex[0] - sx, apex[1] + h];
        let long = [apex[0] + lx, apex[1] + big];
        assert!(segs.iter().any(|[a, b]| a == &apex && b == &short));
        assert!(segs.iter().any(|[a, b]| a == &apex && b == &long));
        let dot = |a: [f64; 2], b: [f64; 2]| a[0] * b[0] + a[1] * b[1];
        let n = |a: [f64; 2]| libm::hypot(a[0], a[1]);
        let cos_angle = dot([-sx, h], [lx, big]) / (n([-sx, h]) * n([lx, big]));
        assert!((cos_angle - 0.5).abs() < 1e-12, "angle must be 60°, cos={cos_angle}");
        assert!(style.height_ratio >= 1.5 && style.height_ratio <= 3.0);

        // Material removal closes the triangle at the base (one extra horizontal segment).
        let removal = lay(&RoughnessDesignation { shape: RoughnessShape::MaterialRemoval, ..Default::default() });
        let rsegs = lines(&removal);
        assert_eq!(rsegs.len(), 3);
        let horizontal = rsegs.iter().find(|[a, b]| (a[1] - b[1]).abs() < 1e-12).expect("triangle base");
        assert!((horizontal[0][1] - (apex[1] + h)).abs() < 1e-12);

        // No material removal adds the inscribed circle.
        let no_removal = lay(&RoughnessDesignation { shape: RoughnessShape::NoMaterialRemoval, ..Default::default() });
        assert!(no_removal.strokes.iter().any(|s| matches!(s.geometry, Geometry::Arc { radius_mm, .. } if (radius_mm - 0.25 * h).abs() < 1e-12)));
    }

    #[test]
    fn composition_builds_parameters_ranges_processing_base_and_direction() {
        let (_store, face) = face();
        let style = RoughnessStyle::default();
        let text_style = TextStyle::gost(3.5);
        let dim = DimensionStyle::default();
        let d = RoughnessDesignation {
            shape: RoughnessShape::MaterialRemoval,
            entries: vec![
                RoughnessEntry { parameter: RoughnessParameter::Ra, show_prefix: None, value: "0,8".into(), upper: Some("1,6".into()) },
                RoughnessEntry { parameter: RoughnessParameter::Rz, show_prefix: None, value: "20".into(), upper: None },
            ],
            processing: Some("Точить".into()),
            base_length: Some("l = 0,8".into()),
            direction: RoughnessDirection::Perpendicular,
            note: Some("Примечание".into()),
            all_around: true,
            parenthesized: false,
        };
        let layout = layout_roughness(&d, style, dim, [20.0, 40.0], RoughnessMount::Standalone, 0.35, &text_style, &face, 1.0);
        let texts: Vec<&str> = layout.texts.iter().map(|t| t.text.as_str()).collect();
        assert!(texts.contains(&"Ra0,8–1,6"), "{texts:?}");
        assert!(texts.contains(&"Rz20"), "{texts:?}");
        assert!(texts.contains(&"Точить"), "{texts:?}");
        assert!(texts.contains(&"l = 0,8"), "{texts:?}");
        assert!(texts.contains(&"Примечание"), "{texts:?}");
        // Direction glyph adds strokes in addition to sign and shelf.
        let dir_count = direction_glyph_segments(RoughnessDirection::Perpendicular, [0.0, 0.0], 3.5).len();
        assert_eq!(dir_count, 2);
        // All-around circle of 4..5 mm diameter in the bend.
        let d_all = RoughnessStyle { all_around_diameter_mm: 4.5, ..style };
        let layout = layout_roughness(&d, d_all, dim, [20.0, 40.0], RoughnessMount::Standalone, 0.35, &text_style, &face, 1.0);
        assert!(layout.strokes.iter().any(|s| matches!(s.geometry, Geometry::Arc { radius_mm, .. } if (radius_mm - 2.25).abs() < 1e-12)));
    }

    #[test]
    fn ra_prefix_is_configurable_and_multiple_lines_stack() {
        let (_store, face) = face();
        let style = RoughnessStyle { show_ra_prefix: false, ..RoughnessStyle::default() };
        let text_style = TextStyle::gost(3.5);
        let d = RoughnessDesignation {
            entries: vec![
                RoughnessEntry { parameter: RoughnessParameter::Ra, show_prefix: None, value: "3,2".into(), upper: None },
                RoughnessEntry { parameter: RoughnessParameter::Ra, show_prefix: Some(true), value: "6,3".into(), upper: None },
            ],
            ..Default::default()
        };
        let layout = layout_roughness(&d, style, DimensionStyle::default(), [0.0, 0.0], RoughnessMount::Standalone, 0.35, &text_style, &face, 1.0);
        let texts: Vec<&str> = layout.texts.iter().map(|t| t.text.as_str()).collect();
        assert!(texts.contains(&"3,2"));
        assert!(texts.contains(&"Ra6,3"));
        let anchors: Vec<[f64; 2]> = layout.texts.iter().map(|t| t.anchor).collect();
        assert_eq!(anchors.len(), 2);
        assert!((anchors[0][1] - anchors[1][1]).abs() > 1.0, "parameter lines stack vertically");
    }

    #[test]
    fn direct_orientation_points_apex_at_surface_and_leader_moves_to_shelf() {
        let (_store, face) = face();
        let style = RoughnessStyle::default();
        let text_style = TextStyle::gost(3.5);
        let dim = DimensionStyle::default();
        let d = designation(RoughnessShape::General, "6,3");
        let direct = layout_roughness(
            &d,
            style,
            dim,
            [0.0, 0.0],
            RoughnessMount::Direct { apex: [50.0, 30.0], normal: [0.0, 1.0] },
            0.35,
            &text_style,
            &face,
            1.0,
        );
        assert_eq!(direct.apex, [50.0, 30.0]);
        assert!(direct.texts.iter().all(|t| t.anchor[1] > 30.0 && t.anchor[0] > 50.0));
        let leader = layout_roughness(
            &d,
            style,
            dim,
            [80.0, 60.0],
            RoughnessMount::Leader { tips: vec![[50.0, 30.0]], shelf_side: LeaderShelfSide::Right },
            0.35,
            &text_style,
            &face,
            1.0,
        );
        assert_eq!(leader.apex[1], 60.0);
        assert!(leader.strokes.iter().any(|s| match s.geometry {
            Geometry::Triangle { points } => points[0] == [50.0, 30.0],
            Geometry::Line { from, to } => from == [50.0, 30.0] || to == [50.0, 30.0],
            Geometry::Arc { .. } => false,
        }));
        let shelf = leader.shelf.expect("leader shelf");
        assert!((shelf[0][1] - 60.0).abs() < 1e-12 && (shelf[1][1] - 60.0).abs() < 1e-12);
        // Readable text: horizontal (0°), above the shelf.
        assert!(leader.texts.iter().all(|t| t.style.angle_deg == 0.0 && t.anchor[1] > 60.0));
    }

    #[test]
    fn overall_scale_multiplies_sign_and_text() {
        let (_store, face) = face();
        let style = RoughnessStyle::default();
        let text_style = TextStyle::gost(3.5);
        let d = designation(RoughnessShape::General, "6,3");
        let normal = layout_roughness(&d, style, DimensionStyle::default(), [0.0, 0.0], RoughnessMount::Standalone, 0.35, &text_style, &face, 1.0);
        let big = layout_roughness(
            &d,
            style,
            DimensionStyle::default(),
            [0.0, 0.0],
            RoughnessMount::Standalone,
            0.35,
            &text_style,
            &face,
            style.overall_scale,
        );
        assert!(big.bbox.h > normal.bbox.h * 1.4);
        assert!((big.texts[0].style.height_mm - normal.texts[0].style.height_mm * style.overall_scale).abs() < 1e-12);
    }

    #[test]
    fn parenthesized_designation_draws_brackets() {
        let (_store, face) = face();
        let style = RoughnessStyle::default();
        let d = RoughnessDesignation { parenthesized: true, ..designation(RoughnessShape::General, "3,2") };
        let layout =
            layout_roughness(&d, style, DimensionStyle::default(), [0.0, 0.0], RoughnessMount::Standalone, 0.35, &TextStyle::gost(3.5), &face, 1.0);
        let texts: Vec<&str> = layout.texts.iter().map(|t| t.text.as_str()).collect();
        assert!(texts.contains(&"(") && texts.contains(&")"), "{texts:?}");
    }

    #[test]
    fn roughness_style_defaults_validation_and_serde_compatibility() {
        let style: RoughnessStyle = serde_json::from_str("{}").unwrap();
        assert_eq!(style, RoughnessStyle::default());
        assert!(style.valid());
        assert!(serde_json::from_str::<RoughnessStyle>(r#"{"unknown_field":1}"#).is_err());
        for invalid in [
            RoughnessStyle { height_ratio: 1.4, ..style },
            RoughnessStyle { height_ratio: 3.1, ..style },
            RoughnessStyle { all_around_diameter_mm: 3.9, ..style },
            RoughnessStyle { all_around_diameter_mm: 5.1, ..style },
            RoughnessStyle { overall_margin_mm: 4.9, ..style },
            RoughnessStyle { overall_margin_mm: 10.1, ..style },
            RoughnessStyle { overall_scale: 0.9, ..style },
            RoughnessStyle { text_height_factor: 0.4, ..style },
        ] {
            assert!(!invalid.valid(), "expected invalid style: {invalid:?}");
        }
        let roundtrip: RoughnessStyle = serde_json::from_value(serde_json::to_value(style).unwrap()).unwrap();
        assert_eq!(roundtrip, style);
    }

    #[test]
    fn every_irregularity_direction_draws_a_deterministic_glyph() {
        for direction in [
            RoughnessDirection::Parallel,
            RoughnessDirection::Perpendicular,
            RoughnessDirection::Cross,
            RoughnessDirection::Arbitrary,
            RoughnessDirection::Circular,
            RoughnessDirection::Radial,
            RoughnessDirection::Pointlike,
        ] {
            let segments = direction_glyph_segments(direction, [10.0, 20.0], 3.5);
            assert!(!segments.is_empty(), "{direction:?} must draw a vector glyph");
            assert!(segments.iter().flatten().flatten().all(|v| v.is_finite()), "{direction:?} glyph must be finite");
            for [a, b] in &segments {
                assert!(a[0] >= 9.0 && a[0] <= 14.0 && b[0] >= 9.0 && b[0] <= 14.0, "{direction:?} within its box: {a:?},{b:?}");
                assert!(a[1] >= 19.0 && a[1] <= 24.0 && b[1] >= 19.0 && b[1] <= 24.0, "{direction:?} within its box: {a:?},{b:?}");
            }
            assert_eq!(segments, direction_glyph_segments(direction, [10.0, 20.0], 3.5));
        }
        assert!(direction_glyph_segments(RoughnessDirection::None, [0.0, 0.0], 3.5).is_empty());
    }

    #[test]
    fn sign_shelf_is_above_parameter_text_and_leader_shelf_is_below() {
        let (_store, face) = face();
        let style = RoughnessStyle::default();
        let text_style = TextStyle::gost(3.5);
        let d = designation(RoughnessShape::General, "6,3");
        let direct = layout_roughness(
            &d,
            style,
            DimensionStyle::default(),
            [0.0, 0.0],
            RoughnessMount::Direct { apex: [0.0, 0.0], normal: [0.0, 1.0] },
            0.35,
            &text_style,
            &face,
            1.0,
        );
        let text = &direct.texts[0];
        let text_top = text.anchor[1] + text.style.height_mm;
        let shelf = direct.shelf.expect("sign shelf");
        assert!((shelf[0][1] - shelf[1][1]).abs() < 1e-12, "sign shelf is horizontal");
        assert!(shelf[0][1] > text_top, "GOST 2.309: the sign shelf is above the parameter text: shelf y={}, text top={text_top}", shelf[0][1]);
        assert!(shelf[1][0] > shelf[0][0], "shelf runs right from the long leg");
        // The top bar starts at the top of the long leg.
        let lx = (3.5 * style.height_ratio) / 3.0_f64.sqrt();
        assert!((shelf[0][0] - lx).abs() < 1e-12);

        let leader = layout_roughness(
            &d,
            style,
            DimensionStyle::default(),
            [80.0, 60.0],
            RoughnessMount::Leader { tips: vec![[50.0, 30.0]], shelf_side: LeaderShelfSide::Right },
            0.35,
            &text_style,
            &face,
            1.0,
        );
        let bottom = leader.shelf.expect("leader shelf");
        assert!((bottom[0][1] - 60.0).abs() < 1e-12 && (bottom[1][1] - 60.0).abs() < 1e-12);
        let leader_text = &leader.texts[0];
        assert!(leader_text.anchor[1] > 60.0, "text sits above the leader shelf");
        assert!(leader_text.anchor[1] + leader_text.style.height_mm < 60.0 + 2.0 * 3.5, "text stays under the sign top bar");
        let top_bars: Vec<_> = lines(&leader).into_iter().filter(|[a, b]| (a[1] - b[1]).abs() < 1e-12 && a[1] > 60.0 + 3.5).collect();
        assert!(!top_bars.is_empty(), "leader roughness keeps the sign top bar above the text");

        let standalone =
            layout_roughness(&d, style, DimensionStyle::default(), [10.0, 20.0], RoughnessMount::Standalone, 0.35, &text_style, &face, 1.0);
        let belt = standalone.shelf.expect("standalone shelf");
        assert!((belt[0][1] - 20.0).abs() < 1e-12 && belt[1][0] > belt[0][0]);
        assert!(standalone.texts[0].anchor[1] > 20.0);
    }

    #[test]
    fn direct_sign_turns_to_vertical_surface_and_right_side_uses_a_leader() {
        let (_store, face) = face();
        let style = RoughnessStyle::default();
        let text_style = TextStyle::gost(3.5);
        let d = designation(RoughnessShape::General, "6,3");
        assert!(allows_direct_mount([0.0, 1.0]));
        assert!(allows_direct_mount([-std::f64::consts::FRAC_1_SQRT_2, std::f64::consts::FRAC_1_SQRT_2]));
        assert!(allows_direct_mount([-1.0, 0.0]));
        assert!(!allows_direct_mount([1.0, 0.0]));
        assert!(!allows_direct_mount([0.0, -1.0]));

        let left = layout_roughness(
            &d,
            style,
            DimensionStyle::default(),
            [50.0, 30.0],
            RoughnessMount::Direct { apex: [50.0, 30.0], normal: [-1.0, 0.0] },
            0.35,
            &text_style,
            &face,
            1.0,
        );
        assert_eq!(left.apex, [50.0, 30.0]);
        assert!((left.texts[0].style.angle_deg - 90.0).abs() < 1e-12, "vertical text bottom-to-top");
        assert!(left.texts[0].anchor[0] < 50.0, "text lies outside the material to the left");
        assert!(left.bbox.x + left.bbox.w <= 50.0 + 1e-9, "the whole sign stays left of the surface: {:?}", left.bbox);
        let shelf = left.shelf.expect("top bar");
        assert!((shelf[0][0] - shelf[1][0]).abs() < 1e-9, "the top bar is vertical on a vertical surface");
        assert!(shelf[1][1] > shelf[0][1]);

        let right = layout_roughness(
            &d,
            style,
            DimensionStyle::default(),
            [50.0, 30.0],
            RoughnessMount::Direct { apex: [50.0, 30.0], normal: [1.0, 0.0] },
            0.35,
            &text_style,
            &face,
            1.0,
        );
        assert!(matches!(right.texts[0].style.angle_deg as i32, -90));

        let placement = auto_leader_placement([50.0, 30.0], [1.0, 0.0], style, &text_style);
        assert!(placement[0] > 50.0 && placement[1] > 30.0, "the leader shelf lies up and right of the right surface: {placement:?}");
        let leader = layout_roughness(
            &d,
            style,
            DimensionStyle::default(),
            placement,
            RoughnessMount::Leader { tips: vec![[50.0, 30.0], [50.0, 34.0]], shelf_side: LeaderShelfSide::Auto },
            0.35,
            &text_style,
            &face,
            1.0,
        );
        assert_eq!(leader.texts[0].style.angle_deg, 0.0, "leader shelf text stays horizontal");
        let shelf = leader.shelf.expect("leader shelf");
        let tips = lines(&leader).into_iter().filter(|[a, b]| {
            (a[1] - b[1]).abs() > 1e-6 && (b[1] - shelf[0][1]).abs() < 1e-9 && b[0] >= shelf[0][0] - 1e-9 && b[0] <= shelf[1][0] + 1e-9
        });
        assert!(tips.count() >= 2, "both leader pointers reach the shelf: {:?}", lines(&leader));
    }

    #[test]
    fn processing_sits_above_top_bar_and_multiline_params_expand_long_leg() {
        let (_store, face) = face();
        let style = RoughnessStyle::default();
        let text_style = TextStyle::gost(3.5);
        let d = RoughnessDesignation {
            shape: RoughnessShape::MaterialRemoval,
            entries: vec![
                RoughnessEntry { parameter: RoughnessParameter::Ra, show_prefix: None, value: "1,6".into(), upper: None },
                RoughnessEntry { parameter: RoughnessParameter::Rz, show_prefix: None, value: "6,3".into(), upper: None },
            ],
            processing: Some("Полировать".into()),
            ..RoughnessDesignation::default()
        };
        let layout = layout_roughness(
            &d,
            style,
            DimensionStyle::default(),
            [0.0, 0.0],
            RoughnessMount::Direct { apex: [0.0, 0.0], normal: [0.0, 1.0] },
            0.35,
            &text_style,
            &face,
            1.0,
        );
        let top_bar_y = layout.shelf.expect("top bar")[0][1];
        let process = layout.texts.iter().find(|t| t.text == "Полировать").expect("processing text");
        let ra = layout.texts.iter().find(|t| t.text == "Ra1,6").expect("Ra text");
        let rz = layout.texts.iter().find(|t| t.text == "Rz6,3").expect("Rz text");
        assert!(process.anchor[1] > top_bar_y, "processing must sit above the top bar: {} vs {top_bar_y}", process.anchor[1]);
        assert!(ra.anchor[1] + ra.style.height_mm < top_bar_y, "first parameter sits below top bar");
        assert!(rz.anchor[1] > 0.0, "second parameter stays strictly above the apex/surface: {}", rz.anchor[1]);
        assert!(top_bar_y > 2.0 * 3.5, "long leg grows to fit multiple parameter rows: {top_bar_y}");
    }

    #[test]
    fn direct_mount_tolerates_normal_float_noise_and_left_shelf_keeps_sign_upright() {
        let (_store, face) = face();
        let style = RoughnessStyle::default();
        let text_style = TextStyle::gost(3.5);
        assert!(allows_direct_mount([-1.0, -1e-15]), "tiny negative y noise on a left vertical edge must stay direct");
        assert!(!allows_direct_mount([1.0, 1e-15]), "tiny positive y noise on a right vertical edge must use a leader");

        let d = designation(RoughnessShape::General, "25");
        let left_shelf = layout_roughness(
            &d,
            style,
            DimensionStyle::default(),
            [40.0, 60.0],
            RoughnessMount::Leader { tips: vec![[55.0, 50.0]], shelf_side: LeaderShelfSide::Left },
            0.35,
            &text_style,
            &face,
            1.0,
        );
        let shelf = left_shelf.shelf.expect("left-going shelf");
        assert!((shelf[1][0] - 40.0).abs() < 1e-9 && shelf[0][0] < 40.0, "shelf extends left from placement");
        assert_eq!(left_shelf.texts[0].style.angle_deg, 0.0, "text stays upright and horizontal");
        assert!(left_shelf.texts[0].anchor[0] > left_shelf.apex[0], "sign is not mirrored on a left-going shelf");
    }

    #[test]
    fn centered_layout_stays_inside_table_cell() {
        let (_store, face) = face();
        let style = RoughnessStyle::default();
        let d = designation(RoughnessShape::General, "6,3");
        let rect = SheetRect { x: 100.0, y: 20.0, w: 46.0, h: 6.0 };
        let layout = layout_roughness_centered(&d, style, DimensionStyle::default(), rect, 0.35, &TextStyle::gost(3.5), &face);
        assert!(layout.bbox.x >= rect.x - 1e-9 && layout.bbox.x + layout.bbox.w <= rect.x + rect.w + 1e-9);
        assert!(layout.bbox.y >= rect.y - 1e-9 && layout.bbox.y + layout.bbox.h <= rect.y + rect.h + 1e-9);
    }
}
