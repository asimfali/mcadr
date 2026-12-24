//! Nesting of blocks on sheets: bottom-left placement with shared-cut priority, block ordering and
//! orientation variants, parallel evaluation and deterministic selection of the best result.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use mcadr_math::{Vec2, within_rounding};
use mcadr_ops::FlatPiece;
use rayon::prelude::*;

use crate::cassette::max_cassette;
use crate::geom::{PlacedBlank, blank_net_area};
use crate::report::layout_insertions;
use crate::{Bridge, FillMode, NestProfile, PartBlank, Pose, common_cuts};
use crate::{RotationMode, RotationProfile, build_cassettes};

/// A copy of a part placed on a sheet.
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedPart {
    /// The index of the part in the input `parts`.
    pub part: usize,
    /// The pose of the blank on the sheet (sheet-local coordinates, millimetres).
    pub pose: Pose,
}

/// The parts and bridges placed on one sheet.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct SheetNest {
    /// The placed copies of the sheet (for a cassette, all of its copies in a row).
    pub parts: Vec<PlacedPart>,
    /// Cassette bridges in sheet coordinates; `parts` are indices into `self.parts` of this sheet.
    pub bridges: Vec<Bridge>,
}

/// The result of nesting one pair (material, thickness).
#[derive(Clone, Debug, PartialEq, Default)]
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
    let mut total_copies = 0u64;
    for (index, part) in parts.iter().enumerate() {
        part.validate()?;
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
        types.push(BlockType { orientations, geometries, min_height, min_width });
    }
    let type_index_of = type_index;
    let block_types: Vec<usize> = blocks
        .iter()
        .map(|block| type_index_of.get(&block.key).copied().ok_or_else(|| "internal error: unknown block type".to_string()))
        .collect::<Result<_, _>>()?;

    let orientation_specs = orientation_specs(&types);
    let mut specs = Vec::new();
    for strategy in 0..3 {
        for orientations in &orientation_specs {
            specs.push(Spec { strategy, orientations: orientations.clone() });
        }
    }

    let evaluated: Vec<Result<Variant, String>> =
        specs.par_iter().enumerate().map(|(_, spec)| evaluate(spec, &blocks, &block_types, &types, parts, profile, inner, scale)).collect();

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
    best.map(|variant| variant.result).ok_or_else(|| "no nesting variant was evaluated".into())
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
    fn width(&self) -> f64 {
        self.max_x - self.min_x
    }

    fn height(&self) -> f64 {
        self.max_y - self.min_y
    }

    fn area(&self) -> f64 {
        self.width() * self.height()
    }

    fn max_side(&self) -> f64 {
        self.width().max(self.height())
    }

    fn shifted(&self, dx: f64, dy: f64) -> Self {
        Self { min_x: self.min_x + dx, max_x: self.max_x + dx, min_y: self.min_y + dy, max_y: self.max_y + dy }
    }
}

#[derive(Clone, Debug, Default)]
struct Sides {
    left: Vec<(f64, f64)>,
    right: Vec<(f64, f64)>,
    bottom: Vec<(f64, f64)>,
    top: Vec<(f64, f64)>,
}

#[derive(Clone, Debug)]
struct BlockGeometry {
    bounds: Bounds,
    sides: Sides,
    windows: Vec<Bounds>,
}

struct BlockType {
    orientations: Vec<Pose>,
    geometries: Vec<BlockGeometry>,
    min_height: usize,
    min_width: usize,
}

fn block_geometry(part: &PartBlank, local_poses: &[Pose], orientation: &Pose, gap: f64) -> Result<BlockGeometry, String> {
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut lines = Vec::new();
    let mut windows = Vec::new();
    for local_pose in local_poses {
        let pose = Pose::compose(orientation, local_pose);
        for piece in &part.outer {
            let piece = pose.apply_piece(piece);
            if let FlatPiece::Line(a, b) = piece {
                lines.push((a, b));
            }
            for point in piece.key_points() {
                min_x = min_x.min(point.x);
                max_x = max_x.max(point.x);
                min_y = min_y.min(point.y);
                max_y = max_y.max(point.y);
            }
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
    for (a, b) in lines {
        let y_lo = a.y.min(b.y);
        let y_hi = a.y.max(b.y);
        let x_lo = a.x.min(b.x);
        let x_hi = a.x.max(b.x);
        let on_left = near(a.x, min_x) && near(b.x, min_x) && y_hi > y_lo;
        let on_right = near(a.x, max_x) && near(b.x, max_x) && y_hi > y_lo;
        let on_bottom = near(a.y, min_y) && near(b.y, min_y) && x_hi > x_lo;
        let on_top = near(a.y, max_y) && near(b.y, max_y) && x_hi > x_lo;
        if on_left {
            sides.left.push((y_lo, y_hi));
        }
        if on_right {
            sides.right.push((y_lo, y_hi));
        }
        if on_bottom {
            sides.bottom.push((x_lo, x_hi));
        }
        if on_top {
            sides.top.push((x_lo, x_hi));
        }
    }
    for intervals in [&mut sides.left, &mut sides.right, &mut sides.bottom, &mut sides.top] {
        merge_intervals(intervals, scale);
    }
    Ok(BlockGeometry { bounds, sides, windows })
}

#[derive(Clone, Copy)]
struct WindowEdge {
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

fn circle_window(center: Vec2, radius: f64, gap: f64) -> Option<Bounds> {
    let available = radius - gap;
    let scale = 1.0f64.max(center.x.abs()).max(center.y.abs()).max(radius.abs());
    if available <= 0.0 || within_rounding(available, scale) {
        return None;
    }
    let half = available / libm::sqrt(2.0);
    Some(Bounds { min_x: center.x - half, max_x: center.x + half, min_y: center.y - half, max_y: center.y + half })
}

fn inner_windows(pieces: &[FlatPiece], pose: &Pose, gap: f64) -> Vec<Bounds> {
    let mut windows = Vec::new();
    let mut edges = Vec::new();
    for piece in pieces {
        match pose.apply_piece(piece) {
            FlatPiece::Line(a, b) => edges.push(WindowEdge { start: a, end: b, arc: None }),
            FlatPiece::Arc { center, radius, start, end } => {
                edges.push(WindowEdge { start: arc_point(center, radius, start), end: arc_point(center, radius, end), arc: Some((center, radius)) });
            }
            FlatPiece::Circle { center, radius } => {
                if let Some(window) = circle_window(center, radius, gap) {
                    windows.push(window);
                }
            }
            FlatPiece::Polyline(points) => {
                for pair in points.windows(2) {
                    edges.push(WindowEdge { start: pair[0], end: pair[1], arc: None });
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
        let mut chain = vec![first];
        let mut end_point = edges[first].end;
        loop {
            if point_near(end_point, start_point) {
                if let Some(window) = chain_window(&edges, &chain, gap) {
                    windows.push(window);
                }
                break;
            }
            let next = (0..edges.len()).find(|&index| !used[index] && point_near(edges[index].start, end_point));
            let Some(next) = next else {
                break;
            };
            used[next] = true;
            chain.push(next);
            end_point = edges[next].end;
        }
    }
    windows
}

fn chain_window(edges: &[WindowEdge], chain: &[usize], gap: f64) -> Option<Bounds> {
    if chain.is_empty() {
        return None;
    }
    if let Some((center, radius)) = common_arc(edges, chain) {
        return circle_window(center, radius, gap);
    }
    let mut points = Vec::with_capacity(chain.len());
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for &index in chain {
        let edge = &edges[index];
        if edge.arc.is_some() {
            return None;
        }
        let scale = 1.0f64.max(edge.start.x.abs()).max(edge.start.y.abs()).max(edge.end.x.abs()).max(edge.end.y.abs());
        let dx = edge.end.x - edge.start.x;
        let dy = edge.end.y - edge.start.y;
        if !within_rounding(dx, scale) && !within_rounding(dy, scale) {
            return None;
        }
        points.push(edge.start);
        for point in [edge.start, edge.end] {
            min_x = min_x.min(point.x);
            max_x = max_x.max(point.x);
            min_y = min_y.min(point.y);
            max_y = max_y.max(point.y);
        }
    }
    if points.len() < 3 {
        return None;
    }
    let mut twice_area = 0.0;
    for index in 0..points.len() {
        let a = points[index];
        let b = points[(index + 1) % points.len()];
        twice_area += a.x * b.y - b.x * a.y;
    }
    let area = 0.5 * twice_area.abs();
    let width = max_x - min_x;
    let height = max_y - min_y;
    let bbox_area = width * height;
    let area_scale = 1.0f64.max(bbox_area);
    if !within_rounding(area - bbox_area, area_scale) {
        return None;
    }
    let x0 = min_x + gap;
    let x1 = max_x - gap;
    let y0 = min_y + gap;
    let y1 = max_y - gap;
    let inset_scale = 1.0f64.max(min_x.abs()).max(max_x.abs()).max(min_y.abs()).max(max_y.abs());
    let inset_w = x1 - x0;
    let inset_h = y1 - y0;
    if !inset_w.is_finite()
        || !inset_h.is_finite()
        || inset_w <= 0.0
        || inset_h <= 0.0
        || within_rounding(inset_w, inset_scale)
        || within_rounding(inset_h, inset_scale)
    {
        return None;
    }
    Some(Bounds { min_x: x0, max_x: x1, min_y: y0, max_y: y1 })
}

fn common_arc(edges: &[WindowEdge], chain: &[usize]) -> Option<(Vec2, f64)> {
    let first = edges[*chain.first()?].arc?;
    for &index in &chain[1..] {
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

fn le_within(value: f64, limit: f64, scale: f64) -> bool {
    value <= limit || within_rounding(value - limit, scale)
}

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

fn orientation_specs(types: &[BlockType]) -> Vec<Vec<usize>> {
    let count = types.len();
    let natural = vec![0usize; count];
    let mut unique = BTreeSet::new();
    unique.insert(natural.clone());
    for (index, block_type) in types.iter().enumerate() {
        for orientation in 1..block_type.orientations.len() {
            let mut spec = natural.clone();
            spec[index] = orientation;
            unique.insert(spec);
        }
    }
    unique.insert(types.iter().map(|block_type| block_type.min_height).collect());
    unique.insert(types.iter().map(|block_type| block_type.min_width).collect());
    unique.into_iter().collect()
}

#[derive(Clone, Debug)]
struct Spec {
    strategy: u8,
    orientations: Vec<usize>,
}

struct Variant {
    result: NestResult,
    cost: f64,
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
    let geometry_of = |block_index: usize| -> &BlockGeometry {
        let type_index = block_types[block_index];
        &types[type_index].geometries[spec.orientations[type_index]]
    };
    let mut order: Vec<usize> = (0..blocks.len()).collect();
    match spec.strategy {
        0 => order.sort_by(|&a, &b| {
            let (ga, gb) = (geometry_of(a), geometry_of(b));
            gb.bounds
                .area()
                .total_cmp(&ga.bounds.area())
                .then_with(|| gb.bounds.max_side().total_cmp(&ga.bounds.max_side()))
                .then_with(|| block_order_key(&blocks[a]).cmp(&block_order_key(&blocks[b])))
        }),
        1 => order.sort_by(|&a, &b| {
            let (ga, gb) = (geometry_of(a), geometry_of(b));
            gb.bounds
                .max_side()
                .total_cmp(&ga.bounds.max_side())
                .then_with(|| gb.bounds.area().total_cmp(&ga.bounds.area()))
                .then_with(|| block_order_key(&blocks[a]).cmp(&block_order_key(&blocks[b])))
        }),
        _ => order.sort_by_key(|&index| block_order_key(&blocks[index])),
    }

    let mut result = NestResult::default();
    let mut sheet = SheetBuilder::default();
    for block_index in order {
        let block = &blocks[block_index];
        let type_index = block_types[block_index];
        let block_type = &types[type_index];
        let orientation_index = spec.orientations[type_index];
        let orientation = block_type.orientations[orientation_index];
        let geometry = &block_type.geometries[orientation_index];

        let placement_xy = match find_best_position(geometry, &sheet, inner, profile, scale) {
            Some((_, x, y)) => (x, y),
            None => {
                if sheet.placed.is_empty() {
                    return Err(format!("part `{}`: block does not fit on the sheet", parts[block.part].id));
                }
                if let Some(finished) = sheet.finish() {
                    result.sheets.push(finished);
                }
                sheet = SheetBuilder::default();
                let Some((_, x, y)) = find_best_position(geometry, &sheet, inner, profile, scale) else {
                    return Err(format!("part `{}`: block does not fit on the sheet", parts[block.part].id));
                };
                (x, y)
            }
        };
        place_block(block, geometry, orientation, placement_xy, &mut sheet);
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
    let cost = profile.weights.sheet_area * result.sheets.len() as f64 * (profile.sheet.width * profile.sheet.height)
        + profile.weights.insertions * total_insertions as f64
        - profile.weights.cut_length * common_len;
    Ok(Variant { result, cost })
}

fn position_better(contact: f64, x: f64, y: f64, best: (f64, f64, f64)) -> bool {
    let (best_contact, best_x, best_y) = best;
    contact.total_cmp(&best_contact) == Ordering::Greater
        || (contact.total_cmp(&best_contact) == Ordering::Equal
            && (y.total_cmp(&best_y) == Ordering::Less || (y.total_cmp(&best_y) == Ordering::Equal && x.total_cmp(&best_x) == Ordering::Less)))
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
                blocks.push(Block {
                    part: part_index,
                    key: (part_index, cassette.poses.len()),
                    local_poses: cassette.poses,
                    local_bridges: cassette.bridges,
                    seq: blocks.len(),
                });
                types.push(BlockType { orientations, geometries, min_height, min_width });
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
        types.push(BlockType { orientations, geometries, min_height, min_width });
    }
    if types.is_empty() {
        return Err("no part fits the sheet".into());
    }

    let orientation_specs = orientation_specs(&types);
    let mut candidates = Vec::new();
    for (type_index, block_type) in types.iter().enumerate() {
        for orientation_index in 0..block_type.orientations.len() {
            candidates.push(FillCandidate::Solo { type_index, orientation_index });
        }
    }
    for strategy in 0..3 {
        for orientations in &orientation_specs {
            candidates.push(FillCandidate::Mixed { strategy, orientations: orientations.clone() });
        }
    }

    let evaluated: Vec<Result<Variant, String>> = candidates
        .par_iter()
        .enumerate()
        .map(|(_, candidate)| match candidate {
            FillCandidate::Solo { type_index, orientation_index } => {
                let sheet = fill_solo_block(&blocks[*type_index], &types[*type_index], *orientation_index, inner, profile, scale, parts)?;
                evaluate_fill_sheet(sheet, &net_areas, parts, profile)
            }
            FillCandidate::Mixed { strategy, orientations } => {
                let sheet = fill_mixed(&blocks, &types, *strategy, orientations, inner, profile, scale)?;
                evaluate_fill_sheet(sheet, &net_areas, parts, profile)
            }
        })
        .collect();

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
    best.map(|variant| variant.result).ok_or_else(|| "no fill candidate was evaluated".into())
}

enum FillCandidate {
    Solo { type_index: usize, orientation_index: usize },
    Mixed { strategy: u8, orientations: Vec<usize> },
}

fn fill_solo_block(
    block: &Block,
    block_type: &BlockType,
    orientation_index: usize,
    inner: InnerSheet,
    profile: &NestProfile,
    scale: f64,
    parts: &[PartBlank],
) -> Result<SheetNest, String> {
    let orientation = block_type.orientations[orientation_index];
    let geometry = &block_type.geometries[orientation_index];
    let mut sheet = SheetBuilder::default();
    while let Some((_, x, y)) = find_best_position(geometry, &sheet, inner, profile, scale) {
        place_block(block, geometry, orientation, (x, y), &mut sheet);
    }
    sheet.finish().ok_or_else(|| format!("part `{}`: block does not fit on the sheet", parts[block.part].id))
}

fn fill_mixed(
    blocks: &[Block],
    types: &[BlockType],
    strategy: u8,
    orientations: &[usize],
    inner: InnerSheet,
    profile: &NestProfile,
    scale: f64,
) -> Result<SheetNest, String> {
    let geometry_of = |type_index: usize| -> &BlockGeometry { &types[type_index].geometries[orientations[type_index]] };
    let mut order: Vec<usize> = (0..types.len()).collect();
    match strategy {
        0 => order.sort_by(|&a, &b| {
            let (ga, gb) = (geometry_of(a), geometry_of(b));
            gb.bounds
                .area()
                .total_cmp(&ga.bounds.area())
                .then_with(|| gb.bounds.max_side().total_cmp(&ga.bounds.max_side()))
                .then_with(|| block_order_key(&blocks[a]).cmp(&block_order_key(&blocks[b])))
        }),
        1 => order.sort_by(|&a, &b| {
            let (ga, gb) = (geometry_of(a), geometry_of(b));
            gb.bounds
                .max_side()
                .total_cmp(&ga.bounds.max_side())
                .then_with(|| gb.bounds.area().total_cmp(&ga.bounds.area()))
                .then_with(|| block_order_key(&blocks[a]).cmp(&block_order_key(&blocks[b])))
        }),
        _ => order.sort_by_key(|&index| block_order_key(&blocks[index])),
    }

    let mut sheet = SheetBuilder::default();
    loop {
        let mut chosen: Option<(usize, f64, f64, f64)> = None;
        for &type_index in &order {
            let orientation_index = orientations[type_index];
            let geometry = &types[type_index].geometries[orientation_index];
            let Some((contact, x, y)) = find_best_position(geometry, &sheet, inner, profile, scale) else {
                continue;
            };
            let replace = match chosen {
                None => true,
                Some((_, best_contact, best_x, best_y)) => position_better(contact, x, y, (best_contact, best_x, best_y)),
            };
            if replace {
                chosen = Some((type_index, contact, x, y));
            }
        }
        let Some((type_index, _, x, y)) = chosen else {
            break;
        };
        let orientation_index = orientations[type_index];
        let orientation = types[type_index].orientations[orientation_index];
        let geometry = &types[type_index].geometries[orientation_index];
        place_block(&blocks[type_index], geometry, orientation, (x, y), &mut sheet);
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

#[derive(Clone, Debug)]
struct PackedRect {
    x0: f64,
    x1: f64,
    y0: f64,
    y1: f64,
    sides: Sides,
    windows: Vec<Bounds>,
}

fn new_rect(geometry: &BlockGeometry, x: f64, y: f64) -> PackedRect {
    let width = geometry.bounds.width();
    let height = geometry.bounds.height();
    let dx = x - geometry.bounds.min_x;
    let dy = y - geometry.bounds.min_y;
    let shift_y = |intervals: &[(f64, f64)]| -> Vec<(f64, f64)> { intervals.iter().map(|&(lo, hi)| (lo + dy, hi + dy)).collect() };
    let shift_x = |intervals: &[(f64, f64)]| -> Vec<(f64, f64)> { intervals.iter().map(|&(lo, hi)| (lo + dx, hi + dx)).collect() };
    PackedRect {
        x0: x,
        x1: x + width,
        y0: y,
        y1: y + height,
        sides: Sides {
            left: shift_y(&geometry.sides.left),
            right: shift_y(&geometry.sides.right),
            bottom: shift_x(&geometry.sides.bottom),
            top: shift_x(&geometry.sides.top),
        },
        windows: geometry.windows.iter().map(|window| window.shifted(dx, dy)).collect(),
    }
}

#[derive(Default)]
struct SheetBuilder {
    placed: Vec<PackedRect>,
    nest: SheetNest,
}

impl SheetBuilder {
    fn finish(self) -> Option<SheetNest> {
        (!self.nest.parts.is_empty()).then_some(self.nest)
    }
}

fn unique_separations(profile: &NestProfile) -> Vec<f64> {
    let mut seps = vec![profile.kerf, profile.gap];
    seps.sort_by(f64::total_cmp);
    seps.dedup_by(|a, b| a == b);
    seps
}

fn candidate_positions(placed: &[PackedRect], inner: InnerSheet, profile: &NestProfile) -> Vec<(f64, f64)> {
    let seps = unique_separations(profile);
    let window_count: usize = placed.iter().map(|rect| rect.windows.len()).sum();
    let mut candidates = Vec::with_capacity(1 + placed.len() * seps.len() * 4 + window_count);
    candidates.push((inner.x0, inner.y0));
    for rect in placed {
        for &sep in &seps {
            candidates.push((rect.x1 + sep, rect.y0));
            candidates.push((rect.x0, rect.y1 + sep));
            candidates.push((rect.x1 + sep, inner.y0));
            candidates.push((inner.x0, rect.y1 + sep));
        }
        for window in &rect.windows {
            candidates.push((window.min_x, window.min_y));
        }
    }
    candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    candidates.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
    candidates
}

fn find_best_position(
    geometry: &BlockGeometry,
    sheet: &SheetBuilder,
    inner: InnerSheet,
    profile: &NestProfile,
    scale: f64,
) -> Option<(f64, f64, f64)> {
    let candidates = candidate_positions(&sheet.placed, inner, profile);
    let mut best: Option<(f64, f64, f64)> = None;
    for (x, y) in candidates {
        let new = new_rect(geometry, x, y);
        let Some(contact) = check_position(&new, &sheet.placed, inner, profile, scale) else {
            continue;
        };
        let replace = match best {
            None => true,
            Some((best_contact, best_x, best_y)) => position_better(contact, x, y, (best_contact, best_x, best_y)),
        };
        if replace {
            best = Some((contact, x, y));
        }
    }
    best
}

fn bbox_inside(rect: &PackedRect, window: &Bounds, scale: f64) -> bool {
    ge_within(rect.x0, window.min_x, scale)
        && le_within(rect.x1, window.max_x, scale)
        && ge_within(rect.y0, window.min_y, scale)
        && le_within(rect.y1, window.max_y, scale)
}

/// Returns the shared-cut contact length of `new` with the placed blocks if the position is valid.
fn check_position(new: &PackedRect, placed: &[PackedRect], inner: InnerSheet, profile: &NestProfile, scale: f64) -> Option<f64> {
    if !ge_within(new.x0, inner.x0, scale)
        || !le_within(new.x1, inner.x1, scale)
        || !ge_within(new.y0, inner.y0, scale)
        || !le_within(new.y1, inner.y1, scale)
    {
        return None;
    }
    let kerf = profile.kerf;
    let gap = profile.gap;
    let mut contact = 0.0;
    for rect in placed {
        if rect.windows.iter().any(|window| bbox_inside(new, window, scale)) {
            continue;
        }
        let dx = (new.x0 - rect.x1).max(rect.x0 - new.x1);
        let dy = (new.y0 - rect.y1).max(rect.y0 - new.y1);
        if dx < 0.0 && dy < 0.0 {
            return None;
        }
        if dx >= 0.0 && dy < 0.0 {
            let overlap =
                if new.x0 >= rect.x1 { overlap_len(&new.sides.left, &rect.sides.right) } else { overlap_len(&new.sides.right, &rect.sides.left) };
            if within_rounding(dx - kerf, scale) && overlap > 0.0 {
                contact += overlap;
            } else if !ge_within(dx, gap, scale) {
                return None;
            }
        } else if dy >= 0.0 && dx < 0.0 {
            let overlap =
                if new.y0 >= rect.y1 { overlap_len(&new.sides.bottom, &rect.sides.top) } else { overlap_len(&new.sides.top, &rect.sides.bottom) };
            if within_rounding(dy - kerf, scale) && overlap > 0.0 {
                contact += overlap;
            } else if !ge_within(dy, gap, scale) {
                return None;
            }
        } else if !ge_within(dx, gap, scale) && !ge_within(dy, gap, scale) {
            return None;
        }
    }
    Some(contact)
}

fn overlap_len(a: &[(f64, f64)], b: &[(f64, f64)]) -> f64 {
    let mut total = 0.0;
    for &(a_lo, a_hi) in a {
        for &(b_lo, b_hi) in b {
            let lo = a_lo.max(b_lo);
            let hi = a_hi.min(b_hi);
            if hi > lo {
                total += hi - lo;
            }
        }
    }
    total
}

fn place_block(block: &Block, geometry: &BlockGeometry, orientation: Pose, xy: (f64, f64), sheet: &mut SheetBuilder) {
    let (x, y) = xy;
    let placement = Pose {
        offset: Vec2::new(x - geometry.bounds.min_x, y - geometry.bounds.min_y),
        angle_deg: orientation.angle_deg,
        mirror: orientation.mirror,
    };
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
    sheet.placed.push(new_rect(geometry, x, y));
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
