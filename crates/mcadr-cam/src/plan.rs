//! Nesting-to-CAM planner: converts `mcadr-nest` sheets into a deterministic `CamProgram`,
//! including smart lead-in placement/shortening, incremental safe common cutting, auto tip-up
//! micro-joints and safe rapid routing.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::TAU;

use mcadr_math::{Sign, Vec2, orient2d};
use mcadr_nest::{Bridge, PartBlank, Pose, SheetNest};
use mcadr_ops::FlatPiece;
use rayon::prelude::*;

use crate::common_cut::{CommonCutPlan, build_common_cut_plan};
use crate::error::CamError;
use crate::ir::{
    BBox2, CamProgram, CamSheet, ContourClass, CutGeometry, CutOp, CutSegment, KerfSide, Lead, LeadKind, MicroJoint, PartBlock, arc_sweep,
};
use crate::profile::{MachineProfile, MaterialTech};
use crate::rapids::plan_sheet_rapids;

/// Tolerance for connecting consecutive curve endpoints into a loop or open chain (millimetres).
const LOOP_CONNECT_TOL: f64 = 1e-3;
/// Minimum segment length to avoid degenerate zero-length moves (millimetres).
const MIN_SEG_LEN: f64 = 1e-5;

/// Input to the CAM planner.
pub struct PlanInput<'a> {
    pub program_name: &'a str,
    pub parts: &'a [PartBlank],
    pub sheets: &'a [SheetNest],
    pub sheet_width: f64,
    pub sheet_height: f64,
    pub material: &'a str,
    pub thickness: f64,
    pub source_hashes: BTreeMap<String, String>,
}

/// Plans a complete, deterministic `CamProgram` from nested sheets and a machine profile.
pub fn plan_program(input: &PlanInput<'_>, profile: &MachineProfile) -> Result<CamProgram, CamError> {
    if input.program_name.trim().is_empty() {
        return Err(CamError::InvalidInput("program_name must not be empty".into()));
    }
    if input.sheets.is_empty() {
        return Err(CamError::InvalidInput("sheets must not be empty".into()));
    }
    if !input.sheet_width.is_finite() || input.sheet_width <= 0.0 || !input.sheet_height.is_finite() || input.sheet_height <= 0.0 {
        return Err(CamError::InvalidInput("sheet dimensions must be finite and > 0".into()));
    }
    profile.validate()?;
    let tech = profile.find_material(input.material, input.thickness)?;

    // Plan sheets in parallel into an indexed Vec to preserve strict determinism (C4).
    let planned_sheets: Vec<Result<CamSheet, CamError>> =
        input.sheets.par_iter().enumerate().map(|(sheet_index, sheet)| plan_single_sheet(sheet_index, sheet, input, profile, tech)).collect();

    let mut sheets = Vec::with_capacity(planned_sheets.len());
    for sheet in planned_sheets {
        sheets.push(sheet?);
    }

    let mut program = CamProgram {
        program_name: input.program_name.to_string(),
        machine_id: profile.id.clone(),
        material: input.material.to_string(),
        thickness: input.thickness,
        source_hashes: input.source_hashes.clone(),
        sheets,
        content_hash: String::new(),
    };
    program.seal_hash();
    Ok(program)
}

struct PlannedPartTmp {
    placed_index: usize,
    part_id: String,
    centroid: Vec2,
    cluster_id: Option<u32>,
    ops: Vec<CutOp>,
    bbox: BBox2,
}

struct SheetPlanCtx<'a> {
    all_outer_edges: &'a [Vec<(Vec2, Vec2)>],
    cc_plan: &'a CommonCutPlan,
    input: &'a PlanInput<'a>,
    profile: &'a MachineProfile,
    tech: &'a MaterialTech,
}

fn plan_single_sheet(
    sheet_index: usize,
    sheet: &SheetNest,
    input: &PlanInput<'_>,
    profile: &MachineProfile,
    tech: &MaterialTech,
) -> Result<CamSheet, CamError> {
    if sheet.parts.is_empty() {
        return Err(CamError::InvalidInput(format!("sheet {sheet_index} has no placed parts")));
    }

    // Build incremental safe common-cut plan (tile-by-tile from free edge, thermally bounded clusters).
    let cc_plan = build_common_cut_plan(sheet, input.parts, tech.kerf_width, &profile.common_cut)?;

    // Pre-collect outer straight edges of all placed parts so outer lead-ins avoid neighbors.
    let all_outer_edges: Vec<Vec<(Vec2, Vec2)>> = sheet
        .parts
        .iter()
        .map(|placed| {
            input
                .parts
                .get(placed.part)
                .map(|blank| {
                    blank
                        .outer
                        .iter()
                        .filter_map(|p| match placed.pose.apply_piece(p) {
                            FlatPiece::Line(a, b) => Some((a, b)),
                            _ => None,
                        })
                        .collect()
                })
                .unwrap_or_default()
        })
        .collect();
    let ctx = SheetPlanCtx { all_outer_edges: &all_outer_edges, cc_plan: &cc_plan, input, profile, tech };

    let mut by_placed_index: BTreeMap<usize, PlannedPartTmp> = BTreeMap::new();
    for (placed_index, placed) in sheet.parts.iter().enumerate() {
        let blank = input
            .parts
            .get(placed.part)
            .ok_or_else(|| CamError::InvalidInput(format!("sheet {sheet_index}: placed part index {} out of range", placed.part)))?;
        let part_bridges: Vec<&Bridge> = sheet.bridges.iter().filter(|b| b.parts.contains(&placed_index)).collect();
        let tmp = plan_placed_part(placed_index, blank, &placed.pose, &part_bridges, &ctx)?;
        by_placed_index.insert(placed_index, tmp);
    }

    // Emit clustered parts first in their deterministic free-edge frontier order, then standalone
    // parts in nearest-neighbor order.
    let mut ordered: Vec<PlannedPartTmp> = Vec::with_capacity(sheet.parts.len());
    let mut emitted: BTreeSet<usize> = BTreeSet::new();
    for cluster in &cc_plan.cluster_order {
        for &placed_idx in cluster {
            if let Some(item) = by_placed_index.remove(&placed_idx) {
                emitted.insert(placed_idx);
                ordered.push(item);
            }
        }
    }
    let standalone: Vec<PlannedPartTmp> = by_placed_index.into_values().collect();
    ordered.extend(order_parts_nearest(standalone));

    let mut used_bbox = BBox2::empty();
    let mut blocks = Vec::with_capacity(ordered.len());
    for (idx, item) in ordered.into_iter().enumerate() {
        include_bbox(&mut used_bbox, item.bbox);
        blocks.push(PartBlock {
            seq_no: (idx + 1) as u32,
            part_id: item.part_id,
            instance_index: item.placed_index,
            common_cut_cluster_id: item.cluster_id,
            ops: item.ops,
        });
    }

    let rapids = plan_sheet_rapids(&blocks);

    Ok(CamSheet {
        sheet_index,
        width: input.sheet_width,
        height: input.sheet_height,
        thickness: input.thickness,
        used_bbox,
        plan_count: 1,
        blocks,
        rapids,
    })
}

fn order_parts_nearest(mut parts: Vec<PlannedPartTmp>) -> Vec<PlannedPartTmp> {
    let mut ordered = Vec::with_capacity(parts.len());
    let mut cursor = Vec2::new(0.0, 0.0);
    while !parts.is_empty() {
        let mut best_idx = 0usize;
        for i in 1..parts.len() {
            if cmp_candidate(&parts[i], &parts[best_idx], cursor) == Ordering::Less {
                best_idx = i;
            }
        }
        let chosen = parts.swap_remove(best_idx);
        cursor = chosen.centroid;
        ordered.push(chosen);
    }
    ordered
}

fn cmp_candidate(a: &PlannedPartTmp, b: &PlannedPartTmp, cursor: Vec2) -> Ordering {
    let da = dist_sq(cursor, a.centroid);
    let db = dist_sq(cursor, b.centroid);
    da.total_cmp(&db)
        .then_with(|| a.centroid.x.total_cmp(&b.centroid.x))
        .then_with(|| a.centroid.y.total_cmp(&b.centroid.y))
        .then_with(|| a.part_id.cmp(&b.part_id))
        .then_with(|| a.placed_index.cmp(&b.placed_index))
}

fn plan_placed_part(
    placed_index: usize,
    blank: &PartBlank,
    pose: &Pose,
    bridges: &[&Bridge],
    ctx: &SheetPlanCtx<'_>,
) -> Result<PlannedPartTmp, CamError> {
    let inner_pieces: Vec<FlatPiece> = blank.inner.iter().map(|p| pose.apply_piece(p)).collect();
    let inner_loops = if inner_pieces.is_empty() { Vec::new() } else { build_geometries(&inner_pieces, &blank.id)? };

    // Build inner ops first and sort them deterministically by centroid.
    let mut inner_entries: Vec<(Vec2, CutOp)> = Vec::with_capacity(inner_loops.len());
    for geom in inner_loops {
        let centroid = geometry_centroid(&geom);
        let op = build_inner_op(geom, ctx.profile, ctx.tech)?;
        inner_entries.push((centroid, op));
    }
    inner_entries.sort_by(|a, b| a.0.x.total_cmp(&b.0.x).then_with(|| a.0.y.total_cmp(&b.0.y)));

    let mut ops = Vec::with_capacity(inner_entries.len() + 2);
    for (_, op) in inner_entries {
        ops.push(op);
    }

    let cluster_id = ctx.cc_plan.cluster_of_part.get(&placed_index).copied();
    if cluster_id.is_some() {
        // Incremental safe common-cut mode: cut individual non-shared outer chains, then owned
        // shared lines (center kerf G40) separating this part from still-uncut neighbors.
        let indiv_pieces = ctx.cc_plan.individual_outer.get(&placed_index).map_or(&[][..], Vec::as_slice);
        let open_chains = build_open_chains(indiv_pieces, &blank.id)?;
        let outer_cond = ctx.tech.condition_for(ContourClass::Outer)?.to_string();
        for chain in open_chains {
            if chain.is_empty() {
                continue;
            }
            ops.push(CutOp {
                class: ContourClass::Outer,
                condition_id: outer_cond.clone(),
                kerf_side: KerfSide::Right,
                geometry: CutGeometry::Path { segments: chain, closed: false },
                lead_in: None,
                lead_out: None,
                micro_joints: Vec::new(),
                start_angle_deg: 0.0,
            });
        }

        let shared_segs = ctx.cc_plan.owned_shared.get(&placed_index).map_or(&[][..], Vec::as_slice);
        if !shared_segs.is_empty() {
            let common_cond = ctx.tech.condition_for(ContourClass::CommonLine)?.to_string();
            for seg in shared_segs {
                ops.push(CutOp {
                    class: ContourClass::CommonLine,
                    condition_id: common_cond.clone(),
                    kerf_side: KerfSide::Center,
                    geometry: CutGeometry::Path { segments: vec![seg.clone()], closed: false },
                    lead_in: None,
                    lead_out: None,
                    micro_joints: Vec::new(),
                    start_angle_deg: 0.0,
                });
            }
        }
    } else {
        // Standard standalone part cut.
        let outer_pieces: Vec<FlatPiece> = blank.outer.iter().map(|p| pose.apply_piece(p)).collect();
        let outer_loops = build_geometries(&outer_pieces, &blank.id)?;
        if outer_loops.len() != 1 {
            return Err(CamError::Degenerate(format!("part `{}`: expected 1 outer contour, found {}", blank.id, outer_loops.len())));
        }
        let outer_geom = outer_loops.into_iter().next().ok_or_else(|| CamError::Degenerate(format!("part `{}`: empty outer contour", blank.id)))?;
        let outer_op = build_outer_op(outer_geom, placed_index, bridges, ctx)?;
        ops.push(outer_op);
    }

    let mut bbox = BBox2::empty();
    for op in &ops {
        include_op_bbox(&mut bbox, op);
    }
    let centroid = Vec2::new(0.5 * (bbox.min.x + bbox.max.x), 0.5 * (bbox.min.y + bbox.max.y));

    Ok(PlannedPartTmp { placed_index, part_id: blank.id.clone(), centroid, cluster_id, ops, bbox })
}

fn build_inner_op(geom: CutGeometry, profile: &MachineProfile, tech: &MaterialTech) -> Result<CutOp, CamError> {
    match geom {
        CutGeometry::Circle { center, radius, .. } => {
            let class = if 2.0 * radius <= tech.small_hole_max_diameter { ContourClass::InnerSmall } else { ContourClass::InnerLarge };
            let condition_id = tech.condition_for(class)?.to_string();
            let q = tech.inner_lead_in.length.min((radius * 0.8).max(0.1));
            let kerf_side = if profile.capabilities.use_circle_macro_g112 { KerfSide::Center } else { KerfSide::Right };
            let start_angle_deg = 180.0;
            let lead_in = Some(Lead {
                kind: tech.inner_lead_in.kind,
                length: q,
                angle_deg: start_angle_deg,
                arc_radius: tech.inner_lead_in.arc_radius,
                point: center,
            });
            Ok(CutOp {
                class,
                condition_id,
                kerf_side,
                geometry: CutGeometry::Circle { center, radius, ccw: true },
                lead_in,
                lead_out: None,
                micro_joints: Vec::new(),
                start_angle_deg,
            })
        }
        CutGeometry::Path { segments, closed } => {
            if !closed {
                return Err(CamError::Degenerate("inner contour must be closed".into()));
            }
            // Orient inner path CW so G42 (right of travel) offsets inward (into the scrap hole).
            let mut segs = orient_path(segments, false);
            let bbox = segments_bbox(&segs);
            let diag = libm::hypot(bbox.width(), bbox.height());
            let class = if diag <= tech.small_hole_max_diameter { ContourClass::InnerSmall } else { ContourClass::InnerLarge };
            let condition_id = tech.condition_for(class)?.to_string();

            let start_seg = pick_lead_segment(&segs);
            rotate_start_to_fraction(&mut segs, start_seg, 0.5);
            let lead_in =
                compute_angled_lead(&segs[0], tech.inner_lead_in.length, 90.0, tech.inner_lead_in.kind, tech.inner_lead_in.arc_radius, true);

            Ok(CutOp {
                class,
                condition_id,
                kerf_side: KerfSide::Right,
                geometry: CutGeometry::Path { segments: segs, closed: true },
                lead_in: Some(lead_in),
                lead_out: None,
                micro_joints: Vec::new(),
                start_angle_deg: 0.0,
            })
        }
    }
}

fn build_outer_op(geom: CutGeometry, placed_index: usize, bridges: &[&Bridge], ctx: &SheetPlanCtx<'_>) -> Result<CutOp, CamError> {
    let tech = ctx.tech;
    let class = ContourClass::Outer;
    let condition_id = tech.condition_for(class)?.to_string();
    match geom {
        CutGeometry::Circle { center, radius, .. } => {
            // Convert outer circle to two CCW semicircular arcs so standard G42 outer lead-in applies.
            let p_right = Vec2::new(center.x + radius, center.y);
            let p_left = Vec2::new(center.x - radius, center.y);
            let segs = vec![
                CutSegment::Arc { from: p_right, to: p_left, center, radius, ccw: true },
                CutSegment::Arc { from: p_left, to: p_right, center, radius, ccw: true },
            ];
            let pierce = Vec2::new(p_right.x + tech.outer_lead_in.length, p_right.y);
            let lead_in = Lead {
                kind: tech.outer_lead_in.kind,
                length: tech.outer_lead_in.length,
                angle_deg: tech.outer_lead_in.angle_deg,
                arc_radius: tech.outer_lead_in.arc_radius,
                point: pierce,
            };
            Ok(CutOp {
                class,
                condition_id,
                kerf_side: KerfSide::Right,
                geometry: CutGeometry::Path { segments: segs, closed: true },
                lead_in: Some(lead_in),
                lead_out: None,
                micro_joints: Vec::new(),
                start_angle_deg: 0.0,
            })
        }
        CutGeometry::Path { segments, closed } => {
            if !closed {
                return Err(CamError::Degenerate("outer contour must be closed".into()));
            }
            // Orient outer path CCW so G42 (right of travel) offsets outward (into the scrap sheet).
            let mut segs = orient_path(segments, true);
            let (start_seg, frac, lead_in) = pick_smart_outer_lead(&segs, placed_index, ctx);
            rotate_start_to_fraction(&mut segs, start_seg, frac);

            let mut micro_joints = project_bridges_to_micro_joints(&segs, bridges, tech.default_micro_joint_width);
            if micro_joints.is_empty() && ctx.profile.tip_up.enabled {
                let bbox = segments_bbox(&segs);
                let minor = bbox.width().min(bbox.height());
                if minor >= ctx.profile.tip_up.min_part_size_mm && minor <= ctx.profile.tip_up.max_part_size_mm {
                    let width = ctx.profile.tip_up.auto_micro_joint_width.unwrap_or(tech.default_micro_joint_width);
                    if let Some(mj) = auto_tip_up_micro_joint(&segs, width) {
                        micro_joints.push(mj);
                    }
                }
            }

            Ok(CutOp {
                class,
                condition_id,
                kerf_side: KerfSide::Right,
                geometry: CutGeometry::Path { segments: segs, closed: true },
                lead_in: Some(lead_in),
                lead_out: None,
                micro_joints,
                start_angle_deg: 0.0,
            })
        }
    }
}

/// Converts a list of `FlatPiece` into closed `CutGeometry` items (exact circles and chained paths).
fn build_geometries(pieces: &[FlatPiece], part_id: &str) -> Result<Vec<CutGeometry>, CamError> {
    let mut geometries = Vec::new();
    let mut open_segs: Vec<CutSegment> = Vec::new();
    extract_segments(pieces, part_id, &mut geometries, &mut open_segs)?;

    // Chain open_segs into closed loops.
    while !open_segs.is_empty() {
        let mut chain = vec![open_segs.remove(0)];
        loop {
            let tail = chain[chain.len() - 1].to();
            let head = chain[0].from();
            if chain.len() >= 2 && dist_sq(tail, head) <= LOOP_CONNECT_TOL * LOOP_CONNECT_TOL {
                break;
            }
            let mut found = None;
            for (i, seg) in open_segs.iter().enumerate() {
                if dist_sq(tail, seg.from()) <= LOOP_CONNECT_TOL * LOOP_CONNECT_TOL {
                    found = Some((i, false));
                    break;
                }
                if dist_sq(tail, seg.to()) <= LOOP_CONNECT_TOL * LOOP_CONNECT_TOL {
                    found = Some((i, true));
                    break;
                }
            }
            match found {
                Some((i, rev)) => {
                    let seg = open_segs.remove(i);
                    chain.push(if rev { reverse_segment(seg) } else { seg });
                }
                None => {
                    if dist_sq(tail, head) <= LOOP_CONNECT_TOL * LOOP_CONNECT_TOL {
                        break;
                    }
                    return Err(CamError::Degenerate(format!("part `{part_id}`: contour is not closed")));
                }
            }
        }

        if let Some(circle) = try_collapse_to_circle(&chain) {
            geometries.push(circle);
        } else {
            geometries.push(CutGeometry::Path { segments: chain, closed: true });
        }
    }

    Ok(geometries)
}

/// Chains `FlatPiece` items into open (or closed) connected segment chains (used by common-cut mode).
fn build_open_chains(pieces: &[FlatPiece], part_id: &str) -> Result<Vec<Vec<CutSegment>>, CamError> {
    let mut circles = Vec::new();
    let mut open_segs = Vec::new();
    extract_segments(pieces, part_id, &mut circles, &mut open_segs)?;

    let mut chains = Vec::new();
    while !open_segs.is_empty() {
        let mut chain = vec![open_segs.remove(0)];
        // Extend forward from tail.
        loop {
            let tail = chain[chain.len() - 1].to();
            let mut found = None;
            for (i, seg) in open_segs.iter().enumerate() {
                if dist_sq(tail, seg.from()) <= LOOP_CONNECT_TOL * LOOP_CONNECT_TOL {
                    found = Some((i, false));
                    break;
                }
                if dist_sq(tail, seg.to()) <= LOOP_CONNECT_TOL * LOOP_CONNECT_TOL {
                    found = Some((i, true));
                    break;
                }
            }
            match found {
                Some((i, rev)) => {
                    let seg = open_segs.remove(i);
                    chain.push(if rev { reverse_segment(seg) } else { seg });
                }
                None => break,
            }
        }
        // Extend backward from head.
        loop {
            let head = chain[0].from();
            let mut found = None;
            for (i, seg) in open_segs.iter().enumerate() {
                if dist_sq(head, seg.to()) <= LOOP_CONNECT_TOL * LOOP_CONNECT_TOL {
                    found = Some((i, false));
                    break;
                }
                if dist_sq(head, seg.from()) <= LOOP_CONNECT_TOL * LOOP_CONNECT_TOL {
                    found = Some((i, true));
                    break;
                }
            }
            match found {
                Some((i, rev)) => {
                    let seg = open_segs.remove(i);
                    chain.insert(0, if rev { reverse_segment(seg) } else { seg });
                }
                None => break,
            }
        }
        chains.push(chain);
    }
    Ok(chains)
}

fn extract_segments(pieces: &[FlatPiece], part_id: &str, circles: &mut Vec<CutGeometry>, open_segs: &mut Vec<CutSegment>) -> Result<(), CamError> {
    for piece in pieces {
        match piece {
            FlatPiece::Circle { center, radius } => {
                if !radius.is_finite() || *radius <= MIN_SEG_LEN {
                    return Err(CamError::Degenerate(format!("part `{part_id}`: invalid circle radius {radius}")));
                }
                circles.push(CutGeometry::Circle { center: *center, radius: *radius, ccw: true });
            }
            FlatPiece::Line(a, b) => {
                if libm::hypot(b.x - a.x, b.y - a.y) > MIN_SEG_LEN {
                    open_segs.push(CutSegment::Line { from: *a, to: *b });
                }
            }
            FlatPiece::Arc { center, radius, start, end } => {
                if !radius.is_finite() || *radius <= MIN_SEG_LEN {
                    return Err(CamError::Degenerate(format!("part `{part_id}`: invalid arc radius {radius}")));
                }
                let sweep = arc_sweep(*start, *end, true);
                if (sweep - TAU).abs() <= 1e-6 {
                    circles.push(CutGeometry::Circle { center: *center, radius: *radius, ccw: true });
                } else {
                    let (s0, c0) = libm::sincos(*start);
                    let (s1, c1) = libm::sincos(*end);
                    let from = Vec2::new(center.x + radius * c0, center.y + radius * s0);
                    let to = Vec2::new(center.x + radius * c1, center.y + radius * s1);
                    open_segs.push(CutSegment::Arc { from, to, center: *center, radius: *radius, ccw: true });
                }
            }
            FlatPiece::Polyline(pts) => {
                for w in pts.windows(2) {
                    if libm::hypot(w[1].x - w[0].x, w[1].y - w[0].y) > MIN_SEG_LEN {
                        open_segs.push(CutSegment::Line { from: w[0], to: w[1] });
                    }
                }
            }
            FlatPiece::Spline { .. } => {
                return Err(CamError::Unsupported(format!("part `{part_id}`: spline contours are not yet supported in 2D laser CAM")));
            }
        }
    }
    Ok(())
}

fn try_collapse_to_circle(segs: &[CutSegment]) -> Option<CutGeometry> {
    if segs.is_empty() {
        return None;
    }
    let CutSegment::Arc { center, radius, ccw, .. } = segs[0] else {
        return None;
    };
    let mut total_sweep = 0.0;
    for seg in segs {
        let CutSegment::Arc { from, to, center: c, radius: r, ccw: dir } = *seg else {
            return None;
        };
        if dir != ccw || libm::hypot(c.x - center.x, c.y - center.y) > 1e-3 || (r - radius).abs() > 1e-3 {
            return None;
        }
        let a0 = libm::atan2(from.y - c.y, from.x - c.x);
        let a1 = libm::atan2(to.y - c.y, to.x - c.x);
        total_sweep += arc_sweep(a0, a1, dir);
    }
    if (total_sweep - TAU).abs() <= 1e-3 { Some(CutGeometry::Circle { center, radius, ccw: true }) } else { None }
}

fn reverse_segment(seg: CutSegment) -> CutSegment {
    match seg {
        CutSegment::Line { from, to } => CutSegment::Line { from: to, to: from },
        CutSegment::Arc { from, to, center, radius, ccw } => CutSegment::Arc { from: to, to: from, center, radius, ccw: !ccw },
    }
}

/// Computes signed area of a closed path (positive = CCW, negative = CW).
fn path_signed_area(segs: &[CutSegment]) -> f64 {
    let mut area2 = 0.0;
    for seg in segs {
        let a = seg.from();
        let b = seg.to();
        area2 += a.x * b.y - b.x * a.y;
        if let CutSegment::Arc { from, to, center, radius, ccw } = *seg {
            let a0 = libm::atan2(from.y - center.y, from.x - center.x);
            let a1 = libm::atan2(to.y - center.y, to.x - center.x);
            let sweep = arc_sweep(a0, a1, ccw);
            let seg_area = radius * radius * (sweep - libm::sin(sweep));
            area2 += if ccw { seg_area } else { -seg_area };
        }
    }
    0.5 * area2
}

fn orient_path(segs: Vec<CutSegment>, want_ccw: bool) -> Vec<CutSegment> {
    let is_ccw = path_signed_area(&segs) >= 0.0;
    if is_ccw == want_ccw { segs } else { segs.into_iter().rev().map(reverse_segment).collect() }
}

/// Smart outer lead-in selection: searches straight edges (longest first), candidate attachment
/// fractions `[0.5, 0.25, 0.75]`, shortening scales `[1.0, 0.7, min_len]`, and angles `[90°, 45°]`
/// until a clear lead-in (inside bounds, outside clamps, no own or neighbor gouge) is found.
/// Falls back to the longest segment so `validate_toolpath` honestly refuses impossible layouts.
fn pick_smart_outer_lead(segs: &[CutSegment], placed_index: usize, ctx: &SheetPlanCtx<'_>) -> (usize, f64, Lead) {
    let rule = &ctx.tech.outer_lead_in;
    let min_len = rule.effective_min_length();
    let lengths = [rule.length, (rule.length * 0.7).max(min_len), min_len];
    let angles = [90.0_f64, 45.0_f64];
    let fractions = [0.5_f64, 0.25_f64, 0.75_f64];

    let min_x = ctx.profile.edge_margins.left;
    let max_x = ctx.input.sheet_width.min(ctx.profile.work_area.max_x) - ctx.profile.edge_margins.right;
    let min_y = ctx.profile.edge_margins.bottom;
    let max_y = ctx.input.sheet_height.min(ctx.profile.work_area.max_y) - ctx.profile.edge_margins.top;

    let mut candidates: Vec<(usize, f64)> =
        segs.iter().enumerate().filter(|(_, s)| matches!(s, CutSegment::Line { .. })).map(|(i, s)| (i, s.length())).collect();
    candidates.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    for &lead_len in &lengths {
        for &angle_deg in &angles {
            for &(idx, _) in &candidates {
                let CutSegment::Line { from, to } = segs[idx] else {
                    continue;
                };
                for &frac in &fractions {
                    let attach = Vec2::new(from.x + (to.x - from.x) * frac, from.y + (to.y - from.y) * frac);
                    let half_seg = CutSegment::Line { from: attach, to };
                    let lead = compute_angled_lead(&half_seg, lead_len, angle_deg, rule.kind, rule.arc_radius, true);
                    let p = lead.point;

                    if p.x < min_x || p.x > max_x || p.y < min_y || p.y > max_y {
                        continue;
                    }
                    if point_in_clamps(p, &ctx.profile.clamp_zones) {
                        continue;
                    }
                    if lead_hits_own_contour(p, attach, idx, segs) {
                        continue;
                    }
                    if lead_hits_neighbors(p, attach, placed_index, ctx.all_outer_edges) {
                        continue;
                    }
                    return (idx, frac, lead);
                }
            }
        }
    }

    // Fallback: longest segment at midpoint with nominal length (validate_toolpath will report the issue).
    let fallback_idx = pick_lead_segment(segs);
    let fallback_lead = match segs[fallback_idx] {
        CutSegment::Line { from, to } => {
            let mid = Vec2::new(0.5 * (from.x + to.x), 0.5 * (from.y + to.y));
            compute_angled_lead(&CutSegment::Line { from: mid, to }, rule.length, 90.0, rule.kind, rule.arc_radius, true)
        }
        ref seg => compute_angled_lead(seg, rule.length, 90.0, rule.kind, rule.arc_radius, true),
    };
    (fallback_idx, 0.5, fallback_lead)
}

fn point_in_clamps(p: Vec2, clamps: &[crate::profile::ClampZone]) -> bool {
    clamps.iter().any(|c| p.x >= c.x_min && p.x <= c.x_max && p.y >= c.y_min && p.y <= c.y_max)
}

fn lead_hits_own_contour(pierce: Vec2, attach: Vec2, attach_seg_idx: usize, segs: &[CutSegment]) -> bool {
    for (i, seg) in segs.iter().enumerate() {
        if i == attach_seg_idx {
            continue;
        }
        if let CutSegment::Line { from, to } = *seg
            && segs_intersect_strict(pierce, attach, from, to)
        {
            return true;
        }
    }
    false
}

fn lead_hits_neighbors(pierce: Vec2, attach: Vec2, placed_index: usize, all_outer_edges: &[Vec<(Vec2, Vec2)>]) -> bool {
    for (other_idx, edges) in all_outer_edges.iter().enumerate() {
        if other_idx == placed_index {
            continue;
        }
        for &(a, b) in edges {
            if segs_intersect_strict(pierce, attach, a, b) {
                return true;
            }
        }
    }
    false
}

fn segs_intersect_strict(a: Vec2, b: Vec2, c: Vec2, d: Vec2) -> bool {
    let o1 = orient2d(a, b, c);
    let o2 = orient2d(a, b, d);
    let o3 = orient2d(c, d, a);
    let o4 = orient2d(c, d, b);
    (o1 != Sign::Zero && o2 != Sign::Zero && o1 != o2) && (o3 != Sign::Zero && o4 != Sign::Zero && o3 != o4)
}

/// Picks the longest line segment (or longest segment overall) for placing the lead-in.
fn pick_lead_segment(segs: &[CutSegment]) -> usize {
    let mut best_line: Option<(usize, f64)> = None;
    let mut best_any = (0usize, 0.0_f64);
    for (i, seg) in segs.iter().enumerate() {
        let len = seg.length();
        if len > best_any.1 {
            best_any = (i, len);
        }
        if matches!(seg, CutSegment::Line { .. }) && best_line.is_none_or(|(_, bl)| len > bl) {
            best_line = Some((i, len));
        }
    }
    best_line.map_or(best_any.0, |(i, _)| i)
}

/// Rotates `segs` so the path starts at `frac` along `segs[idx]` (splitting it if it's a line).
fn rotate_start_to_fraction(segs: &mut Vec<CutSegment>, idx: usize, frac: f64) {
    if segs.is_empty() || idx >= segs.len() {
        return;
    }
    segs.rotate_left(idx);
    if let CutSegment::Line { from, to } = segs[0] {
        let p = Vec2::new(from.x + (to.x - from.x) * frac, from.y + (to.y - from.y) * frac);
        segs[0] = CutSegment::Line { from: p, to };
        segs.push(CutSegment::Line { from, to: p });
    }
}

/// Computes a lead-in at `angle_deg` (90° = perpendicular, 45° = angled backward) on the right
/// (when `right_side == true`) of `first_seg` at its start point.
fn compute_angled_lead(first_seg: &CutSegment, length: f64, angle_deg: f64, kind: LeadKind, arc_radius: Option<f64>, right_side: bool) -> Lead {
    let start = first_seg.from();
    let tangent = match *first_seg {
        CutSegment::Line { from, to } => {
            let dx = to.x - from.x;
            let dy = to.y - from.y;
            let l = libm::hypot(dx, dy).max(1e-12);
            Vec2::new(dx / l, dy / l)
        }
        CutSegment::Arc { from, center, ccw, .. } => {
            let rx = from.x - center.x;
            let ry = from.y - center.y;
            let l = libm::hypot(rx, ry).max(1e-12);
            if ccw { Vec2::new(-ry / l, rx / l) } else { Vec2::new(ry / l, -rx / l) }
        }
    };
    let normal = if right_side { Vec2::new(tangent.y, -tangent.x) } else { Vec2::new(-tangent.y, tangent.x) };
    let (s, c) = libm::sincos(angle_deg.to_radians());
    // Direction from start to pierce point: sin(angle)*normal - cos(angle)*tangent.
    let dir = Vec2::new(s * normal.x - c * tangent.x, s * normal.y - c * tangent.y);
    let pierce = Vec2::new(start.x + dir.x * length, start.y + dir.y * length);
    Lead { kind, length, angle_deg, arc_radius, point: pierce }
}

/// Automatically places one tip-up micro-joint on the longest safe straight segment of a small part.
fn auto_tip_up_micro_joint(segs: &[CutSegment], width: f64) -> Option<MicroJoint> {
    if width <= MIN_SEG_LEN {
        return None;
    }
    let min_edge_len = width + 4.0;
    let mut best: Option<(usize, f64, Vec2, Vec2)> = None;
    for (i, seg) in segs.iter().enumerate() {
        // Prefer edges other than the lead-in edge (0 and last).
        if segs.len() > 2 && (i == 0 || i + 1 == segs.len()) {
            continue;
        }
        let CutSegment::Line { from, to } = *seg else {
            continue;
        };
        let len = libm::hypot(to.x - from.x, to.y - from.y);
        if len < min_edge_len {
            continue;
        }
        if best.is_none_or(|b| len > b.1) {
            best = Some((i, len, from, to));
        }
    }
    let (seg_idx, len, from, to) = best?;
    let ux = (to.x - from.x) / len;
    let uy = (to.y - from.y) / len;
    let mid_t = 0.5 * len;
    let half = 0.5 * width;
    let gap_start = Vec2::new(from.x + ux * (mid_t - half), from.y + uy * (mid_t - half));
    let gap_end = Vec2::new(from.x + ux * (mid_t + half), from.y + uy * (mid_t + half));
    Some(MicroJoint { segment_index: seg_idx, offset_along_segment: mid_t, width, gap_start, gap_end })
}

/// Projects `mcadr-nest` bridges onto the closest straight segments of the outer contour.
fn project_bridges_to_micro_joints(segs: &[CutSegment], bridges: &[&Bridge], default_width: f64) -> Vec<MicroJoint> {
    let mut joints = Vec::new();
    for bridge in bridges {
        let mid = Vec2::new(0.5 * (bridge.from.x + bridge.to.x), 0.5 * (bridge.from.y + bridge.to.y));
        let raw_w = libm::hypot(bridge.to.x - bridge.from.x, bridge.to.y - bridge.from.y);
        let width = if raw_w > MIN_SEG_LEN { raw_w } else { default_width };
        if width <= MIN_SEG_LEN {
            continue;
        }
        let mut best: Option<(usize, f64, f64, Vec2, Vec2, f64)> = None;
        for (i, seg) in segs.iter().enumerate() {
            let CutSegment::Line { from, to } = *seg else {
                continue;
            };
            let dx = to.x - from.x;
            let dy = to.y - from.y;
            let len = libm::hypot(dx, dy);
            if len <= width + 2.0 * MIN_SEG_LEN {
                continue;
            }
            let ux = dx / len;
            let uy = dy / len;
            let t = ((mid.x - from.x) * ux + (mid.y - from.y) * uy).clamp(width * 0.5 + MIN_SEG_LEN, len - width * 0.5 - MIN_SEG_LEN);
            let proj = Vec2::new(from.x + ux * t, from.y + uy * t);
            let d2 = dist_sq(mid, proj);
            if best.is_none_or(|b| d2 < b.5) {
                best = Some((i, t, len, from, Vec2::new(ux, uy), d2));
            }
        }
        if let Some((seg_idx, t, _len, from, u, d2)) = best
            && d2 <= 25.0
        {
            let half = 0.5 * width;
            let gap_start = Vec2::new(from.x + u.x * (t - half), from.y + u.y * (t - half));
            let gap_end = Vec2::new(from.x + u.x * (t + half), from.y + u.y * (t + half));
            joints.push(MicroJoint { segment_index: seg_idx, offset_along_segment: t, width, gap_start, gap_end });
        }
    }
    joints.sort_by(|a, b| a.segment_index.cmp(&b.segment_index).then_with(|| a.offset_along_segment.total_cmp(&b.offset_along_segment)));
    joints
}

fn geometry_centroid(geom: &CutGeometry) -> Vec2 {
    match geom {
        CutGeometry::Circle { center, .. } => *center,
        CutGeometry::Path { segments, .. } => {
            let b = segments_bbox(segments);
            Vec2::new(0.5 * (b.min.x + b.max.x), 0.5 * (b.min.y + b.max.y))
        }
    }
}

fn segments_bbox(segs: &[CutSegment]) -> BBox2 {
    let mut b = BBox2::empty();
    for seg in segs {
        include_segment_bbox(&mut b, seg);
    }
    b
}

pub(crate) fn include_segment_bbox(bbox: &mut BBox2, seg: &CutSegment) {
    match *seg {
        CutSegment::Line { from, to } => {
            bbox.include_point(from);
            bbox.include_point(to);
        }
        CutSegment::Arc { from, to, center, radius, ccw } => {
            bbox.include_point(from);
            bbox.include_point(to);
            let a0 = libm::atan2(from.y - center.y, from.x - center.x);
            let a1 = libm::atan2(to.y - center.y, to.x - center.x);
            let sweep = arc_sweep(a0, a1, ccw);
            for (angle, offset) in [
                (0.0, Vec2::new(radius, 0.0)),
                (std::f64::consts::FRAC_PI_2, Vec2::new(0.0, radius)),
                (std::f64::consts::PI, Vec2::new(-radius, 0.0)),
                (-std::f64::consts::FRAC_PI_2, Vec2::new(0.0, -radius)),
            ] {
                let delta = if ccw { (angle - a0).rem_euclid(TAU) } else { (a0 - angle).rem_euclid(TAU) };
                if delta <= sweep {
                    bbox.include_point(Vec2::new(center.x + offset.x, center.y + offset.y));
                }
            }
        }
    }
}

pub(crate) fn include_op_bbox(bbox: &mut BBox2, op: &CutOp) {
    match &op.geometry {
        CutGeometry::Circle { center, radius, .. } => {
            bbox.include_point(Vec2::new(center.x - radius, center.y - radius));
            bbox.include_point(Vec2::new(center.x + radius, center.y + radius));
        }
        CutGeometry::Path { segments, .. } => {
            for seg in segments {
                include_segment_bbox(bbox, seg);
            }
        }
    }
    if let Some(lead) = &op.lead_in {
        bbox.include_point(lead.point);
    }
    if let Some(lead) = &op.lead_out {
        bbox.include_point(lead.point);
    }
}

fn include_bbox(dst: &mut BBox2, src: BBox2) {
    if src.is_valid() {
        dst.include_point(src.min);
        dst.include_point(src.max);
    }
}

fn dist_sq(a: Vec2, b: Vec2) -> f64 {
    let dx = a.x - b.x;
    let dy = a.y - b.y;
    dx * dx + dy * dy
}
