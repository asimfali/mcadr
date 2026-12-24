//! Common cuts of placed blanks: shared straight cut lines, individual cut pieces with shared
//! segments removed, and placeholders for bridges.

use mcadr_math::{Sign, Vec2, orient2d, parallel2d, within_rounding};
use mcadr_ops::FlatPiece;
use serde::{Deserialize, Serialize};

use crate::geom::{PlacedBlank, StraightEdge, straight_edges};

/// A straight cut line shared by two parts: material of `parts[0]` is on its left.
#[derive(Clone, Debug, PartialEq)]
pub struct SharedCut {
    pub from: Vec2,
    pub to: Vec2,
    /// Part indices in `placed`, in ascending order: `parts[0] < parts[1]`.
    pub parts: [usize; 2],
}

/// Individual cut curves of one part.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct PartCuts {
    pub outer: Vec<FlatPiece>,
    pub inner: Vec<FlatPiece>,
}

/// A bridge across a cut line: a gap of the cut that holds the parts together.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct Bridge {
    pub from: Vec2,
    pub to: Vec2,
    /// The parts held by the bridge: two indices for a shared cut, one for an outer contour.
    pub parts: Vec<usize>,
}

/// The cut layout before bridges: collapsed shared cuts, individual part curves and bridges.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct CutLayout {
    pub shared: Vec<SharedCut>,
    pub parts: Vec<PartCuts>,
    pub bridges: Vec<Bridge>,
}

#[derive(Clone, Copy)]
enum Axis {
    X,
    Y,
}

impl Axis {
    /// The axis of the dominant direction component of `a -> b`.
    fn of(a: Vec2, b: Vec2) -> Self {
        if (b.x - a.x).abs() >= (b.y - a.y).abs() { Self::X } else { Self::Y }
    }

    fn coord(self, p: Vec2) -> f64 {
        match self {
            Self::X => p.x,
            Self::Y => p.y,
        }
    }

    fn interpolate(self, a: Vec2, b: Vec2, v: f64) -> Vec2 {
        let (ac, bc) = (self.coord(a), self.coord(b));
        if v == ac {
            return a;
        }
        if v == bc {
            return b;
        }
        let t = (v - ac) / (bc - ac);
        Vec2::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)
    }
}

fn opposite(a: &StraightEdge, b: &StraightEdge, axis: Axis) -> bool {
    let da = axis.coord(a.to) - axis.coord(a.from);
    let db = axis.coord(b.to) - axis.coord(b.from);
    (da > 0.0 && db < 0.0) || (da < 0.0 && db > 0.0)
}

fn scale_of(points: &[Vec2], kerf: f64) -> f64 {
    let mut scale = kerf;
    for p in points {
        scale = scale.max(p.x.abs()).max(p.y.abs());
    }
    scale
}

fn piece_interval(piece: &FlatPiece, from: Vec2, to: Vec2) -> Option<(f64, f64)> {
    let FlatPiece::Line(a, b) = piece else {
        return None;
    };
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len = libm::hypot(dx, dy);
    if len == 0.0 || !len.is_finite() {
        return None;
    }
    let (ux, uy) = (dx / len, dy / len);
    let along = |p: Vec2| (p.x - a.x) * ux + (p.y - a.y) * uy;
    let (t0, t1) = (along(from), along(to));
    let (lo, hi) = if t0 < t1 { (t0, t1) } else { (t1, t0) };
    let (lo, hi) = (lo.max(0.0), hi.min(len));
    (hi > lo).then_some((lo, hi))
}

fn remainder_lines(a: Vec2, b: Vec2, intervals: &[(f64, f64)], scale: f64) -> Vec<FlatPiece> {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len = libm::hypot(dx, dy);
    if len == 0.0 || !len.is_finite() {
        return vec![FlatPiece::Line(a, b)];
    }
    let u = Vec2::new(dx / len, dy / len);
    let mut clipped: Vec<(f64, f64)> = intervals
        .iter()
        .filter_map(|&(lo, hi)| {
            let (lo, hi) = (lo.max(0.0), hi.min(len));
            (hi > lo).then_some((lo, hi))
        })
        .collect();
    clipped.sort_by(|x, y| x.0.total_cmp(&y.0).then_with(|| x.1.total_cmp(&y.1)));
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for (lo, hi) in clipped {
        if let Some(last) = merged.last_mut()
            && (lo <= last.1 || within_rounding(lo - last.1, scale))
        {
            if hi > last.1 {
                last.1 = hi;
            }
            continue;
        }
        merged.push((lo, hi));
    }
    let mut gaps: Vec<(f64, f64)> = Vec::new();
    let mut cursor = 0.0;
    for (lo, hi) in merged {
        if lo > cursor && !within_rounding(lo - cursor, scale) {
            gaps.push((cursor, lo));
        }
        if hi > cursor {
            cursor = hi;
        }
    }
    if len > cursor && !within_rounding(len - cursor, scale) {
        gaps.push((cursor, len));
    }
    gaps.into_iter()
        .map(|(t0, t1)| {
            let p0 = if t0 == 0.0 { a } else { Vec2::new(a.x + u.x * t0, a.y + u.y * t0) };
            let p1 = if t1 == len { b } else { Vec2::new(a.x + u.x * t1, a.y + u.y * t1) };
            FlatPiece::Line(p0, p1)
        })
        .collect()
}

/// Collapse straight edges of adjacent placed blanks into shared cut lines and remove the shared
/// segments from the individual outer contours. When `kerf > 0` the parts are expected to be
/// `kerf` apart and the shared line lies midway between their edges.
pub fn common_cuts(placed: &[PlacedBlank], kerf: f64) -> Result<CutLayout, String> {
    if !kerf.is_finite() || kerf < 0.0 {
        return Err("`kerf` must be a finite number at least 0".into());
    }
    if placed.is_empty() {
        return Ok(CutLayout::default());
    }
    let edges = straight_edges(placed)?;
    let mut parts: Vec<PartCuts> = placed.iter().map(|p| PartCuts { outer: p.outer(), inner: p.inner() }).collect();
    let mut removals: Vec<Vec<Vec<(f64, f64)>>> = placed.iter().map(|p| vec![Vec::new(); p.blank.outer.len()]).collect();
    let mut shared = Vec::new();

    // Sweep-line by min_x with AABB rejection reduces common-cut pairing from O(E^2) to O(E log E)
    // while checking every pair that could be within `kerf` + rounding.
    let mut max_coord = kerf.abs().max(1.0);
    let mut sweep: Vec<(f64, f64, f64, f64, usize)> = Vec::with_capacity(edges.len());
    for (idx, edge) in edges.iter().enumerate() {
        let min_x = edge.from.x.min(edge.to.x);
        let max_x = edge.from.x.max(edge.to.x);
        let min_y = edge.from.y.min(edge.to.y);
        let max_y = edge.from.y.max(edge.to.y);
        max_coord = max_coord.max(min_x.abs()).max(max_x.abs()).max(min_y.abs()).max(max_y.abs());
        sweep.push((min_x, max_x, min_y, max_y, idx));
    }
    sweep.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.2.total_cmp(&b.2)).then_with(|| a.4.cmp(&b.4)));
    let margin = kerf + 1e-6 * max_coord + 1e-9;

    for si in 0..sweep.len() {
        let (_, a_max_x, a_min_y, a_max_y, ei) = sweep[si];
        let x_limit = a_max_x + margin;
        for &(b_min_x, _, b_min_y, b_max_y, ej) in &sweep[si + 1..] {
            if b_min_x > x_limit {
                break;
            }
            if b_min_y > a_max_y + margin || a_min_y > b_max_y + margin {
                continue;
            }
            let (a, b) = if edges[ei].part < edges[ej].part {
                (&edges[ei], &edges[ej])
            } else if edges[ei].part > edges[ej].part {
                (&edges[ej], &edges[ei])
            } else {
                continue;
            };
            let scale = scale_of(&[a.from, a.to, b.from, b.to], kerf);
            let d = Vec2::new(a.to.x - a.from.x, a.to.y - a.from.y);
            let e = Vec2::new(b.to.x - b.from.x, b.to.y - b.from.y);
            let len_a = libm::hypot(d.x, d.y);
            let len_b = libm::hypot(e.x, e.y);
            if len_a == 0.0 || len_b == 0.0 {
                continue;
            }
            let cross = |u: Vec2, v: Vec2| u.x * v.y - u.y * v.x;
            // The rounding comparisons below bound the error of the f64 computation, not a
            // geometric tolerance.
            let axis = Axis::of(a.from, a.to);
            if !opposite(a, b, axis) {
                continue;
            }
            let (cut_from, cut_to) = if kerf == 0.0 {
                let da = Vec2::new(b.from.x - a.from.x, b.from.y - a.from.y);
                let db = Vec2::new(b.to.x - a.from.x, b.to.y - a.from.y);
                let on_line = |v: Vec2| cross(d, v);
                let b_from_on_line = orient2d(a.from, a.to, b.from) == Sign::Zero || within_rounding(on_line(da), scale * len_a);
                let b_to_on_line = orient2d(a.from, a.to, b.to) == Sign::Zero || within_rounding(on_line(db), scale * len_a);
                if !b_from_on_line || !b_to_on_line {
                    continue;
                }
                (a.from, a.to)
            } else {
                let parallel = parallel2d(a.from, a.to, b.from, b.to) || within_rounding(cross(d, e), scale * (len_a + len_b));
                if !parallel || orient2d(a.from, a.to, b.from) != Sign::Negative {
                    continue;
                }
                if orient2d(a.from, a.to, b.to) == Sign::Positive {
                    continue;
                }
                let offset = Vec2::new(b.from.x - a.from.x, b.from.y - a.from.y);
                let dist = cross(d, offset).abs() / len_a;
                if !within_rounding(dist - kerf, scale) {
                    continue;
                }
                let nx = d.y / len_a;
                let ny = -d.x / len_a;
                let half = 0.5 * kerf;
                (Vec2::new(a.from.x + nx * half, a.from.y + ny * half), Vec2::new(a.to.x + nx * half, a.to.y + ny * half))
            };
            let (a0, a1) = (axis.coord(a.from), axis.coord(a.to));
            let (b0, b1) = (axis.coord(b.from), axis.coord(b.to));
            let (a_lo, a_hi) = if a0 < a1 { (a0, a1) } else { (a1, a0) };
            let (b_lo, b_hi) = if b0 < b1 { (b0, b1) } else { (b1, b0) };
            let lo = a_lo.max(b_lo);
            let hi = a_hi.min(b_hi);
            if lo >= hi || within_rounding(hi - lo, scale) {
                continue;
            }
            let p_lo = axis.interpolate(cut_from, cut_to, lo);
            let p_hi = axis.interpolate(cut_from, cut_to, hi);
            let (from, to) = if a0 < a1 { (p_lo, p_hi) } else { (p_hi, p_lo) };
            shared.push(SharedCut { from, to, parts: [a.part, b.part] });
            if let Some(interval) = piece_interval(&parts[a.part].outer[a.piece], from, to) {
                removals[a.part][a.piece].push(interval);
            }
            if let Some(interval) = piece_interval(&parts[b.part].outer[b.piece], from, to) {
                removals[b.part][b.piece].push(interval);
            }
        }
    }

    for (part_idx, rems) in removals.iter().enumerate() {
        let mut outer = Vec::with_capacity(parts[part_idx].outer.len());
        for (piece_idx, piece) in parts[part_idx].outer.iter().enumerate() {
            match piece {
                FlatPiece::Line(a, b) if !rems[piece_idx].is_empty() => {
                    let scale = scale_of(&[*a, *b], 0.0);
                    outer.extend(remainder_lines(*a, *b, &rems[piece_idx], scale));
                }
                _ => outer.push(piece.clone()),
            }
        }
        parts[part_idx].outer = outer;
    }
    shared.sort_by(|a, b| {
        a.from
            .x
            .total_cmp(&b.from.x)
            .then_with(|| a.from.y.total_cmp(&b.from.y))
            .then_with(|| a.to.x.total_cmp(&b.to.x))
            .then_with(|| a.to.y.total_cmp(&b.to.y))
    });
    Ok(CutLayout { shared, parts, bridges: Vec::new() })
}
