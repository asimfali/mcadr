//! Datum sketches (M3, D53–D55; arcs and circles M5, D63): points, line segments, arcs and
//! circles in a plane, constraints between them, and the solver that places them.
//!
//! A sketch is data: points with the coordinates they were drawn at, lines between named points,
//! constraints by name. [`solve`] moves the points as little as possible from those coordinates
//! until every constraint holds, so the result is a pure function of the sketch: the same file
//! gives the same geometry bit for bit, whatever was solved before. Each connected group of
//! constrained points is solved on its own, in parallel.
//!
//! Under-constrained sketches solve; [`Solved`] reports the degrees of freedom left and which
//! points can still move. A sketch that cannot be solved is an error naming the constraints that
//! conflict.

mod contours;
mod equations;
mod solver;
pub mod text;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use mcadr_math::Vec2;
use mcadr_math::expr::{ExprError, Num};
use rayon::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use contours::{Contours, Step, contours, contours_all, contours_by, contours_by_layers, reversed};
use equations::{Equations, Group};
pub use text::{CurveSeg, Text, TextAlign, TextLoop, TextOutlines, TextVAlign, text_outlines};

/// Default sketch layer name (primitives with `layer: None` belong to it).
pub const DEFAULT_LAYER: &str = "0";

fn default_true() -> bool {
    true
}

fn is_true(v: &bool) -> bool {
    *v
}

/// A named layer inside a sketch (display color, visibility, lock, construction flag).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SketchLayer {
    /// Display RGB color `[r, g, b]`; `None` uses the sketch editor's theme color.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<[u8; 3]>,
    /// Whether primitives on this layer are visible in the sketch editor.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub visible: bool,
    /// Whether primitives on this layer are locked against dragging/editing/deleting
    /// (they remain snappable and constrainable).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub locked: bool,
    /// When `true`, every primitive on this layer behaves as construction geometry and does not
    /// bound extrusion profiles.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub construction: bool,
}

impl Default for SketchLayer {
    fn default() -> Self {
        Self { color: None, visible: true, locked: false, construction: false }
    }
}

/// Effective layer name for a primitive (`None` or empty → `"0"`).
pub fn effective_layer(layer: Option<&str>) -> &str {
    layer.filter(|s| !s.is_empty()).unwrap_or(DEFAULT_LAYER)
}

/// Whether `layer` is marked as construction in `layers`.
pub fn layer_is_construction(layers: &BTreeMap<String, SketchLayer>, layer: Option<&str>) -> bool {
    layers.get(effective_layer(layer)).is_some_and(|l| l.construction)
}

/// Whether `layer` is locked in `layers`.
pub fn layer_is_locked(layers: &BTreeMap<String, SketchLayer>, layer: Option<&str>) -> bool {
    layers.get(effective_layer(layer)).is_some_and(|l| l.locked)
}

/// Whether `layer` is visible in `layers` (defaults to `true` when absent).
pub fn layer_is_visible(layers: &BTreeMap<String, SketchLayer>, layer: Option<&str>) -> bool {
    layers.get(effective_layer(layer)).is_none_or(|l| l.visible)
}

/// A sketch in its own plane. In JSON:
/// `{"points": {"a": [0, 0], …}, "lines": {"bottom": {"from": "a", "to": "b"}, …},
///   "arcs": {"end": {"center": "c", "from": "b", "to": "d"}}, "circles": {"hole": {"center": "h", "diameter": 5}},
///   "constraints": [{"type": "horizontal", "line": "bottom"}, …]}`.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Sketch {
    /// Points by name, at the coordinates they were drawn at: the solver starts from here.
    #[serde(default)]
    pub points: BTreeMap<String, Vec2>,
    /// Segments between named points.
    #[serde(default)]
    pub lines: BTreeMap<String, Line>,
    /// Arcs between named points, counterclockwise around a named centre: dimensioned by radius.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub arcs: BTreeMap<String, Arc>,
    /// Circles around named points: dimensioned by diameter, as on a drawing. A circle equal to
    /// another (`equal_radius`) takes that one's diameter instead of its own.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub circles: BTreeMap<String, Circle>,
    /// Cubic Bezier curves between named endpoints with named control points (`c1`, `c2`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub beziers: BTreeMap<String, Bezier>,
    /// Text blocks anchored at named points: outlines from TrueType/OpenType fonts, with
    /// optional stencil bridges for falling islands.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub texts: BTreeMap<String, Text>,
    #[serde(default)]
    pub constraints: Vec<Constraint>,
    /// Reference dimensions by name: measured on the solved sketch, they constrain nothing.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub measures: BTreeMap<String, Measure>,
    /// Groups by name: sets of the sketch's points, lines, arcs and circles, to name together
    /// (a pattern's cell, a path). Only a union: they hold nothing, may share elements, hold no
    /// groups. A group's name is no element's.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub groups: BTreeMap<String, Vec<String>>,
    /// Patterns by name: copies of a group's profiles (or of one curve's).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub patterns: BTreeMap<String, Pattern>,
    /// Named layers inside the sketch (`"0"` is the implicit default layer).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub layers: BTreeMap<String, SketchLayer>,
    /// Properties of the sketch's own primitives, by element name, then property name
    /// (D275, D276): `{"<line>": {"stamp.role": "cut", "note": [1, 2]}}`. Any property name and
    /// any JSON value; what one means is for whoever reads it — a preset names `stamp.role`, the
    /// stamping will read it when it starts to (D277). Not geometry: a sketch hashes and computes
    /// as it did without them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<String, BTreeMap<String, serde_json::Value>>,
    /// Only where the points go, from points drawn next to a solution: a conflict is not named
    /// (naming it solves the sketch again without each constraint in turn), a placement not found
    /// in a few iterations is none, and no freedom is counted (`dof` 0, `free` empty: half the
    /// work). A drag tries placements, shows no failure and changes no freedom (D241, D242). Not
    /// in the file.
    #[serde(skip)]
    pub quick: bool,
}

/// The sketch as it was before metadata: geometry only. `Op`'s cache key is its `Debug` (D27),
/// so `metadata` must not reach it: a mark changes no hash and recomputes no geometry (D276).
impl fmt::Debug for Sketch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Destructured whole, so a field added later is not left out of the key without a word.
        let Sketch { points, lines, arcs, circles, beziers, texts, constraints, measures, groups, patterns, layers, metadata: _, quick } = self;
        let mut dbg = f.debug_struct("Sketch");
        dbg.field("points", points).field("lines", lines).field("arcs", arcs).field("circles", circles);
        if !beziers.is_empty() {
            dbg.field("beziers", beziers);
        }
        dbg.field("texts", texts).field("constraints", constraints).field("measures", measures).field("groups", groups).field("patterns", patterns);
        if !layers.is_empty() {
            dbg.field("layers", layers);
        }
        dbg.field("quick", quick).finish()
    }
}

/// Copies of the closed profiles of `of` (a group or a curve): on a grid, along a path or around a
/// point (D128, D153). On the grid of `step`, copy `(i, j)` is moved by `i·step[0] + j·step[1]`,
/// each step `grow` longer than the one before. Either `count` copies along each step, the group
/// itself copy `(0, 0)`; or as many as `fill` (a group bounding a region, or a circle) holds,
/// centred in it, `clearance` from its edge and from every other profile of the sketch, the group
/// a sample only. `skip` leaves copies out, `shift` moves one copy by its own vector: along a path
/// `[along, across]`, around a point `[degrees, outward]`. A copy of a path or of a point is
/// `(i, 0)`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Pattern {
    pub of: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<[[Num; 2]; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<[Num; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grow: Option<[[Num; 2]; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<String>,
    #[serde(default = "zero", skip_serializing_if = "is_zero")]
    pub clearance: Num,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub along: Option<Along>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub around: Option<Around>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<Offset>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skip: Vec<[i64; 2]>,
    /// By copy, `"i,j"`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub shift: BTreeMap<String, [Num; 2]>,
}

impl Pattern {
    /// The curves and groups the pattern is of: its cell (`of`), the region it fills, the ways
    /// (`along`'s path, `around`'s centre, `offset`'s stops), without repeats. They must be of
    /// the sketch the pattern is in (D285).
    pub fn references(&self) -> Vec<&str> {
        let mut out = vec![self.of.as_str()];
        if let Some(f) = &self.fill {
            out.push(f);
        }
        if let Some(o) = &self.offset {
            if let Some(s) = &o.start {
                out.push(s);
            }
            if let Some(e) = &o.end {
                out.push(e);
            }
        }
        if let Some(a) = &self.along {
            out.push(a.path.as_str());
        }
        if let Some(a) = &self.around {
            out.push(a.center.as_str());
        }
        out.dedup();
        out
    }
}

/// `count` copies of open chains (D253), the cell the first of them, each `step` further to the
/// left of the way the group's first curve is drawn (negative: to the right): lines parallel,
/// arcs about the same centres. Each end of each copy stops at the first curve of `start` or
/// `end` (a group or a curve, construction or not, one for both if wished), `clearance` from
/// it, walking from the middle of the copy past its end if need be; without one it stays.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Offset {
    pub step: Num,
    pub count: Num,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<String>,
}

/// Copies along `path` (a group of lines and arcs joined end to end, or one curve), run the way
/// its first curve runs. Copy 0 sits where the cell's centre is nearest the path, and each copy
/// keeps its distance from the path, turned with it if `rotate`. `count` copies `step` apart
/// (negative: back along the path); `count` alone, spread from the cell to the path's end (round
/// a closed path, evenly); `step` alone, as many as the path is long, centred on it, the cell a
/// sample (round a closed path, from the cell). Each step is `grow` longer than the one before.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Along {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<Num>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<Num>,
    #[serde(default = "zero", skip_serializing_if = "is_zero")]
    pub grow: Num,
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    pub rotate: bool,
}

/// `count` copies turned around point `center`: `step` degrees apart, or spread over `angle`
/// (360 by default: evenly round; less: the first copy to the last), counterclockwise, negative
/// clockwise. Each step is `grow` degrees more than the one before.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Around {
    pub center: String,
    pub count: Num,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<Num>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub angle: Option<Num>,
    #[serde(default = "zero", skip_serializing_if = "is_zero")]
    pub grow: Num,
}

fn yes() -> bool {
    true
}

fn is_yes(b: &bool) -> bool {
    *b
}

fn zero() -> Num {
    Num::Value(0.0)
}

fn is_zero(n: &Num) -> bool {
    *n == Num::Value(0.0)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Line {
    pub from: String,
    pub to: String,
    /// A construction line guides other geometry but bounds no profile.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub construction: bool,
    /// Optional sketch layer name; `None` means the default layer (`"0"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<String>,
}

/// An arc counterclockwise around `center` from `from` to `to`. Its ends stay at one distance
/// from the centre.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Arc {
    pub center: String,
    pub from: String,
    pub to: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub construction: bool,
    /// Optional sketch layer name; `None` means the default layer (`"0"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<String>,
}

/// A circle around the point `center`, with a diameter given explicitly or derived from `through`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Circle {
    pub center: String,
    #[serde(default = "zero_diameter", skip_serializing_if = "is_zero_diameter")]
    pub diameter: Num,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub through: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub construction: bool,
    /// Optional sketch layer name; `None` means the default layer (`"0"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<String>,
}

/// A cubic Bezier curve from `from` to `to` with control handles `c1` (at `from`) and `c2` (at `to`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Bezier {
    pub from: String,
    pub c1: String,
    pub c2: String,
    pub to: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub construction: bool,
    /// Optional sketch layer name; `None` means the default layer (`"0"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<String>,
}

fn zero_diameter() -> Num {
    Num::Value(0.0)
}

fn is_zero_diameter(diameter: &Num) -> bool {
    diameter.value() == Some(0.0)
}

/// A constraint, by the names of the points and lines it ties. Lines are directed `from → to`;
/// distances and lengths are positive; angles are in degrees, counterclockwise from the first
/// line to the second.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Constraint {
    Coincident {
        points: [String; 2],
    },
    /// A line along the sketch's X axis, or two points on one horizontal: give `line` or
    /// `points`.
    Horizontal {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        points: Option<[String; 2]>,
    },
    /// A line along the sketch's Y axis, or two points on one vertical.
    Vertical {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        points: Option<[String; 2]>,
    },
    Parallel {
        lines: [String; 2],
    },
    Perpendicular {
        lines: [String; 2],
    },
    /// On one straight line.
    Collinear {
        lines: [String; 2],
    },
    /// Of equal length.
    Equal {
        lines: [String; 2],
    },
    /// The point stays where it was drawn, or, with `at`, stands there. Sides are still decided
    /// where the point was drawn: a projection drawn before the model changed (D87).
    Fix {
        point: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<Vec2>,
    },
    Distance {
        points: [String; 2],
        value: Num,
    },
    /// Distance along the sketch's X axis, on the side the second point was drawn.
    HorizontalDistance {
        points: [String; 2],
        value: Num,
    },
    /// Distance along the sketch's Y axis, on the side the second point was drawn.
    VerticalDistance {
        points: [String; 2],
        value: Num,
    },
    Length {
        line: String,
        value: Num,
    },
    /// Distance from a point to the line through a segment, on the side the point was drawn.
    PointLine {
        point: String,
        line: String,
        value: Num,
    },
    Angle {
        lines: [String; 2],
        degrees: Num,
    },
    /// Radius of an arc.
    Radius {
        arc: String,
        value: Num,
    },
    /// Length along an arc, from its start to its end.
    ArcLength {
        arc: String,
        value: Num,
    },
    /// The angle an arc turns, from its start to its end counterclockwise: over 0, up to 360.
    ArcAngle {
        arc: String,
        degrees: Num,
    },
    /// A line, arc or circle touching an arc or circle, on the side it was drawn: a line's
    /// distance from the centre is the radius; two circles touch outside or inside each other.
    Tangent {
        curves: [String; 2],
    },
    /// The point on a curve: on the line through a segment, or on the circle of an arc or circle.
    On {
        point: String,
        curve: String,
    },
    /// The point halfway along a segment; `line` may name an arc: the point halfway round it, on
    /// its bisector (D210).
    Midpoint {
        point: String,
        line: String,
    },
    /// Two points mirrored in the line through a segment.
    Symmetric {
        points: [String; 2],
        line: String,
    },
    /// Arcs or circles of one radius; of two circles, the second takes the first's diameter.
    EqualRadius {
        curves: [String; 2],
    },
    /// Arcs or circles around one centre.
    Concentric {
        curves: [String; 2],
    },
}

/// A reference dimension: what it measures, as the dimension constraint of the same name would
/// fix it. Lengths in the sketch's units, angles in degrees counterclockwise from the first line
/// to the second, from 0 up to 360.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Measure {
    Distance { points: [String; 2] },
    HorizontalDistance { points: [String; 2] },
    VerticalDistance { points: [String; 2] },
    Length { line: String },
    PointLine { point: String, line: String },
    Angle { lines: [String; 2] },
    Radius { arc: String },
    ArcLength { arc: String },
    ArcAngle { arc: String },
}

impl Sketch {
    /// JSON fields holding the sketch's own named primitives.
    pub const PRIMITIVE_FIELDS: [&'static str; 6] = ["points", "lines", "arcs", "circles", "beziers", "texts"];

    pub fn has_metadata_element(&self, n: &str) -> bool {
        self.points.contains_key(n)
            || self.lines.contains_key(n)
            || self.arcs.contains_key(n)
            || self.circles.contains_key(n)
            || self.beziers.contains_key(n)
            || self.texts.contains_key(n)
    }

    /// Raw layer assignment of curve or text `name`, if any.
    pub fn element_layer(&self, name: &str) -> Option<&str> {
        self.lines
            .get(name)
            .and_then(|l| l.layer.as_deref())
            .or_else(|| self.arcs.get(name).and_then(|a| a.layer.as_deref()))
            .or_else(|| self.circles.get(name).and_then(|c| c.layer.as_deref()))
            .or_else(|| self.beziers.get(name).and_then(|b| b.layer.as_deref()))
            .or_else(|| self.texts.get(name).and_then(|t| t.layer.as_deref()))
    }

    /// Effective layer name of curve or text `name` (`"0"` when unset).
    pub fn effective_layer(&self, name: &str) -> &str {
        effective_layer(self.element_layer(name))
    }

    /// Whether curve `name` behaves as construction geometry (`curve.construction || layer.construction`).
    pub fn is_construction_curve(&self, name: &str) -> bool {
        if let Some(l) = self.lines.get(name) {
            return l.construction || layer_is_construction(&self.layers, l.layer.as_deref());
        }
        if let Some(a) = self.arcs.get(name) {
            return a.construction || layer_is_construction(&self.layers, a.layer.as_deref());
        }
        if let Some(c) = self.circles.get(name) {
            return c.construction || layer_is_construction(&self.layers, c.layer.as_deref());
        }
        if let Some(b) = self.beziers.get(name) {
            return b.construction || layer_is_construction(&self.layers, b.layer.as_deref());
        }
        false
    }

    /// Whether curve or text `name` belongs to a locked layer.
    pub fn is_locked_curve(&self, name: &str) -> bool {
        !self.layers.is_empty() && layer_is_locked(&self.layers, self.element_layer(name))
    }

    /// Whether curve or text `name` belongs to a visible layer.
    pub fn is_visible_curve(&self, name: &str) -> bool {
        self.layers.is_empty() || layer_is_visible(&self.layers, self.element_layer(name))
    }

    pub fn metadata_elements(&self) -> impl Iterator<Item = &String> {
        self.points
            .keys()
            .chain(self.lines.keys())
            .chain(self.arcs.keys())
            .chain(self.circles.keys())
            .chain(self.beziers.keys())
            .chain(self.texts.keys())
    }

    /// Drops properties when their primitive is removed or their property map is empty.
    /// An empty property name is an error.
    pub fn normalize_metadata(&mut self) -> Result<(), String> {
        if let Some((curve, _)) = self.metadata.iter().find(|(_, props)| props.keys().any(String::is_empty)) {
            return Err(format!("metadata of `{curve}`: an empty property name"));
        }
        let mut metadata = std::mem::take(&mut self.metadata);
        metadata.retain(|n, props| !props.is_empty() && self.has_metadata_element(n));
        self.metadata = metadata;
        Ok(())
    }
}

impl Sketch {
    /// The same sketch with every dimension a number: expressions evaluated with parameter
    /// values from `lookup`. An error names the constraint.
    pub fn resolve(&self, lookup: &impl Fn(&str) -> Result<f64, ExprError>) -> Result<Sketch, String> {
        let mut s = self.clone();
        for (name, c) in &mut s.circles {
            if c.through.is_none() {
                c.diameter = Num::Value(c.diameter.resolve(lookup).map_err(|e| format!("circle `{name}`: {e}"))?);
            }
        }
        for (name, t) in &mut s.texts {
            t.height = Num::Value(t.height.resolve(lookup).map_err(|e| format!("text `{name}`: height: {e}"))?);
            t.angle = Num::Value(t.angle.resolve(lookup).map_err(|e| format!("text `{name}`: angle: {e}"))?);
            t.line_spacing = Num::Value(t.line_spacing.resolve(lookup).map_err(|e| format!("text `{name}`: line_spacing: {e}"))?);
            if let Some(bw) = &mut t.bridge_width {
                *bw = Num::Value(bw.resolve(lookup).map_err(|e| format!("text `{name}`: bridge_width: {e}"))?);
            }
        }
        for (name, p) in &mut s.patterns {
            let num = |n: &mut Num, what: &str| -> Result<(), String> {
                *n = Num::Value(n.resolve(lookup).map_err(|e| format!("pattern `{name}`: {what}: {e}"))?);
                Ok(())
            };
            for n in p.step.iter_mut().flatten().flatten().chain(p.count.iter_mut().flatten()) {
                num(n, "step or count")?;
            }
            for n in p.grow.iter_mut().flatten().flatten() {
                num(n, "grow")?;
            }
            if let Some(a) = &mut p.along {
                for n in a.step.iter_mut().chain(a.count.iter_mut()).chain([&mut a.grow]) {
                    num(n, "along")?;
                }
            }
            if let Some(a) = &mut p.around {
                for n in a.step.iter_mut().chain(a.angle.iter_mut()).chain([&mut a.count, &mut a.grow]) {
                    num(n, "around")?;
                }
            }
            if let Some(o) = &mut p.offset {
                num(&mut o.step, "offset")?;
                num(&mut o.count, "offset")?;
            }
            num(&mut p.clearance, "clearance")?;
            for (k, v) in &mut p.shift {
                for n in v {
                    num(n, &format!("shift {k}"))?;
                }
            }
        }
        for (circle, leader) in self.followed_circles()? {
            let d = s.circles[&leader].diameter.clone();
            if let Some(c) = s.circles.get_mut(&circle) {
                c.diameter = d;
            }
        }
        for (k, c) in s.constraints.iter_mut().enumerate() {
            let describe = c.describe(k);
            if let Constraint::Distance { value, .. }
            | Constraint::HorizontalDistance { value, .. }
            | Constraint::VerticalDistance { value, .. }
            | Constraint::Length { value, .. }
            | Constraint::PointLine { value, .. }
            | Constraint::Radius { value, .. }
            | Constraint::ArcLength { value, .. }
            | Constraint::Angle { degrees: value, .. }
            | Constraint::ArcAngle { degrees: value, .. } = c
            {
                *value = Num::Value(value.resolve(lookup).map_err(|e| format!("{describe}: {e}"))?);
            }
        }
        Ok(s)
    }
}

impl Sketch {
    /// The circles whose diameter follows another's through `equal_radius` (the second named
    /// follows the first), each by the circle the chain starts at. An error names a constraint
    /// that ties circles of one diameter already.
    pub fn followed_circles(&self) -> Result<BTreeMap<String, String>, String> {
        fn first<'a>(followed: &'a BTreeMap<String, String>, mut n: &'a str) -> String {
            while let Some(m) = followed.get(n) {
                n = m;
            }
            n.to_string()
        }
        let mut followed = BTreeMap::new();
        for (k, c) in self.constraints.iter().enumerate() {
            if let Constraint::EqualRadius { curves: [a, b] } = c
                && self.circles.get(a).is_some_and(|c| c.through.is_none())
                && self.circles.get(b).is_some_and(|c| c.through.is_none())
            {
                let (a, b) = (first(&followed, a), first(&followed, b));
                if a == b {
                    return Err(format!("{}: the circles are of one diameter already", c.describe(k)));
                }
                followed.insert(b, a);
            }
        }
        Ok(followed.keys().map(|n| (n.clone(), first(&followed, n))).collect())
    }
}

impl Constraint {
    /// How a message names the constraint: its position and what it ties.
    pub(crate) fn describe(&self, k: usize) -> String {
        let (kind, what) = match self {
            Self::Coincident { points } => ("coincident", points.join(", ")),
            Self::Horizontal { line, points } => ("horizontal", line.clone().or_else(|| points.as_ref().map(|p| p.join(", "))).unwrap_or_default()),
            Self::Vertical { line, points } => ("vertical", line.clone().or_else(|| points.as_ref().map(|p| p.join(", "))).unwrap_or_default()),
            Self::Parallel { lines } => ("parallel", lines.join(", ")),
            Self::Perpendicular { lines } => ("perpendicular", lines.join(", ")),
            Self::Collinear { lines } => ("collinear", lines.join(", ")),
            Self::Equal { lines } => ("equal", lines.join(", ")),
            Self::Fix { point, .. } => ("fix", point.clone()),
            Self::Distance { points, value } => ("distance", format!("{} = {value}", points.join(", "))),
            Self::HorizontalDistance { points, value } => ("horizontal_distance", format!("{} = {value}", points.join(", "))),
            Self::VerticalDistance { points, value } => ("vertical_distance", format!("{} = {value}", points.join(", "))),
            Self::Length { line, value } => ("length", format!("{line} = {value}")),
            Self::PointLine { point, line, value } => ("point_line", format!("{point}, {line} = {value}")),
            Self::Angle { lines, degrees } => ("angle", format!("{} = {degrees}°", lines.join(", "))),
            Self::Radius { arc, value } => ("radius", format!("{arc} = {value}")),
            Self::ArcLength { arc, value } => ("arc_length", format!("{arc} = {value}")),
            Self::ArcAngle { arc, degrees } => ("arc_angle", format!("{arc} = {degrees}°")),
            Self::Tangent { curves } => ("tangent", curves.join(", ")),
            Self::On { point, curve } => ("on", format!("{point}, {curve}")),
            Self::Midpoint { point, line } => ("midpoint", format!("{point}, {line}")),
            Self::Symmetric { points, line } => ("symmetric", format!("{} about {line}", points.join(", "))),
            Self::EqualRadius { curves } => ("equal_radius", curves.join(", ")),
            Self::Concentric { curves } => ("concentric", curves.join(", ")),
        };
        format!("#{k} {kind} ({what})")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SketchError {
    /// The sketch refers to something it does not have, or a value makes no sense.
    Invalid(String),
    /// No placement satisfies the constraints; these conflict (each one, removed, would let the
    /// rest be solved).
    Conflict(Vec<String>),
}

impl fmt::Display for SketchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(m) => write!(f, "invalid sketch: {m}"),
            Self::Conflict(c) if c.is_empty() => write!(f, "the constraints cannot all hold"),
            Self::Conflict(c) => write!(f, "the constraints cannot all hold; in conflict: {}", c.join("; ")),
        }
    }
}

impl std::error::Error for SketchError {}

/// A solved sketch.
#[derive(Clone, Debug, PartialEq)]
pub struct Solved {
    pub points: BTreeMap<String, Vec2>,
    /// Degrees of freedom left: independent ways the points can still move.
    pub dof: usize,
    /// Points that can still move, by name: free in the plane (`None`) or sliding along a unit
    /// direction (the first nonzero coordinate positive) — what a dimension would still fix.
    pub free: BTreeMap<String, Option<Vec2>>,
    /// The values of the reference dimensions, by name.
    pub measures: BTreeMap<String, f64>,
    /// How far the points may be off what their constraints say, in the sketch's units: the
    /// solver's convergence (D55). Closer than this, two lines are parallel as far as the
    /// sketch can tell (D228).
    pub tolerance: f64,
}

/// Places the points so that every constraint holds, moving them as little as possible from the
/// coordinates they were drawn at.
pub fn solve(sketch: &Sketch) -> Result<Solved, SketchError> {
    solve_with(sketch, None)
}

/// Solves only the connected components touching `touched` points, reusing the coordinates of
/// unaffected components from `prev` (deterministic, bit-for-bit identical for untouched groups).
///
/// Preconditions: constraints and leading-circle diameters of untouched components match `prev`.
/// When `touched` is empty, all components and unconstrained points are solved from `sketch`.
pub fn solve_incremental(sketch: &Sketch, touched: &BTreeSet<String>, prev: &Solved) -> Result<Solved, SketchError> {
    solve_with(sketch, Some((touched, prev)))
}

fn solve_with(sketch: &Sketch, incremental: Option<(&BTreeSet<String>, &Solved)>) -> Result<Solved, SketchError> {
    let eq = Equations::new(sketch)?;
    let groups = eq.groups();
    let run_group = |g: &Group| {
        if let Some((touched, prev)) = incremental
            && !touched.is_empty()
            && !g.points.iter().any(|&p| touched.contains(&eq.names[p]))
            && g.points.iter().all(|&p| prev.points.contains_key(&eq.names[p]))
        {
            let pts: Vec<Vec2> = g.points.iter().map(|&p| prev.points[&eq.names[p]]).collect();
            let (dof, free) = if sketch.quick { (0, Vec::new()) } else { eq.freedom(g, &eq.scale_points(&pts)) };
            return Ok(GroupResult { points: pts, dof, free });
        }
        solve_group(&eq, g, sketch.quick)
    };
    let active_groups = match incremental {
        Some((touched, _)) if !touched.is_empty() && sketch.quick => {
            groups.iter().filter(|g| g.points.iter().any(|&p| touched.contains(&eq.names[p]))).count()
        }
        _ => groups.len(),
    };
    let solved: Vec<_> = if active_groups <= 1 { groups.iter().map(run_group).collect() } else { groups.par_iter().map(run_group).collect() };
    let mut points = eq.start.clone();
    if let Some((touched, prev)) = incremental
        && !touched.is_empty()
    {
        for &p in &eq.unconstrained {
            if !touched.contains(&eq.names[p])
                && let Some(&old) = prev.points.get(&eq.names[p])
            {
                points[p] = old;
            }
        }
    }
    let mut dof = 2 * eq.unconstrained.len();
    let mut free: Vec<(usize, Option<Vec2>)> = eq.unconstrained.iter().map(|&p| (p, None)).collect();
    for (g, r) in groups.iter().zip(solved) {
        let r = r?;
        for (k, &p) in g.points.iter().enumerate() {
            points[p] = r.points[k];
        }
        dof += r.dof;
        free.extend(r.free);
    }
    for (p, at) in eq.fixed_at.iter().enumerate() {
        if let Some(at) = at {
            points[p] = *at;
        }
    }
    eq.level(&mut points);
    free.sort_unstable_by_key(|f| f.0);
    let measures = eq.measures(&points);
    Ok(Solved {
        points: eq.names.iter().cloned().zip(points).collect(),
        dof,
        free: free.into_iter().map(|(p, d)| (eq.names[p].clone(), d)).collect(),
        measures,
        tolerance: eq.tolerance(),
    })
}

struct GroupResult {
    points: Vec<Vec2>,
    dof: usize,
    free: Vec<(usize, Option<Vec2>)>,
}

fn solve_group(eq: &Equations, g: &Group, quick: bool) -> Result<GroupResult, SketchError> {
    let fitted = eq.fit(g, &g.constraints, if quick { solver::QUICK_ITER } else { solver::MAX_ITER });
    match fitted {
        Some(x) if quick => Ok(GroupResult { points: eq.unscale(g, &x), dof: 0, free: Vec::new() }),
        Some(x) => {
            let (dof, free) = eq.freedom(g, &x);
            Ok(GroupResult { points: eq.unscale(g, &x), dof, free })
        }
        None if quick => Err(SketchError::Conflict(Vec::new())),
        None => Err(SketchError::Conflict(eq.conflicts(g))),
    }
}

#[cfg(test)]
mod tests;
