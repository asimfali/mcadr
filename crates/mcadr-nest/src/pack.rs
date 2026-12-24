//! Nesting of blocks on sheets: zero-allocation bottom-left placement with polygon collision
//! detection, edge-to-edge shared-cut snapping (including oblique edges and 0°/180° interlocking),
//! universal inner windows, and deterministic parallel evaluation.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::{PI, TAU};

use mcadr_math::{Sign, Vec2, orient2d, within_rounding};
use mcadr_ops::FlatPiece;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::cassette::max_cassette;
use crate::geom::{PlacedBlank, blank_net_area, loop_extent, outline_loop};
use crate::report::layout_insertions;
use crate::{Bridge, FillMode, NestProfile, PartBlank, Pose, common_cuts};
use crate::{RotationMode, RotationProfile, build_cassettes};

/// Number of segments for conservative full-circle polygon approximation.
const CIRCLE_SEGMENTS: usize = 24;
/// Maximum number of longest straight edges per block considered for edge-to-edge snapping.
const MAX_SNAP_EDGES: usize = 8;
/// Cosine threshold for antiparallel unit normals (`dot <= -1 + 1e-6`).
const ANTIPARALLEL_COS: f64 = -1.0 + 1e-6;
/// Maximum binary-search iterations for polygon compaction sliding.
const SLIDE_ITERS: usize = 14;
/// Stop binary-search sliding once the bracket is within this tolerance (mm).
const SLIDE_STOP_MM: f64 = 0.1;
/// Number of top valid candidates per orientation refined via polygon compaction.
const COMPACT_TOP_K: usize = 6;

/// A copy of a part placed on a sheet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlacedPart {
    /// The index of the part in the input `parts`.
    pub part: usize,
    /// The pose of the blank on the sheet (sheet-local coordinates, millimetres).
    pub pose: Pose,
}

/// The parts and bridges placed on one sheet.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct SheetNest {
    /// The placed copies of the sheet (for a cassette, all of its copies in a row).
    pub parts: Vec<PlacedPart>,
    /// Cassette and manual bridges in sheet coordinates; `parts` are indices into `self.parts` of
    /// this sheet.
    #[serde(default)]
    pub bridges: Vec<Bridge>,
    /// Auto-generated bridges suppressed by the user (matched by sorted `parts` and midpoint).
    #[serde(default)]
    pub suppressed_bridges: Vec<Bridge>,
}

/// The result of nesting one pair (material, thickness).
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct NestResult {
    pub sheets: Vec<SheetNest>,
}

/// Nests the parts of one pair (material, thickness) onto sheets.
///
/// `counts.len() == parts.len()`.
/// - `Exact`: `counts[i]` copies of part `i`.
/// - `Kits { count }`: `counts[i]` copies per kit, `count * counts[i]` in total.
/// - `Fill`: fills one sheet optimally with copies of one part or a greedy combination; `counts`
///   is ignored.
pub fn nest(parts: &[PartBlank], counts: &[u32], profile: &NestProfile) -> Result<NestResult, String> {
    if parts.is_empty() {
        return Err("`parts` must not be empty".into());
    }
    if counts.len() != parts.len() {
        return Err(format!("`counts` length ({}) must match `parts` length ({})", counts.len(), parts.len()));
    }
    profile.validate()?;
    let multiplier = match profile.fill {
        FillMode::Exact => 1,
        FillMode::Kits { count } => count,
        FillMode::Fill => return nest_fill(parts, profile),
    };
    let mut copies = Vec::with_capacity(parts.len());
    let mut net_areas = Vec::with_capacity(parts.len());
    let mut total_copies = 0u64;
    for (index, part) in parts.iter().enumerate() {
        part.validate()?;
        net_areas.push(blank_net_area(part)?);
        let n = counts[index].checked_mul(multiplier).ok_or_else(|| format!("part `{}`: the copy count overflows", part.id))?;
        copies.push(n);
        total_copies += u64::from(n);
    }
    if total_copies == 0 {
        return Err("the total copy count must be greater than 0".into());
    }

    let blocks = build_blocks(parts, &copies, profile)?;
    let rotations = orientation_poses(&profile.rotation);
    let scale = sheet_scale(profile);
    let inner = InnerSheet::of(profile);

    let mut type_keys = BTreeSet::new();
    for block in &blocks {
        type_keys.insert(block.key);
    }
    let type_keys: Vec<(usize, usize)> = type_keys.into_iter().collect();
    let mut type_index = BTreeMap::new();
    for (index, key) in type_keys.iter().enumerate() {
        type_index.insert(*key, index);
    }
    let mut types = Vec::with_capacity(type_keys.len());
    for &key in &type_keys {
        let Some(repr) = blocks.iter().find(|block| block.key == key) else {
            return Err("internal error: block type has no representative".into());
        };
        let (orientations, geometries) = fitting_orientations(&parts[repr.part], &repr.local_poses, &rotations, profile.gap, inner, scale, false)?;
        if orientations.is_empty() {
            return Err(format!("part `{}`: block does not fit on the sheet in any orientation", parts[repr.part].id));
        }
        let min_height = min_orientation(&geometries, true);
        let min_width = min_orientation(&geometries, false);
        let net_area = net_areas[repr.part] * repr.local_poses.len() as f64;
        types.push(BlockType { orientations, geometries, min_height, min_width, net_area });
    }
    prune_useless_windows(&mut types, profile.gap);
    let type_index_of = type_index;
    let block_types: Vec<usize> = blocks
        .iter()
        .map(|block| type_index_of.get(&block.key).copied().ok_or_else(|| "internal error: unknown block type".to_string()))
        .collect::<Result<_, _>>()?;

    let min_heights: Vec<usize> = types.iter().map(|t| t.min_height).collect();
    let min_widths: Vec<usize> = types.iter().map(|t| t.min_width).collect();
    let mut specs = vec![
        Spec { strategy: 0, mode: PlacementMode::Compact, fixed_orientations: None },
        Spec { strategy: 1, mode: PlacementMode::Compact, fixed_orientations: None },
        Spec { strategy: 2, mode: PlacementMode::Compact, fixed_orientations: None },
        Spec { strategy: 3, mode: PlacementMode::Compact, fixed_orientations: None },
        Spec { strategy: 0, mode: PlacementMode::Balanced, fixed_orientations: None },
        Spec { strategy: 1, mode: PlacementMode::Balanced, fixed_orientations: None },
        Spec { strategy: 2, mode: PlacementMode::Balanced, fixed_orientations: None },
        Spec { strategy: 0, mode: PlacementMode::CommonCut, fixed_orientations: None },
        Spec { strategy: 1, mode: PlacementMode::CommonCut, fixed_orientations: None },
    ];
    let mut fixed_unique = BTreeSet::new();
    fixed_unique.insert(min_heights);
    fixed_unique.insert(min_widths);
    // Include single-type orientation flips (capped for weak hardware) so mirrored/rotated
    // pairs can expose their longest edge to the next part instead of locking the first part to 0°.
    let natural = vec![0usize; types.len()];
    for (type_idx, block_type) in types.iter().enumerate().take(4) {
        for ori in 1..block_type.orientations.len().min(4) {
            let mut spec = natural.clone();
            spec[type_idx] = ori;
            fixed_unique.insert(spec);
        }
    }
    for fixed in fixed_unique {
        specs.push(Spec { strategy: 0, mode: PlacementMode::Compact, fixed_orientations: Some(fixed.clone()) });
        specs.push(Spec { strategy: 0, mode: PlacementMode::CommonCut, fixed_orientations: Some(fixed) });
    }

    let evaluated: Vec<Result<Variant, String>> =
        specs.par_iter().enumerate().map(|(_, spec)| evaluate(spec, &blocks, &block_types, &types, parts, profile, inner, scale)).collect();

    pick_best_variant(evaluated, "no nesting variant was evaluated")
}

struct Block {
    part: usize,
    key: (usize, usize),
    local_poses: Vec<Pose>,
    local_bridges: Vec<Bridge>,
    seq: usize,
}

fn build_blocks(parts: &[PartBlank], copies: &[u32], profile: &NestProfile) -> Result<Vec<Block>, String> {
    let mut blocks = Vec::new();
    let mut seq = 0usize;
    for (part_index, part) in parts.iter().enumerate() {
        let count = copies[part_index];
        if count == 0 {
            continue;
        }
        if profile.cassette.enabled
            && !part.bends.is_empty()
            && count > 1
            && let Ok(cassettes) = build_cassettes(part, count, profile)
        {
            for cassette in cassettes {
                let key = (part_index, cassette.poses.len());
                blocks.push(Block { part: part_index, key, local_poses: cassette.poses, local_bridges: cassette.bridges, seq });
                seq += 1;
            }
            continue;
        }
        for _ in 0..count {
            let key = (part_index, 1);
            blocks.push(Block { part: part_index, key, local_poses: vec![Pose::identity()], local_bridges: Vec::new(), seq });
            seq += 1;
        }
    }
    Ok(blocks)
}

fn orientation_poses(rotation: &RotationProfile) -> Vec<Pose> {
    let angles: Vec<f64> = match rotation.mode {
        RotationMode::Fixed => vec![0.0],
        RotationMode::HalfTurn => vec![0.0, 180.0],
        RotationMode::QuarterTurn => vec![0.0, 90.0, 180.0, 270.0],
        RotationMode::Step => {
            let mut angles = Vec::new();
            let mut k = 0u32;
            loop {
                let angle = f64::from(k) * rotation.step_deg;
                if !angle.is_finite() || angle >= 360.0 {
                    break;
                }
                angles.push(angle);
                if k == u32::MAX {
                    break;
                }
                k += 1;
            }
            angles
        }
    };
    let mut poses = Vec::with_capacity(angles.len() * 2);
    for angle_deg in angles {
        poses.push(Pose { offset: Vec2::new(0.0, 0.0), angle_deg, mirror: false });
        if rotation.mirror {
            poses.push(Pose { offset: Vec2::new(0.0, 0.0), angle_deg, mirror: true });
        }
    }
    poses
}

#[derive(Clone, Copy, Debug)]
struct Bounds {
    min_x: f64,
    max_x: f64,
    min_y: f64,
    max_y: f64,
}

impl Bounds {
    #[inline]
    fn width(&self) -> f64 {
        self.max_x - self.min_x
    }

    #[inline]
    fn height(&self) -> f64 {
        self.max_y - self.min_y
    }

    #[inline]
    fn area(&self) -> f64 {
        self.width() * self.height()
    }

    #[inline]
    fn max_side(&self) -> f64 {
        self.width().max(self.height())
    }
}

#[derive(Clone, Debug, Default)]
struct Sides {
    left: Vec<(f64, f64)>,
    right: Vec<(f64, f64)>,
    bottom: Vec<(f64, f64)>,
    top: Vec<(f64, f64)>,
}

#[derive(Clone, Copy, Debug)]
struct LocalEdge {
    a: Vec2,
    b: Vec2,
    /// Unit outward normal pointing away from material.
    normal: Vec2,
    len: f64,
}

#[derive(Clone, Debug)]
pub(crate) struct LocalWindow {
    /// Exact axis-aligned bounding box of the window.
    bounds: Bounds,
    /// Inner anchor box inset by `gap` for quick candidate generation.
    inset_bounds: Option<Bounds>,
    /// Exact circle definition for circular windows (avoids polygon apothem shrinkage).
    circle: Option<(Vec2, f64)>,
    /// Closed polygon of the window boundary, with arcs sampled conservatively inward.
    poly: Vec<Vec2>,
}

#[derive(Clone, Debug)]
struct BlockGeometry {
    bounds: Bounds,
    sides: Sides,
    /// True when the block has 1 copy and its outer contour is a single axis-aligned rectangle with no arcs.
    is_rect: bool,
    /// True if any straight outer edge is oblique (neither horizontal nor vertical).
    has_oblique: bool,
    /// Total perimeter length of the outer polygons (for sorting).
    perimeter: f64,
    /// One closed polygon per copy in the block (arcs/circles sampled conservatively outward).
    outer_polys: Vec<Vec<Vec2>>,
    /// All straight outer edges of the block (including slanted edges and inner notches).
    straight_edges: Vec<LocalEdge>,
    /// Indices into `straight_edges` of the longest edges (up to `MAX_SNAP_EDGES`) for snapping.
    snap_edge_indices: Vec<usize>,
    /// All closed inner contours in `part.inner`.
    windows: Vec<LocalWindow>,
}

struct BlockType {
    orientations: Vec<Pose>,
    geometries: Vec<BlockGeometry>,
    min_height: usize,
    min_width: usize,
    net_area: f64,
}

/// Samples an arc from angle `start_angle` sweeping by `sweep` radians in direction `ccw`.
/// When `outward` is true, intermediate tangent vertices are placed at `radius / cos(step / 2)`
/// so the polyline lies strictly outside the true circular arc while keeping endpoints exact.
/// When `outward` is false, vertices lie on the circle so chords stay strictly inside the arc.
fn sample_arc_points(center: Vec2, radius: f64, start_angle: f64, sweep: f64, ccw: bool, outward: bool, out: &mut Vec<Vec2>) {
    let dir = if ccw { 1.0 } else { -1.0 };
    let segs = if outward && radius > 0.0 {
        // Circumscribed sampling: small fillets (e.g. R2 90° corners) need only 1-2 tangent
        // vertices to stay strictly outside the arc, drastically reducing polygon vertex count.
        let max_sagitta = (radius * 0.025).clamp(0.2, 1.0);
        if radius <= max_sagitta {
            if sweep <= PI * 0.55 { 1 } else { 2 }
        } else {
            let half_angle = libm::acos((1.0 - max_sagitta / radius).clamp(-1.0, 1.0));
            let s = if half_angle > 0.0 { (sweep / (2.0 * half_angle)).ceil() as usize } else { CIRCLE_SEGMENTS };
            let min_segs = if sweep <= PI * 0.55 { 1 } else { 2 };
            s.clamp(min_segs, CIRCLE_SEGMENTS)
        }
    } else {
        (((sweep / TAU) * CIRCLE_SEGMENTS as f64).ceil() as usize).clamp(2, CIRCLE_SEGMENTS)
    };
    let step = sweep / segs as f64;
    if outward {
        let half_cos = libm::cos(step * 0.5);
        let r_out = if half_cos > 0.0 { radius / half_cos } else { radius };
        for i in 0..segs {
            let angle = start_angle + dir * ((i as f64 + 0.5) * step);
            out.push(arc_point(center, r_out, angle));
        }
    } else {
        for i in 1..segs {
            let angle = start_angle + dir * (i as f64 * step);
            out.push(arc_point(center, radius, angle));
        }
    }
}

/// Builds a closed polygon from a `ProfileLoop`.
/// When `enclose_outer` is true, convex arcs are circumscribed outward so the real curve is
/// strictly inside the polygon. When false (for inner windows), convex arcs are inscribed so
/// the polygon stays strictly inside the real window.
pub(crate) fn loop_to_polygon(loop_: &mcadr_brep::ProfileLoop, enclose_outer: bool) -> Vec<Vec2> {
    let n = loop_.points.len();
    if n == 0 {
        return Vec::new();
    }
    let loop_ccw = loop_.counterclockwise();
    let mut poly = Vec::with_capacity(n * 2);
    for k in 0..n {
        let p = loop_.points[k];
        poly.push(p);
        if let Some(arc) = loop_.arc(k) {
            let q = loop_.points[(k + 1) % n];
            let r = libm::hypot(p.x - arc.center.x, p.y - arc.center.y);
            if r <= 0.0 {
                continue;
            }
            let from = libm::atan2(p.y - arc.center.y, p.x - arc.center.x);
            let to = libm::atan2(q.y - arc.center.y, q.x - arc.center.x);
            let mut sweep = if arc.ccw { (to - from).rem_euclid(TAU) } else { (from - to).rem_euclid(TAU) };
            if sweep == 0.0 {
                sweep = PI;
            }
            let same_winding = arc.ccw == loop_ccw;
            let outward = if enclose_outer { same_winding } else { !same_winding };
            sample_arc_points(arc.center, r, from, sweep, arc.ccw, outward, &mut poly);
        }
    }
    poly
}

fn poly_perimeter(poly: &[Vec2]) -> f64 {
    let n = poly.len();
    if n < 2 {
        return 0.0;
    }
    let mut total = 0.0;
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        total += libm::hypot(b.x - a.x, b.y - a.y);
    }
    total
}

fn poly_bounds(poly: &[Vec2]) -> Option<Bounds> {
    let first = *poly.first()?;
    let (mut min_x, mut max_x, mut min_y, mut max_y) = (first.x, first.x, first.y, first.y);
    for &p in &poly[1..] {
        min_x = min_x.min(p.x);
        max_x = max_x.max(p.x);
        min_y = min_y.min(p.y);
        max_y = max_y.max(p.y);
    }
    Some(Bounds { min_x, max_x, min_y, max_y })
}

fn poly_area_abs(poly: &[Vec2]) -> f64 {
    let n = poly.len();
    if n < 3 {
        return 0.0;
    }
    let mut twice = 0.0;
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        twice += a.x * b.y - b.x * a.y;
    }
    0.5 * twice.abs()
}

fn block_geometry(part: &PartBlank, local_poses: &[Pose], orientation: &Pose, gap: f64) -> Result<BlockGeometry, String> {
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut outer_polys = Vec::with_capacity(local_poses.len());
    let mut straight_edges = Vec::new();
    let mut windows = Vec::new();
    let mut perimeter = 0.0;
    let mut has_arcs = false;
    let mut has_oblique = false;
    let mut axis_aligned_lines = Vec::new();

    for local_pose in local_poses {
        let pose = Pose::compose(orientation, local_pose);
        let loop_ = outline_loop(part, &pose)?;
        let [lx0, lx1] = loop_extent(&loop_, Vec2::new(1.0, 0.0));
        let [ly0, ly1] = loop_extent(&loop_, Vec2::new(0.0, 1.0));
        min_x = min_x.min(lx0);
        max_x = max_x.max(lx1);
        min_y = min_y.min(ly0);
        max_y = max_y.max(ly1);

        let poly = loop_to_polygon(&loop_, true);
        perimeter += poly_perimeter(&poly);
        outer_polys.push(poly);

        let ccw = loop_.counterclockwise();
        let n = loop_.points.len();
        let loop_scale = 1.0f64.max(lx0.abs()).max(lx1.abs()).max(ly0.abs()).max(ly1.abs());
        for k in 0..n {
            if loop_.arc(k).is_some() {
                has_arcs = true;
                continue;
            }
            let p = loop_.points[k];
            let q = loop_.points[(k + 1) % n];
            let (a, b) = if ccw { (p, q) } else { (q, p) };
            let dx = b.x - a.x;
            let dy = b.y - a.y;
            let len = libm::hypot(dx, dy);
            if len <= 0.0 || within_rounding(len, loop_scale) {
                continue;
            }
            // Material is on the left of `a -> b`, so outward normal points to the right.
            let normal = Vec2::new(dy / len, -dx / len);
            let axis_aligned = within_rounding(dx, loop_scale) || within_rounding(dy, loop_scale);
            if !axis_aligned {
                has_oblique = true;
            }
            axis_aligned_lines.push((a, b));
            straight_edges.push(LocalEdge { a, b, normal, len });
        }

        windows.extend(inner_windows(&part.inner, &pose, gap));
    }

    if ![min_x, max_x, min_y, max_y].iter().all(|value| value.is_finite()) {
        return Err(format!("part `{}`: cannot compute the block bounding box", part.id));
    }
    let bounds = Bounds { min_x, max_x, min_y, max_y };
    let scale = 1.0f64.max(min_x.abs()).max(max_x.abs()).max(min_y.abs()).max(max_y.abs());
    let near = |value: f64, target: f64| within_rounding(value - target, scale);

    let mut sides = Sides::default();
    for (a, b) in axis_aligned_lines {
        let y_lo = a.y.min(b.y);
        let y_hi = a.y.max(b.y);
        let x_lo = a.x.min(b.x);
        let x_hi = a.x.max(b.x);
        if near(a.x, min_x) && near(b.x, min_x) && y_hi > y_lo {
            sides.left.push((y_lo, y_hi));
        }
        if near(a.x, max_x) && near(b.x, max_x) && y_hi > y_lo {
            sides.right.push((y_lo, y_hi));
        }
        if near(a.y, min_y) && near(b.y, min_y) && x_hi > x_lo {
            sides.bottom.push((x_lo, x_hi));
        }
        if near(a.y, max_y) && near(b.y, max_y) && x_hi > x_lo {
            sides.top.push((x_lo, x_hi));
        }
    }
    for intervals in [&mut sides.left, &mut sides.right, &mut sides.bottom, &mut sides.top] {
        merge_intervals(intervals, scale);
    }

    let is_rect = if local_poses.len() == 1 && !has_arcs && !has_oblique {
        let bbox_area = bounds.area();
        let area_scale = 1.0f64.max(bbox_area);
        let poly_area = poly_area_abs(&outer_polys[0]);
        within_rounding(poly_area - bbox_area, area_scale)
    } else {
        false
    };

    let mut snap_edge_indices: Vec<usize> = (0..straight_edges.len()).collect();
    snap_edge_indices.sort_by(|&a, &b| straight_edges[b].len.total_cmp(&straight_edges[a].len).then_with(|| a.cmp(&b)));
    snap_edge_indices.truncate(MAX_SNAP_EDGES);

    Ok(BlockGeometry { bounds, sides, is_rect, has_oblique, perimeter, outer_polys, straight_edges, snap_edge_indices, windows })
}

#[derive(Clone)]
struct WindowPiece {
    start: Vec2,
    end: Vec2,
    arc: Option<(Vec2, f64)>,
}

fn arc_point(center: Vec2, radius: f64, angle: f64) -> Vec2 {
    let (sin, cos) = libm::sincos(angle);
    Vec2::new(center.x + radius * cos, center.y + radius * sin)
}

fn point_near(a: Vec2, b: Vec2) -> bool {
    let scale = 1.0f64.max(a.x.abs()).max(a.y.abs()).max(b.x.abs()).max(b.y.abs());
    within_rounding(a.x - b.x, scale) && within_rounding(a.y - b.y, scale)
}

fn circle_inset_bounds(center: Vec2, radius: f64, gap: f64) -> Option<Bounds> {
    let available = radius - gap;
    let scale = 1.0f64.max(center.x.abs()).max(center.y.abs()).max(radius.abs());
    if available <= 0.0 || within_rounding(available, scale) {
        return None;
    }
    let half = available / libm::sqrt(2.0);
    Some(Bounds { min_x: center.x - half, max_x: center.x + half, min_y: center.y - half, max_y: center.y + half })
}

fn rect_inset_bounds(bounds: Bounds, gap: f64) -> Option<Bounds> {
    let x0 = bounds.min_x + gap;
    let x1 = bounds.max_x - gap;
    let y0 = bounds.min_y + gap;
    let y1 = bounds.max_y - gap;
    let scale = 1.0f64.max(bounds.min_x.abs()).max(bounds.max_x.abs()).max(bounds.min_y.abs()).max(bounds.max_y.abs());
    let inset_w = x1 - x0;
    let inset_h = y1 - y0;
    if !inset_w.is_finite()
        || !inset_h.is_finite()
        || inset_w <= 0.0
        || inset_h <= 0.0
        || within_rounding(inset_w, scale)
        || within_rounding(inset_h, scale)
    {
        return None;
    }
    Some(Bounds { min_x: x0, max_x: x1, min_y: y0, max_y: y1 })
}

fn circle_local_window(center: Vec2, radius: f64, gap: f64) -> Option<LocalWindow> {
    let scale = 1.0f64.max(center.x.abs()).max(center.y.abs()).max(radius.abs());
    if radius - gap <= 0.0 || within_rounding(radius - gap, scale) {
        return None;
    }
    let mut poly = Vec::with_capacity(CIRCLE_SEGMENTS);
    for i in 0..CIRCLE_SEGMENTS {
        let angle = (i as f64) * (TAU / CIRCLE_SEGMENTS as f64);
        poly.push(arc_point(center, radius, angle));
    }
    let bounds = Bounds { min_x: center.x - radius, max_x: center.x + radius, min_y: center.y - radius, max_y: center.y + radius };
    let inset_bounds = circle_inset_bounds(center, radius, gap);
    Some(LocalWindow { bounds, inset_bounds, circle: Some((center, radius)), poly })
}

pub(crate) fn inner_windows(pieces: &[FlatPiece], pose: &Pose, gap: f64) -> Vec<LocalWindow> {
    let mut windows = Vec::new();
    let mut edges = Vec::new();
    for piece in pieces {
        match pose.apply_piece(piece) {
            FlatPiece::Line(a, b) => edges.push(WindowPiece { start: a, end: b, arc: None }),
            FlatPiece::Arc { center, radius, start, end } => {
                edges.push(WindowPiece { start: arc_point(center, radius, start), end: arc_point(center, radius, end), arc: Some((center, radius)) });
            }
            FlatPiece::Circle { center, radius } => {
                if let Some(window) = circle_local_window(center, radius, gap) {
                    windows.push(window);
                }
            }
            FlatPiece::Polyline(points) => {
                for pair in points.windows(2) {
                    edges.push(WindowPiece { start: pair[0], end: pair[1], arc: None });
                }
            }
            FlatPiece::Spline { .. } => {}
        }
    }
    let mut used = vec![false; edges.len()];
    for first in 0..edges.len() {
        if used[first] {
            continue;
        }
        used[first] = true;
        let start_point = edges[first].start;
        let mut chain: Vec<(usize, bool)> = vec![(first, false)];
        let mut end_point = edges[first].end;
        loop {
            if point_near(end_point, start_point) {
                if let Some(window) = chain_local_window(&edges, &chain, gap) {
                    windows.push(window);
                }
                break;
            }
            let next = (0..edges.len()).find_map(|index| {
                if used[index] {
                    return None;
                }
                if point_near(edges[index].start, end_point) {
                    Some((index, false))
                } else if point_near(edges[index].end, end_point) {
                    Some((index, true))
                } else {
                    None
                }
            });
            let Some((next, reversed)) = next else {
                break;
            };
            used[next] = true;
            chain.push((next, reversed));
            end_point = if reversed { edges[next].start } else { edges[next].end };
        }
    }
    windows
}

fn chain_local_window(edges: &[WindowPiece], chain: &[(usize, bool)], gap: f64) -> Option<LocalWindow> {
    if chain.is_empty() {
        return None;
    }
    if let Some((center, radius)) = common_arc(edges, chain) {
        return circle_local_window(center, radius, gap);
    }
    // Determine chain winding (shoelace over chord endpoints).
    let mut twice_area = 0.0;
    for &(index, reversed) in chain {
        let edge = &edges[index];
        let (a, b) = if reversed { (edge.end, edge.start) } else { (edge.start, edge.end) };
        twice_area += a.x * b.y - b.x * a.y;
    }
    let loop_ccw = twice_area >= 0.0;

    let mut poly = Vec::with_capacity(chain.len() * 2);
    for &(index, reversed) in chain {
        let edge = &edges[index];
        let (p, q) = if reversed { (edge.end, edge.start) } else { (edge.start, edge.end) };
        poly.push(p);
        if let Some((center, radius)) = edge.arc
            && radius > 0.0
        {
            let from = libm::atan2(p.y - center.y, p.x - center.x);
            let to = libm::atan2(q.y - center.y, q.x - center.x);
            let ccw_fwd = (to - from).rem_euclid(TAU);
            let cw_fwd = (from - to).rem_euclid(TAU);
            let arc_ccw = ccw_fwd <= cw_fwd;
            let sweep = if arc_ccw { ccw_fwd } else { cw_fwd };
            if sweep > 0.0 {
                // For an inner window, convex arcs are sampled inward (on circle), concave outward.
                let outward = arc_ccw != loop_ccw;
                sample_arc_points(center, radius, from, sweep, arc_ccw, outward, &mut poly);
            }
        }
    }
    if poly.len() < 3 {
        return None;
    }
    let bounds = poly_bounds(&poly)?;
    let inset_bounds = rect_inset_bounds(bounds, gap)?;
    Some(LocalWindow { bounds, inset_bounds: Some(inset_bounds), circle: None, poly })
}

fn common_arc(edges: &[WindowPiece], chain: &[(usize, bool)]) -> Option<(Vec2, f64)> {
    let first = edges[chain.first()?.0].arc?;
    for &(index, _) in &chain[1..] {
        let (center, radius) = edges[index].arc?;
        let scale = 1.0f64.max(first.0.x.abs()).max(first.0.y.abs()).max(center.x.abs()).max(center.y.abs()).max(first.1.abs()).max(radius.abs());
        if !within_rounding(center.x - first.0.x, scale) || !within_rounding(center.y - first.0.y, scale) || !within_rounding(radius - first.1, scale)
        {
            return None;
        }
    }
    Some(first)
}

fn merge_intervals(intervals: &mut Vec<(f64, f64)>, scale: f64) {
    intervals.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    let mut merged: Vec<(f64, f64)> = Vec::with_capacity(intervals.len());
    for &(lo, hi) in intervals.iter() {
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
    *intervals = merged;
}

#[derive(Clone, Copy)]
struct InnerSheet {
    x0: f64,
    x1: f64,
    y0: f64,
    y1: f64,
}

impl InnerSheet {
    fn of(profile: &NestProfile) -> Self {
        let margin = profile.sheet.margin;
        Self { x0: margin, x1: profile.sheet.width - margin, y0: margin, y1: profile.sheet.height - margin }
    }
}

fn sheet_scale(profile: &NestProfile) -> f64 {
    1.0f64.max(profile.sheet.width.abs()).max(profile.sheet.height.abs()).max(profile.kerf.abs()).max(profile.gap.abs())
}

#[inline]
fn le_within(value: f64, limit: f64, scale: f64) -> bool {
    value <= limit || within_rounding(value - limit, scale)
}

#[inline]
fn ge_within(value: f64, minimum: f64, scale: f64) -> bool {
    value >= minimum || within_rounding(value - minimum, scale)
}

fn fits_empty(bounds: &Bounds, inner: InnerSheet, scale: f64) -> bool {
    le_within(bounds.width(), inner.x1 - inner.x0, scale) && le_within(bounds.height(), inner.y1 - inner.y0, scale)
}

fn fitting_orientations(
    part: &PartBlank,
    local_poses: &[Pose],
    rotations: &[Pose],
    gap: f64,
    inner: InnerSheet,
    scale: f64,
    reject_zero_area: bool,
) -> Result<(Vec<Pose>, Vec<BlockGeometry>), String> {
    let mut orientations = Vec::new();
    let mut geometries = Vec::new();
    for &orientation in rotations {
        let geometry = block_geometry(part, local_poses, &orientation, gap)?;
        if reject_zero_area {
            let width = geometry.bounds.width();
            let height = geometry.bounds.height();
            if width <= 0.0 || height <= 0.0 || within_rounding(width, scale) || within_rounding(height, scale) {
                return Err(format!("part `{}`: zero-area block cannot fill the sheet", part.id));
            }
        }
        if fits_empty(&geometry.bounds, inner, scale) {
            orientations.push(orientation);
            geometries.push(geometry);
        }
    }
    Ok((orientations, geometries))
}

fn min_orientation(geometries: &[BlockGeometry], by_height: bool) -> usize {
    let value = |geometry: &BlockGeometry| if by_height { geometry.bounds.height() } else { geometry.bounds.width() };
    let mut best = 0;
    for index in 1..geometries.len() {
        if value(&geometries[index]).total_cmp(&value(&geometries[best])) == Ordering::Less {
            best = index;
        }
    }
    best
}

/// Drops inner windows that are too small to hold even the smallest block in `types`.
fn prune_useless_windows(types: &mut [BlockType], gap: f64) {
    let mut min_short = f64::INFINITY;
    let mut min_long = f64::INFINITY;
    for bt in types.iter() {
        for g in &bt.geometries {
            let w = g.bounds.width();
            let h = g.bounds.height();
            min_short = min_short.min(w.min(h));
            min_long = min_long.min(w.max(h));
        }
    }
    if !min_short.is_finite() || !min_long.is_finite() {
        return;
    }
    let need_short = min_short + 2.0 * gap - 1e-6;
    let need_long = min_long + 2.0 * gap - 1e-6;
    for bt in types.iter_mut() {
        for g in &mut bt.geometries {
            g.windows.retain(|win| {
                let ww = win.bounds.width();
                let wh = win.bounds.height();
                ww.min(wh) >= need_short && ww.max(wh) >= need_long
            });
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlacementMode {
    /// Minimize sheet bounding-box growth (`max_y`), then bottom-left `(y, x)`, using common cut as tie-breaker.
    Compact,
    /// Balance bounding-box height and bottom-left position with common-cut length.
    Balanced,
    /// Maximize common-cut contact first, then bottom-left `(y, x)`.
    CommonCut,
}

#[derive(Clone, Debug)]
struct Spec {
    strategy: u8,
    mode: PlacementMode,
    /// `None` = choose best orientation per block (enables 0°/180° interlocking);
    /// `Some(vec)` = fixed orientation index per block type.
    fixed_orientations: Option<Vec<usize>>,
}

struct Variant {
    result: NestResult,
    cost: f64,
}

fn pick_best_variant(evaluated: Vec<Result<Variant, String>>, empty_msg: &str) -> Result<NestResult, String> {
    let mut best: Option<Variant> = None;
    for result in evaluated {
        let variant = result?;
        let replace = match &best {
            None => true,
            Some(current) => match variant.cost.total_cmp(&current.cost) {
                Ordering::Less => true,
                Ordering::Equal => compare_results(&variant.result, &current.result) == Ordering::Less,
                Ordering::Greater => false,
            },
        };
        if replace {
            best = Some(variant);
        }
    }
    best.map(|variant| variant.result).ok_or_else(|| empty_msg.into())
}

fn sort_block_order(order: &mut [usize], blocks: &[Block], block_types: &[usize], types: &[BlockType], strategy: u8) {
    let geom_of = |block_index: usize| &types[block_types[block_index]].geometries[0];
    let area_of = |block_index: usize| types[block_types[block_index]].net_area;
    match strategy {
        0 => order.sort_by(|&a, &b| {
            area_of(b)
                .total_cmp(&area_of(a))
                .then_with(|| geom_of(b).bounds.max_side().total_cmp(&geom_of(a).bounds.max_side()))
                .then_with(|| block_order_key(&blocks[a]).cmp(&block_order_key(&blocks[b])))
        }),
        1 => order.sort_by(|&a, &b| {
            geom_of(b)
                .bounds
                .max_side()
                .total_cmp(&geom_of(a).bounds.max_side())
                .then_with(|| area_of(b).total_cmp(&area_of(a)))
                .then_with(|| block_order_key(&blocks[a]).cmp(&block_order_key(&blocks[b])))
        }),
        2 => order.sort_by(|&a, &b| {
            geom_of(b)
                .perimeter
                .total_cmp(&geom_of(a).perimeter)
                .then_with(|| geom_of(b).bounds.area().total_cmp(&geom_of(a).bounds.area()))
                .then_with(|| block_order_key(&blocks[a]).cmp(&block_order_key(&blocks[b])))
        }),
        _ => order.sort_by_key(|&index| block_order_key(&blocks[index])),
    }
}

#[allow(clippy::too_many_arguments)]
fn evaluate(
    spec: &Spec,
    blocks: &[Block],
    block_types: &[usize],
    types: &[BlockType],
    parts: &[PartBlank],
    profile: &NestProfile,
    inner: InnerSheet,
    scale: f64,
) -> Result<Variant, String> {
    let mut order: Vec<usize> = (0..blocks.len()).collect();
    sort_block_order(&mut order, blocks, block_types, types, spec.strategy);

    let mut result = NestResult::default();
    let mut sheet = SheetBuilder::default();
    let mut last_bounds = (inner.x0, inner.y0);
    let mut cand_buf = Vec::new();
    for block_index in order {
        let block = &blocks[block_index];
        let type_index = block_types[block_index];
        let block_type = &types[type_index];

        let fixed_ori = spec.fixed_orientations.as_ref().map(|v| v[type_index]);
        let choice = find_best_orientation_and_position(block_type, fixed_ori, spec.mode, &sheet, types, inner, profile, scale, &mut cand_buf);
        let (orientation_index, x, y) = match choice {
            Some((_, ori, x, y)) => (ori, x, y),
            None => {
                if sheet.placed.is_empty() {
                    return Err(format!("part `{}`: block does not fit on the sheet", parts[block.part].id));
                }
                if let Some(finished) = sheet.finish() {
                    result.sheets.push(finished);
                }
                sheet = SheetBuilder::default();
                let Some((_, ori, x, y)) =
                    find_best_orientation_and_position(block_type, fixed_ori, spec.mode, &sheet, types, inner, profile, scale, &mut cand_buf)
                else {
                    return Err(format!("part `{}`: block does not fit on the sheet", parts[block.part].id));
                };
                (ori, x, y)
            }
        };
        place_block(
            block,
            type_index,
            orientation_index,
            &block_type.geometries[orientation_index],
            block_type.orientations[orientation_index],
            (x, y),
            &mut sheet,
        );
    }
    if !sheet.placed.is_empty() {
        last_bounds = (sheet.max_x, sheet.max_y);
    }
    if let Some(finished) = sheet.finish() {
        result.sheets.push(finished);
    }

    let mut common_len = 0.0;
    let mut total_insertions = 0usize;
    let compute_insertions = profile.weights.insertions > 0.0;
    for sheet in &result.sheets {
        let placed: Vec<PlacedBlank<'_>> = sheet.parts.iter().map(|placed| PlacedBlank { blank: &parts[placed.part], pose: placed.pose }).collect();
        let layout = common_cuts(&placed, profile.kerf)?;
        for cut in &layout.shared {
            common_len += libm::hypot(cut.to.x - cut.from.x, cut.to.y - cut.from.y);
        }
        if compute_insertions {
            total_insertions += layout_insertions(&layout, scale);
        }
    }
    let sheet_area = profile.sheet.width * profile.sheet.height;
    let inner_w = (inner.x1 - inner.x0).max(1.0);
    let inner_h = (inner.y1 - inner.y0).max(1.0);
    let used_w_ratio = ((last_bounds.0 - inner.x0) / inner_w).clamp(0.0, 1.0);
    let used_h_ratio = ((last_bounds.1 - inner.y0) / inner_h).clamp(0.0, 1.0);
    let long_axis_ratio = if profile.sheet.height >= profile.sheet.width { used_h_ratio } else { used_w_ratio };
    // Reward compacting the last sheet along its longer axis (leaving a usable full-width remnant)
    // and minimizing the occupied bounding box, while strictly preferring fewer sheets.
    let last_sheet_area = sheet_area * (0.5 * long_axis_ratio + 0.5 * used_h_ratio * used_w_ratio);
    let effective_area = if result.sheets.is_empty() { 0.0 } else { (result.sheets.len() - 1) as f64 * sheet_area + last_sheet_area };
    let cost =
        profile.weights.sheet_area * effective_area + profile.weights.insertions * total_insertions as f64 - profile.weights.cut_length * common_len;
    Ok(Variant { result, cost })
}

#[inline]
fn position_better(contact: f64, x: f64, y: f64, best: (f64, f64, f64)) -> bool {
    let (best_contact, best_x, best_y) = best;
    contact.total_cmp(&best_contact) == Ordering::Greater
        || (contact.total_cmp(&best_contact) == Ordering::Equal
            && (y.total_cmp(&best_y) == Ordering::Less || (y.total_cmp(&best_y) == Ordering::Equal && x.total_cmp(&best_x) == Ordering::Less)))
}

#[inline]
fn position_better_for_mode(mode: PlacementMode, sheet_max_y: f64, h: f64, contact: f64, x: f64, y: f64, best: (f64, f64, f64)) -> bool {
    let (best_contact, best_x, best_y) = best;
    match mode {
        PlacementMode::CommonCut => position_better(contact, x, y, best),
        PlacementMode::Compact => {
            let new_top = sheet_max_y.max(y + h);
            let best_top = sheet_max_y.max(best_y + h);
            match new_top.total_cmp(&best_top) {
                Ordering::Less => true,
                Ordering::Greater => false,
                Ordering::Equal => match y.total_cmp(&best_y) {
                    Ordering::Less => true,
                    Ordering::Greater => false,
                    Ordering::Equal => match contact.total_cmp(&best_contact) {
                        Ordering::Greater => true,
                        Ordering::Less => false,
                        Ordering::Equal => x.total_cmp(&best_x) == Ordering::Less,
                    },
                },
            }
        }
        PlacementMode::Balanced => {
            let score = |c: f64, px: f64, py: f64| {
                let top = sheet_max_y.max(py + h);
                top * 2.0 + py + 0.25 * px - 0.5 * c
            };
            let s = score(contact, x, y);
            let bs = score(best_contact, best_x, best_y);
            match s.total_cmp(&bs) {
                Ordering::Less => true,
                Ordering::Greater => false,
                Ordering::Equal => position_better(contact, x, y, best),
            }
        }
    }
}

fn nest_fill(parts: &[PartBlank], profile: &NestProfile) -> Result<NestResult, String> {
    let mut net_areas = Vec::with_capacity(parts.len());
    for part in parts {
        part.validate()?;
        net_areas.push(blank_net_area(part)?);
    }
    let rotations = orientation_poses(&profile.rotation);
    let scale = sheet_scale(profile);
    let inner = InnerSheet::of(profile);

    let mut blocks = Vec::new();
    let mut types = Vec::new();
    for (part_index, part) in parts.iter().enumerate() {
        if profile.cassette.enabled
            && !part.bends.is_empty()
            && let Ok(cassette) = max_cassette(part, profile)
            && cassette.poses.len() >= 2
        {
            let (orientations, geometries) = fitting_orientations(part, &cassette.poses, &rotations, profile.gap, inner, scale, true)?;
            if !orientations.is_empty() {
                let min_height = min_orientation(&geometries, true);
                let min_width = min_orientation(&geometries, false);
                let net_area = net_areas[part_index] * cassette.poses.len() as f64;
                blocks.push(Block {
                    part: part_index,
                    key: (part_index, cassette.poses.len()),
                    local_poses: cassette.poses,
                    local_bridges: cassette.bridges,
                    seq: blocks.len(),
                });
                types.push(BlockType { orientations, geometries, min_height, min_width, net_area });
                continue;
            }
        }
        let local_poses = [Pose::identity()];
        let (orientations, geometries) = fitting_orientations(part, &local_poses, &rotations, profile.gap, inner, scale, true)?;
        if orientations.is_empty() {
            continue;
        }
        let min_height = min_orientation(&geometries, true);
        let min_width = min_orientation(&geometries, false);
        blocks.push(Block {
            part: part_index,
            key: (part_index, 1),
            local_poses: vec![Pose::identity()],
            local_bridges: Vec::new(),
            seq: blocks.len(),
        });
        types.push(BlockType { orientations, geometries, min_height, min_width, net_area: net_areas[part_index] });
    }
    if types.is_empty() {
        return Err("no part fits the sheet".into());
    }
    prune_useless_windows(&mut types, profile.gap);

    let mut candidates = Vec::new();
    for (type_index, block_type) in types.iter().enumerate() {
        for orientation_index in 0..block_type.orientations.len() {
            candidates.push(FillCandidate::Solo { type_index, orientation_index: Some(orientation_index) });
        }
        if block_type.orientations.len() > 1 {
            candidates.push(FillCandidate::Solo { type_index, orientation_index: None });
        }
    }
    let min_heights: Vec<usize> = types.iter().map(|t| t.min_height).collect();
    let min_widths: Vec<usize> = types.iter().map(|t| t.min_width).collect();
    candidates.push(FillCandidate::Mixed { strategy: 0, fixed_orientations: None });
    candidates.push(FillCandidate::Mixed { strategy: 1, fixed_orientations: None });
    candidates.push(FillCandidate::Mixed { strategy: 2, fixed_orientations: None });
    candidates.push(FillCandidate::Mixed { strategy: 3, fixed_orientations: None });
    candidates.push(FillCandidate::Mixed { strategy: 0, fixed_orientations: Some(min_heights.clone()) });
    if min_widths != min_heights {
        candidates.push(FillCandidate::Mixed { strategy: 0, fixed_orientations: Some(min_widths) });
    }

    let evaluated: Vec<Result<Variant, String>> = candidates
        .par_iter()
        .enumerate()
        .map(|(_, candidate)| match candidate {
            FillCandidate::Solo { type_index, orientation_index } => {
                let sheet = fill_solo_block(*type_index, &blocks[*type_index], &types, *orientation_index, inner, profile, scale, parts)?;
                evaluate_fill_sheet(sheet, &net_areas, parts, profile)
            }
            FillCandidate::Mixed { strategy, fixed_orientations } => {
                let sheet = fill_mixed(&blocks, &types, *strategy, fixed_orientations.as_deref(), inner, profile, scale)?;
                evaluate_fill_sheet(sheet, &net_areas, parts, profile)
            }
        })
        .collect();

    pick_best_variant(evaluated, "no fill candidate was evaluated")
}

enum FillCandidate {
    Solo { type_index: usize, orientation_index: Option<usize> },
    Mixed { strategy: u8, fixed_orientations: Option<Vec<usize>> },
}

#[allow(clippy::too_many_arguments)]
fn fill_solo_block(
    type_index: usize,
    block: &Block,
    types: &[BlockType],
    fixed_ori: Option<usize>,
    inner: InnerSheet,
    profile: &NestProfile,
    scale: f64,
    parts: &[PartBlank],
) -> Result<SheetNest, String> {
    let block_type = &types[type_index];
    let mut sheet = SheetBuilder::default();
    let mut cand_buf = Vec::new();
    while let Some((_, ori, x, y)) =
        find_best_orientation_and_position(block_type, fixed_ori, PlacementMode::CommonCut, &sheet, types, inner, profile, scale, &mut cand_buf)
    {
        place_block(block, type_index, ori, &block_type.geometries[ori], block_type.orientations[ori], (x, y), &mut sheet);
    }
    sheet.finish().ok_or_else(|| format!("part `{}`: block does not fit on the sheet", parts[block.part].id))
}

fn fill_mixed(
    blocks: &[Block],
    types: &[BlockType],
    strategy: u8,
    fixed_orientations: Option<&[usize]>,
    inner: InnerSheet,
    profile: &NestProfile,
    scale: f64,
) -> Result<SheetNest, String> {
    let mut order: Vec<usize> = (0..types.len()).collect();
    let identity_types: Vec<usize> = (0..types.len()).collect();
    sort_block_order(&mut order, blocks, &identity_types, types, strategy);

    let mut sheet = SheetBuilder::default();
    let mut cand_buf = Vec::new();
    loop {
        let mut chosen: Option<(usize, usize, f64, f64, f64)> = None;
        for &type_index in &order {
            let block_type = &types[type_index];
            let fixed_ori = fixed_orientations.map(|v| v[type_index]);
            let Some((contact, ori, x, y)) = find_best_orientation_and_position(
                block_type,
                fixed_ori,
                PlacementMode::CommonCut,
                &sheet,
                types,
                inner,
                profile,
                scale,
                &mut cand_buf,
            ) else {
                continue;
            };
            let replace = match chosen {
                None => true,
                Some((_, _, best_contact, best_x, best_y)) => position_better(contact, x, y, (best_contact, best_x, best_y)),
            };
            if replace {
                chosen = Some((type_index, ori, contact, x, y));
            }
        }
        let Some((type_index, ori, _, x, y)) = chosen else {
            break;
        };
        let block_type = &types[type_index];
        place_block(&blocks[type_index], type_index, ori, &block_type.geometries[ori], block_type.orientations[ori], (x, y), &mut sheet);
    }
    sheet.finish().ok_or_else(|| "no part fits on the sheet".to_string())
}

fn evaluate_fill_sheet(sheet: SheetNest, net_areas: &[f64], parts: &[PartBlank], profile: &NestProfile) -> Result<Variant, String> {
    let placed: Vec<PlacedBlank<'_>> = sheet.parts.iter().map(|placed| PlacedBlank { blank: &parts[placed.part], pose: placed.pose }).collect();
    let layout = common_cuts(&placed, profile.kerf)?;
    let mut common_len = 0.0;
    for cut in layout.shared {
        common_len += libm::hypot(cut.to.x - cut.from.x, cut.to.y - cut.from.y);
    }
    let mut used_area = 0.0;
    for placed_part in &sheet.parts {
        used_area += net_areas[placed_part.part];
    }
    let blocks = sheet.parts.len() as f64;
    let sheet_area = profile.sheet.width * profile.sheet.height;
    let cost = profile.weights.sheet_area * (sheet_area - used_area) + profile.weights.insertions * blocks - profile.weights.cut_length * common_len;
    Ok(Variant { result: NestResult { sheets: vec![sheet] }, cost })
}

fn block_order_key(block: &Block) -> (usize, usize, usize) {
    (block.part, block.local_poses.len(), block.seq)
}

/// Compact immutable reference to a placed block on a sheet (zero heap allocations).
#[derive(Clone, Copy, Debug)]
struct PlacedRef {
    type_index: usize,
    orientation_index: usize,
    x0: f64,
    x1: f64,
    y0: f64,
    y1: f64,
    dx: f64,
    dy: f64,
    is_rect: bool,
}

#[derive(Default)]
struct SheetBuilder {
    placed: Vec<PlacedRef>,
    nest: SheetNest,
    max_x: f64,
    max_y: f64,
}

impl SheetBuilder {
    fn finish(self) -> Option<SheetNest> {
        (!self.nest.parts.is_empty()).then_some(self.nest)
    }
}

fn unique_separations(profile: &NestProfile) -> [f64; 2] {
    if profile.kerf <= profile.gap { [profile.kerf, profile.gap] } else { [profile.gap, profile.kerf] }
}

#[allow(clippy::too_many_arguments)]
fn candidate_positions(
    geometry: &BlockGeometry,
    placed: &[PlacedRef],
    types: &[BlockType],
    inner: InnerSheet,
    profile: &NestProfile,
    scale: f64,
    candidates: &mut Vec<(f64, f64)>,
) {
    candidates.clear();
    let seps = unique_separations(profile);
    let sep_count = if seps[0] == seps[1] { 1 } else { 2 };
    candidates.push((inner.x0, inner.y0));

    let do_snap = !geometry.is_rect || geometry.has_oblique;
    let w = geometry.bounds.width();
    let h = geometry.bounds.height();
    let x_max = inner.x1 - w;
    let y_max = inner.y1 - h;

    let mut xs = Vec::with_capacity(placed.len() * 2 + 1);
    let mut ys = Vec::with_capacity(placed.len() * 2 + 1);
    xs.push(inner.x0);
    ys.push(inner.y0);

    for rect in placed {
        for &sep in &seps[..sep_count] {
            let rx1 = rect.x1 + sep;
            let ry1 = rect.y1 + sep;
            candidates.push((rx1, rect.y0));
            candidates.push((rect.x0, ry1));
            candidates.push((rx1, inner.y0));
            candidates.push((inner.x0, ry1));
            if le_within(rx1, x_max, scale) {
                xs.push(rx1);
            }
            if le_within(ry1, y_max, scale) {
                ys.push(ry1);
            }
            // Pocket anchors to the left/below/aligned-right/aligned-top of placed parts.
            let lx = rect.x0 - w - sep;
            if ge_within(lx, inner.x0, scale) && le_within(lx, x_max, scale) {
                candidates.push((lx, rect.y0));
                candidates.push((lx, inner.y0));
            }
            let by = rect.y0 - h - sep;
            if ge_within(by, inner.y0, scale) && le_within(by, y_max, scale) {
                candidates.push((rect.x0, by));
                candidates.push((inner.x0, by));
            }
            let align_r = rect.x1 - w;
            if ge_within(align_r, inner.x0, scale) && le_within(align_r, x_max, scale) && le_within(ry1, y_max, scale) {
                candidates.push((align_r, ry1));
            }
            let align_t = rect.y1 - h;
            if ge_within(align_t, inner.y0, scale) && le_within(align_t, y_max, scale) && le_within(rx1, x_max, scale) {
                candidates.push((rx1, align_t));
            }
        }
        let rect_geo = &types[rect.type_index].geometries[rect.orientation_index];
        for window in &rect_geo.windows {
            let wx0 = window.bounds.min_x + rect.dx;
            let wx1 = window.bounds.max_x + rect.dx;
            let wy0 = window.bounds.min_y + rect.dy;
            let wy1 = window.bounds.max_y + rect.dy;
            if let Some(inset) = window.inset_bounds {
                candidates.push((inset.min_x + rect.dx, inset.min_y + rect.dy));
            } else {
                candidates.push((wx0 + profile.gap, wy0 + profile.gap));
            }
            candidates.push((0.5 * (wx0 + wx1) - 0.5 * w, 0.5 * (wy0 + wy1) - 0.5 * h));
        }
        if do_snap || !rect.is_rect {
            let kerf = profile.kerf;
            for &ni in &geometry.snap_edge_indices {
                let en = geometry.straight_edges[ni];
                for &ri in &rect_geo.snap_edge_indices {
                    let er = rect_geo.straight_edges[ri];
                    if en.normal.x * er.normal.x + en.normal.y * er.normal.y > ANTIPARALLEL_COS {
                        continue;
                    }
                    let ra = Vec2::new(er.a.x + rect.dx, er.a.y + rect.dy);
                    let rb = Vec2::new(er.b.x + rect.dx, er.b.y + rect.dy);
                    let knx = er.normal.x * kerf;
                    let kny = er.normal.y * kerf;
                    let mid_nx = 0.5 * (en.a.x + en.b.x);
                    let mid_ny = 0.5 * (en.a.y + en.b.y);
                    let mid_rx = 0.5 * (ra.x + rb.x);
                    let mid_ry = 0.5 * (ra.y + rb.y);
                    let aligns = [
                        (rb.x + knx - en.a.x, rb.y + kny - en.a.y),
                        (ra.x + knx - en.b.x, ra.y + kny - en.b.y),
                        (mid_rx + knx - mid_nx, mid_ry + kny - mid_ny),
                    ];
                    for (dx, dy) in aligns {
                        let x = geometry.bounds.min_x + dx;
                        let y = geometry.bounds.min_y + dy;
                        if ge_within(x, inner.x0, scale) && le_within(x, x_max, scale) && ge_within(y, inner.y0, scale) && le_within(y, y_max, scale)
                        {
                            candidates.push((x, y));
                        }
                    }
                }
            }
        }
    }

    // Cross-pocket candidates from lowest y-levels and x-coordinates of placed parts.
    if placed.len() >= 2 {
        xs.sort_by(f64::total_cmp);
        xs.dedup_by(|a, b| (*a - *b).abs() <= 0.5);
        ys.sort_by(f64::total_cmp);
        ys.dedup_by(|a, b| (*a - *b).abs() <= 0.5);
        for &y in ys.iter().take(12) {
            for &x in xs.iter().take(12) {
                candidates.push((x, y));
            }
        }
    }

    candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    candidates.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
}

#[allow(clippy::too_many_arguments)]
fn find_best_orientation_and_position(
    block_type: &BlockType,
    fixed_ori: Option<usize>,
    mode: PlacementMode,
    sheet: &SheetBuilder,
    types: &[BlockType],
    inner: InnerSheet,
    profile: &NestProfile,
    scale: f64,
    cand_buf: &mut Vec<(f64, f64)>,
) -> Option<(f64, usize, f64, f64)> {
    let mut best: Option<(f64, usize, f64, f64, f64)> = None;
    let range = match fixed_ori {
        Some(ori) => ori..ori + 1,
        None => 0..block_type.orientations.len(),
    };
    for ori in range {
        let geometry = &block_type.geometries[ori];
        let Some((contact, x, y)) = find_best_position(geometry, mode, sheet, types, inner, profile, scale, cand_buf) else {
            continue;
        };
        let h = geometry.bounds.height();
        let replace = match best {
            None => true,
            Some((best_contact, _, best_x, best_y, best_h)) => {
                // Compare across orientations with each orientation's own height.
                match mode {
                    PlacementMode::CommonCut => position_better(contact, x, y, (best_contact, best_x, best_y)),
                    PlacementMode::Compact => {
                        let new_top = sheet.max_y.max(y + h);
                        let best_top = sheet.max_y.max(best_y + best_h);
                        match new_top.total_cmp(&best_top) {
                            Ordering::Less => true,
                            Ordering::Greater => false,
                            Ordering::Equal => match y.total_cmp(&best_y) {
                                Ordering::Less => true,
                                Ordering::Greater => false,
                                Ordering::Equal => match contact.total_cmp(&best_contact) {
                                    Ordering::Greater => true,
                                    Ordering::Less => false,
                                    Ordering::Equal => x.total_cmp(&best_x) == Ordering::Less,
                                },
                            },
                        }
                    }
                    PlacementMode::Balanced => {
                        let s = sheet.max_y.max(y + h) * 2.0 + y + 0.25 * x - 0.5 * contact;
                        let bs = sheet.max_y.max(best_y + best_h) * 2.0 + best_y + 0.25 * best_x - 0.5 * best_contact;
                        match s.total_cmp(&bs) {
                            Ordering::Less => true,
                            Ordering::Greater => false,
                            Ordering::Equal => position_better(contact, x, y, (best_contact, best_x, best_y)),
                        }
                    }
                }
            }
        };
        if replace {
            best = Some((contact, ori, x, y, h));
        }
    }
    best.map(|(c, ori, x, y, _)| (c, ori, x, y))
}

#[allow(clippy::too_many_arguments)]
fn find_best_position(
    geometry: &BlockGeometry,
    mode: PlacementMode,
    sheet: &SheetBuilder,
    types: &[BlockType],
    inner: InnerSheet,
    profile: &NestProfile,
    scale: f64,
    cand_buf: &mut Vec<(f64, f64)>,
) -> Option<(f64, f64, f64)> {
    candidate_positions(geometry, &sheet.placed, types, inner, profile, scale, cand_buf);
    let h = geometry.bounds.height();
    let mut top: Vec<(f64, f64, f64)> = Vec::with_capacity(COMPACT_TOP_K + 1);
    for &(x, y) in cand_buf.iter() {
        let dx = x - geometry.bounds.min_x;
        let dy = y - geometry.bounds.min_y;
        let Some(contact) = check_position(geometry, dx, dy, &sheet.placed, types, inner, profile, scale) else {
            continue;
        };
        if sheet.placed.is_empty() {
            return Some((contact, x, y));
        }
        // Maintain top COMPACT_TOP_K valid candidates sorted best-first according to `mode`.
        let pos = top.iter().position(|&existing| position_better_for_mode(mode, sheet.max_y, h, contact, x, y, existing)).unwrap_or(top.len());
        if pos < COMPACT_TOP_K {
            top.insert(pos, (contact, x, y));
            if top.len() > COMPACT_TOP_K {
                top.pop();
            }
        }
    }
    if top.is_empty() {
        return None;
    }

    let mut best: Option<(f64, f64, f64)> = None;
    for (contact, x, y) in top {
        let (cc, cx, cy) = compact_position(geometry, (contact, x, y), &sheet.placed, types, inner, profile, scale);
        let replace = match best {
            None => true,
            Some(cur) => position_better_for_mode(mode, sheet.max_y, h, cc, cx, cy, cur),
        };
        if replace {
            best = Some((cc, cx, cy));
        }
    }
    best
}

/// Deterministically slides a valid placement down (`-Y`), left (`-X`), and down (`-Y`) again
/// using binary search so parts tuck past AABB tabs/notches into real polygon contact.
#[allow(clippy::too_many_arguments)]
fn compact_position(
    geometry: &BlockGeometry,
    start: (f64, f64, f64),
    placed: &[PlacedRef],
    types: &[BlockType],
    inner: InnerSheet,
    profile: &NestProfile,
    scale: f64,
) -> (f64, f64, f64) {
    let (mut best_contact, mut cx, mut cy) = start;
    // Pass 1: slide down (-Y)
    let (c1, y1) = slide_axis_down(geometry, cx, cy, best_contact, placed, types, inner, profile, scale);
    cy = y1;
    best_contact = c1;
    // Pass 2: slide left (-X)
    let (c2, x2) = slide_axis_left(geometry, cx, cy, best_contact, placed, types, inner, profile, scale);
    let moved_x = x2 < cx;
    cx = x2;
    best_contact = c2;
    // Pass 3: if X moved left, a protrusion may have cleared — slide down (-Y) again.
    if moved_x {
        let (c3, y3) = slide_axis_down(geometry, cx, cy, best_contact, placed, types, inner, profile, scale);
        cy = y3;
        best_contact = c3;
    }
    (best_contact, cx, cy)
}

#[allow(clippy::too_many_arguments)]
fn slide_axis_down(
    geometry: &BlockGeometry,
    x: f64,
    start_y: f64,
    start_contact: f64,
    placed: &[PlacedRef],
    types: &[BlockType],
    inner: InnerSheet,
    profile: &NestProfile,
    scale: f64,
) -> (f64, f64) {
    if start_y <= inner.y0 + SLIDE_STOP_MM {
        return (start_contact, start_y);
    }
    let dx = x - geometry.bounds.min_x;
    // Fast check: can we drop all the way to the sheet bottom?
    if let Some(c) = check_position(geometry, dx, inner.y0 - geometry.bounds.min_y, placed, types, inner, profile, scale) {
        return (c, inner.y0);
    }
    // Quick check: if stepping down by SLIDE_STOP_MM is already blocked, don't binary-search.
    let probe_y = (start_y - SLIDE_STOP_MM).max(inner.y0);
    let Some(mut best_c) = check_position(geometry, dx, probe_y - geometry.bounds.min_y, placed, types, inner, profile, scale) else {
        return (start_contact, start_y);
    };
    let mut hi = probe_y;
    let mut lo = inner.y0;
    for _ in 0..SLIDE_ITERS {
        if hi - lo <= SLIDE_STOP_MM {
            break;
        }
        let mid = 0.5 * (lo + hi);
        if let Some(c) = check_position(geometry, dx, mid - geometry.bounds.min_y, placed, types, inner, profile, scale) {
            hi = mid;
            best_c = c;
        } else {
            lo = mid;
        }
    }
    // Try snapping to exact `kerf` distance against nearby horizontal edges below `hi`.
    let snap_lo = (hi - profile.gap - 1.0).max(inner.y0);
    for rect in placed {
        if rect.x1 < x - profile.gap || rect.x0 > x + geometry.bounds.width() + profile.gap {
            continue;
        }
        let snap_y = rect.y1 + profile.kerf;
        if snap_y >= snap_lo
            && snap_y < hi
            && let Some(c) = check_position(geometry, dx, snap_y - geometry.bounds.min_y, placed, types, inner, profile, scale)
            && c > 0.0
        {
            hi = snap_y;
            best_c = c;
        }
    }
    (best_c, hi)
}

#[allow(clippy::too_many_arguments)]
fn slide_axis_left(
    geometry: &BlockGeometry,
    start_x: f64,
    y: f64,
    start_contact: f64,
    placed: &[PlacedRef],
    types: &[BlockType],
    inner: InnerSheet,
    profile: &NestProfile,
    scale: f64,
) -> (f64, f64) {
    if start_x <= inner.x0 + SLIDE_STOP_MM {
        return (start_contact, start_x);
    }
    let dy = y - geometry.bounds.min_y;
    if let Some(c) = check_position(geometry, inner.x0 - geometry.bounds.min_x, dy, placed, types, inner, profile, scale) {
        return (c, inner.x0);
    }
    let probe_x = (start_x - SLIDE_STOP_MM).max(inner.x0);
    let Some(mut best_c) = check_position(geometry, probe_x - geometry.bounds.min_x, dy, placed, types, inner, profile, scale) else {
        return (start_contact, start_x);
    };
    let mut hi = probe_x;
    let mut lo = inner.x0;
    for _ in 0..SLIDE_ITERS {
        if hi - lo <= SLIDE_STOP_MM {
            break;
        }
        let mid = 0.5 * (lo + hi);
        if let Some(c) = check_position(geometry, mid - geometry.bounds.min_x, dy, placed, types, inner, profile, scale) {
            hi = mid;
            best_c = c;
        } else {
            lo = mid;
        }
    }
    let snap_lo = (hi - profile.gap - 1.0).max(inner.x0);
    for rect in placed {
        if rect.y1 < y - profile.gap || rect.y0 > y + geometry.bounds.height() + profile.gap {
            continue;
        }
        let snap_x = rect.x1 + profile.kerf;
        if snap_x >= snap_lo
            && snap_x < hi
            && let Some(c) = check_position(geometry, snap_x - geometry.bounds.min_x, dy, placed, types, inner, profile, scale)
            && c > 0.0
        {
            hi = snap_x;
            best_c = c;
        }
    }
    (best_c, hi)
}

/// Zero-allocation placement validity and shared-cut contact check.
/// Returns `Some(contact_length)` if placing `geometry` shifted by `(dx, dy)` is valid.
#[allow(clippy::too_many_arguments)]
fn check_position(
    geometry: &BlockGeometry,
    dx: f64,
    dy: f64,
    placed: &[PlacedRef],
    types: &[BlockType],
    inner: InnerSheet,
    profile: &NestProfile,
    scale: f64,
) -> Option<f64> {
    let nx0 = geometry.bounds.min_x + dx;
    let nx1 = geometry.bounds.max_x + dx;
    let ny0 = geometry.bounds.min_y + dy;
    let ny1 = geometry.bounds.max_y + dy;
    if !ge_within(nx0, inner.x0, scale) || !le_within(nx1, inner.x1, scale) || !ge_within(ny0, inner.y0, scale) || !le_within(ny1, inner.y1, scale) {
        return None;
    }

    let kerf = profile.kerf;
    let gap = profile.gap;
    let reject_dist = if kerf > gap { kerf } else { gap };
    let mut contact = 0.0;

    for rect in placed {
        let rect_geo = &types[rect.type_index].geometries[rect.orientation_index];

        // Window check: part nested inside a cutout of `rect` with clearance `gap`.
        if !rect_geo.windows.is_empty()
            && rect_geo.windows.iter().any(|window| window_contains(geometry, nx0, nx1, ny0, ny1, dx, dy, window, rect.dx, rect.dy, gap, scale))
        {
            continue;
        }

        // Fast O(1) AABB rejection. Keep `kerf`-distance contacts so `contact` is scored even
        // when `kerf == gap` (including `0.0`).
        let adx = (nx0 - rect.x1).max(rect.x0 - nx1);
        let ady = (ny0 - rect.y1).max(rect.y0 - ny1);
        let skip = if kerf >= gap {
            !le_within(adx, reject_dist, scale) || !le_within(ady, reject_dist, scale)
        } else {
            ge_within(adx, reject_dist, scale) || ge_within(ady, reject_dist, scale)
        };
        if skip {
            continue;
        }

        // Fast O(1) rectangular path when both blocks are axis-aligned rectangles.
        if geometry.is_rect && rect.is_rect {
            if adx < 0.0 && ady < 0.0 {
                return None;
            }
            if adx >= 0.0 && ady < 0.0 {
                let overlap = if nx0 >= rect.x1 {
                    overlap_len_shifted(&geometry.sides.left, dy, &rect_geo.sides.right, rect.dy)
                } else {
                    overlap_len_shifted(&geometry.sides.right, dy, &rect_geo.sides.left, rect.dy)
                };
                if within_rounding(adx - kerf, scale) && overlap > 0.0 {
                    contact += overlap;
                } else if !ge_within(adx, gap, scale) {
                    return None;
                }
            } else if ady >= 0.0 && adx < 0.0 {
                let overlap = if ny0 >= rect.y1 {
                    overlap_len_shifted(&geometry.sides.bottom, dx, &rect_geo.sides.top, rect.dx)
                } else {
                    overlap_len_shifted(&geometry.sides.top, dx, &rect_geo.sides.bottom, rect.dx)
                };
                if within_rounding(ady - kerf, scale) && overlap > 0.0 {
                    contact += overlap;
                } else if !ge_within(ady, gap, scale) {
                    return None;
                }
            } else if !ge_within(adx, gap, scale) && !ge_within(ady, gap, scale) {
                return None;
            }
            continue;
        }

        // General polygon path (arbitrary contours, oblique common cuts, L-shapes, cassettes).
        for poly_a in &geometry.outer_polys {
            for poly_b in &rect_geo.outer_polys {
                if polygons_overlap(poly_a, dx, dy, poly_b, rect.dx, rect.dy) {
                    return None;
                }
            }
        }

        let pair_contact = edge_contact_length(&geometry.straight_edges, dx, dy, &rect_geo.straight_edges, rect.dx, rect.dy, kerf, scale);
        if pair_contact > 0.0 {
            contact += pair_contact;
        } else if gap > 0.0 {
            for poly_a in &geometry.outer_polys {
                for poly_b in &rect_geo.outer_polys {
                    if !polys_separated_by(poly_a, dx, dy, poly_b, rect.dx, rect.dy, gap, scale) {
                        return None;
                    }
                }
            }
        }
    }
    Some(contact)
}

#[inline]
fn overlap_len_shifted(a: &[(f64, f64)], da: f64, b: &[(f64, f64)], db: f64) -> f64 {
    let mut total = 0.0;
    for &(a_lo, a_hi) in a {
        let alo = a_lo + da;
        let ahi = a_hi + da;
        for &(b_lo, b_hi) in b {
            let lo = alo.max(b_lo + db);
            let hi = ahi.min(b_hi + db);
            if hi > lo {
                total += hi - lo;
            }
        }
    }
    total
}

#[inline]
fn shift_pt(p: Vec2, dx: f64, dy: f64) -> Vec2 {
    Vec2::new(p.x + dx, p.y + dy)
}

#[inline]
fn point_on_segment_exact(a: Vec2, b: Vec2, p: Vec2) -> bool {
    orient2d(a, b, p) == Sign::Zero && p.x >= a.x.min(b.x) && p.x <= a.x.max(b.x) && p.y >= a.y.min(b.y) && p.y <= a.y.max(b.y)
}

#[inline]
fn segments_properly_cross(a0: Vec2, a1: Vec2, b0: Vec2, b1: Vec2) -> bool {
    let o1 = orient2d(a0, a1, b0);
    let o2 = orient2d(a0, a1, b1);
    if o1 == Sign::Zero || o2 == Sign::Zero || o1 == o2 {
        return false;
    }
    let o3 = orient2d(b0, b1, a0);
    let o4 = orient2d(b0, b1, a1);
    o3 != Sign::Zero && o4 != Sign::Zero && o3 != o4
}

/// Returns `Some(true)` if strictly inside, `Some(false)` if strictly outside, `None` if on boundary.
fn point_in_poly_shifted(p: Vec2, poly: &[Vec2], dx: f64, dy: f64) -> Option<bool> {
    let n = poly.len();
    if n < 3 {
        return Some(false);
    }
    let mut inside = false;
    for i in 0..n {
        let v0 = shift_pt(poly[i], dx, dy);
        let v1 = shift_pt(poly[(i + 1) % n], dx, dy);
        if point_on_segment_exact(v0, v1, p) {
            return None;
        }
        if (v0.y > p.y) != (v1.y > p.y) {
            let (lo, hi) = if v0.y < v1.y { (v0, v1) } else { (v1, v0) };
            if orient2d(lo, hi, p) == Sign::Positive {
                inside = !inside;
            }
        }
    }
    Some(inside)
}

pub(crate) fn polygons_overlap(poly_a: &[Vec2], ax: f64, ay: f64, poly_b: &[Vec2], bx: f64, by: f64) -> bool {
    let na = poly_a.len();
    let nb = poly_b.len();
    if na < 3 || nb < 3 {
        return false;
    }
    for i in 0..na {
        let a0 = shift_pt(poly_a[i], ax, ay);
        let a1 = shift_pt(poly_a[(i + 1) % na], ax, ay);
        let a_min_x = a0.x.min(a1.x);
        let a_max_x = a0.x.max(a1.x);
        let a_min_y = a0.y.min(a1.y);
        let a_max_y = a0.y.max(a1.y);
        for j in 0..nb {
            let b0 = shift_pt(poly_b[j], bx, by);
            let b1 = shift_pt(poly_b[(j + 1) % nb], bx, by);
            if b0.x.max(b1.x) < a_min_x || b0.x.min(b1.x) > a_max_x || b0.y.max(b1.y) < a_min_y || b0.y.min(b1.y) > a_max_y {
                continue;
            }
            if segments_properly_cross(a0, a1, b0, b1) {
                return true;
            }
        }
    }
    for &pt in poly_a {
        let p = shift_pt(pt, ax, ay);
        if point_in_poly_shifted(p, poly_b, bx, by) == Some(true) {
            return true;
        }
    }
    for &pt in poly_b {
        let p = shift_pt(pt, bx, by);
        if point_in_poly_shifted(p, poly_a, ax, ay) == Some(true) {
            return true;
        }
    }
    // Check edge midpoints to catch coincident or non-crossing overlapping polygons.
    let mut all_on_b = true;
    for i in 0..na {
        let a0 = shift_pt(poly_a[i], ax, ay);
        let a1 = shift_pt(poly_a[(i + 1) % na], ax, ay);
        let mid = Vec2::new(0.5 * (a0.x + a1.x), 0.5 * (a0.y + a1.y));
        match point_in_poly_shifted(mid, poly_b, bx, by) {
            Some(true) => return true,
            Some(false) => all_on_b = false,
            None => {}
        }
    }
    if all_on_b {
        return true;
    }
    let mut all_on_a = true;
    for j in 0..nb {
        let b0 = shift_pt(poly_b[j], bx, by);
        let b1 = shift_pt(poly_b[(j + 1) % nb], bx, by);
        let mid = Vec2::new(0.5 * (b0.x + b1.x), 0.5 * (b0.y + b1.y));
        match point_in_poly_shifted(mid, poly_a, ax, ay) {
            Some(true) => return true,
            Some(false) => all_on_a = false,
            None => {}
        }
    }
    all_on_a
}

#[inline]
fn point_to_segment_dist_sq(p: Vec2, a: Vec2, b: Vec2) -> f64 {
    let abx = b.x - a.x;
    let aby = b.y - a.y;
    let len_sq = abx * abx + aby * aby;
    if len_sq == 0.0 {
        let dx = p.x - a.x;
        let dy = p.y - a.y;
        return dx * dx + dy * dy;
    }
    let t = (((p.x - a.x) * abx + (p.y - a.y) * aby) / len_sq).clamp(0.0, 1.0);
    let qx = a.x + t * abx;
    let qy = a.y + t * aby;
    let dx = p.x - qx;
    let dy = p.y - qy;
    dx * dx + dy * dy
}

#[allow(clippy::too_many_arguments)]
fn polys_separated_by(poly_a: &[Vec2], ax: f64, ay: f64, poly_b: &[Vec2], bx: f64, by: f64, gap: f64, scale: f64) -> bool {
    let na = poly_a.len();
    let nb = poly_b.len();
    let gap_sq = gap * gap;
    for &pt in poly_a {
        let p = shift_pt(pt, ax, ay);
        for j in 0..nb {
            let b0 = shift_pt(poly_b[j], bx, by);
            let b1 = shift_pt(poly_b[(j + 1) % nb], bx, by);
            let d_sq = point_to_segment_dist_sq(p, b0, b1);
            if d_sq < gap_sq && !ge_within(libm::sqrt(d_sq), gap, scale) {
                return false;
            }
        }
    }
    for &pt in poly_b {
        let p = shift_pt(pt, bx, by);
        for i in 0..na {
            let a0 = shift_pt(poly_a[i], ax, ay);
            let a1 = shift_pt(poly_a[(i + 1) % na], ax, ay);
            let d_sq = point_to_segment_dist_sq(p, a0, a1);
            if d_sq < gap_sq && !ge_within(libm::sqrt(d_sq), gap, scale) {
                return false;
            }
        }
    }
    true
}

/// Returns `true` when `poly` lies strictly inside `window` (respecting exact circular windows).
pub(crate) fn poly_inside_window(poly: &[Vec2], window: &LocalWindow, scale: f64) -> bool {
    if poly.is_empty() {
        return false;
    }
    if let Some((center, radius)) = window.circle {
        return poly.iter().all(|v| le_within(libm::hypot(v.x - center.x, v.y - center.y), radius, scale));
    }
    let nw = window.poly.len();
    if nw < 3 {
        return false;
    }
    for &p in poly {
        if point_in_poly_shifted(p, &window.poly, 0.0, 0.0) != Some(true) {
            return false;
        }
    }
    let na = poly.len();
    for i in 0..na {
        let a0 = poly[i];
        let a1 = poly[(i + 1) % na];
        for j in 0..nw {
            let b0 = window.poly[j];
            let b1 = window.poly[(j + 1) % nw];
            if segments_properly_cross(a0, a1, b0, b1) {
                return false;
            }
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn window_contains(
    geometry: &BlockGeometry,
    nx0: f64,
    nx1: f64,
    ny0: f64,
    ny1: f64,
    ndx: f64,
    ndy: f64,
    window: &LocalWindow,
    wdx: f64,
    wdy: f64,
    gap: f64,
    scale: f64,
) -> bool {
    let wx0 = window.bounds.min_x + wdx;
    let wx1 = window.bounds.max_x + wdx;
    let wy0 = window.bounds.min_y + wdy;
    let wy1 = window.bounds.max_y + wdy;
    if !ge_within(nx0, wx0 + gap, scale)
        || !le_within(nx1, wx1 - gap, scale)
        || !ge_within(ny0, wy0 + gap, scale)
        || !le_within(ny1, wy1 - gap, scale)
    {
        return false;
    }

    if let Some((center, radius)) = window.circle {
        let cx = center.x + wdx;
        let cy = center.y + wdy;
        let limit = radius - gap;
        for poly_a in &geometry.outer_polys {
            for &pt in poly_a {
                let v = shift_pt(pt, ndx, ndy);
                if !le_within(libm::hypot(v.x - cx, v.y - cy), limit, scale) {
                    return false;
                }
            }
        }
        return true;
    }

    let nw = window.poly.len();
    for poly_a in &geometry.outer_polys {
        let na = poly_a.len();
        for &pt in poly_a {
            let p = shift_pt(pt, ndx, ndy);
            if point_in_poly_shifted(p, &window.poly, wdx, wdy) != Some(true) {
                return false;
            }
        }
        for i in 0..na {
            let a0 = shift_pt(poly_a[i], ndx, ndy);
            let a1 = shift_pt(poly_a[(i + 1) % na], ndx, ndy);
            for j in 0..nw {
                let b0 = shift_pt(window.poly[j], wdx, wdy);
                let b1 = shift_pt(window.poly[(j + 1) % nw], wdx, wdy);
                if segments_properly_cross(a0, a1, b0, b1) {
                    return false;
                }
            }
        }
        if gap > 0.0 && !polys_separated_by(poly_a, ndx, ndy, &window.poly, wdx, wdy, gap, scale) {
            return false;
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn edge_contact_length(edges_a: &[LocalEdge], ax: f64, ay: f64, edges_b: &[LocalEdge], bx: f64, by: f64, kerf: f64, scale: f64) -> f64 {
    let mut total = 0.0;
    for ea in edges_a {
        let a0 = shift_pt(ea.a, ax, ay);
        let a1 = shift_pt(ea.b, ax, ay);
        for eb in edges_b {
            if ea.normal.x * eb.normal.x + ea.normal.y * eb.normal.y > ANTIPARALLEL_COS {
                continue;
            }
            let b0 = shift_pt(eb.a, bx, by);
            let b1 = shift_pt(eb.b, bx, by);
            let dist0 = (a0.x - b0.x) * eb.normal.x + (a0.y - b0.y) * eb.normal.y;
            let dist1 = (a1.x - b0.x) * eb.normal.x + (a1.y - b0.y) * eb.normal.y;
            if !within_rounding(dist0 - kerf, scale) || !within_rounding(dist1 - kerf, scale) {
                continue;
            }
            let tx = -eb.normal.y;
            let ty = eb.normal.x;
            let b_t0 = b0.x * tx + b0.y * ty;
            let b_t1 = b1.x * tx + b1.y * ty;
            let a_t0 = a0.x * tx + a0.y * ty;
            let a_t1 = a1.x * tx + a1.y * ty;
            let lo = b_t0.min(b_t1).max(a_t0.min(a_t1));
            let hi = b_t0.max(b_t1).min(a_t0.max(a_t1));
            let overlap = hi - lo;
            if overlap > 0.0 && !within_rounding(overlap, scale) {
                total += overlap;
            }
        }
    }
    total
}

fn place_block(
    block: &Block,
    type_index: usize,
    orientation_index: usize,
    geometry: &BlockGeometry,
    orientation: Pose,
    xy: (f64, f64),
    sheet: &mut SheetBuilder,
) {
    let (x, y) = xy;
    let dx = x - geometry.bounds.min_x;
    let dy = y - geometry.bounds.min_y;
    let placement = Pose { offset: Vec2::new(dx, dy), angle_deg: orientation.angle_deg, mirror: orientation.mirror };
    let start = sheet.nest.parts.len();
    for &local_pose in &block.local_poses {
        sheet.nest.parts.push(PlacedPart { part: block.part, pose: Pose::compose(&placement, &local_pose) });
    }
    for bridge in &block.local_bridges {
        sheet.nest.bridges.push(Bridge {
            from: placement.apply_point(bridge.from),
            to: placement.apply_point(bridge.to),
            parts: bridge.parts.iter().map(|&index| start + index).collect(),
        });
    }
    let x1 = x + geometry.bounds.width();
    let y1 = y + geometry.bounds.height();
    sheet.max_x = sheet.max_x.max(x1);
    sheet.max_y = sheet.max_y.max(y1);
    sheet.placed.push(PlacedRef { type_index, orientation_index, x0: x, x1, y0: y, y1, dx, dy, is_rect: geometry.is_rect });
}

fn compare_results(a: &NestResult, b: &NestResult) -> Ordering {
    let sheets = a.sheets.len().cmp(&b.sheets.len());
    if sheets != Ordering::Equal {
        return sheets;
    }
    for (sheet_a, sheet_b) in a.sheets.iter().zip(&b.sheets) {
        let parts = compare_parts(&sheet_a.parts, &sheet_b.parts);
        if parts != Ordering::Equal {
            return parts;
        }
        let bridges = compare_bridges(&sheet_a.bridges, &sheet_b.bridges);
        if bridges != Ordering::Equal {
            return bridges;
        }
    }
    Ordering::Equal
}

fn compare_parts(a: &[PlacedPart], b: &[PlacedPart]) -> Ordering {
    let key = |part: &PlacedPart| (part.part, part.pose.offset.x, part.pose.offset.y, part.pose.angle_deg, part.pose.mirror);
    let mut a_sorted: Vec<_> = a.iter().map(key).collect();
    let mut b_sorted: Vec<_> = b.iter().map(key).collect();
    let cmp_part = |left: &(usize, f64, f64, f64, bool), right: &(usize, f64, f64, f64, bool)| {
        left.0
            .cmp(&right.0)
            .then_with(|| left.1.total_cmp(&right.1))
            .then_with(|| left.2.total_cmp(&right.2))
            .then_with(|| left.3.total_cmp(&right.3))
            .then_with(|| left.4.cmp(&right.4))
    };
    a_sorted.sort_by(cmp_part);
    b_sorted.sort_by(cmp_part);
    for (left, right) in a_sorted.iter().zip(&b_sorted) {
        let ord = cmp_part(left, right);
        if ord != Ordering::Equal {
            return ord;
        }
    }
    a_sorted.len().cmp(&b_sorted.len())
}

fn compare_bridges(a: &[Bridge], b: &[Bridge]) -> Ordering {
    let key = |bridge: &Bridge| (bridge.from.x, bridge.from.y, bridge.to.x, bridge.to.y, bridge.parts.clone());
    let mut a_sorted: Vec<_> = a.iter().map(key).collect();
    let mut b_sorted: Vec<_> = b.iter().map(key).collect();
    let cmp_bridge = |left: &(f64, f64, f64, f64, Vec<usize>), right: &(f64, f64, f64, f64, Vec<usize>)| {
        left.0
            .total_cmp(&right.0)
            .then_with(|| left.1.total_cmp(&right.1))
            .then_with(|| left.2.total_cmp(&right.2))
            .then_with(|| left.3.total_cmp(&right.3))
            .then_with(|| left.4.cmp(&right.4))
    };
    a_sorted.sort_by(cmp_bridge);
    b_sorted.sort_by(cmp_bridge);
    for (left, right) in a_sorted.iter().zip(&b_sorted) {
        let ord = cmp_bridge(left, right);
        if ord != Ordering::Equal {
            return ord;
        }
    }
    a_sorted.len().cmp(&b_sorted.len())
}
