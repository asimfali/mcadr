//! 2D mirror symmetry detection for planar contours, holes, arcs and bend lines.
//!
//! Used by both flat-pattern orientation (`mcadr-ops`) and drawing geometry (`mcadr-drawing`).
//! All trigonometry uses `libm` and all collections are ordered (`BTreeMap`/sorted `Vec`)
//! so results are bit-for-bit deterministic across platforms and thread counts.

use std::collections::BTreeMap;
use std::f64::consts::{FRAC_PI_2, PI, TAU};

use crate::Vec2;

/// A 2D geometric primitive tagged by semantic group (e.g. `0` = contour/cut, `1` = bend up,
/// `2` = bend down). A mirror reflection must map every primitive to a primitive with the same
/// `group`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SymPrimitive2 {
    /// Undirected line segment between `a` and `b`.
    Segment { a: Vec2, b: Vec2, group: u8 },
    /// Counterclockwise circular arc from `start` to `end` (radians).
    Arc { center: Vec2, radius: f64, start: f64, end: f64, group: u8 },
    /// Full circle.
    Circle { center: Vec2, radius: f64, group: u8 },
}

/// A detected mirror symmetry axis in 2D.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SymmetryAxis2 {
    /// Point on the axis (the length-weighted centroid of the figure).
    pub origin: Vec2,
    /// Unit direction along the axis, canonicalized so `angle` is in `[0, PI)`.
    pub dir: Vec2,
    /// Angle of `dir` in radians in `[0, PI)`.
    pub angle: f64,
}

impl SymmetryAxis2 {
    /// Reflect a 2D point across this axis.
    pub fn reflect_point(&self, p: Vec2) -> Vec2 {
        let vx = p.x - self.origin.x;
        let vy = p.y - self.origin.y;
        let proj = vx * self.dir.x + vy * self.dir.y;
        Vec2::new(self.origin.x + 2.0 * proj * self.dir.x - vx, self.origin.y + 2.0 * proj * self.dir.y - vy)
    }
}

/// Relative tolerance for symmetry matching (handles `f64` trig rounding from unfold/rotations
/// while rejecting genuine geometric asymmetry).
const REL_TOL: f64 = 1e-6;
/// Absolute floor for symmetry matching tolerance (in model units, e.g. mm).
const ABS_TOL: f64 = 1e-5;
/// Angular deduplication tolerance for candidate axes (radians).
const ANGLE_TOL: f64 = 1e-5;

/// Find all mirror symmetry axes of a set of 2D primitives, sorted deterministically by `angle`
/// in `[0, PI)`.
pub fn find_symmetry_axes(primitives: &[SymPrimitive2]) -> Vec<SymmetryAxis2> {
    if primitives.is_empty() {
        return Vec::new();
    }

    // 1. Merge collinear overlapping/touching segments per group so split edges match unsplit ones.
    let (scale, tol) = compute_scale_and_tol(primitives);
    if scale <= 1e-12 {
        return Vec::new();
    }
    let normalized = normalize_primitives(primitives, tol);
    if normalized.is_empty() {
        return Vec::new();
    }

    // 2. Length-weighted centroid: every mirror axis must pass through it.
    let Some(origin) = length_weighted_centroid(&normalized) else {
        return Vec::new();
    };

    // 3. Gather candidate axis angles in [0, PI).
    let candidates = candidate_angles(&normalized, origin, tol);

    // 4. Verify each candidate axis deterministically.
    let mut axes = Vec::new();
    for angle in candidates {
        let (s, c) = libm::sincos(angle);
        let axis = SymmetryAxis2 { origin, dir: Vec2::new(c, s), angle };
        if is_symmetric_about(&normalized, &axis, tol) {
            axes.push(axis);
        }
    }
    axes
}

/// Choose a deterministic CCW rotation angle (in `(-PI, PI]`) that aligns a detected symmetry axis
/// horizontally or vertically.
///
/// - Returns `None` if `axes` is empty.
/// - Returns `Some(0.0)` if any symmetry axis is already horizontal or vertical.
/// - Otherwise picks the candidate rotation (aligning an axis horizontally or vertically) that
///   produces a landscape bounding box (`width >= height`), breaking ties by smallest `|rot|` and
///   then smallest `rot`.
pub fn preferred_symmetry_rotation(axes: &[SymmetryAxis2], primitives: &[SymPrimitive2]) -> Option<f64> {
    if axes.is_empty() {
        return None;
    }

    let (_, tol) = compute_scale_and_tol(primitives);

    // If any axis is already horizontal (0 or PI) or vertical (PI/2), keep current orientation.
    for axis in axes {
        if axis.angle <= ANGLE_TOL || (PI - axis.angle).abs() <= ANGLE_TOL || (axis.angle - FRAC_PI_2).abs() <= ANGLE_TOL {
            return Some(0.0);
        }
    }

    let mut best: Option<(bool, f64, f64)> = None; // (is_landscape, abs_rot, rot)
    for axis in axes {
        for raw_rot in [-axis.angle, FRAC_PI_2 - axis.angle] {
            let rot = normalize_signed_angle(raw_rot);
            let (w, h) = rotated_extent(primitives, rot);
            let landscape = w + tol >= h;
            let cand = (landscape, rot.abs(), rot);
            let better = match best {
                None => true,
                Some(cur) => {
                    if cand.0 != cur.0 {
                        cand.0
                    } else if (cand.1 - cur.1).abs() > ANGLE_TOL {
                        cand.1 < cur.1
                    } else {
                        cand.2 < cur.2
                    }
                }
            };
            if better {
                best = Some(cand);
            }
        }
    }
    best.map(|(_, _, rot)| rot)
}

fn canonical_axis_angle(mut angle: f64) -> f64 {
    angle = angle.rem_euclid(PI);
    if (PI - angle).abs() <= ANGLE_TOL || angle.abs() <= ANGLE_TOL { 0.0 } else { angle }
}

fn normalize_signed_angle(mut angle: f64) -> f64 {
    angle = (angle + PI).rem_euclid(TAU) - PI;
    if angle <= -PI {
        angle += TAU;
    }
    if angle.abs() <= 1e-12 { 0.0 } else { angle }
}

fn dist2(a: Vec2, b: Vec2) -> f64 {
    let dx = a.x - b.x;
    let dy = a.y - b.y;
    dx * dx + dy * dy
}

fn dist(a: Vec2, b: Vec2) -> f64 {
    libm::hypot(a.x - b.x, a.y - b.y)
}

fn arc_sweep(start: f64, end: f64) -> f64 {
    let s = (end - start).rem_euclid(TAU);
    if s <= 1e-12 { TAU } else { s }
}

fn arc_point(center: Vec2, radius: f64, angle: f64) -> Vec2 {
    let (s, c) = libm::sincos(angle);
    Vec2::new(center.x + radius * c, center.y + radius * s)
}

fn compute_scale_and_tol(primitives: &[SymPrimitive2]) -> (f64, f64) {
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut extend = |p: Vec2| {
        min_x = min_x.min(p.x);
        max_x = max_x.max(p.x);
        min_y = min_y.min(p.y);
        max_y = max_y.max(p.y);
    };
    for &prim in primitives {
        match prim {
            SymPrimitive2::Segment { a, b, .. } => {
                extend(a);
                extend(b);
            }
            SymPrimitive2::Circle { center, radius, .. } => {
                extend(Vec2::new(center.x - radius, center.y - radius));
                extend(Vec2::new(center.x + radius, center.y + radius));
            }
            SymPrimitive2::Arc { center, radius, start, end, .. } => {
                extend(arc_point(center, radius, start));
                extend(arc_point(center, radius, end));
                let sweep = arc_sweep(start, end);
                for (angle, (dx, dy)) in [(0.0, (1.0, 0.0)), (FRAC_PI_2, (0.0, 1.0)), (PI, (-1.0, 0.0)), (3.0 * FRAC_PI_2, (0.0, -1.0))] {
                    if (angle - start).rem_euclid(TAU) <= sweep {
                        extend(Vec2::new(center.x + dx * radius, center.y + dy * radius));
                    }
                }
            }
        }
    }
    if !min_x.is_finite() {
        return (0.0, ABS_TOL);
    }
    let scale = libm::hypot(max_x - min_x, max_y - min_y);
    let tol = (scale * REL_TOL).max(ABS_TOL);
    (scale, tol)
}

fn rotated_extent(primitives: &[SymPrimitive2], rot: f64) -> (f64, f64) {
    let (s, c) = libm::sincos(rot);
    let r = |p: Vec2| Vec2::new(c * p.x - s * p.y, s * p.x + c * p.y);
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut extend_raw = |q: Vec2| {
        min_x = min_x.min(q.x);
        max_x = max_x.max(q.x);
        min_y = min_y.min(q.y);
        max_y = max_y.max(q.y);
    };
    for &prim in primitives {
        match prim {
            SymPrimitive2::Segment { a, b, .. } => {
                extend_raw(r(a));
                extend_raw(r(b));
            }
            SymPrimitive2::Circle { center, radius, .. } => {
                let q = r(center);
                extend_raw(Vec2::new(q.x - radius, q.y - radius));
                extend_raw(Vec2::new(q.x + radius, q.y + radius));
            }
            SymPrimitive2::Arc { center, radius, start, end, .. } => {
                let q = r(center);
                let s2 = start + rot;
                let e2 = end + rot;
                let sweep = arc_sweep(s2, e2);
                extend_raw(arc_point(q, radius, s2));
                extend_raw(arc_point(q, radius, e2));
                for (angle, (dx, dy)) in [(0.0, (1.0, 0.0)), (FRAC_PI_2, (0.0, 1.0)), (PI, (-1.0, 0.0)), (3.0 * FRAC_PI_2, (0.0, -1.0))] {
                    if (angle - s2).rem_euclid(TAU) <= sweep {
                        extend_raw(Vec2::new(q.x + dx * radius, q.y + dy * radius));
                    }
                }
            }
        }
    }
    if !min_x.is_finite() { (0.0, 0.0) } else { (max_x - min_x, max_y - min_y) }
}

/// Filter degenerate primitives and merge collinear touching/overlapping segments within each group.
fn normalize_primitives(primitives: &[SymPrimitive2], tol: f64) -> Vec<SymPrimitive2> {
    let mut segs_by_group: BTreeMap<u8, Vec<(Vec2, Vec2)>> = BTreeMap::new();
    let mut out = Vec::with_capacity(primitives.len());
    for &prim in primitives {
        match prim {
            SymPrimitive2::Segment { a, b, group } => {
                if dist(a, b) > tol {
                    segs_by_group.entry(group).or_default().push((a, b));
                }
            }
            SymPrimitive2::Circle { center, radius, group } => {
                if radius > tol {
                    out.push(SymPrimitive2::Circle { center, radius, group });
                }
            }
            SymPrimitive2::Arc { center, radius, start, end, group } => {
                if radius > tol && arc_sweep(start, end) * radius > tol {
                    out.push(SymPrimitive2::Arc { center, radius, start, end, group });
                }
            }
        }
    }

    struct LineCluster {
        dir: Vec2,
        off: f64,
        intervals: Vec<(f64, f64)>,
    }

    for (group, segs) in segs_by_group {
        // Group collinear segments by (canonical direction, signed distance to origin).
        let mut clusters: Vec<LineCluster> = Vec::new();
        for (a, b) in segs {
            let len = dist(a, b);
            let mut dx = (b.x - a.x) / len;
            let mut dy = (b.y - a.y) / len;
            // Canonicalize direction so angle in [0, PI).
            if dy < -1e-12 || (dy.abs() <= 1e-12 && dx < 0.0) {
                dx = -dx;
                dy = -dy;
            }
            let dir = Vec2::new(dx, dy);
            let nx = -dy;
            let ny = dx;
            let off = a.x * nx + a.y * ny;
            let ta = a.x * dx + a.y * dy;
            let tb = b.x * dx + b.y * dy;
            let interval = if ta <= tb { (ta, tb) } else { (tb, ta) };

            let mut placed = false;
            for cluster in &mut clusters {
                let c_dir = cluster.dir;
                let cross = (c_dir.x * dir.y - c_dir.y * dir.x).abs();
                if cross <= 1e-6 {
                    // Project `a` and `b` onto cluster normal to check exact collinearity.
                    let c_nx = -c_dir.y;
                    let c_ny = c_dir.x;
                    let da = (a.x * c_nx + a.y * c_ny - cluster.off).abs();
                    let db = (b.x * c_nx + b.y * c_ny - cluster.off).abs();
                    if da <= tol && db <= tol {
                        let c_ta = a.x * c_dir.x + a.y * c_dir.y;
                        let c_tb = b.x * c_dir.x + b.y * c_dir.y;
                        cluster.intervals.push(if c_ta <= c_tb { (c_ta, c_tb) } else { (c_tb, c_ta) });
                        placed = true;
                        break;
                    }
                }
            }
            if !placed {
                clusters.push(LineCluster { dir, off, intervals: vec![interval] });
            }
        }

        for LineCluster { dir, off, mut intervals } in clusters {
            intervals.sort_by(|p, q| p.0.total_cmp(&q.0).then(p.1.total_cmp(&q.1)));
            let mut merged: Vec<(f64, f64)> = Vec::new();
            for (t0, t1) in intervals {
                if let Some(last) = merged.last_mut()
                    && t0 <= last.1 + tol
                {
                    last.1 = last.1.max(t1);
                    continue;
                }
                merged.push((t0, t1));
            }
            let nx = -dir.y;
            let ny = dir.x;
            for (t0, t1) in merged {
                let a = Vec2::new(dir.x * t0 + nx * off, dir.y * t0 + ny * off);
                let b = Vec2::new(dir.x * t1 + nx * off, dir.y * t1 + ny * off);
                out.push(SymPrimitive2::Segment { a, b, group });
            }
        }
    }

    out
}

fn length_weighted_centroid(primitives: &[SymPrimitive2]) -> Option<Vec2> {
    let mut sum_w = 0.0;
    let mut sum_x = 0.0;
    let mut sum_y = 0.0;
    for &prim in primitives {
        match prim {
            SymPrimitive2::Segment { a, b, .. } => {
                let w = dist(a, b);
                sum_w += w;
                sum_x += w * 0.5 * (a.x + b.x);
                sum_y += w * 0.5 * (a.y + b.y);
            }
            SymPrimitive2::Circle { center, radius, .. } => {
                let w = TAU * radius;
                sum_w += w;
                sum_x += w * center.x;
                sum_y += w * center.y;
            }
            SymPrimitive2::Arc { center, radius, start, end, .. } => {
                let sweep = arc_sweep(start, end);
                let w = radius * sweep;
                let mid = start + 0.5 * sweep;
                let (s, c) = libm::sincos(mid);
                let factor = 2.0 * radius * libm::sin(0.5 * sweep) / sweep;
                let cx = center.x + factor * c;
                let cy = center.y + factor * s;
                sum_w += w;
                sum_x += w * cx;
                sum_y += w * cy;
            }
        }
    }
    if sum_w <= 1e-12 { None } else { Some(Vec2::new(sum_x / sum_w, sum_y / sum_w)) }
}

fn candidate_angles(primitives: &[SymPrimitive2], origin: Vec2, tol: f64) -> Vec<f64> {
    let mut raw = vec![0.0, FRAC_PI_2];

    // Principal axes of the 2nd central moment (covariance) of segment/arc/circle mass.
    let mut cxx = 0.0;
    let mut cyy = 0.0;
    let mut cxy = 0.0;
    for &prim in primitives {
        match prim {
            SymPrimitive2::Segment { a, b, .. } => {
                let w = dist(a, b);
                // Exact 2nd moment of a uniform segment: 1/3*(a^2 + a*b + b^2).
                let ax = a.x - origin.x;
                let ay = a.y - origin.y;
                let bx = b.x - origin.x;
                let by = b.y - origin.y;
                cxx += (w / 3.0) * (ax * ax + ax * bx + bx * bx);
                cyy += (w / 3.0) * (ay * ay + ay * by + by * by);
                cxy += (w / 6.0) * (2.0 * ax * ay + ax * by + bx * ay + 2.0 * bx * by);
            }
            SymPrimitive2::Circle { center, radius, .. } => {
                let w = TAU * radius;
                let dx = center.x - origin.x;
                let dy = center.y - origin.y;
                cxx += w * (dx * dx + 0.5 * radius * radius);
                cyy += w * (dy * dy + 0.5 * radius * radius);
                cxy += w * dx * dy;
            }
            SymPrimitive2::Arc { center, radius, start, end, .. } => {
                let sweep = arc_sweep(start, end);
                let w = radius * sweep / 3.0;
                for p in [arc_point(center, radius, start), arc_point(center, radius, start + 0.5 * sweep), arc_point(center, radius, end)] {
                    let dx = p.x - origin.x;
                    let dy = p.y - origin.y;
                    cxx += w * dx * dx;
                    cyy += w * dy * dy;
                    cxy += w * dx * dy;
                }
            }
        }
    }
    let aniso = libm::hypot(cxx - cyy, 2.0 * cxy);
    if aniso > tol * tol {
        let theta = 0.5 * libm::atan2(2.0 * cxy, cxx - cyy);
        raw.push(canonical_axis_angle(theta));
        raw.push(canonical_axis_angle(theta + FRAC_PI_2));
    }

    // Farthest-point reflection candidates per group: handles isotropic shapes (squares, regular
    // polygons, circles with symmetric holes/cuts) at arbitrary rotation angles.
    let mut points_by_group: BTreeMap<u8, Vec<Vec2>> = BTreeMap::new();
    for &prim in primitives {
        match prim {
            SymPrimitive2::Segment { a, b, group } => {
                let pts = points_by_group.entry(group).or_default();
                pts.push(a);
                pts.push(b);
            }
            SymPrimitive2::Circle { center, group, .. } => {
                points_by_group.entry(group).or_default().push(center);
            }
            SymPrimitive2::Arc { center, radius, start, end, group } => {
                let pts = points_by_group.entry(group).or_default();
                pts.push(arc_point(center, radius, start));
                pts.push(arc_point(center, radius, end));
            }
        }
    }

    for pts in points_by_group.values() {
        // Pick a deterministic farthest point P0 from `origin`.
        let mut best: Option<(f64, Vec2)> = None;
        for &p in pts {
            let d = dist(p, origin);
            if d <= tol {
                continue;
            }
            let replace = match best {
                None => true,
                Some((bd, bp)) => d > bd + tol || ((d - bd).abs() <= tol && (p.x, p.y) < (bp.x, bp.y)),
            };
            if replace {
                best = Some((d, p));
            }
        }
        let Some((d_max, p0)) = best else { continue };
        // Every mirror axis must map P0 to some Pj at distance d_max from origin.
        for &pj in pts {
            if (dist(pj, origin) - d_max).abs() > 2.0 * tol {
                continue;
            }
            if dist(p0, pj) <= 2.0 * tol {
                // P0 maps to itself: axis passes through origin and P0.
                raw.push(canonical_axis_angle(libm::atan2(p0.y - origin.y, p0.x - origin.x)));
            } else {
                // Axis is perpendicular bisector of P0 and Pj.
                let dx = pj.x - p0.x;
                let dy = pj.y - p0.y;
                raw.push(canonical_axis_angle(libm::atan2(dx, -dy)));
            }
        }
    }

    // Canonicalize, sort, and deduplicate angles in [0, PI).
    for a in &mut raw {
        *a = canonical_axis_angle(*a);
    }
    raw.sort_by(f64::total_cmp);
    let mut dedup: Vec<f64> = Vec::with_capacity(raw.len());
    for a in raw {
        let dup = dedup.last().is_some_and(|&prev| (a - prev).abs() <= ANGLE_TOL)
            || dedup.first().is_some_and(|&first| (PI - a + first).abs() <= ANGLE_TOL);
        if !dup {
            dedup.push(a);
        }
    }
    dedup
}

fn is_symmetric_about(primitives: &[SymPrimitive2], axis: &SymmetryAxis2, tol: f64) -> bool {
    let tol2 = tol * tol;
    // Bucket by (group, kind: 0 = Segment, 1 = Arc, 2 = Circle).
    let mut segs: BTreeMap<u8, Vec<(Vec2, Vec2)>> = BTreeMap::new();
    let mut arcs: BTreeMap<u8, Vec<(Vec2, f64, f64, f64)>> = BTreeMap::new();
    let mut circles: BTreeMap<u8, Vec<(Vec2, f64)>> = BTreeMap::new();

    for &prim in primitives {
        match prim {
            SymPrimitive2::Segment { a, b, group } => segs.entry(group).or_default().push((a, b)),
            SymPrimitive2::Arc { center, radius, start, end, group } => arcs.entry(group).or_default().push((center, radius, start, end)),
            SymPrimitive2::Circle { center, radius, group } => circles.entry(group).or_default().push((center, radius)),
        }
    }

    for list in segs.values() {
        let mut used = vec![false; list.len()];
        for (i, &(a, b)) in list.iter().enumerate() {
            if used[i] {
                continue;
            }
            let ra = axis.reflect_point(a);
            let rb = axis.reflect_point(b);
            let found = list.iter().enumerate().position(|(j, &(ja, jb))| {
                !used[j] && ((dist2(ra, ja) <= tol2 && dist2(rb, jb) <= tol2) || (dist2(ra, jb) <= tol2 && dist2(rb, ja) <= tol2))
            });
            let Some(j) = found else { return false };
            used[i] = true;
            used[j] = true;
        }
    }

    for list in circles.values() {
        let mut used = vec![false; list.len()];
        for (i, &(c, r)) in list.iter().enumerate() {
            if used[i] {
                continue;
            }
            let rc = axis.reflect_point(c);
            let found = list.iter().enumerate().position(|(j, &(jc, jr))| !used[j] && dist2(rc, jc) <= tol2 && (r - jr).abs() <= tol);
            let Some(j) = found else { return false };
            used[i] = true;
            used[j] = true;
        }
    }

    for list in arcs.values() {
        let mut used = vec![false; list.len()];
        for (i, &(c, r, start, end)) in list.iter().enumerate() {
            if used[i] {
                continue;
            }
            let rc = axis.reflect_point(c);
            // Reflecting a CCW arc [start, end] across `axis` produces a CCW arc from
            // `2*axis.angle - end` to `2*axis.angle - start`.
            let r_start = 2.0 * axis.angle - end;
            let r_end = 2.0 * axis.angle - start;
            let r_p0 = arc_point(rc, r, r_start);
            let r_p1 = arc_point(rc, r, r_end);
            let r_mid = arc_point(rc, r, r_start + 0.5 * arc_sweep(r_start, r_end));
            let found = list.iter().enumerate().position(|(j, &(jc, jr, j_start, j_end))| {
                if used[j] || dist2(rc, jc) > tol2 || (r - jr).abs() > tol {
                    return false;
                }
                let j_p0 = arc_point(jc, jr, j_start);
                let j_p1 = arc_point(jc, jr, j_end);
                let j_mid = arc_point(jc, jr, j_start + 0.5 * arc_sweep(j_start, j_end));
                dist2(r_p0, j_p0) <= tol2 && dist2(r_p1, j_p1) <= tol2 && dist2(r_mid, j_mid) <= tol2
            });
            let Some(j) = found else { return false };
            used[i] = true;
            used[j] = true;
        }
    }

    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(w: f64, h: f64) -> Vec<SymPrimitive2> {
        let p = [Vec2::new(0.0, 0.0), Vec2::new(w, 0.0), Vec2::new(w, h), Vec2::new(0.0, h)];
        (0..4).map(|i| SymPrimitive2::Segment { a: p[i], b: p[(i + 1) % 4], group: 0 }).collect()
    }

    fn rotate_prims(prims: &[SymPrimitive2], angle: f64, shift: Vec2) -> Vec<SymPrimitive2> {
        let (s, c) = libm::sincos(angle);
        let rp = |p: Vec2| Vec2::new(c * p.x - s * p.y + shift.x, s * p.x + c * p.y + shift.y);
        prims
            .iter()
            .map(|&p| match p {
                SymPrimitive2::Segment { a, b, group } => SymPrimitive2::Segment { a: rp(a), b: rp(b), group },
                SymPrimitive2::Circle { center, radius, group } => SymPrimitive2::Circle { center: rp(center), radius, group },
                SymPrimitive2::Arc { center, radius, start, end, group } => {
                    SymPrimitive2::Arc { center: rp(center), radius, start: start + angle, end: end + angle, group }
                }
            })
            .collect()
    }

    #[test]
    fn rectangle_has_two_axes_and_keeps_aligned_orientation() {
        let r = rect(100.0, 40.0);
        let axes = find_symmetry_axes(&r);
        assert_eq!(axes.len(), 2);
        assert!(axes[0].angle.abs() < 1e-6);
        assert!((axes[1].angle - FRAC_PI_2).abs() < 1e-6);
        assert_eq!(preferred_symmetry_rotation(&axes, &r), Some(0.0));
    }

    #[test]
    fn rotated_rectangle_snaps_to_landscape() {
        let r = rotate_prims(&rect(100.0, 40.0), 30.0_f64.to_radians(), Vec2::new(15.0, -20.0));
        let axes = find_symmetry_axes(&r);
        assert_eq!(axes.len(), 2);
        let rot = preferred_symmetry_rotation(&axes, &r).unwrap();
        let (w, h) = rotated_extent(&r, rot);
        assert!((w - 100.0).abs() < 1e-4, "expected width 100, got {w}");
        assert!((h - 40.0).abs() < 1e-4, "expected height 40, got {h}");
    }

    #[test]
    fn rotated_square_finds_all_four_axes() {
        let sq = rotate_prims(&rect(50.0, 50.0), 37.0_f64.to_radians(), Vec2::new(-10.0, 25.0));
        let axes = find_symmetry_axes(&sq);
        assert_eq!(axes.len(), 4, "axes: {axes:?}");
    }

    #[test]
    fn asymmetric_l_shape_has_no_symmetry() {
        let pts =
            [Vec2::new(0.0, 0.0), Vec2::new(100.0, 0.0), Vec2::new(100.0, 20.0), Vec2::new(30.0, 20.0), Vec2::new(30.0, 70.0), Vec2::new(0.0, 70.0)];
        let prims: Vec<_> = (0..pts.len()).map(|i| SymPrimitive2::Segment { a: pts[i], b: pts[(i + 1) % pts.len()], group: 0 }).collect();
        let axes = find_symmetry_axes(&prims);
        assert!(axes.is_empty(), "expected no axes, got {axes:?}");
        assert_eq!(preferred_symmetry_rotation(&axes, &prims), None);
    }

    #[test]
    fn bend_direction_group_distinguishes_up_and_down() {
        let mut sym = rect(100.0, 40.0);
        sym.push(SymPrimitive2::Segment { a: Vec2::new(20.0, 0.0), b: Vec2::new(20.0, 40.0), group: 1 });
        sym.push(SymPrimitive2::Segment { a: Vec2::new(80.0, 0.0), b: Vec2::new(80.0, 40.0), group: 1 });
        assert_eq!(find_symmetry_axes(&sym).len(), 2);

        // One bend Up (group 1), one bend Down (group 2): loses vertical mirror axis, keeps horizontal.
        let mut asym = rect(100.0, 40.0);
        asym.push(SymPrimitive2::Segment { a: Vec2::new(20.0, 0.0), b: Vec2::new(20.0, 40.0), group: 1 });
        asym.push(SymPrimitive2::Segment { a: Vec2::new(80.0, 0.0), b: Vec2::new(80.0, 40.0), group: 2 });
        let axes = find_symmetry_axes(&asym);
        assert_eq!(axes.len(), 1);
        assert!(axes[0].angle.abs() < 1e-6);
    }

    #[test]
    fn split_collinear_edge_matches_unsplit_opposite_edge() {
        // Bottom edge split into two segments, top edge is a single segment.
        let prims = vec![
            SymPrimitive2::Segment { a: Vec2::new(0.0, 0.0), b: Vec2::new(30.0, 0.0), group: 0 },
            SymPrimitive2::Segment { a: Vec2::new(30.0, 0.0), b: Vec2::new(100.0, 0.0), group: 0 },
            SymPrimitive2::Segment { a: Vec2::new(100.0, 0.0), b: Vec2::new(100.0, 40.0), group: 0 },
            SymPrimitive2::Segment { a: Vec2::new(100.0, 40.0), b: Vec2::new(0.0, 40.0), group: 0 },
            SymPrimitive2::Segment { a: Vec2::new(0.0, 40.0), b: Vec2::new(0.0, 0.0), group: 0 },
        ];
        assert_eq!(find_symmetry_axes(&prims).len(), 2);
    }

    #[test]
    fn symmetric_arcs_and_holes_are_detected() {
        // Stadium (slot) shape rotated by 22 degrees with two symmetric holes.
        let prims = vec![
            SymPrimitive2::Segment { a: Vec2::new(0.0, -10.0), b: Vec2::new(40.0, -10.0), group: 0 },
            SymPrimitive2::Arc { center: Vec2::new(40.0, 0.0), radius: 10.0, start: -FRAC_PI_2, end: FRAC_PI_2, group: 0 },
            SymPrimitive2::Segment { a: Vec2::new(40.0, 10.0), b: Vec2::new(0.0, 10.0), group: 0 },
            SymPrimitive2::Arc { center: Vec2::new(0.0, 0.0), radius: 10.0, start: FRAC_PI_2, end: 3.0 * FRAC_PI_2, group: 0 },
            SymPrimitive2::Circle { center: Vec2::new(5.0, 0.0), radius: 3.0, group: 0 },
            SymPrimitive2::Circle { center: Vec2::new(35.0, 0.0), radius: 3.0, group: 0 },
        ];
        let rotated = rotate_prims(&prims, 22.0_f64.to_radians(), Vec2::new(100.0, -50.0));
        let axes = find_symmetry_axes(&rotated);
        assert_eq!(axes.len(), 2, "stadium should have 2 symmetry axes, got {axes:?}");
        let rot = preferred_symmetry_rotation(&axes, &rotated).unwrap();
        let (w, h) = rotated_extent(&rotated, rot);
        assert!((w - 60.0).abs() < 1e-4, "expected width 60, got {w}");
        assert!((h - 20.0).abs() < 1e-4, "expected height 20, got {h}");
    }
}
