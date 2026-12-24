//! Placement of flat blanks on a sheet: exact quarter-turn poses, straight outer edges and exact
//! profile loops of transformed blanks.

use std::f64::consts::FRAC_PI_2;

use mcadr_brep::{ProfileArc, ProfileLoop, TopoId};
use mcadr_math::{Vec2, within_rounding};
use mcadr_ops::FlatPiece;
use serde::{Deserialize, Serialize};

use crate::{BendGuide, PartBlank};

/// Mirror across the X axis if `mirror` (y -> -y), rotate CCW by `angle_deg` around the
/// origin, then translate by `offset`. Multiples of 90° are applied exactly (no trig).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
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
        let loop_ = outline_loop(self.blank, &self.pose)?;
        let [min_x, max_x] = loop_extent(&loop_, Vec2::new(1.0, 0.0));
        let [min_y, max_y] = loop_extent(&loop_, Vec2::new(0.0, 1.0));
        Ok([Vec2::new(min_x, min_y), Vec2::new(max_x, max_y)])
    }
}

fn arc_point(center: Vec2, radius: f64, angle: f64) -> Vec2 {
    let (sin, cos) = libm::sincos(angle);
    Vec2::new(center.x + radius * cos, center.y + radius * sin)
}

fn piece_endpoints(piece: &FlatPiece) -> Option<(Vec2, Vec2)> {
    match piece {
        FlatPiece::Line(a, b) => Some((*a, *b)),
        FlatPiece::Arc { center, radius, start, end } => Some((arc_point(*center, *radius, *start), arc_point(*center, *radius, *end))),
        FlatPiece::Circle { .. } => None,
        FlatPiece::Polyline(points) => match points.as_slice() {
            [first, .., last] => Some((*first, *last)),
            _ => None,
        },
        FlatPiece::Spline { .. } => None,
    }
}

fn pieces_to_loop(pieces: &[FlatPiece], id: &str) -> Result<ProfileLoop, String> {
    if pieces.is_empty() {
        return Err(format!("part `{id}`: outer outline is empty"));
    }
    let endpoints: Vec<Option<(Vec2, Vec2)>> = pieces.iter().map(piece_endpoints).collect();
    let dist = |a: Vec2, b: Vec2| libm::hypot(a.x - b.x, a.y - b.y);

    let len = pieces.len();
    let mut points = Vec::new();
    let mut arcs = Vec::new();
    let mut prev_end: Option<Vec2> = None;

    for (i, piece) in pieces.iter().enumerate() {
        match piece {
            FlatPiece::Line(a, b) => {
                points.push(*a);
                arcs.push(None);
                prev_end = Some(*b);
            }
            FlatPiece::Arc { center, radius, start, end } => {
                let s = arc_point(*center, *radius, *start);
                let e = arc_point(*center, *radius, *end);
                let ccw = if len == 1 {
                    true
                } else {
                    let prev_idx = (i + len - 1) % len;
                    let next_idx = (i + 1) % len;
                    let prev_ep = endpoints[prev_idx];
                    let next_ep = endpoints[next_idx];
                    let prev_dist = |pt: Vec2| match prev_end {
                        Some(pe) => dist(pe, pt),
                        None => match prev_ep {
                            Some((ps, pe)) => match &pieces[prev_idx] {
                                FlatPiece::Line(_, _) | FlatPiece::Polyline(_) => dist(pe, pt),
                                _ => dist(ps, pt).min(dist(pe, pt)),
                            },
                            None => 0.0,
                        },
                    };
                    let next_dist = |pt: Vec2| match next_ep {
                        Some((ns, ne)) => match &pieces[next_idx] {
                            FlatPiece::Line(_, _) | FlatPiece::Polyline(_) => dist(ns, pt),
                            _ => dist(ns, pt).min(dist(ne, pt)),
                        },
                        None => 0.0,
                    };
                    prev_dist(s) + next_dist(e) <= prev_dist(e) + next_dist(s)
                };
                if ccw {
                    points.push(s);
                    arcs.push(Some(ProfileArc { center: *center, ccw: true }));
                    prev_end = Some(e);
                } else {
                    points.push(e);
                    arcs.push(Some(ProfileArc { center: *center, ccw: false }));
                    prev_end = Some(s);
                }
            }
            FlatPiece::Circle { center, radius } => {
                points.push(Vec2::new(center.x + radius, center.y));
                arcs.push(Some(ProfileArc { center: *center, ccw: true }));
                points.push(Vec2::new(center.x - radius, center.y));
                arcs.push(Some(ProfileArc { center: *center, ccw: true }));
                prev_end = None;
            }
            FlatPiece::Polyline(points_in) => {
                for w in points_in.windows(2) {
                    points.push(w[0]);
                    arcs.push(None);
                }
                prev_end = points_in.last().copied();
            }
            FlatPiece::Spline { .. } => {
                return Err(format!("part `{id}`: spline outer contour is not supported yet"));
            }
        }
    }
    let n = points.len();
    Ok(ProfileLoop { points, vertices: vec![[TopoId(0); 2]; n], sides: vec![TopoId(0); n], arcs })
}

/// The outer contour of `blank` at `pose` as an exact profile loop: lines are segments, arcs keep
/// their centre and orientation from adjacent-piece connectivity, circles become two half-circle
/// arcs and polylines consecutive segments.
pub fn outline_loop(blank: &PartBlank, pose: &Pose) -> Result<ProfileLoop, String> {
    if blank.outer.is_empty() {
        return Err(format!("part `{}`: outer outline is empty", blank.id));
    }
    let transformed: Vec<FlatPiece> = blank.outer.iter().map(|piece| pose.apply_piece(piece)).collect();
    pieces_to_loop(&transformed, &blank.id)
}

/// The net material area of `blank`: outer contour area minus the areas of closed inner cutouts
/// (circles and closed piece loops), clamped at `>= 0.0`.
pub(crate) fn blank_net_area(blank: &PartBlank) -> Result<f64, String> {
    let outer_area = outline_loop(blank, &Pose::identity())?.area().abs();
    if blank.inner.is_empty() {
        return Ok(outer_area);
    }
    let mut inner_area = 0.0;
    let mut scale = 1.0f64;
    let mut open_pieces: Vec<&FlatPiece> = Vec::new();
    for piece in &blank.inner {
        match piece {
            FlatPiece::Circle { radius, .. } => {
                inner_area += std::f64::consts::PI * radius * radius;
            }
            FlatPiece::Spline { .. } => {}
            _ => {
                if let Some((a, b)) = piece_endpoints(piece) {
                    scale = scale.max(a.x.abs()).max(a.y.abs()).max(b.x.abs()).max(b.y.abs());
                }
                open_pieces.push(piece);
            }
        }
    }
    let near = |a: Vec2, b: Vec2| within_rounding(a.x - b.x, scale) && within_rounding(a.y - b.y, scale);
    let endpoints: Vec<Option<(Vec2, Vec2)>> = open_pieces.iter().map(|p| piece_endpoints(p)).collect();
    let mut used = vec![false; open_pieces.len()];
    for first in 0..open_pieces.len() {
        if used[first] {
            continue;
        }
        let Some((start, mut cur_end)) = endpoints[first] else {
            used[first] = true;
            continue;
        };
        used[first] = true;
        let mut chain = vec![open_pieces[first].clone()];
        let mut closed = near(cur_end, start);
        while !closed {
            let next = (0..open_pieces.len()).find(|&idx| {
                if used[idx] {
                    return false;
                }
                matches!(endpoints[idx], Some((s, e)) if near(s, cur_end) || near(e, cur_end))
            });
            let Some(next) = next else {
                break;
            };
            used[next] = true;
            chain.push(open_pieces[next].clone());
            if let Some((s, e)) = endpoints[next] {
                cur_end = if near(s, cur_end) { e } else { s };
            }
            if near(cur_end, start) {
                closed = true;
            }
        }
        if closed && let Ok(loop_) = pieces_to_loop(&chain, &blank.id) {
            inner_area += loop_.area().abs();
        }
    }
    Ok((outer_area - inner_area).max(0.0))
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
