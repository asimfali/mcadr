//! Placement of flat blanks on a sheet: exact quarter-turn poses, straight outer edges and exact
//! profile loops of transformed blanks.

use std::f64::consts::FRAC_PI_2;

use mcadr_brep::{ProfileArc, ProfileLoop, TopoId};
use mcadr_math::{Vec2, within_rounding};
use mcadr_ops::FlatPiece;

use crate::{BendGuide, PartBlank};

/// Mirror across the X axis if `mirror` (y -> -y), rotate CCW by `angle_deg` around the
/// origin, then translate by `offset`. Multiples of 90° are applied exactly (no trig).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub offset: Vec2,
    pub angle_deg: f64,
    pub mirror: bool,
}

impl Pose {
    pub fn identity() -> Self {
        Self { offset: Vec2::new(0.0, 0.0), angle_deg: 0.0, mirror: false }
    }

    pub fn apply_point(&self, p: Vec2) -> Vec2 {
        let p = if self.mirror { Vec2::new(p.x, -p.y) } else { p };
        let (quarters, remainder) = split_angle(self.angle_deg);
        let rotated = if remainder == 0.0 {
            exact_quarter_turn(p, quarters)
        } else {
            let (sin, cos) = libm::sincos(remainder.to_radians());
            let rest = Vec2::new(p.x * cos - p.y * sin, p.x * sin + p.y * cos);
            exact_quarter_turn(rest, quarters)
        };
        Vec2::new(rotated.x + self.offset.x, rotated.y + self.offset.y)
    }

    /// The pose that applies `inner` first and then `outer`: `outer(inner(p))`.
    pub(crate) fn compose(outer: &Pose, inner: &Pose) -> Pose {
        let sign = if outer.mirror { -1.0 } else { 1.0 };
        Pose { offset: outer.apply_point(inner.offset), angle_deg: outer.angle_deg + sign * inner.angle_deg, mirror: outer.mirror != inner.mirror }
    }

    pub fn apply_piece(&self, piece: &FlatPiece) -> FlatPiece {
        match piece {
            FlatPiece::Line(a, b) => FlatPiece::Line(self.apply_point(*a), self.apply_point(*b)),
            FlatPiece::Arc { center, radius, start, end } => {
                let phi = self.rotation_radians();
                let (start, end) = if self.mirror { (phi - end, phi - start) } else { (start + phi, end + phi) };
                FlatPiece::Arc { center: self.apply_point(*center), radius: *radius, start, end }
            }
            FlatPiece::Circle { center, radius } => FlatPiece::Circle { center: self.apply_point(*center), radius: *radius },
            FlatPiece::Spline { degree, control_points, knots } => FlatPiece::Spline {
                degree: *degree,
                control_points: control_points.iter().map(|&p| self.apply_point(p)).collect(),
                knots: knots.clone(),
            },
            FlatPiece::Polyline(points) => FlatPiece::Polyline(points.iter().map(|&p| self.apply_point(p)).collect()),
        }
    }

    fn rotation_radians(&self) -> f64 {
        let (quarters, remainder) = split_angle(self.angle_deg);
        if remainder == 0.0 { quarters * FRAC_PI_2 } else { quarters * FRAC_PI_2 + remainder.to_radians() }
    }
}

/// Splits an angle in degrees into whole quarter turns and a non-negative remainder below 90°.
/// The remainder is shared by angles that differ by a multiple of 90°, so their rotations differ
/// exactly by quarter turns.
fn split_angle(angle_deg: f64) -> (f64, f64) {
    if !angle_deg.is_finite() {
        return (0.0, angle_deg);
    }
    let quarters = (angle_deg / 90.0).floor();
    (quarters, angle_deg - quarters * 90.0)
}

fn exact_quarter_turn(p: Vec2, quarters: f64) -> Vec2 {
    match (quarters.rem_euclid(4.0) as i32).rem_euclid(4) {
        0 => p,
        1 => Vec2::new(-p.y, p.x),
        2 => Vec2::new(-p.x, -p.y),
        _ => Vec2::new(p.y, -p.x),
    }
}

/// The extents `[min, max]` of the projections of a profile loop onto `dir`: the loop points and
/// the extreme point of every arc whose angle lies on that arc, counterclockwise or clockwise.
pub(crate) fn loop_extent(loop_: &ProfileLoop, dir: Vec2) -> [f64; 2] {
    let tau = std::f64::consts::TAU;
    let dot = |p: Vec2| p.x * dir.x + p.y * dir.y;
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    let n = loop_.points.len();
    for (k, &p) in loop_.points.iter().enumerate() {
        let value = dot(p);
        min = min.min(value);
        max = max.max(value);
        if let Some(arc) = loop_.arc(k) {
            let q = loop_.points[(k + 1) % n];
            let r = libm::hypot(p.x - arc.center.x, p.y - arc.center.y);
            let c = dot(arc.center);
            let from = libm::atan2(p.y - arc.center.y, p.x - arc.center.x);
            let to = libm::atan2(q.y - arc.center.y, q.x - arc.center.x);
            let sweep = if arc.ccw { (to - from).rem_euclid(tau) } else { (from - to).rem_euclid(tau) };
            for (angle, value) in [(libm::atan2(dir.y, dir.x), c + r), (libm::atan2(-dir.y, -dir.x), c - r)] {
                let offset = if arc.ccw { (angle - from).rem_euclid(tau) } else { (from - angle).rem_euclid(tau) };
                if offset <= sweep || within_rounding(offset - sweep, 1.0) || within_rounding(tau - offset, 1.0) {
                    min = min.min(value);
                    max = max.max(value);
                }
            }
        }
    }
    [min, max]
}

/// A blank with its placement on a sheet.
#[derive(Clone, Copy, Debug)]
pub struct PlacedBlank<'a> {
    pub blank: &'a PartBlank,
    pub pose: Pose,
}

impl<'a> PlacedBlank<'a> {
    pub fn outer(&self) -> Vec<FlatPiece> {
        self.blank.outer.iter().map(|p| self.pose.apply_piece(p)).collect()
    }

    pub fn inner(&self) -> Vec<FlatPiece> {
        self.blank.inner.iter().map(|p| self.pose.apply_piece(p)).collect()
    }

    pub fn bends(&self) -> Vec<BendGuide> {
        self.blank.bends.iter().map(|b| BendGuide { curve: self.pose.apply_piece(&b.curve), direction: b.direction }).collect()
    }

    pub fn bounds(&self) -> Result<[Vec2; 2], String> {
        let (lo, hi) = outline_loop(self.blank, &self.pose)?.bounds();
        Ok([lo, hi])
    }
}

/// The outer contour of `blank` at `pose` as an exact profile loop: lines are segments, arcs keep
/// their centre, circles become two half-circle arcs and polylines consecutive segments.
pub fn outline_loop(blank: &PartBlank, pose: &Pose) -> Result<ProfileLoop, String> {
    if blank.outer.is_empty() {
        return Err(format!("part `{}`: outer outline is empty", blank.id));
    }
    let mut points = Vec::new();
    let mut arcs = Vec::new();
    let arc_at = |angle: f64, center: Vec2, radius: f64| {
        let (sin, cos) = libm::sincos(angle);
        Vec2::new(center.x + radius * cos, center.y + radius * sin)
    };
    for piece in &blank.outer {
        match pose.apply_piece(piece) {
            FlatPiece::Line(a, _) => {
                points.push(a);
                arcs.push(None);
            }
            FlatPiece::Arc { center, radius, start, .. } => {
                points.push(arc_at(start, center, radius));
                arcs.push(Some(ProfileArc { center, ccw: true }));
            }
            FlatPiece::Circle { center, radius } => {
                points.push(Vec2::new(center.x + radius, center.y));
                arcs.push(Some(ProfileArc { center, ccw: true }));
                points.push(Vec2::new(center.x - radius, center.y));
                arcs.push(Some(ProfileArc { center, ccw: true }));
            }
            FlatPiece::Polyline(points_in) => {
                for w in points_in.windows(2) {
                    points.push(w[0]);
                    arcs.push(None);
                }
            }
            FlatPiece::Spline { .. } => {
                return Err(format!("part `{}`: spline outer contour is not supported yet", blank.id));
            }
        }
    }
    let n = points.len();
    Ok(ProfileLoop { points, vertices: vec![[TopoId(0); 2]; n], sides: vec![TopoId(0); n], arcs })
}

/// A straight piece of an outer contour oriented so that the part's material is on its left.
#[derive(Clone, Debug, PartialEq)]
pub struct StraightEdge {
    pub part: usize,
    pub piece: usize,
    pub from: Vec2,
    pub to: Vec2,
}

/// Straight segments of the outer contours of all placed blanks: only non-zero `FlatPiece::Line`
/// pieces, in part and `outer` order, oriented with the part's material on the left.
pub fn straight_edges(placed: &[PlacedBlank]) -> Result<Vec<StraightEdge>, String> {
    let mut edges = Vec::new();
    for (part, placed) in placed.iter().enumerate() {
        let ccw = outline_loop(placed.blank, &placed.pose)?.counterclockwise();
        for (piece, p) in placed.blank.outer.iter().enumerate() {
            let FlatPiece::Line(a, b) = placed.pose.apply_piece(p) else {
                continue;
            };
            if a == b {
                continue;
            }
            let (from, to) = if ccw { (a, b) } else { (b, a) };
            edges.push(StraightEdge { part, piece, from, to });
        }
    }
    Ok(edges)
}
