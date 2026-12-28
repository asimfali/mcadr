//! A sketch edited in the window (M7d1, D89): drawn over the model in its own orthographic view,
//! solved on the spot while a point is dragged (the same `Op::eval` the model uses), and changed
//! through the commands an agent uses (`edit_sketch`). What the window shows is what it writes:
//! when a drag ends, every point the solver moved is written where it stands.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::TAU;
use std::rc::Rc;

use mcadr_brep::TopoId;
use mcadr_graph::{Op, Value, ValueRef};
use mcadr_ops::Placed;
use serde_json::{Value as Json, json};

use crate::camera::SketchCamera;
use crate::draw::{Draft, projectable};
use crate::measure::{Shape, Taken};
use crate::palette::Palette;

/// Distinct colors assigned to newly created sketch layers.
pub const LAYER_PALETTE: [[u8; 3]; 6] = [[35, 165, 80], [45, 120, 225], [225, 130, 30], [180, 65, 195], [25, 170, 185], [215, 55, 55]];

/// What the background thread knows of the sketch being edited: its feature's ID (for
/// `Op::eval`), its inputs by name (the body or work plane it lies on, what it projects from)
/// and what it could project from (D214): the features before it, bodies as they stand there
/// and sketches.
#[derive(Clone)]
pub struct Context {
    pub id: TopoId,
    pub inputs: Vec<(String, ValueRef)>,
    pub sources: Vec<(String, ValueRef)>,
}

/// Something under the cursor or selected.
#[derive(Clone, Debug, PartialEq)]
pub enum Pick {
    Point(String),
    /// A line, arc or circle of the sketch.
    Curve(String),
    /// A dimension, by its place in the constraints.
    Constraint(usize),
    Measure(String),
    /// A projected edge or vertex, or one of its points.
    Projection(String),
    /// A group, by its badge: under the cursor, it marks what the group holds; a click selects
    /// that (a selection holds elements, not groups).
    Group(String),
    /// A copy of a pattern (D153), by the pattern's name and the copy's place: selected to be
    /// shifted or left out.
    Copy(String, [i64; 2]),
    /// A pattern, by its badge: under the cursor, it marks its cell and copies; a click selects
    /// the copies; the right button held on it opens the pattern's menu, filled.
    Pattern(String),
}

/// Continuity mode of a Bezier anchor node (CorelDraw / Illustrator).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BezierNodeKind {
    /// Independent handles (cusp / sharp corner).
    Corner,
    /// Collinear handles with independent lengths (G1 tangent).
    Smooth,
    /// Collinear handles with equal lengths (C1 symmetric).
    Symmetric,
}

/// What a sketch shows and does while drawn, turned on and off by keys (D167); kept from one
/// sketch to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Modes {
    /// Element names.
    pub names: bool,
    /// The badges of geometric constraints.
    pub badges: bool,
    /// The dimensions' labels (the dimension tool shows them anyway).
    pub dimensions: bool,
    /// A line drawn takes the constraint it leans to: horizontal, vertical, parallel,
    /// perpendicular.
    pub infer: bool,
    /// A library element with presets is placed by one of them, picked from a list (D176).
    pub presets: bool,
}

impl Default for Modes {
    fn default() -> Self {
        Self { names: true, badges: true, dimensions: true, infer: true, presets: false }
    }
}

/// A cached tessellated curve of the placed sketch and its 2D axis-aligned bounding box.
pub(crate) struct CachedCurve {
    pub(crate) points: Vec<[f64; 2]>,
    pub(crate) lo: [f64; 2],
    pub(crate) hi: [f64; 2],
}

fn points_aabb(pts: &[[f64; 2]]) -> ([f64; 2], [f64; 2]) {
    let mut lo = [f64::INFINITY; 2];
    let mut hi = [f64::NEG_INFINITY; 2];
    for &[x, y] in pts {
        lo[0] = lo[0].min(x);
        lo[1] = lo[1].min(y);
        hi[0] = hi[0].max(x);
        hi[1] = hi[1].max(y);
    }
    (lo, hi)
}

pub(crate) fn aabb_intersects(a_lo: [f64; 2], a_hi: [f64; 2], b_lo: [f64; 2], b_hi: [f64; 2]) -> bool {
    a_lo[0] <= b_hi[0] && a_hi[0] >= b_lo[0] && a_lo[1] <= b_hi[1] && a_hi[1] >= b_lo[1]
}

fn place_aabb(lo: [f64; 2], hi: [f64; 2], place: &mcadr_ops::Place) -> ([f64; 2], [f64; 2]) {
    let corners = [[lo[0], lo[1]], [hi[0], lo[1]], [hi[0], hi[1]], [lo[0], hi[1]]];
    let mut out_lo = [f64::INFINITY; 2];
    let mut out_hi = [f64::NEG_INFINITY; 2];
    for [x, y] in corners {
        let v = place.apply(mcadr_math::Vec2::new(x, y));
        out_lo[0] = out_lo[0].min(v.x);
        out_lo[1] = out_lo[1].min(v.y);
        out_hi[0] = out_hi[0].max(v.x);
        out_hi[1] = out_hi[1].max(v.y);
    }
    (out_lo, out_hi)
}

/// Cached derived data of a sketch, rebuilt after `json`, `params` or `placed` changes.
#[derive(Default)]
struct Derived {
    /// Incremented whenever `json`, `params` or `placed` changes; part of `LaidKey`/`BadgeKey`.
    generation: u64,
    /// Incremented only on full `set()` (not lightweight `set_drag()`), so topology-only caches
    /// (`followed`, `groups`, `drawn`, `label_sizes`) stay warm across drag frames.
    topology_gen: u64,
    followed: Option<Rc<BTreeMap<String, String>>>,
    labels: Option<Rc<Vec<Label>>>,
    groups: Option<Rc<BTreeMap<String, Vec<String>>>>,
    drawn: Option<Rc<BTreeMap<String, [f64; 2]>>>,
    curves: Option<Rc<BTreeMap<String, CachedCurve>>>,
    layers: Option<Rc<BTreeMap<String, mcadr_sketch::SketchLayer>>>,
    locked_points: Option<Rc<BTreeSet<String>>>,
    hidden_points: Option<Rc<BTreeSet<String>>>,
    label_sizes: BTreeMap<String, (f64, f64)>,
    label_sizes_gen: u64,
    label_sizes_ppp: u32,
    laid: Option<LaidCache>,
    badges: Option<BadgeCache>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct LaidKey {
    center: [u64; 2],
    half_height: u64,
    height: u64,
    modes: Modes,
    dimension_tool: bool,
    generation: u64,
}

struct LaidCache {
    key: LaidKey,
    sizes: Rc<Vec<(u64, u64)>>,
    value: Rc<Vec<Laid>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct BadgeKey {
    center: [u64; 2],
    half_height: u64,
    height: u64,
    modes: Modes,
    generation: u64,
}

struct BadgeCache {
    key: BadgeKey,
    value: Rc<Vec<Badge>>,
}

/// Flattened outline loops of one sketch text block and the anchor coordinates they were
/// flattened at, so dragging the anchor translates the outlines live without re-flattening.
pub struct TextOutline {
    pub anchor: String,
    pub origin: [f64; 2],
    pub loops: Vec<Vec<[f64; 2]>>,
    pub bounds: Vec<([f64; 2], [f64; 2])>,
    pub layer: Option<String>,
}

pub struct SketchEdit {
    pub feature: String,
    pub context: Context,
    /// The feature as `inspect` lists it, with the current drag applied.
    pub json: Json,
    /// Parameter values, for the expressions of dimensions.
    pub params: BTreeMap<String, f64>,
    pub placed: Result<Placed, String>,
    /// The regions the profiles bound, as triangles in sketch coordinates: filled, holes left
    /// open, so a hole pushed out of its outline shows as the disc it becomes.
    pub fill: Vec<[[f64; 2]; 3]>,
    /// Flattened text outlines grouped by text block, with anchor origin for live drag shift.
    pub text_loops: Vec<TextOutline>,
    /// Warnings produced while building text stencil bridges.
    pub text_warnings: Vec<String>,
    /// Export options for sketch DXF (bridges, engraving hatch, curve mode).
    pub dxf_opts: mcadr_ops::SketchDxfOptions,
    /// Active layer name for newly drawn primitives (`"0"` is the default layer).
    pub active_layer: String,
    /// Input buffer for adding a new layer in the sidebar.
    pub new_layer_name: String,
    pub camera: SketchCamera,
    /// The view turned away from the plane while projecting (D248), none: the sketch's own.
    pub turned: Option<crate::turned::Turned>,
    pub hover: Option<Pick>,
    pub selected: Vec<Pick>,
    /// What is being dragged.
    pub drag: Option<Drag>,
    /// The selection frame being dragged.
    pub frame: Option<SelectFrame>,
    pub modes: Modes,
    /// The drawing tool and what it has drawn so far.
    pub draft: Draft,
    /// The field by the cursor (a value typed while drawing, a dimension's value), and a new
    /// dimension that would over-constrain the sketch.
    pub field: Option<crate::dims::Field>,
    pub conflict: Option<crate::dims::Conflict>,
    /// Why the last command did nothing (a section that cannot be projected), until the next.
    pub notice: Option<String>,
    /// The grid's settings as the window has them: shown and snapped only while enabled.
    pub grid: crate::settings::PartGrid,
    /// The model file's path, to resolve a relative underlay picture (stage 2).
    pub model_path: Option<std::path::PathBuf>,
    /// The raster underlay: its metadata, decoded picture and interaction (stage 2).
    pub underlay: crate::underlay::UnderlayState,
    /// Cached labels, groups, drawn points, laid-out labels and badges.
    derived: RefCell<Derived>,
}

/// The parts a drag step that would turn a tangency over is taken in (D241).
const DRAG_PARTS: usize = 8;
/// While the dragged points cannot go under the cursor, the frames between two tries (D242).
const HELD_RETRY: usize = 8;

/// What a drag moves: the sketch's own points, each from where it stood, by the cursor's way
/// from where it was grabbed. One point is grabbed where it stands: it goes under the cursor.
pub struct Drag {
    points: Vec<(String, [f64; 2])>,
    grab: [f64; 2],
    /// The own points as drawn before the drag: what it changes is written when it ends.
    drawn: BTreeMap<String, [f64; 2]>,
    /// Current working coordinates of the sketch's own points during the drag, avoiding JSON
    /// mutations and re-parsing on every frame.
    current: BTreeMap<String, mcadr_math::Vec2>,
    /// Resolved sketch with `ORIGIN` and 3D projections baked in once at drag start.
    prepared: Option<mcadr_ops::DragSketch>,
    /// What a single dragged point is held on now: tied to it when the drag ends.
    onto: Option<Join>,
    /// Where the last frame put the cursor: the same place again changes nothing.
    last: Option<[f64; 2]>,
    /// Frames since the dragged points last went under the cursor: while they cannot, the next
    /// frames go straight to the nearest placement, the cursor's place tried again now and then.
    held: usize,
}

/// What a dragged point is dropped onto (D209): another point, or the middle of a line or an
/// arc (D210).
#[derive(Clone, Debug, PartialEq)]
enum Join {
    Point(String),
    Middle(String),
}

/// A selection frame: where it began and where the cursor is, pixels from the middle of the
/// view; `touching` when it takes what it touches whichever way it is dragged (the dimension
/// tool), not only to the left.
#[derive(Clone, Copy, Debug)]
pub struct SelectFrame {
    pub ends: [(f64, f64); 2],
    pub touching: bool,
}

impl SelectFrame {
    /// Whether it takes whatever it touches, rather than only what lies wholly inside.
    fn crossing(&self) -> bool {
        self.touching || self.ends[1].0 < self.ends[0].0
    }
}

/// What a geometric constraint's badge shows: drawn in lines, as the window's font has few of
/// the symbols (∥, ⊥).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Glyph {
    Horizontal,
    Vertical,
    Parallel,
    Perpendicular,
    Collinear,
    Equal,
    Fix,
    Coincident,
    Tangent,
    On,
    Midpoint,
    Symmetric,
    Concentric,
    /// A group's badge: the corners of a frame.
    Group,
    /// A pattern's badge: squares in rows.
    Pattern,
}

/// A geometric constraint's badge by one of the elements it ties: the constraint, its glyph,
/// and where it stands, pixels from the middle of the view.
#[derive(Clone, Debug, PartialEq)]
pub struct Badge {
    pub pick: Pick,
    pub glyph: Glyph,
    pub at: (f64, f64),
}

/// A badge's side, pixels.
const BADGE: f64 = 14.0;

/// The glyph of a geometric constraint and the elements its badges stand by; None for a
/// dimension, which has its label.
fn glyph_of(c: &Json) -> Option<(Glyph, Vec<String>)> {
    let names = |key: &str| -> Vec<String> {
        match &c[key] {
            Json::String(n) => vec![n.clone()],
            Json::Array(a) => a.iter().filter_map(|n| n.as_str().map(str::to_string)).collect(),
            _ => Vec::new(),
        }
    };
    let line_or_points = || if c["line"].is_string() { names("line") } else { names("points") };
    let (g, on) = match c["type"].as_str()? {
        "horizontal" => (Glyph::Horizontal, line_or_points()),
        "vertical" => (Glyph::Vertical, line_or_points()),
        "parallel" => (Glyph::Parallel, names("lines")),
        "perpendicular" => (Glyph::Perpendicular, names("lines")),
        "collinear" => (Glyph::Collinear, names("lines")),
        "equal" => (Glyph::Equal, names("lines")),
        "equal_radius" => (Glyph::Equal, names("curves")),
        "fix" => (Glyph::Fix, names("point")),
        "coincident" => (Glyph::Coincident, names("points").into_iter().take(1).collect()),
        "tangent" => (Glyph::Tangent, names("curves")),
        "on" => (Glyph::On, names("point")),
        "midpoint" => (Glyph::Midpoint, names("point")),
        "symmetric" => (Glyph::Symmetric, names("points")),
        "concentric" => (Glyph::Concentric, names("curves")),
        _ => return None,
    };
    Some((g, on))
}

/// Draws glyph `g` in a badge centred at `c`.
pub(crate) fn paint_glyph(painter: &egui::Painter, c: egui::Pos2, g: Glyph, colour: egui::Color32) {
    paint_glyph_scaled(painter, c, g, colour, 1.0);
}

/// Draws glyph `g` in a badge centred at `c`, scaled by `scale`.
pub(crate) fn paint_glyph_scaled(painter: &egui::Painter, c: egui::Pos2, g: Glyph, colour: egui::Color32, scale: f32) {
    let s = 4.5 * scale;
    let p = |x: f32, y: f32| c + egui::vec2(x * s, y * s);
    let stroke = egui::Stroke::new(1.3 * scale, colour);
    let line = |a: (f32, f32), b: (f32, f32)| {
        painter.line_segment([p(a.0, a.1), p(b.0, b.1)], stroke);
    };
    match g {
        Glyph::Horizontal => line((-1.0, 0.0), (1.0, 0.0)),
        Glyph::Vertical => line((0.0, -1.0), (0.0, 1.0)),
        Glyph::Parallel => {
            line((-0.8, 1.0), (-0.1, -1.0));
            line((0.1, 1.0), (0.8, -1.0));
        }
        Glyph::Perpendicular => {
            line((-1.0, 1.0), (1.0, 1.0));
            line((0.0, 1.0), (0.0, -1.0));
        }
        Glyph::Collinear => {
            for x in [-1.0, -0.2, 0.6] {
                line((x, 0.0), (x + 0.4, 0.0));
            }
        }
        Glyph::Equal => {
            line((-1.0, -0.4), (1.0, -0.4));
            line((-1.0, 0.4), (1.0, 0.4));
        }
        Glyph::Fix => {
            painter.rect_stroke(egui::Rect::from_two_pos(p(-0.8, -0.1), p(0.8, 1.0)), 0.0, stroke, egui::StrokeKind::Middle);
            line((-0.5, -0.1), (-0.5, -0.8));
            line((-0.5, -0.8), (0.5, -0.8));
            line((0.5, -0.8), (0.5, -0.1));
        }
        Glyph::Coincident => {
            painter.rect_filled(egui::Rect::from_center_size(c, egui::vec2(s, s)), 0.0, colour);
        }
        Glyph::Tangent => {
            painter.circle_stroke(p(0.0, 0.35), 0.65 * s, stroke);
            line((-1.0, -0.3), (1.0, -0.3));
        }
        Glyph::On => {
            painter.circle_stroke(c, 0.8 * s, stroke);
            painter.circle_filled(p(0.0, -0.8), 0.35 * s, colour);
        }
        Glyph::Midpoint => {
            line((-0.9, 0.7), (0.9, 0.7));
            line((0.9, 0.7), (0.0, -0.8));
            line((0.0, -0.8), (-0.9, 0.7));
        }
        Glyph::Symmetric => {
            for x in [-1.0, 1.0] {
                line((x, -1.0), (x, 1.0));
                line((x, -1.0), (x * 0.5, -1.0));
                line((x, 1.0), (x * 0.5, 1.0));
            }
        }
        Glyph::Concentric => {
            painter.circle_stroke(c, 0.95 * s, stroke);
            painter.circle_stroke(c, 0.4 * s, stroke);
        }
        Glyph::Group => {
            for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                line((x, y), (x * 0.3, y));
                line((x, y), (x, y * 0.3));
            }
        }
        Glyph::Pattern => {
            for x in [-0.7, 0.7] {
                for y in [-0.7, 0.7] {
                    painter.rect_filled(egui::Rect::from_center_size(p(x, y), egui::vec2(0.6 * s, 0.6 * s)), 0.0, colour);
                }
            }
        }
    }
}

/// Pixels within which the cursor is on a point, and on a curve or a label.
const NEAR_POINT: f64 = 8.0;
/// How far around a label's text its hit reaches (D287): the size's line is thin, the text alone
/// is a small target.
const NEAR_LABEL: f64 = 7.0;
const NEAR_CURVE: f64 = 6.0;

/// `FREE` as panel text: the theme's free-point colour, readable in the side bar on dark too.
pub fn free_text(ui: &egui::Ui) -> egui::Color32 {
    Palette::current(ui.ctx()).free
}

/// A label as shown: its pixel offset from the middle of the picture, and its size.
pub type Laid = (Label, (f64, f64), (f64, f64));

/// A dimension's or reference dimension's label: what it picks, where, and its text.
/// Segments in sketch coordinates.
pub type Segments = Vec<[[f64; 2]; 2]>;

#[derive(Clone, Debug, PartialEq)]
pub struct Label {
    pub pick: Pick,
    pub at: [f64; 2],
    /// The dimension line: what the dimension is between, seen without hovering it (D243).
    pub line: Segments,
    pub text: String,
    /// What kind of dimension it is, by a sign before the text: the window's font has no ⌒,
    /// ↔, ↕ or ∠.
    pub sign: Option<Sign>,
}

/// A dimension's sign: an arc's length, a horizontal or vertical distance, an angle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sign {
    Arc,
    Horizontal,
    Vertical,
    Angle,
}

impl Sign {
    /// The sign of a dimension of type `kind`, if it has one.
    fn of(kind: &Json) -> Option<Sign> {
        match kind.as_str()? {
            "arc_length" => Some(Sign::Arc),
            "horizontal_distance" => Some(Sign::Horizontal),
            "vertical_distance" => Some(Sign::Vertical),
            "angle" | "arc_angle" => Some(Sign::Angle),
            _ => None,
        }
    }

    /// Draws the sign in the room `r` before a label's text, in `colour`.
    fn paint(self, painter: &egui::Painter, r: egui::Rect, colour: egui::Color32) {
        let stroke = egui::Stroke::new(1.2, colour);
        let (c, s) = (r.center(), r.width().min(r.height()) * 0.4);
        let line = |a: egui::Pos2, b: egui::Pos2| {
            painter.line_segment([a, b], stroke);
        };
        // A double arrow from `a` to `b`.
        let arrow = |a: egui::Pos2, b: egui::Pos2| {
            line(a, b);
            let u = (b - a).normalized() * (s * 0.6);
            let n = egui::vec2(-u.y, u.x) * 0.6;
            for (tip, back) in [(a, u), (b, -u)] {
                line(tip, tip + back + n);
                line(tip, tip + back - n);
            }
        };
        match self {
            Sign::Arc => {
                let centre = c + egui::vec2(0.0, s * 0.6);
                let pts = (0..=8).map(|k| {
                    let (sn, co) = libm::sincosf(std::f32::consts::PI * (0.15 + 0.7 * k as f32 / 8.0));
                    centre + egui::vec2(s * co, -s * sn)
                });
                painter.add(egui::Shape::line(pts.collect(), stroke));
            }
            Sign::Horizontal => arrow(c - egui::vec2(s, 0.0), c + egui::vec2(s, 0.0)),
            Sign::Vertical => arrow(c - egui::vec2(0.0, s), c + egui::vec2(0.0, s)),
            Sign::Angle => {
                let corner = c + egui::vec2(-s, s);
                line(corner, c + egui::vec2(s, s));
                line(corner, c + egui::vec2(s * 0.6, -s));
            }
        }
    }
}

/// The room for a dimension's sign before its text, in pixels.
const SIGN: f64 = 12.0;

/// The closest grid dots on screen are shown, in pixels; a finer level is skipped.
pub(crate) const GRID_MIN_PX: f64 = 16.0;
/// Every this many visible steps a dot is larger and stronger.
pub(crate) const GRID_MAJOR_EVERY: i64 = 10;

/// The grid as shown: its visible step and the dot indices inside the view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct GridView {
    pub step: f64,
    pub x: (i64, i64),
    pub y: (i64, i64),
}

impl GridView {
    /// The sketch point of dot `(i, j)`.
    pub fn point(&self, i: i64, j: i64) -> [f64; 2] {
        [i as f64 * self.step, j as f64 * self.step]
    }

    /// Whether the dot is on a ten-step level.
    pub fn major(&self, i: i64, j: i64) -> bool {
        i.rem_euclid(GRID_MAJOR_EVERY) == 0 && j.rem_euclid(GRID_MAJOR_EVERY) == 0
    }
}

/// The smallest `step × 10ⁿ` whose dots are at least [`GRID_MIN_PX`] apart on screen.
pub(crate) fn grid_level(configured: f64, per_pixel: f64) -> f64 {
    let base = if configured.is_finite() && configured > 0.0 { configured } else { crate::settings::DEFAULT_GRID_STEP_MM };
    if !per_pixel.is_finite() || per_pixel <= 0.0 {
        return base;
    }
    let mut step = base;
    for _ in 0..300 {
        if step / per_pixel >= GRID_MIN_PX {
            break;
        }
        let next = step * 10.0;
        if !next.is_finite() {
            break;
        }
        step = next;
    }
    step
}

/// The visible grid level and the dots in `rect` for `camera`.
pub(crate) fn visible_grid(camera: &SketchCamera, rect: egui::Rect, step_mm: f64) -> GridView {
    let height = f64::from(rect.height());
    let per_pixel = camera.per_pixel(height);
    let step = grid_level(step_mm, per_pixel);
    let half_w = f64::from(rect.width()) * 0.5 * per_pixel;
    let half_h = height * 0.5 * per_pixel;
    let index = |v: f64| if v.is_finite() { libm::ceil((v / step).clamp(-1e15, 1e15)) } else { 0.0 };
    let floor = |v: f64| if v.is_finite() { libm::floor((v / step).clamp(-1e15, 1e15)) } else { 0.0 };
    let x0 = index(camera.center[0] - half_w) as i64;
    let x1 = floor(camera.center[0] + half_w) as i64;
    let y0 = index(camera.center[1] - half_h) as i64;
    let y1 = floor(camera.center[1] + half_h) as i64;
    GridView { step, x: (x0, x1), y: (y0, y1) }
}

/// Draws the grid's dots under the sketch's geometry: only the visible dots, larger on ten-step
/// levels.
pub(crate) fn paint_grid(painter: &egui::Painter, camera: &SketchCamera, rect: egui::Rect, step_mm: f64, palette: &Palette) {
    let grid = visible_grid(camera, rect, step_mm);
    if grid.x.0 > grid.x.1 || grid.y.0 > grid.y.1 {
        return;
    }
    let height = f64::from(rect.height());
    let screen = |q: [f64; 2]| {
        let (x, y) = camera.offset(q, height);
        rect.center() + egui::vec2(x as f32, y as f32)
    };
    let nx = (i128::from(grid.x.1) - i128::from(grid.x.0) + 1).max(0);
    let ny = (i128::from(grid.y.1) - i128::from(grid.y.0) + 1).max(0);
    let capacity = usize::try_from(nx.saturating_mul(ny).min(1 << 16)).unwrap_or(0);
    let mesh_with_capacity = |cap: usize| egui::Mesh {
        vertices: Vec::with_capacity(cap.saturating_mul(4)),
        indices: Vec::with_capacity(cap.saturating_mul(6)),
        ..Default::default()
    };
    let major_capacity = capacity / (GRID_MAJOR_EVERY as usize * GRID_MAJOR_EVERY as usize);
    let (mut minor, mut major) = (mesh_with_capacity(capacity), mesh_with_capacity(major_capacity));
    for i in grid.x.0..=grid.x.1 {
        for j in grid.y.0..=grid.y.1 {
            let at = screen(grid.point(i, j));
            if !rect.contains(at) {
                continue;
            }
            let (mesh, colour, half) = if grid.major(i, j) { (&mut major, palette.grid_major, 1.8) } else { (&mut minor, palette.grid_minor, 1.0) };
            let base = mesh.vertices.len() as u32;
            mesh.colored_vertex(at + egui::vec2(-half, -half), colour);
            mesh.colored_vertex(at + egui::vec2(half, -half), colour);
            mesh.colored_vertex(at + egui::vec2(half, half), colour);
            mesh.colored_vertex(at + egui::vec2(-half, half), colour);
            mesh.add_triangle(base, base + 1, base + 2);
            mesh.add_triangle(base, base + 2, base + 3);
        }
    }
    if !minor.is_empty() {
        painter.add(egui::Shape::mesh(minor));
    }
    if !major.is_empty() {
        painter.add(egui::Shape::mesh(major));
    }
}

impl SketchEdit {
    /// Starts editing feature `feature`, listed as `json`, viewed whole in a picture of width /
    /// height `aspect`; `scene` is the model's middle and size, for an empty sketch.
    pub fn new(feature: String, context: Context, json: Json, params: BTreeMap<String, f64>, scene: Option<(mcadr_math::Vec3, f64)>) -> Self {
        let camera = SketchCamera {
            frame: [
                mcadr_math::Vec3::ZERO,
                mcadr_math::Vec3::new(1.0, 0.0, 0.0),
                mcadr_math::Vec3::new(0.0, 1.0, 0.0),
                mcadr_math::Vec3::new(0.0, 0.0, 1.0),
            ],
            center: [0.0; 2],
            half_height: 50.0,
        };
        let mut s = Self {
            feature,
            context,
            json,
            params,
            placed: Err(String::new()),
            fill: Vec::new(),
            text_loops: Vec::new(),
            text_warnings: Vec::new(),
            dxf_opts: mcadr_ops::SketchDxfOptions { curves: mcadr_ops::DxfCurveMode::Arc, ..mcadr_ops::SketchDxfOptions::default() },
            active_layer: mcadr_sketch::DEFAULT_LAYER.to_string(),
            new_layer_name: String::new(),
            camera,
            turned: None,
            hover: None,
            selected: Vec::new(),
            drag: None,
            frame: None,
            modes: Modes::default(),
            draft: Draft::default(),
            field: None,
            conflict: None,
            notice: None,
            grid: crate::settings::PartGrid::default(),
            model_path: None,
            underlay: crate::underlay::UnderlayState::default(),
            derived: RefCell::new(Derived::default()),
        };
        s.solve();
        s.sync_underlay();
        // A new sketch shows what there is to project, however small it starts (D220).
        let new = s.drawn().is_empty() && s.projections().is_empty();
        s.fit(scene, new);
        s
    }

    /// Looks at the whole sketch, and with `around` at what it can project; at the model's middle
    /// when that is a point.
    pub fn fit(&mut self, scene: Option<(mcadr_math::Vec3, f64)>, around: bool) {
        let Ok(p) = &self.placed else { return };
        self.camera.frame = p.frame;
        // With `around`, what it can project too (the sketches and bodies before it, D220).
        let around = self.draft.projectable.iter().filter(|_| around).flat_map(|c| c.shape.polylines()).flatten();
        let pts: Vec<[f64; 2]> = p.solved.points.values().map(|v| [v.x, v.y]).chain(around).collect();
        let [o, x, y, _] = p.frame;
        let lo = pts.iter().fold([f64::INFINITY; 2], |m, p| [m[0].min(p[0]), m[1].min(p[1])]);
        let hi = pts.iter().fold([f64::NEG_INFINITY; 2], |m, p| [m[0].max(p[0]), m[1].max(p[1])]);
        let half = 0.5 * (hi[0] - lo[0]).max(hi[1] - lo[1]);
        match scene {
            // Nothing but a point: the scene around it.
            Some((middle, radius)) if half.is_nan() || half <= 0.0 => {
                self.camera.center = [(middle - o).dot(x), (middle - o).dot(y)];
                self.camera.half_height = radius.max(f64::MIN_POSITIVE);
            }
            _ => {
                self.camera.center = [(lo[0] + hi[0]) * 0.5, (lo[1] + hi[1]) * 0.5];
                self.camera.half_height = if half > 0.0 { half * 1.4 } else { 10.0 };
            }
        }
    }

    /// Whether it lies on a sheet's flat blank, edited in the flat pattern pane.
    pub fn on_blank(&self) -> bool {
        !self.json["flat"].is_null()
    }

    /// What P projects into a sketch on the blank (D222): the lines of the blank it lies on (its
    /// coordinates are the blank's), each by its name; the outline and the bend lines unless
    /// projected whole already.
    fn blank_projectable(&self, placed: &Placed) -> Vec<crate::draw::Projectable> {
        use crate::draw::{Flat, Projectable};
        let Some((first, body)) = self.context.inputs.first() else { return Vec::new() };
        let Some(Ok(blank)) = placed.k_factor.map(|k| body.unfold_sheet(self.json["flat"] == "back", k)) else { return Vec::new() };
        let whole = |group: &str| self.json["project"].as_object().is_some_and(|m| m.values().any(|p| p["blank"] == group));
        let take =
            |id: TopoId, shape: Flat| Projectable { from: first.clone(), entry: ("blank", format!("{id:?}")), shape, height: 0.0, world: Vec::new() };
        let pieces = blank.pieces.iter().zip(&blank.ids).enumerate().filter(|(i, _)| !(whole("outline") && blank.outer.contains(i)));
        let bends = blank.bend_geometry().filter(|_| !whole("bends"));
        let shape = |piece: &mcadr_ops::FlatPiece| match piece {
            mcadr_ops::FlatPiece::Line(a, b) => Flat::Line([a.x, a.y], [b.x, b.y]),
            mcadr_ops::FlatPiece::Arc { center, radius, start, end } => {
                let sweep = (end - start).rem_euclid(TAU);
                Flat::Arc { c: [center.x, center.y], r: *radius, start: *start, sweep: if sweep == 0.0 { TAU } else { sweep } }
            }
            mcadr_ops::FlatPiece::Circle { center, radius } => Flat::Arc { c: [center.x, center.y], r: *radius, start: 0.0, sweep: TAU },
            mcadr_ops::FlatPiece::Polyline(pts) => Flat::Polyline(pts.iter().map(|q| [q.x, q.y]).collect()),
            mcadr_ops::FlatPiece::Spline { degree, control_points, .. } => {
                Flat::Polyline(mcadr_ops::FlatPiece::sample_spline(*degree, control_points, 12).into_iter().map(|q| [q.x, q.y]).collect())
            }
        };
        pieces.map(|(_, (piece, &id))| take(id, shape(piece))).chain(bends.map(|(id, piece, _)| take(id, shape(&piece)))).collect()
    }

    /// Looks at the blank of `size`, its corner at the origin, in a picture of width / height `aspect`.
    pub fn fit_blank(&mut self, size: [f64; 2], aspect: f64) {
        self.camera.center = [size[0] * 0.5, size[1] * 0.5];
        self.camera.half_height = (size[1] * 0.5).max(size[0] * 0.5 / aspect.max(1e-6)).max(f64::MIN_POSITIVE) * 1.1;
    }

    /// Takes the feature as the model now has it, unless a point is being dragged.
    pub fn refresh(&mut self, context: Context, json: Json, params: BTreeMap<String, f64>) {
        if self.drag.is_some() {
            return;
        }
        // Other features to project from, or the same changed: what can be projected is found again.
        let same = |a: &[(String, ValueRef)], b: &[(String, ValueRef)]| {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.0 == y.0 && x.1.hash() == y.1.hash())
        };
        // On the blank, what is projected already (the outline, the bend lines) is offered no more.
        if !same(&self.context.sources, &context.sources)
            || (self.on_blank() && (self.json["project"] != json["project"] || self.json["k_factor"] != json["k_factor"]))
        {
            self.draft.projectable_on = None;
        }
        (self.context, self.json, self.params) = (context, json, params);
        self.solve();
        self.sync_underlay();
    }

    /// The feature's operation, from its JSON.
    fn op(&self) -> Result<Op, String> {
        let mut fields = self.json.as_object().cloned().unwrap_or_default();
        // The editor keeps the inspected feature, while Op accepts only operation parameters.
        for key in ["name", "inputs", "title", "enabled", "metadata", "status", "warnings", "error"] {
            fields.remove(key);
        }
        serde_json::from_value(Json::Object(fields)).map_err(|e| e.to_string())
    }

    /// Solves and places the sketch as the model would.
    pub fn solve(&mut self) {
        self.set(self.placed_with(&[], false));
    }

    /// Lightweight update used during interactive dragging: skips 3D `fill` extrusion/meshing,
    /// text outline flattening, projectable scanning and topology-only caches until the drag ends.
    fn set_drag(&mut self, placed: Result<Placed, String>) {
        let json_mutated = self.drag.as_ref().is_none_or(|d| d.prepared.is_none());
        self.invalidate_drag(json_mutated);
        self.fill.clear();
        self.placed = placed;
    }

    /// Takes a solution, and the regions its profiles bound: the model's own (the regions an
    /// extrusion would sweep), triangulated as a face of a body one unit thick.
    fn set(&mut self, placed: Result<Placed, String>) {
        self.invalidate_derived();
        self.fill = placed.as_ref().ok().and_then(|p| fill(self.context.id, p)).unwrap_or_default();
        self.text_loops.clear();
        self.text_warnings.clear();
        if let Ok(p) = &placed
            && let Ok(Op::Sketch { sketch, .. }) = self.op()
            && !sketch.texts.is_empty()
        {
            let lookup = |n: &str| self.params.get(n).copied().ok_or_else(|| mcadr_math::expr::ExprError::Unknown(n.to_string()));
            if let Ok(resolved) = sketch.resolve(&lookup) {
                for (name, text) in &resolved.texts {
                    let Some(&anchor) = p.solved.points.get(&text.at) else { continue };
                    match mcadr_sketch::text_outlines(text, anchor) {
                        Ok(out) => {
                            self.text_warnings.extend(out.warnings);
                            let mut loops = Vec::with_capacity(out.loops.len());
                            let mut bounds = Vec::with_capacity(out.loops.len());
                            for lp in out.loops {
                                let mut pts = Vec::with_capacity(lp.len() * 4);
                                if let Some(first) = lp.first() {
                                    let s = first.start();
                                    pts.push([s.x, s.y]);
                                }
                                let mut buf = Vec::new();
                                for seg in lp {
                                    buf.clear();
                                    seg.flatten_into(10, &mut buf);
                                    for q in &buf {
                                        pts.push([q.x, q.y]);
                                    }
                                }
                                if pts.len() >= 2 {
                                    bounds.push(points_aabb(&pts));
                                    loops.push(pts);
                                }
                            }
                            if !loops.is_empty() {
                                self.text_loops.push(TextOutline {
                                    anchor: text.at.clone(),
                                    origin: [anchor.x, anchor.y],
                                    loops,
                                    bounds,
                                    layer: text.layer.clone(),
                                });
                            }
                        }
                        Err(e) => self.text_warnings.push(format!("{name}: {e}")),
                    }
                }
            }
        }
        if let Ok(p) = &placed
            && self.draft.projectable_on != Some(p.frame)
        {
            self.draft.projectable =
                if self.on_blank() { self.blank_projectable(p) } else { projectable(&self.context.sources, p, self.turned.is_some()) };
            self.draft.projectable_on = Some(p.frame);
        }
        self.placed = placed;
    }

    /// Current text blocks in this sketch.
    pub fn texts(&self) -> BTreeMap<String, mcadr_sketch::Text> {
        match self.op() {
            Ok(Op::Sketch { sketch, .. }) => sketch.texts,
            _ => BTreeMap::new(),
        }
    }

    /// Add a new text block (anchored at the selected point, or a new point at camera center).
    pub fn add_text(&mut self) -> Json {
        let mut patch = serde_json::Map::new();
        let at = self
            .selected
            .iter()
            .find_map(|p| match p {
                Pick::Point(n) => Some(n.clone()),
                _ => None,
            })
            .unwrap_or_else(|| {
                let mut i = 1usize;
                let existing = self.json["sketch"]["points"].as_object();
                let name = loop {
                    let cand = format!("t{i}");
                    if existing.is_none_or(|m| !m.contains_key(&cand)) {
                        break cand;
                    }
                    i += 1;
                };
                let c = self.camera.center;
                patch.insert("points".into(), json!({ name.clone(): [c[0], c[1]] }));
                name
            });
        let mut i = 1usize;
        let existing_texts = self.json["sketch"]["texts"].as_object();
        let name = loop {
            let cand = format!("text{i}");
            if existing_texts.is_none_or(|m| !m.contains_key(&cand)) {
                break cand;
            }
            i += 1;
        };
        let default_font = mcadr_sketch::text::default_font().unwrap_or_default();
        let text = mcadr_sketch::Text {
            at,
            text: "TEXT".to_string(),
            font: default_font,
            height: 5.0.into(),
            angle: 0.0.into(),
            align: mcadr_sketch::TextAlign::Center,
            valign: mcadr_sketch::TextVAlign::Middle,
            line_spacing: 1.35.into(),
            bridge_width: Some(1.0.into()),
            bridge_count: 1,
            layer: (self.active_layer != mcadr_sketch::DEFAULT_LAYER).then(|| self.active_layer.clone()),
        };
        patch.insert("texts".into(), json!({ name: text }));
        self.apply(patch)
    }

    /// Replace an existing text block in the sketch.
    pub fn update_text(&mut self, name: &str, text: &mcadr_sketch::Text) -> Json {
        let mut patch = serde_json::Map::new();
        patch.insert("texts".into(), json!({ name: text }));
        self.apply(patch)
    }

    /// Remove a text block from the sketch.
    pub fn remove_text(&mut self, name: &str) -> Json {
        let mut patch = serde_json::Map::new();
        patch.insert("texts".into(), json!({ name: Json::Null }));
        self.apply(patch)
    }

    /// The view turned, or the sketch's own again: what can be projected is found anew, every
    /// edge when turned (D248).
    pub fn set_turned(&mut self, turned: Option<crate::turned::Turned>) {
        self.turned = turned;
        self.draft.projectable_on = None;
        self.solve();
    }

    /// Applies an `edit_sketch` patch drawn in the window at once, without waiting for the
    /// model, and returns it as the command's parameters.
    pub fn apply(&mut self, mut patch: serde_json::Map<String, Json>) -> Json {
        self.notice = None;
        if let Some(fields) = self.json.as_object_mut() {
            let _ = mcadr_model::patch_sketch(fields, &patch);
        }
        self.solve();
        patch.insert("name".into(), json!(self.feature));
        Json::Object(patch)
    }

    /// Prepares a [`mcadr_ops::DragSketch`] once at drag start, with `Op::Sketch` resolved and
    /// 3D projections baked in so drag frames neither parse JSON nor re-project inputs.
    fn prepare_drag_sketch(&self) -> Option<mcadr_ops::DragSketch> {
        let lookup = |n: &str| self.params.get(n).copied().ok_or_else(|| mcadr_math::expr::ExprError::Unknown(n.to_string()));
        let op = self.op().ok()?;
        let op = op.resolve(&lookup).ok()?;
        let now: Vec<String> = self.context.inputs.iter().map(|(n, _)| n.clone()).collect();
        let on_plane = self.context.inputs.first().is_some_and(|(_, v)| matches!(**v, Value::Plane(_)));
        let names = mcadr_model::sketch_inputs(&op, &now, on_plane);
        let value = |n: &str| self.context.inputs.iter().chain(&self.context.sources).find(|(m, _)| m == n).map(|(_, v)| v.as_ref());
        let inputs = names.iter().map(|n| value(n)).collect::<Option<Vec<_>>>()?;
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        op.prepare_sketch_drag(&inputs, &names).ok()
    }

    /// Solves one drag frame using the cached [`mcadr_ops::DragSketch`] when available.
    fn drag_placed_with(
        &self,
        current: Option<&BTreeMap<String, mcadr_math::Vec2>>,
        pins: &[(String, [f64; 2])],
        quick: bool,
    ) -> Result<Placed, String> {
        if let (Some(prepared), Some(current), Ok(prev)) = (self.drag.as_ref().and_then(|d| d.prepared.as_ref()), current, &self.placed) {
            return prepared.solve_drag(current, pins, quick, prev).map_err(|e| e.to_string());
        }
        self.placed_with(pins, quick)
    }

    /// The sketch solved and placed, with points `pins` held where given (a drag); `quick`: a
    /// conflict not named, only found.
    fn placed_with(&self, pins: &[(String, [f64; 2])], quick: bool) -> Result<Placed, String> {
        let lookup = |n: &str| self.params.get(n).copied().ok_or_else(|| mcadr_math::expr::ExprError::Unknown(n.to_string()));
        let mut op = self.op()?;
        if let Op::Sketch { sketch, .. } = &mut op {
            sketch.quick = quick;
            for (n, at) in pins {
                sketch.constraints.push(mcadr_sketch::Constraint::Fix { point: n.clone(), at: Some(mcadr_math::Vec2::new(at[0], at[1])) });
            }
        }
        let op = op.resolve(&lookup)?;
        // Its inputs as the model will make them of its projections, drawn ahead of it.
        let now: Vec<String> = self.context.inputs.iter().map(|(n, _)| n.clone()).collect();
        let on_plane = self.context.inputs.first().is_some_and(|(_, v)| matches!(**v, Value::Plane(_)));
        let names = mcadr_model::sketch_inputs(&op, &now, on_plane);
        let value = |n: &str| self.context.inputs.iter().chain(&self.context.sources).find(|(m, _)| m == n).map(|(_, v)| v.as_ref());
        let inputs = names.iter().map(|n| value(n).ok_or_else(|| format!("no feature `{n}` to project from"))).collect::<Result<Vec<_>, _>>()?;
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        match op.eval_named(self.context.id, &inputs, &names).map_err(|e| e.to_string())? {
            Value::Sketch(p) => Ok(*p),
            _ => Err("not a sketch".into()),
        }
    }

    fn generation(&self) -> u64 {
        self.derived.borrow().generation
    }

    /// Drops every derived cache after `json`, `params` or `placed` changed.
    fn invalidate_derived(&mut self) {
        let d = self.derived.get_mut();
        d.generation = d.generation.wrapping_add(1);
        d.topology_gen = d.topology_gen.wrapping_add(1);
        d.followed = None;
        d.labels = None;
        d.groups = None;
        d.drawn = None;
        d.curves = None;
        d.layers = None;
        d.locked_points = None;
        d.hidden_points = None;
        d.label_sizes.clear();
        d.laid = None;
        d.badges = None;
    }

    /// Cached map of sketch layers (`layers` in `json["sketch"]`), rebuilt only on `set()`.
    pub fn layers_shared(&self) -> Rc<BTreeMap<String, mcadr_sketch::SketchLayer>> {
        if let Some(l) = self.derived.borrow().layers.as_ref() {
            return Rc::clone(l);
        }
        let layers = Rc::new(
            self.json["sketch"]
                .get("layers")
                .and_then(|v| serde_json::from_value::<BTreeMap<String, mcadr_sketch::SketchLayer>>(v.clone()).ok())
                .unwrap_or_default(),
        );
        self.derived.borrow_mut().layers = Some(Rc::clone(&layers));
        layers
    }

    /// Fast check whether the sketch defines any layers at all.
    pub fn has_layers(&self) -> bool {
        !self.layers_shared().is_empty()
    }

    fn curve_layer_in<'a>(p: &'a Placed, name: &str) -> Option<&'a str> {
        p.lines
            .get(name)
            .and_then(|l| l.layer.as_deref())
            .or_else(|| p.arcs.get(name).and_then(|a| a.layer.as_deref()))
            .or_else(|| p.circles.get(name).and_then(|c| c.layer.as_deref()))
            .or_else(|| p.beziers.get(name).and_then(|b| b.layer.as_deref()))
    }

    /// Whether curve `name` belongs to a visible layer (fast-path `true` when no layers exist).
    pub fn is_visible_curve(&self, name: &str) -> bool {
        let layers = self.layers_shared();
        if layers.is_empty() {
            return true;
        }
        let Ok(p) = &self.placed else { return true };
        mcadr_sketch::layer_is_visible(&layers, Self::curve_layer_in(p, name))
    }

    /// Whether curve `name` belongs to a locked layer (fast-path `false` when no layers exist).
    pub fn is_locked_curve(&self, name: &str) -> bool {
        let layers = self.layers_shared();
        if layers.is_empty() {
            return false;
        }
        let Ok(p) = &self.placed else { return false };
        mcadr_sketch::layer_is_locked(&layers, Self::curve_layer_in(p, name))
    }

    fn compute_point_layer_sets(&self) -> (Rc<BTreeSet<String>>, Rc<BTreeSet<String>>) {
        let layers = self.layers_shared();
        if layers.is_empty() {
            let empty = Rc::new(BTreeSet::new());
            let mut d = self.derived.borrow_mut();
            d.locked_points = Some(Rc::clone(&empty));
            d.hidden_points = Some(Rc::clone(&empty));
            return (Rc::clone(&empty), empty);
        }
        let mut locked = BTreeSet::new();
        let mut on_hidden = BTreeSet::new();
        let mut on_visible = BTreeSet::new();
        if let Ok(p) = &self.placed {
            let mut record = |pts: &[&str], layer: Option<&str>| {
                let is_locked = mcadr_sketch::layer_is_locked(&layers, layer);
                let is_visible = mcadr_sketch::layer_is_visible(&layers, layer);
                for &pt in pts {
                    if is_locked {
                        locked.insert(pt.to_string());
                    }
                    if is_visible {
                        on_visible.insert(pt.to_string());
                    } else {
                        on_hidden.insert(pt.to_string());
                    }
                }
            };
            for l in p.lines.values() {
                record(&[&l.from, &l.to], l.layer.as_deref());
            }
            for a in p.arcs.values() {
                record(&[&a.center, &a.from, &a.to], a.layer.as_deref());
            }
            for c in p.circles.values() {
                match &c.through {
                    Some(th) => record(&[&c.center, th], c.layer.as_deref()),
                    None => record(&[&c.center], c.layer.as_deref()),
                }
            }
            for b in p.beziers.values() {
                record(&[&b.from, &b.c1, &b.c2, &b.to], b.layer.as_deref());
            }
        }
        for block in &self.text_loops {
            let is_locked = mcadr_sketch::layer_is_locked(&layers, block.layer.as_deref());
            let is_visible = mcadr_sketch::layer_is_visible(&layers, block.layer.as_deref());
            if is_locked {
                locked.insert(block.anchor.clone());
            }
            if is_visible {
                on_visible.insert(block.anchor.clone());
            } else {
                on_hidden.insert(block.anchor.clone());
            }
        }
        on_hidden.retain(|pt| pt != mcadr_ops::ORIGIN && !on_visible.contains(pt));
        let locked = Rc::new(locked);
        let hidden = Rc::new(on_hidden);
        let mut d = self.derived.borrow_mut();
        d.locked_points = Some(Rc::clone(&locked));
        d.hidden_points = Some(Rc::clone(&hidden));
        (locked, hidden)
    }

    pub fn locked_points_shared(&self) -> Rc<BTreeSet<String>> {
        if let Some(s) = self.derived.borrow().locked_points.as_ref() {
            return Rc::clone(s);
        }
        self.compute_point_layer_sets().0
    }

    pub fn hidden_points_shared(&self) -> Rc<BTreeSet<String>> {
        if let Some(s) = self.derived.borrow().hidden_points.as_ref() {
            return Rc::clone(s);
        }
        self.compute_point_layer_sets().1
    }

    /// Whether point `name` is visible (not exclusively on hidden layers).
    pub fn is_visible_point(&self, name: &str) -> bool {
        !self.has_layers() || !self.hidden_points_shared().contains(name)
    }

    /// Whether point `name` is locked by any incident curve/text on a locked layer.
    pub fn is_locked_point(&self, name: &str) -> bool {
        self.has_layers() && self.locked_points_shared().contains(name)
    }

    /// Whether `layer` already contains at least one sketched curve (`lines`, `arcs`, `circles`, `beziers`).
    pub fn layer_has_curves(&self, layer: &str) -> bool {
        let is_default = layer == mcadr_sketch::DEFAULT_LAYER;
        for kind in ["lines", "arcs", "circles", "beziers"] {
            if let Some(map) = self.json.get(kind).and_then(Json::as_object) {
                for val in map.values() {
                    let item_layer = val.get("layer").and_then(Json::as_str);
                    let matches = match item_layer {
                        Some(l) if !l.is_empty() => l == layer,
                        _ => is_default,
                    };
                    if matches {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Picks the next distinct color from [`LAYER_PALETTE`], avoiding `avoid` when possible.
    pub fn next_layer_color(&self, avoid: Option<[u8; 3]>) -> [u8; 3] {
        let layers = self.layers_shared();
        let start = (layers.len() + usize::from(avoid.is_some())) % LAYER_PALETTE.len();
        for offset in 0..LAYER_PALETTE.len() {
            let c = LAYER_PALETTE[(start + offset) % LAYER_PALETTE.len()];
            if Some(c) != avoid && !layers.values().any(|l| l.color == Some(c)) {
                return c;
            }
        }
        for offset in 0..LAYER_PALETTE.len() {
            let c = LAYER_PALETTE[(start + offset) % LAYER_PALETTE.len()];
            if Some(c) != avoid {
                return c;
            }
        }
        LAYER_PALETTE[start]
    }

    /// Creates a new layer (switching `active_layer` to it) and returns `edit_sketch` params.
    pub fn add_layer(&mut self, name: &str, color: Option<[u8; 3]>) -> Option<Json> {
        let name = name.trim();
        if name.is_empty() || name == mcadr_sketch::DEFAULT_LAYER || self.layers_shared().contains_key(name) {
            return None;
        }
        let layer = mcadr_sketch::SketchLayer { color, ..mcadr_sketch::SketchLayer::default() };
        self.active_layer = name.to_string();
        Some(self.set_layer(name, layer))
    }

    /// Updates properties of layer `name` and returns `edit_sketch` params.
    pub fn set_layer(&mut self, name: &str, layer: mcadr_sketch::SketchLayer) -> Json {
        let mut patch = serde_json::Map::new();
        patch.insert("layers".into(), json!({ name: layer }));
        self.apply(patch)
    }

    /// Removes layer `name` (moving its primitives back to `"0"`). Cannot remove `"0"`.
    pub fn remove_layer(&mut self, name: &str) -> Option<Json> {
        if name == mcadr_sketch::DEFAULT_LAYER || !self.layers_shared().contains_key(name) {
            return None;
        }
        if self.active_layer == name {
            self.active_layer = mcadr_sketch::DEFAULT_LAYER.to_string();
        }
        let mut patch = serde_json::Map::new();
        patch.insert("layers".into(), json!({ name: Json::Null }));
        Some(self.apply(patch))
    }

    /// Moves all currently selected curves to `layer` (`None` or `"0"` = default layer).
    pub fn move_selection_to_layer(&mut self, layer: Option<&str>) -> Option<Json> {
        let elements: Vec<String> = self
            .selected
            .iter()
            .filter_map(|p| match p {
                Pick::Curve(n) => Some(n.clone()),
                _ => None,
            })
            .collect();
        if elements.is_empty() {
            return None;
        }
        let target = layer.filter(|l| !l.is_empty() && *l != mcadr_sketch::DEFAULT_LAYER);
        let mut patch = serde_json::Map::new();
        patch.insert("set_layer".into(), json!({ "layer": target, "elements": elements }));
        Some(self.apply(patch))
    }

    /// Drops only coordinate-dependent caches on a drag frame, keeping `followed`, `groups`,
    /// `label_sizes` (and `drawn` when `json` was not mutated) warm.
    fn invalidate_drag(&mut self, json_mutated: bool) {
        let d = self.derived.get_mut();
        d.generation = d.generation.wrapping_add(1);
        d.labels = None;
        d.curves = None;
        d.laid = None;
        d.badges = None;
        if json_mutated {
            d.drawn = None;
        }
    }

    /// Tessellated polylines and 2D AABBs of every curve in the current placed sketch, cached
    /// until `placed` changes.
    pub(crate) fn curves_shared(&self) -> Rc<BTreeMap<String, CachedCurve>> {
        if let Some(c) = self.derived.borrow().curves.as_ref() {
            return Rc::clone(c);
        }
        let mut map = BTreeMap::new();
        if let Ok(p) = &self.placed {
            for n in p.lines.keys().chain(p.arcs.keys()).chain(p.circles.keys()).chain(p.beziers.keys()).chain(p.ellipses.keys()) {
                if let Some(points) = Self::curve_points(p, n) {
                    let (lo, hi) = points_aabb(&points);
                    map.insert(n.clone(), CachedCurve { points, lo, hi });
                }
            }
        }
        let curves = Rc::new(map);
        self.derived.borrow_mut().curves = Some(Rc::clone(&curves));
        curves
    }

    /// The sketch's own points (not projections'), by name, as drawn.
    fn drawn_shared(&self) -> Rc<BTreeMap<String, [f64; 2]>> {
        if let Some(d) = self.derived.borrow().drawn.as_ref() {
            return Rc::clone(d);
        }
        let drawn: BTreeMap<String, [f64; 2]> = self.json["sketch"]["points"]
            .as_object()
            .map(|m| m.iter().filter_map(|(n, v)| Some((n.clone(), [v[0].as_f64()?, v[1].as_f64()?]))).collect())
            .unwrap_or_default();
        let drawn = Rc::new(drawn);
        self.derived.borrow_mut().drawn = Some(Rc::clone(&drawn));
        drawn
    }

    fn drawn(&self) -> BTreeMap<String, [f64; 2]> {
        (*self.drawn_shared()).clone()
    }

    /// What is projected already: the feature (none: the first input) and the edge, vertex,
    /// face or element of it, or `section`.
    pub(crate) fn projected(&self) -> BTreeSet<(String, String)> {
        let first = self.context.inputs.first().map(|(n, _)| n.clone()).unwrap_or_default();
        let entries = self.json["project"].as_object().into_iter().flat_map(|m| m.values());
        entries
            .filter_map(|p| {
                let what = p["id"]
                    .as_str()
                    .or(p["element"].as_str())
                    .or(p["face"].as_str())
                    .or(p["blank"].as_str())
                    .or((p["section"] == true).then_some("section"))?;
                Some((p["from"].as_str().map_or_else(|| first.clone(), String::from), what.to_string()))
            })
            .collect()
    }

    fn projections(&self) -> Vec<String> {
        self.json["project"].as_object().map(|m| m.keys().cloned().collect()).unwrap_or_default()
    }

    /// The projection a name is of: the projection itself or one of its points.
    /// What dimension or constraint `pick` ties: its points and curves, as picks; nothing for
    /// any other pick.
    pub fn referred(&self, pick: &Pick) -> Vec<Pick> {
        let sketch = &self.json["sketch"];
        let c = match pick {
            Pick::Constraint(k) => &sketch["constraints"][*k],
            Pick::Measure(n) => &sketch["measures"][n],
            _ => return Vec::new(),
        };
        let mut out = Vec::new();
        for (key, point) in
            [("point", true), ("points", true), ("line", false), ("lines", false), ("arc", false), ("curve", false), ("curves", false)]
        {
            let names: Vec<&str> = match &c[key] {
                Json::String(n) => vec![n.as_str()],
                Json::Array(v) => v.iter().filter_map(Json::as_str).collect(),
                _ => continue,
            };
            for n in names {
                out.push(match self.projection_of(n) {
                    Some(p) => Pick::Projection(p),
                    None if point => Pick::Point(n.to_string()),
                    None => Pick::Curve(n.to_string()),
                });
            }
        }
        out
    }

    fn projection_of(&self, name: &str) -> Option<String> {
        self.projections().into_iter().find(|p| name == p || name.strip_prefix(p.as_str()).is_some_and(|r| r.starts_with('.')))
    }

    /// The groups, by name: the elements each holds.
    pub fn groups(&self) -> BTreeMap<String, Vec<String>> {
        (*self.groups_shared()).clone()
    }

    fn groups_shared(&self) -> Rc<BTreeMap<String, Vec<String>>> {
        if let Some(g) = self.derived.borrow().groups.as_ref() {
            return Rc::clone(g);
        }
        let groups = Rc::new(serde_json::from_value(self.json["sketch"]["groups"].clone()).unwrap_or_default());
        self.derived.borrow_mut().groups = Some(Rc::clone(&groups));
        groups
    }

    /// What group `g` holds, as picks: its points and curves.
    pub fn group_picks(&self, g: &str) -> Vec<Pick> {
        let points = &self.json["sketch"]["points"];
        let members = self.groups_shared().get(g).cloned().unwrap_or_default();
        members.into_iter().map(|n| if points.get(&n).is_some() { Pick::Point(n) } else { Pick::Curve(n) }).collect()
    }

    /// The copies of pattern `name`, as picks: what a click on its badge selects.
    pub fn pattern_copies(&self, name: &str) -> Vec<Pick> {
        let Ok(p) = &self.placed else { return Vec::new() };
        p.patterns
            .iter()
            .filter(|c| c.name == name)
            .flat_map(|c| c.at.iter().filter(|(k, _)| !(c.source && *k == [0, 0])).map(|(k, _)| Pick::Copy(c.name.clone(), *k)))
            .collect()
    }

    /// The group whose elements are exactly those selected, if one is.
    pub fn selected_group(&self) -> Option<String> {
        self.groups_shared()
            .keys()
            .find(|g| {
                let held = self.group_picks(g);
                held.len() == self.selected.len() && held.iter().all(|p| self.selected.contains(p))
            })
            .cloned()
    }

    /// `edit_sketch` parameters grouping the selected points and curves under a new name.
    pub fn group_selection(&mut self) -> Option<Json> {
        let members: Vec<&String> = self
            .selected
            .iter()
            .filter_map(|p| match p {
                Pick::Point(n) if n != mcadr_ops::ORIGIN => Some(n),
                Pick::Curve(n) => Some(n),
                _ => None,
            })
            .collect();
        if members.is_empty() {
            return None;
        }
        let mut patch = mcadr_model::SketchPatch::new(&self.json);
        let name = patch.fresh("g");
        patch.set("groups", &name, json!(members));
        Some(self.apply(patch.done()?))
    }

    /// `edit_sketch` parameters turning the selected curves into construction geometry, or back
    /// into profile geometry when all of them are construction already; none if no curve is
    /// selected. A projected curve too (D214): construction is its default, `false` puts it in
    /// the profile.
    pub fn toggle_construction(&mut self) -> Option<Json> {
        let sketch = &self.json["sketch"];
        let own: Vec<(&str, &String)> = self
            .selected
            .iter()
            .filter_map(|p| if let Pick::Curve(n) = p { Some(n) } else { None })
            .filter_map(|n| ["lines", "arcs", "circles"].into_iter().find(|k| sketch[*k].get(n).is_some()).map(|k| (k, n)))
            .collect();
        let placed = self.placed.as_ref().ok();
        let projected_construction = |n: &str| {
            placed.and_then(|p| {
                p.lines
                    .get(n)
                    .map(|l| l.construction)
                    .or(p.arcs.get(n).map(|a| a.construction))
                    .or(p.circles.get(n).map(|c| c.construction))
                    .or(p.ellipses.get(n).map(|e| e.construction))
            })
        };
        let projected: Vec<(&String, bool)> = self
            .selected
            .iter()
            .filter_map(|p| if let Pick::Projection(n) = p { Some(n) } else { None })
            .filter_map(|n| projected_construction(n).map(|c| (n, c)))
            .collect();
        if own.is_empty() && projected.is_empty() {
            return None;
        }
        let make = !(own.iter().all(|(k, n)| sketch[*k][n.as_str()]["construction"] == true) && projected.iter().all(|(_, c)| *c));
        let mut patch = serde_json::Map::new();
        for (k, n) in own {
            let mut curve = sketch[k][n.as_str()].clone();
            if let Some(fields) = curve.as_object_mut() {
                if make {
                    fields.insert("construction".into(), json!(true));
                } else {
                    fields.remove("construction");
                }
            }
            patch.entry(k).or_insert_with(|| json!({}))[n.as_str()] = curve;
        }
        for (n, _) in projected {
            let mut entry = self.json["project"][n.as_str()].clone();
            if let Some(fields) = entry.as_object_mut() {
                if make {
                    fields.remove("construction");
                } else {
                    fields.insert("construction".into(), json!(false));
                }
            }
            patch.entry("project").or_insert_with(|| json!({}))[n.as_str()] = entry;
        }
        Some(self.apply(patch))
    }

    /// `edit_sketch` parameters projecting the section of every body before the sketch that its
    /// plane crosses (D216, Inventor's Project Cut Edges), none projected yet; none if there is
    /// none, and why, if a body's section cannot be projected.
    pub fn project_sections(&mut self) -> Result<Option<Json>, String> {
        let Ok(placed) = &self.placed else { return Ok(None) };
        let frame = placed.frame;
        let done = self.projected();
        let mut patch = mcadr_model::SketchPatch::new(&self.json);
        let mut why = Vec::new();
        for (from, v) in &self.context.sources {
            let Some(body) = v.body().filter(|_| !done.contains(&(from.clone(), "section".into()))) else { continue };
            match mcadr_ops::crosses(body, &frame) {
                Ok(true) => {
                    let n = patch.fresh("cut");
                    patch.set("project", &n, json!({"from": from, "section": true}));
                }
                Ok(false) => {}
                Err(e) => why.push(format!("{from}: {e}")),
            }
        }
        match patch.done() {
            Some(p) => Ok(Some(self.apply(p))),
            None if why.is_empty() => Ok(None),
            None => Err(why.join("; ")),
        }
    }

    /// `edit_sketch` parameters taking group `g` apart: its elements stay.
    pub fn ungroup(&mut self, g: &str) -> Json {
        let mut patch = serde_json::Map::new();
        patch.insert("groups".into(), json!({ g: null }));
        self.apply(patch)
    }

    /// The sketch's own points of `picks`: the points, and the ends and centres of curves.
    fn points_of(&self, picks: &[Pick]) -> BTreeSet<String> {
        let sketch = &self.json["sketch"];
        let drawn = self.drawn_shared();
        let mut out = BTreeSet::new();
        for p in picks {
            if let Pick::Group(g) = p {
                out.extend(self.points_of(&self.group_picks(g)));
                continue;
            }
            let names: Vec<&Json> = match p {
                Pick::Point(n) => {
                    out.insert(n.clone());
                    Vec::new()
                }
                Pick::Curve(n) => ["lines", "arcs", "circles", "beziers"]
                    .iter()
                    .filter_map(|k| sketch[*k].get(n))
                    .flat_map(|c| ["from", "to", "center", "through", "c1", "c2"].map(|e| &c[e]))
                    .collect(),
                _ => Vec::new(),
            };
            out.extend(names.into_iter().filter_map(|n| n.as_str().map(String::from)));
        }
        out.retain(|n| drawn.contains_key(n));
        out
    }

    /// Starts a drag from sketch point `at`, as in Inventor: of the selection, if what is under
    /// the cursor is in it (all its points go together); else of the point or curve under the
    /// cursor. Not if nothing of it can move.
    pub fn start_drag(&mut self, at: [f64; 2]) -> bool {
        let Some(hover) = self.hover.clone() else { return false };
        if self.has_layers() {
            match &hover {
                Pick::Curve(n) if self.is_locked_curve(n) => return false,
                Pick::Point(n) if self.is_locked_point(n) => return false,
                _ => {}
            }
        }
        let Ok(placed) = &self.placed else { return false };
        let mut names = if self.selected.len() > 1 && self.selected.contains(&hover) {
            self.points_of(&self.selected)
        } else {
            self.points_of(std::slice::from_ref(&hover))
        };
        // Dragging a Bezier anchor carries its adjacent control handles with it (Corel/Illustrator).
        if let Pick::Point(ref pt) = hover {
            let drawn = self.drawn_shared();
            for b in placed.beziers.values() {
                if b.from == *pt && drawn.contains_key(&b.c1) {
                    names.insert(b.c1.clone());
                }
                if b.to == *pt && drawn.contains_key(&b.c2) {
                    names.insert(b.c2.clone());
                }
            }
        }
        if self.has_layers() {
            let locked = self.locked_points_shared();
            names.retain(|n| !locked.contains(n));
        }
        if !names.iter().any(|n| placed.solved.free.contains_key(n)) {
            return false;
        }
        let points: Vec<(String, [f64; 2])> =
            names.into_iter().filter_map(|n| placed.solved.points.get(&n).map(|q| [q.x, q.y]).map(|q| (n, q))).collect();
        let grab = match (&hover, &points[..]) {
            (Pick::Point(_), [(_, q)]) => *q,
            _ => at,
        };
        let drawn = (*self.drawn_shared()).clone();
        // Start from solved coordinates so unaffected components match `prev.solved.points` and
        // stay untouched during incremental drag solving.
        let current = drawn
            .iter()
            .map(|(n, &[x, y])| {
                let q = placed.solved.points.get(n).copied().unwrap_or(mcadr_math::Vec2::new(x, y));
                (n.clone(), q)
            })
            .collect();
        let prepared = self.prepare_drag_sketch();
        self.drag = Some(Drag { points, grab, drawn, current, prepared, onto: None, last: None, held: 0 });
        true
    }

    /// Aborts an active drag (e.g. tool switch or Escape), restoring points and 3D fill.
    pub fn cancel_drag(&mut self) {
        let Some(drag) = self.drag.take() else { return };
        if drag.prepared.is_none() {
            for (n, q) in &drag.drawn {
                self.json["sketch"]["points"][n] = json!(q);
            }
        }
        self.solve();
    }

    /// Moves what is dragged by the cursor's way to sketch point `p`: its points keep their
    /// places among themselves, the rest follow. One point goes under the cursor if the
    /// constraints let it; if not, as far along the direction it is free in (D89). Failing that,
    /// the solver places them as drawn there (what holds them does not move). A single point
    /// within `within` of another point (not one at the other end of its own curve) goes onto it.
    pub fn drag_to(&mut self, p: [f64; 2], within: f64) {
        let onto = self.onto(p, within);
        let Some(drag) = &mut self.drag else { return };
        drag.onto = onto.as_ref().map(|(j, _)| j.clone());
        let p = onto.map_or(p, |(_, q)| q);
        if drag.last == Some(p) {
            return;
        }
        let from = drag.last.unwrap_or(drag.grab);
        // A step that would turn a tangency over (a fillet inside out) or leave the sketch
        // unsolved is taken in smaller ones, each from the last; one that still would is not
        // taken: the drag stops short.
        if self.drag_frame(p) {
            return;
        }
        for k in 1..=DRAG_PARTS {
            let t = k as f64 / DRAG_PARTS as f64;
            if !self.drag_frame([from[0] + (p[0] - from[0]) * t, from[1] + (p[1] - from[1]) * t]) {
                break;
            }
        }
    }

    /// One frame of a drag, the cursor at `p`: false, and nothing changed, if it would turn a
    /// tangency over or leave the sketch unsolved.
    fn drag_frame(&mut self, p: [f64; 2]) -> bool {
        let Some(drag) = &self.drag else { return false };
        let (dx, dy) = (p[0] - drag.grab[0], p[1] - drag.grab[1]);
        let pins: Vec<(String, [f64; 2])> = drag.points.iter().map(|(n, q)| (n.clone(), [q[0] + dx, q[1] + dy])).collect();
        let candidate = drag.prepared.is_some().then(|| {
            let mut c = drag.current.clone();
            for (n, q) in &pins {
                c.insert(n.clone(), mcadr_math::Vec2::new(q[0], q[1]));
            }
            c
        });
        let fallback_before = if drag.prepared.is_none() {
            let before = self.json["sketch"]["points"].clone();
            for (n, q) in &pins {
                self.json["sketch"]["points"][n] = json!(q);
            }
            Some(before)
        } else {
            None
        };
        let held = self.drag.as_ref().map_or(0, |d| d.held);
        // The cursor's place first; while the dragged points cannot go there, only every few
        // frames: a place that cannot be had costs a solve that fails. Then the step along the
        // direction they are free in (D89): of a single point, from the sketch solved without a
        // pin (with one it would have none, and frames would alternate); of more, the first held
        // to one, as the last frame found it, if none is held fast. Last, the sketch solved from
        // where the cursor put them: nearest it.
        let mut placed = if held.is_multiple_of(HELD_RETRY) { self.drag_placed_with(candidate.as_ref(), &pins, true) } else { Err(String::new()) };
        let under = placed.is_ok();
        if placed.is_err() {
            let single = (pins.len() == 1).then(|| self.drag_placed_with(candidate.as_ref(), &[], false));
            let free = match &single {
                Some(Ok(pl)) => Some(pl),
                Some(Err(_)) => None,
                None => self.placed.as_ref().ok(),
            };
            // Only if every dragged point can move at all: a step of one held fast cannot be had.
            let along = free
                .filter(|pl| pins.iter().all(|(n, _)| pl.solved.free.contains_key(n)))
                .and_then(|pl| pins.iter().find_map(|(n, q)| Some((pl.solved.points.get(n).copied()?, pl.solved.free.get(n).copied()??, *q))));
            let now = |n: &str| self.placed.as_ref().ok().and_then(|pl| pl.solved.points.get(n).copied());
            if let Some((at, d, q)) = along {
                let t = (q[0] - at.x) * d.x + (q[1] - at.y) * d.y;
                let step: Option<Vec<(String, [f64; 2])>> = match &single {
                    Some(_) => Some(pins.iter().map(|(n, _)| (n.clone(), [at.x + d.x * t, at.y + d.y * t])).collect()),
                    None => pins.iter().map(|(n, _)| now(n).map(|c| (n.clone(), [c.x + d.x * t, c.y + d.y * t]))).collect(),
                };
                if let Some(step) = step {
                    placed = self.drag_placed_with(candidate.as_ref(), &step, true);
                }
            }
            if placed.is_err() {
                placed = match single {
                    Some(plain) => plain,
                    None => self.drag_placed_with(candidate.as_ref(), &[], true),
                };
            }
        }
        // A quick solve counts no freedom: a drag changes none, the last frame's stands.
        if let (Ok(new), Ok(old)) = (&mut placed, &self.placed) {
            new.solved.dof = old.solved.dof;
            new.solved.free = old.solved.free.clone();
        }
        let breaks = match (&placed, &self.placed) {
            (Ok(new), Ok(old)) => self.sides(new) != self.sides(old),
            (Err(_), Ok(_)) => true,
            _ => false,
        };
        if breaks {
            if let Some(before) = fallback_before {
                self.json["sketch"]["points"] = before;
            }
            return false;
        }
        // The next frame starts where this one left the points, not where they were drawn: what
        // follows the drag (a fillet) goes with it step by step (D241). The dragged points
        // themselves start where the cursor puts them.
        if let (Ok(pl), Some(drag)) = (&placed, &mut self.drag) {
            drag.last = Some(p);
            drag.held = if under { 0 } else { drag.held + 1 };
            for n in drag.drawn.keys() {
                if let Some(&q) = pl.solved.points.get(n) {
                    drag.current.insert(n.clone(), q);
                    if fallback_before.is_some() && !drag.points.iter().any(|(d, _)| d == n) {
                        self.json["sketch"]["points"][n] = json!([q.x, q.y]);
                    }
                }
            }
        }
        self.set_drag(placed);
        true
    }

    /// The side each tangency at a shared end is on (D241): of a line and an arc, which side of
    /// the line the arc's centre is; of two arcs, whether they touch inside or outside. The
    /// solver's equation there only makes the radius square to the line, either way round.
    fn sides(&self, p: &Placed) -> Vec<bool> {
        let at = |n: &str| p.solved.points.get(n).map(|v| [v.x, v.y]);
        let curve = |n: &str| match (p.lines.get(n), p.arcs.get(n)) {
            (Some(l), _) => Some(([l.from.as_str(), l.to.as_str()], None)),
            (_, Some(a)) => Some(([a.from.as_str(), a.to.as_str()], Some(a.center.as_str()))),
            _ => None,
        };
        let mut out = Vec::new();
        for c in self.json["sketch"]["constraints"].as_array().into_iter().flatten().filter(|c| c["type"] == "tangent") {
            let (Some(x), Some(y)) = (c["curves"][0].as_str().and_then(curve), c["curves"][1].as_str().and_then(curve)) else { continue };
            let Some(q) = x.0.iter().find(|e| y.0.contains(e)).and_then(|e| at(e)) else { continue };
            let side = match (x, y) {
                (([a, b], None), (_, Some(c))) | ((_, Some(c)), ([a, b], None)) => {
                    let (Some(a), Some(b), Some(c)) = (at(a), at(b), at(c)) else { continue };
                    (b[0] - a[0]) * (c[1] - q[1]) - (b[1] - a[1]) * (c[0] - q[0]) > 0.0
                }
                ((_, Some(c1)), (_, Some(c2))) => {
                    let (Some(c1), Some(c2)) = (at(c1), at(c2)) else { continue };
                    (c1[0] - q[0]) * (c2[0] - q[0]) + (c1[1] - q[1]) * (c2[1] - q[1]) > 0.0
                }
                _ => continue,
            };
            out.push(side);
        }
        out
    }

    /// What a single point dragged to `p` would go onto: the nearest point or middle of a line or
    /// an arc within `within`, but not itself, a point it shares a curve with, one standing there,
    /// or the middle of its own curve.
    fn onto(&self, p: [f64; 2], within: f64) -> Option<(Join, [f64; 2])> {
        let drag = self.drag.as_ref()?;
        let [(dragged, _)] = &drag.points[..] else { return None };
        let placed = self.placed.as_ref().ok()?;
        let sketch = &self.json["sketch"];
        let mates: BTreeSet<&str> = ["lines", "arcs", "circles"]
            .iter()
            .flat_map(|k| sketch[*k].as_object().into_iter().flat_map(|m| m.values()))
            .map(|c| [c["from"].as_str(), c["to"].as_str(), c["center"].as_str(), c["through"].as_str()])
            .filter(|ends| ends.contains(&Some(dragged.as_str())))
            .flat_map(|ends| ends.into_iter().flatten())
            .collect();
        // Nor a point standing where a mate does (the origin under a line's other end): joining
        // it would shrink the curve to nothing.
        let at_mate = |q: &mcadr_math::Vec2| {
            mates
                .iter()
                .filter_map(|m| placed.solved.points.get(*m))
                .any(|m| *m != placed.solved.points[dragged] && libm::hypot(q.x - m.x, q.y - m.y) <= within)
        };
        let points = placed
            .solved
            .points
            .iter()
            .filter(|(n, q)| !mates.contains(n.as_str()) && *n != dragged && !at_mate(q))
            .map(|(n, q)| (Join::Point(n.clone()), [q.x, q.y]));
        let own = |c: &Json| ["from", "to", "center", "through"].iter().any(|e| c[*e].as_str() == Some(dragged.as_str()));
        let middles = placed
            .lines
            .keys()
            .chain(placed.arcs.keys())
            .filter(|n| !["lines", "arcs"].iter().any(|k| sketch[*k].get(n.as_str()).is_some_and(own)))
            .filter_map(|n| Self::middle(placed, n).map(|m| (Join::Middle(n.clone()), m)));
        // Points first: of a tie, the point.
        points
            .chain(middles)
            .map(|(j, q)| (libm::hypot(q[0] - p[0], q[1] - p[1]), j, q))
            .filter(|(d, ..)| *d <= within)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, j, q)| (j, q))
    }

    /// Ends the drag: `edit_sketch` parameters writing every own point where it now stands, and
    /// joining a single point to the one it was dropped on; None if nothing changed. The window
    /// keeps showing the same until the model comes back.
    pub fn end_drag(&mut self) -> Option<Json> {
        // Let go where the dragged points could not go lately: the cursor's place tried once more
        // (D242), so they end under it if they can.
        if let Some(d) = &mut self.drag
            && d.held > 0
            && let Some(p) = d.last
        {
            d.held = 0;
            d.last = None;
            self.drag_frame(p);
        }
        let drag = self.drag.take()?;
        let Ok(placed) = &self.placed else { return None };
        let mut patch = serde_json::Map::new();
        for (n, d) in drag.drawn {
            if let Some(s) = placed.solved.points.get(&n)
                && [s.x, s.y] != d
            {
                patch.insert(n.clone(), json!([s.x, s.y]));
            }
        }
        let join = drag.onto.zip(drag.points.first().map(|(n, _)| n.clone())).map(|(onto, n)| match onto {
            Join::Point(q) => json!({"type": "coincident", "points": [q, n]}),
            Join::Middle(l) => json!({"type": "midpoint", "point": n, "line": l}),
        });
        if patch.is_empty() && join.is_none() {
            if self.fill.is_empty()
                && let Ok(p) = &self.placed
            {
                self.fill = fill(self.context.id, p).unwrap_or_default();
            }
            return None;
        }
        let mut params = serde_json::Map::new();
        if !patch.is_empty() {
            params.insert("points".into(), Json::Object(patch));
        }
        if let Some(c) = join {
            params.insert("add_constraints".into(), json!([c]));
        }
        Some(self.apply(params))
    }

    /// `edit_sketch` parameters removing what is selected, or None if nothing is.
    pub fn delete(&self) -> Option<Json> {
        let mut params = serde_json::Map::new();
        let mut remove = |key: &str, n: &str| {
            params.entry(key).or_insert_with(|| json!({}))[n] = Json::Null;
        };
        let mut constraints = Vec::new();
        let sketch = &self.json["sketch"];
        let has_layers = self.has_layers();
        let locked_pts = if has_layers { Some(self.locked_points_shared()) } else { None };
        for p in &self.selected {
            match p {
                // The model's origin is no point of the sketch's to remove.
                Pick::Point(n) if n == mcadr_ops::ORIGIN => {}
                Pick::Point(n) if locked_pts.as_ref().is_some_and(|s| s.contains(n)) => {}
                Pick::Point(n) => remove("points", n),
                Pick::Curve(n) if has_layers && self.is_locked_curve(n) => {}
                Pick::Curve(n) => {
                    let key = ["lines", "arcs", "circles", "beziers"].into_iter().find(|k| sketch[k].get(n).is_some()).unwrap_or("lines");
                    remove(key, n);
                }
                Pick::Measure(n) => remove("measures", n),
                Pick::Projection(n) => remove("project", n),
                Pick::Constraint(k) => constraints.extend(sketch["constraints"].get(*k).cloned()),
                Pick::Group(_) | Pick::Copy(..) | Pick::Pattern(_) => {}
            }
        }
        // Copies removed are left out of their patterns.
        let copies: Vec<(String, [i64; 2])> =
            self.selected.iter().filter_map(|p| if let Pick::Copy(n, k) = p { Some((n.clone(), *k)) } else { None }).collect();
        for (name, pattern) in self.patterns_changed(&copies, |p, k| {
            let skip = p["skip"].as_array_mut();
            match skip {
                Some(s) => s.push(json!(k)),
                None => p["skip"] = json!([k]),
            }
        }) {
            params.entry("patterns").or_insert_with(|| json!({}))[name] = pattern;
        }
        if !constraints.is_empty() {
            params.insert("remove_constraints".into(), json!(constraints));
        }
        if params.is_empty() {
            return None;
        }
        params.insert("name".into(), json!(self.feature));
        Some(Json::Object(params))
    }

    /// The mirror tool taken up on the selection: kept as it began, the axis clicked next (D244).
    pub fn start_mirror(&mut self) {
        let picked = self.selected.clone();
        self.draft.take_up(crate::draw::Tool::Mirror);
        self.draft.mirrored = picked;
    }

    /// The patterns `copies` are of, each as its JSON with `change` made for each of its copies.
    pub fn patterns_changed(&self, copies: &[(String, [i64; 2])], mut change: impl FnMut(&mut Json, [i64; 2])) -> BTreeMap<String, Json> {
        let mut out: BTreeMap<String, Json> = BTreeMap::new();
        for (name, k) in copies {
            let Some(p) = self.json["sketch"]["patterns"].get(name) else { continue };
            change(out.entry(name.clone()).or_insert_with(|| p.clone()), *k);
        }
        out
    }

    /// The copy of a pattern under pixel offset `(dx, dy)`: the cursor taken back into the
    /// cell's place, near one of its curves. Not the cell itself.
    pub fn copy_at(&self, dx: f64, dy: f64, height: f64) -> Option<Pick> {
        self.copy_curve_at(dx, dy, height).map(|(c, k, _, _)| Pick::Copy(c.name.clone(), k))
    }

    /// [`Self::copy_at`], with where the copy goes and the curve of its cell the cursor is near.
    fn copy_curve_at(&self, dx: f64, dy: f64, height: f64) -> Option<(&mcadr_ops::Copies, [i64; 2], &mcadr_ops::Place, &String)> {
        let p = self.placed.as_ref().ok()?;
        let cached_curves = self.curves_shared();
        let q = self.camera.at(dx, dy, height);
        let near = NEAR_CURVE * self.camera.per_pixel(height);
        for c in &p.patterns {
            let curves: Vec<(&String, &CachedCurve)> = c.cell.iter().filter_map(|n| Some((n, cached_curves.get(n)?))).collect();
            let lo = curves.iter().fold([f64::INFINITY; 2], |m, (_, cv)| [m[0].min(cv.lo[0]), m[1].min(cv.lo[1])]);
            let hi = curves.iter().fold([f64::NEG_INFINITY; 2], |m, (_, cv)| [m[0].max(cv.hi[0]), m[1].max(cv.hi[1])]);
            for (k, place) in c.at.iter().rev() {
                if c.source && *k == [0, 0] {
                    continue;
                }
                let (u, t) = ([q[0] - place.by.x, q[1] - place.by.y], place.turn);
                let v = (t.x * u[0] + t.y * u[1], t.x * u[1] - t.y * u[0]);
                if v.0 < lo[0] - near || v.0 > hi[0] + near || v.1 < lo[1] - near || v.1 > hi[1] + near {
                    continue;
                }
                if let Some((n, _)) =
                    curves.iter().find(|(_, cv)| cv.points.windows(2).any(|w| segment_distance(v, (w[0][0], w[0][1]), (w[1][0], w[1][1])) <= near))
                {
                    return Some((c, *k, place, n));
                }
            }
        }
        None
    }

    /// What a click of the measure tool at pixel offset `(dx, dy)` takes (D177): a point, a
    /// curve, a copy's end or curve, or else the region around the cursor.
    pub fn measure_at(&self, dx: f64, dy: f64, height: f64) -> Option<Taken> {
        let p = self.placed.as_ref().ok()?;
        if let Some(n) = self.point_at(dx, dy, height) {
            let v = p.solved.points.get(&n)?;
            return Some(Taken::Shape(Shape::Point([v.x, v.y])));
        }
        if let Some(n) = self.curve_at(dx, dy, height) {
            return Self::shape(p, &n, None).map(Taken::Shape);
        }
        if let Some((_, _, place, n)) = self.copy_curve_at(dx, dy, height) {
            let shape = Self::shape(p, n, Some(place))?;
            let ends = match shape {
                Shape::Line(a, b) | Shape::Arc { from: a, to: b, .. } => vec![a, b],
                _ => Vec::new(),
            };
            let end = ends.into_iter().find(|e| {
                let (x, y) = self.camera.offset(*e, height);
                libm::hypot(x - dx, y - dy) <= NEAR_POINT
            });
            return Some(Taken::Shape(end.map_or(shape, Shape::Point)));
        }
        let mut regions = mcadr_ops::profile_regions(self.context.id, p).ok()?;
        let k = crate::measure::region_at(&regions, self.camera.at(dx, dy, height))?;
        Some(Taken::Region(regions.swap_remove(k)))
    }

    /// The curves of the contour around the point `dx, dy` from the view's centre, if any.
    pub fn contour_picks(&self, dx: f64, dy: f64, height: f64) -> Vec<Pick> {
        let Ok(p) = &self.placed else { return Vec::new() };
        let [x, y] = self.camera.at(dx, dy, height);
        mcadr_ops::contour_at(self.context.id, p, mcadr_math::Vec2::new(x, y)).unwrap_or_default().into_iter().map(Pick::Curve).collect()
    }

    /// Curve `name` of the placed sketch as a shape to measure, moved to a copy's `place`.
    fn shape(p: &Placed, name: &str, place: Option<&mcadr_ops::Place>) -> Option<Shape> {
        let at = |n: &str| {
            let v = *p.solved.points.get(n)?;
            let v = place.map_or(v, |pl| pl.apply(v));
            Some([v.x, v.y])
        };
        if let Some(l) = p.lines.get(name) {
            return Some(Shape::Line(at(&l.from)?, at(&l.to)?));
        }
        if let Some(a) = p.arcs.get(name) {
            return Some(Shape::Arc { center: at(&a.center)?, from: at(&a.from)?, to: at(&a.to)? });
        }
        let c = p.circles.get(name)?;
        Some(Shape::Circle { center: at(&c.center)?, radius: 0.5 * c.diameter.value()? })
    }

    /// The outline of copy `k` of pattern `c`: its cell's curves moved there.
    pub(crate) fn copy_outline(p: &Placed, c: &mcadr_ops::Copies, place: &mcadr_ops::Place) -> Vec<Vec<[f64; 2]>> {
        c.cell
            .iter()
            .filter_map(|n| Self::curve_points(p, n))
            .map(|pts| {
                pts.into_iter()
                    .map(|q| {
                        let v = place.apply(mcadr_math::Vec2::new(q[0], q[1]));
                        [v.x, v.y]
                    })
                    .collect()
            })
            .collect()
    }

    /// [`Self::curve_points`], for the pattern menu.
    pub fn curve_points_of(p: &Placed, name: &str) -> Option<Vec<[f64; 2]>> {
        Self::curve_points(p, name)
    }

    /// The points of a curve of the placed sketch, in order, as polyline points: a line its two
    /// ends, an arc or circle chords (64 a turn).
    pub(crate) fn curve_points(p: &Placed, name: &str) -> Option<Vec<[f64; 2]>> {
        let at = |n: &str| p.solved.points.get(n).map(|v| [v.x, v.y]);
        if let Some(l) = p.lines.get(name) {
            return Some(vec![at(&l.from)?, at(&l.to)?]);
        }
        if let Some(b) = p.beziers.get(name) {
            let (p0, c1, c2, p3) =
                (*p.solved.points.get(&b.from)?, *p.solved.points.get(&b.c1)?, *p.solved.points.get(&b.c2)?, *p.solved.points.get(&b.to)?);
            let seg = mcadr_sketch::CurveSeg::Cubic(p0, c1, c2, p3);
            const STEPS: usize = 32;
            return Some(
                (0..=STEPS)
                    .map(|k| {
                        let q = seg.eval(k as f64 / STEPS as f64);
                        [q.x, q.y]
                    })
                    .collect(),
            );
        }
        if let Some(e) = p.ellipses.get(name) {
            let c = p.solved.points.get(&e.center)?;
            let (start, sweep) = match &e.ends {
                Some([f, t]) => {
                    let (f, t) = (e.parameter(*c, *p.solved.points.get(f)?), e.parameter(*c, *p.solved.points.get(t)?));
                    let sweep = (t - f).rem_euclid(TAU);
                    (f, if sweep == 0.0 { TAU } else { sweep })
                }
                None => (0.0, TAU),
            };
            let n = (sweep / TAU * 64.0).ceil().max(1.0) as usize;
            return Some((0..=n).map(|k| e.at(*c, start + sweep * k as f64 / n as f64)).map(|q| [q.x, q.y]).collect());
        }
        let (c, r, start, sweep) = if let Some(a) = p.arcs.get(name) {
            let (c, f, t) = (at(&a.center)?, at(&a.from)?, at(&a.to)?);
            let start = libm::atan2(f[1] - c[1], f[0] - c[0]);
            let sweep = (libm::atan2(t[1] - c[1], t[0] - c[0]) - start).rem_euclid(TAU);
            (c, libm::hypot(f[0] - c[0], f[1] - c[1]), start, if sweep == 0.0 { TAU } else { sweep })
        } else {
            let k = p.circles.get(name)?;
            (at(&k.center)?, 0.5 * k.diameter.value()?, 0.0, TAU)
        };
        let n = (sweep / TAU * 64.0).ceil().max(1.0) as usize;
        Some(
            (0..=n)
                .map(|k| {
                    let (sn, cs) = libm::sincos(start + sweep * k as f64 / n as f64);
                    [c[0] + r * cs, c[1] + r * sn]
                })
                .collect(),
        )
    }

    /// The middle of a curve: of a line between its ends, of an arc halfway round it (on its
    /// bisector, D210), of a circle on it.
    pub(crate) fn middle(p: &Placed, name: &str) -> Option<[f64; 2]> {
        if let Some(a) = p.arcs.get(name) {
            let at = |n: &str| p.solved.points.get(n).map(|v| [v.x, v.y]);
            let (c, f, t) = (at(&a.center)?, at(&a.from)?, at(&a.to)?);
            let start = libm::atan2(f[1] - c[1], f[0] - c[0]);
            let sweep = (libm::atan2(t[1] - c[1], t[0] - c[0]) - start).rem_euclid(TAU);
            let (sn, cs) = libm::sincos(start + 0.5 * sweep);
            let r = libm::hypot(f[0] - c[0], f[1] - c[1]);
            return Some([c[0] + r * cs, c[1] + r * sn]);
        }
        let v = Self::curve_points(p, name)?;
        Some(match v[..] {
            [a, b] => [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5],
            _ => v[v.len() / 2],
        })
    }

    /// The points a curve is drawn through: free if any of them is.
    fn curve_ends(p: &Placed, name: &str) -> Vec<String> {
        if let Some(l) = p.lines.get(name) {
            return vec![l.from.clone(), l.to.clone()];
        }
        if let Some(a) = p.arcs.get(name) {
            return vec![a.center.clone(), a.from.clone(), a.to.clone()];
        }
        if let Some(b) = p.beziers.get(name) {
            return vec![b.from.clone(), b.c1.clone(), b.c2.clone(), b.to.clone()];
        }
        if let Some(e) = p.ellipses.get(name) {
            return std::iter::once(e.center.clone()).chain(e.ends.iter().flatten().cloned()).collect();
        }
        p.circles.get(name).map(|c| std::iter::once(&c.center).chain(c.through.iter()).cloned().collect()).unwrap_or_default()
    }

    /// Where dimension `c` (a constraint or a reference dimension, as written) stands on placed
    /// sketch `p`: its label's place (by its points, its line, or its arc) and its dimension line
    /// (D243): from a point square to the line; between two points; a horizontal or vertical one
    /// level with the label, with extension lines from both points, as drawn. One place for the
    /// labels and the dimension being placed.
    pub(crate) fn place(&self, p: &Placed, c: &Json) -> Option<([f64; 2], Segments)> {
        let at = |n: &Json| n.as_str().and_then(|n| p.solved.points.get(n)).map(|v| [v.x, v.y]);
        let mid = |a: [f64; 2], b: [f64; 2]| [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5];
        let line = |n: &Json| n.as_str().and_then(|n| Self::curve_points(p, n)).filter(|v| v.len() == 2).map(|v| (v[0], v[1]));

        match c["type"].as_str()? {
            "distance" => {
                let (a, b) = (at(&c["points"][0])?, at(&c["points"][1])?);
                Some((mid(a, b), vec![[a, b]]))
            }
            kind @ ("horizontal_distance" | "vertical_distance") => {
                let (a, b) = (at(&c["points"][0])?, at(&c["points"][1])?);
                let m = mid(a, b);
                let k = usize::from(kind == "horizontal_distance");
                let on = |q: [f64; 2]| if k == 1 { [q[0], m[1]] } else { [m[0], q[1]] };
                Some((m, vec![[a, on(a)], [on(a), on(b)], [on(b), b]]))
            }
            "length" => c["line"].as_str().and_then(|n| Self::middle(p, n)).map(|m| (m, Vec::new())),
            "point_line" => {
                let (q, (a, b)) = (at(&c["point"])?, line(&c["line"])?);
                // Between parallel lines (the point an end of one, as the dimension tool
                // writes it): across a third of where they overlap, as drawings place them, not
                // down whatever side runs through the point; two such dimensions across a
                // rectangle then stand apart, and so do their labels.
                let (n, target) = (c["point"].as_str()?, c["line"].as_str()?);
                let side = p.lines.iter().filter(|(m, l)| m.as_str() != target && (l.from == n || l.to == n)).find_map(|(_, l)| {
                    let (f, t) = (at(&json!(l.from))?, at(&json!(l.to))?);
                    crate::draw::parallel([t[0] - f[0], t[1] - f[1]], [b[0] - a[0], b[1] - a[1]]).then_some((f, t))
                });
                match side {
                    Some((f, t)) => {
                        let u = [b[0] - a[0], b[1] - a[1]];
                        let along = |x: [f64; 2]| ((x[0] - a[0]) * u[0] + (x[1] - a[1]) * u[1]) / (u[0] * u[0] + u[1] * u[1]);
                        let (sf, st) = (along(f), along(t));
                        let (lo, hi) = (sf.min(st).max(0.0), sf.max(st).min(1.0));
                        let s = if lo <= hi { lo + (hi - lo) / 3.0 } else { sf + (st - sf) / 3.0 };
                        let on = [a[0] + u[0] * s, a[1] + u[1] * s];
                        let from = foot(on, f, t);
                        Some((mid(from, on), vec![[from, on]]))
                    }
                    None => {
                        let f = foot(q, a, b);
                        Some((mid(q, f), vec![[q, f]]))
                    }
                }
            }
            "angle" => Some((angle_spot(line(&c["lines"][0])?, line(&c["lines"][1])?), Vec::new())),
            "radius" | "arc_length" | "arc_angle" => c["arc"].as_str().and_then(|n| Self::middle(p, n)).map(|m| (m, Vec::new())),
            _ => None,
        }
    }

    /// Labels of the dimensions and reference dimensions, placed by what they measure.
    #[cfg(test)]
    pub fn labels(&self) -> Vec<Label> {
        (*self.labels_shared()).clone()
    }

    fn labels_shared(&self) -> Rc<Vec<Label>> {
        if let Some(l) = self.derived.borrow().labels.as_ref() {
            return Rc::clone(l);
        }
        let labels = Rc::new(self.compute_labels());
        self.derived.borrow_mut().labels = Some(Rc::clone(&labels));
        labels
    }

    fn compute_labels(&self) -> Vec<Label> {
        let Ok(p) = &self.placed else { return Vec::new() };
        let lookup = |n: &str| self.params.get(n).copied().ok_or_else(|| mcadr_math::expr::ExprError::Unknown(n.to_string()));
        let shown = |v: &Json| match v {
            Json::String(e) => {
                let value = serde_json::from_value::<mcadr_math::expr::Num>(v.clone()).ok().and_then(|n| n.resolve(&lookup).ok());
                value.map_or_else(|| e.clone(), |x| format!("{e} = {}", short(x)))
            }
            v => v.as_f64().map_or_else(String::new, short),
        };
        // An angle reads by its °: the window's font has no ∠.
        let prefix = |c: &Json| if c["type"] == "radius" { "R" } else { "" };
        let mut out = Vec::new();
        for (k, c) in self.json["sketch"]["constraints"].as_array().into_iter().flatten().enumerate() {
            let value = c.get("value").or_else(|| c.get("degrees"));
            if let (Some(v), Some((at, line))) = (value, self.place(p, c)) {
                out.push(Label {
                    pick: Pick::Constraint(k),
                    at,
                    line,
                    text: format!("{}{}{}", prefix(c), shown(v), if matches!(c["type"].as_str(), Some("angle" | "arc_angle")) { "°" } else { "" }),
                    sign: Sign::of(&c["type"]),
                });
            }
        }
        for (n, c) in self.json["sketch"]["measures"].as_object().into_iter().flatten() {
            if let (Some((at, line)), Some(v)) = (self.place(p, c), p.solved.measures.get(n)) {
                out.push(Label {
                    pick: Pick::Measure(n.clone()),
                    at,
                    line,
                    text: format!("({}{})", prefix(c), short(*v)),
                    sign: Sign::of(&c["type"]),
                });
            }
        }
        let followed = self.followed_circles_shared();
        let curves = self.curves_shared();
        for (n, c) in p.circles.iter().filter(|(n, _)| !followed.contains_key(*n)) {
            if let Some(cv) = curves.get(n) {
                let v = &cv.points;
                let d = self.json["sketch"]["circles"][n]["diameter"].clone();
                let text = if d.is_null() || c.through.is_some() { short(c.diameter.value().unwrap_or(0.0)) } else { shown(&d) };
                // Ø: the window's font has no ⌀.
                let text = if c.through.is_some() { format!("(Ø{text})") } else { format!("Ø{text}") };
                out.push(Label { pick: Pick::Curve(n.clone()), at: v[v.len() / 4], line: Vec::new(), text, sign: None });
            }
        }
        out
    }

    /// The circles equal to another, each by the one whose diameter it takes: they show no
    /// diameter of their own.
    pub fn followed_circles(&self) -> BTreeMap<String, String> {
        (*self.followed_circles_shared()).clone()
    }

    fn followed_circles_shared(&self) -> Rc<BTreeMap<String, String>> {
        if let Some(f) = self.derived.borrow().followed.as_ref() {
            return Rc::clone(f);
        }
        let followed = Rc::new(
            serde_json::from_value::<mcadr_sketch::Sketch>(self.json["sketch"].clone())
                .ok()
                .and_then(|s| s.followed_circles().ok())
                .unwrap_or_default(),
        );
        self.derived.borrow_mut().followed = Some(Rc::clone(&followed));
        followed
    }

    fn laid_out_shared(&self, height: f64, size: impl Fn(&str) -> (f64, f64)) -> Rc<Vec<Laid>> {
        if !self.modes.dimensions && self.draft.tool != crate::draw::Tool::Dimension {
            return Rc::new(Vec::new());
        }
        let key = LaidKey {
            center: [self.camera.center[0].to_bits(), self.camera.center[1].to_bits()],
            half_height: self.camera.half_height.to_bits(),
            height: height.to_bits(),
            modes: self.modes,
            dimension_tool: self.draft.tool == crate::draw::Tool::Dimension,
            generation: self.generation(),
        };
        let labels = self.labels_shared();
        let cached = {
            let d = self.derived.borrow();
            d.laid.as_ref().and_then(|c| (c.key == key && c.sizes.len() == labels.len()).then(|| (Rc::clone(&c.sizes), Rc::clone(&c.value))))
        };
        if let Some((sizes, value)) = cached {
            let same = labels.iter().zip(sizes.iter()).all(|(l, &(wb, hb))| {
                let (w, h) = size(&l.text);
                w.to_bits() == wb && h.to_bits() == hb
            });
            if same {
                return value;
            }
        }
        let mut placed: Vec<Laid> = Vec::with_capacity(labels.len());
        let mut sizes = Vec::with_capacity(labels.len());
        for l in labels.iter() {
            let (w, h) = size(&l.text);
            sizes.push((w.to_bits(), h.to_bits()));
            let w = if l.sign.is_some() { w + SIGN } else { w };
            let (x, mut y) = self.camera.offset(l.at, height);
            while placed.iter().any(|(_, (px, py), (pw, ph))| (x - px).abs() * 2.0 < w + pw && (y - py).abs() * 2.0 < h + ph) {
                y += h + 1.0;
            }
            placed.push((l.clone(), (x, y), (w, h)));
        }
        let sizes = Rc::new(sizes);
        let value = Rc::new(placed);
        self.derived.borrow_mut().laid = Some(LaidCache { key, sizes: Rc::clone(&sizes), value: Rc::clone(&value) });
        value
    }

    /// The labels as shown in a picture `height` tall: each at its pixel offset from the middle,
    /// with its size (`size` of its text, padded). One that would cover an earlier one moves
    /// down until it does not: two dimensions between the same points both read.
    pub fn laid_out(&self, height: f64, size: impl Fn(&str) -> (f64, f64)) -> Vec<Laid> {
        (*self.laid_out_shared(height, size)).clone()
    }

    /// What is under pixel offset `(dx, dy)` from the middle of a picture `height` tall: a point
    /// first, then a constraint's badge, then a label, then a curve.
    pub fn hit(&self, dx: f64, dy: f64, height: f64, label_size: impl Fn(&str) -> (f64, f64)) -> Option<Pick> {
        let badges = self.badges_shared(height);
        if let Some(b) = badges.iter().find(|b| (dx - b.at.0).abs() <= BADGE * 0.5 && (dy - b.at.1).abs() <= BADGE * 0.5) {
            return Some(b.pick.clone());
        }
        // Labels over points: a dimension's text stands by a point, and the point's grab (its
        // own name's label on it) would take the click out of the digits (D287).
        let laid = self.laid_out_shared(height, label_size);
        for (l, (x, y), (w, h)) in laid.iter() {
            if (dx - x).abs() <= w * 0.5 + NEAR_LABEL && (dy - y).abs() <= h * 0.5 + NEAR_LABEL {
                return Some(l.pick.clone());
            }
        }
        if let Some(n) = self.point_at(dx, dy, height) {
            return Some(self.projection_of(&n).map_or(Pick::Point(n), Pick::Projection));
        }
        self.curve_at(dx, dy, height)
            .map(|n| self.projection_of(&n).map_or(Pick::Curve(n), Pick::Projection))
            .or_else(|| self.copy_at(dx, dy, height))
    }

    /// Pure Bezier handle points (`c1`/`c2` not used as endpoints of any curve) and the subset of
    /// them belonging to currently active (selected, hovered or dragged) Bezier curves.
    fn bezier_handle_sets<'a>(&self, p: &'a Placed) -> (BTreeSet<&'a str>, BTreeSet<&'a str>) {
        if p.beziers.is_empty() {
            return (BTreeSet::new(), BTreeSet::new());
        }
        let mut pure: BTreeSet<&'a str> = BTreeSet::new();
        for b in p.beziers.values() {
            pure.insert(b.c1.as_str());
            pure.insert(b.c2.as_str());
        }
        for l in p.lines.values() {
            pure.remove(l.from.as_str());
            pure.remove(l.to.as_str());
        }
        for a in p.arcs.values() {
            pure.remove(a.center.as_str());
            pure.remove(a.from.as_str());
            pure.remove(a.to.as_str());
        }
        for c in p.circles.values() {
            pure.remove(c.center.as_str());
            if let Some(th) = &c.through {
                pure.remove(th.as_str());
            }
        }
        for b in p.beziers.values() {
            pure.remove(b.from.as_str());
            pure.remove(b.to.as_str());
        }
        let mut active: BTreeSet<&'a str> = BTreeSet::new();
        let is_picked = |pick: &Pick| self.selected.contains(pick) || self.hover.as_ref() == Some(pick);
        for (name, b) in &p.beziers {
            let show = is_picked(&Pick::Curve(name.clone()))
                || [&b.from, &b.c1, &b.c2, &b.to].iter().any(|pt| is_picked(&Pick::Point((*pt).clone())))
                || self.drag.as_ref().is_some_and(|d| d.points.iter().any(|(pt, _)| pt == &b.from || pt == &b.c1 || pt == &b.c2 || pt == &b.to));
            if show {
                if pure.contains(b.c1.as_str()) {
                    active.insert(b.c1.as_str());
                }
                if pure.contains(b.c2.as_str()) {
                    active.insert(b.c2.as_str());
                }
            }
        }
        (pure, active)
    }

    /// Whether point `pt` is an anchor (`from`/`to`) of at least one Bezier curve in the sketch.
    pub fn is_bezier_anchor(&self, pt: &str) -> bool {
        self.placed.as_ref().is_ok_and(|p| p.beziers.values().any(|b| b.from == pt || b.to == pt))
    }

    /// Switches a Bezier anchor point `pt` between corner (cusp), smooth (G1 tangent) and
    /// symmetric (C1 equal-length tangent) node modes, like CorelDraw / Illustrator.
    pub fn set_bezier_node_kind(&mut self, pt: &str, kind: BezierNodeKind) -> Option<Json> {
        let p = self.placed.as_ref().ok()?.clone();
        if self.is_locked_point(pt) {
            return None;
        }
        let pos = |n: &str| p.solved.points.get(n).map(|v| [v.x, v.y]);
        let anchor = pos(pt)?;
        let bez_handles: Vec<(String, String)> = p
            .beziers
            .iter()
            .filter_map(|(name, b)| {
                if b.from == pt {
                    Some((name.clone(), b.c1.clone()))
                } else if b.to == pt {
                    Some((name.clone(), b.c2.clone()))
                } else {
                    None
                }
            })
            .collect();
        let adj_lines: Vec<(String, String)> = p
            .lines
            .iter()
            .filter_map(|(name, l)| {
                if l.from == pt {
                    Some((name.clone(), l.to.clone()))
                } else if l.to == pt {
                    Some((name.clone(), l.from.clone()))
                } else {
                    None
                }
            })
            .collect();
        let incident_curves: BTreeSet<&str> = bez_handles.iter().map(|(n, _)| n.as_str()).chain(adj_lines.iter().map(|(n, _)| n.as_str())).collect();
        let existing_tangents: Vec<Json> = self.json["sketch"]["constraints"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| {
                c["type"] == "tangent"
                    && c["curves"]
                        .as_array()
                        .is_some_and(|arr| arr.len() == 2 && arr.iter().all(|v| v.as_str().is_some_and(|s| incident_curves.contains(s))))
            })
            .cloned()
            .collect();
        let mut patch = serde_json::Map::new();
        match kind {
            BezierNodeKind::Corner => {
                if existing_tangents.is_empty() {
                    return None;
                }
                patch.insert("remove_constraints".into(), json!(existing_tangents));
                Some(self.apply(patch))
            }
            BezierNodeKind::Smooth | BezierNodeKind::Symmetric => {
                let mut pts_patch = serde_json::Map::new();
                let mut add_c = Vec::new();
                let has_tangent = |a: &str, b: &str| {
                    existing_tangents.iter().any(|c| {
                        c["curves"].as_array().is_some_and(|arr| {
                            let pair = (arr.first().and_then(Json::as_str), arr.get(1).and_then(Json::as_str));
                            pair == (Some(a), Some(b)) || pair == (Some(b), Some(a))
                        })
                    })
                };
                if bez_handles.len() >= 2 {
                    let (n1, h1) = &bez_handles[0];
                    let (n2, h2) = &bez_handles[1];
                    let p1 = pos(h1)?;
                    let p2 = pos(h2)?;
                    let v1 = [p1[0] - anchor[0], p1[1] - anchor[1]];
                    let v2 = [p2[0] - anchor[0], p2[1] - anchor[1]];
                    let d = [v1[0] - v2[0], v1[1] - v2[1]];
                    let dlen = libm::hypot(d[0], d[1]);
                    let dir = if dlen > 1e-9 {
                        [d[0] / dlen, d[1] / dlen]
                    } else {
                        let l1 = libm::hypot(v1[0], v1[1]);
                        if l1 > 1e-9 { [v1[0] / l1, v1[1] / l1] } else { [1.0, 0.0] }
                    };
                    let l1 = libm::hypot(v1[0], v1[1]).max(1.0);
                    let l2 = libm::hypot(v2[0], v2[1]).max(1.0);
                    let (r1, r2) = if kind == BezierNodeKind::Symmetric {
                        let m = 0.5 * (l1 + l2);
                        (m, m)
                    } else {
                        (l1, l2)
                    };
                    pts_patch.insert(h1.clone(), json!([anchor[0] + dir[0] * r1, anchor[1] + dir[1] * r1]));
                    pts_patch.insert(h2.clone(), json!([anchor[0] - dir[0] * r2, anchor[1] - dir[1] * r2]));
                    if !has_tangent(n1, n2) {
                        add_c.push(json!({"type": "tangent", "curves": [n1, n2]}));
                    }
                } else if let (Some((nb, hb)), Some((nl, other))) = (bez_handles.first(), adj_lines.first()) {
                    let pb = pos(hb)?;
                    let po = pos(other)?;
                    let ld = [anchor[0] - po[0], anchor[1] - po[1]];
                    let llen = libm::hypot(ld[0], ld[1]);
                    if llen <= 1e-9 {
                        return None;
                    }
                    let u = [ld[0] / llen, ld[1] / llen];
                    let v = [pb[0] - anchor[0], pb[1] - anchor[1]];
                    let r = libm::hypot(v[0], v[1]).max(1.0);
                    let sign = if v[0] * u[0] + v[1] * u[1] < 0.0 { -1.0 } else { 1.0 };
                    pts_patch.insert(hb.clone(), json!([anchor[0] + sign * u[0] * r, anchor[1] + sign * u[1] * r]));
                    if !has_tangent(nb, nl) {
                        add_c.push(json!({"type": "tangent", "curves": [nb, nl]}));
                    }
                } else {
                    return None;
                }
                if !pts_patch.is_empty() {
                    patch.insert("points".into(), Json::Object(pts_patch));
                }
                if !add_c.is_empty() {
                    patch.insert("add_constraints".into(), json!(add_c));
                }
                if patch.is_empty() {
                    return None;
                }
                Some(self.apply(patch))
            }
        }
    }

    /// The point under pixel offset `(dx, dy)`, by its own name (a projection's too).
    pub fn point_at(&self, dx: f64, dy: f64, height: f64) -> Option<String> {
        let p = self.placed.as_ref().ok()?;
        let hidden = if self.has_layers() { Some(self.hidden_points_shared()) } else { None };
        let (pure_handles, visible_handles) = self.bezier_handle_sets(p);
        p.solved
            .points
            .iter()
            .filter(|(n, _)| {
                hidden.as_ref().is_none_or(|h| !h.contains(*n)) && (!pure_handles.contains(n.as_str()) || visible_handles.contains(n.as_str()))
            })
            .map(|(n, v)| {
                let (x, y) = self.camera.offset([v.x, v.y], height);
                (libm::hypot(x - dx, y - dy), n)
            })
            .filter(|(d, _)| *d <= NEAR_POINT)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, n)| n.clone())
    }

    /// [`Self::hit`] measuring labels through the cached sizes of `painter`.
    pub fn hit_with_painter(&self, dx: f64, dy: f64, height: f64, painter: &egui::Painter) -> Option<Pick> {
        self.hit(dx, dy, height, |t| self.label_size(painter, t))
    }

    /// The line, arc or circle under pixel offset `(dx, dy)`, by its own name.
    pub fn curve_at(&self, dx: f64, dy: f64, height: f64) -> Option<String> {
        let p = self.placed.as_ref().ok()?;
        let has_layers = self.has_layers();
        let curves = self.curves_shared();
        let at = self.camera.at(dx, dy, height);
        let near_world = NEAR_CURVE * self.camera.per_pixel(height);
        let distance = |n: &String| {
            if has_layers && !self.is_visible_curve(n) {
                return None;
            }
            let cv = curves.get(n)?;
            if at[0] < cv.lo[0] - near_world || at[0] > cv.hi[0] + near_world || at[1] < cv.lo[1] - near_world || at[1] > cv.hi[1] + near_world {
                return None;
            }
            cv.points
                .windows(2)
                .map(|w| segment_distance((dx, dy), self.camera.offset(w[0], height), self.camera.offset(w[1], height)))
                .min_by(f64::total_cmp)
        };
        p.lines
            .keys()
            .chain(p.arcs.keys())
            .chain(p.circles.keys())
            .chain(p.beziers.keys())
            .chain(p.ellipses.keys())
            .filter_map(|n| Some((distance(n)?, n)))
            .filter(|(d, _)| *d <= NEAR_CURVE)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, n)| n.clone())
    }

    /// What frame `fr` selects in a picture `height` tall, as in Inventor: dragged to the
    /// right, what lies wholly inside it; to the left, whatever it touches. Points, curves and
    /// dimensions of this sketch; projections stay out.
    pub fn framed(&self, fr: SelectFrame, height: f64, label_size: impl Fn(&str) -> (f64, f64)) -> Vec<Pick> {
        let Ok(p) = &self.placed else { return Vec::new() };
        let has_layers = self.has_layers();
        let hidden_pts = if has_layers { Some(self.hidden_points_shared()) } else { None };
        let curves = self.curves_shared();
        let (f, crossing) = (fr.ends, fr.crossing());
        let (lo, hi) = ((f[0].0.min(f[1].0), f[0].1.min(f[1].1)), (f[0].0.max(f[1].0), f[0].1.max(f[1].1)));
        let inside = |q: (f64, f64)| (lo.0..=hi.0).contains(&q.0) && (lo.1..=hi.1).contains(&q.1);
        let mut out = Vec::new();
        let drawn = self.drawn_shared();
        for (n, v) in &p.solved.points {
            if drawn.contains_key(n) && hidden_pts.as_ref().is_none_or(|h| !h.contains(n)) && inside(self.camera.offset([v.x, v.y], height)) {
                out.push(Pick::Point(n.clone()));
            }
        }
        for n in p.lines.keys().chain(p.arcs.keys()).chain(p.circles.keys()).chain(p.beziers.keys()) {
            if self.projection_of(n).is_some() || (has_layers && !self.is_visible_curve(n)) {
                continue;
            }
            let Some(cv) = curves.get(n) else { continue };
            let screen: Vec<(f64, f64)> = cv.points.iter().map(|q| self.camera.offset(*q, height)).collect();
            let taken = if crossing {
                screen.iter().any(|q| inside(*q)) || screen.windows(2).any(|w| segment_meets_box(w[0], w[1], lo, hi))
            } else {
                screen.iter().all(|q| inside(*q))
            };
            if taken {
                out.push(Pick::Curve(n.clone()));
            }
        }
        // A frame takes a pattern's copies the way a click on its badge takes them (D285): each
        // copy's curves are the cell's, placed; crossing takes what it touches, inside what is
        // fully in. The source copy is the cell's own curves, taken above.
        for c in &p.patterns {
            let cell: Vec<&[[f64; 2]]> = c.cell.iter().filter_map(|n| curves.get(n).map(|cv| cv.points.as_slice())).collect();
            if cell.is_empty() {
                continue;
            }
            for (k, place) in &c.at {
                if c.source && *k == [0, 0] {
                    continue;
                }
                let screen: Vec<(f64, f64)> = cell
                    .iter()
                    .flat_map(|pts| {
                        pts.iter().map(|q| {
                            let m = place.apply(mcadr_math::Vec2::new(q[0], q[1]));
                            self.camera.offset([m.x, m.y], height)
                        })
                    })
                    .collect();
                let taken = if crossing {
                    screen.iter().any(|q| inside(*q)) || screen.windows(2).any(|w| segment_meets_box(w[0], w[1], lo, hi))
                } else {
                    screen.iter().all(|q| inside(*q))
                };
                if taken {
                    out.push(Pick::Copy(c.name.clone(), *k));
                }
            }
        }
        let laid = self.laid_out_shared(height, label_size);
        for (l, (x, y), (w, h)) in laid.iter() {
            if !matches!(l.pick, Pick::Constraint(_) | Pick::Measure(_)) {
                continue;
            }
            let (x, y, w, h) = (*x, *y, *w, *h);
            let (a, b) = ((x - w * 0.5, y - h * 0.5), (x + w * 0.5, y + h * 0.5));
            let taken = if crossing { a.0 <= hi.0 && b.0 >= lo.0 && a.1 <= hi.1 && b.1 >= lo.1 } else { inside(a) && inside(b) };
            if taken {
                out.push(l.pick.clone());
            }
        }
        out
    }

    /// The badges of the geometric constraints in a picture `height` tall: by a line, off it a
    /// third of the way along, on its left; by a point, above and to its left (its name is
    /// below and to the right); by an arc or circle, off its middle. More on one element line
    /// up beside the first.
    ///
    /// A group's badge stands off the upper left corner of what it holds, shown with the
    /// constraints or without; one that would cover another moves right.
    #[cfg(test)]
    pub fn badges(&self, height: f64) -> Vec<Badge> {
        (*self.badges_shared(height)).clone()
    }

    fn badges_shared(&self, height: f64) -> Rc<Vec<Badge>> {
        let key = BadgeKey {
            center: [self.camera.center[0].to_bits(), self.camera.center[1].to_bits()],
            half_height: self.camera.half_height.to_bits(),
            height: height.to_bits(),
            modes: self.modes,
            generation: self.generation(),
        };
        {
            let d = self.derived.borrow();
            if let Some(c) = &d.badges
                && c.key == key
            {
                return Rc::clone(&c.value);
            }
        }
        let value = Rc::new(self.compute_badges(height));
        self.derived.borrow_mut().badges = Some(BadgeCache { key, value: Rc::clone(&value) });
        value
    }

    fn compute_badges(&self, height: f64) -> Vec<Badge> {
        let Ok(p) = &self.placed else { return Vec::new() };
        let px = |n: &str| p.solved.points.get(n).map(|v| self.camera.offset([v.x, v.y], height));
        let step = BADGE + 2.0;
        let mut out: Vec<Badge> = Vec::new();
        let groups = self.groups_shared();
        for g in groups.keys() {
            let corner = self
                .points_of(&[Pick::Group(g.clone())])
                .iter()
                .filter_map(|n| px(n))
                .fold(None, |c: Option<(f64, f64)>, q| Some(c.map_or(q, |c| (c.0.min(q.0), c.1.min(q.1)))));
            let Some((x, y)) = corner else { continue };
            let mut at = (x - 14.0, y - 14.0);
            while out.iter().any(|b| (b.at.0 - at.0).abs() < step && (b.at.1 - at.1).abs() < step) {
                at.0 += step;
            }
            out.push(Badge { pick: Pick::Group(g.clone()), glyph: Glyph::Group, at });
        }
        // A pattern's badge by the upper right of its cell.
        for c in &p.patterns {
            let cell: Vec<Pick> = c.cell.iter().map(|n| Pick::Curve(n.clone())).collect();
            let corner = self
                .points_of(&cell)
                .iter()
                .filter_map(|n| px(n))
                .fold(None, |c: Option<(f64, f64)>, q| Some(c.map_or(q, |c| (c.0.max(q.0), c.1.min(q.1)))));
            let Some((x, y)) = corner else { continue };
            let mut at = (x + 14.0, y - 14.0);
            while out.iter().any(|b| (b.at.0 - at.0).abs() < step && (b.at.1 - at.1).abs() < step) {
                at.0 += step;
            }
            out.push(Badge { pick: Pick::Pattern(c.name.clone()), glyph: Glyph::Pattern, at });
        }
        if !self.modes.badges {
            return out;
        }
        let mut taken: BTreeMap<String, f64> = BTreeMap::new();
        for (k, c) in self.json["sketch"]["constraints"].as_array().into_iter().flatten().enumerate() {
            let Some((glyph, on)) = glyph_of(c) else { continue };
            for n in on {
                let i = taken.entry(n.clone()).or_default();
                let shift = *i * step;
                *i += 1.0;
                let at = if let Some(l) = p.lines.get(&n) {
                    let (Some(a), Some(b)) = (px(&l.from), px(&l.to)) else { continue };
                    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                    let len = libm::hypot(dx, dy);
                    let (ux, uy) = if len > 0.0 { (dx / len, dy / len) } else { (1.0, 0.0) };
                    (a.0 + dx / 3.0 + uy * 12.0 + ux * shift, a.1 + dy / 3.0 - ux * 12.0 + uy * shift)
                } else if let Some(q) = px(&n) {
                    (q.0 - 14.0 - shift, q.1 - 14.0)
                } else if let Some(m) = Self::middle(p, &n) {
                    let q = self.camera.offset(m, height);
                    (q.0 + 14.0 + shift, q.1 - 14.0)
                } else {
                    continue;
                };
                out.push(Badge { pick: Pick::Constraint(k), glyph, at });
            }
        }
        out
    }

    /// Follows the frame being dragged to `offset`; when the drag has `stopped`, ends it and
    /// gives what it selects, measuring labels through the cached sizes of `painter`.
    pub fn frame_to_with_painter(&mut self, offset: Option<(f64, f64)>, stopped: bool, height: f64, painter: &egui::Painter) -> Option<Vec<Pick>> {
        let f = self.frame.as_mut()?;
        if let Some(o) = offset {
            f.ends[1] = o;
        }
        if !stopped {
            return None;
        }
        let f = self.frame.take()?;
        Some(self.framed(f, height, |t| self.label_size(painter, t)))
    }

    /// Draws the selection frame being dragged: solid when it takes what is inside, dashed when
    /// what it touches.
    /// What the measure tool took, lit, a dashed line between two shapes' centres or from a
    /// point to its foot on a line, and the values by the last click (D177).
    pub fn paint_measure(&self, painter: &egui::Painter, rect: egui::Rect, lines: &[String]) {
        let measured = &self.draft.measured;
        if measured.is_empty() {
            return;
        }
        let palette = Palette::current(painter.ctx());
        let measure = palette.measure;
        let height = f64::from(rect.height());
        let screen = |q: [f64; 2]| {
            let (x, y) = self.camera.offset(q, height);
            rect.center() + egui::vec2(x as f32, y as f32)
        };
        let stroke = egui::Stroke::new(3.0, measure);
        let ring = |c: [f64; 2], r: f64, start: f64, sweep: f64| -> Vec<egui::Pos2> {
            (0..=64)
                .map(|k| {
                    let (sn, cs) = libm::sincos(start + sweep * f64::from(k) / 64.0);
                    screen([c[0] + r * cs, c[1] + r * sn])
                })
                .collect()
        };
        for m in measured {
            match m {
                Taken::Shape(Shape::Point(q)) => {
                    painter.circle_stroke(screen(*q), 5.0, stroke);
                }
                Taken::Shape(Shape::Line(a, b)) => {
                    painter.line_segment([screen(*a), screen(*b)], stroke);
                }
                Taken::Shape(Shape::Arc { center: c, from: f, to: t }) => {
                    let start = libm::atan2(f[1] - c[1], f[0] - c[0]);
                    let sweep = (libm::atan2(t[1] - c[1], t[0] - c[0]) - start).rem_euclid(TAU);
                    painter.add(egui::Shape::line(ring(*c, libm::hypot(f[0] - c[0], f[1] - c[1]), start, sweep), stroke));
                }
                Taken::Shape(Shape::Circle { center, radius }) => {
                    painter.add(egui::Shape::line(ring(*center, *radius, 0.0, TAU), stroke));
                }
                Taken::Region(r) => {
                    for l in std::iter::once(&r.outer).chain(&r.holes) {
                        let n = l.points.len();
                        let mut pts = Vec::new();
                        for k in 0..n {
                            let (a, b) = (l.points[k], l.points[(k + 1) % n]);
                            match l.arc(k) {
                                Some(arc) => {
                                    let (c, start) = ([arc.center.x, arc.center.y], libm::atan2(a.y - arc.center.y, a.x - arc.center.x));
                                    pts.extend(ring(c, libm::hypot(a.x - c[0], a.y - c[1]), start, arc.turn(a, b)));
                                }
                                None => pts.push(screen([a.x, a.y])),
                            }
                        }
                        pts.extend(pts.first().copied());
                        painter.add(egui::Shape::line(pts, egui::Stroke::new(2.0, measure)));
                    }
                }
            }
        }
        // Between two shapes: their centres joined, or a point dropped onto a line.
        let centre = |s: &Shape| match *s {
            Shape::Point(q) | Shape::Circle { center: q, .. } | Shape::Arc { center: q, .. } => Some(q),
            Shape::Line(..) => None,
        };
        if let [Taken::Shape(a), Taken::Shape(b)] = &measured[..] {
            let ends = match (centre(a), centre(b), a, b) {
                (Some(p), Some(q), _, _) => Some((p, q)),
                (Some(p), None, _, Shape::Line(l, m)) | (None, Some(p), Shape::Line(l, m), _) => Some((p, foot(p, *l, *m))),
                _ => None,
            };
            if let Some((p, q)) = ends {
                crate::draw::dashed(painter, &[screen(p), screen(q)], egui::Stroke::new(1.4, measure), 6.0, 4.0);
            }
        }
        let galley = painter.layout_no_wrap(lines.join("\n"), LABEL, measure);
        let r = egui::Rect::from_min_size(screen(self.draft.measured_at) + egui::vec2(14.0, 14.0), galley.size()).expand(4.0);
        painter.rect_filled(r, 3.0, palette.label_background);
        painter.rect_stroke(r, 3.0, egui::Stroke::new(1.0, measure), egui::StrokeKind::Inside);
        painter.galley(r.min + egui::vec2(4.0, 4.0), galley, measure);
    }

    pub fn paint_frame(&self, painter: &egui::Painter, rect: egui::Rect) {
        let Some(f) = self.frame else { return };
        let palette = Palette::current(painter.ctx());
        let at = |q: (f64, f64)| rect.center() + egui::vec2(q.0 as f32, q.1 as f32);
        let r = egui::Rect::from_two_pos(at(f.ends[0]), at(f.ends[1]));
        let (fill, stroke) = if f.crossing() {
            (palette.frame_touch_fill, egui::Stroke::new(1.0, palette.frame_touch_stroke))
        } else {
            (palette.frame_inside_fill, egui::Stroke::new(1.0, palette.frame_inside_stroke))
        };
        painter.rect_filled(r, 0.0, fill);
        if f.crossing() {
            let c = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
            painter.extend(egui::Shape::dashed_line(&c, stroke, 6.0, 4.0));
        } else {
            painter.rect_stroke(r, 0.0, stroke, egui::StrokeKind::Inside);
        }
    }

    /// Draws the sketch over the view in `rect`.
    /// The insertion points of a selection being kept in the library, marked 1 and 2.
    pub fn paint_anchors(&self, painter: &egui::Painter, rect: egui::Rect, anchors: &[String]) {
        let Ok(p) = &self.placed else { return };
        let color = Palette::current(painter.ctx()).selected;
        for (k, n) in anchors.iter().enumerate() {
            let Some(q) = p.solved.points.get(n) else { continue };
            let (x, y) = self.camera.offset([q.x, q.y], f64::from(rect.height()));
            let at = rect.center() + egui::vec2(x as f32, y as f32);
            painter.circle_stroke(at, 9.0, egui::Stroke::new(2.0, color));
            painter.text(at + egui::vec2(10.0, -10.0), egui::Align2::LEFT_BOTTOM, format!("{}", k + 1), egui::FontId::proportional(14.0), color);
        }
    }

    pub fn paint(&self, painter: &egui::Painter, rect: egui::Rect) {
        let palette = Palette::current(painter.ctx());
        self.underlay.paint(painter, rect, &self.camera, &palette);
        if self.grid.enabled {
            crate::profile::time(crate::profile::Phase::Grid, || paint_grid(painter, &self.camera, rect, self.grid.step_mm, &palette));
        }
        let select = self.draft.tool == crate::draw::Tool::Select;
        let Ok(p) = &self.placed else {
            self.underlay.paint_markers(painter, rect, &self.camera, &palette, select);
            return;
        };
        let Palette { defined, free, projected, selected, dimension, name, copy: copy_colour, fill, .. } = palette;
        let height = f64::from(rect.height());
        let screen = |q: [f64; 2]| {
            let (x, y) = self.camera.offset(q, height);
            rect.center() + egui::vec2(x as f32, y as f32)
        };
        let mut held = match &self.hover {
            Some(Pick::Group(g)) => self.group_picks(g),
            // A pattern's badge: its copies, and the curves they copy.
            Some(Pick::Pattern(n)) => {
                let mut v = self.pattern_copies(n);
                v.extend(p.patterns.iter().filter(|c| &c.name == n).flat_map(|c| c.cell.iter().map(|m| Pick::Curve(m.clone()))));
                v
            }
            Some(p) => self.referred(p),
            None => Vec::new(),
        };
        // What a selected dimension or constraint ties shows with it, in its colour.
        let tied: Vec<Pick> = self.selected.iter().flat_map(|p| self.referred(p)).collect();
        held.extend(tied.iter().cloned());
        let marked = |pick: &Pick| self.selected.contains(pick) || self.hover.as_ref() == Some(pick) || held.contains(pick);
        let colour = |pick: &Pick, ends: &[String]| {
            if self.selected.contains(pick) || tied.contains(pick) {
                selected
            } else if matches!(pick, Pick::Projection(_)) {
                projected
            } else if ends.iter().any(|e| p.solved.free.contains_key(e)) {
                free
            } else {
                defined
            }
        };
        let per_px = self.camera.per_pixel(height);
        let half_w = f64::from(rect.width()) * 0.5 * per_px;
        let half_h = height * 0.5 * per_px;
        let margin = 12.0 * per_px;
        let view_lo = [self.camera.center[0] - half_w - margin, self.camera.center[1] - half_h - margin];
        let view_hi = [self.camera.center[0] + half_w + margin, self.camera.center[1] + half_h + margin];
        let in_view = |q: [f64; 2]| q[0] >= view_lo[0] && q[0] <= view_hi[0] && q[1] >= view_lo[1] && q[1] <= view_hi[1];
        let mut regions = egui::Mesh::default();
        for t in &self.fill {
            let t_lo = [t[0][0].min(t[1][0]).min(t[2][0]), t[0][1].min(t[1][1]).min(t[2][1])];
            let t_hi = [t[0][0].max(t[1][0]).max(t[2][0]), t[0][1].max(t[1][1]).max(t[2][1])];
            if !aabb_intersects(t_lo, t_hi, view_lo, view_hi) {
                continue;
            }
            let base = regions.vertices.len() as u32;
            for &q in t {
                regions.colored_vertex(screen(q), fill);
            }
            regions.add_triangle(base, base + 1, base + 2);
        }
        if !regions.is_empty() {
            painter.add(egui::Shape::mesh(regions));
        }
        let laid = self.laid_out_shared(height, |t| self.label_size(painter, t));
        let to_rect = |(x, y): (f64, f64), (w, h): (f64, f64)| {
            egui::Rect::from_center_size(rect.center() + egui::vec2(x as f32, y as f32), egui::vec2(w as f32, h as f32))
        };
        let taken: Vec<egui::Rect> = laid.iter().map(|(_, at, size)| to_rect(*at, *size)).collect();
        let layers = self.layers_shared();
        let has_layers = !layers.is_empty();
        let hidden_pts = if has_layers { Some(self.hidden_points_shared()) } else { None };
        let dim_locked = |c: egui::Color32| c.gamma_multiply(0.65);
        let layer_tint = |base: egui::Color32, layer_name: Option<&str>| -> egui::Color32 {
            if !has_layers {
                return base;
            }
            let Some(def) = layers.get(mcadr_sketch::effective_layer(layer_name)) else { return base };
            let col = def.color.map_or(base, |[r, g, b]| egui::Color32::from_rgb(r, g, b));
            if def.locked { dim_locked(col) } else { col }
        };
        let construction = |n: &str| {
            p.lines
                .get(n)
                .map(|l| p.is_construction(l.construction, l.layer.as_deref()))
                .or_else(|| p.arcs.get(n).map(|a| p.is_construction(a.construction, a.layer.as_deref())))
                .or_else(|| p.circles.get(n).map(|c| p.is_construction(c.construction, c.layer.as_deref())))
                .or_else(|| p.beziers.get(n).map(|b| p.is_construction(b.construction, b.layer.as_deref())))
                .or_else(|| p.ellipses.get(n).map(|e| e.construction))
                .unwrap_or(false)
        };
        let curves = self.curves_shared();
        for n in p.lines.keys().chain(p.arcs.keys()).chain(p.circles.keys()).chain(p.beziers.keys()).chain(p.ellipses.keys()) {
            let curve_layer = if has_layers { Self::curve_layer_in(p, n) } else { None };
            if has_layers && !mcadr_sketch::layer_is_visible(&layers, curve_layer) {
                continue;
            }
            let Some(cv) = curves.get(n) else { continue };
            if !aabb_intersects(cv.lo, cv.hi, view_lo, view_hi) {
                continue;
            }
            let pick = self.projection_of(n).map_or(Pick::Curve(n.clone()), Pick::Projection);
            let width = if marked(&pick) { 3.0 } else { 1.6 };
            let base_col = colour(&pick, &Self::curve_ends(p, n));
            let col = if self.selected.contains(&pick) || tied.contains(&pick) || matches!(pick, Pick::Projection(_)) {
                base_col
            } else {
                layer_tint(base_col, curve_layer)
            };
            let stroke = egui::Stroke::new(width, col);
            let pts: Vec<egui::Pos2> = cv.points.iter().copied().map(screen).collect();
            if construction(n) {
                crate::draw::dashed(painter, &pts, stroke, 6.0, 4.0);
            } else {
                painter.add(egui::Shape::line(pts, stroke));
            }
            // A name beside the middle of its curve, off to its left: the middle is a dimension's.
            if self.modes.names
                && let Some(m) = Self::middle(p, n)
            {
                let v = &cv.points;
                // Beside a line; outside an arc's middle, or a circle at the upper right.
                let centre = p.arcs.get(n).map(|a| &a.center).or_else(|| p.circles.get(n).map(|c| &c.center)).and_then(|c| p.solved.points.get(c));
                let (m, side) = match centre {
                    Some(c) => {
                        let m = if p.circles.contains_key(n) { v[v.len() / 8] } else { m };
                        (m, (screen(m) - screen([c.x, c.y])).normalized())
                    }
                    None => {
                        let d = screen(v[v.len() - 1]) - screen(v[0]);
                        (m, egui::vec2(d.y, -d.x).normalized())
                    }
                };
                let galley = painter.layout_no_wrap(n.clone(), egui::FontId::proportional(11.0), name);
                // Clear of the line by its half size that way, and more; on the other side if a
                // dimension's label is there, left out if both are taken: the dimension matters more.
                let reach = 10.0 + (side.x.abs() * galley.size().x + side.y.abs() * galley.size().y) * 0.5;
                let at = [side, -side]
                    .into_iter()
                    .map(|s| egui::Rect::from_center_size(screen(m) + s * reach, galley.size()))
                    .find(|r| !taken.iter().any(|t| t.intersects(*r)));
                if let Some(r) = at
                    && rect.intersects(r)
                {
                    painter.galley(r.min, galley, name);
                }
            }
        }
        // Text outlines (with stencil bridges applied when configured).
        if !self.text_loops.is_empty() {
            for block in &self.text_loops {
                if has_layers && !mcadr_sketch::layer_is_visible(&layers, block.layer.as_deref()) {
                    continue;
                }
                let stroke = egui::Stroke::new(1.4, layer_tint(defined, block.layer.as_deref()));
                let shift = p.solved.points.get(&block.anchor).map_or([0.0, 0.0], |cur| [cur.x - block.origin[0], cur.y - block.origin[1]]);
                for (lp, &(mut l_lo, mut l_hi)) in block.loops.iter().zip(&block.bounds) {
                    l_lo[0] += shift[0];
                    l_lo[1] += shift[1];
                    l_hi[0] += shift[0];
                    l_hi[1] += shift[1];
                    if !aabb_intersects(l_lo, l_hi, view_lo, view_hi) {
                        continue;
                    }
                    let pts: Vec<egui::Pos2> = lp.iter().map(|&[x, y]| screen([x + shift[0], y + shift[1]])).collect();
                    painter.add(egui::Shape::line(pts, stroke));
                }
            }
        }
        // The copies of patterns: each one's outline while few, the selected and the one under
        // the cursor always; many are seen by the regions they open.
        for c in &p.patterns {
            for copy in &c.chains {
                let outline = copy.outline();
                let (c_lo, c_hi) = points_aabb(&outline);
                if !aabb_intersects(c_lo, c_hi, view_lo, view_hi) {
                    continue;
                }
                painter.add(egui::Shape::line(outline.into_iter().map(screen).collect(), egui::Stroke::new(1.0, copy_colour)));
            }
            let few = c.at.len() <= 2000;
            let cell: Vec<&CachedCurve> = c.cell.iter().filter_map(|n| curves.get(n)).collect();
            if cell.is_empty() {
                continue;
            }
            let cell_lo = cell.iter().fold([f64::INFINITY; 2], |m, cv| [m[0].min(cv.lo[0]), m[1].min(cv.lo[1])]);
            let cell_hi = cell.iter().fold([f64::NEG_INFINITY; 2], |m, cv| [m[0].max(cv.hi[0]), m[1].max(cv.hi[1])]);
            for (k, place) in &c.at {
                let pick = Pick::Copy(c.name.clone(), *k);
                let lit = marked(&pick);
                if (c.source && *k == [0, 0]) || !(few || lit) {
                    continue;
                }
                let (cp_lo, cp_hi) = place_aabb(cell_lo, cell_hi, place);
                if !aabb_intersects(cp_lo, cp_hi, view_lo, view_hi) {
                    continue;
                }
                let stroke = egui::Stroke::new(if lit { 2.5 } else { 1.0 }, if self.selected.contains(&pick) { selected } else { copy_colour });
                for cv in &cell {
                    let pts: Vec<egui::Pos2> = cv
                        .points
                        .iter()
                        .map(|q| {
                            let v = place.apply(mcadr_math::Vec2::new(q[0], q[1]));
                            screen([v.x, v.y])
                        })
                        .collect();
                    painter.add(egui::Shape::line(pts, stroke));
                }
            }
        }
        // The model's origin: its axes, faint, to the edges of the view.
        if let Some(o) = p.solved.points.get(mcadr_ops::ORIGIN) {
            let at = screen([o.x, o.y]);
            let faint = egui::Stroke::new(1.0, palette.origin_line);
            if at.y >= rect.top() - 2.0 && at.y <= rect.bottom() + 2.0 {
                painter.line_segment([egui::pos2(rect.left(), at.y), egui::pos2(rect.right(), at.y)], faint);
            }
            if at.x >= rect.left() - 2.0 && at.x <= rect.right() + 2.0 {
                painter.line_segment([egui::pos2(at.x, rect.top()), egui::pos2(at.x, rect.bottom())], faint);
            }
        }
        let drawn = self.drawn_shared();
        let (pure_handles, visible_handles) = self.bezier_handle_sets(p);
        // Dashed tangent guide lines and diamond markers for active Bezier curves (Corel/Illustrator).
        if !p.beziers.is_empty() {
            let guide_stroke = egui::Stroke::new(1.0, selected.gamma_multiply(0.75));
            for (name, b) in &p.beziers {
                if has_layers && !mcadr_sketch::layer_is_visible(&layers, b.layer.as_deref()) {
                    continue;
                }
                let active = marked(&Pick::Curve(name.clone()))
                    || [&b.from, &b.c1, &b.c2, &b.to].iter().any(|pt| marked(&Pick::Point((*pt).clone())))
                    || self.drag.as_ref().is_some_and(|d| d.points.iter().any(|(pt, _)| pt == &b.from || pt == &b.c1 || pt == &b.c2 || pt == &b.to));
                if !active {
                    continue;
                }
                if let (Some(f), Some(c1)) = (p.solved.points.get(&b.from), p.solved.points.get(&b.c1)) {
                    let (sf, sc1) = (screen([f.x, f.y]), screen([c1.x, c1.y]));
                    crate::draw::dashed(painter, &[sf, sc1], guide_stroke, 4.0, 3.0);
                    let r = if marked(&Pick::Point(b.c1.clone())) { 5.5_f32 } else { 4.0_f32 };
                    let diamond = vec![sc1 + egui::vec2(0.0, -r), sc1 + egui::vec2(r, 0.0), sc1 + egui::vec2(0.0, r), sc1 + egui::vec2(-r, 0.0)];
                    painter.add(egui::Shape::convex_polygon(diamond, palette.badge_background, egui::Stroke::new(1.5, selected)));
                }
                if let (Some(t), Some(c2)) = (p.solved.points.get(&b.to), p.solved.points.get(&b.c2)) {
                    let (st, sc2) = (screen([t.x, t.y]), screen([c2.x, c2.y]));
                    crate::draw::dashed(painter, &[st, sc2], guide_stroke, 4.0, 3.0);
                    let r = if marked(&Pick::Point(b.c2.clone())) { 5.5_f32 } else { 4.0_f32 };
                    let diamond = vec![sc2 + egui::vec2(0.0, -r), sc2 + egui::vec2(r, 0.0), sc2 + egui::vec2(0.0, r), sc2 + egui::vec2(-r, 0.0)];
                    painter.add(egui::Shape::convex_polygon(diamond, palette.badge_background, egui::Stroke::new(1.5, selected)));
                }
            }
        }
        let n_pts = p.solved.points.len();
        let mut points_mesh = egui::Mesh {
            vertices: Vec::with_capacity(n_pts.saturating_mul(4)),
            indices: Vec::with_capacity(n_pts.saturating_mul(6)),
            ..Default::default()
        };
        let mut point_names: Vec<(egui::Pos2, &str)> = Vec::new();
        for (n, v) in &p.solved.points {
            if !in_view([v.x, v.y]) || hidden_pts.as_ref().is_some_and(|h| h.contains(n)) || pure_handles.contains(n.as_str()) {
                continue;
            }
            let _ = &visible_handles;
            let pick = self.projection_of(n).map_or(Pick::Point(n.clone()), Pick::Projection);
            let c = colour(&pick, std::slice::from_ref(n));
            let r = if marked(&pick) { 4.5_f32 } else { 3.0_f32 };
            let at = screen([v.x, v.y]);
            let base = points_mesh.vertices.len() as u32;
            points_mesh.colored_vertex(at + egui::vec2(-r, -r), c);
            points_mesh.colored_vertex(at + egui::vec2(r, -r), c);
            points_mesh.colored_vertex(at + egui::vec2(r, r), c);
            points_mesh.colored_vertex(at + egui::vec2(-r, r), c);
            points_mesh.add_triangle(base, base + 1, base + 2);
            points_mesh.add_triangle(base, base + 2, base + 3);
            if self.modes.names && drawn.contains_key(n) {
                point_names.push((at, n.as_str()));
            }
        }
        if !points_mesh.is_empty() {
            painter.add(egui::Shape::mesh(points_mesh));
        }
        for (at, n) in point_names {
            painter.text(at + egui::vec2(5.0, 5.0), egui::Align2::LEFT_TOP, n, egui::FontId::proportional(11.0), name);
        }
        let badges = self.badges_shared(height);
        for b in badges.iter() {
            let r = egui::Rect::from_center_size(rect.center() + egui::vec2(b.at.0 as f32, b.at.1 as f32), egui::vec2(BADGE as f32, BADGE as f32));
            if !rect.intersects(r.expand(2.0)) {
                continue;
            }
            let c = if marked(&b.pick) { selected } else { name };
            painter.rect_filled(r, 2.0, palette.badge_background);
            painter.rect_stroke(r, 2.0, egui::Stroke::new(1.0, c), egui::StrokeKind::Inside);
            paint_glyph(painter, r.center(), b.glyph, c);
            if let (Pick::Group(g) | Pick::Pattern(g), true) = (&b.pick, self.modes.names) {
                painter.text(r.right_center() + egui::vec2(3.0, 0.0), egui::Align2::LEFT_CENTER, g, egui::FontId::proportional(11.0), c);
            }
        }
        // Dimension lines under all the labels.
        for (l, _, _) in laid.iter() {
            let c = if self.selected.contains(&l.pick) { selected } else { dimension };
            for &[a, b] in &l.line {
                let s_lo = [a[0].min(b[0]), a[1].min(b[1])];
                let s_hi = [a[0].max(b[0]), a[1].max(b[1])];
                if !aabb_intersects(s_lo, s_hi, view_lo, view_hi) {
                    continue;
                }
                crate::draw::dashed(painter, &[screen(a), screen(b)], egui::Stroke::new(1.0, c), 5.0, 3.0);
            }
        }
        for (l, at, size) in laid.iter() {
            let r = to_rect(*at, *size);
            if !rect.intersects(r.expand(2.0)) {
                continue;
            }
            let c = if self.selected.contains(&l.pick) { selected } else { dimension };
            painter.rect_filled(r, 2.0, palette.label_background);
            if marked(&l.pick) {
                painter.rect_stroke(r, 2.0, egui::Stroke::new(1.0, c), egui::StrokeKind::Inside);
            }
            let room = if l.sign.is_some() { SIGN as f32 } else { 0.0 };
            if let Some(s) = l.sign {
                s.paint(painter, egui::Rect::from_min_size(r.min + egui::vec2(2.0, 0.0), egui::vec2(room, r.height())), c);
            }
            painter.galley(r.min + egui::vec2(2.0 + room, 1.0), painter.layout_no_wrap(l.text.clone(), LABEL, c), c);
        }
        self.underlay.paint_markers(painter, rect, &self.camera, &palette, select);
    }

    /// Measures a label's text in pixels, cached per text and `pixels_per_point`; cleared when the
    /// sketch's topology changes.
    pub fn label_size(&self, painter: &egui::Painter, text: &str) -> (f64, f64) {
        let ppp = painter.ctx().pixels_per_point().to_bits();
        {
            let d = self.derived.borrow();
            if d.label_sizes_gen == d.topology_gen
                && d.label_sizes_ppp == ppp
                && let Some(&size) = d.label_sizes.get(text)
            {
                return size;
            }
        }
        let measured = label_size(painter, text);
        let mut d = self.derived.borrow_mut();
        if d.label_sizes_gen != d.topology_gen || d.label_sizes_ppp != ppp {
            d.label_sizes.clear();
            d.label_sizes_gen = d.topology_gen;
            d.label_sizes_ppp = ppp;
        }
        d.label_sizes.insert(text.to_string(), measured);
        measured
    }
}

/// Triangles of the regions `p`'s profiles bound, in its coordinates; None when the profiles
/// bound none (open, branching or touching loops).
fn fill(feature: TopoId, p: &Placed) -> Option<Vec<[[f64; 2]; 3]>> {
    let regions = mcadr_ops::profile_regions(feature, p).ok()?;
    let body = mcadr_brep::extrude(&regions, 0.0, 1.0).ok()?;
    let chord = if body.has_curves() { body.chord() } else { 0.0 };
    let mut out = Vec::new();
    for f in (0..body.faces().len()).filter(|&f| body.faces()[f].surface.plane().is_some_and(|q| q.normal.z > 0.0)) {
        let m = mcadr_brep::face_mesh(&body, f as mcadr_brep::Ix, false, chord).ok()?;
        out.extend(m.triangles.iter().map(|t| t.map(|k| [m.points[k as usize].x, m.points[k as usize].y])));
    }
    Some(out)
}

/// The foot of the perpendicular from `p` to the line through `a` and `b` (`a` if they meet).
fn foot(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    let d = [b[0] - a[0], b[1] - a[1]];
    let len2 = d[0] * d[0] + d[1] * d[1];
    if len2 == 0.0 {
        return a;
    }
    let t = ((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / len2;
    [a[0] + t * d[0], a[1] + t * d[1]]
}

/// The font of dimension labels.
const LABEL: egui::FontId = egui::FontId::proportional(13.0);

/// A label's size in pixels as drawn: its text, padded.
pub fn label_size(painter: &egui::Painter, text: &str) -> (f64, f64) {
    let g = painter.layout_no_wrap(text.to_string(), LABEL, egui::Color32::BLACK);
    (f64::from(g.size().x) + 4.0, f64::from(g.size().y) + 2.0)
}

/// A number as short as it reads: up to six decimals, no trailing zeros.
fn short(x: f64) -> String {
    let s = format!("{:.6}", x);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

/// Where an angle's label stands: inside the angle, off the point where the two lines meet,
/// along the bisector toward their middles; between their middles if they are parallel.
fn angle_spot(l: ([f64; 2], [f64; 2]), m: ([f64; 2], [f64; 2])) -> [f64; 2] {
    let mid = |(a, b): ([f64; 2], [f64; 2])| [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5];
    let (ml, mm) = (mid(l), mid(m));
    let (d, e) = ([l.1[0] - l.0[0], l.1[1] - l.0[1]], [m.1[0] - m.0[0], m.1[1] - m.0[1]]);
    let det = d[0] * e[1] - d[1] * e[0];
    if det == 0.0 {
        return mid((ml, mm));
    }
    let t = ((m.0[0] - l.0[0]) * e[1] - (m.0[1] - l.0[1]) * e[0]) / det;
    let x = [l.0[0] + d[0] * t, l.0[1] + d[1] * t];
    // Unit rays from the vertex toward each line's middle; their sum is the bisector.
    let ray = |q: [f64; 2]| {
        let v = [q[0] - x[0], q[1] - x[1]];
        let n = libm::hypot(v[0], v[1]);
        if n > 0.0 { [v[0] / n, v[1] / n] } else { [0.0, 0.0] }
    };
    let (u, w) = (ray(ml), ray(mm));
    let b = [u[0] + w[0], u[1] + w[1]];
    let n = libm::hypot(b[0], b[1]);
    if n == 0.0 {
        return x;
    }
    // A quarter of the shorter line off the vertex.
    let r = 0.25 * libm::hypot(d[0], d[1]).min(libm::hypot(e[0], e[1]));
    [x[0] + b[0] / n * r, x[1] + b[1] / n * r]
}

/// Whether segment `a`–`b` meets the box `lo`–`hi` (Liang–Barsky clipping): what a frame
/// dragged to the left touches.
fn segment_meets_box(a: (f64, f64), b: (f64, f64), lo: (f64, f64), hi: (f64, f64)) -> bool {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
    for (q, r) in [(-dx, a.0 - lo.0), (dx, hi.0 - a.0), (-dy, a.1 - lo.1), (dy, hi.1 - a.1)] {
        if q == 0.0 {
            if r < 0.0 {
                return false;
            }
        } else {
            let t = r / q;
            if q < 0.0 {
                t0 = t0.max(t);
            } else {
                t1 = t1.min(t);
            }
        }
    }
    t0 <= t1
}

/// Distance from `p` to the segment `a`–`b`.
fn segment_distance(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
    libm::hypot(p.0 - a.0 - t * dx, p.1 - a.1 - t * dy)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// The grid's level follows the zoom: the smallest step × 10ⁿ at least 16 pixels apart; the
    /// visible range holds only dots in the picture, and ten-step dots are major.
    #[test]
    fn the_grid_level_and_visible_range_follow_the_view() {
        assert_eq!(grid_level(1.0, 0.1), 10.0);
        assert_eq!(grid_level(0.1, 0.1), 10.0);
        assert_eq!(grid_level(1.0, 1.0), 100.0);
        assert_eq!(grid_level(0.1, 10.0), 1000.0);
        assert_eq!(grid_level(1.0, 0.2), 10.0);
        assert_eq!(grid_level(f64::NAN, 0.1), 10.0);
        let camera = SketchCamera { frame: [mcadr_math::Vec3::ZERO; 4], center: [0.0, 0.0], half_height: 30.0 };
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let grid = visible_grid(&camera, rect, 1.0);
        assert_eq!(grid.step, 10.0);
        assert_eq!(grid.x, (-4, 4));
        assert_eq!(grid.y, (-3, 3));
        assert!(grid.major(10, -10) && !grid.major(5, 10));
        assert_eq!(grid.point(2, -3), [20.0, -30.0]);
        let far = SketchCamera { half_height: 3000.0, ..camera };
        let grid = visible_grid(&far, rect, 1.0);
        assert!(grid.step / far.per_pixel(600.0) >= GRID_MIN_PX, "the dots stay readable: {}", grid.step);
        assert!((grid.x.1 - grid.x.0 + 1) as f64 <= 800.0 / GRID_MIN_PX + 2.0, "{:?}", grid.x);
        assert!((grid.y.1 - grid.y.0 + 1) as f64 <= 600.0 / GRID_MIN_PX + 2.0, "{:?}", grid.y);
    }

    #[test]
    fn numbers_read_short() {
        assert_eq!([short(12.0), short(11.999_999_999_999_998), short(2.5), short(-0.000_000_1)], ["12", "12", "2.5", "0"]);
    }

    /// A rectangle with its width given and its height free, as `inspect` lists it.
    fn edit() -> SketchEdit {
        let json = json!({"name": "outline", "op": "sketch", "inputs": [], "sketch": {
            "points": {"a": [0, 0], "b": [12, 0], "c": [12, 4], "d": [0, 4]},
            "lines": {"bottom": {"from": "a", "to": "b"}, "right": {"from": "b", "to": "c"}, "top": {"from": "c", "to": "d"}, "left": {"from": "d", "to": "a"}},
            "constraints": [{"type": "fix", "point": "a"}, {"type": "horizontal", "line": "bottom"}, {"type": "vertical", "line": "right"},
                            {"type": "horizontal", "line": "top"}, {"type": "vertical", "line": "left"}, {"type": "length", "line": "bottom", "value": "w"}],
            "measures": {"height": {"type": "length", "line": "left"}}}});
        let id = TopoId::derive("feature").tag("outline").finish();
        SketchEdit::new("outline".into(), Context { id, inputs: Vec::new(), sources: Vec::new() }, json, BTreeMap::from([("w".into(), 12.0)]), None)
    }

    #[test]
    fn solves_as_the_model_does() {
        let e = edit();
        let p = e.placed.as_ref().unwrap();
        assert!((p.solved.points["b"].x - 12.0).abs() < 1e-9);
        // Only the height is free: the top corners slide up and down.
        assert_eq!(p.solved.free.keys().collect::<Vec<_>>(), ["c", "d"]);
        let texts: Vec<String> = e.labels().into_iter().map(|l| l.text).collect();
        assert_eq!(texts, ["w = 12", "(4)"]);
    }

    /// The selected curves turn into construction geometry, and back when all of them are; nothing
    /// selected, nothing to send.
    #[test]
    fn construction_toggles_the_selected_curves() {
        let mut e = edit();
        assert!(e.toggle_construction().is_none());
        e.selected = vec![Pick::Curve("left".into()), Pick::Point("a".into())];
        let p = e.toggle_construction().unwrap();
        assert_eq!(p["lines"]["left"], json!({"from": "d", "to": "a", "construction": true}));
        assert_eq!(e.json["sketch"]["lines"]["left"]["construction"], json!(true));
        // With one plain curve among them, all become construction; all construction, all plain.
        e.selected.push(Pick::Curve("top".into()));
        assert_eq!(e.toggle_construction().unwrap()["lines"]["top"]["construction"], json!(true));
        let p = e.toggle_construction().unwrap();
        assert_eq!((p["lines"]["left"].get("construction"), p["lines"]["top"].get("construction")), (None, None));
    }

    /// Dragging the free top corner writes the corners where they stand, nothing else.
    #[test]
    fn a_drag_writes_what_it_shows() {
        let mut e = edit();
        let (dx, dy) = e.camera.offset([12.0, 4.0], 600.0);
        e.hover = e.hit(dx, dy, 600.0, |_| (0.0, 0.0));
        assert_eq!(e.hover, Some(Pick::Point("c".into())));
        assert!(e.start_drag([12.0, 4.0]));
        e.drag_to([13.0, 7.0], 0.0);
        let patch = e.end_drag().unwrap();
        // The corner keeps the width and the right angles: it rises to 7, its neighbour with it.
        let near = |v: &Json, want: f64| (v.as_f64().unwrap() - want).abs() < 1e-9;
        assert!(near(&patch["points"]["c"][0], 12.0) && near(&patch["points"]["c"][1], 7.0), "{patch}");
        assert!(near(&patch["points"]["d"][1], 7.0), "{patch}");
        assert!(patch["points"].get("a").is_none(), "{patch}");
        // Let go, the height is free again: the cursor's pin is gone.
        assert_eq!(e.placed.as_ref().map(|p| p.solved.dof), Ok(1));
        // A defined point does not drag.
        e.hover = Some(Pick::Point("b".into()));
        assert!(!e.start_drag([12.0, 0.0]));
        e.hover = Some(Pick::Curve("bottom".into()));
        assert!(!e.start_drag([6.0, 0.0]), "nor a line of defined points");
    }

    /// Two corners of the open outline: dragged onto a point that is not its mate, a free corner
    /// joins it; its own line's other end, or a drag with no tolerance, does not join.
    fn open_outline() -> SketchEdit {
        let json = json!({"name": "s", "op": "sketch", "inputs": [],
            "plane": {"origin": [-1000, -1000, 0], "x_axis": [1, 0, 0], "normal": [0, 0, 1]}, "sketch": {
            "points": {"p1": [0, 0], "p2": [10, 0], "q": [20, 5]},
            "lines": {"l1": {"from": "p1", "to": "p2"}}}});
        let id = TopoId::derive("feature").tag("s").finish();
        SketchEdit::new("s".into(), Context { id, inputs: Vec::new(), sources: Vec::new() }, json, BTreeMap::new(), None)
    }

    #[test]
    fn feature_metadata_does_not_prevent_opening_a_sketch() {
        let outline = open_outline();
        let mut feature = outline.json;
        feature["metadata"] = json!({"stamp.cut": "tool"});
        feature["title"] = json!("Stamp section");
        feature["sketch"]["metadata"] = json!({"l1": {"stamp.role": "transition"}});
        let editing = SketchEdit::new(outline.feature, outline.context, feature, BTreeMap::new(), None);

        assert!(editing.placed.is_ok(), "{:?}", editing.placed.as_ref().err());
        assert_eq!(editing.json["metadata"]["stamp.cut"], "tool");
        let Op::Sketch { sketch, .. } = editing.op().unwrap() else { panic!("expected sketch") };
        assert_eq!(sketch.metadata["l1"]["stamp.role"], "transition");
    }

    #[test]
    fn a_dragged_point_joins_one_near_it() {
        let mut e = open_outline();
        e.hover = Some(Pick::Point("p2".into()));
        assert!(e.start_drag([10.0, 0.0]));
        e.drag_to([19.8, 5.1], 0.5);
        let patch = e.end_drag().unwrap();
        assert_eq!(patch["points"]["p2"], json!([20.0, 5.0]), "{patch}");
        assert_eq!(patch["add_constraints"], json!([{"type": "coincident", "points": ["q", "p2"]}]), "{patch}");
    }

    #[test]
    fn a_dragged_point_does_not_join_its_own_line() {
        let mut e = open_outline();
        e.hover = Some(Pick::Point("p2".into()));
        assert!(e.start_drag([10.0, 0.0]));
        e.drag_to([1.0, 1.0], 2.0);
        let patch = e.end_drag().unwrap();
        assert!(patch.get("add_constraints").is_none(), "{patch}");
        assert_eq!(patch["points"]["p2"], json!([1.0, 1.0]), "{patch}");
    }

    /// A lone point dragged near the middle of a line goes onto it and is held there.
    #[test]
    fn a_dragged_point_joins_the_middle_of_a_line() {
        let mut e = open_outline();
        e.hover = Some(Pick::Point("q".into()));
        assert!(e.start_drag([20.0, 5.0]));
        e.drag_to([5.2, 0.1], 0.5);
        let patch = e.end_drag().unwrap();
        assert_eq!(patch["add_constraints"], json!([{"type": "midpoint", "point": "q", "line": "l1"}]), "{patch}");
        assert_eq!(patch["points"]["q"], json!([5.0, 0.0]), "{patch}");
    }

    /// A point dragged near the top of a half circle goes halfway round it (D210).
    #[test]
    fn a_dragged_point_joins_the_middle_of_an_arc() {
        let json = json!({"name": "s", "op": "sketch", "inputs": [],
            "plane": {"origin": [-1000, -1000, 0], "x_axis": [1, 0, 0], "normal": [0, 0, 1]}, "sketch": {
            "points": {"c": [0, 0], "f": [5, 0], "t": [-5, 0], "q": [3, 9]},
            "arcs": {"a": {"center": "c", "from": "f", "to": "t"}}}});
        let id = TopoId::derive("feature").tag("s").finish();
        let mut e = SketchEdit::new("s".into(), Context { id, inputs: Vec::new(), sources: Vec::new() }, json, BTreeMap::new(), None);
        e.hover = Some(Pick::Point("q".into()));
        assert!(e.start_drag([3.0, 9.0]));
        e.drag_to([0.2, 5.1], 0.5);
        let patch = e.end_drag().unwrap();
        assert_eq!(patch["add_constraints"], json!([{"type": "midpoint", "point": "q", "line": "a"}]), "{patch}");
        let q = patch["points"]["q"].as_array().unwrap();
        assert!(q[0].as_f64().unwrap().abs() < 1e-12 && (q[1].as_f64().unwrap() - 5.0).abs() < 1e-12, "{patch}");
    }

    /// A line from the origin: its free end is not joined to the origin, which stands under its
    /// other end (the line would shrink to nothing).
    #[test]
    fn a_dragged_point_does_not_join_the_origin_under_its_line() {
        let json = json!({"name": "s", "op": "sketch", "inputs": [], "sketch": {
            "points": {"p1": [0, 0], "p2": [10, 0]}, "lines": {"l1": {"from": "p1", "to": "p2"}}}});
        let id = TopoId::derive("feature").tag("s").finish();
        let mut e = SketchEdit::new("s".into(), Context { id, inputs: Vec::new(), sources: Vec::new() }, json, BTreeMap::new(), None);
        assert!(e.placed.as_ref().unwrap().solved.points.contains_key(mcadr_ops::ORIGIN));
        e.hover = Some(Pick::Point("p2".into()));
        assert!(e.start_drag([10.0, 0.0]));
        e.drag_to([1.0, 1.0], 2.0);
        let patch = e.end_drag().unwrap();
        assert!(patch.get("add_constraints").is_none(), "{patch}");
    }

    #[test]
    fn no_tolerance_no_join() {
        let mut e = open_outline();
        e.hover = Some(Pick::Point("p2".into()));
        assert!(e.start_drag([10.0, 0.0]));
        e.drag_to([19.8, 5.1], 0.0);
        let patch = e.end_drag().unwrap();
        assert!(patch.get("add_constraints").is_none(), "{patch}");
        assert_eq!(patch["points"]["p2"], json!([19.8, 5.1]), "{patch}");
    }

    /// A line dragged by its middle moves with the cursor, its ends together; the width given
    /// and the corner fixed keep the rest where it is (issue #57).
    #[test]
    fn a_line_drags_whole() {
        let mut e = edit();
        e.hover = Some(Pick::Curve("top".into()));
        assert!(e.start_drag([6.0, 4.0]));
        e.drag_to([6.5, 6.0], 0.0);
        let patch = e.end_drag().unwrap();
        let near = |v: &Json, want: f64| (v.as_f64().unwrap() - want).abs() < 1e-9;
        assert!(near(&patch["points"]["c"][1], 6.0) && near(&patch["points"]["d"][1], 6.0), "{patch}");
        assert!(near(&patch["points"]["c"][0], 12.0) && near(&patch["points"]["d"][0], 0.0), "the sides stay vertical: {patch}");
    }

    /// Two lines selected and dragged by one of them go together, keeping their shape; what is
    /// not selected stays.
    #[test]
    fn the_selection_drags_together() {
        let json = json!({"name": "s", "op": "sketch", "inputs": [], "sketch": {
            "points": {"p1": [0, 0], "p2": [1, 4], "p3": [6, 6], "q": [20, 0]},
            "lines": {"l1": {"from": "p1", "to": "p2"}, "l2": {"from": "p2", "to": "p3"}},
            "circles": {"c": {"center": "q", "diameter": 3}}}});
        let id = TopoId::derive("feature").tag("s").finish();
        let mut e = SketchEdit::new("s".into(), Context { id, inputs: Vec::new(), sources: Vec::new() }, json, BTreeMap::new(), None);
        e.selected = vec![Pick::Curve("l1".into()), Pick::Curve("l2".into())];
        e.hover = Some(Pick::Curve("l2".into()));
        assert!(e.start_drag([3.5, 5.0]));
        e.drag_to([5.5, 2.0], 0.0);
        let patch = e.end_drag().unwrap();
        assert_eq!(patch["points"], json!({"p1": [2.0, -3.0], "p2": [3.0, 1.0], "p3": [8.0, 3.0]}));
    }

    /// The selection as a group: named past `g<k>`, with a badge; selected again, it is that
    /// group (Ungroup); dragged by the badge, all of it moves; taken apart, its elements stay.
    #[test]
    fn groups_from_the_selection() {
        let json = json!({"name": "s", "op": "sketch", "inputs": [], "sketch": {
            "points": {"p1": [0, 0], "p2": [1, 4], "p3": [6, 6], "q": [20, 0]},
            "lines": {"l1": {"from": "p1", "to": "p2"}, "l2": {"from": "p2", "to": "p3"}},
            "circles": {"c": {"center": "q", "diameter": 3}}}});
        let id = TopoId::derive("feature").tag("s").finish();
        let mut e = SketchEdit::new("s".into(), Context { id, inputs: Vec::new(), sources: Vec::new() }, json, BTreeMap::new(), None);
        e.selected = vec![Pick::Curve("l1".into()), Pick::Curve("l2".into()), Pick::Constraint(0)];
        let sent = e.group_selection().unwrap();
        assert_eq!(sent["groups"], json!({"g1": ["l1", "l2"]}), "elements only");
        assert_eq!(e.selected_group(), None, "a dimension is selected too");
        e.selected = e.group_picks("g1");
        assert_eq!(e.selected_group().as_deref(), Some("g1"));
        let badge = e.badges(600.0).into_iter().find(|b| b.pick == Pick::Group("g1".into())).expect("a badge");
        assert_eq!(e.hit(badge.at.0, badge.at.1, 600.0, |_| (0.0, 0.0)), Some(Pick::Group("g1".into())));
        e.selected.clear();
        // `MCADR_GROUP_SHOT=file.png` saves a picture with the cursor on the badge.
        if let Some(path) = std::env::var_os("MCADR_GROUP_SHOT") {
            e.hover = Some(Pick::Group("g1".into()));
            let mut h = egui_kittest::Harness::builder().with_size([600.0, 600.0]).wgpu().build_ui(|ui| {
                let rect = ui.max_rect();
                ui.painter().rect_filled(rect, 0.0, egui::Color32::from_rgb(235, 238, 242));
                e.paint(ui.painter(), rect);
            });
            h.run();
            h.render().unwrap().save(path).unwrap();
        }
        e.hover = Some(Pick::Group("g1".into()));
        assert!(e.start_drag([0.0, 0.0]));
        e.drag_to([1.0, 1.0], 0.0);
        let moved = e.end_drag().unwrap();
        assert_eq!(moved["points"], json!({"p1": [1.0, 1.0], "p2": [2.0, 5.0], "p3": [7.0, 7.0]}), "the circle stays");
        let sent = e.ungroup("g1");
        assert_eq!(sent["groups"], json!({"g1": null}));
        assert!(e.groups().is_empty() && e.json["sketch"]["lines"].get("l1").is_some());
    }

    /// Dragged where it cannot go, frame after frame, a point stays put: no flicker between the
    /// pinned and the projected placement.
    #[test]
    fn a_drag_is_steady() {
        let mut e = edit();
        e.hover = Some(Pick::Point("c".into()));
        assert!(e.start_drag([12.0, 4.0]));
        let at = |e: &SketchEdit| e.placed.as_ref().map(|p| p.solved.points["c"]).unwrap();
        e.drag_to([15.0, 7.0], 0.0);
        let first = at(&e);
        for _ in 0..4 {
            e.drag_to([15.0, 7.0], 0.0);
            assert_eq!(at(&e), first);
        }
        // The width is given: the corner slides up its side to the cursor's height.
        assert!((first.x - 12.0).abs() < 1e-9 && (first.y - 7.0).abs() < 1e-9, "{first:?}");
    }

    /// The plate's region is filled with its holes open; pushed out of the outline, a hole is
    /// a region of its own.
    #[test]
    fn regions_are_filled_holes_open() {
        let area = |e: &SketchEdit| {
            e.fill.iter().map(|t| 0.5 * ((t[1][0] - t[0][0]) * (t[2][1] - t[0][1]) - (t[2][0] - t[0][0]) * (t[1][1] - t[0][1])).abs()).sum::<f64>()
        };
        let mut e = edit();
        assert!((area(&e) - 48.0).abs() < 1e-9, "{}", area(&e));
        e.json["sketch"]["points"]["h"] = json!([6, 2]);
        e.json["sketch"]["circles"] = json!({"hole": {"center": "h", "diameter": 2}});
        e.solve();
        assert!(area(&e) < 48.0 - 3.0, "the hole is open: {}", area(&e));
        e.json["sketch"]["points"]["h"] = json!([30, 2]);
        e.solve();
        assert!(area(&e) > 48.0 + 3.0, "outside, a disc: {}", area(&e));
    }

    /// A dimension tells what it ties, to be shown with it: a point and a line, an arc; a
    /// measure too. An arc's length takes room for its sign.
    #[test]
    fn dimensions_tell_what_they_tie() {
        let mut e = edit();
        e.json["sketch"]["points"]["o"] = json!([20, 0]);
        e.json["sketch"]["points"]["s"] = json!([25, 0]);
        e.json["sketch"]["points"]["t"] = json!([20, 5]);
        e.json["sketch"]["arcs"] = json!({"bend": {"center": "o", "from": "s", "to": "t"}});
        e.json["sketch"]["constraints"].as_array_mut().unwrap().extend([
            json!({"type": "point_line", "point": "c", "line": "bottom", "value": 4}),
            json!({"type": "arc_length", "arc": "bend", "value": 7.85}),
            json!({"type": "arc_angle", "arc": "bend", "degrees": 90}),
            json!({"type": "angle", "lines": ["bottom", "left"], "degrees": 270}),
            json!({"type": "vertical_distance", "points": ["b", "t"], "value": 5}),
        ]);
        e.solve();
        assert_eq!(e.referred(&Pick::Constraint(6)), [Pick::Point("c".into()), Pick::Curve("bottom".into())]);
        assert_eq!(e.referred(&Pick::Constraint(7)), [Pick::Curve("bend".into())]);
        let signs: Vec<Option<Sign>> = e.labels().iter().map(|l| l.sign).collect();
        assert_eq!(signs, [None, None, Some(Sign::Arc), Some(Sign::Angle), Some(Sign::Angle), Some(Sign::Vertical), None]);
        assert_eq!(e.referred(&Pick::Measure("height".into())), [Pick::Curve("left".into())]);
        assert!(e.referred(&Pick::Curve("top".into())).is_empty());
        let laid = e.laid_out(600.0, |_| (40.0, 14.0));
        let width = |sign| laid.iter().find(|(l, ..)| l.sign == sign).map(|(.., (w, _))| *w);
        assert_eq!((width(Some(Sign::Arc)), width(None)), (Some(40.0 + SIGN), Some(40.0)));
        // `MCADR_TIE_SHOT=file.png` saves a picture: the arc's length selected, the point's
        // distance under the cursor.
        if let Some(path) = std::env::var_os("MCADR_TIE_SHOT") {
            e.selected = vec![Pick::Constraint(7)];
            e.hover = Some(Pick::Constraint(6));
            e.camera.center = [13.0, 2.5];
            e.camera.half_height = 6.0;
            let mut h = egui_kittest::Harness::builder().with_size([700.0, 400.0]).wgpu().build_ui(|ui| {
                let rect = ui.max_rect();
                ui.painter().rect_filled(rect, 0.0, egui::Color32::from_rgb(235, 238, 242));
                e.paint(ui.painter(), rect);
            });
            h.run();
            h.render().unwrap().save(path).unwrap();
        }
    }

    #[test]
    fn deleting_the_selection() {
        let mut e = edit();
        e.selected = vec![Pick::Curve("top".into()), Pick::Constraint(5), Pick::Measure("height".into())];
        let d = e.delete().unwrap();
        assert_eq!(d["lines"], json!({"top": null}));
        assert_eq!(d["measures"], json!({"height": null}));
        assert_eq!(d["remove_constraints"], json!([{"type": "length", "line": "bottom", "value": "w"}]));
        e.selected.clear();
        assert!(e.delete().is_none());
    }

    /// The sketch as it is drawn over the view; `MCADR_SKETCH_SHOT=file.png` saves a picture.
    #[test]
    fn draws_over_the_view() {
        let mut e = edit();
        e.selected = vec![Pick::Curve("top".into())];
        e.hover = Some(Pick::Constraint(5));
        let shot = std::env::var_os("MCADR_SKETCH_SHOT");
        let builder = egui_kittest::Harness::builder().with_size([600.0, 400.0]);
        let builder = if shot.is_some() { builder.wgpu() } else { builder };
        let mut h = builder.build_ui(|ui| {
            let (rect, _) = ui.allocate_exact_size(ui.available_size(), egui::Sense::hover());
            ui.painter().rect_filled(rect, 0.0, egui::Color32::from_rgb(235, 238, 242));
            e.paint(&ui.painter().with_clip_rect(rect), rect);
        });
        h.run();
        if let Some(path) = shot {
            h.render().unwrap().save(path).unwrap();
        }
    }

    /// A dimension's label standing by a point (a point_line's between the point and its foot):
    /// the click between its digits takes the label, not the point whose grab reaches under
    /// the text (D287).
    #[test]
    fn a_label_stands_over_its_point() {
        let json = json!({"name": "outline", "op": "sketch", "inputs": [], "sketch": {
            "points": {"a": [0, 0], "b": [20, 0], "q": [5, 1]},
            "lines": {"ab": {"from": "a", "to": "b"}},
            "constraints": [{"type": "fix", "point": "a"}, {"type": "horizontal", "line": "ab"},
                            {"type": "fix", "point": "q", "at": [5, 0.5]},
                            {"type": "point_line", "point": "q", "line": "ab", "value": 0.5}]}});
        let id = TopoId::derive("feature").tag("outline").finish();
        let e = SketchEdit::new("outline".into(), Context { id, inputs: Vec::new(), sources: Vec::new() }, json, BTreeMap::new(), None);
        let size = |_: &str| (100.0, 18.0);
        let (k, (x, y), _) =
            e.laid_out(600.0, size).into_iter().find(|(l, _, _)| matches!(l.pick, Pick::Constraint(_))).expect("the distance's label");
        let _ = k;
        // Between the digits: inside the label, and the point's grab reaches here too.
        let (dx, dy) = (x + 3.0, y);
        // The point's grab reaches under the text.
        assert!(e.point_at(dx, dy, 600.0).is_some(), "the point is under the label's text: {:?}", e.point_at(dx, dy, 600.0));
        assert!(
            matches!(e.hit(dx, dy, 600.0, size), Some(Pick::Constraint(_))),
            "the label takes it, not the point: {:?}",
            e.hit(dx, dy, 600.0, size)
        );
        // Off the label, the line still takes.
        assert!(e.hit(x + 120.0, y, 600.0, size).is_some(), "nearby still takes");
    }

    /// The plate of `symmetric_plate.json`: no two labels cover each other, even the two between
    /// the same points. `MCADR_PLATE_SHOT=file.png` saves a picture.
    #[test]
    fn labels_do_not_cover_each_other() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/symmetric_plate.json");
        let model: Json = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let params = model["parameters"].as_object().unwrap().iter().map(|(n, v)| (n.clone(), v.as_f64().unwrap())).collect();
        let id = TopoId::derive("feature").tag("outline").finish();
        let mut e =
            SketchEdit::new("outline".into(), Context { id, inputs: Vec::new(), sources: Vec::new() }, model["features"][0].clone(), params, None);
        e.camera.half_height = 30.0;
        let shot = std::env::var_os("MCADR_PLATE_SHOT");
        let builder = egui_kittest::Harness::builder().with_size([1100.0, 630.0]);
        let builder = if shot.is_some() { builder.wgpu() } else { builder };
        let mut laid = Vec::new();
        let mut h = builder.build_ui(|ui| {
            let (rect, _) = ui.allocate_exact_size(ui.available_size(), egui::Sense::hover());
            ui.painter().rect_filled(rect, 0.0, egui::Color32::from_rgb(235, 238, 242));
            e.paint(&ui.painter().with_clip_rect(rect), rect);
            laid =
                e.laid_out(f64::from(rect.height()), |t| label_size(ui.painter(), t)).into_iter().map(|(l, at, size)| (l.text, at, size)).collect();
        });
        h.run();
        if let Some(path) = shot {
            h.render().unwrap().save(path).unwrap();
        }
        drop(h);
        assert!(laid.iter().any(|(t, ..)| t == "Øhole = 9"), "{:?}", laid.iter().map(|l| &l.0).collect::<Vec<_>>());
        for (i, (a, pa, sa)) in laid.iter().enumerate() {
            for (b, pb, sb) in &laid[i + 1..] {
                let apart = (pa.0 - pb.0).abs() * 2.0 >= sa.0 + sb.0 || (pa.1 - pb.1).abs() * 2.0 >= sa.1 + sb.1;
                assert!(apart, "`{a}` covers `{b}`");
            }
        }
    }

    #[test]
    fn labels_and_curves_are_hit() {
        let e = edit();
        let label = e.labels().into_iter().find(|l| l.pick == Pick::Constraint(5)).unwrap();
        let (x, y) = e.camera.offset(label.at, 600.0);
        assert_eq!(e.hit(x + 3.0, y, 600.0, |_| (40.0, 14.0)), Some(Pick::Constraint(5)));
        let (x, y) = e.camera.offset([12.0, 2.0], 600.0);
        assert_eq!(e.hit(x + 2.0, y, 600.0, |_| (0.0, 0.0)), Some(Pick::Curve("right".into())));
        assert_eq!(e.hit(x + 40.0, y, 600.0, |_| (0.0, 0.0)), None);
    }

    /// A frame dragged to the right takes what is wholly inside; to the left, what it touches.
    #[test]
    fn frames_select_inside_or_touched() {
        let e = edit();
        let at = |q: [f64; 2]| e.camera.offset(q, 600.0);
        let size = |_: &str| (0.0, 0.0);
        // Around the bottom edge only, to the right: the bottom and its corners.
        let (a, b) = (at([-1.0, -1.0]), at([13.0, 1.0]));
        let frame = |a, b| SelectFrame { ends: [a, b], touching: false };
        let mut got = e.framed(frame(a, b), 600.0, size);
        got.retain(|p| !matches!(p, Pick::Constraint(_) | Pick::Measure(_)));
        assert_eq!(got, [Pick::Point("a".into()), Pick::Point("b".into()), Pick::Curve("bottom".into())]);
        // A thin frame across the middle, to the left: the two sides it cuts, no corner, and
        // the height's label on the left side.
        let (a, b) = (at([13.0, 1.5]), at([-1.0, 2.5]));
        let got = e.framed(frame(a, b), 600.0, size);
        assert_eq!(got, [Pick::Curve("left".into()), Pick::Curve("right".into()), Pick::Measure("height".into())]);
        // The same frame to the right: nothing lies wholly inside it.
        assert!(e.framed(frame(b, a), 600.0, size).iter().all(|p| matches!(p, Pick::Constraint(_) | Pick::Measure(_))));
        // The dimension tool's frame takes what it touches either way.
        assert_eq!(e.framed(SelectFrame { ends: [b, a], touching: true }, 600.0, size), e.framed(frame(a, b), 600.0, size));
    }

    /// A frame takes a pattern's copies the way a click on its badge does (D285): inside what
    /// lies wholly in, crossing what it touches; the cell's own curves stay plain curves.
    #[test]
    fn frames_take_a_patterns_copies() {
        let e = sketch_of(json!({
            "points": {"a": [0, 0], "b": [4, 0], "c": [4, 2], "d": [0, 2]},
            "lines": {"ab": {"from": "a", "to": "b"}, "bc": {"from": "b", "to": "c"}, "cd": {"from": "c", "to": "d"}, "da": {"from": "d", "to": "a"}},
            "constraints": [
                {"type": "fix", "point": "a", "at": [0, 0]}, {"type": "fix", "point": "b", "at": [4, 0]},
                {"type": "fix", "point": "c", "at": [4, 2]}, {"type": "fix", "point": "d", "at": [0, 2]},
            ],
            "groups": {"cell": ["ab", "bc", "cd", "da"]},
            "patterns": {"holes": {"of": "cell", "step": [[6, 0], [0, 0]], "count": [3, 1]}}
        }));
        if let Err(err) = &e.placed {
            panic!("not solved: {err:?}");
        }
        let at = |q: [f64; 2]| e.camera.offset(q, 600.0);
        let size = |_: &str| (0.0, 0.0);
        let frame = |a, b| SelectFrame { ends: [a, b], touching: false };
        // Around the copy at x = 12: only that copy; the cell at 0 stays out.
        let got = e.framed(frame(at([11.0, -1.0]), at([17.0, 3.0])), 600.0, size);
        assert_eq!(got, [Pick::Copy("holes".into(), [2, 0])], "{got:?}");
        // Around the cell itself: the curves and points, no copy for the source.
        let got = e.framed(frame(at([-1.0, -1.0]), at([5.0, 3.0])), 600.0, size);
        assert!(got.contains(&Pick::Curve("ab".into())) && !got.iter().any(|p| matches!(p, Pick::Copy(..))), "{got:?}");
        // Both copies the frame covers, in one go.
        let got = e.framed(frame(at([5.0, -1.0]), at([17.0, 3.0])), 600.0, size);
        assert_eq!(got, [Pick::Copy("holes".into(), [1, 0]), Pick::Copy("holes".into(), [2, 0])], "{got:?}");
        // A crossing frame takes the copy it touches.
        let (a, b) = (at([13.0, 0.0]), at([15.0, 5.0]));
        let got = e.framed(SelectFrame { ends: [a, b], touching: true }, 600.0, size);
        assert_eq!(got, [Pick::Copy("holes".into(), [2, 0])], "{got:?}");
        // Nothing where the frame is: no copy.
        assert!(e.framed(frame(at([20.0, -1.0]), at([24.0, 3.0])), 600.0, size).is_empty());
    }

    /// An angle's label stands inside the angle, by the point where its lines meet.
    #[test]
    fn angle_labels_stand_by_the_vertex() {
        // Lines meeting at (10, 0): one toward (0, 0), one toward (10, 8).
        let at = angle_spot(([0.0, 0.0], [10.0, 0.0]), ([10.0, 0.0], [10.0, 8.0]));
        assert!((at[0] - (10.0 - 2.0 * libm::sqrt(0.5))).abs() < 1e-9 && (at[1] - 2.0 * libm::sqrt(0.5)).abs() < 1e-9, "{at:?}");
        assert_eq!(angle_spot(([0.0, 0.0], [4.0, 0.0]), ([0.0, 2.0], [4.0, 2.0])), [2.0, 1.0]);
    }

    /// Geometric constraints have badges by what they tie; a click on one picks the constraint.
    #[test]
    fn constraints_have_badges() {
        let e = edit();
        let glyphs: Vec<(Pick, Glyph)> = e.badges(600.0).into_iter().map(|b| (b.pick, b.glyph)).collect();
        assert_eq!(
            glyphs,
            [
                (Pick::Constraint(0), Glyph::Fix),
                (Pick::Constraint(1), Glyph::Horizontal),
                (Pick::Constraint(2), Glyph::Vertical),
                (Pick::Constraint(3), Glyph::Horizontal),
                (Pick::Constraint(4), Glyph::Vertical),
            ]
        );
        let b = &e.badges(600.0)[2];
        assert_eq!(e.hit(b.at.0 + 3.0, b.at.1, 600.0, |_| (0.0, 0.0)), Some(Pick::Constraint(2)));
    }

    /// A sketch from its JSON, solved with no parameters.
    fn sketch_of(sketch: Json) -> SketchEdit {
        let json = json!({"name": "s", "op": "sketch", "inputs": [], "sketch": sketch});
        let id = TopoId::derive("feature").tag("s").finish();
        SketchEdit::new("s".into(), Context { id, inputs: Vec::new(), sources: Vec::new() }, json, BTreeMap::new(), None)
    }

    fn solved(e: &SketchEdit, n: &str) -> [f64; 2] {
        let p = &e.placed.as_ref().unwrap().solved.points[n];
        [p.x, p.y]
    }

    /// The dimension line of the label picked by `pick`, rounded to 1e-9.
    fn dimension_line(e: &SketchEdit, pick: Pick) -> Segments {
        let r = |v: f64| (v * 1e9).round() / 1e9 + 0.0;
        let l = e.labels().into_iter().find(|l| l.pick == pick).unwrap();
        l.line.iter().map(|[a, b]| [[r(a[0]), r(a[1])], [r(b[0]), r(b[1])]]).collect()
    }

    /// A point's distance to a line shows a dashed segment from the point square to the line,
    /// the line extended where the foot falls past its end.
    #[test]
    fn point_line_dimension_runs_from_the_point_to_the_line() {
        let e = sketch_of(json!({
            "points": {"a": [0, 0], "b": [30, 0], "c": [5, 12], "d": [35, 12], "e": [40, 0], "f": [50, 20], "q": [20, 25]},
            "lines": {"low": {"from": "a", "to": "b"}, "high": {"from": "c", "to": "d"}, "slant": {"from": "e", "to": "f"}},
            "constraints": [{"type": "point_line", "point": "c", "line": "low", "value": 12},
                            {"type": "point_line", "point": "q", "line": "slant", "value": 18}]}));
        // `c` ends `high`, parallel to `low`: the distance between the lines, a third into the
        // stretch they share (5 to 30).
        let x = (40.0_f64 / 3.0 * 1e9).round() / 1e9;
        assert_eq!(dimension_line(&e, Pick::Constraint(0)), [[[x, 12.0], [x, 0.0]]]);
        let (q, f0, f1) = (solved(&e, "q"), solved(&e, "e"), solved(&e, "f"));
        let l = e.labels().into_iter().find(|l| l.pick == Pick::Constraint(1)).unwrap();
        assert_eq!(l.line.len(), 1);
        let [from, foot] = l.line[0];
        assert!((from[0] - q[0]).abs() < 1e-9 && (from[1] - q[1]).abs() < 1e-9, "{from:?}");
        let (d, w) = ([f1[0] - f0[0], f1[1] - f0[1]], [foot[0] - q[0], foot[1] - q[1]]);
        assert!((d[0] * w[0] + d[1] * w[1]).abs() < 1e-9, "not square to the line");
        assert!(((foot[0] - f0[0]) * d[1] - (foot[1] - f0[1]) * d[0]).abs() < 1e-9, "foot off the line");
    }

    /// A distance between parallel lines, written from a corner of a rectangle to the far side,
    /// stands across a third of the two, not down the side through the corner (sketch_test3).
    #[test]
    fn a_distance_between_parallel_lines_stands_between_them() {
        let e = sketch_of(json!({
            "points": {"p1": [0, 0], "p2": [10, 0], "p3": [10, 8], "p4": [0, 8]},
            "lines": {"l1": {"from": "p1", "to": "p2"}, "l2": {"from": "p4", "to": "p1"}, "l3": {"from": "p2", "to": "p3"}, "l4": {"from": "p3", "to": "p4"}},
            "constraints": [{"type": "point_line", "point": "p1", "line": "l4", "value": 8}]}));
        let third = |x: f64| (x * 1e9).round() / 1e9;
        // A third along `l4` from its start `p3` (10, 8), the label halfway up.
        assert_eq!(dimension_line(&e, Pick::Constraint(0)), [[[third(20.0 / 3.0), 0.0], [third(20.0 / 3.0), 8.0]]]);
        let label = e.labels().into_iter().find(|l| l.pick == Pick::Constraint(0)).unwrap();
        assert_eq!(label.at.map(third), [third(20.0 / 3.0), 4.0]);
        // Shifted lines: a third into the stretch they share, 6 to 10 along `low`.
        let e = sketch_of(json!({
            "points": {"a": [0, 0], "b": [10, 0], "c": [6, 5], "d": [20, 5]},
            "lines": {"low": {"from": "a", "to": "b"}, "high": {"from": "c", "to": "d"}},
            "constraints": [{"type": "point_line", "point": "c", "line": "low", "value": 5}]}));
        assert_eq!(dimension_line(&e, Pick::Constraint(0)), [[[third(22.0 / 3.0), 5.0], [third(22.0 / 3.0), 0.0]]]);
    }

    /// A distance between two points is one segment between them.
    #[test]
    fn distance_dimension_joins_its_points() {
        let e = sketch_of(json!({"points": {"a": [0, 0], "b": [30, 40]},
            "constraints": [{"type": "distance", "points": ["a", "b"], "value": 50}]}));
        assert_eq!(dimension_line(&e, Pick::Constraint(0)), [[[0.0, 0.0], [30.0, 40.0]]]);
    }

    /// A horizontal distance has extension lines up to a dimension line level with its label, and
    /// a vertical one the same, sideways.
    #[test]
    fn horizontal_and_vertical_dimensions_have_extension_lines() {
        let e = sketch_of(json!({"points": {"a": [0, 0], "b": [20, 10], "c": [0, 0], "d": [20, 10]},
            "constraints": [{"type": "horizontal_distance", "points": ["a", "b"], "value": 20},
                            {"type": "vertical_distance", "points": ["c", "d"], "value": 10}]}));
        assert_eq!(dimension_line(&e, Pick::Constraint(0)), [[[0.0, 0.0], [0.0, 5.0]], [[0.0, 5.0], [20.0, 5.0]], [[20.0, 5.0], [20.0, 10.0]]]);
        assert_eq!(dimension_line(&e, Pick::Constraint(1)), [[[0.0, 0.0], [10.0, 0.0]], [[10.0, 0.0], [10.0, 10.0]], [[10.0, 10.0], [20.0, 10.0]]]);
    }

    /// A reference dimension is drawn with the same line as a driving one.
    #[test]
    fn a_reference_dimension_has_its_line() {
        let e = sketch_of(json!({
            "points": {"a": [0, 0], "b": [30, 0], "c": [5, 12]},
            "lines": {"low": {"from": "a", "to": "b"}},
            "measures": {"gap": {"type": "point_line", "point": "c", "line": "low"}}}));
        assert_eq!(dimension_line(&e, Pick::Measure("gap".into())), [[[5.0, 12.0], [5.0, 0.0]]]);
    }

    /// A length, a radius and a diameter label stand alone: no line under them.
    #[test]
    fn lengths_radii_and_diameters_have_no_line() {
        let e = sketch_of(json!({
            "points": {"a": [0, 0], "b": [10, 0], "o": [20, 0], "s": [25, 0], "t": [20, 5], "h": [40, 0]},
            "lines": {"base": {"from": "a", "to": "b"}},
            "arcs": {"bend": {"center": "o", "from": "s", "to": "t"}},
            "circles": {"hole": {"center": "h", "diameter": 4}},
            "constraints": [{"type": "length", "line": "base", "value": 10}, {"type": "radius", "arc": "bend", "value": 5}]}));
        let labels = e.labels();
        for pick in [Pick::Constraint(0), Pick::Constraint(1), Pick::Curve("hole".into())] {
            let l = labels.iter().find(|l| l.pick == pick).unwrap_or_else(|| panic!("no label for {pick:?}"));
            assert!(l.line.is_empty(), "{pick:?}");
        }
    }

    /// Derived caches follow `apply`, `refresh`, drags and solves; none stays stale.
    #[test]
    fn derived_caches_follow_edits() {
        let mut e = edit();
        assert_eq!(e.drawn()["b"], [12.0, 0.0]);
        assert!(e.groups().is_empty());
        assert!(e.labels().iter().any(|l| l.text == "w = 12"));

        let mut patch = serde_json::Map::new();
        patch.insert("points".into(), json!({"b": [13.0, 0.0]}));
        patch.insert("groups".into(), json!({"g": ["bottom", "top"]}));
        e.apply(patch);
        assert_eq!(e.drawn()["b"], [13.0, 0.0]);
        assert_eq!(e.groups()["g"], ["bottom", "top"]);
        assert!(e.labels().iter().any(|l| l.text == "w = 12"));

        let mut json = e.json.clone();
        json["sketch"]["points"]["b"] = json!([14.0, 0.0]);
        e.refresh(e.context.clone(), json, BTreeMap::from([("w".into(), 14.0)]));
        assert_eq!(e.drawn()["b"], [14.0, 0.0]);
        assert!(e.labels().iter().any(|l| l.text == "w = 14"));

        e.hover = Some(Pick::Point("c".into()));
        assert!(e.start_drag([14.0, 4.0]));
        e.drag_to([14.0, 7.0], 0.0);
        let _ = e.end_drag();
        assert_eq!(e.drawn()["c"], [14.0, 7.0]);
        assert!(e.labels().iter().any(|l| l.text == "(7)"), "{:?}", e.labels().iter().map(|l| &l.text).collect::<Vec<_>>());

        let json = json!({"name": "s", "op": "sketch", "inputs": [], "sketch": {
            "points": {"a": [0, 0], "b": [20, 0]},
            "circles": {"one": {"center": "a", "diameter": 10}, "two": {"center": "b", "diameter": 10}},
            "constraints": [{"type": "equal_radius", "curves": ["one", "two"]}]}});
        let id = TopoId::derive("feature").tag("s").finish();
        let mut e = SketchEdit::new("s".into(), Context { id, inputs: Vec::new(), sources: Vec::new() }, json, BTreeMap::new(), None);
        assert_eq!(e.followed_circles().len(), 1);
        let mut patch = serde_json::Map::new();
        patch.insert("remove_constraints".into(), json!([{"type": "equal_radius", "curves": ["one", "two"]}]));
        e.apply(patch);
        assert!(e.followed_circles().is_empty());
    }

    /// `hit` after `paint` reuses the laid-out labels and badges of the frame.
    #[test]
    fn hit_and_paint_share_the_frame_cache() {
        let e = edit();
        let mut laid_before: Option<Rc<Vec<Laid>>> = None;
        let mut laid_after: Option<Rc<Vec<Laid>>> = None;
        let mut badges_before: Option<Rc<Vec<Badge>>> = None;
        let mut badges_after: Option<Rc<Vec<Badge>>> = None;
        let mut h = egui_kittest::Harness::builder().with_size([600.0, 400.0]).build_ui(|ui| {
            let rect = ui.max_rect();
            let painter = ui.painter().with_clip_rect(rect);
            e.paint(&painter, rect);
            let height = f64::from(rect.height());
            laid_before = e.derived.borrow().laid.as_ref().map(|c| Rc::clone(&c.value));
            badges_before = e.derived.borrow().badges.as_ref().map(|c| Rc::clone(&c.value));
            let _ = e.hit_with_painter(0.0, 0.0, height, &painter);
            laid_after = e.derived.borrow().laid.as_ref().map(|c| Rc::clone(&c.value));
            badges_after = e.derived.borrow().badges.as_ref().map(|c| Rc::clone(&c.value));
        });
        h.run();
        drop(h);
        let (Some(lb), Some(la)) = (laid_before, laid_after) else { panic!("laid-out labels are cached") };
        assert!(Rc::ptr_eq(&lb, &la), "hit reused the laid-out labels of paint");
        let (Some(bb), Some(ba)) = (badges_before, badges_after) else { panic!("badges are cached") };
        assert!(Rc::ptr_eq(&bb, &ba), "hit reused the badges of paint");
    }

    /// Label text sizes are cached, cleared when the sketch changes and when `pixels_per_point`
    /// changes.
    #[test]
    fn label_sizes_are_cached_and_reset() {
        let mut e = edit();
        let mut h = egui_kittest::Harness::builder().with_size([600.0, 400.0]).with_pixels_per_point(1.0).build_ui(|ui| {
            let painter = ui.painter();
            let _ = e.label_size(painter, "probe");
            let d = e.derived.borrow();
            assert!(d.label_sizes.contains_key("probe"));
            assert_eq!(d.label_sizes_gen, d.generation);
            assert_eq!(d.label_sizes_ppp, 1.0_f32.to_bits());
        });
        h.run();
        drop(h);

        let mut h = egui_kittest::Harness::builder().with_size([600.0, 400.0]).with_pixels_per_point(2.0).build_ui(|ui| {
            let painter = ui.painter();
            let _ = e.label_size(painter, "other");
            {
                let d = e.derived.borrow();
                assert!(d.label_sizes.contains_key("other"));
                assert!(!d.label_sizes.contains_key("probe"), "a new pixels_per_point clears the sizes");
                assert_eq!(d.label_sizes_ppp, 2.0_f32.to_bits());
            }
            e.solve();
            assert!(e.derived.borrow().label_sizes.is_empty(), "labels changed: sizes reset");
        });
        h.run();
    }

    /// An empty sketch and the grid at an extreme zoom neither panic nor overflow.
    #[test]
    fn empty_sketch_and_grid_do_not_panic() {
        let id = TopoId::derive("feature").tag("empty").finish();
        let json = json!({"name": "empty", "op": "sketch", "inputs": [], "sketch": {"points": {}}});
        let e = SketchEdit::new("empty".into(), Context { id, inputs: Vec::new(), sources: Vec::new() }, json, BTreeMap::new(), None);
        assert!(e.labels().is_empty());
        assert!(e.groups().is_empty());
        assert!(e.drawn().is_empty());
        assert!(e.followed_circles().is_empty());
        assert!(e.badges(600.0).is_empty());
        assert!(e.laid_out(600.0, |_| (10.0, 10.0)).is_empty());
        assert_eq!(e.hit(100.0, 100.0, 600.0, |_| (10.0, 10.0)), None);
        let camera = SketchCamera { frame: [mcadr_math::Vec3::ZERO; 4], center: [0.0, 0.0], half_height: 1e300 };
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let grid = visible_grid(&camera, rect, 1.0);
        assert!(grid.step.is_finite() && grid.step > 0.0);
        let mut h = egui_kittest::Harness::builder().with_size([800.0, 600.0]).build_ui(|ui| {
            let palette = Palette::current(ui.ctx());
            paint_grid(ui.painter(), &camera, ui.max_rect(), 1.0, &palette);
        });
        h.run();
    }

    /// Curve polylines and AABBs are cached per placed sketch, invalidated on edits, and
    /// viewport-culled during painting.
    #[test]
    fn curve_cache_and_viewport_culling() {
        let mut e = edit();
        let c1 = e.curves_shared();
        let c2 = e.curves_shared();
        assert!(Rc::ptr_eq(&c1, &c2));
        let bottom = c1.get("bottom").expect("cached line");
        assert_eq!(bottom.lo, [0.0, 0.0]);
        assert_eq!(bottom.hi, [12.0, 0.0]);

        // Zooming keeps the curve cache warm.
        e.camera.half_height *= 0.5;
        assert!(Rc::ptr_eq(&c1, &e.curves_shared()));

        // Editing invalidates the curve cache.
        let mut patch = serde_json::Map::new();
        patch.insert("points".into(), json!({"extra": [100.0, 100.0]}));
        e.apply(patch);
        assert!(!Rc::ptr_eq(&c1, &e.curves_shared()));

        // Panning far away culls all geometry without panicking.
        e.camera.center = [10_000.0, 10_000.0];
        e.camera.half_height = 5.0;
        let mut h = egui_kittest::Harness::builder().with_size([600.0, 400.0]).build_ui(|ui| {
            let rect = ui.max_rect();
            e.paint(&ui.painter().with_clip_rect(rect), rect);
        });
        h.run();
    }

    /// Dragging prepares the sketch once, skips 3D `fill` extrusion during `drag_to`, keeps
    /// topology-only caches warm across drag frames, and restores the fill on `end_drag` or
    /// `cancel_drag`.
    #[test]
    fn drag_skips_3d_fill_and_uses_prepared_sketch() {
        let mut e = edit();
        assert!(!e.fill.is_empty(), "closed rectangle is filled before drag");
        let followed_before = e.followed_circles_shared();
        let groups_before = e.groups_shared();
        let drawn_before = e.drawn_shared();
        e.hover = Some(Pick::Point("c".into()));
        assert!(e.start_drag([12.0, 4.0]));
        assert!(e.drag.as_ref().is_some_and(|d| d.prepared.is_some()));
        e.drag_to([12.0, 9.0], 0.0);
        assert!(e.fill.is_empty(), "3D fill is skipped during drag frames");
        assert!((solved(&e, "c")[1] - 9.0).abs() < 1e-6);
        assert!(Rc::ptr_eq(&followed_before, &e.followed_circles_shared()), "followed cache stays warm during drag");
        assert!(Rc::ptr_eq(&groups_before, &e.groups_shared()), "groups cache stays warm during drag");
        assert!(Rc::ptr_eq(&drawn_before, &e.drawn_shared()), "drawn cache stays warm during drag");
        let patch = e.end_drag().expect("drag changed point coordinates");
        assert!(!e.fill.is_empty(), "3D fill is restored on end_drag");
        assert!((patch["points"]["c"][1].as_f64().unwrap() - 9.0).abs() < 1e-6);

        // Cancelling a drag restores both coordinates and 3D fill.
        e.hover = Some(Pick::Point("c".into()));
        assert!(e.start_drag([12.0, 9.0]));
        e.drag_to([12.0, 14.0], 0.0);
        assert!(e.fill.is_empty());
        assert!((solved(&e, "c")[1] - 14.0).abs() < 1e-6);
        e.cancel_drag();
        assert!(e.drag.is_none());
        assert!(!e.fill.is_empty(), "3D fill is restored on cancel_drag");
        assert!((solved(&e, "c")[1] - 9.0).abs() < 1e-6, "cancel_drag restores pre-drag coordinates");
    }

    /// Sketch layers: create board & substrate layers, lock board, verify snap still works while
    /// drag/delete are blocked, toggle visibility, move curves between layers and paint cleanly.
    #[test]
    fn sketch_layers_lock_visibility_snap_move_and_paint() {
        let mut e = edit();
        // Create layers and move the existing rectangle onto "Плата".
        assert!(e.add_layer("Плата", Some([35, 165, 80])).is_some());
        assert_eq!(e.active_layer, "Плата");
        e.selected = vec![Pick::Curve("bottom".into()), Pick::Curve("right".into()), Pick::Curve("top".into()), Pick::Curve("left".into())];
        assert!(e.move_selection_to_layer(Some("Плата")).is_some());
        assert!(e.add_layer("Подложка", Some([45, 120, 225])).is_some());
        assert_eq!(e.active_layer, "Подложка");

        // Lock "Плата": dragging and deleting its curves/points are blocked.
        let locked_board = mcadr_sketch::SketchLayer { color: Some([35, 165, 80]), visible: true, locked: true, construction: false };
        e.set_layer("Плата", locked_board.clone());
        assert!(e.is_locked_curve("top"));
        assert!(e.is_locked_point("c"));
        e.hover = Some(Pick::Point("c".into()));
        assert!(!e.start_drag([12.0, 4.0]), "locked point cannot be dragged");
        e.selected = vec![Pick::Curve("top".into()), Pick::Point("c".into())];
        assert!(e.delete().is_none(), "locked curve/point cannot be deleted");

        // Snapping to a visible locked layer still works (e.g. drawing "Подложка" from "Плата").
        let (sx, sy) = e.camera.offset(solved(&e, "c"), 400.0);
        let spot = e.draft.spot(&e, sx, sy, 400.0, false);
        assert_eq!(spot.snap, crate::draw::Snap::Point("c".into()));

        // Hiding "Плата" hides its curves and points from hit-testing and snapping.
        let hidden_board = mcadr_sketch::SketchLayer { visible: false, ..locked_board };
        e.set_layer("Плата", hidden_board);
        assert!(!e.is_visible_curve("top"));
        assert!(!e.is_visible_point("c"));
        assert_eq!(e.point_at(sx, sy, 400.0), None);
        let spot_hidden = e.draft.spot(&e, sx, sy, 400.0, false);
        assert_ne!(spot_hidden.snap, crate::draw::Snap::Point("c".into()));

        // Painting with layers (both visible and hidden) succeeds without panics.
        let mut h = egui_kittest::Harness::builder().with_size([600.0, 400.0]).build_ui(|ui| {
            let rect = ui.max_rect();
            e.paint(&ui.painter().with_clip_rect(rect), rect);
        });
        h.run();
        drop(h);

        // Removing "Плата" moves its curves back to default layer "0".
        assert!(e.remove_layer("Плата").is_some());
        assert!(e.json["sketch"]["lines"]["top"].get("layer").is_none());
    }

    /// Stage 2 Bezier editor: Pen tool (corner & smooth pulled nodes), handle visibility/picking,
    /// anchor drag carrying handles, Corner/Smooth/Symmetric switching, layer move, trim and paint.
    #[test]
    fn bezier_pen_handles_node_modes_trim_layers_and_paint() {
        let mut e = edit();
        e.draft.take_up(crate::draw::Tool::Bezier);
        let free = |at: [f64; 2]| crate::draw::Spot { at, snap: crate::draw::Snap::Free };

        // 1. Place start anchor (no patch yet), then pull smooth handles at middle node (10, 12),
        // then click end anchor (20, 8): two Beziers with automatic Tangent at middle node.
        let mut draft = std::mem::take(&mut e.draft);
        let p0 = draft.bezier_place(&e, free([0.0, 8.0]), None, false);
        assert!(p0.is_none());
        draft.bezier_begin_pull(free([10.0, 12.0]), [14.0, 14.0]);
        draft.bezier_update_pull([14.0, 15.0]);
        let patch1 = draft.bezier_commit_pull(&e).expect("first bezier segment");
        e.apply(patch1);
        let patch2 = draft.bezier_place(&e, free([20.0, 8.0]), None, false).expect("second bezier segment");
        e.apply(patch2);
        // Third plain click (no drag) also continues smoothly with automatic Tangent by default.
        let patch3 = draft.bezier_place(&e, free([26.0, 14.0]), None, false).expect("third smooth bezier segment");
        e.apply(patch3);
        draft.bezier_end_chain();
        e.draft = draft;

        let p = e.placed.as_ref().unwrap();
        assert_eq!(p.beziers.len(), 3);
        let b1 = p.beziers["b1"].clone();
        let b2 = p.beziers["b2"].clone();
        let mid = b1.to.clone();
        assert_eq!(mid, b2.from);
        assert!(e.is_bezier_anchor(&mid));
        // Automatic Tangent constraints on both smooth joints (pulled and plain click).
        let tangent_count =
            |ed: &SketchEdit| ed.json["sketch"]["constraints"].as_array().map_or(0, |arr| arr.iter().filter(|c| c["type"] == "tangent").count());
        assert_eq!(tangent_count(&e), 2, "both smooth joints must add Tangent constraints");
        let has_tangent = |ed: &SketchEdit| tangent_count(ed) >= 2;

        // 2. Pure handle point `b1.c1` is hidden from `point_at` while unselected, pickable once selected.
        let (hx, hy) = e.camera.offset(solved(&e, &b1.c1), 400.0);
        assert_ne!(e.point_at(hx, hy, 400.0).as_deref(), Some(b1.c1.as_str()));
        e.selected = vec![Pick::Curve("b1".into())];
        assert_eq!(e.point_at(hx, hy, 400.0).as_deref(), Some(b1.c1.as_str()));

        // 3. Paint selected Bezier (with dashed guides & diamond handles) in egui_kittest.
        let mut h = egui_kittest::Harness::builder().with_size([600.0, 400.0]).build_ui(|ui| {
            let rect = ui.max_rect();
            e.paint(&ui.painter().with_clip_rect(rect), rect);
        });
        h.run();
        drop(h);

        // 4. Dragging the middle anchor moves its adjacent handles (`b1.c2`, `b2.c1`) with it.
        let mid_before = solved(&e, &mid);
        let h_before = solved(&e, &b2.c1);
        e.selected.clear();
        e.hover = Some(Pick::Point(mid.clone()));
        assert!(e.start_drag(mid_before));
        e.drag_to([mid_before[0], mid_before[1] + 2.0], 0.0);
        let drag_patch = e.end_drag().expect("anchor drag produces patch");
        assert!(drag_patch["points"].get(&b2.c1).is_some(), "handle moves with dragged anchor");
        let h_after = solved(&e, &b2.c1);
        assert!((h_after[1] - (h_before[1] + 2.0)).abs() < 1e-4);

        // 5. Switch node mode: Corner removes Tangent; Symmetric restores Tangent with equal handles.
        assert!(e.set_bezier_node_kind(&mid, BezierNodeKind::Corner).is_some());
        assert!(!has_tangent(&e), "Corner removes Tangent constraint");
        assert!(e.set_bezier_node_kind(&mid, BezierNodeKind::Symmetric).is_some());
        assert!(has_tangent(&e), "Symmetric restores Tangent constraint");
        let pm = solved(&e, &mid);
        let p_in = solved(&e, &b1.c2);
        let p_out = solved(&e, &b2.c1);
        let l_in = libm::hypot(p_in[0] - pm[0], p_in[1] - pm[1]);
        let l_out = libm::hypot(p_out[0] - pm[0], p_out[1] - pm[1]);
        assert!((l_in - l_out).abs() < 1e-5, "Symmetric handles must have equal lengths: {l_in} vs {l_out}");

        // 6. Move Bezier to a new layer, then trim (no crossings -> deletes the Bezier).
        assert!(e.add_layer("Контур", Some([30, 140, 220])).is_some());
        e.selected = vec![Pick::Curve("b2".into())];
        assert!(e.move_selection_to_layer(Some("Контур")).is_some());
        assert_eq!(e.json["sketch"]["beziers"]["b2"]["layer"].as_str(), Some("Контур"));

        let b2_mid = SketchEdit::middle(e.placed.as_ref().unwrap(), "b2").unwrap();
        let (bx, by) = e.camera.offset(b2_mid, 400.0);
        let plan = crate::trim::plan(&e, bx, by, 400.0, false).expect("trim plan on bezier");
        e.apply(plan.patch);
        assert!(!e.placed.as_ref().unwrap().beziers.contains_key("b2"));
    }
}
