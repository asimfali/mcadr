//! Safe rapid traverse planning and tip-up crossing detection (`Direct` vs `FrogLeap`).

use mcadr_math::{Sign, Vec2, orient2d};

use crate::ir::{BBox2, CutGeometry, CutOp, CutSegment, PartBlock, RapidKind, RapidMove};
use crate::plan::include_op_bbox;

const TOUCH_TOL_SQ: f64 = 1e-6;

/// Computes deterministic rapid traverse moves between all operations on a sheet and flags any
/// rapid that crosses an already-cut contour as `RapidKind::FrogLeap` (high head lift).
pub(crate) fn plan_sheet_rapids(blocks: &[PartBlock]) -> Vec<RapidMove> {
    let mut rapids = Vec::new();
    let mut cursor = Vec2::new(0.0, 0.0);
    // Already-cut contours accumulated in exact execution order: (bbox, segments).
    let mut cut_history: Vec<(BBox2, Vec<(Vec2, Vec2)>)> = Vec::new();

    for block in blocks {
        for op in &block.ops {
            let (entry, exit) = op_entry_exit(op);
            if dist_sq(cursor, entry) > TOUCH_TOL_SQ {
                let crosses = rapid_crosses_history(cursor, entry, &cut_history);
                rapids.push(RapidMove {
                    from: cursor,
                    to: entry,
                    kind: if crosses { RapidKind::FrogLeap } else { RapidKind::Direct },
                    waypoints: Vec::new(),
                    crosses_cut_contour: crosses,
                    to_seq_no: block.seq_no,
                });
            }
            cursor = exit;
            cut_history.push(op_cut_footprint(op));
        }
    }

    rapids
}

fn op_entry_exit(op: &CutOp) -> (Vec2, Vec2) {
    match &op.geometry {
        CutGeometry::Circle { center, .. } => {
            let entry = op.lead_in.as_ref().map_or(*center, |l| l.point);
            (entry, *center)
        }
        CutGeometry::Path { segments, .. } => {
            let start = segments.first().map_or(Vec2::new(0.0, 0.0), CutSegment::from);
            let end = segments.last().map_or(start, CutSegment::to);
            let entry = op.lead_in.as_ref().map_or(start, |l| l.point);
            let exit = op.lead_out.as_ref().map_or(end, |l| l.point);
            (entry, exit)
        }
    }
}

fn op_cut_footprint(op: &CutOp) -> (BBox2, Vec<(Vec2, Vec2)>) {
    let mut bbox = BBox2::empty();
    include_op_bbox(&mut bbox, op);
    let mut lines = Vec::new();
    match &op.geometry {
        CutGeometry::Circle { center, radius, .. } => {
            // Approximate circle boundary by inscribed octagon for fast, deterministic crossing check.
            let n = 8usize;
            for i in 0..n {
                let a0 = (i as f64) * std::f64::consts::TAU / (n as f64);
                let a1 = ((i + 1) as f64) * std::f64::consts::TAU / (n as f64);
                let (s0, c0) = libm::sincos(a0);
                let (s1, c1) = libm::sincos(a1);
                lines.push((Vec2::new(center.x + radius * c0, center.y + radius * s0), Vec2::new(center.x + radius * c1, center.y + radius * s1)));
            }
        }
        CutGeometry::Path { segments, .. } => {
            for seg in segments {
                match *seg {
                    CutSegment::Line { from, to } => lines.push((from, to)),
                    CutSegment::Arc { from, to, .. } => lines.push((from, to)),
                }
            }
        }
    }
    (bbox, lines)
}

fn rapid_crosses_history(a: Vec2, b: Vec2, history: &[(BBox2, Vec<(Vec2, Vec2)>)]) -> bool {
    let min_x = a.x.min(b.x);
    let max_x = a.x.max(b.x);
    let min_y = a.y.min(b.y);
    let max_y = a.y.max(b.y);

    for (bbox, lines) in history {
        if !bbox.is_valid() || max_x < bbox.min.x || min_x > bbox.max.x || max_y < bbox.min.y || min_y > bbox.max.y {
            continue;
        }
        for &(c, d) in lines {
            if segments_strictly_cross(a, b, c, d) {
                return true;
            }
        }
    }
    false
}

fn segments_strictly_cross(a: Vec2, b: Vec2, c: Vec2, d: Vec2) -> bool {
    if dist_sq(a, c) <= TOUCH_TOL_SQ || dist_sq(a, d) <= TOUCH_TOL_SQ || dist_sq(b, c) <= TOUCH_TOL_SQ || dist_sq(b, d) <= TOUCH_TOL_SQ {
        return false;
    }
    let o1 = orient2d(a, b, c);
    let o2 = orient2d(a, b, d);
    let o3 = orient2d(c, d, a);
    let o4 = orient2d(c, d, b);
    (o1 != Sign::Zero && o2 != Sign::Zero && o1 != o2) && (o3 != Sign::Zero && o4 != Sign::Zero && o3 != o4)
}

fn dist_sq(a: Vec2, b: Vec2) -> f64 {
    let dx = a.x - b.x;
    let dy = a.y - b.y;
    dx * dx + dy * dy
}
