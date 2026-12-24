//! Bridges across cut lines: break straight cuts of a [`CutLayout`] by bridge gaps around a
//! profile width, spacing/count, corner and bend clearances.

use std::f64::consts::TAU;

use mcadr_brep::segments_touch;
use mcadr_math::{Arc2, Carrier, Sign, Vec2, crossings, orient2d, segment_touches_arc, within_rounding};
use mcadr_ops::FlatPiece;

use crate::cut::{Bridge, CutLayout, SharedCut};
use crate::geom::PlacedBlank;
use crate::{BendGuide, BridgesProfile};

#[derive(Clone, Copy)]
pub(crate) struct LineParams {
    pub(crate) from: Vec2,
    pub(crate) to: Vec2,
    pub(crate) len: f64,
    pub(crate) u: Vec2,
    pub(crate) scale: f64,
}

impl LineParams {
    pub(crate) fn new(from: Vec2, to: Vec2) -> Option<Self> {
        let (dx, dy) = (to.x - from.x, to.y - from.y);
        let len = libm::hypot(dx, dy);
        if len <= 0.0 || !len.is_finite() {
            return None;
        }
        let u = Vec2::new(dx / len, dy / len);
        let scale = from.x.abs().max(from.y.abs()).max(to.x.abs()).max(to.y.abs()).max(len);
        Some(Self { from, to, len, u, scale })
    }

    pub(crate) fn point(&self, t: f64) -> Vec2 {
        if t == 0.0 {
            self.from
        } else if t == self.len {
            self.to
        } else {
            Vec2::new(self.from.x + self.u.x * t, self.from.y + self.u.y * t)
        }
    }

    pub(crate) fn projection(&self, p: Vec2) -> f64 {
        (p.x - self.from.x) * self.u.x + (p.y - self.from.y) * self.u.y
    }

    pub(crate) fn perp_distance(&self, p: Vec2) -> f64 {
        ((p.x - self.from.x) * (-self.u.y) + (p.y - self.from.y) * self.u.x).abs()
    }

    fn on_segment(&self, t: f64) -> Option<f64> {
        if t < 0.0 {
            within_rounding(t, self.scale).then_some(0.0)
        } else if t > self.len {
            within_rounding(t - self.len, self.scale).then_some(self.len)
        } else {
            Some(t)
        }
    }

    fn project_on_segment(&self, p: Vec2) -> Option<f64> {
        self.on_segment(self.projection(p))
    }
}

fn angle_on_arc(p: Vec2, center: Vec2, start: f64, end: f64) -> bool {
    let angle = libm::atan2(p.y - center.y, p.x - center.x);
    let sweep = (end - start).rem_euclid(TAU);
    if sweep == 0.0 && (end - start).abs() >= TAU {
        return true;
    }
    let offset = (angle - start).rem_euclid(TAU);
    offset <= sweep || within_rounding(offset - sweep, 1.0) || within_rounding(TAU - offset, 1.0)
}

fn arc_point(center: Vec2, radius: f64, angle: f64) -> Vec2 {
    let (sin, cos) = libm::sincos(angle);
    Vec2::new(center.x + radius * cos, center.y + radius * sin)
}

fn line_segment_intervals(line: &LineParams, q0: Vec2, q1: Vec2) -> Vec<(f64, f64)> {
    let (p0, p1) = (line.from, line.to);
    if orient2d(p0, p1, q0) == Sign::Zero && orient2d(p0, p1, q1) == Sign::Zero {
        let (t0, t1) = (line.projection(q0), line.projection(q1));
        let (lo, hi) = if t0 < t1 { (t0, t1) } else { (t1, t0) };
        let (lo, hi) = (lo.max(0.0), hi.min(line.len));
        return if lo <= hi { vec![(lo, hi)] } else { Vec::new() };
    }
    if !segments_touch(p0, p1, q0, q1) {
        return Vec::new();
    }
    crossings(Carrier::Line(p0, p1), Carrier::Line(q0, q1)).into_iter().filter_map(|point| line.project_on_segment(point).map(|t| (t, t))).collect()
}

fn circle_intervals(line: &LineParams, center: Vec2, radius: f64, arc: Option<(f64, f64)>) -> Vec<(f64, f64)> {
    let from = arc.map_or_else(|| Vec2::new(center.x + radius, center.y), |(start, _)| arc_point(center, radius, start));
    let to = arc.map_or(from, |(_, end)| arc_point(center, radius, end));
    let exact = Arc2 { center, from, to };
    if !segment_touches_arc(line.from, line.to, &exact) {
        return Vec::new();
    }
    let candidates = crossings(Carrier::Line(line.from, line.to), Carrier::Circle(center, radius));
    let mut out = Vec::new();
    if candidates.is_empty() {
        // A tangent where the rounded roots came out empty.
        let t = line.projection(center);
        if let Some(t) = line.on_segment(t) {
            let foot = line.point(t);
            let on_arc = match arc {
                Some((start, end)) => angle_on_arc(foot, center, start, end),
                None => true,
            };
            if on_arc {
                out.push((t, t));
            }
        }
    } else {
        for p in candidates {
            if let Some(t) = line.project_on_segment(p) {
                let on_arc = match arc {
                    Some((start, end)) => angle_on_arc(p, center, start, end),
                    None => true,
                };
                if on_arc {
                    out.push((t, t));
                }
            }
        }
    }
    out
}

pub(crate) fn bend_intervals(line: &LineParams, piece: &FlatPiece) -> Result<Vec<(f64, f64)>, String> {
    match piece {
        FlatPiece::Line(q0, q1) => Ok(line_segment_intervals(line, *q0, *q1)),
        FlatPiece::Arc { center, radius, start, end } => Ok(circle_intervals(line, *center, *radius, Some((*start, *end)))),
        FlatPiece::Circle { center, radius } => Ok(circle_intervals(line, *center, *radius, None)),
        FlatPiece::Polyline(points) => {
            let mut out = Vec::new();
            for w in points.windows(2) {
                out.extend(line_segment_intervals(line, w[0], w[1]));
            }
            Ok(out)
        }
        FlatPiece::Spline { .. } => Err("bend guide spline is not supported for bridges".into()),
    }
}

/// The bridge width, spacing and optional exact count shared by cut lines and cassettes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BridgeBreak {
    pub width: f64,
    pub spacing: f64,
    pub count: Option<u32>,
}

impl BridgeBreak {
    pub(crate) fn from_profile(bridges: &BridgesProfile) -> Self {
        Self { width: bridges.width, spacing: bridges.spacing, count: bridges.count }
    }
}

/// Intervals of a segment parameter in `[0, len]`.
type ParamSpans = Vec<(f64, f64)>;

/// Breaks a segment of length `len` with bridges. `forbidden` holds intervals in `[0, len]` where
/// a bridge center is not allowed (already widened by half the bridge width and clearance). The
/// ends forbid centers in `[0, start_clearance + width / 2]` and
/// `[len - end_clearance - width / 2, len]`. When `strict_count` is `true` and `opts.count` is
/// `Some(n)`, fails if `n` bridges cannot fit; when `false`, gracefully places as many bridges as
/// fit (or 0 if none fit). Returns the remaining cut pieces and the bridge gaps, both as intervals
/// of the segment parameter in `[0, len]`.
pub(crate) fn bridge_spans(
    len: f64,
    scale: f64,
    opts: &BridgeBreak,
    start_clearance: f64,
    end_clearance: f64,
    forbidden: &[(f64, f64)],
    strict_count: bool,
) -> Result<(ParamSpans, ParamSpans), String> {
    let half = 0.5 * opts.width;
    let mut zones: Vec<(f64, f64)> = forbidden.to_vec();
    zones.push((0.0, start_clearance + half));
    zones.push((len - end_clearance - half, len));
    let mut clamped: Vec<(f64, f64)> = zones
        .into_iter()
        .filter_map(|(lo, hi)| {
            let (lo, hi) = (lo.max(0.0), hi.min(len));
            (lo <= hi).then_some((lo, hi))
        })
        .collect();
    clamped.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for (lo, hi) in clamped {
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
    let mut allowed: Vec<(f64, f64)> = Vec::new();
    let mut cursor = 0.0;
    for (lo, hi) in merged {
        if lo > cursor && !within_rounding(lo - cursor, scale) {
            allowed.push((cursor, lo));
        }
        if hi > cursor {
            cursor = hi;
        }
    }
    if len > cursor && !within_rounding(len - cursor, scale) {
        allowed.push((cursor, len));
    }

    let validate_centers = |centers: &[f64]| -> Result<Vec<(f64, f64)>, String> {
        let mut intervals: Vec<(f64, f64)> = Vec::with_capacity(centers.len());
        let mut previous_hi: Option<f64> = None;
        for &c in centers {
            let mut lo = c - half;
            let mut hi = c + half;
            if lo < 0.0 {
                if within_rounding(lo, scale) {
                    lo = 0.0;
                } else {
                    return Err("`bridges`: a bridge extends outside the cut line".into());
                }
            }
            if hi > len {
                if within_rounding(hi - len, scale) {
                    hi = len;
                } else {
                    return Err("`bridges`: a bridge extends outside the cut line".into());
                }
            }
            if let Some(prev) = previous_hi
                && (lo <= prev || within_rounding(lo - prev, scale))
            {
                return Err("`bridges`: bridge centers are closer than or equal to `bridges.width`".into());
            }
            intervals.push((lo, hi));
            previous_hi = Some(hi);
        }
        Ok(intervals)
    };

    let intervals: Vec<(f64, f64)> = match opts.count {
        Some(n) => {
            let total: f64 = allowed.iter().map(|&(a, b)| b - a).sum();
            if allowed.is_empty() || total <= 0.0 || !total.is_finite() {
                if strict_count {
                    return Err(format!("`bridges`: no allowed space for {n} bridges on a cut line"));
                }
                return Ok((vec![(0.0, len)], Vec::new()));
            }
            let count_centers = |m: u32| -> Result<Vec<f64>, String> {
                let mut centers = Vec::with_capacity(m as usize);
                for k in 0..m {
                    let target = (k as f64 + 0.5) / m as f64 * total;
                    let mut acc = 0.0;
                    let mut center = None;
                    for &(a, b) in &allowed {
                        let seg_len = b - a;
                        if target <= acc + seg_len {
                            center = Some(a + (target - acc));
                            break;
                        }
                        acc += seg_len;
                    }
                    match center {
                        Some(c) => centers.push(c),
                        None => match allowed.last() {
                            Some(&(_, b)) => centers.push(b),
                            None => return Err("`bridges`: no allowed space for bridges on a cut line".into()),
                        },
                    }
                }
                Ok(centers)
            };
            if strict_count {
                let centers = count_centers(n)?;
                validate_centers(&centers)?
            } else {
                let max_fit = (total / opts.width).floor();
                let mut m = if max_fit.is_finite() && max_fit >= 0.0 { (max_fit as u32).min(n) } else { 0 };
                let mut placed = Vec::new();
                while m > 0 {
                    if let Ok(centers) = count_centers(m)
                        && let Ok(ivs) = validate_centers(&centers)
                    {
                        placed = ivs;
                        break;
                    }
                    m -= 1;
                }
                placed
            }
        }
        None => {
            let mut centers = Vec::new();
            for &(a, b) in &allowed {
                let len = b - a;
                if len <= 0.0 {
                    continue;
                }
                let m = libm::ceil(len / opts.spacing);
                if !m.is_finite() || m < 1.0 {
                    return Err("`bridges`: invalid `bridges.spacing` for the cut line".into());
                }
                let m = m as usize;
                for k in 0..m {
                    centers.push(a + len * (k as f64 + 0.5) / m as f64);
                }
            }
            validate_centers(&centers)?
        }
    };

    let cuts = cut_segment_by_intervals(len, scale, &intervals);
    Ok((cuts, intervals))
}

fn break_line(line: &LineParams, bend_sets: &[&[BendGuide]], bridges: &BridgesProfile) -> Result<ParamSpans, String> {
    let half = 0.5 * bridges.width;
    let mut intersections = Vec::new();
    for set in bend_sets {
        for guide in *set {
            intersections.extend(bend_intervals(line, &guide.curve)?);
        }
    }
    let forbidden: Vec<(f64, f64)> =
        intersections.into_iter().map(|(a, b)| (a - bridges.bend_clearance - half, b + bridges.bend_clearance + half)).collect();
    let opts = BridgeBreak::from_profile(bridges);
    let (_cuts, gaps) = bridge_spans(line.len, line.scale, &opts, bridges.corner_clearance, bridges.corner_clearance, &forbidden, false)?;
    Ok(gaps)
}

/// Merges `intervals` clamped to `[0, len]` and returns the remaining cut spans in `[0, len]`.
pub(crate) fn cut_segment_by_intervals(len: f64, scale: f64, intervals: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut clamped: Vec<(f64, f64)> = intervals
        .iter()
        .filter_map(|&(lo, hi)| {
            let (lo, hi) = (lo.max(0.0), hi.min(len));
            (hi > lo).then_some((lo, hi))
        })
        .collect();
    clamped.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    let mut merged: Vec<(f64, f64)> = Vec::with_capacity(clamped.len());
    for (lo, hi) in clamped {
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
    let mut cuts = Vec::new();
    let mut cursor = 0.0;
    for (lo, hi) in merged {
        if lo > cursor && !within_rounding(lo - cursor, scale) {
            cuts.push((cursor, lo));
        }
        if hi > cursor {
            cursor = hi;
        }
    }
    if len > cursor && !within_rounding(len - cursor, scale) {
        cuts.push((cursor, len));
    }
    cuts
}

pub(crate) fn sorted_parts(parts: &[usize]) -> Vec<usize> {
    let mut v = parts.to_vec();
    v.sort_unstable();
    v
}

pub(crate) fn bridge_midpoint(bridge: &Bridge) -> Vec2 {
    Vec2::new(0.5 * (bridge.from.x + bridge.to.x), 0.5 * (bridge.from.y + bridge.to.y))
}

pub(crate) fn bridge_matches(a: &Bridge, b: &Bridge, tol: f64) -> bool {
    if sorted_parts(&a.parts) != sorted_parts(&b.parts) {
        return false;
    }
    let ma = bridge_midpoint(a);
    let mb = bridge_midpoint(b);
    libm::hypot(ma.x - mb.x, ma.y - mb.y) <= tol
}

fn is_suppressed(candidate: &Bridge, suppressed: &[Bridge]) -> bool {
    if suppressed.is_empty() {
        return false;
    }
    let len = libm::hypot(candidate.to.x - candidate.from.x, candidate.to.y - candidate.from.y);
    let tol = 0.5 * len.max(1.0);
    suppressed.iter().any(|s| bridge_matches(candidate, s, tol))
}

pub(crate) fn bridge_interval_on_line(line: &LineParams, bridge: &Bridge) -> Option<(f64, f64)> {
    if !within_rounding(line.perp_distance(bridge.from), line.scale) || !within_rounding(line.perp_distance(bridge.to), line.scale) {
        return None;
    }
    let t0 = line.projection(bridge.from);
    let t1 = line.projection(bridge.to);
    let (lo, hi) = if t0 <= t1 { (t0, t1) } else { (t1, t0) };
    let (lo, hi) = (lo.max(0.0), hi.min(line.len));
    (hi > lo && !within_rounding(hi - lo, line.scale)).then_some((lo, hi))
}

fn interval_overlaps_any(iv: (f64, f64), others: &[(f64, f64)], scale: f64) -> bool {
    others.iter().any(|&(lo, hi)| iv.0 < hi && lo < iv.1 && !within_rounding(hi - iv.0, scale) && !within_rounding(iv.1 - lo, scale))
}

/// Breaks straight cut lines of `layout` by bridges from `bridges`, honoring explicit manual
/// bridges (cut out without duplicating auto bridges on the same span) and suppressed auto
/// bridges (skipped completely). Returns only newly generated surviving auto bridges in
/// `CutLayout::bridges`.
pub(crate) fn apply_bridges_with_overrides(
    layout: &CutLayout,
    placed: &[PlacedBlank],
    bridges: &BridgesProfile,
    explicit: &[Bridge],
    suppressed: &[Bridge],
) -> Result<CutLayout, String> {
    bridges.validate()?;
    if bridges.width == 0.0 && explicit.is_empty() {
        return Ok(layout.clone());
    }
    if layout.parts.len() != placed.len() {
        return Err("`placed` does not match the parts of the cut layout".into());
    }
    for cut in &layout.shared {
        if cut.parts[0] >= placed.len() || cut.parts[1] >= placed.len() {
            return Err("a shared cut refers to a part outside `placed`".into());
        }
    }
    let bends: Vec<Vec<BendGuide>> = placed.iter().map(|p| p.bends()).collect();
    let explicit_sorted: Vec<(Vec<usize>, &Bridge)> = explicit.iter().map(|b| (sorted_parts(&b.parts), b)).collect();
    let mut out = CutLayout { shared: Vec::new(), parts: layout.parts.clone(), bridges: Vec::new() };

    for cut in &layout.shared {
        let Some(line) = LineParams::new(cut.from, cut.to) else {
            out.shared.push(cut.clone());
            continue;
        };
        let key = vec![cut.parts[0].min(cut.parts[1]), cut.parts[0].max(cut.parts[1])];
        let explicit_ivs: Vec<(f64, f64)> =
            explicit_sorted.iter().filter(|(k, _)| *k == key).filter_map(|(_, b)| bridge_interval_on_line(&line, b)).collect();
        let mut cut_ivs = explicit_ivs.clone();
        if bridges.width > 0.0 {
            let sets: [&[BendGuide]; 2] = [&bends[cut.parts[0]], &bends[cut.parts[1]]];
            for (t0, t1) in break_line(&line, &sets, bridges)? {
                if interval_overlaps_any((t0, t1), &explicit_ivs, line.scale) {
                    continue;
                }
                let cand = Bridge { from: line.point(t0), to: line.point(t1), parts: cut.parts.to_vec() };
                if is_suppressed(&cand, suppressed) {
                    continue;
                }
                cut_ivs.push((t0, t1));
                out.bridges.push(cand);
            }
        }
        for (t0, t1) in cut_segment_by_intervals(line.len, line.scale, &cut_ivs) {
            if t1 > t0 {
                out.shared.push(SharedCut { from: line.point(t0), to: line.point(t1), parts: cut.parts });
            }
        }
    }

    for (p, part) in layout.parts.iter().enumerate() {
        let key = vec![p];
        let has_explicit = explicit_sorted.iter().any(|(k, _)| *k == key);
        let allow_auto = bridges.width > 0.0
            && bridges.outer_contour
            && match bridges.max_outer_part_size {
                Some(limit) => {
                    let [lo, hi] = placed[p].bounds()?;
                    let max_side = (hi.x - lo.x).max(hi.y - lo.y);
                    let scale = 1.0f64.max(max_side).max(limit);
                    max_side <= limit || within_rounding(max_side - limit, scale)
                }
                None => true,
            };
        if !allow_auto && !has_explicit {
            continue;
        }
        let mut outer = Vec::with_capacity(part.outer.len());
        for piece in &part.outer {
            match piece {
                FlatPiece::Line(a, b) => {
                    if let Some(line) = LineParams::new(*a, *b) {
                        let explicit_ivs: Vec<(f64, f64)> =
                            explicit_sorted.iter().filter(|(k, _)| *k == key).filter_map(|(_, br)| bridge_interval_on_line(&line, br)).collect();
                        let mut cut_ivs = explicit_ivs.clone();
                        if allow_auto {
                            let sets: [&[BendGuide]; 1] = [&bends[p]];
                            for (t0, t1) in break_line(&line, &sets, bridges)? {
                                if interval_overlaps_any((t0, t1), &explicit_ivs, line.scale) {
                                    continue;
                                }
                                let cand = Bridge { from: line.point(t0), to: line.point(t1), parts: vec![p] };
                                if is_suppressed(&cand, suppressed) {
                                    continue;
                                }
                                cut_ivs.push((t0, t1));
                                out.bridges.push(cand);
                            }
                        }
                        if cut_ivs.is_empty() {
                            outer.push(piece.clone());
                        } else {
                            for (t0, t1) in cut_segment_by_intervals(line.len, line.scale, &cut_ivs) {
                                if t1 > t0 {
                                    outer.push(FlatPiece::Line(line.point(t0), line.point(t1)));
                                }
                            }
                        }
                    } else {
                        outer.push(piece.clone());
                    }
                }
                _ => outer.push(piece.clone()),
            }
        }
        out.parts[p].outer = outer;
    }
    Ok(out)
}

/// Breaks straight cut lines of `layout` by bridges from `bridges`: shared cuts and, when
/// `bridges.outer_contour` is set, straight individual pieces of `outer`. Arcs, circles and
/// `inner` curves are left untouched.
pub fn apply_bridges(layout: &CutLayout, placed: &[PlacedBlank], bridges: &BridgesProfile) -> Result<CutLayout, String> {
    bridges.validate()?;
    if bridges.width == 0.0 {
        return Ok(layout.clone());
    }
    apply_bridges_with_overrides(layout, placed, bridges, &[], &[])
}
