//! Drawing automation solver foundation (D502, stage 3 of `status/drawing-bends-auto.md`).
//!
//! Pure, deterministic (BTreeMap/BTreeSet) analysis over 3D B-rep topology (`TopoId`),
//! active sheet views, existing manual/automatic annotations, symmetry axes, and free
//! paper corridors around views. Shared by both normcontrol analysis and synthesis
//! (stages 4–5).

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use mcadr_brep::{Body, Ix, Surface, TopoId};
use mcadr_drawing::dimension::{
    DimensionQualifier, LinearDirection, NumberPlacement, RadiusStyle, SpherePrefix, SurfaceLink, stroke_intersects_rect,
};
use mcadr_drawing::hatch::nominal_text_masks;
use mcadr_drawing::leader::{LeaderObstacles, segments_intersect_exact};
use mcadr_drawing::pdf::Geometry;
use mcadr_drawing::sheet::{
    BendAngleDimMode, BendChainMode, BendFlangeDimMode, BendRadiusDimMode, DrawingAutomationSettings, DrawingElement, FlatViewOrientation,
    HoleSummarySymbol, HoleTableMode, ReferenceDimStyle, SheetRect, StandardTemplate,
};
use mcadr_math::{Vec2, Vec3};
use mcadr_ops::{Flat, FlatPiece};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::dimensions::{Anchor, AnchorKind, AngularDimension, DrawingAnnotation, DrawingDimension, LeaderAnnotation, RadiusDimension};
use super::{
    BreakAxis, DimensionView, DrawingPage, HoleTableRowInfo, PartBreak, PlacedBendCallout, PlacedHoleCallout, ProjectionDirection, ProjectionSide,
    SCALE_DENOMINATORS, SymmetryAxes, detect_flat_symmetry_axes,
};

/// Stable, origin-based identifier of a technological dimensioning requirement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RequirementId {
    /// Flange length adjacent to a bend cylinder.
    FlangeLength { bend_face: TopoId, flange_face: TopoId },
    /// Bend angle between two adjacent planar flanges.
    BendAngle { bend_face: TopoId, flange_faces: [TopoId; 2] },
    /// Inner bend radius of a bend cylinder.
    BendRadius { bend_face: TopoId },
    /// Sheet thickness between two parallel planar sheet faces.
    SheetThickness { faces: [TopoId; 2] },
    /// Overall model bounding span along world axis (`0 = X`, `1 = Y`, `2 = Z`).
    OverallSpan { axis_index: u8 },
}

/// Extracted 3D planar flange adjacent to a bend cylinder.
#[derive(Clone, Debug, PartialEq)]
pub struct FlangeFace3D {
    pub face_id: TopoId,
    pub normal: Vec3,
    /// Unit direction along the flange away from the bend axis.
    pub tangent_dir: Vec3,
    /// Farthest straight edge parallel to the bend axis on this flange.
    pub outer_edge_id: Option<TopoId>,
    /// Flange length in millimetres (outer or inner per settings).
    pub length_mm: f64,
}

/// Extracted 3D bend feature from a sheet-metal [`Body`].
#[derive(Clone, Debug, PartialEq)]
pub struct BendFeature3D {
    pub inner_face: TopoId,
    pub outer_face: Option<TopoId>,
    /// Unit bend axis vector in 3D model coordinates.
    pub axis: Vec3,
    /// Point on the bend axis in 3D model coordinates.
    pub origin: Vec3,
    pub inner_radius_mm: f64,
    pub outer_radius_mm: f64,
    /// Included angle between the two flanges in degrees (e.g. `90.0`, `150.0`, `170.0`).
    pub angle_deg: f64,
    /// Whether both flanges are aligned with world principal axes.
    pub orthogonal: bool,
    /// True for a rolled-arc cylinder (large radius) or an arc-to-flange bend with only 1 planar flange.
    pub single_flange: bool,
    /// Adjacent rolled-arc cylinder face when this sharp bend transitions directly from a rolled arc to a flange.
    pub rolled_neighbor: Option<TopoId>,
    pub flanges: [FlangeFace3D; 2],
}

/// One technological dimensioning requirement derived from 3D model topology.
#[derive(Clone, Debug, PartialEq)]
pub struct SheetRequirement {
    pub id: RequirementId,
    /// Nominal value in millimetres (or degrees for [`RequirementId::BendAngle`]).
    pub nominal: f64,
    /// 3D axis that must be perpendicular to the drawing view plane for true-size profile visibility
    /// (for bends: bend axis; for thickness/overall: `None` and checked via `measure_dir`).
    pub profile_axis: Option<Vec3>,
    /// 3D measurement direction (must lie in the view plane for true-size linear measurement).
    pub measure_dir: Option<Vec3>,
    /// Model `TopoId`s whose visibility on a view confirms the feature is cleanly shown.
    pub support_ids: Vec<TopoId>,
    /// Suggested suffix from [`DrawingAutomationSettings`] (`"*"`, `"**"`, or `""`).
    pub suffix: String,
    /// Whether this requirement is a reference size (`*`).
    pub reference: bool,
}

/// All bend/sheet requirements extracted from a 3D [`Body`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SheetRequirements {
    pub thickness_mm: Option<f64>,
    pub thickness_normal: Option<Vec3>,
    pub bends: Vec<BendFeature3D>,
    pub items: Vec<SheetRequirement>,
}

/// One of the four sides around a drawing view bounding rectangle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ViewSide {
    Bottom,
    Left,
    Right,
    Top,
}

impl ViewSide {
    pub const ALL: [Self; 4] = [Self::Bottom, Self::Left, Self::Right, Self::Top];
}

/// Suitability score of placing a requirement on a specific view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewSuitability {
    pub view: DimensionView,
    /// Feature is viewed in true-size profile (bend axis ⊥ view plane, or measure_dir in view plane).
    pub true_size: bool,
    /// Number of `support_ids` present in the view's visible projection targets.
    pub visible_supports: usize,
    /// Higher is better (deterministic tie-break by `view`).
    pub score: i32,
}

/// Reason a requirement is already satisfied on the drawing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverageReason {
    /// Covered by an existing dimension annotation on `view`.
    ExistingDimension(DimensionView),
    /// Covered by symmetry about an active symmetry axis on `view`.
    Symmetry(DimensionView),
    /// Omitted by chain strategy (e.g. closing flange omitted under `OverallPlusOpenChain`).
    OpenChainOmitted,
}

/// Global cross-view coverage and duplicate/closed-chain report.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CoverageReport {
    /// Requirements already satisfied across all views of the source.
    pub covered: BTreeMap<RequirementId, CoverageReason>,
    /// Duplicate annotations targeting the same requirement on one or more views.
    pub duplicates: Vec<(RequirementId, Vec<DimensionView>)>,
}

/// Free corridor and current dimension density on one side of a view.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SideOccupancy {
    /// Available paper distance (mm) from the view box to the nearest obstacle (frame, stamp, table, neighbor view).
    pub clearance_mm: f64,
    /// Number of existing dimensions placed on this side.
    pub dim_count: usize,
    /// Estimated occupied dimension tiers on this side.
    pub used_tiers: u32,
    /// Remaining tier capacity bounded by both `max_dim_tiers_per_side` and physical `clearance_mm`.
    pub remaining_tiers: u32,
}

/// Paper bounding box and 4-side occupancy for one view on a sheet.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewOccupancy {
    pub rect: SheetRect,
    pub symmetry: SymmetryAxes,
    pub sides: BTreeMap<ViewSide, SideOccupancy>,
}

/// Occupancy map across all views of a drawing page.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ViewOccupancyMap {
    pub views: BTreeMap<DimensionView, ViewOccupancy>,
}

/// Planned placement target for an uncovered requirement.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlannedPlacement {
    pub requirement: RequirementId,
    pub view: DimensionView,
    pub side: ViewSide,
}

/// Full stage-3 analysis result for a sheet: requirements, view suitability, coverage, occupancy, and recommended targets.
#[derive(Clone, Debug, Default)]
pub struct SheetBendAnalysis {
    pub requirements: SheetRequirements,
    pub suitability: BTreeMap<RequirementId, Vec<ViewSuitability>>,
    pub coverage: CoverageReport,
    pub occupancy: ViewOccupancyMap,
    pub planned: Vec<PlannedPlacement>,
}

/// Stage-4 synthesis result: new drawing annotations ready to append alongside the stage-3 analysis.
/// Existing manual or automatic annotations on the sheet are never modified or overwritten.
#[derive(Clone, Debug, Default)]
pub struct BendDimensionSynthesis {
    pub analysis: SheetBendAnalysis,
    pub added: Vec<DrawingAnnotation>,
}

/// Extracts 3D sheet-metal bends, thickness, and technological requirements directly from `body` topology.
pub fn extract_sheet_requirements(body: &Body, settings: &DrawingAutomationSettings) -> SheetRequirements {
    let face_adj = build_face_adjacency(body);
    let mut cyl_groups: BTreeMap<([i64; 3], [i64; 3]), Vec<Ix>> = BTreeMap::new();

    for (fi, face) in body.faces().iter().enumerate() {
        let Surface::Cylinder(cyl) = face.surface else { continue };
        let axis = canonical_unit(cyl.axis);
        let planar_neighbors = adjacent_flange_faces(body, &face_adj, fi as Ix, axis);
        let cyl_neighbors = adjacent_parallel_cylinders(body, &face_adj, fi as Ix, axis);
        if planar_neighbors.len() + cyl_neighbors.len() < 2 {
            continue;
        }
        let perp = cyl.origin - axis * cyl.origin.dot(axis);
        let key = (quant_vec3(axis, 1e-4), quant_vec3(perp, 1e-2));
        cyl_groups.entry(key).or_default().push(fi as Ix);
    }

    let mut bends = Vec::new();
    let mut inferred_thickness: Option<f64> = None;
    let mut thickness_normal: Option<Vec3> = None;

    for group_faces in cyl_groups.values() {
        // Pair inner (concave, !convex) and outer (convex) coaxial cylinders.
        let mut inner_ix = None;
        let mut outer_ix = None;
        for &fi in group_faces {
            if let Surface::Cylinder(c) = body.faces()[fi as usize].surface {
                if !c.convex {
                    inner_ix = Some(fi);
                } else {
                    outer_ix = Some(fi);
                }
            }
        }
        let Some(primary_ix) = inner_ix.or(outer_ix) else { continue };
        let Surface::Cylinder(primary_cyl) = body.faces()[primary_ix as usize].surface else { continue };
        let inner_r = if let Some(ix) = inner_ix {
            match body.faces()[ix as usize].surface {
                Surface::Cylinder(c) => c.radius,
                _ => primary_cyl.radius,
            }
        } else {
            primary_cyl.radius
        };
        let outer_r = if let Some(ix) = outer_ix {
            match body.faces()[ix as usize].surface {
                Surface::Cylinder(c) => c.radius,
                _ => primary_cyl.radius,
            }
        } else {
            primary_cyl.radius
        };
        if inner_ix.is_some() && outer_ix.is_some() && outer_r > inner_r + 1e-4 {
            let t = outer_r - inner_r;
            inferred_thickness = Some(inferred_thickness.map_or(t, |prev: f64| prev.min(t)));
        }

        let axis = canonical_unit(primary_cyl.axis);
        // Choose face for flange discovery according to outer/inner mode (falling back to primary).
        let flange_host = match settings.bend_flange_mode {
            BendFlangeDimMode::Outer => outer_ix.unwrap_or(primary_ix),
            BendFlangeDimMode::Inner => inner_ix.unwrap_or(primary_ix),
        };
        let mut plane_host = flange_host;
        let mut adj_planes = adjacent_flange_faces(body, &face_adj, flange_host, axis);
        if adj_planes.len() < 2 {
            let primary_planes = adjacent_flange_faces(body, &face_adj, primary_ix, axis);
            if primary_planes.len() > adj_planes.len() {
                adj_planes = primary_planes;
                plane_host = primary_ix;
            }
        }
        if adj_planes.len() >= 2 {
            adj_planes.sort_by_key(|&(f, _)| body.faces()[f as usize].id);
            let (f0_ix, f1_ix) = (adj_planes[0].0, adj_planes[1].0);
            let (Some(p0), Some(p1)) = (body.faces()[f0_ix as usize].surface.plane(), body.faces()[f1_ix as usize].surface.plane()) else {
                continue;
            };
            if thickness_normal.is_none() {
                thickness_normal = Some(canonical_unit(p0.normal));
            }

            let orthogonal = (is_world_aligned(p0.normal) && is_world_aligned(p1.normal))
                || (p0.normal.dot(p1.normal).abs() <= 1e-3 && (is_world_aligned(p0.normal) || is_world_aligned(p1.normal)));

            let mut flange0 = build_flange_info(body, f0_ix, axis, primary_cyl.origin, outer_r, inner_r, settings.bend_flange_mode, 90.0);
            let mut flange1 = build_flange_info(body, f1_ix, axis, primary_cyl.origin, outer_r, inner_r, settings.bend_flange_mode, 90.0);
            let angle_deg = libm::acos(flange0.tangent_dir.dot(flange1.tangent_dir).clamp(-1.0, 1.0)).to_degrees().clamp(0.0, 180.0);
            if (angle_deg - 90.0).abs() > 0.25 {
                flange0 = build_flange_info(body, f0_ix, axis, primary_cyl.origin, outer_r, inner_r, settings.bend_flange_mode, angle_deg);
                flange1 = build_flange_info(body, f1_ix, axis, primary_cyl.origin, outer_r, inner_r, settings.bend_flange_mode, angle_deg);
            }

            bends.push(BendFeature3D {
                inner_face: body.faces()[primary_ix as usize].id,
                outer_face: outer_ix.map(|ix| body.faces()[ix as usize].id),
                axis,
                origin: primary_cyl.origin,
                inner_radius_mm: inner_r,
                outer_radius_mm: outer_r,
                angle_deg,
                orthogonal,
                single_flange: false,
                rolled_neighbor: None,
                flanges: [flange0, flange1],
            });
        } else if adj_planes.len() == 1 {
            // Rolled arc (large radius) or bend between a rolled arc and a planar flange.
            let adj_cyls = adjacent_parallel_cylinders(body, &face_adj, plane_host, axis);
            if adj_cyls.is_empty() {
                continue;
            }
            let f0_ix = adj_planes[0].0;
            let Some(p0) = body.faces()[f0_ix as usize].surface.plane() else { continue };
            if thickness_normal.is_none() {
                thickness_normal = Some(canonical_unit(p0.normal));
            }
            let is_rolled = inner_r >= settings.bend_radius_min_mm;
            let rolled_neighbor_ix = if !is_rolled { adj_cyls.iter().max_by(|a, b| a.1.total_cmp(&b.1)).map(|&(ix, _)| ix) } else { None };
            let rolled_neighbor = rolled_neighbor_ix.map(|ix| body.faces()[ix as usize].id);
            let mut angle_deg = 90.0;
            let mut flange0 = if is_rolled {
                FlangeFace3D {
                    face_id: body.faces()[f0_ix as usize].id,
                    normal: p0.normal,
                    tangent_dir: Vec3::new(0.0, 0.0, 0.0),
                    outer_edge_id: None,
                    length_mm: 0.0,
                }
            } else {
                build_flange_info(body, f0_ix, axis, primary_cyl.origin, outer_r, inner_r, settings.bend_flange_mode, 90.0)
            };
            if let Some(roll_ix) = rolled_neighbor_ix
                && let Some(actual) = rolled_flange_bend_angle(body, plane_host, f0_ix, roll_ix, axis, flange0.tangent_dir)
            {
                angle_deg = actual;
                if (angle_deg - 90.0).abs() > 0.25 {
                    flange0 = build_flange_info(body, f0_ix, axis, primary_cyl.origin, outer_r, inner_r, settings.bend_flange_mode, angle_deg);
                }
            }
            bends.push(BendFeature3D {
                inner_face: body.faces()[primary_ix as usize].id,
                outer_face: outer_ix.map(|ix| body.faces()[ix as usize].id),
                axis,
                origin: primary_cyl.origin,
                inner_radius_mm: inner_r,
                outer_radius_mm: outer_r,
                angle_deg,
                orthogonal: is_rolled || is_world_aligned(p0.normal),
                single_flange: true,
                rolled_neighbor,
                flanges: [flange0.clone(), flange0],
            });
        }
    }

    bends.sort_by_key(|b| b.inner_face);

    // Fallback thickness detection for flat plates or sheets where cylinder-pair thickness lookup failed.
    let mut thickness_faces: Option<[TopoId; 2]> = None;
    if let Some(t) = inferred_thickness
        && let Some((normal, pair)) = find_thickness_face_pair(body, t)
    {
        thickness_normal = Some(normal);
        thickness_faces = Some(pair);
    }
    if thickness_faces.is_none()
        && let Some((t, normal, pair)) = detect_flat_sheet_thickness(body)
    {
        inferred_thickness = Some(t);
        thickness_normal = Some(normal);
        thickness_faces = Some(pair);
    }

    let mut items = Vec::new();
    let ref_suffix = if settings.mark_overall_reference { settings.reference_suffix.clone() } else { String::new() };
    let ctrl_suffix = if settings.mark_bend_angles_controlled { settings.controlled_suffix.clone() } else { String::new() };

    // Count how many distinct bends touch each planar flange face and collect their bend axes.
    // A face shared by >= 2 bends is an interior web (e.g. U-channel bottom wall between two bends);
    // if those bends have non-parallel axes, it is a 2D base plate with perimeter flanges (never a linear flange).
    let mut flange_bend_axes: BTreeMap<TopoId, Vec<Vec3>> = BTreeMap::new();
    for bend in &bends {
        for flange in &bend.flanges {
            flange_bend_axes.entry(flange.face_id).or_default().push(bend.axis);
        }
    }
    let is_multi_axis_base = |face_id: TopoId| -> bool {
        let Some(axes) = flange_bend_axes.get(&face_id) else { return false };
        axes.len() >= 2 && axes.iter().skip(1).any(|a| a.dot(axes[0]).abs() < 0.995)
    };

    // Group perimeter flanges sharing a multi-axis base plate by `(base_face, signed_tangent_dir, nominal_height)`
    // so equal-height flanges on the same side of a plate produce one clean height dimension, preferring an
    // orthogonal (world-axis) bend for crisp side-view anchoring.
    let mut seen_base_flange_groups: BTreeMap<(TopoId, [i64; 3], i64), (bool, usize)> = BTreeMap::new();

    let (body_lo, body_hi) = body.bounds();
    let body_spans = [body_hi.x - body_lo.x, body_hi.y - body_lo.y, body_hi.z - body_lo.z];
    let web_tol = 4.0 * inferred_thickness.unwrap_or(2.0).max(2.0);

    for bend in &bends {
        let other_is_base = |flange_idx: usize| -> Option<TopoId> {
            let other_id = bend.flanges[1 - flange_idx].face_id;
            is_multi_axis_base(other_id).then_some(other_id)
        };
        let flange_count = if bend.single_flange { 1 } else { 2 };
        for (fi, flange) in bend.flanges.iter().take(flange_count).enumerate() {
            let axes_count = flange_bend_axes.get(&flange.face_id).map_or(0, Vec::len);
            let is_interior_web = axes_count >= 2;
            let t_dir = flange.tangent_dir;
            let axis_span = body_spans[0] * t_dir.x.abs() + body_spans[1] * t_dir.y.abs() + body_spans[2] * t_dir.z.abs();
            let web_matches_overall = is_interior_web && is_world_aligned(t_dir) && (flange.length_mm - axis_span).abs() <= web_tol;
            if is_multi_axis_base(flange.face_id) || web_matches_overall {
                continue;
            }
            if flange.length_mm > 0.1 {
                let mut supports = vec![bend.inner_face, flange.face_id];
                if let Some(edge_id) = flange.outer_edge_id {
                    supports.push(edge_id);
                }
                let req = SheetRequirement {
                    id: RequirementId::FlangeLength { bend_face: bend.inner_face, flange_face: flange.face_id },
                    nominal: flange.length_mm,
                    profile_axis: Some(bend.axis),
                    measure_dir: Some(flange.tangent_dir),
                    support_ids: supports,
                    suffix: ctrl_suffix.clone(),
                    reference: false,
                };
                if let Some(base_id) = other_is_base(fi) {
                    let key = (base_id, quant_vec3(flange.tangent_dir, 1e-2), (flange.length_mm * 20.0).round() as i64);
                    let axis_world = is_world_aligned(bend.axis);
                    if let Some(&(prev_world, prev_idx)) = seen_base_flange_groups.get(&key) {
                        if axis_world && !prev_world {
                            items[prev_idx] = req;
                            seen_base_flange_groups.insert(key, (true, prev_idx));
                        }
                        continue;
                    }
                    seen_base_flange_groups.insert(key, (axis_world, items.len()));
                }
                items.push(req);
            }
        }

        let need_angle = if let Some(roll_face) = bend.rolled_neighbor {
            matches!(
                settings.bend_angle_mode,
                BendAngleDimMode::All | BendAngleDimMode::NonOrthogonalOnly | BendAngleDimMode::NonOrthogonalAndRotated
            ) && roll_face != bend.inner_face
        } else {
            !bend.single_flange
                && match settings.bend_angle_mode {
                    BendAngleDimMode::None => false,
                    BendAngleDimMode::All => true,
                    BendAngleDimMode::NonOrthogonalOnly => (bend.angle_deg - 90.0).abs() > 0.25,
                    BendAngleDimMode::NonOrthogonalAndRotated => (bend.angle_deg - 90.0).abs() > 0.25 || !bend.orthogonal,
                }
        };
        if need_angle {
            let mut fpair = if let Some(roll_face) = bend.rolled_neighbor {
                [bend.flanges[0].face_id, roll_face]
            } else {
                [bend.flanges[0].face_id, bend.flanges[1].face_id]
            };
            fpair.sort();
            items.push(SheetRequirement {
                id: RequirementId::BendAngle { bend_face: bend.inner_face, flange_faces: fpair },
                nominal: bend.angle_deg,
                profile_axis: Some(bend.axis),
                measure_dir: None,
                support_ids: vec![bend.inner_face, fpair[0], fpair[1]],
                suffix: ctrl_suffix.clone(),
                reference: false,
            });
        }

        let need_radius = match settings.bend_radius_mode {
            BendRadiusDimMode::None => false,
            BendRadiusDimMode::All => true,
            BendRadiusDimMode::AboveThreshold => bend.inner_radius_mm >= settings.bend_radius_min_mm,
        };
        if need_radius {
            items.push(SheetRequirement {
                id: RequirementId::BendRadius { bend_face: bend.inner_face },
                nominal: bend.inner_radius_mm,
                profile_axis: Some(bend.axis),
                measure_dir: None,
                support_ids: vec![bend.inner_face],
                suffix: ctrl_suffix.clone(),
                reference: false,
            });
        }
    }

    if settings.auto_thickness_dim
        && let (Some(t), Some(normal), Some(faces)) = (inferred_thickness, thickness_normal, thickness_faces)
    {
        items.push(SheetRequirement {
            id: RequirementId::SheetThickness { faces },
            nominal: t,
            profile_axis: None,
            measure_dir: Some(normal),
            support_ids: faces.to_vec(),
            suffix: ref_suffix.clone(),
            reference: settings.mark_overall_reference,
        });
    }

    if settings.bend_chain_mode != BendChainMode::ChainOnly {
        let (lo, hi) = body.bounds();
        let spans = [hi.x - lo.x, hi.y - lo.y, hi.z - lo.z];
        let dirs = [Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.0, 1.0)];
        for axis_index in 0..3u8 {
            let span = spans[axis_index as usize];
            if span <= 0.1 {
                continue;
            }
            // Skip the thickness axis when thickness is already its own requirement.
            if inferred_thickness.is_some_and(|t| (span - t).abs() <= 0.05) {
                continue;
            }
            // Skip an overall span along an axis when a flange length along that exact axis
            // already equals the full overall span (e.g. U-channel leg height = overall height).
            let dir = dirs[axis_index as usize];
            let covered_by_flange = items.iter().any(|existing| {
                matches!(existing.id, RequirementId::FlangeLength { .. })
                    && existing.measure_dir.is_some_and(|d| d.dot(dir).abs() >= 0.995)
                    && (existing.nominal - span).abs() <= 0.25
            });
            if covered_by_flange {
                continue;
            }
            items.push(SheetRequirement {
                id: RequirementId::OverallSpan { axis_index },
                nominal: span,
                profile_axis: None,
                measure_dir: Some(dir),
                support_ids: Vec::new(),
                suffix: ref_suffix.clone(),
                reference: settings.mark_overall_reference,
            });
        }
    }

    SheetRequirements { thickness_mm: inferred_thickness, thickness_normal, bends, items }
}

/// Evaluates which views on `page` show each requirement in true size without hidden lines.
pub fn evaluate_view_suitability(reqs: &SheetRequirements, page: &DrawingPage) -> BTreeMap<RequirementId, Vec<ViewSuitability>> {
    let mut out = BTreeMap::new();
    for item in &reqs.items {
        let mut candidates = Vec::new();
        for (&view, frame) in &page.view_frames {
            let [vx, vy, vz] = *frame;
            let (true_size, profile_bonus) = match (item.profile_axis, item.measure_dir) {
                (Some(axis), Some(dir)) if matches!(item.id, RequirementId::FlangeLength { .. }) => {
                    let axis_perp = axis.dot(vz).abs() >= 0.998;
                    let dir_in_plane = dir.dot(vz).abs() <= 0.02 && (dir.dot(vx).abs() > 0.02 || dir.dot(vy).abs() > 0.02);
                    (axis_perp || dir_in_plane, if axis_perp { 15 } else { 0 })
                }
                (Some(axis), _) => (axis.dot(vz).abs() >= 0.998, 0),
                (None, Some(dir)) => (dir.dot(vz).abs() <= 0.02 && (dir.dot(vx).abs() > 0.02 || dir.dot(vy).abs() > 0.02), 0),
                (None, None) => (true, 0),
            };
            if !true_size {
                continue;
            }
            let visible_supports = count_visible_supports(page, view, &item.support_ids);
            // Primary/front/top views get a mild base bonus over derived views; visible supports dominate.
            let base = match view {
                DimensionView::Front | DimensionView::Top | DimensionView::Left => 20,
                DimensionView::Instance(_) => 15,
                _ => 5,
            };
            let score = base + profile_bonus + (visible_supports as i32) * 10;
            candidates.push(ViewSuitability { view, true_size, visible_supports, score });
        }
        candidates.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.view.cmp(&b.view)));
        out.insert(item.id, candidates);
    }
    out
}

/// Checks existing annotations and symmetry across all views of `page` to find covered requirements and duplicates.
pub fn analyze_existing_coverage(reqs: &SheetRequirements, page: &DrawingPage, settings: &DrawingAutomationSettings) -> CoverageReport {
    let mut report = CoverageReport::default();
    let mut hits: BTreeMap<RequirementId, Vec<DimensionView>> = BTreeMap::new();
    let mut non_reference_hits: BTreeMap<RequirementId, Vec<DimensionView>> = BTreeMap::new();

    for ann in &page.dimensions.annotations {
        let view = ann.view();
        let is_reference = annotation_reference(ann, settings);
        let mut record = |id: RequirementId| {
            hits.entry(id).or_default().push(view);
            if !is_reference {
                non_reference_hits.entry(id).or_default().push(view);
            }
        };
        match ann {
            DrawingAnnotation::Linear(dim) => {
                let nominal = linear_annotation_nominal(page, dim);
                for item in &reqs.items {
                    let matches = match item.id {
                        RequirementId::FlangeLength { .. } | RequirementId::SheetThickness { .. } | RequirementId::OverallSpan { .. } => {
                            let id_match = !item.support_ids.is_empty()
                                && dim.anchors.iter().any(|a| item.support_ids.iter().any(|id| format!("{id:?}") == a.id));
                            let val_match = nominal.is_some_and(|v| (v - item.nominal).abs() <= 0.1);
                            (id_match && val_match) || (item.support_ids.is_empty() && val_match)
                        }
                        _ => false,
                    };
                    if matches {
                        record(item.id);
                    }
                }
            }
            DrawingAnnotation::Leader(leader) if leader.thickness_callout => {
                for item in &reqs.items {
                    if let RequirementId::SheetThickness { .. } = item.id {
                        record(item.id);
                    }
                }
            }
            DrawingAnnotation::Angular(ang) => {
                for item in &reqs.items {
                    if let RequirementId::BendAngle { .. } = item.id {
                        let id_match = ang.edges.iter().any(|e| item.support_ids.iter().any(|id| format!("{id:?}") == *e));
                        if id_match {
                            record(item.id);
                        }
                    }
                }
            }
            DrawingAnnotation::Radius(rad) => {
                for item in &reqs.items {
                    if let RequirementId::BendRadius { bend_face } = item.id
                        && format!("{bend_face:?}") == rad.arc
                    {
                        record(item.id);
                    }
                }
            }
            _ => {}
        }
    }

    for (req_id, mut views) in hits {
        views.sort();
        if let Some(&first) = views.first() {
            report.covered.insert(req_id, CoverageReason::ExistingDimension(first));
        }
        if settings.deduplicate_across_views
            && let Some(mut duplicate_views) = non_reference_hits.get(&req_id).cloned()
        {
            duplicate_views.sort();
            if duplicate_views.len() > 1 {
                report.duplicates.push((req_id, duplicate_views));
            }
        }
    }

    // Symmetry suppression: on a view with an active symmetry axis, a covered flange covers its symmetric twin.
    if settings.symmetry_suppress_duplicate_flange {
        let mut sym_covered = Vec::new();
        for item in &reqs.items {
            let RequirementId::FlangeLength { bend_face, .. } = item.id else { continue };
            if report.covered.contains_key(&item.id) {
                continue;
            }
            for other in &reqs.items {
                let RequirementId::FlangeLength { bend_face: other_bend, .. } = other.id else { continue };
                if other.id == item.id || other_bend == bend_face {
                    continue;
                }
                if (other.nominal - item.nominal).abs() <= 0.05
                    && let Some(&CoverageReason::ExistingDimension(view)) = report.covered.get(&other.id)
                    && page.view_symmetry_axes(view).is_some_and(|s| !s.is_empty())
                {
                    sym_covered.push((item.id, CoverageReason::Symmetry(view)));
                    break;
                }
            }
        }
        for (id, reason) in sym_covered {
            report.covered.insert(id, reason);
        }
    }

    report
}

impl ViewOccupancyMap {
    /// Computes free paper corridors and current dimension density on all four sides of every view.
    pub fn build(page: &DrawingPage, template: &StandardTemplate) -> Self {
        let mut rects: BTreeMap<DimensionView, SheetRect> = BTreeMap::new();
        for (view, range) in &page.dimensions.contour_views {
            let mut lo = [f64::INFINITY; 2];
            let mut hi = [f64::NEG_INFINITY; 2];
            for (stroke, _) in &page.dimensions.contours[range.clone()] {
                expand_stroke_bounds(stroke.geometry, &mut lo, &mut hi);
            }
            if lo[0].is_finite() && hi[0] > lo[0] && hi[1] > lo[1] {
                rects.insert(*view, SheetRect { x: lo[0], y: lo[1], w: hi[0] - lo[0], h: hi[1] - lo[1] });
            }
        }

        let area = page.view_area;
        let gap = template.view_gap_mm;
        let step = template.dimensions.spacing_mm.max(1.0);
        let first_off = template.dimensions.first_offset();
        let max_tiers = template.automation.max_dim_tiers_per_side;

        let mut views = BTreeMap::new();
        for (&view, &rect) in &rects {
            let mut sides = BTreeMap::new();
            let obstacles: Vec<SheetRect> =
                rects.iter().filter(|&(&other, _)| other != view).map(|(_, &r)| r).chain(page.dimensions.reserved_rects.iter().copied()).collect();

            for side in ViewSide::ALL {
                let clearance_mm = side_clearance(rect, side, area, &obstacles, gap);
                let dim_count = count_dims_on_side(page, view, rect, side);
                let used_tiers = dim_count.min(u32::MAX as usize) as u32;
                let max_by_space = if clearance_mm >= first_off { 1 + ((clearance_mm - first_off) / step).floor().max(0.0) as u32 } else { 0 };
                let effective_cap = max_tiers.min(max_by_space);
                let remaining_tiers = effective_cap.saturating_sub(used_tiers);
                sides.insert(side, SideOccupancy { clearance_mm, dim_count, used_tiers, remaining_tiers });
            }

            views.insert(view, ViewOccupancy { rect, symmetry: page.view_symmetry_axes(view).unwrap_or_default(), sides });
        }

        Self { views }
    }

    /// Picks the best `(view, side)` for a requirement, balancing visibility quality and free space.
    pub fn pick_best_view_and_side(
        &self,
        candidates: &[ViewSuitability],
        settings: &DrawingAutomationSettings,
        extra_used: &BTreeMap<(DimensionView, ViewSide), u32>,
    ) -> Option<(DimensionView, ViewSide)> {
        self.pick_best_view_and_side_with(candidates, settings, extra_used, |_| &ViewSide::ALL)
    }

    /// Picks the best `(view, side)` restricted to per-view allowed sides (e.g. Bottom/Top for horizontal dimensions).
    pub fn pick_best_view_and_side_with<'a>(
        &self,
        candidates: &[ViewSuitability],
        settings: &DrawingAutomationSettings,
        extra_used: &BTreeMap<(DimensionView, ViewSide), u32>,
        mut allowed_for_view: impl FnMut(DimensionView) -> &'a [ViewSide],
    ) -> Option<(DimensionView, ViewSide)> {
        let mut best: Option<(i32, DimensionView, ViewSide)> = None;
        for cand in candidates {
            let Some(occ) = self.views.get(&cand.view) else { continue };
            for &side in allowed_for_view(cand.view) {
                let Some(side_occ) = occ.sides.get(&side) else { continue };
                let extra = extra_used.get(&(cand.view, side)).copied().unwrap_or(0);
                let rem = side_occ.remaining_tiers.saturating_sub(extra);
                let space_bonus = if settings.prefer_less_crowded_view {
                    if rem > 0 { (rem as i32) * 15 + (side_occ.clearance_mm.min(40.0) as i32) } else { -100 }
                } else if rem > 0 {
                    5
                } else {
                    -20
                };
                let side_pref = match side {
                    ViewSide::Bottom => 4,
                    ViewSide::Left => 3,
                    ViewSide::Right => 2,
                    ViewSide::Top => 1,
                };
                let total = cand.score + space_bonus + side_pref;
                let better = match best {
                    None => true,
                    Some((best_score, best_v, best_s)) => total > best_score || (total == best_score && (cand.view, side) < (best_v, best_s)),
                };
                if better {
                    best = Some((total, cand.view, side));
                }
            }
        }
        best.map(|(_, v, s)| (v, s))
    }
}

const HORIZONTAL_SIDES: [ViewSide; 2] = [ViewSide::Bottom, ViewSide::Top];
const VERTICAL_SIDES: [ViewSide; 2] = [ViewSide::Left, ViewSide::Right];

fn allowed_sides_for_requirement(item: &SheetRequirement, page: &DrawingPage, view: DimensionView) -> &'static [ViewSide] {
    let Some(dir) = item.measure_dir else { return &ViewSide::ALL };
    let Some(frame) = page.view_frames.get(&view) else { return &ViewSide::ALL };
    let dx = dir.dot(frame[0]).abs();
    let dy = dir.dot(frame[1]).abs();
    if dy <= 0.02 && dx > 0.02 {
        &HORIZONTAL_SIDES
    } else if dx <= 0.02 && dy > 0.02 {
        &VERTICAL_SIDES
    } else {
        &ViewSide::ALL
    }
}

/// Runs the full stage-3 analysis on a drawing page: extracts 3D requirements, checks suitability,
/// detects cross-view coverage/duplicates, builds the occupancy map, and plans placements for open items.
pub fn analyze_sheet_bends(body: &Body, page: &DrawingPage, template: &StandardTemplate) -> SheetBendAnalysis {
    let settings = &template.automation;
    let requirements = extract_sheet_requirements(body, settings);
    let suitability = evaluate_view_suitability(&requirements, page);
    let coverage = analyze_existing_coverage(&requirements, page, settings);
    let occupancy = ViewOccupancyMap::build(page, template);

    let mut planned = Vec::new();
    let mut extra_used: BTreeMap<(DimensionView, ViewSide), u32> = BTreeMap::new();
    let mut planned_sym_flanges: BTreeSet<(DimensionView, i64)> = BTreeSet::new();

    for item in &requirements.items {
        if settings.deduplicate_across_views && coverage.covered.contains_key(&item.id) {
            continue;
        }
        let Some(candidates) = suitability.get(&item.id) else { continue };
        let Some((view, side)) =
            occupancy.pick_best_view_and_side_with(candidates, settings, &extra_used, |v| allowed_sides_for_requirement(item, page, v))
        else {
            continue;
        };
        // Avoid planning both twin flanges on a view that has an active symmetry axis.
        if settings.symmetry_suppress_duplicate_flange
            && matches!(item.id, RequirementId::FlangeLength { .. })
            && page.view_symmetry_axes(view).is_some_and(|s| !s.is_empty())
        {
            let key = (view, (item.nominal * 20.0).round() as i64);
            if !planned_sym_flanges.insert(key) {
                continue;
            }
        }
        *extra_used.entry((view, side)).or_insert(0) += 1;
        planned.push(PlannedPlacement { requirement: item.id, view, side });
    }

    SheetBendAnalysis { requirements, suitability, coverage, occupancy, planned }
}

/// Stage-4 synthesis: converts every uncovered planned requirement into a valid, `TopoId`-anchored
/// [`DrawingAnnotation`] with configured `*`/`**` suffixes and collision-free tier layout.
/// Never modifies or removes existing manual/automatic annotations on `page`.
pub fn synthesize_sheet_bend_dimensions(body: &Body, page: &DrawingPage, template: &StandardTemplate) -> BendDimensionSynthesis {
    let analysis = analyze_sheet_bends(body, page, template);
    let req_map: BTreeMap<RequirementId, &SheetRequirement> = analysis.requirements.items.iter().map(|r| (r.id, r)).collect();
    let bend_map: BTreeMap<TopoId, &BendFeature3D> = analysis.requirements.bends.iter().map(|b| (b.inner_face, b)).collect();

    // Sort planned items deterministically: by (view, side), then short dimensions before overall spans
    // (GOST 2.307: inner tiers carry shorter chains, outer tiers carry overall dimensions).
    let mut ordered = analysis.planned.clone();
    ordered.sort_by(|a, b| {
        let ra = req_map.get(&a.requirement);
        let rb = req_map.get(&b.requirement);
        let rank = |id: RequirementId| -> u8 {
            match id {
                RequirementId::SheetThickness { .. } => 0,
                RequirementId::FlangeLength { .. } => 1,
                RequirementId::BendAngle { .. } => 2,
                RequirementId::BendRadius { .. } => 3,
                RequirementId::OverallSpan { .. } => 4,
            }
        };
        let na = ra.map_or(0.0, |r| r.nominal);
        let nb = rb.map_or(0.0, |r| r.nominal);
        (a.view, rank(a.requirement), a.side)
            .cmp(&(b.view, rank(b.requirement), b.side))
            .then_with(|| na.total_cmp(&nb))
            .then_with(|| a.requirement.cmp(&b.requirement))
    });

    let first_off = template.dimensions.first_offset();
    let step = template.dimensions.spacing_mm.max(1.0);
    let max_tiers = template.automation.max_dim_tiers_per_side.max(1);
    let text_h = page.dimension_views.values().next().map_or(3.5, |g| g.text_style().height_mm).max(2.5);
    let view_gap = template.view_gap_mm;

    // Seed occupied paper boxes from reserved sheet regions (title block, notes, tables) and existing annotations.
    let mut occupied: Vec<SheetRect> = page.dimensions.reserved_rects.clone();
    for ann in &page.dimensions.annotations {
        let [px, py] = ann.placement();
        occupied.push(SheetRect { x: px - 8.0, y: py - text_h, w: 16.0, h: text_h * 2.0 });
    }

    let mut side_tiers: BTreeMap<(DimensionView, ViewSide), u32> = BTreeMap::new();
    let mut added = Vec::new();

    for plan in &ordered {
        let Some(&item) = req_map.get(&plan.requirement) else { continue };
        let Some(occ) = analysis.occupancy.views.get(&plan.view) else { continue };
        let Some(geom) = page.dimension_views.get(&plan.view) else { continue };

        let other_views: Vec<SheetRect> = analysis
            .occupancy
            .views
            .iter()
            .filter(|&(&v, _)| v != plan.view)
            .map(|(&v, o)| {
                let extra = if v == DimensionView::Flat { view_gap + first_off + text_h * 3.5 } else { view_gap };
                inflate_rect(o.rect, extra)
            })
            .collect();

        let (reference, note) = suffix_fields(item);

        let built = match item.id {
            RequirementId::FlangeLength { bend_face, flange_face } => {
                let Some(&bend) = bend_map.get(&bend_face) else { continue };
                let Some(flange) = bend.flanges.iter().find(|f| f.face_id == flange_face) else { continue };
                build_flange_dimension(
                    body,
                    page,
                    plan.view,
                    plan.side,
                    occ.rect,
                    geom,
                    bend,
                    flange,
                    item,
                    reference,
                    note,
                    first_off,
                    step,
                    max_tiers,
                    text_h,
                    &mut side_tiers,
                    &occupied,
                    &other_views,
                )
            }
            RequirementId::BendAngle { bend_face, flange_faces } => {
                let Some(&bend) = bend_map.get(&bend_face) else { continue };
                // Angular dimensions naturally sit between the detail's lines inside a view
                // bounding box, so they may use the view gap but must not touch another view.
                let angle_other_views: Vec<SheetRect> =
                    analysis.occupancy.views.iter().filter(|&(&v, _)| v != plan.view).map(|(_, o)| inflate_rect(o.rect, 1.0)).collect();
                build_angle_dimension(
                    body,
                    page,
                    plan.view,
                    geom,
                    bend,
                    flange_faces,
                    reference,
                    note,
                    first_off,
                    step,
                    text_h,
                    template.dimensions.shelf_angle_deg,
                    &occupied,
                    &angle_other_views,
                )
            }
            RequirementId::BendRadius { bend_face } => {
                let Some(&bend) = bend_map.get(&bend_face) else { continue };
                build_radius_dimension(body, page, plan.view, occ.rect, geom, bend, note, first_off, step, text_h, &occupied, &other_views)
            }
            RequirementId::SheetThickness { faces } => {
                let tight_other_views: Vec<SheetRect> =
                    analysis.occupancy.views.iter().filter(|&(&v, _)| v != plan.view).map(|(_, o)| inflate_rect(o.rect, 3.0)).collect();
                build_thickness_dimension(
                    body,
                    page,
                    plan.view,
                    plan.side,
                    occ.rect,
                    geom,
                    faces,
                    item,
                    reference,
                    note,
                    first_off,
                    step,
                    max_tiers,
                    text_h,
                    &mut side_tiers,
                    &occupied,
                    &tight_other_views,
                )
            }
            RequirementId::OverallSpan { axis_index } => build_overall_dimension(
                page,
                plan.view,
                plan.side,
                occ.rect,
                geom,
                axis_index,
                item,
                reference,
                note,
                first_off,
                step,
                max_tiers,
                text_h,
                &mut side_tiers,
                &occupied,
                &other_views,
            ),
        };

        if let Some((mut ann, bbox)) = built
            && page.dimension_resolves(&ann)
        {
            if page.annotation_closes_chain(&ann) && ann.note().is_none_or(|n| !n.trim_start().starts_with('*')) {
                ann.set_reference(true);
            }
            occupied.push(bbox);
            added.push(ann);
        }
    }

    // If sheet thickness could not be placed as a linear dimension (e.g. single flat view with no
    // edge view), synthesize a GOST 2.307 cl. 5.38 `s<t>` leader callout with two "no material
    // removal" signs at 1/3 of the inclined leader from the shelf.
    let thickness_already_added = added
        .iter()
        .any(|ann| matches!(ann, DrawingAnnotation::Linear(d) if d.no_removal) || matches!(ann, DrawingAnnotation::Leader(l) if l.thickness_callout));
    if template.automation.auto_thickness_dim && !thickness_already_added {
        let frame = page.sheet.frame;
        for item in &analysis.requirements.items {
            if let RequirementId::SheetThickness { .. } = item.id
                && !analysis.coverage.covered.contains_key(&item.id)
                && let Some((&view, occ)) = analysis.occupancy.views.iter().next()
                && let Some(geom) = page.dimension_views.get(&view)
                && let Some(face_id) = geom.any_visible_face()
            {
                let vr = occ.rect;
                let tip = [vr.x + vr.w * 0.72, vr.y + vr.h * 0.72];
                let placement = [(vr.x + vr.w + 8.0).min(frame.x + frame.w - 22.0), (vr.y + vr.h + 8.0).min(frame.y + frame.h - 10.0)];
                let ann = DrawingAnnotation::Leader(super::dimensions::LeaderAnnotation {
                    view,
                    tips: vec![super::dimensions::LeaderTipSpec {
                        target: super::dimensions::LeaderTarget::Surface { face_id, point: tip },
                        ending: Some(mcadr_drawing::sheet::LeaderEnding::Dot),
                        bend: None,
                    }],
                    kind: mcadr_drawing::leader::LeaderKind::Note,
                    text_above: vec![super::dimensions::format_sheet_thickness_label(item.nominal)],
                    text_below: Vec::new(),
                    placement,
                    shelf_side: mcadr_drawing::leader::LeaderShelfSide::Auto,
                    thickness_callout: true,
                });
                if page.dimension_resolves(&ann) {
                    added.push(ann);
                }
            }
        }
    }

    BendDimensionSynthesis { analysis, added }
}

/// Identifies newly added annotations (`idx >= prev_len`) corresponding to any blocked dimension
/// numbers reported by `page.blocked_dimensions()`, so auto-dimensioning never blocks PDF export.
pub(crate) fn blocked_new_annotation_indices(page: &DrawingPage, prev_len: usize) -> BTreeSet<usize> {
    let mut blocked = BTreeSet::new();
    let anns = page.annotations();
    for &[bx, by] in page.blocked_dimensions() {
        let nearest = anns
            .iter()
            .enumerate()
            .skip(prev_len)
            .min_by(|(ia, a), (ib, b)| {
                let [ax, ay] = a.placement();
                let [cx, cy] = b.placement();
                let da = libm::hypot(ax - bx, ay - by);
                let db = libm::hypot(cx - bx, cy - by);
                da.total_cmp(&db).then_with(|| ia.cmp(ib))
            })
            .map(|(i, _)| i);
        if let Some(i) = nearest {
            blocked.insert(i);
        }
    }
    blocked
}

// ---------------------------------------------------------------------------
// Stage-5 flat pattern auto-layout (orientation, free zone, ESKD scale, PartBreak, sheet-2 overflow)
// ---------------------------------------------------------------------------

/// Result of stage-5 flat pattern auto-layout planning.
#[derive(Clone, Debug, PartialEq)]
pub struct FlatAutoLayoutPlan {
    /// Whether the flat blank must be rotated 90° CCW to satisfy `flat_orientation`.
    pub rotated_90: bool,
    /// Free sheet rectangle used to fit the flat pattern (on the primary sheet or sheet 2).
    pub free_rect: SheetRect,
    /// Chosen standard ESKD scale denominator (model mm per paper mm).
    pub scale: f64,
    /// Recommended bottom-left origin of the flat view in sheet mm.
    pub origin: [f64; 2],
    /// Deterministic automatic breaks along the long axis (0, 1, or 2 breaks).
    pub breaks: Vec<PartBreak>,
    /// True when the primary sheet lacked free space and the flat should be placed on a new sheet.
    pub overflow_to_new_sheet: bool,
}

/// Applies the configured [`FlatViewOrientation`] rule to `flat`, returning the oriented blank
/// and whether a 90° CCW rotation was applied.
pub fn orient_flat_for_drawing<'a>(flat: &'a Flat, mode: FlatViewOrientation) -> (Cow<'a, Flat>, bool) {
    let rotate = match mode {
        FlatViewOrientation::Model => false,
        FlatViewOrientation::Horizontal => flat.size.y > flat.size.x + 1e-4,
        FlatViewOrientation::Vertical => flat.size.x > flat.size.y + 1e-4,
    };
    if rotate { (Cow::Owned(flat.rotated_90_ccw()), true) } else { (Cow::Borrowed(flat), false) }
}

/// Finds the largest axis-aligned free rectangle inside `page.view_area` avoiding all existing
/// non-flat views (inflated by `view_gap_mm`) and `reserved_rects` (stamp, notes, bend table).
pub fn compute_free_flat_zone(page: &DrawingPage, template: &StandardTemplate) -> SheetRect {
    let area = page.view_area;
    let gap = template.view_gap_mm;
    let mut obstacles: Vec<SheetRect> = Vec::new();
    for (view, range) in &page.dimensions.contour_views {
        if *view == DimensionView::Flat {
            continue;
        }
        let mut lo = [f64::INFINITY; 2];
        let mut hi = [f64::NEG_INFINITY; 2];
        for (stroke, _) in &page.dimensions.contours[range.clone()] {
            expand_stroke_bounds(stroke.geometry, &mut lo, &mut hi);
        }
        if lo[0].is_finite() && hi[0] > lo[0] && hi[1] > lo[1] {
            obstacles.push(inflate_rect(SheetRect { x: lo[0], y: lo[1], w: hi[0] - lo[0], h: hi[1] - lo[1] }, gap));
        }
    }
    for r in page.dimensions.reserved_rects.iter().copied().chain(page.bend_table_rect.map(|[x, y, w, h]| SheetRect { x, y, w, h })) {
        obstacles.push(inflate_rect(r, gap * 0.5));
    }

    if obstacles.is_empty() {
        return area;
    }

    let mut xs = vec![area.x, area.x + area.w];
    let mut ys = vec![area.y, area.y + area.h];
    for obs in &obstacles {
        let x0 = obs.x.clamp(area.x, area.x + area.w);
        let x1 = (obs.x + obs.w).clamp(area.x, area.x + area.w);
        let y0 = obs.y.clamp(area.y, area.y + area.h);
        let y1 = (obs.y + obs.h).clamp(area.y, area.y + area.h);
        xs.push(x0);
        xs.push(x1);
        ys.push(y0);
        ys.push(y1);
    }
    dedup_sorted(&mut xs, 1e-3);
    dedup_sorted(&mut ys, 1e-3);

    let nx = xs.len().saturating_sub(1);
    let ny = ys.len().saturating_sub(1);
    if nx == 0 || ny == 0 {
        return SheetRect { x: area.x, y: area.y, w: 0.0, h: 0.0 };
    }

    // Build free cell grid (true = free cell).
    let mut free = vec![vec![true; nx]; ny];
    for (j, row) in free.iter_mut().enumerate() {
        let cy = 0.5 * (ys[j] + ys[j + 1]);
        for (i, cell) in row.iter_mut().enumerate() {
            let cx = 0.5 * (xs[i] + xs[i + 1]);
            *cell = !obstacles.iter().any(|o| cx > o.x && cx < o.x + o.w && cy > o.y && cy < o.y + o.h);
        }
    }

    // Enumerate maximal free rectangles deterministically (small grid: typically < 20×20).
    let mut best = SheetRect { x: area.x, y: area.y, w: 0.0, h: 0.0 };
    let mut best_area = 0.0_f64;
    for j0 in 0..ny {
        let mut col_ok = vec![true; nx];
        for j1 in j0..ny {
            for i in 0..nx {
                col_ok[i] &= free[j1][i];
            }
            let h = ys[j1 + 1] - ys[j0];
            let mut i = 0;
            while i < nx {
                if !col_ok[i] {
                    i += 1;
                    continue;
                }
                let start = i;
                while i < nx && col_ok[i] {
                    i += 1;
                }
                let w = xs[i] - xs[start];
                let a = w * h;
                if a > best_area + 1e-4 {
                    best_area = a;
                    best = SheetRect { x: xs[start], y: ys[j0], w, h };
                }
            }
        }
    }
    best
}

/// Deterministic automatic break planner for a flat pattern along `axis`:
/// projects bends, holes, cutouts, contour steps, and (when enabled) the symmetry axis zone,
/// then inserts 1 break (if the centre is clear) or 2 breaks flanking the symmetry axis / central features
/// until the flat fits cleanly within `avail_paper_mm`.
pub fn plan_flat_auto_breaks(
    flat: &Flat,
    axis: BreakAxis,
    scale: f64,
    avail_paper_mm: f64,
    symmetry: SymmetryAxes,
    template: &StandardTemplate,
) -> Option<Vec<PartBreak>> {
    let settings = &template.automation;
    let long_span = match axis {
        BreakAxis::Horizontal => flat.size.x,
        BreakAxis::Vertical => flat.size.y,
    };
    if long_span <= 1e-3 || scale <= 0.0 || avail_paper_mm <= 1e-3 {
        return None;
    }
    if long_span / scale <= avail_paper_mm + 1e-6 {
        return Some(Vec::new());
    }

    let gap_mm = template.part_break.gap_mm;
    let style = Some(template.part_break.default_style);
    let clearance = settings.break_feature_clearance_mm * scale;
    let min_cut = settings.break_min_cut_mm * scale;

    let coord = |p: Vec2| match axis {
        BreakAxis::Horizontal => p.x,
        BreakAxis::Vertical => p.y,
    };

    // Collect forbidden model-space intervals along `axis`.
    let mut forbidden: Vec<(f64, f64)> = vec![(0.0, clearance), (long_span - clearance, long_span)];

    // 1. Bend lines & bend centers (protect any bend whose projection is bounded or intersects a break).
    for &[a, b] in &flat.bends {
        let lo = coord(a).min(coord(b));
        let hi = coord(a).max(coord(b));
        // A bend line perpendicular to the break axis has lo ≈ hi; protect it with clearance.
        // A bend line spanning the full blank parallel to the break axis (e.g. longitudinal U-channel bend)
        // is allowed to be cut across by a break, just like the outer edges.
        if hi - lo < long_span * 0.75 {
            forbidden.push((lo - clearance, hi + clearance));
        }
    }
    for bc in &flat.bend_centers {
        let lo = coord(bc.ends[0]).min(coord(bc.ends[1]));
        let hi = coord(bc.ends[0]).max(coord(bc.ends[1]));
        if hi - lo < long_span * 0.75 {
            forbidden.push((lo - clearance, hi + clearance));
        }
    }

    // 2. Internal features (holes, slots, cutouts: pieces outside `flat.outer`).
    for (idx, piece) in flat.pieces.iter().enumerate() {
        if flat.outer.contains(&idx) {
            continue;
        }
        if let Some((lo, hi)) = flat_piece_axis_span(piece, axis) {
            forbidden.push((lo - clearance, hi + clearance));
        }
    }

    // 3. Outer contour steps / notches (vertices strictly inside (0, long_span) that are not endpoints of full-span edges).
    for idx in flat.outer.clone() {
        if let Some(piece) = flat.pieces.get(idx) {
            match piece {
                FlatPiece::Line(a, b) => {
                    let ca = coord(*a);
                    let cb = coord(*b);
                    if (ca - cb).abs() < long_span * 0.5 {
                        let lo = ca.min(cb);
                        let hi = ca.max(cb);
                        if lo > clearance * 0.5 && hi < long_span - clearance * 0.5 {
                            forbidden.push((lo - clearance, hi + clearance));
                        }
                    }
                }
                _ => {
                    if let Some((lo, hi)) = flat_piece_axis_span(piece, axis)
                        && hi - lo < long_span * 0.5
                        && lo > clearance * 0.5
                        && hi < long_span - clearance * 0.5
                    {
                        forbidden.push((lo - clearance, hi + clearance));
                    }
                }
            }
        }
    }

    // 4. Protected symmetry axis zone: when `break_protect_symmetry_axis` is enabled and the view
    // has a symmetry axis across the broken direction, protect the central symmetry axis so the
    // planner splits cleanly into 2 symmetric breaks with the centerline preserved in between.
    let has_sym = match axis {
        BreakAxis::Horizontal => symmetry.vertical_x.is_some(),
        BreakAxis::Vertical => symmetry.horizontal_y.is_some(),
    };
    let mid = 0.5 * long_span;
    let protect_sym_centre = settings.break_protect_symmetry_axis && has_sym;
    if protect_sym_centre {
        forbidden.push((mid - clearance, mid + clearance));
    }

    let empty = invert_intervals(forbidden, 0.0, long_span, min_cut);
    if empty.is_empty() {
        return None;
    }

    let try_single = || -> Option<Vec<PartBreak>> {
        let needed_1 = long_span - (avail_paper_mm - gap_mm).max(1.0) * scale;
        if needed_1 < min_cut {
            return None;
        }
        let mut single_candidates: Vec<(f64, f64, f64)> =
            empty.iter().filter(|&&(a, b)| b - a >= needed_1).map(|&(a, b)| (b - a, (0.5 * (a + b) - mid).abs(), a)).collect();
        single_candidates.sort_by(|x, y| x.1.total_cmp(&y.1).then_with(|| y.0.total_cmp(&x.0)).then_with(|| x.2.total_cmp(&y.2)));
        let &(_, _, a) = single_candidates.first()?;
        let &(iv_a, iv_b) = empty.iter().find(|&&(x, _)| (x - a).abs() < 1e-6)?;
        let center = 0.5 * (iv_a + iv_b);
        let start = (center - 0.5 * needed_1).clamp(iv_a, iv_b - needed_1);
        Some(vec![PartBreak { axis, start, end: start + needed_1, gap_mm: Some(gap_mm), style, tilt_deg: 0.0 }])
    };

    let try_pair = || -> Option<Vec<PartBreak>> {
        let needed_2 = long_span - (avail_paper_mm - 2.0 * gap_mm).max(1.0) * scale;
        if needed_2 < 2.0 * min_cut || empty.len() < 2 {
            return None;
        }
        let mut best_pair: Option<(f64, usize, usize)> = None;
        for i in 0..empty.len() {
            let (a0, b0) = empty[i];
            let len0 = b0 - a0;
            for (j, &(a1, b1)) in empty.iter().enumerate().skip(i + 1) {
                let len1 = b1 - a1;
                if len0 + len1 < needed_2 {
                    continue;
                }
                let c0 = 0.5 * (a0 + b0);
                let c1 = 0.5 * (a1 + b1);
                let straddles = c0 < mid && c1 > mid;
                let asym = ((mid - c0) - (c1 - mid)).abs() + if straddles { 0.0 } else { 1000.0 };
                let better = match best_pair {
                    None => true,
                    Some((ba, bi, bj)) => asym < ba - 1e-4 || ((asym - ba).abs() <= 1e-4 && (i, j) < (bi, bj)),
                };
                if better {
                    best_pair = Some((asym, i, j));
                }
            }
        }
        let (_, i, j) = best_pair?;
        let (a0, b0) = empty[i];
        let (a1, b1) = empty[j];
        let len0 = b0 - a0;
        let len1 = b1 - a1;
        let half = 0.5 * needed_2;
        let (cut0, cut1) = if len0 >= half && len1 >= half {
            (half, half)
        } else if len0 < half {
            let c0 = len0.max(min_cut);
            (c0, (needed_2 - c0).min(len1))
        } else {
            let c1 = len1.max(min_cut);
            ((needed_2 - c1).min(len0), c1)
        };
        if cut0 >= min_cut - 1e-6 && cut1 >= min_cut - 1e-6 && cut0 + cut1 >= needed_2 - 1e-4 {
            let s0 = (0.5 * (a0 + b0) - 0.5 * cut0).clamp(a0, b0 - cut0);
            let s1 = (0.5 * (a1 + b1) - 0.5 * cut1).clamp(a1, b1 - cut1);
            Some(vec![
                PartBreak { axis, start: s0, end: s0 + cut0, gap_mm: Some(gap_mm), style, tilt_deg: 0.0 },
                PartBreak { axis, start: s1, end: s1 + cut1, gap_mm: Some(gap_mm), style, tilt_deg: 0.0 },
            ])
        } else {
            None
        }
    };

    if protect_sym_centre { try_pair().or_else(try_single) } else { try_single().or_else(try_pair) }
}

/// Plans orientation, free-zone placement, largest standard ESKD scale by short side,
/// automatic `PartBreak`s along the long side, and optional overflow to a second sheet.
pub fn plan_flat_auto_layout(flat: &Flat, page: &DrawingPage, template: &StandardTemplate) -> Option<FlatAutoLayoutPlan> {
    let settings = &template.automation;
    let (oriented, rotated_90) = orient_flat_for_drawing(flat, settings.flat_orientation);
    let symmetry = if settings.auto_symmetry_axes { detect_flat_symmetry_axes(&oriented) } else { SymmetryAxes::default() };

    let free_rect = compute_free_flat_zone(page, template);
    let gutter = flat_layout_gutter(template);

    if let Some((scale, origin, breaks)) = try_fit_flat_in_rect(&oriented, free_rect, gutter, symmetry, template) {
        return Some(FlatAutoLayoutPlan { rotated_90, free_rect, scale, origin, breaks, overflow_to_new_sheet: false });
    }

    if settings.flat_overflow_to_new_sheet {
        let full_rect = page.view_area;
        if let Some((scale, origin, breaks)) = try_fit_flat_in_rect(&oriented, full_rect, gutter, symmetry, template) {
            return Some(FlatAutoLayoutPlan { rotated_90, free_rect: full_rect, scale, origin, breaks, overflow_to_new_sheet: true });
        }
    }

    None
}

fn flat_layout_gutter(template: &StandardTemplate) -> f64 {
    let text_height = template.text.height_mm;
    let offset = template.dimensions.first_offset();
    let step = template.dimensions.spacing_mm.max(1.0);
    let overrun = template.dimensions.extension(text_height);
    let text_gap = template.dimensions.text_gap(text_height);
    // Reserve enough paper margin on all sides for both overall dimensions (500 / 133,05)
    // and backgauge bend dimensions (18,26*) to sit cleanly between arrows without leader shelves.
    let base = (4.0 * text_height).max(offset + overrun.max(text_gap + text_height)).max(1.5 * template.dimensions.arrow_length_mm);
    (base + step * 1.5).max(22.0)
}

/// Planned base + projection 3D views for an empty drawing sheet.
#[derive(Clone, Debug, PartialEq)]
pub struct InitialViewsPlan {
    pub base_direction: ProjectionDirection,
    pub scale: f64,
    pub base_origin: [f64; 2],
    pub projection_side: ProjectionSide,
    /// Paper gap (mm) between base view and projection view.
    pub view_gap_mm: f64,
    /// Optional automatic `PartBreak`s applied to the projection view when a long profile
    /// (e.g. 1000 mm rolled fairing) would otherwise force a tiny scale.
    pub projection_breaks: Vec<PartBreak>,
}

/// Plans a minimal sufficient pair of 3D views (main view looking at the profile cross-section
/// for extruded profiles, or at the largest planar sheet face for stamped/flanged plates,
/// and one side projection view with automatic `PartBreak` for long profiles) at the largest
/// standard ESKD scale that fits comfortably in `area`.
pub fn plan_initial_sheet_views(body: &Body, area: SheetRect, template: &StandardTemplate) -> Option<InitialViewsPlan> {
    let direction_for_axis = |u: Vec3| -> ProjectionDirection {
        if u.x.abs() >= 0.999 {
            ProjectionDirection::Left
        } else if u.y.abs() >= 0.999 {
            ProjectionDirection::Front
        } else if u.z.abs() >= 0.999 {
            ProjectionDirection::Top
        } else {
            ProjectionDirection::from_normal(u)
        }
    };

    let mut cyl_axes: Vec<Vec3> = Vec::new();
    for face in body.faces() {
        if let Surface::Cylinder(c) = face.surface {
            cyl_axes.push(canonical_unit(c.axis));
        }
    }
    let common_profile_axis =
        if !cyl_axes.is_empty() && cyl_axes.iter().skip(1).all(|a| a.dot(cyl_axes[0]).abs() >= 0.998) { Some(cyl_axes[0]) } else { None };

    let base_direction = if let Some(axis) = common_profile_axis {
        direction_for_axis(axis)
    } else {
        let mut best_plane: Option<(f64, TopoId, Vec3)> = None;
        for (fi, face) in body.faces().iter().enumerate() {
            let Surface::Plane(plane) = face.surface else { continue };
            let area_mm2 = body.face_area(fi as Ix).abs();
            let better = match best_plane {
                None => true,
                Some((best_a, best_id, _)) => area_mm2 > best_a + 1e-4 || ((area_mm2 - best_a).abs() <= 1e-4 && face.id < best_id),
            };
            if better {
                best_plane = Some((area_mm2, face.id, plane.normal));
            }
        }
        match best_plane {
            Some((_, _, n)) => direction_for_axis(canonical_unit(n)),
            None => ProjectionDirection::Front,
        }
    };

    let [vx, vy] = base_direction.camera_frame().ok()?;
    let vz = vx.cross(vy);
    let (lo, hi) = body.bounds();
    let corners = [
        Vec3::new(lo.x, lo.y, lo.z),
        Vec3::new(hi.x, lo.y, lo.z),
        Vec3::new(lo.x, hi.y, lo.z),
        Vec3::new(hi.x, hi.y, lo.z),
        Vec3::new(lo.x, lo.y, hi.z),
        Vec3::new(hi.x, lo.y, hi.z),
        Vec3::new(lo.x, hi.y, hi.z),
        Vec3::new(hi.x, hi.y, hi.z),
    ];
    let range_along = |axis: Vec3| -> (f64, f64) {
        let mut mn = f64::INFINITY;
        let mut mx = f64::NEG_INFINITY;
        for c in corners {
            let p = c.dot(axis);
            mn = mn.min(p);
            mx = mx.max(p);
        }
        (mn, mx)
    };
    let (vx_lo, vx_hi) = range_along(vx);
    let (vy_lo, vy_hi) = range_along(vy);
    let (vz_lo, vz_hi) = range_along(vz);
    let main_w = (vx_hi - vx_lo).max(1e-3);
    let main_h = (vy_hi - vy_lo).max(1e-3);
    let depth = (vz_hi - vz_lo).max(1e-3);

    let first_off = template.dimensions.first_offset();
    let step = template.dimensions.spacing_mm.max(1.0);
    let view_gap =
        if common_profile_axis.is_some() { template.view_gap_mm.max(first_off + step * 2.5) } else { template.view_gap_mm.max(first_off + step) };
    let gutter_x = (first_off + step * 1.5).max(18.0);
    let gutter_top = (first_off + step * 1.5).max(18.0);
    let gutter_bottom = (first_off + step * 2.0 + template.text.height_mm * 2.5).max(24.0);
    let avail_w = area.w - 2.0 * gutter_x;
    let avail_h = area.h - gutter_top - gutter_bottom;
    if avail_w < 15.0 || avail_h < 15.0 {
        return None;
    }

    let fit_side = |side: ProjectionSide| -> Option<(f64, [f64; 2], Vec<PartBreak>)> {
        let gap_mm = template.part_break.gap_mm;
        let break_style = Some(template.part_break.default_style);
        let min_cut_paper = template.automation.break_min_cut_mm;
        let allow_break = common_profile_axis.is_some() && depth > 1.8 * main_w.max(main_h);

        for &scale in &SCALE_DENOMINATORS {
            match side {
                ProjectionSide::Right => {
                    if main_h / scale > avail_h + 1e-6 {
                        continue;
                    }
                    let rem_w = avail_w - main_w / scale - view_gap;
                    if depth / scale <= rem_w + 1e-6 {
                        let total_w = (main_w + depth) / scale + view_gap;
                        let total_h = main_h / scale;
                        let origin = [area.x + gutter_x + 0.5 * (avail_w - total_w), area.y + gutter_bottom + 0.5 * (avail_h - total_h)];
                        return Some((scale, origin, Vec::new()));
                    }
                    if allow_break && rem_w >= 36.0 {
                        let target_w = rem_w.min(60.0);
                        let cut = depth - (target_w - gap_mm).max(12.0) * scale;
                        if cut >= min_cut_paper * scale {
                            let start = 0.5 * (depth - cut);
                            let brk = PartBreak {
                                axis: BreakAxis::Horizontal,
                                start,
                                end: start + cut,
                                gap_mm: Some(gap_mm),
                                style: break_style,
                                tilt_deg: 0.0,
                            };
                            let total_w = main_w / scale + view_gap + target_w;
                            let total_h = main_h / scale;
                            let origin = [area.x + gutter_x + 0.5 * (avail_w - total_w), area.y + gutter_bottom + 0.5 * (avail_h - total_h)];
                            return Some((scale, origin, vec![brk]));
                        }
                    }
                }
                ProjectionSide::Below => {
                    if main_w / scale > avail_w + 1e-6 {
                        continue;
                    }
                    let rem_h = avail_h - main_h / scale - view_gap;
                    if depth / scale <= rem_h + 1e-6 {
                        let total_w = main_w / scale;
                        let total_h = (main_h + depth) / scale + view_gap;
                        let origin = [
                            area.x + gutter_x + 0.5 * (avail_w - total_w),
                            area.y + gutter_bottom + 0.5 * (avail_h - total_h) + depth / scale + view_gap,
                        ];
                        return Some((scale, origin, Vec::new()));
                    }
                    if allow_break && rem_h >= 36.0 {
                        let target_h = rem_h.min(60.0);
                        let cut = depth - (target_h - gap_mm).max(12.0) * scale;
                        if cut >= min_cut_paper * scale {
                            let start = 0.5 * (depth - cut);
                            let brk = PartBreak {
                                axis: BreakAxis::Vertical,
                                start,
                                end: start + cut,
                                gap_mm: Some(gap_mm),
                                style: break_style,
                                tilt_deg: 0.0,
                            };
                            let total_w = main_w / scale;
                            let total_h = main_h / scale + view_gap + target_h;
                            let origin = [
                                area.x + gutter_x + 0.5 * (avail_w - total_w),
                                area.y + gutter_bottom + 0.5 * (avail_h - total_h) + target_h + view_gap,
                            ];
                            return Some((scale, origin, vec![brk]));
                        }
                    }
                }
                _ => return None,
            }
        }
        None
    };

    let right = fit_side(ProjectionSide::Right);
    let below = fit_side(ProjectionSide::Below);
    let (projection_side, scale, base_origin, projection_breaks) = match (right, below) {
        (Some((sr, or, br)), Some((sb, ob, bb))) => {
            if sr <= sb + 1e-6 {
                (ProjectionSide::Right, sr, or, br)
            } else {
                (ProjectionSide::Below, sb, ob, bb)
            }
        }
        (Some((sr, or, br)), None) => (ProjectionSide::Right, sr, or, br),
        (None, Some((sb, ob, bb))) => (ProjectionSide::Below, sb, ob, bb),
        (None, None) => return None,
    };

    Some(InitialViewsPlan { base_direction, scale, base_origin, projection_side, view_gap_mm: view_gap, projection_breaks })
}

/// Synthesizes editable [`DrawingAnnotation::Linear`] annotations on `DimensionView::Flat`
/// for the flat pattern's overall extents and (when `auto_dimension_bends` is enabled) all bend
/// backgauge distances (horizontal, vertical, and oblique), so every dimension on the flat view
/// can be selected, dragged, edited, and deleted interactively.
pub fn synthesize_flat_dimensions(
    flat: &Flat,
    page: &DrawingPage,
    template: &StandardTemplate,
    auto_dimension_bends: bool,
) -> Vec<DrawingAnnotation> {
    let Some(geom) = page.dimension_views.get(&DimensionView::Flat) else { return Vec::new() };
    let Some([x, y, w, h]) = page.view_contour_rect(DimensionView::Flat) else { return Vec::new() };
    let area = page.view_area;
    let offset = template.dimensions.first_offset();
    let step = template.dimensions.spacing_mm.max(1.0);
    let text_h = template.text.height_mm.max(2.5);
    let pad_h = text_h * 1.1;

    let mut added = Vec::new();
    let mut placed_boxes: Vec<SheetRect> = Vec::new();
    let rects_hit = |a: SheetRect, b: SheetRect| a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
    let inside_area =
        |r: SheetRect| r.x >= area.x - 0.5 && r.y >= area.y - 0.5 && r.x + r.w <= area.x + area.w + 0.5 && r.y + r.h <= area.y + area.h + 0.5;
    let contour_boxes: Vec<SheetRect> = page
        .dimensions
        .contour_views
        .iter()
        .find(|(v, _)| *v == DimensionView::Flat)
        .map(|(_, range)| {
            page.dimensions.contours[range.clone()]
                .iter()
                .filter_map(|(s, _)| {
                    let mut lo = [f64::INFINITY; 2];
                    let mut hi = [f64::NEG_INFINITY; 2];
                    expand_stroke_bounds(s.geometry, &mut lo, &mut hi);
                    lo[0].is_finite().then_some(SheetRect { x: lo[0], y: lo[1], w: (hi[0] - lo[0]).max(0.2), h: (hi[1] - lo[1]).max(0.2) })
                })
                .collect()
        })
        .unwrap_or_default();
    let hits_contour = |r: SheetRect| contour_boxes.iter().any(|&c| rects_hit(r, c));

    // 1. Overall horizontal extent (`flat.size.x`) above the view.
    let h_targets: Vec<(TopoId, AnchorKind, [f64; 2])> = geom.targets(LinearDirection::Horizontal).map(|(id, k, pts)| (id, k, pts[0])).collect();
    if let (Some(&(l_id, l_kind, _)), Some(&(r_id, r_kind, _))) = (
        h_targets.iter().min_by(|a, b| a.2[0].total_cmp(&b.2[0]).then_with(|| a.0.cmp(&b.0))),
        h_targets.iter().max_by(|a, b| a.2[0].total_cmp(&b.2[0]).then_with(|| b.0.cmp(&a.0))),
    ) && (l_id, l_kind) != (r_id, r_kind)
    {
        let placement = [x + w * 0.5, y + h + offset];
        let dim = DrawingDimension {
            view: DimensionView::Flat,
            anchors: [Anchor { id: format!("{l_id:?}"), kind: l_kind }, Anchor { id: format!("{r_id:?}"), kind: r_kind }],
            direction: LinearDirection::Horizontal,
            placement,
            square: false,
            from_zero: false,
            reference: false,
            no_removal: false,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            note: None,
            note_below: None,
            role: Default::default(),
            qualifier: Default::default(),
            surface_link: Default::default(),
            tolerance: None,
        };
        if geom.resolve(&dim).is_some() {
            placed_boxes.push(SheetRect { x, y: placement[1] - pad_h, w: w.max(20.0), h: pad_h * 2.4 });
            added.push(DrawingAnnotation::Linear(dim));
        }
    }

    // 2. Overall vertical extent (`flat.size.y`) to the right of the view.
    let v_targets: Vec<(TopoId, AnchorKind, [f64; 2])> = geom.targets(LinearDirection::Vertical).map(|(id, k, pts)| (id, k, pts[0])).collect();
    if let (Some(&(b_id, b_kind, _)), Some(&(t_id, t_kind, _))) = (
        v_targets.iter().min_by(|a, b| a.2[1].total_cmp(&b.2[1]).then_with(|| a.0.cmp(&b.0))),
        v_targets.iter().max_by(|a, b| a.2[1].total_cmp(&b.2[1]).then_with(|| b.0.cmp(&a.0))),
    ) && (b_id, b_kind) != (t_id, t_kind)
    {
        let placement = [x + w + offset, y + h * 0.5];
        let dim = DrawingDimension {
            view: DimensionView::Flat,
            anchors: [Anchor { id: format!("{b_id:?}"), kind: b_kind }, Anchor { id: format!("{t_id:?}"), kind: t_kind }],
            direction: LinearDirection::Vertical,
            placement,
            square: false,
            from_zero: false,
            reference: false,
            no_removal: false,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            note: None,
            note_below: None,
            role: Default::default(),
            qualifier: Default::default(),
            surface_link: Default::default(),
            tolerance: None,
        };
        if geom.resolve(&dim).is_some() {
            placed_boxes.push(SheetRect { x: placement[0] - pad_h, y, w: pad_h * 2.4, h: h.max(20.0) });
            added.push(DrawingAnnotation::Linear(dim));
        }
    }

    if !auto_dimension_bends {
        return added;
    }

    let groups = flat.bend_groups();
    let mut bend_dims = mcadr_bends::compute_flat_bend_dimensions(flat, &groups);
    if bend_dims.is_empty() {
        return added;
    }
    bend_dims.sort_by(|a, b| a.distance_mm.total_cmp(&b.distance_mm).then_with(|| a.order.cmp(&b.order)));

    let edge_targets: Vec<(TopoId, [[f64; 2]; 2])> = geom.edge_targets().collect();
    let point = |p: Vec2| geom.transform.paper(p.into());
    let find_edge_anchor = |seg_model: [Vec2; 2], preferred_ids: &[TopoId]| -> Option<Anchor> {
        let s0 = point(seg_model[0]);
        let s1 = point(seg_model[1]);
        let smid = [(s0[0] + s1[0]) * 0.5, (s0[1] + s1[1]) * 0.5];
        let sdx = s1[0] - s0[0];
        let sdy = s1[1] - s0[1];
        let slen = libm::hypot(sdx, sdy).max(1e-6);
        let (sux, suy) = (sdx / slen, sdy / slen);
        let mut best: Option<(f64, TopoId)> = None;
        for &(id, [e0, e1]) in &edge_targets {
            let edx = e1[0] - e0[0];
            let edy = e1[1] - e0[1];
            let elen = libm::hypot(edx, edy);
            if elen < 1e-4 {
                continue;
            }
            let cross = ((edx / elen) * suy - (edy / elen) * sux).abs();
            if cross > 0.02 {
                continue;
            }
            let emid = [(e0[0] + e1[0]) * 0.5, (e0[1] + e1[1]) * 0.5];
            let perp = ((emid[0] - s0[0]) * (-suy) + (emid[1] - s0[1]) * sux).abs();
            if perp > 0.5 {
                continue;
            }
            let d_mid = libm::hypot(emid[0] - smid[0], emid[1] - smid[1]);
            let bonus = if preferred_ids.contains(&id) { -1000.0 } else { 0.0 };
            let score = perp * 10.0 + d_mid + bonus;
            if best.is_none_or(|(bs, bid)| score < bs - 1e-6 || ((score - bs).abs() <= 1e-6 && id < bid)) {
                best = Some((score, id));
            }
        }
        best.map(|(_, id)| Anchor { id: format!("{id:?}"), kind: AnchorKind::Edge })
    };

    let dim_box = |a: [f64; 2], b: [f64; 2], placement: [f64; 2], direction: LinearDirection| -> SheetRect {
        match direction {
            LinearDirection::Horizontal => {
                let x0 = a[0].min(b[0]).min(placement[0] - 10.0);
                let x1 = a[0].max(b[0]).max(placement[0] + 10.0);
                SheetRect { x: x0, y: placement[1] - pad_h, w: (x1 - x0).max(20.0), h: pad_h * 2.2 }
            }
            LinearDirection::Vertical => {
                let y0 = a[1].min(b[1]).min(placement[1] - 10.0);
                let y1 = a[1].max(b[1]).max(placement[1] + 10.0);
                SheetRect { x: placement[0] - pad_h, y: y0, w: pad_h * 2.2, h: (y1 - y0).max(20.0) }
            }
            LinearDirection::Aligned => {
                let span = libm::hypot(b[0] - a[0], b[1] - a[1]).max(16.0);
                let half = (span * 0.5).max(8.0);
                SheetRect { x: placement[0] - half, y: placement[1] - half.min(pad_h * 1.4), w: half * 2.0, h: (half.min(pad_h * 1.4)) * 2.0 }
            }
        }
    };

    let mut vert_left_tier = 0usize;
    let mut vert_right_tier = 0usize;
    let mut horiz_below_tier = 0usize;
    let mut horiz_above_tier = 0usize;
    for d in &bend_dims {
        let Some(ref_anchor) = find_edge_anchor(d.reference_edge, &[]) else { continue };
        let Some(bend_anchor) = find_edge_anchor(d.bend_ends, &d.faces) else { continue };
        let vx = d.bend_ends[1].x - d.bend_ends[0].x;
        let vy = d.bend_ends[1].y - d.bend_ends[0].y;
        let len = libm::hypot(vx, vy);
        if !len.is_finite() || len < 1e-3 {
            continue;
        }
        let (direction, placement, bbox) = if vx.abs() <= 1e-3 * len {
            let a =
                if point(d.reference_edge[0])[1] <= point(d.reference_edge[1])[1] { point(d.reference_edge[0]) } else { point(d.reference_edge[1]) };
            let b = if point(d.bend_ends[0])[1] <= point(d.bend_ends[1])[1] { point(d.bend_ends[0]) } else { point(d.bend_ends[1]) };
            let ref_left = (d.reference_edge[0].x + d.reference_edge[1].x) < (d.bend_ends[0].x + d.bend_ends[1].x);
            let tier = if ref_left {
                let t = vert_left_tier;
                vert_left_tier += 1;
                t
            } else {
                let t = vert_right_tier;
                vert_right_tier += 1;
                t
            };
            let default_y = y - offset - (tier as f64) * step;
            let local_y = a[1].min(b[1]) - offset - (tier as f64) * step;
            let place_y = if a[1].min(b[1]) > y + offset * 1.5 {
                let c_place = [(a[0] + b[0]) * 0.5, local_y];
                let c_box = dim_box(a, b, c_place, LinearDirection::Horizontal);
                if inside_area(c_box) && !hits_contour(c_box) && !placed_boxes.iter().any(|&r| rects_hit(c_box, r)) { local_y } else { default_y }
            } else {
                default_y
            };
            let p = [(a[0] + b[0]) * 0.5, place_y];
            (LinearDirection::Horizontal, p, dim_box(a, b, p, LinearDirection::Horizontal))
        } else if vy.abs() <= 1e-3 * len {
            let a =
                if point(d.reference_edge[0])[0] <= point(d.reference_edge[1])[0] { point(d.reference_edge[0]) } else { point(d.reference_edge[1]) };
            let b = if point(d.bend_ends[0])[0] <= point(d.bend_ends[1])[0] { point(d.bend_ends[0]) } else { point(d.bend_ends[1]) };
            let ref_below = (d.reference_edge[0].y + d.reference_edge[1].y) < (d.bend_ends[0].y + d.bend_ends[1].y);
            let tier = if ref_below {
                let t = horiz_below_tier;
                horiz_below_tier += 1;
                t
            } else {
                let t = horiz_above_tier;
                horiz_above_tier += 1;
                t
            };
            let default_x = x - offset - (tier as f64) * step;
            let local_x = a[0].min(b[0]) - offset - (tier as f64) * step;
            let place_x = if a[0].min(b[0]) > x + offset * 1.5 {
                let c_place = [local_x, (a[1] + b[1]) * 0.5];
                let c_box = dim_box(a, b, c_place, LinearDirection::Vertical);
                if inside_area(c_box) && !hits_contour(c_box) && !placed_boxes.iter().any(|&r| rects_hit(c_box, r)) { local_x } else { default_x }
            } else {
                default_x
            };
            let p = [place_x, (a[1] + b[1]) * 0.5];
            (LinearDirection::Vertical, p, dim_box(a, b, p, LinearDirection::Vertical))
        } else {
            let dir = Vec2::new(vx / len, vy / len);
            let proj = |p: Vec2| p.x * dir.x + p.y * dir.y;
            let ref_s0 = proj(d.reference_edge[0]);
            let ref_s1 = proj(d.reference_edge[1]);
            let (ref_s_min, ref_s_max) = (ref_s0.min(ref_s1), ref_s0.max(ref_s1));
            let bend_s0 = proj(d.bend_ends[0]);
            let bend_s1 = proj(d.bend_ends[1]);
            let (bend_s_min, bend_s_max) = (bend_s0.min(bend_s1), bend_s0.max(bend_s1));
            let point_on_line_at_s = |p0: Vec2, s: f64| {
                let s0 = proj(p0);
                Vec2::new(p0.x + dir.x * (s - s0), p0.y + dir.y * (s - s0))
            };
            let mut best: Option<(f64, [f64; 2], SheetRect)> = None;
            for use_max_end in [false, true] {
                let sign = if use_max_end { 1.0 } else { -1.0 };
                let s_outer = if use_max_end { ref_s_max.max(bend_s_max) } else { ref_s_min.min(bend_s_min) };
                let a_outer = point(point_on_line_at_s(d.reference_edge[0], s_outer));
                let b_outer = point(point_on_line_at_s(d.bend_ends[0], s_outer));
                let mid_outer = [(a_outer[0] + b_outer[0]) * 0.5, (a_outer[1] + b_outer[1]) * 0.5];
                for tier in 0..3usize {
                    let off = offset + (tier as f64) * step;
                    let p = [mid_outer[0] + sign * dir.x * off, mid_outer[1] + sign * dir.y * off];
                    let cand_box = dim_box(a_outer, b_outer, p, LinearDirection::Aligned);
                    let mut penalty = (tier as f64) * 15.0;
                    if !inside_area(cand_box) {
                        penalty += 1000.0;
                    }
                    if hits_contour(cand_box) {
                        penalty += 500.0;
                    }
                    let dim_hits = placed_boxes.iter().filter(|&&r| rects_hit(cand_box, r)).count();
                    penalty += (dim_hits as f64) * 200.0;
                    if best.is_none_or(|(bp, _, _)| penalty < bp - 1e-6) {
                        best = Some((penalty, p, cand_box));
                    }
                }
            }
            let Some((_, p, b)) = best else { continue };
            (LinearDirection::Aligned, p, b)
        };

        let dim = DrawingDimension {
            view: DimensionView::Flat,
            anchors: [ref_anchor, bend_anchor],
            direction,
            placement,
            square: false,
            from_zero: false,
            reference: true,
            no_removal: false,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            note: None,
            note_below: None,
            role: Default::default(),
            qualifier: Default::default(),
            surface_link: Default::default(),
            tolerance: None,
        };
        if geom.resolve(&dim).is_some() {
            placed_boxes.push(bbox);
            added.push(DrawingAnnotation::Linear(dim));
        }
    }

    added
}

fn try_fit_flat_in_rect(
    flat: &Flat,
    rect: SheetRect,
    gutter: f64,
    symmetry: SymmetryAxes,
    template: &StandardTemplate,
) -> Option<(f64, [f64; 2], Vec<PartBreak>)> {
    let avail_w = rect.w - 2.0 * gutter;
    let avail_h = rect.h - 2.0 * gutter;
    if avail_w < 15.0 || avail_h < 15.0 {
        return None;
    }

    let settings = &template.automation;
    let horizontal_long = flat.size.x >= flat.size.y;
    let long_axis = if horizontal_long { BreakAxis::Horizontal } else { BreakAxis::Vertical };
    let (short_model, avail_short, avail_long) = if horizontal_long { (flat.size.y, avail_h, avail_w) } else { (flat.size.x, avail_w, avail_h) };

    if settings.flat_auto_scale_by_short_side {
        for &scale in &SCALE_DENOMINATORS {
            if short_model / scale > avail_short + 1e-6 {
                continue;
            }
            if flat.size.x / scale <= avail_w + 1e-6 && flat.size.y / scale <= avail_h + 1e-6 {
                let w_mm = flat.size.x / scale;
                let h_mm = flat.size.y / scale;
                let origin = [rect.x + 0.5 * (rect.w - w_mm), rect.y + 0.5 * (rect.h - h_mm)];
                return Some((scale, origin, Vec::new()));
            }
            if settings.flat_auto_break
                && let Some(breaks) = plan_flat_auto_breaks(flat, long_axis, scale, avail_long, symmetry, template)
            {
                let cut_model: f64 = breaks.iter().map(|b| (b.end - b.start).max(0.0)).sum();
                let gaps_mm: f64 = breaks.iter().map(|b| b.gap_mm.unwrap_or(template.part_break.gap_mm)).sum();
                let w_mm = if horizontal_long { (flat.size.x - cut_model) / scale + gaps_mm } else { flat.size.x / scale };
                let h_mm = if horizontal_long { flat.size.y / scale } else { (flat.size.y - cut_model) / scale + gaps_mm };
                let origin = [rect.x + 0.5 * (rect.w - w_mm), rect.y + 0.5 * (rect.h - h_mm)];
                return Some((scale, origin, breaks));
            }
        }
    }

    // Fallback: standard fit without breaks.
    let scale = SCALE_DENOMINATORS.iter().copied().find(|&d| flat.size.x / d <= avail_w + 1e-6 && flat.size.y / d <= avail_h + 1e-6)?;
    let w_mm = flat.size.x / scale;
    let h_mm = flat.size.y / scale;
    let origin = [rect.x + 0.5 * (rect.w - w_mm), rect.y + 0.5 * (rect.h - h_mm)];
    Some((scale, origin, Vec::new()))
}

fn flat_piece_axis_span(piece: &FlatPiece, axis: BreakAxis) -> Option<(f64, f64)> {
    let c = |p: Vec2| match axis {
        BreakAxis::Horizontal => p.x,
        BreakAxis::Vertical => p.y,
    };
    match piece {
        FlatPiece::Line(a, b) => Some((c(*a).min(c(*b)), c(*a).max(c(*b)))),
        FlatPiece::Circle { center, radius } => {
            let m = c(*center);
            Some((m - *radius, m + *radius))
        }
        FlatPiece::Arc { center, radius, .. } => {
            let m = c(*center);
            Some((m - *radius, m + *radius))
        }
        FlatPiece::Polyline(pts) | FlatPiece::Spline { control_points: pts, .. } => {
            let mut lo = f64::INFINITY;
            let mut hi = f64::NEG_INFINITY;
            for &p in pts {
                let v = c(p);
                lo = lo.min(v);
                hi = hi.max(v);
            }
            lo.is_finite().then_some((lo, hi))
        }
    }
}

fn dedup_sorted(vals: &mut Vec<f64>, tol: f64) {
    vals.sort_by(f64::total_cmp);
    let mut out: Vec<f64> = Vec::with_capacity(vals.len());
    for v in vals.drain(..) {
        if out.last().is_none_or(|&prev| (v - prev).abs() > tol) {
            out.push(v);
        }
    }
    *vals = out;
}

fn invert_intervals(mut forbidden: Vec<(f64, f64)>, lo: f64, hi: f64, min_len: f64) -> Vec<(f64, f64)> {
    forbidden.retain(|(a, b)| b > a);
    for (a, b) in &mut forbidden {
        *a = a.clamp(lo, hi);
        *b = b.clamp(lo, hi);
    }
    forbidden.sort_by(|x, y| x.0.total_cmp(&y.0).then_with(|| x.1.total_cmp(&y.1)));
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for (a, b) in forbidden {
        if let Some(last) = merged.last_mut()
            && a <= last.1 + 1e-6
        {
            last.1 = last.1.max(b);
        } else {
            merged.push((a, b));
        }
    }
    let mut empty = Vec::new();
    let mut cursor = lo;
    for (a, b) in merged {
        if a - cursor >= min_len {
            empty.push((cursor, a));
        }
        cursor = cursor.max(b);
    }
    if hi - cursor >= min_len {
        empty.push((cursor, hi));
    }
    empty
}

// ---------------------------------------------------------------------------
// Internal geometry helpers (all deterministic, BTreeMap/BTreeSet)
// ---------------------------------------------------------------------------

fn build_face_adjacency(body: &Body) -> BTreeMap<Ix, BTreeSet<Ix>> {
    let mut adj: BTreeMap<Ix, BTreeSet<Ix>> = BTreeMap::new();
    for edge in body.edges() {
        let he0 = &body.half_edges()[edge.half as usize];
        let he1 = &body.half_edges()[he0.twin as usize];
        let f0 = body.loops()[he0.loop_ix as usize].face;
        let f1 = body.loops()[he1.loop_ix as usize].face;
        if f0 != f1 {
            adj.entry(f0).or_default().insert(f1);
            adj.entry(f1).or_default().insert(f0);
        }
    }
    adj
}

fn adjacent_flange_faces(body: &Body, adj: &BTreeMap<Ix, BTreeSet<Ix>>, face_ix: Ix, bend_axis: Vec3) -> Vec<(Ix, Vec3)> {
    let Some(neighbors) = adj.get(&face_ix) else { return Vec::new() };
    let mut out = Vec::new();
    for &n in neighbors {
        if let Surface::Plane(plane) = body.faces()[n as usize].surface
            && plane.normal.dot(bend_axis).abs() <= 1e-3
        {
            out.push((n, plane.normal));
        }
    }
    out
}

fn adjacent_parallel_cylinders(body: &Body, adj: &BTreeMap<Ix, BTreeSet<Ix>>, face_ix: Ix, bend_axis: Vec3) -> Vec<(Ix, f64)> {
    let Some(neighbors) = adj.get(&face_ix) else { return Vec::new() };
    let mut out = Vec::new();
    for &n in neighbors {
        if let Surface::Cylinder(cyl) = body.faces()[n as usize].surface
            && canonical_unit(cyl.axis).dot(bend_axis).abs() >= 0.998
        {
            out.push((n, cyl.radius));
        }
    }
    out
}

fn common_edge_point(body: &Body, face_a: Ix, face_b: Ix) -> Option<Vec3> {
    for edge in body.edges() {
        let he0 = &body.half_edges()[edge.half as usize];
        let he1 = &body.half_edges()[he0.twin as usize];
        let f0 = body.loops()[he0.loop_ix as usize].face;
        let f1 = body.loops()[he1.loop_ix as usize].face;
        if (f0 == face_a && f1 == face_b) || (f0 == face_b && f1 == face_a) {
            return Some((body.vertices()[he0.origin as usize].point + body.vertices()[he1.origin as usize].point) * 0.5);
        }
    }
    None
}

fn radial_direction(point: Vec3, origin: Vec3, axis: Vec3) -> Option<Vec3> {
    let delta = point - origin;
    let radial = delta - axis * delta.dot(axis);
    let len = vec3_len(radial);
    (len > 1e-9).then(|| radial * (1.0 / len))
}

/// Angle between a planar flange and the tangent of an adjoining rolled arc.
fn rolled_flange_bend_angle(body: &Body, plane_host: Ix, flange_ix: Ix, roll_ix: Ix, axis: Vec3, flange_tangent: Vec3) -> Option<f64> {
    let (Surface::Cylinder(host_cyl), Surface::Cylinder(roll_cyl)) =
        (body.faces()[plane_host as usize].surface, body.faces()[roll_ix as usize].surface)
    else {
        return None;
    };
    let roll_point = common_edge_point(body, plane_host, roll_ix)?;
    let flange_point = common_edge_point(body, plane_host, flange_ix)?;
    let roll_radial = radial_direction(roll_point, roll_cyl.origin, axis)?;
    let host_radial = radial_direction(roll_point, host_cyl.origin, axis)?;
    let r_flange = radial_direction(flange_point, host_cyl.origin, axis)?;
    let mut delta = libm::atan2(axis.dot(r_flange.cross(host_radial)), r_flange.dot(host_radial));
    if delta > std::f64::consts::PI {
        delta -= std::f64::consts::TAU;
    } else if delta < -std::f64::consts::PI {
        delta += std::f64::consts::TAU;
    }
    let mut sign = if delta < 0.0 { -1.0 } else { 1.0 };
    if (axis.cross(r_flange) * sign).dot(flange_tangent) > 0.0 {
        sign = -sign;
    }
    // At a tangent join the fillet and rolled-arc radials can point in opposite directions;
    // keep the rolled-arc ray aligned with the fillet's direction of travel from the flange.
    let mut roll_away = axis.cross(roll_radial) * sign;
    if roll_radial.dot(host_radial) < 0.0 {
        roll_away = -roll_away;
    }
    let roll_len = vec3_len(roll_away);
    let tangent_len = vec3_len(flange_tangent);
    if roll_len <= 1e-9 || tangent_len <= 1e-9 {
        return None;
    }
    let dot = (flange_tangent * (1.0 / tangent_len)).dot(roll_away * (1.0 / roll_len)).clamp(-1.0, 1.0);
    Some(libm::acos(dot).to_degrees().clamp(0.0, 180.0))
}

#[allow(clippy::too_many_arguments)]
fn build_flange_info(
    body: &Body,
    face_ix: Ix,
    bend_axis: Vec3,
    bend_origin: Vec3,
    outer_r: f64,
    inner_r: f64,
    mode: BendFlangeDimMode,
    angle_deg: f64,
) -> FlangeFace3D {
    let face = &body.faces()[face_ix as usize];
    let normal = face.surface.plane().map_or(Vec3::new(0.0, 0.0, 1.0), |p| p.normal);
    let mut tangent_dir = normal.cross(bend_axis);
    let t_len = vec3_len(tangent_dir);
    if t_len > 1e-9 {
        tangent_dir = tangent_dir * (1.0 / t_len);
    }

    // Collect vertices of this flange to orient `tangent_dir` away from `bend_origin` and find the farthest parallel edge.
    let mut centroid = Vec3::new(0.0, 0.0, 0.0);
    let mut vcount = 0usize;
    for l in body.face_loops(face_ix) {
        for p in body.loop_points(l) {
            centroid = centroid + p;
            vcount += 1;
        }
    }
    if vcount > 0 {
        centroid = centroid * (1.0 / (vcount as f64));
        if (centroid - bend_origin).dot(tangent_dir) < 0.0 {
            tangent_dir = -tangent_dir;
        }
    }

    let mut max_proj = 0.0_f64;
    let mut outer_edge_id: Option<TopoId> = None;
    for l in body.face_loops(face_ix) {
        for he_ix in body.loop_half_edges(l) {
            let he = &body.half_edges()[he_ix as usize];
            let edge = &body.edges()[he.edge as usize];
            if body.edge_curve(edge).is_some() {
                continue;
            }
            let p0 = body.vertices()[he.origin as usize].point;
            let p1 = body.vertices()[body.half_edges()[he.twin as usize].origin as usize].point;
            let dir = p1 - p0;
            let d_len = vec3_len(dir);
            if d_len <= 1e-6 {
                continue;
            }
            if (dir * (1.0 / d_len)).dot(bend_axis).abs() >= 0.995 {
                let mid = (p0 + p1) * 0.5;
                let proj = (mid - bend_origin).dot(tangent_dir);
                if proj > max_proj + 1e-4 {
                    max_proj = proj;
                    outer_edge_id = Some(edge.id);
                }
            }
        }
    }

    // Distance from bend axis to theoretical sharp vertex: R * tan((180° - angle) / 2).
    // Equals R for 90° bends and matches the theoretical intersection for obtuse/acute bends.
    let half_sweep_rad = ((180.0 - angle_deg).clamp(1.0, 179.0) * 0.5).to_radians();
    let tan_half = libm::tan(half_sweep_rad);
    let rad_add = match mode {
        BendFlangeDimMode::Outer => outer_r * tan_half,
        BendFlangeDimMode::Inner => inner_r * tan_half,
    };
    let length_mm = if max_proj > 1e-4 { max_proj + rad_add } else { 0.0 };

    FlangeFace3D { face_id: face.id, normal, tangent_dir, outer_edge_id, length_mm }
}

fn detect_flat_sheet_thickness(body: &Body) -> Option<(f64, Vec3, [TopoId; 2])> {
    let mut planes: Vec<(f64, Ix, Vec3, Vec3)> = Vec::new();
    for (fi, face) in body.faces().iter().enumerate() {
        let Surface::Plane(p) = face.surface else { continue };
        let area = body.face_area(fi as Ix).abs();
        if area > 1e-3 {
            let n_len = vec3_len(p.normal);
            if n_len > 1e-9 {
                planes.push((area, fi as Ix, p.normal * (1.0 / n_len), p.origin));
            }
        }
    }
    planes.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| body.faces()[a.1 as usize].id.cmp(&body.faces()[b.1 as usize].id)));
    for i in 0..planes.len() {
        let (area_i, fi, ni, oi) = planes[i];
        for &(area_j, fj, nj, oj) in &planes[i + 1..] {
            if ni.dot(nj) <= -0.999 && (area_i - area_j).abs() <= area_i * 0.25 {
                let dist = (oi - oj).dot(ni).abs();
                if dist > 0.05 && dist <= 50.0 {
                    let mut pair = [body.faces()[fi as usize].id, body.faces()[fj as usize].id];
                    pair.sort();
                    return Some((dist, canonical_unit(ni), pair));
                }
            }
        }
    }
    None
}

fn all_thickness_face_pairs(body: &Body, thickness: f64) -> Vec<(Vec3, [TopoId; 2])> {
    let mut planes: Vec<(f64, Ix, Vec3, Vec3)> = Vec::new();
    for (fi, face) in body.faces().iter().enumerate() {
        let Surface::Plane(p) = face.surface else { continue };
        let n_len = vec3_len(p.normal);
        if n_len > 1e-9 {
            planes.push((body.face_area(fi as Ix).abs(), fi as Ix, p.normal * (1.0 / n_len), p.origin));
        }
    }
    planes.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| body.faces()[a.1 as usize].id.cmp(&body.faces()[b.1 as usize].id)));
    let mut out = Vec::new();
    let mut seen: BTreeSet<[TopoId; 2]> = BTreeSet::new();
    for i in 0..planes.len() {
        let (_, fi, ni, oi) = planes[i];
        for &(_, fj, nj, oj) in &planes[i + 1..] {
            if ni.dot(nj).abs() >= 0.999 && ((oi - oj).dot(ni).abs() - thickness).abs() <= 0.05 {
                let mut pair = [body.faces()[fi as usize].id, body.faces()[fj as usize].id];
                pair.sort();
                if seen.insert(pair) {
                    out.push((canonical_unit(ni), pair));
                }
            }
        }
    }
    out
}

fn find_thickness_face_pair(body: &Body, thickness: f64) -> Option<(Vec3, [TopoId; 2])> {
    all_thickness_face_pairs(body, thickness).into_iter().next()
}

fn vec3_len(v: Vec3) -> f64 {
    libm::sqrt(v.dot(v))
}

fn canonical_unit(v: Vec3) -> Vec3 {
    let len = vec3_len(v);
    if len <= 1e-12 {
        return Vec3::new(0.0, 0.0, 1.0);
    }
    let u = v * (1.0 / len);
    if u.x < -1e-6 || (u.x.abs() <= 1e-6 && (u.y < -1e-6 || (u.y.abs() <= 1e-6 && u.z < 0.0))) { -u } else { u }
}

fn quant_vec3(v: Vec3, tol: f64) -> [i64; 3] {
    [(v.x / tol).round() as i64, (v.y / tol).round() as i64, (v.z / tol).round() as i64]
}

fn is_world_aligned(n: Vec3) -> bool {
    let len = vec3_len(n);
    if len <= 1e-9 {
        return false;
    }
    let u = n * (1.0 / len);
    u.x.abs() >= 0.999 || u.y.abs() >= 0.999 || u.z.abs() >= 0.999
}

fn count_visible_supports(page: &DrawingPage, view: DimensionView, ids: &[TopoId]) -> usize {
    if ids.is_empty() {
        return 0;
    }
    let Some(range) = page.dimensions.contour_views.iter().find(|(v, _)| *v == view).map(|(_, r)| r.clone()) else {
        return 0;
    };
    let visible: BTreeSet<TopoId> = page.dimensions.contours[range].iter().filter_map(|(_, src)| *src).collect();
    ids.iter().filter(|id| visible.contains(id)).count()
}

fn linear_annotation_nominal(page: &DrawingPage, dim: &super::dimensions::DrawingDimension) -> Option<f64> {
    let geom = page.dimension_views.get(&dim.view)?;
    let resolve_pt = |anchor: &super::dimensions::Anchor| -> Option<Vec2> {
        let id = geom
            .targets(dim.direction)
            .find(|(tid, kind, _)| format!("{tid:?}") == anchor.id && *kind == anchor.kind)
            .map(|(_, _, pts)| Vec2::from(pts[0]));
        if id.is_some() {
            return id;
        }
        // Fallback: match by id regardless of kind when anchor is an edge endpoint.
        geom.targets(dim.direction).find(|(tid, _, _)| format!("{tid:?}") == anchor.id).map(|(_, _, pts)| Vec2::from(pts[0]))
    };
    let a = resolve_pt(&dim.anchors[0])?;
    let b = resolve_pt(&dim.anchors[1])?;
    let d = match dim.direction {
        LinearDirection::Horizontal => (b.x - a.x).abs(),
        LinearDirection::Vertical => (b.y - a.y).abs(),
        LinearDirection::Aligned => libm::hypot(b.x - a.x, b.y - a.y),
    };
    let _ = AnchorKind::Vertex;
    Some(d * geom.transform.scale)
}

fn expand_stroke_bounds(geometry: Geometry, lo: &mut [f64; 2], hi: &mut [f64; 2]) {
    match geometry {
        Geometry::Line { from, to } => {
            for p in [from, to] {
                lo[0] = lo[0].min(p[0]);
                lo[1] = lo[1].min(p[1]);
                hi[0] = hi[0].max(p[0]);
                hi[1] = hi[1].max(p[1]);
            }
        }
        Geometry::Arc { center, radius_mm, .. } => {
            lo[0] = lo[0].min(center[0] - radius_mm);
            lo[1] = lo[1].min(center[1] - radius_mm);
            hi[0] = hi[0].max(center[0] + radius_mm);
            hi[1] = hi[1].max(center[1] + radius_mm);
        }
        Geometry::Triangle { points } => {
            for p in points {
                lo[0] = lo[0].min(p[0]);
                lo[1] = lo[1].min(p[1]);
                hi[0] = hi[0].max(p[0]);
                hi[1] = hi[1].max(p[1]);
            }
        }
    }
}

fn side_clearance(rect: SheetRect, side: ViewSide, area: SheetRect, obstacles: &[SheetRect], view_gap: f64) -> f64 {
    let mut best = match side {
        ViewSide::Left => rect.x - area.x,
        ViewSide::Right => (area.x + area.w) - (rect.x + rect.w),
        ViewSide::Bottom => rect.y - area.y,
        ViewSide::Top => (area.y + area.h) - (rect.y + rect.h),
    };
    for &obs in obstacles {
        let overlap_y = rect.y < obs.y + obs.h && obs.y < rect.y + rect.h;
        let overlap_x = rect.x < obs.x + obs.w && obs.x < rect.x + rect.w;
        let dist = match side {
            ViewSide::Left if overlap_y && obs.x + obs.w <= rect.x + 1e-4 => Some(rect.x - (obs.x + obs.w) - view_gap),
            ViewSide::Right if overlap_y && obs.x >= rect.x + rect.w - 1e-4 => Some(obs.x - (rect.x + rect.w) - view_gap),
            ViewSide::Bottom if overlap_x && obs.y + obs.h <= rect.y + 1e-4 => Some(rect.y - (obs.y + obs.h) - view_gap),
            ViewSide::Top if overlap_x && obs.y >= rect.y + rect.h - 1e-4 => Some(obs.y - (rect.y + rect.h) - view_gap),
            _ => None,
        };
        if let Some(d) = dist {
            best = best.min(d);
        }
    }
    best.max(0.0)
}

fn count_dims_on_side(page: &DrawingPage, view: DimensionView, rect: SheetRect, side: ViewSide) -> usize {
    page.dimensions
        .annotations
        .iter()
        .filter(|ann| ann.view() == view)
        .filter(|ann| {
            let [px, py] = ann.placement();
            match side {
                ViewSide::Left => px < rect.x,
                ViewSide::Right => px > rect.x + rect.w,
                ViewSide::Bottom => py < rect.y,
                ViewSide::Top => py > rect.y + rect.h,
            }
        })
        .count()
}

// ---------------------------------------------------------------------------
// Stage-4 synthesis helpers (TopoId anchoring + collision-free tier layout)
// ---------------------------------------------------------------------------

fn suffix_fields(item: &SheetRequirement) -> (bool, Option<String>) {
    let s = item.suffix.trim();
    if s == "*" {
        (true, None)
    } else if !s.is_empty() {
        (false, Some(s.to_owned()))
    } else {
        (item.reference, None)
    }
}

fn inflate_rect(r: SheetRect, margin: f64) -> SheetRect {
    SheetRect { x: r.x - margin, y: r.y - margin, w: r.w + 2.0 * margin, h: r.h + 2.0 * margin }
}

fn rects_overlap(a: SheetRect, b: SheetRect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

fn rect_inside(inner: SheetRect, outer: SheetRect) -> bool {
    inner.x >= outer.x - 0.5
        && inner.y >= outer.y - 0.5
        && inner.x + inner.w <= outer.x + outer.w + 0.5
        && inner.y + inner.h <= outer.y + outer.h + 0.5
}

fn rect_hits_view_contours(rect: SheetRect, page: &DrawingPage, view: DimensionView) -> bool {
    let Some((_, range)) = page.dimensions.contour_views.iter().find(|(v, _)| *v == view) else {
        return false;
    };
    page.dimensions.contours[range.clone()].iter().any(|(stroke, _)| stroke_intersects_rect(*stroke, rect))
}

fn face_topo_ids(body: &Body, face_id: TopoId) -> BTreeSet<TopoId> {
    let mut ids = BTreeSet::new();
    ids.insert(face_id);
    let Some((fi, _)) = body.faces().iter().enumerate().find(|(_, f)| f.id == face_id) else {
        return ids;
    };
    for l in body.face_loops(fi as Ix) {
        for he_ix in body.loop_half_edges(l) {
            let he = &body.half_edges()[he_ix as usize];
            ids.insert(body.edges()[he.edge as usize].id);
            ids.insert(body.vertices()[he.origin as usize].id);
        }
    }
    ids
}

fn linear_direction_for_vec3(dir: Vec3, frame: [Vec3; 3]) -> (LinearDirection, Vec2) {
    let dx = dir.dot(frame[0]);
    let dy = dir.dot(frame[1]);
    let len = libm::hypot(dx, dy);
    let u = if len > 1e-9 { Vec2::new(dx / len, dy / len) } else { Vec2::new(1.0, 0.0) };
    let direction = if u.y.abs() <= 0.02 {
        LinearDirection::Horizontal
    } else if u.x.abs() <= 0.02 {
        LinearDirection::Vertical
    } else {
        LinearDirection::Aligned
    };
    (direction, u)
}

fn linear_span_mm(a: [f64; 2], b: [f64; 2], direction: LinearDirection, scale: f64) -> f64 {
    let d = match direction {
        LinearDirection::Horizontal => (b[0] - a[0]).abs(),
        LinearDirection::Vertical => (b[1] - a[1]).abs(),
        LinearDirection::Aligned => libm::hypot(b[0] - a[0], b[1] - a[1]),
    };
    d * scale
}

fn linear_dim_bbox(a: [f64; 2], b: [f64; 2], placement: [f64; 2], direction: LinearDirection, text_h: f64) -> SheetRect {
    let pad = text_h * 1.1;
    match direction {
        LinearDirection::Horizontal => {
            let x0 = a[0].min(b[0]).min(placement[0] - 13.0);
            let x1 = a[0].max(b[0]).max(placement[0] + 13.0);
            SheetRect { x: x0, y: placement[1] - pad, w: (x1 - x0).max(26.0), h: pad * 2.4 }
        }
        LinearDirection::Vertical => {
            let y0 = a[1].min(b[1]).min(placement[1] - 13.0);
            let y1 = a[1].max(b[1]).max(placement[1] + 13.0);
            SheetRect { x: placement[0] - pad, y: y0, w: pad * 2.4, h: (y1 - y0).max(26.0) }
        }
        LinearDirection::Aligned => SheetRect { x: placement[0] - 13.0, y: placement[1] - pad, w: 26.0, h: pad * 2.4 },
    }
}

fn opposite_side(side: ViewSide) -> ViewSide {
    match side {
        ViewSide::Bottom => ViewSide::Top,
        ViewSide::Top => ViewSide::Bottom,
        ViewSide::Left => ViewSide::Right,
        ViewSide::Right => ViewSide::Left,
    }
}

#[allow(clippy::too_many_arguments)]
fn pick_linear_placement(
    page: &DrawingPage,
    view: DimensionView,
    preferred_side: ViewSide,
    rect: SheetRect,
    a: [f64; 2],
    b: [f64; 2],
    direction: LinearDirection,
    avoid: Option<[f64; 2]>,
    first_off: f64,
    step: f64,
    max_tiers: u32,
    text_h: f64,
    side_tiers: &mut BTreeMap<(DimensionView, ViewSide), u32>,
    occupied: &[SheetRect],
    other_views: &[SheetRect],
) -> Option<([f64; 2], SheetRect)> {
    let mid_x = 0.5 * (a[0] + b[0]);
    let mid_y = 0.5 * (a[1] + b[1]);

    if direction == LinearDirection::Aligned {
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let len = libm::hypot(dx, dy);
        if len <= 1e-6 {
            return None;
        }
        let nx = -dy / len;
        let ny = dx / len;
        let view_cx = rect.x + 0.5 * rect.w;
        let view_cy = rect.y + 0.5 * rect.h;
        let default_sign = if (mid_x - view_cx) * nx + (mid_y - view_cy) * ny >= 0.0 { 1.0 } else { -1.0 };
        // A bend flange dimension goes on the side of the flange away from its bend so its
        // extension and shelf never cut through the neighbouring bend-angle dimension.
        let sign = avoid.map_or(default_sign, |point| {
            let side = (point[0] - mid_x) * nx + (point[1] - mid_y) * ny;
            if side >= 0.0 { -1.0 } else { 1.0 }
        });
        let mut bump_aligned_tier = |p: [f64; 2]| {
            if p[1] > rect.y + rect.h {
                *side_tiers.entry((view, ViewSide::Top)).or_insert(0) += 2;
            } else if p[1] < rect.y {
                *side_tiers.entry((view, ViewSide::Bottom)).or_insert(0) += 2;
            } else if p[0] < rect.x {
                *side_tiers.entry((view, ViewSide::Left)).or_insert(0) += 2;
            } else if p[0] > rect.x + rect.w {
                *side_tiers.entry((view, ViewSide::Right)).or_insert(0) += 2;
            }
        };
        for s in [sign, -sign] {
            for tier in 0..max_tiers.saturating_add(4) {
                let off = first_off + (tier as f64) * step;
                let placement = [mid_x + s * nx * off, mid_y + s * ny * off];
                let bbox = linear_dim_bbox(a, b, placement, direction, text_h);
                if rect_inside(bbox, page.view_area)
                    && !rect_hits_view_contours(inflate_rect(bbox, 1.5), page, view)
                    && !occupied.iter().any(|&o| rects_overlap(bbox, o))
                    && !other_views.iter().any(|&o| rects_overlap(bbox, o))
                {
                    bump_aligned_tier(placement);
                    return Some((placement, bbox));
                }
            }
        }
        let placement = [mid_x + sign * nx * first_off, mid_y + sign * ny * first_off];
        bump_aligned_tier(placement);
        return Some((placement, linear_dim_bbox(a, b, placement, direction, text_h)));
    }

    let sides = match direction {
        LinearDirection::Horizontal => {
            let p = if matches!(preferred_side, ViewSide::Bottom | ViewSide::Top) { preferred_side } else { ViewSide::Bottom };
            [p, opposite_side(p)]
        }
        LinearDirection::Vertical => {
            let p = if matches!(preferred_side, ViewSide::Left | ViewSide::Right) { preferred_side } else { ViewSide::Left };
            [p, opposite_side(p)]
        }
        LinearDirection::Aligned => unreachable!(),
    };

    for side in sides {
        let start_tier = side_tiers.get(&(view, side)).copied().unwrap_or(0);
        for tier in start_tier..max_tiers.saturating_add(2) {
            let off = first_off + (tier as f64) * step;
            let placement = match side {
                ViewSide::Bottom => [mid_x, rect.y - off],
                ViewSide::Top => [mid_x, rect.y + rect.h + off],
                ViewSide::Left => [rect.x - off, mid_y],
                ViewSide::Right => [rect.x + rect.w + off, mid_y],
            };
            let bbox = linear_dim_bbox(a, b, placement, direction, text_h);
            if rect_inside(bbox, page.view_area)
                && !occupied.iter().any(|&o| rects_overlap(bbox, o))
                && !other_views.iter().any(|&o| rects_overlap(bbox, o))
            {
                side_tiers.insert((view, side), tier + 1);
                return Some((placement, bbox));
            }
        }
    }

    // Fallback on preferred side even if tight, keeping deterministic ordering.
    let side = sides[0];
    let tier = side_tiers.get(&(view, side)).copied().unwrap_or(0);
    let off = first_off + (tier as f64) * step;
    let placement = match side {
        ViewSide::Bottom => [mid_x, rect.y - off],
        ViewSide::Top => [mid_x, rect.y + rect.h + off],
        ViewSide::Left => [rect.x - off, mid_y],
        ViewSide::Right => [rect.x + rect.w + off, mid_y],
    };
    side_tiers.insert((view, side), tier + 1);
    Some((placement, linear_dim_bbox(a, b, placement, direction, text_h)))
}

#[allow(clippy::too_many_arguments)]
fn build_flange_dimension(
    body: &Body,
    page: &DrawingPage,
    view: DimensionView,
    side: ViewSide,
    rect: SheetRect,
    geom: &super::dimensions::DimensionGeometry,
    bend: &BendFeature3D,
    flange: &FlangeFace3D,
    item: &SheetRequirement,
    reference: bool,
    note: Option<String>,
    first_off: f64,
    step: f64,
    max_tiers: u32,
    text_h: f64,
    side_tiers: &mut BTreeMap<(DimensionView, ViewSide), u32>,
    occupied: &[SheetRect],
    other_views: &[SheetRect],
) -> Option<(DrawingAnnotation, SheetRect)> {
    let frame = *page.view_frames.get(&view)?;
    let (direction, dir2) = linear_direction_for_vec3(flange.tangent_dir, frame);
    let targets: Vec<(TopoId, AnchorKind, [f64; 2])> = geom.targets(direction).map(|(id, kind, pts)| (id, kind, pts[0])).collect();
    if targets.len() < 2 {
        return None;
    }

    let flange_ids = face_topo_ids(body, flange.face_id);
    let mut bend_ids = face_topo_ids(body, bend.inner_face);
    if let Some(outer) = bend.outer_face {
        bend_ids.extend(face_topo_ids(body, outer));
    }

    let proj = |p: [f64; 2]| p[0] * dir2.x + p[1] * dir2.y;

    // Pick outer anchor on the flange's far edge.
    let mut outer_candidates: Vec<(i32, f64, usize)> = Vec::new();
    for (i, &(tid, kind, pt)) in targets.iter().enumerate() {
        let bonus = if flange.outer_edge_id == Some(tid) {
            100
        } else if flange_ids.contains(&tid) {
            50
        } else {
            continue;
        };
        let kind_bonus = match kind {
            AnchorKind::Vertex | AnchorKind::Start | AnchorKind::End => 10,
            AnchorKind::Edge => 5,
            _ => 0,
        };
        outer_candidates.push((bonus + kind_bonus, proj(pt), i));
    }
    outer_candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.total_cmp(&a.1)).then_with(|| a.2.cmp(&b.2)));
    let &(_, _, outer_ix) = outer_candidates.first()?;
    let (a_id, a_kind, a_pt) = targets[outer_ix];

    // Pick bend-side anchor (preferring theoretical corner `RoundedCorner`, then bend tangencies/faces).
    let mut best_b: Option<(i32, f64, usize)> = None;
    for (j, &(tid, kind, pt)) in targets.iter().enumerate() {
        if j == outer_ix {
            continue;
        }
        // Must lie in the -dir2 direction from the outer flange tip.
        if proj(a_pt) - proj(pt) <= 1e-3 {
            continue;
        }
        let span = linear_span_mm(a_pt, pt, direction, geom.transform.scale);
        let err = (span - item.nominal).abs();
        if err > 0.35 {
            continue;
        }
        let prio = if kind == AnchorKind::RoundedCorner {
            120
        } else if bend_ids.contains(&tid) {
            90
        } else if matches!(kind, AnchorKind::TangentLeft | AnchorKind::TangentRight | AnchorKind::TangentBottom | AnchorKind::TangentTop) {
            70
        } else {
            30
        };
        let better = match best_b {
            None => true,
            Some((bp, be, bj)) => prio > bp || (prio == bp && (err < be - 1e-4 || ((err - be).abs() <= 1e-4 && j < bj))),
        };
        if better {
            best_b = Some((prio, err, j));
        }
    }
    let (_, _, b_ix) = best_b?;
    let (b_id, b_kind, b_pt) = targets[b_ix];

    // Prefer the view side closest to the flange itself so extension lines never cut across the entire profile.
    let nearest_side = match direction {
        LinearDirection::Horizontal => {
            if 0.5 * (a_pt[1] + b_pt[1]) < rect.y + 0.5 * rect.h {
                ViewSide::Bottom
            } else {
                ViewSide::Top
            }
        }
        LinearDirection::Vertical => {
            if 0.5 * (a_pt[0] + b_pt[0]) < rect.x + 0.5 * rect.w {
                ViewSide::Left
            } else {
                ViewSide::Right
            }
        }
        LinearDirection::Aligned => side,
    };
    let frame = *page.view_frames.get(&view)?;
    let bend_frame_origin = Vec2::new(bend.origin.dot(frame[0]), bend.origin.dot(frame[1]));
    let bend_paper = geom.transform.paper(bend_frame_origin.into());
    let (placement, bbox) = pick_linear_placement(
        page,
        view,
        nearest_side,
        rect,
        a_pt,
        b_pt,
        direction,
        Some(bend_paper),
        first_off,
        step,
        max_tiers,
        text_h,
        side_tiers,
        occupied,
        other_views,
    )?;

    let dim = DrawingDimension {
        view,
        anchors: [Anchor { id: format!("{a_id:?}"), kind: a_kind }, Anchor { id: format!("{b_id:?}"), kind: b_kind }],
        direction,
        placement,
        square: false,
        from_zero: false,
        reference,
        no_removal: false,
        label_offset: None,
        number_placement: NumberPlacement::Auto,
        note,
        note_below: None,
        role: Default::default(),
        qualifier: Default::default(),
        surface_link: Default::default(),
        tolerance: None,
    };
    geom.resolve(&dim)?;
    Some((DrawingAnnotation::Linear(dim), bbox))
}

#[allow(clippy::too_many_arguments)]
fn build_angle_dimension(
    body: &Body,
    page: &DrawingPage,
    view: DimensionView,
    geom: &super::dimensions::DimensionGeometry,
    bend: &BendFeature3D,
    flange_faces: [TopoId; 2],
    reference: bool,
    note: Option<String>,
    first_off: f64,
    step: f64,
    text_h: f64,
    shelf_angle_deg: f64,
    occupied: &[SheetRect],
    other_views: &[SheetRect],
) -> Option<(DrawingAnnotation, SheetRect)> {
    let frame = *page.view_frames.get(&view)?;
    let ids0 = face_topo_ids(body, flange_faces[0]);
    let ids1 = face_topo_ids(body, flange_faces[1]);
    let edges = geom.straight_edges_map();
    const FRACTIONS: [f64; 5] = [0.5, 0.75, 0.25, 0.92, 0.08];

    // Arc-tangent to planar-flange bend (e.g. 110°** between rolled arc and upper flange).
    if let Some(roll_face) = bend.rolled_neighbor {
        let flange = bend.flanges.iter().find(|f| f.face_id != roll_face)?;
        let f_ids = face_topo_ids(body, flange.face_id);
        let r_ids = face_topo_ids(body, roll_face);
        let e_id = edges.keys().copied().find(|id| f_ids.contains(id))?;
        let arcs = geom.arcs_map();
        let (&arc_id, arc) = arcs.iter().find(|(id, _)| r_ids.contains(id))?;
        let seg = &edges[&e_id];
        let (s0, c0) = libm::sincos(arc.start);
        let (s1, c1) = libm::sincos(arc.start + arc.sweep);
        let p0 = Vec2::new(arc.center.x + arc.radius * c0, arc.center.y + arc.radius * s0);
        let p1 = Vec2::new(arc.center.x + arc.radius * c1, arc.center.y + arc.radius * s1);
        let d_seg = |p: Vec2| {
            libm::hypot(p.x - seg.endpoints[0].x, p.y - seg.endpoints[0].y).min(libm::hypot(p.x - seg.endpoints[1].x, p.y - seg.endpoints[1].y))
        };
        // The rolled-arc ray points away from the junction into the arc: CCW tangent at
        // `start`, its negative at `start + sweep` (sweep is always positive CCW).
        let (jpt, t_arc) = if d_seg(p0) <= d_seg(p1) { (p0, Vec2::new(-s0, c0)) } else { (p1, Vec2::new(s1, -c1)) };
        let j_paper = geom.transform.paper(jpt.into());
        let (_, f_ray) = linear_direction_for_vec3(flange.tangent_dir, frame);
        let expected = angle_between_rays(f_ray, t_arc);
        let expected_deg = expected.to_degrees();
        let label_w = if (expected_deg - expected_deg.round()).abs() > 0.02 { 28.0 } else { 18.0 };
        let (ang_u, delta) = signed_ray_sector(f_ray, t_arc);
        let mut shelf_fallback = None;
        for &fraction in &FRACTIONS {
            let ang = ang_u + delta * fraction;
            let (s, c) = libm::sincos(ang);
            for tier in 0..8u32 {
                let r = first_off + (tier as f64) * step;
                let placement = [j_paper[0] + c * r, j_paper[1] + s * r];
                let dim = AngularDimension {
                    view,
                    edges: [format!("{e_id:?}"), format!("{arc_id:?}")],
                    placement,
                    from_zero: false,
                    reference,
                    note: note.clone(),
                    note_below: None,
                    role: Default::default(),
                    qualifier: Default::default(),
                    tolerance: None,
                };
                let Some(resolved) = geom.resolve_angle(&dim) else { continue };
                if (resolved.sweep_rad - expected).abs().to_degrees() > 0.6 {
                    continue;
                }
                let shelf = angular_needs_shelf(&resolved, shelf_angle_deg) || resolved.radius_mm * resolved.sweep_rad.abs() < label_w;
                let bbox = angular_number_bbox(&resolved, text_h, label_w, shelf);
                if rect_inside(bbox, page.view_area)
                    && !occupied.iter().any(|&o| rects_overlap(bbox, o))
                    && !other_views.iter().any(|&o| rects_overlap(bbox, o))
                {
                    if shelf {
                        shelf_fallback.get_or_insert((DrawingAnnotation::Angular(dim), bbox));
                    } else {
                        return Some((DrawingAnnotation::Angular(dim), bbox));
                    }
                }
            }
        }
        return shelf_fallback;
    }

    let mut e0_list: Vec<TopoId> = edges.keys().copied().filter(|id| ids0.contains(id)).collect();
    let mut e1_list: Vec<TopoId> = edges.keys().copied().filter(|id| ids1.contains(id)).collect();
    let flange_ray = |face_id: TopoId| -> Option<Vec2> {
        let flange = bend.flanges.iter().find(|f| f.face_id == face_id)?;
        Some(linear_direction_for_vec3(flange.tangent_dir, frame).1)
    };
    let (_, dir0) = linear_direction_for_vec3(bend.flanges[0].tangent_dir, frame);
    let (_, dir1) = linear_direction_for_vec3(bend.flanges[1].tangent_dir, frame);
    let matching_dir = |dir: Vec2| -> Vec<TopoId> {
        edges
            .iter()
            .filter_map(|(&id, seg)| {
                let dx = seg.endpoints[1].x - seg.endpoints[0].x;
                let dy = seg.endpoints[1].y - seg.endpoints[0].y;
                let len = libm::hypot(dx, dy);
                if len <= 1e-6 {
                    return None;
                }
                let dot = ((dx * dir.x + dy * dir.y) / len).abs();
                (dot >= 0.995).then_some(id)
            })
            .collect()
    };
    if e0_list.is_empty() {
        e0_list = matching_dir(dir0);
    }
    if e1_list.is_empty() {
        e1_list = matching_dir(dir1);
    }
    let ray0 = flange_ray(flange_faces[0])?;
    let ray1 = flange_ray(flange_faces[1])?;
    let (ang_u, delta) = signed_ray_sector(ray0, ray1);

    for e0 in &e0_list {
        for e1 in &e1_list {
            if e0 == e1 {
                continue;
            }
            let pair = [format!("{e0:?}"), format!("{e1:?}")];
            if !geom.angular_pair(&pair) {
                continue;
            }
            let seg0 = &edges[e0];
            let seg1 = &edges[e1];
            let Some(center_model) = line_intersection_2d(seg0.endpoints[0], seg0.endpoints[1], seg1.endpoints[0], seg1.endpoints[1]) else {
                continue;
            };
            let origin = geom.transform.paper(center_model.into());

            // Keep the angular dimension strictly inside the sector between the two outward
            // flange rays (the side where the detail lies).
            let label_w = if (bend.angle_deg - bend.angle_deg.round()).abs() > 0.02 { 28.0 } else { 18.0 };
            let try_sector = |base: f64| -> Option<(DrawingAnnotation, SheetRect)> {
                let mut shelf_fallback = None;
                for &fraction in &FRACTIONS {
                    let ang_rad = base + delta * fraction;
                    let (s, c) = libm::sincos(ang_rad);
                    for tier in 0..8u32 {
                        let radius = first_off + (tier as f64) * step;
                        let placement = [origin[0] + c * radius, origin[1] + s * radius];
                        let dim = AngularDimension {
                            view,
                            edges: pair.clone(),
                            placement,
                            from_zero: false,
                            reference,
                            note: note.clone(),
                            note_below: None,
                            role: Default::default(),
                            qualifier: Default::default(),
                            tolerance: None,
                        };
                        let Some(line) = geom.resolve_angle(&dim) else { continue };
                        if (line.sweep_rad.to_degrees() - bend.angle_deg).abs() > 0.6 {
                            continue;
                        }
                        let shelf = angular_needs_shelf(&line, shelf_angle_deg) || line.radius_mm * line.sweep_rad.abs() < label_w;
                        let bbox = angular_number_bbox(&line, text_h, label_w, shelf);
                        if rect_inside(bbox, page.view_area)
                            && !rect_hits_view_contours(inflate_rect(bbox, 1.5), page, view)
                            && !occupied.iter().any(|&o| rects_overlap(bbox, o))
                            && !other_views.iter().any(|&o| rects_overlap(bbox, o))
                        {
                            if shelf {
                                shelf_fallback.get_or_insert((DrawingAnnotation::Angular(dim), bbox));
                            } else {
                                return Some((DrawingAnnotation::Angular(dim), bbox));
                            }
                        }
                    }
                }
                shelf_fallback
            };
            if let Some(found) = try_sector(ang_u) {
                return Some(found);
            }
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn build_radius_dimension(
    body: &Body,
    page: &DrawingPage,
    view: DimensionView,
    rect: SheetRect,
    geom: &super::dimensions::DimensionGeometry,
    bend: &BendFeature3D,
    note: Option<String>,
    first_off: f64,
    step: f64,
    text_h: f64,
    occupied: &[SheetRect],
    other_views: &[SheetRect],
) -> Option<(DrawingAnnotation, SheetRect)> {
    let bend_ids = face_topo_ids(body, bend.inner_face);
    let arcs = geom.arcs_map();
    let (&arc_id, arc) =
        arcs.iter().find(|(id, _)| bend_ids.contains(id)).or_else(|| arcs.iter().find(|(_, a)| (a.radius - bend.inner_radius_mm).abs() <= 0.15))?;

    let center = geom.transform.paper(arc.center.into());
    let r_paper = arc.radius / geom.transform.scale;
    let _ = rect;

    let mut candidate_dists: Vec<f64> = Vec::with_capacity(8);
    if r_paper >= 12.0 {
        // For large rolled arcs (like R44 / R80), try placing the radius label inside the arc
        // or past the center on the concave side so it stays clear of adjacent projection views.
        candidate_dists.push(-first_off);
        candidate_dists.push(0.0);
        candidate_dists.push(r_paper * 0.35);
    }
    for tier in 0..4u32 {
        candidate_dists.push(r_paper + first_off + (tier as f64) * step);
    }

    for fraction in [0.5_f64, 0.3, 0.7] {
        let ang = arc.start + fraction * arc.sweep;
        let (sa, ca) = libm::sincos(ang);
        for &dist in &candidate_dists {
            let placement = [center[0] + ca * dist, center[1] + sa * dist];
            let dim = RadiusDimension {
                view,
                arc: format!("{arc_id:?}"),
                fraction,
                placement,
                line_style: RadiusStyle::Short,
                shared_arcs: Vec::new(),
                sphere: SpherePrefix::None,
                note: note.clone(),
                note_below: None,
                reference: false,
                role: Default::default(),
                qualifier: Default::default(),
                tolerance: None,
            };
            if geom.resolve_radius(&dim).is_none() {
                continue;
            }
            let bbox = SheetRect { x: placement[0] - 8.0, y: placement[1] - text_h, w: 16.0, h: text_h * 2.0 };
            if rect_inside(bbox, page.view_area)
                && !occupied.iter().any(|&o| rects_overlap(bbox, o))
                && !other_views.iter().any(|&o| rects_overlap(bbox, o))
            {
                return Some((DrawingAnnotation::Radius(dim), bbox));
            }
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn build_thickness_dimension(
    body: &Body,
    page: &DrawingPage,
    view: DimensionView,
    side: ViewSide,
    rect: SheetRect,
    geom: &super::dimensions::DimensionGeometry,
    faces: [TopoId; 2],
    item: &SheetRequirement,
    reference: bool,
    note: Option<String>,
    first_off: f64,
    step: f64,
    max_tiers: u32,
    text_h: f64,
    side_tiers: &mut BTreeMap<(DimensionView, ViewSide), u32>,
    occupied: &[SheetRect],
    other_views: &[SheetRect],
) -> Option<(DrawingAnnotation, SheetRect)> {
    let frame = *page.view_frames.get(&view)?;
    // Reserve enough extension-line length for the two GOST 2.309 "no material removal" symbols.
    let thickness_off = (first_off + step * 1.2).max(16.0);

    // Search all sheet walls (base plate + flanges) seen edge-on in this view for a true open
    // metal exit ("выход металла"): a thickness end-face whose outward extension corridor is
    // completely free of part contours.
    let mut face_pairs = all_thickness_face_pairs(body, item.nominal);
    if face_pairs.is_empty()
        && let Some(dir) = item.measure_dir
    {
        face_pairs.push((dir, faces));
    }

    struct ExitCandidate {
        score: i32,
        a: (TopoId, AnchorKind),
        b: (TopoId, AnchorKind),
        direction: LinearDirection,
        placement: [f64; 2],
        bbox: SheetRect,
        chosen_side: ViewSide,
    }
    let mut best_exit: Option<ExitCandidate> = None;

    for (pair_normal, pair_faces) in &face_pairs {
        if pair_normal.dot(frame[2]).abs() > 0.02 {
            continue;
        }
        let (direction, _) = linear_direction_for_vec3(*pair_normal, frame);
        if direction == LinearDirection::Aligned {
            continue;
        }
        let targets: Vec<(TopoId, AnchorKind, [f64; 2])> = geom.targets(direction).map(|(id, kind, pts)| (id, kind, pts[0])).collect();
        if targets.len() < 2 {
            continue;
        }
        let ids0 = face_topo_ids(body, pair_faces[0]);
        let ids1 = face_topo_ids(body, pair_faces[1]);

        for i in 0..targets.len() {
            let (id_a, kind_a, pt_a) = targets[i];
            let in0_a = ids0.contains(&id_a);
            let in1_a = ids1.contains(&id_a);
            if !in0_a && !in1_a {
                continue;
            }
            for &(id_b, kind_b, pt_b) in &targets[i + 1..] {
                let matched = (in0_a && ids1.contains(&id_b)) || (in1_a && ids0.contains(&id_b));
                if !matched {
                    continue;
                }
                let span = linear_span_mm(pt_a, pt_b, direction, geom.transform.scale);
                if (span - item.nominal).abs() > 0.08 {
                    continue;
                }
                let cross = match direction {
                    LinearDirection::Horizontal => (pt_a[1] - pt_b[1]).abs(),
                    LinearDirection::Vertical => (pt_a[0] - pt_b[0]).abs(),
                    LinearDirection::Aligned => 0.0,
                };
                if cross > 0.5 {
                    continue;
                }

                // Test both outward exit directions perpendicular to `direction`.
                let exit_sides = match direction {
                    LinearDirection::Horizontal => [ViewSide::Bottom, ViewSide::Top],
                    LinearDirection::Vertical => [ViewSide::Right, ViewSide::Left],
                    LinearDirection::Aligned => continue,
                };
                for cand_side in exit_sides {
                    let (probe, base_placement, on_outer_edge) = match cand_side {
                        ViewSide::Bottom => {
                            let y0 = pt_a[1].min(pt_b[1]);
                            let x0 = pt_a[0].min(pt_b[0]);
                            let x1 = pt_a[0].max(pt_b[0]);
                            let probe = SheetRect { x: x0 - 0.8, y: y0 - thickness_off - 2.0, w: (x1 - x0) + 1.6, h: thickness_off + 1.0 };
                            let p = [(x0 + x1) * 0.5, y0 - thickness_off];
                            (probe, p, (y0 - rect.y).abs() <= 1.5)
                        }
                        ViewSide::Top => {
                            let y1 = pt_a[1].max(pt_b[1]);
                            let x0 = pt_a[0].min(pt_b[0]);
                            let x1 = pt_a[0].max(pt_b[0]);
                            let probe = SheetRect { x: x0 - 0.8, y: y1 + 1.0, w: (x1 - x0) + 1.6, h: thickness_off + 1.0 };
                            let p = [(x0 + x1) * 0.5, y1 + thickness_off];
                            (probe, p, (rect.y + rect.h - y1).abs() <= 1.5)
                        }
                        ViewSide::Right => {
                            let x1 = pt_a[0].max(pt_b[0]);
                            let y0 = pt_a[1].min(pt_b[1]);
                            let y1 = pt_a[1].max(pt_b[1]);
                            let probe = SheetRect { x: x1 + 1.0, y: y0 - 0.8, w: thickness_off + 1.0, h: (y1 - y0) + 1.6 };
                            let p = [x1 + thickness_off, (y0 + y1) * 0.5];
                            (probe, p, (rect.x + rect.w - x1).abs() <= 1.5)
                        }
                        ViewSide::Left => {
                            let x0 = pt_a[0].min(pt_b[0]);
                            let y0 = pt_a[1].min(pt_b[1]);
                            let y1 = pt_a[1].max(pt_b[1]);
                            let probe = SheetRect { x: x0 - thickness_off - 2.0, y: y0 - 0.8, w: thickness_off + 1.0, h: (y1 - y0) + 1.6 };
                            let p = [x0 - thickness_off, (y0 + y1) * 0.5];
                            (probe, p, (x0 - rect.x).abs() <= 1.5)
                        }
                    };

                    // Reject any side whose corridor enters the part contour (not an open metal exit).
                    if rect_hits_view_contours(probe, page, view) {
                        continue;
                    }

                    // Try `tier = 0..max_tiers` along this exit direction so we clear other dimensions (e.g. overall span).
                    for tier in 0..max_tiers.max(2) {
                        let extra = (tier as f64) * step;
                        let placement = match cand_side {
                            ViewSide::Bottom => [base_placement[0], base_placement[1] - extra],
                            ViewSide::Top => [base_placement[0], base_placement[1] + extra],
                            ViewSide::Right => [base_placement[0] + extra, base_placement[1]],
                            ViewSide::Left => [base_placement[0] - extra, base_placement[1]],
                        };
                        let bbox = linear_dim_bbox(pt_a, pt_b, placement, direction, text_h);
                        if !rect_inside(bbox, page.view_area) {
                            continue;
                        }
                        if other_views.iter().any(|&r| rects_overlap(bbox, r)) {
                            continue;
                        }
                        let occ_hit = occupied.iter().any(|&r| rects_overlap(bbox, r));
                        let mut score = if on_outer_edge { 200 } else { 100 };
                        if !occ_hit {
                            score += 100;
                        }
                        if cand_side == side {
                            score += 10;
                        }
                        score -= (tier as i32) * 15;
                        let better = match &best_exit {
                            None => true,
                            Some(prev) => score > prev.score || (score == prev.score && (id_a, id_b) < (prev.a.0, prev.b.0)),
                        };
                        if better {
                            best_exit = Some(ExitCandidate {
                                score,
                                a: (id_a, kind_a),
                                b: (id_b, kind_b),
                                direction,
                                placement,
                                bbox,
                                chosen_side: cand_side,
                            });
                        }
                    }
                }
            }
        }
    }

    if let Some(exit) = best_exit {
        let dim = DrawingDimension {
            view,
            anchors: [Anchor { id: format!("{:?}", exit.a.0), kind: exit.a.1 }, Anchor { id: format!("{:?}", exit.b.0), kind: exit.b.1 }],
            direction: exit.direction,
            placement: exit.placement,
            square: false,
            from_zero: false,
            reference,
            no_removal: true,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            note: note.clone(),
            note_below: None,
            role: Default::default(),
            qualifier: Default::default(),
            surface_link: Default::default(),
            tolerance: None,
        };
        if geom.resolve(&dim).is_some() {
            *side_tiers.entry((view, exit.chosen_side)).or_insert(0) += 1;
            return Some((DrawingAnnotation::Linear(dim), exit.bbox));
        }
    }

    // Fallback: original single-pair placement if no open exit corridor was found.
    let dir = item.measure_dir?;
    let (direction, _) = linear_direction_for_vec3(dir, frame);
    let targets: Vec<(TopoId, AnchorKind, [f64; 2])> = geom.targets(direction).map(|(id, kind, pts)| (id, kind, pts[0])).collect();
    if targets.len() < 2 {
        return None;
    }
    let ids0 = face_topo_ids(body, faces[0]);
    let ids1 = face_topo_ids(body, faces[1]);
    let mut best: Option<(i32, f64, usize, usize)> = None;
    for i in 0..targets.len() {
        let (id_a, _, pt_a) = targets[i];
        let in0_a = ids0.contains(&id_a);
        let in1_a = ids1.contains(&id_a);
        for (j, &(id_b, _, pt_b)) in targets.iter().enumerate().skip(i + 1) {
            let span = linear_span_mm(pt_a, pt_b, direction, geom.transform.scale);
            if (span - item.nominal).abs() > 0.08 {
                continue;
            }
            let cross = match direction {
                LinearDirection::Horizontal => (pt_a[1] - pt_b[1]).abs(),
                LinearDirection::Vertical => (pt_a[0] - pt_b[0]).abs(),
                LinearDirection::Aligned => 0.0,
            };
            let matched = (in0_a && ids1.contains(&id_b)) || (in1_a && ids0.contains(&id_b));
            let prio = if matched { 100 } else { 20 };
            let better = match best {
                None => true,
                Some((bp, bc, bi, bj)) => prio > bp || (prio == bp && (cross < bc - 1e-4 || ((cross - bc).abs() <= 1e-4 && (i, j) < (bi, bj)))),
            };
            if better {
                best = Some((prio, cross, i, j));
            }
        }
    }
    let (_, _, i, j) = best?;
    let (a_id, a_kind, a_pt) = targets[i];
    let (b_id, b_kind, b_pt) = targets[j];
    let (placement, bbox) = pick_linear_placement(
        page,
        view,
        side,
        rect,
        a_pt,
        b_pt,
        direction,
        None,
        thickness_off,
        step,
        max_tiers,
        text_h,
        side_tiers,
        occupied,
        other_views,
    )?;

    let dim = DrawingDimension {
        view,
        anchors: [Anchor { id: format!("{a_id:?}"), kind: a_kind }, Anchor { id: format!("{b_id:?}"), kind: b_kind }],
        direction,
        placement,
        square: false,
        from_zero: false,
        reference,
        no_removal: true,
        label_offset: None,
        number_placement: NumberPlacement::Auto,
        note,
        note_below: None,
        role: Default::default(),
        qualifier: Default::default(),
        surface_link: Default::default(),
        tolerance: None,
    };
    geom.resolve(&dim)?;
    Some((DrawingAnnotation::Linear(dim), bbox))
}

#[allow(clippy::too_many_arguments)]
fn build_overall_dimension(
    page: &DrawingPage,
    view: DimensionView,
    side: ViewSide,
    rect: SheetRect,
    geom: &super::dimensions::DimensionGeometry,
    axis_index: u8,
    item: &SheetRequirement,
    reference: bool,
    note: Option<String>,
    first_off: f64,
    step: f64,
    max_tiers: u32,
    text_h: f64,
    side_tiers: &mut BTreeMap<(DimensionView, ViewSide), u32>,
    occupied: &[SheetRect],
    other_views: &[SheetRect],
) -> Option<(DrawingAnnotation, SheetRect)> {
    let frame = *page.view_frames.get(&view)?;
    let axis_vec = match axis_index {
        0 => Vec3::new(1.0, 0.0, 0.0),
        1 => Vec3::new(0.0, 1.0, 0.0),
        _ => Vec3::new(0.0, 0.0, 1.0),
    };
    let (direction, _) = linear_direction_for_vec3(axis_vec, frame);
    if direction == LinearDirection::Aligned {
        return None;
    }
    let targets: Vec<(TopoId, AnchorKind, [f64; 2])> = geom.targets(direction).map(|(id, kind, pts)| (id, kind, pts[0])).collect();
    if targets.len() < 2 {
        return None;
    }
    let coord = |p: [f64; 2]| if direction == LinearDirection::Horizontal { p[0] } else { p[1] };
    let &(a_id, a_kind, a_pt) = targets.iter().min_by(|a, b| coord(a.2).total_cmp(&coord(b.2)).then_with(|| a.0.cmp(&b.0)))?;
    let &(b_id, b_kind, b_pt) = targets.iter().max_by(|a, b| coord(a.2).total_cmp(&coord(b.2)).then_with(|| a.0.cmp(&b.0)))?;
    if geom.transform.breaks.is_none() {
        let span = linear_span_mm(a_pt, b_pt, direction, geom.transform.scale);
        if (span - item.nominal).abs() > 0.35 {
            return None;
        }
    }

    // Prefer the side closest to the extreme anchors when they are clearly biased toward one half
    // of the view, keeping extension lines short instead of slicing across the entire profile.
    let preferred_side = match direction {
        LinearDirection::Horizontal => {
            let avg_y = 0.5 * (a_pt[1] + b_pt[1]);
            let mid_y = rect.y + 0.5 * rect.h;
            if avg_y > mid_y + 0.1 * rect.h {
                ViewSide::Top
            } else if avg_y < mid_y - 0.1 * rect.h {
                ViewSide::Bottom
            } else {
                side
            }
        }
        LinearDirection::Vertical => {
            let avg_x = 0.5 * (a_pt[0] + b_pt[0]);
            let mid_x = rect.x + 0.5 * rect.w;
            if avg_x > mid_x + 0.1 * rect.w {
                ViewSide::Right
            } else if avg_x < mid_x - 0.1 * rect.w {
                ViewSide::Left
            } else {
                side
            }
        }
        LinearDirection::Aligned => side,
    };

    let (placement, bbox) = pick_linear_placement(
        page,
        view,
        preferred_side,
        rect,
        a_pt,
        b_pt,
        direction,
        None,
        first_off,
        step,
        max_tiers,
        text_h,
        side_tiers,
        occupied,
        other_views,
    )?;

    let dim = DrawingDimension {
        view,
        anchors: [Anchor { id: format!("{a_id:?}"), kind: a_kind }, Anchor { id: format!("{b_id:?}"), kind: b_kind }],
        direction,
        placement,
        square: false,
        from_zero: false,
        reference,
        no_removal: false,
        label_offset: None,
        number_placement: NumberPlacement::Auto,
        note,
        note_below: None,
        role: Default::default(),
        qualifier: Default::default(),
        surface_link: Default::default(),
        tolerance: None,
    };
    let resolved = geom.resolve(&dim)?;
    if (resolved.nominal_mm - item.nominal).abs() > 0.35 {
        return None;
    }
    Some((DrawingAnnotation::Linear(dim), bbox))
}

fn line_intersection_2d(a: Vec2, b: Vec2, c: Vec2, d: Vec2) -> Option<Vec2> {
    let ab = Vec2::new(b.x - a.x, b.y - a.y);
    let cd = Vec2::new(d.x - c.x, d.y - c.y);
    let denom = ab.x * cd.y - ab.y * cd.x;
    if denom.abs() <= 1e-9 {
        return None;
    }
    let ac = Vec2::new(c.x - a.x, c.y - a.y);
    let t = (ac.x * cd.y - ac.y * cd.x) / denom;
    Some(Vec2::new(a.x + t * ab.x, a.y + t * ab.y))
}

fn angle_between_rays(u: Vec2, v: Vec2) -> f64 {
    let dot = (u.x * v.x + u.y * v.y) / (libm::hypot(u.x, u.y) * libm::hypot(v.x, v.y)).max(1e-12);
    libm::acos(dot.clamp(-1.0, 1.0))
}

/// Paper footprint of an angular dimension's number and shelf, approximated where the
/// renderer measures the font itself. Keeping it in sync with the actual shelf direction
/// prevents choosing a radius whose label would be blocked during PDF export.
fn angular_needs_shelf(line: &mcadr_drawing::dimension::AngularLine, shelf_angle_deg: f64) -> bool {
    let mid_ang = line.start_rad + 0.5 * line.sweep_rad;
    let (sin, cos) = libm::sincos(mid_ang);
    let along = if sin >= 0.0 { [sin, -cos] } else { [-sin, cos] };
    libm::atan2(along[1], along[0]).to_degrees().abs() >= shelf_angle_deg
}

fn angular_number_bbox(line: &mcadr_drawing::dimension::AngularLine, text_h: f64, label_w: f64, shelf: bool) -> SheetRect {
    let mid_ang = line.start_rad + 0.5 * line.sweep_rad;
    let (sin, cos) = libm::sincos(mid_ang);
    let middle = [line.center[0] + cos * line.radius_mm, line.center[1] + sin * line.radius_mm];
    let along = if sin >= 0.0 { [sin, -cos] } else { [-sin, cos] };
    if !shelf {
        let (x_min, x_max) = if cos < -0.25 {
            (middle[0] - label_w, middle[0] + 2.0)
        } else if cos > 0.25 {
            (middle[0] - 2.0, middle[0] + label_w)
        } else {
            (middle[0] - 0.5 * label_w, middle[0] + 0.5 * label_w)
        };
        return SheetRect { x: x_min, y: middle[1] - text_h, w: x_max - x_min, h: text_h * 2.2 };
    }
    let normal = [-along[1], along[0]];
    let side = if sin >= 0.0 { 1.0 } else { -1.0 };
    let outward = [normal[0] * side, normal[1] * side];
    let vertical = if outward[1] != 0.0 { outward[1].signum() } else { side };
    let horizontal = if outward[0] != 0.0 { outward[0].signum() } else { 1.0 };
    let height = text_h + if vertical < 0.0 { text_h * 0.5 } else { 0.0 };
    let run = height;
    let knee = [middle[0] + horizontal * run, middle[1] + vertical * height];
    let shelf_end = [knee[0] + horizontal * (label_w + 2.0), knee[1]];
    let x0 = middle[0].min(knee[0]).min(shelf_end[0]) - 1.0;
    let x1 = middle[0].max(knee[0]).max(shelf_end[0]) + 1.0;
    let y0 = middle[1].min(knee[1]) - 1.0;
    let y1 = (knee[1] + text_h * 1.7).max(middle[1]) + 1.0;
    SheetRect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 }
}

fn signed_ray_sector(u: Vec2, v: Vec2) -> (f64, f64) {
    use std::f64::consts::{PI, TAU};
    let ang_u = libm::atan2(u.y, u.x);
    let ang_v = libm::atan2(v.y, v.x);
    let mut delta = (ang_v - ang_u).rem_euclid(TAU);
    if delta > PI {
        delta -= TAU;
    }
    (ang_u, delta)
}

/// What a bend callout collides with on the sheet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BendCollisionTarget {
    Dimension(usize),
    Contour,
    BendTable,
}

/// What a hole callout collides with on the sheet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HoleCollisionTarget {
    Dimension(usize),
    Contour,
    HoleTable,
}

/// What a roughness sign or shelf collides with on the sheet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RoughnessCollisionTarget {
    Contour,
    Dimension(usize),
    Annotation(usize),
    Roughness(usize),
    Overall,
    Table,
}

/// Why a tolerance field requires numeric deviations in brackets (GOST 2.307-2011, cl. 6.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ToleranceFieldNumericReason {
    /// Nominal size is not in the GOST 6636 normal linear size series (cl. 6.4a).
    NotNormalSize,
    /// Field is not provided by GOST 25347 or has no explicit numeric values (cl. 6.4b).
    NonStandardField,
    /// Asymmetric field of a marked ledge/shoulder dimension (cl. 6.4c).
    LedgedAsymmetricField,
}

/// One deterministic norm-control finding for leaders, notes and technical requirements.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NormcontrolIssue {
    /// A dimension on the sheet carries a `*` reference mark but TT lacks a `*` note.
    MissingReferenceNote,
    /// TT has a `*` reference note but the sheet has no reference-marked dimension.
    DanglingReferenceNote,
    /// A dimension on the sheet carries a controlled suffix (`**`) but TT lacks its note.
    MissingControlledNote,
    /// TT has a controlled-suffix note (`**`) but the sheet has no controlled dimension.
    DanglingControlledNote,
    /// TT refers to a letter designation not found on the sheet.
    DanglingLetterLink { letter: String, line_index: usize },
    /// Two leaders or a leader and a dimension line intersect on the sheet.
    LeaderIntersection { first_annotation: usize, second_annotation: usize },
    /// A bend callout has no matching row in the bend table.
    BendCalloutMissingRow { key: String, order: u32 },
    /// A bend table row has no matching callout on the flat view.
    BendTableRowMissingCallout { key: String, order_label: String },
    /// A bend callout number disagrees with its bend table row.
    BendNumberMismatch { key: String, callout_order: u32, row_order_label: String },
    /// The `ЛС (N)` callout count does not match the number of bends.
    BendLsCountMismatch { shown: u32, expected: u32 },
    /// The `ЛС (N)` summary callout is missing on a flat view with bends.
    BendLsCalloutMissing,
    /// A bend table row shows an angle other than the configured one.
    BendTableAngleMismatch { key: String, order_label: String, shown: String, expected: String },
    /// A bend table angle disagrees with the end view angle.
    BendAngleEndViewMismatch { key: String, order_label: String, table_angle: String, end_view_angle: String },
    /// A bend callout collides with another sheet object. `Dimension(index)` identifies the
    /// placed dimension annotation index on the sheet.
    BendCalloutCollision { key: String, target: BendCollisionTarget },
    /// Two bend callouts overlap each other.
    BendCalloutOverlap { first: String, second: String },
    /// A hole callout has no matching row in the hole table.
    HoleCalloutMissingRow { key: String, label: String },
    /// A hole table row (or hole in a summary group) has no matching callout on the sheet.
    HoleTableRowMissingCallout { key: String, label: String },
    /// A hole callout number disagrees with its hole table row.
    HoleNumberMismatch { key: String, callout_number: u32, row_number: u32 },
    /// A summary hole group count disagrees with its holes.
    HoleSummaryCountMismatch { group_key: String, marker: String, shown: u32, actual: u32 },
    /// The configured hole table datum base could not be resolved.
    HoleTableDatumLost,
    /// A dimension duplicates the hole table entry for a hole.
    HoleDuplicateDimension { annotation: usize, hole_key: String },
    /// A hole callout collides with another sheet object.
    HoleCalloutCollision { key: String, target: HoleCollisionTarget },
    /// Two hole callouts overlap each other.
    HoleCalloutOverlap { first: String, second: String },
    /// All-reference sheet mode is on but TT lacks the plain «Размеры для справок» note.
    MissingAllReferenceNote,
    /// All-reference sheet mode is on but a star note or a manual star on a dimension remains.
    AllReferenceModeHasStar,
    /// Every dimension on the sheet is marked reference but the sheet is not in all-reference mode.
    AllDimensionsMarkedReference,
    /// A tool-controlled dimension requires its TT note.
    MissingToolControlledNote,
    /// TT has a tool-controlled note but no sheet dimension carries that qualifier.
    DanglingToolControlledNote,
    /// A fitting-allowance dimension requires its TT note.
    MissingFittingAllowanceNote,
    /// TT has a fitting-allowance note but no sheet dimension carries that qualifier.
    DanglingFittingAllowanceNote,
    /// A reference or approximate dimension carries limiting deviations (GOST 2.307-2011, 4.13, 4.14а).
    ReferenceOrApproxHasTolerance { annotation: usize },
    /// A tolerance field needs numeric deviations in brackets (GOST 2.307-2011, cl. 6.4).
    ToleranceFieldNeedsNumericValues { annotation: usize, field: String, reason: ToleranceFieldNumericReason },
    /// An angular dimension uses a letter tolerance field instead of numeric deviations (cl. 6.5).
    AngularDimensionFieldTolerance { annotation: usize },
    /// Working dimensions lack explicit deviations and no general tolerance record is given (cl. 6.1).
    MissingGeneralToleranceRecord,
    /// Two non-reference dimensions measure the same geometry (allowed only as a reference repetition).
    DuplicateDimension { first_annotation: usize, second_annotation: usize },
    /// A closed linear dimension chain has no reference link (GOST 2.307-2011, 4.13).
    ClosedDimensionChain { view: DimensionView, direction: LinearDirection, annotations: Vec<usize> },
    /// More than one non-reference machined/unmachined link in one coordinate direction (GOST 2.307-2011, 4.15).
    MachinedUnmachinedMultipleLinks { direction: LinearDirection, annotations: Vec<usize> },
    /// A technical-requirement line references a dimension value absent from the sheet.
    DanglingTtDimensionRef { value: String, line_index: usize },
    /// A local roughness sign repeats the overall roughness of all surfaces.
    RoughnessDuplicateOverall { annotation: usize },
    /// A local roughness differs from the overall sign without a bracketed exception at the corner.
    RoughnessLocalWithoutExceptionBracket { annotation: usize },
    /// The overall sign has a bracketed exception but no local sign carries it.
    RoughnessExceptionWithoutLocal,
    /// The overall roughness is marked for part of surfaces but no local sign marks them.
    RoughnessPartOfSurfacesWithoutLocal,
    /// A local roughness sign lost its support binding and is shown unresolved.
    RoughnessLostBinding { annotation: usize },
    /// A roughness sign or shelf collides with another sheet object.
    RoughnessCollision { annotation: usize, target: RoughnessCollisionTarget },
    /// Critical: a sheet-metal part has no thickness designation (neither linear dimension nor `s<t>` callout).
    SheetThicknessMissing { thickness_mm: String },
    /// Duplicate: sheet thickness is designated more than once (e.g. both linear dimension and `s<t>` callout).
    SheetThicknessDuplicate { annotations: Vec<usize> },
}

impl NormcontrolIssue {
    /// Stable deterministic key used to mute/hide this issue on a sheet.
    pub fn stable_key(&self) -> String {
        let value = serde_json::to_value(self).unwrap_or(serde_json::Value::Null);
        let mut out = String::new();
        canonical_issue_key(&value, &mut out);
        out
    }
}

fn canonical_issue_key(value: &serde_json::Value, out: &mut String) {
    match value {
        serde_json::Value::Null => out.push_str("null"),
        serde_json::Value::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
        serde_json::Value::Number(value) => out.push_str(&value.to_string()),
        serde_json::Value::String(value) => out.push_str(&serde_json::to_string(value).unwrap_or_default()),
        serde_json::Value::Array(values) => {
            out.push('[');
            for (index, value) in values.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                canonical_issue_key(value, out);
            }
            out.push(']');
        }
        serde_json::Value::Object(map) => {
            out.push('{');
            let sorted: BTreeMap<&String, &serde_json::Value> = map.iter().collect();
            for (index, (key, value)) in sorted.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key).unwrap_or_default());
                out.push(':');
                canonical_issue_key(value, out);
            }
            out.push('}');
        }
    }
}

/// Deterministic norm-control report for one drawing sheet.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NormcontrolReport {
    pub issues: Vec<NormcontrolIssue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub muted: Vec<NormcontrolIssue>,
}

impl NormcontrolReport {
    pub fn is_empty(&self) -> bool {
        self.issues.is_empty()
    }
}

fn trim_designation_token(token: &str) -> &str {
    token.trim_matches(|c: char| matches!(c, ',' | '.' | ';' | ':' | '(' | ')' | '[' | ']' | '{' | '}' | '«' | '»' | '"' | '!'))
}

fn is_designation_letter(ch: char) -> bool {
    matches!(ch, 'А'..='Я' | 'Ё' | 'A'..='Z')
}

fn parse_designation_token(token: &str) -> Option<char> {
    let token = trim_designation_token(token.trim());
    let chars: Vec<char> = token.chars().collect();
    if chars.len() == 1 && is_designation_letter(chars[0]) {
        return Some(chars[0]);
    }
    if chars.len() == 3 && chars[1] == '-' && chars[0] == chars[2] && is_designation_letter(chars[0]) {
        return Some(chars[0]);
    }
    None
}

fn strip_tt_item_number(line: &str) -> &str {
    let trimmed = line.trim();
    let bytes = trimmed.as_bytes();
    let mut index = 0;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    if index > 0 && index < bytes.len() && matches!(bytes[index], b'.' | b')') {
        index += 1;
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        &trimmed[index..]
    } else {
        trimmed
    }
}

/// Extracts explicit designation letters from contexts such as `вид А`, `разрез А-А`,
/// `поверхность Б` or `пов. В`, ignoring words and material/standard acronyms.
fn extract_designation_letters(line: &str) -> Vec<char> {
    let tokens: Vec<String> = line.split_whitespace().map(|token| trim_designation_token(token).to_lowercase()).collect();
    let mut found = Vec::new();
    for (index, keyword) in tokens.iter().enumerate() {
        let keyword = keyword.as_str();
        if !matches!(keyword, "вид" | "разрез" | "сечение" | "элемент" | "поверхность" | "пов" | "участок" | "зона" | "место" | "база")
        {
            continue;
        }
        let Some(raw_next) = line.split_whitespace().nth(index + 1) else { continue };
        if let Some(letter) = parse_designation_token(raw_next)
            && !found.contains(&letter)
        {
            found.push(letter);
        }
    }
    found
}

fn note_matches_suffix(note: &str, suffix: &str) -> bool {
    let note = note.trim();
    let suffix = suffix.trim();
    !note.is_empty() && !suffix.is_empty() && (note == suffix || note.starts_with(suffix) || note.ends_with(suffix))
}

fn normalize_note_text(text: &str) -> String {
    text.trim().trim_end_matches('.').split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase().replace('ё', "е")
}

fn strip_note_marks(text: &str) -> &str {
    text.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '*' | '=')).trim()
}

fn marked_note(mark: &str, note: &str) -> String {
    let mark = mark.trim();
    let note = note.trim();
    if mark.is_empty() || note.starts_with(mark) { note.to_owned() } else { format!("{mark} {note}") }
}

fn managed_reference_note_bodies(style: &ReferenceDimStyle) -> BTreeSet<String> {
    let defaults = ReferenceDimStyle::default();
    let mut bodies = BTreeSet::new();
    for candidate in [style, &defaults] {
        for note in [candidate.reference_note_single.as_str(), candidate.reference_note_plural.as_str(), candidate.all_reference_note.as_str()] {
            bodies.insert(normalize_note_text(note));
            bodies.insert(normalize_note_text(strip_note_marks(note)));
        }
        for (mark, note) in [
            (candidate.tool_controlled_mark.as_str(), candidate.tool_controlled_note.as_str()),
            (candidate.fitting_allowance_mark.as_str(), candidate.fitting_allowance_note.as_str()),
        ] {
            let marked = marked_note(mark, note);
            for body in [marked.as_str(), note] {
                bodies.insert(normalize_note_text(body));
                bodies.insert(normalize_note_text(strip_note_marks(body)));
            }
        }
    }
    bodies.insert(normalize_note_text("* Размеры для справок."));
    bodies.insert("размеры для справок".into());
    bodies.remove("");
    bodies
}

fn annotation_reference(annotation: &DrawingAnnotation, settings: &DrawingAutomationSettings) -> bool {
    if annotation.reference() == Some(true) {
        return true;
    }
    let ref_suffix = if settings.reference_suffix.trim().is_empty() { "*" } else { settings.reference_suffix.trim() };
    let ctrl_suffix = if settings.controlled_suffix.trim().is_empty() { "**" } else { settings.controlled_suffix.trim() };
    let note = annotation.note().unwrap_or("");
    !note_matches_suffix(note, ctrl_suffix) && note_matches_suffix(note, ref_suffix)
}

fn note_has_tolerance(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    if chars.contains(&'±') {
        return true;
    }
    for (i, &ch) in chars.iter().enumerate() {
        let next = chars.get(i + 1).copied();
        if matches!(ch, '+' | '-') && next.is_some_and(|c| c.is_ascii_digit()) {
            return true;
        }
        if ch.is_ascii_alphabetic() && next.is_some_and(|c| c.is_ascii_digit()) {
            return true;
        }
    }
    false
}

/// Deterministically synchronizes GOST reference/tool/fitting notes in technical requirements,
/// preserving user-written items. Returns the new requirement lines.
pub fn sync_reference_technical_requirements(page: &DrawingPage, template: &StandardTemplate) -> Vec<String> {
    let style = &template.reference_dim;
    let settings = &template.automation;
    let managed = managed_reference_note_bodies(style);
    let mut lines: Vec<String> = page
        .technical_requirements
        .iter()
        .filter(|line| !managed.contains(&normalize_note_text(strip_note_marks(line))))
        .filter(|line| !managed.contains(&normalize_note_text(line)))
        .cloned()
        .collect();
    let reference_count = page.annotations().iter().filter(|annotation| annotation_reference(annotation, settings)).count();
    let mut tool_count = 0usize;
    let mut fitting_count = 0usize;
    for annotation in page.annotations() {
        match annotation.qualifier() {
            Some(DimensionQualifier::ToolControlled) => tool_count += 1,
            Some(DimensionQualifier::FittingAllowance) => fitting_count += 1,
            _ => {}
        }
    }
    if page.all_dimensions_reference {
        if !style.all_reference_note.trim().is_empty() {
            lines.push(style.all_reference_note.trim().to_owned());
        }
    } else if reference_count > 0 {
        let note = if reference_count == 1 { &style.reference_note_single } else { &style.reference_note_plural };
        if !note.trim().is_empty() {
            lines.push(note.trim().to_owned());
        }
    }
    if tool_count > 0 && !style.tool_controlled_note.trim().is_empty() {
        lines.push(marked_note(&style.tool_controlled_mark, &style.tool_controlled_note));
    }
    if fitting_count > 0 && !style.fitting_allowance_note.trim().is_empty() {
        lines.push(marked_note(&style.fitting_allowance_mark, &style.fitting_allowance_note));
    }
    if let Some(general) = &page.general_tolerance {
        let _ = super::push_unique_requirement(&mut lines, &general.record_text());
    }
    for note in &page.tolerance_notes {
        let _ = super::push_unique_requirement(&mut lines, &note.record_text());
    }
    lines
}

fn tt_mentions_note(lines: &[String], note: &str) -> bool {
    let target = normalize_note_text(strip_note_marks(note));
    !target.is_empty() && lines.iter().any(|line| normalize_note_text(strip_note_marks(line)).contains(&target))
}

fn sheet_mark_flags(page: &DrawingPage, settings: &DrawingAutomationSettings) -> (bool, bool) {
    let ref_suffix = if settings.reference_suffix.trim().is_empty() { "*" } else { settings.reference_suffix.trim() };
    let ctrl_suffix = if settings.controlled_suffix.trim().is_empty() { "**" } else { settings.controlled_suffix.trim() };
    let mut has_reference = false;
    let mut has_controlled = false;
    for annotation in page.annotations() {
        let explicit_reference = annotation.reference() == Some(true);
        let note = annotation.note().unwrap_or("");
        let controlled = note_matches_suffix(note, ctrl_suffix);
        let reference = !controlled && note_matches_suffix(note, ref_suffix);
        has_reference |= explicit_reference || reference;
        has_controlled |= controlled;
    }
    (has_reference, has_controlled)
}

fn tt_note_flags(lines: &[String], settings: &DrawingAutomationSettings, style: &ReferenceDimStyle) -> (bool, bool, bool) {
    let ref_suffix = if settings.reference_suffix.trim().is_empty() { "*" } else { settings.reference_suffix.trim() };
    let ctrl_suffix = if settings.controlled_suffix.trim().is_empty() { "**" } else { settings.controlled_suffix.trim() };
    let mut reference_mark = false;
    let mut controlled_mark = false;
    let mut controlled_phrase = false;
    let special_notes = [normalize_note_text(&style.tool_controlled_note), normalize_note_text(&style.fitting_allowance_note)];
    for line in lines {
        let body = strip_tt_item_number(line);
        let lower = body.to_lowercase();
        let normalized = normalize_note_text(strip_note_marks(body));
        let is_special = special_notes.iter().any(|note| !note.is_empty() && normalized.contains(note));
        let is_controlled_mark = !ctrl_suffix.is_empty() && body.starts_with(ctrl_suffix);
        let is_reference_mark = !is_controlled_mark && !is_special && !ref_suffix.is_empty() && body.starts_with(ref_suffix);
        controlled_mark |= is_controlled_mark;
        reference_mark |= is_reference_mark;
        controlled_phrase |= lower.contains("обеспечиваем") || lower.contains("контрольн");
    }
    (reference_mark, controlled_mark, controlled_phrase)
}

fn insert_designation_letter(letters: &mut BTreeSet<char>, text: &str) {
    if let Some(letter) = parse_designation_token(text) {
        letters.insert(letter);
    }
}

fn sheet_designation_letters(page: &DrawingPage) -> BTreeSet<char> {
    let mut letters = BTreeSet::new();
    for view in &page.views {
        if let Some(section) = &view.section
            && let Some(letter) = &section.letter
        {
            insert_designation_letter(&mut letters, letter);
        }
        if let Some(section) = &view.complex_section
            && let Some(letter) = &section.letter
        {
            insert_designation_letter(&mut letters, letter);
        }
        if let Some(auxiliary) = &view.auxiliary
            && let Some(letter) = &auxiliary.letter
        {
            insert_designation_letter(&mut letters, letter);
        }
        if let Some(local) = &view.local
            && let Some(letter) = &local.letter
        {
            insert_designation_letter(&mut letters, letter);
        }
        if let Some(detail) = &view.detail {
            if let Some(letter) = &detail.letter {
                insert_designation_letter(&mut letters, letter);
            }
            if let Some(section) = &detail.as_section
                && let Some(letter) = &section.letter
            {
                insert_designation_letter(&mut letters, letter);
            }
        }
    }
    for label in page.view_labels.values() {
        if let Some(first) = label.text.split_whitespace().next() {
            insert_designation_letter(&mut letters, first);
        }
    }
    for callout in page.detail_callouts.values() {
        insert_designation_letter(&mut letters, &callout.letter);
    }
    for arrow in page.view_arrows.values() {
        insert_designation_letter(&mut letters, &arrow.letter);
    }
    for mark in page.section_marks.values() {
        for text in &mark.texts {
            for token in text.text.split_whitespace() {
                insert_designation_letter(&mut letters, token);
            }
        }
    }
    for annotation in page.annotations() {
        if let DrawingAnnotation::Leader(leader) = annotation {
            for line in leader.text_above.iter().chain(&leader.text_below) {
                for token in line.split_whitespace() {
                    insert_designation_letter(&mut letters, token);
                }
                for letter in extract_designation_letters(line) {
                    letters.insert(letter);
                }
            }
        }
    }
    letters
}

fn segment_lists_intersect(first: &[[Vec2; 2]], second: &[[Vec2; 2]]) -> bool {
    first.iter().any(|[a, b]| second.iter().any(|[c, d]| segments_intersect_exact([a.x, a.y], [b.x, b.y], [c.x, c.y], [d.x, d.y])))
}

type LeaderLineMap = BTreeMap<usize, Vec<[Vec2; 2]>>;

fn annotation_leader_and_dimension_lines(page: &DrawingPage) -> (LeaderLineMap, LeaderLineMap) {
    let annotations = page.annotations();
    let mut leaders = BTreeMap::new();
    let mut dimensions = BTreeMap::new();
    for hit in page.dimension_hits() {
        let Some(annotation) = annotations.get(hit.annotation) else { continue };
        let Some(strokes) = page.strokes.get(hit.strokes.clone()) else { continue };
        if matches!(annotation, DrawingAnnotation::Leader(_)) {
            let segments: Vec<[Vec2; 2]> = strokes
                .iter()
                .filter_map(|stroke| {
                    if stroke.element != DrawingElement::DimensionLine {
                        return None;
                    }
                    let Geometry::Line { from, to } = stroke.geometry else { return None };
                    if from == to || from[1] == to[1] {
                        return None;
                    }
                    Some([Vec2::new(from[0], from[1]), Vec2::new(to[0], to[1])])
                })
                .collect();
            if !segments.is_empty() {
                leaders.insert(hit.annotation, segments);
            }
        } else {
            let segments: Vec<[Vec2; 2]> = strokes
                .iter()
                .filter_map(|stroke| {
                    if stroke.element != DrawingElement::DimensionLine {
                        return None;
                    }
                    let Geometry::Line { from, to } = stroke.geometry else { return None };
                    (from != to).then_some([Vec2::new(from[0], from[1]), Vec2::new(to[0], to[1])])
                })
                .collect();
            if !segments.is_empty() {
                dimensions.insert(hit.annotation, segments);
            }
        }
    }
    (leaders, dimensions)
}

fn sheet_leader_style(page: &DrawingPage) -> mcadr_drawing::sheet::LeaderStyle {
    page.dimension_views
        .get(&DimensionView::Flat)
        .or_else(|| page.dimension_views.values().next())
        .map(|geometry| geometry.leaders)
        .unwrap_or_default()
}

fn first_unsigned_integer(text: &str) -> Option<u32> {
    let mut digits = String::new();
    for ch in text.chars() {
        if ch.is_ascii_digit() {
            digits.push(ch);
        } else if !digits.is_empty() {
            break;
        }
    }
    digits.parse().ok()
}

fn parse_ls_count(text: &str) -> Option<u32> {
    let trimmed = text.trim();
    let open = trimmed.find('(')?;
    let rest = &trimmed[open + 1..];
    let close = rest.find(')')?;
    rest[..close].trim().parse::<u32>().ok()
}

fn parse_angle_degrees(text: &str) -> Option<f64> {
    let cleaned: String =
        text.chars().filter(|ch| !ch.is_whitespace() && !matches!(ch, '*' | '°' | 'º')).map(|ch| if ch == ',' { '.' } else { ch }).collect();
    if cleaned.is_empty() {
        return None;
    }
    let value = cleaned.parse::<f64>().ok()?;
    value.is_finite().then_some(value)
}

fn angle_values_equal(first: f64, second: f64) -> bool {
    mcadr_ops::within_rounding(first - second, first.abs().max(second.abs()).max(1.0))
}

fn push_bend_sync_issues(page: &DrawingPage, leaders: mcadr_drawing::sheet::LeaderStyle, issues: &mut Vec<NormcontrolIssue>) {
    if !page.bend_table_shown {
        return;
    }
    let visible_bends: Vec<&PlacedBendCallout> =
        page.bend_callouts.iter().filter(|callout| !callout.hidden && callout.key != crate::drawing::BEND_LS_CALLOUT_KEY).collect();
    for callout in &visible_bends {
        if !page.bend_table_rows.iter().any(|row| row.key == callout.key) {
            issues.push(NormcontrolIssue::BendCalloutMissingRow { key: callout.key.clone(), order: callout.order });
        }
    }
    for row in &page.bend_table_rows {
        if !visible_bends.iter().any(|callout| callout.key == row.key) {
            issues.push(NormcontrolIssue::BendTableRowMissingCallout { key: row.key.clone(), order_label: row.order_label.clone() });
        }
    }
    for callout in &visible_bends {
        let Some(row) = page.bend_table_rows.iter().find(|row| row.key == callout.key) else { continue };
        let Some(row_order) = first_unsigned_integer(&row.order_label) else { continue };
        if callout.order != row_order {
            issues.push(NormcontrolIssue::BendNumberMismatch {
                key: callout.key.clone(),
                callout_order: callout.order,
                row_order_label: row.order_label.clone(),
            });
        }
    }
    if leaders.bend_show_ls_callout && page.bend_total_count > 0 {
        let visible_ls = page.bend_callouts.iter().find(|callout| !callout.hidden && callout.key == crate::drawing::BEND_LS_CALLOUT_KEY);
        let Some(ls) = visible_ls else {
            issues.push(NormcontrolIssue::BendLsCalloutMissing);
            return;
        };
        // An unparsable count is reported as zero so corrupted summary text is still flagged.
        let shown = parse_ls_count(&ls.text).unwrap_or(0);
        if shown != page.bend_total_count {
            issues.push(NormcontrolIssue::BendLsCountMismatch { shown, expected: page.bend_total_count });
        }
    }
}

fn push_bend_angle_issues(page: &DrawingPage, leaders: mcadr_drawing::sheet::LeaderStyle, issues: &mut Vec<NormcontrolIssue>) {
    let mode = leaders.bend_table_angle_mode;
    let end_view_angles: Vec<(String, f64)> = page
        .annotations()
        .iter()
        .enumerate()
        .filter_map(|(index, annotation)| {
            let DrawingAnnotation::Angular(angular) = annotation else { return None };
            if angular.view == DimensionView::Flat {
                return None;
            }
            let label = page.dimension_labels.get(&index)?;
            let value = parse_angle_degrees(&label.text)?;
            Some((label.text.clone(), value))
        })
        .collect();
    for row in &page.bend_table_rows {
        let expected_value = match mode {
            mcadr_bends::BendTableAngleMode::InnerAngle => row.inner_angle_deg,
            mcadr_bends::BendTableAngleMode::TurnAngle => row.turn_angle_deg,
        };
        let expected_text = mcadr_bends::format_gost_number(expected_value);
        let shown_matches = parse_angle_degrees(&row.angle_text).is_some_and(|shown| angle_values_equal(shown, expected_value));
        if !shown_matches {
            issues.push(NormcontrolIssue::BendTableAngleMismatch {
                key: row.key.clone(),
                order_label: row.order_label.clone(),
                shown: row.angle_text.clone(),
                expected: expected_text,
            });
        }
        if !end_view_angles.is_empty() {
            let end_view_matches = end_view_angles
                .iter()
                .any(|(_, value)| angle_values_equal(*value, expected_value) || angle_values_equal(*value, 180.0 - expected_value));
            if !end_view_matches {
                issues.push(NormcontrolIssue::BendAngleEndViewMismatch {
                    key: row.key.clone(),
                    order_label: row.order_label.clone(),
                    table_angle: row.angle_text.clone(),
                    end_view_angle: end_view_angles[0].0.clone(),
                });
            }
        }
    }
}

fn callout_collides_dimension(page: &DrawingPage, rect: SheetRect) -> BTreeSet<usize> {
    let annotations = page.annotations();
    let mut collided = BTreeSet::new();
    for hit in page.dimension_hits() {
        if matches!(annotations.get(hit.annotation), Some(DrawingAnnotation::Leader(_))) {
            continue;
        }
        if page.dimension_hit_rect(hit).is_some_and(|text_rect| sheet_rects_overlap(rect, text_rect)) {
            collided.insert(hit.annotation);
        }
        let Some(strokes) = page.strokes.get(hit.strokes.clone()) else { continue };
        if strokes.iter().any(|stroke| stroke.element == DrawingElement::DimensionLine && stroke_intersects_rect(*stroke, rect)) {
            collided.insert(hit.annotation);
        }
    }
    for (&index, mark) in &page.dimension_labels {
        if matches!(annotations.get(index), Some(DrawingAnnotation::Leader(_))) {
            continue;
        }
        let label_rect =
            SheetRect { x: mark.center[0] - mark.width_mm * 0.5, y: mark.center[1] - mark.height_mm * 0.5, w: mark.width_mm, h: mark.height_mm };
        if rects_overlap(rect, label_rect) {
            collided.insert(index);
        }
    }
    collided
}

fn push_bend_collision_issues(page: &DrawingPage, issues: &mut Vec<NormcontrolIssue>) {
    let visible: Vec<&PlacedBendCallout> = page.bend_callouts.iter().filter(|callout| !callout.hidden).collect();
    for callout in &visible {
        let rect = SheetRect { x: callout.rect[0], y: callout.rect[1], w: callout.rect[2], h: callout.rect[3] };
        if let Some([x, y, w, h]) = page.bend_table_rect
            && rects_overlap(rect, SheetRect { x, y, w, h })
        {
            issues.push(NormcontrolIssue::BendCalloutCollision { key: callout.key.clone(), target: BendCollisionTarget::BendTable });
        }
        let hits_contour =
            page.strokes.iter().any(|stroke| stroke.element == DrawingElement::Contour && stroke_intersects_rect(*stroke, rect))
                || page.dimensions.contour_views.iter().find(|(view, _)| *view == callout.view_key).is_some_and(|(_, range)| {
                    page.dimensions.contours[range.clone()].iter().any(|(stroke, _)| stroke_intersects_rect(*stroke, rect))
                });
        if hits_contour {
            issues.push(NormcontrolIssue::BendCalloutCollision { key: callout.key.clone(), target: BendCollisionTarget::Contour });
        }
        for index in callout_collides_dimension(page, rect) {
            issues.push(NormcontrolIssue::BendCalloutCollision { key: callout.key.clone(), target: BendCollisionTarget::Dimension(index) });
        }
    }
    for (first_index, first) in visible.iter().enumerate() {
        let first_rect = SheetRect { x: first.rect[0], y: first.rect[1], w: first.rect[2], h: first.rect[3] };
        for second in visible.iter().skip(first_index + 1) {
            let second_rect = SheetRect { x: second.rect[0], y: second.rect[1], w: second.rect[2], h: second.rect[3] };
            if rects_overlap(first_rect, second_rect) {
                issues.push(NormcontrolIssue::BendCalloutOverlap { first: first.key.clone(), second: second.key.clone() });
            }
        }
    }
}

fn hole_symbol_name(symbol: HoleSummarySymbol) -> &'static str {
    match symbol {
        HoleSummarySymbol::Quadrant => "quadrant",
        HoleSummarySymbol::Half => "half",
        HoleSummarySymbol::ThreeQuarters => "three_quarters",
        HoleSummarySymbol::Diagonals => "diagonals",
    }
}

fn hole_callout_label(callout: &PlacedHoleCallout) -> String {
    if !callout.text.is_empty() {
        callout.text.clone()
    } else if let Some(marker) = &callout.group_marker {
        marker.clone()
    } else if let Some(symbol) = callout.symbol {
        hole_symbol_name(symbol).to_owned()
    } else {
        callout.number.to_string()
    }
}

fn hole_row_marker(row: &HoleTableRowInfo) -> Option<String> {
    row.marker.clone().or_else(|| row.marker_symbol.map(|symbol| hole_symbol_name(symbol).to_owned()))
}

fn hole_topo_id_from_key(key: &str) -> Option<TopoId> {
    key.strip_prefix("hole-").and_then(TopoId::parse)
}

fn push_hole_sync_issues(page: &DrawingPage, issues: &mut Vec<NormcontrolIssue>) {
    if page.hole_table_config.is_some() && page.hole_table_datum_lost {
        issues.push(NormcontrolIssue::HoleTableDatumLost);
    }
    if !page.hole_table_shown {
        return;
    }
    let visible: Vec<&PlacedHoleCallout> = page.hole_callouts.iter().filter(|callout| !callout.hidden).collect();
    let visible_by_key: BTreeMap<&str, &PlacedHoleCallout> = visible.iter().map(|callout| (callout.key.as_str(), *callout)).collect();
    match page.hole_table_mode {
        Some(HoleTableMode::Coordinate) => {
            let table_keys: BTreeSet<&str> = page.hole_table_rows.iter().flat_map(|row| row.hole_keys.iter().map(String::as_str)).collect();
            for callout in &visible {
                if !table_keys.contains(callout.key.as_str()) {
                    issues.push(NormcontrolIssue::HoleCalloutMissingRow { key: callout.key.clone(), label: hole_callout_label(callout) });
                }
            }
            for row in &page.hole_table_rows {
                let has_visible = row.hole_keys.iter().any(|key| visible_by_key.contains_key(key.as_str()));
                if !has_visible {
                    let key = row.hole_keys.first().cloned().unwrap_or_else(|| row.key.clone());
                    let label = row.number.map(|number| number.to_string()).unwrap_or_else(|| row.key.clone());
                    issues.push(NormcontrolIssue::HoleTableRowMissingCallout { key, label });
                }
                let Some(row_number) = row.number else { continue };
                for key in &row.hole_keys {
                    let Some(callout) = visible_by_key.get(key.as_str()) else { continue };
                    if callout.number != row_number {
                        issues.push(NormcontrolIssue::HoleNumberMismatch { key: key.clone(), callout_number: callout.number, row_number });
                    }
                }
            }
        }
        Some(HoleTableMode::Summary) => {
            let table_keys: BTreeSet<&str> = page.hole_table_rows.iter().flat_map(|row| row.hole_keys.iter().map(String::as_str)).collect();
            for callout in &visible {
                if !table_keys.contains(callout.key.as_str()) {
                    issues.push(NormcontrolIssue::HoleCalloutMissingRow { key: callout.key.clone(), label: hole_callout_label(callout) });
                }
            }
            let mut missing_seen: BTreeSet<&str> = BTreeSet::new();
            for row in &page.hole_table_rows {
                let marker = hole_row_marker(row);
                let label = marker.clone().unwrap_or_else(|| row.key.clone());
                for key in &row.hole_keys {
                    if !visible_by_key.contains_key(key.as_str()) && missing_seen.insert(key.as_str()) {
                        issues.push(NormcontrolIssue::HoleTableRowMissingCallout { key: key.clone(), label: label.clone() });
                    }
                }
                let actual = u32::try_from(row.hole_keys.len()).unwrap_or(u32::MAX);
                if row.count != actual {
                    issues.push(NormcontrolIssue::HoleSummaryCountMismatch {
                        group_key: row.key.clone(),
                        marker: marker.unwrap_or_default(),
                        shown: row.count,
                        actual,
                    });
                }
            }
        }
        None => {}
    }
}

fn push_hole_duplicate_dim_issues(page: &DrawingPage, issues: &mut Vec<NormcontrolIssue>) {
    if !page.hole_table_shown {
        return;
    }
    let Some(table_view) = page.hole_table_view else { return };
    let mut holes: BTreeSet<TopoId> = BTreeSet::new();
    for row in &page.hole_table_rows {
        for key in &row.hole_keys {
            if let Some(id) = hole_topo_id_from_key(key) {
                holes.insert(id);
            }
        }
    }
    for callout in &page.hole_callouts {
        if let Some(id) = hole_topo_id_from_key(&callout.key) {
            holes.insert(id);
        }
    }
    if holes.is_empty() {
        return;
    }
    for (index, annotation) in page.annotations().iter().enumerate() {
        if annotation.view() != table_view {
            continue;
        }
        let hit = match annotation {
            DrawingAnnotation::Diameter(dimension) => TopoId::parse(&dimension.diameter_target).filter(|id| holes.contains(id)),
            DrawingAnnotation::Linear(dimension) if !dimension.reference => dimension.anchors.iter().find_map(|anchor| {
                if anchor.kind != AnchorKind::Center {
                    return None;
                }
                TopoId::parse(&anchor.id).filter(|id| holes.contains(id))
            }),
            _ => None,
        };
        if let Some(id) = hit {
            issues.push(NormcontrolIssue::HoleDuplicateDimension { annotation: index, hole_key: super::hole_callout_key(&id) });
        }
    }
}

fn push_hole_collision_issues(page: &DrawingPage, issues: &mut Vec<NormcontrolIssue>) {
    let visible: Vec<&PlacedHoleCallout> = page.hole_callouts.iter().filter(|callout| !callout.hidden).collect();
    for callout in &visible {
        let rect = SheetRect { x: callout.rect[0], y: callout.rect[1], w: callout.rect[2], h: callout.rect[3] };
        if let Some([x, y, w, h]) = page.hole_table_rect
            && rects_overlap(rect, SheetRect { x, y, w, h })
        {
            issues.push(NormcontrolIssue::HoleCalloutCollision { key: callout.key.clone(), target: HoleCollisionTarget::HoleTable });
        }
        let view = page.hole_table_view.unwrap_or(callout.view_key);
        let hits_contour =
            page.strokes.iter().any(|stroke| stroke.element == DrawingElement::Contour && stroke_intersects_rect(*stroke, rect))
                || page.dimensions.contour_views.iter().find(|(key, _)| *key == view).is_some_and(|(_, range)| {
                    page.dimensions.contours[range.clone()].iter().any(|(stroke, _)| stroke_intersects_rect(*stroke, rect))
                });
        if hits_contour {
            issues.push(NormcontrolIssue::HoleCalloutCollision { key: callout.key.clone(), target: HoleCollisionTarget::Contour });
        }
        for index in callout_collides_dimension(page, rect) {
            issues.push(NormcontrolIssue::HoleCalloutCollision { key: callout.key.clone(), target: HoleCollisionTarget::Dimension(index) });
        }
    }
    for (first_index, first) in visible.iter().enumerate() {
        let first_rect = SheetRect { x: first.rect[0], y: first.rect[1], w: first.rect[2], h: first.rect[3] };
        for second in visible.iter().skip(first_index + 1) {
            let second_rect = SheetRect { x: second.rect[0], y: second.rect[1], w: second.rect[2], h: second.rect[3] };
            if rects_overlap(first_rect, second_rect) {
                issues.push(NormcontrolIssue::HoleCalloutOverlap { first: first.key.clone(), second: second.key.clone() });
            }
        }
    }
}

fn quantized_coordinate(value: f64) -> i64 {
    if !value.is_finite() {
        return 0;
    }
    let scaled = (value * 1_000_000.0).round();
    if scaled == 0.0 { 0 } else { scaled as i64 }
}

fn dimension_geometry_keys(page: &DrawingPage, annotation: &DrawingAnnotation) -> Vec<String> {
    match annotation {
        DrawingAnnotation::Linear(dim) => {
            let mut anchors = [&dim.anchors[0], &dim.anchors[1]];
            anchors.sort_by(|a, b| a.id.cmp(&b.id).then_with(|| format!("{:?}", a.kind).cmp(&format!("{:?}", b.kind))));
            let mut keys =
                vec![format!("linear:{:?}:{}:{:?}:{}:{:?}", dim.direction, anchors[0].id, anchors[0].kind, anchors[1].id, anchors[1].kind)];
            // Same projected span on the same view is a duplicate even when anchored to
            // different parallel edges (e.g. overall width taken on top and bottom edges).
            if let Some(geometry) = page.dimension_views.get(&dim.view)
                && let (Some(a), Some(b)) = (geometry.anchor_point(&dim.anchors[0]), geometry.anchor_point(&dim.anchors[1]))
            {
                let span = match dim.direction {
                    LinearDirection::Horizontal => {
                        let mut xs = [quantized_coordinate(a[0]), quantized_coordinate(b[0])];
                        xs.sort_unstable();
                        format!("{}..{}", xs[0], xs[1])
                    }
                    LinearDirection::Vertical => {
                        let mut ys = [quantized_coordinate(a[1]), quantized_coordinate(b[1])];
                        ys.sort_unstable();
                        format!("{}..{}", ys[0], ys[1])
                    }
                    LinearDirection::Aligned => {
                        let mut points =
                            [(quantized_coordinate(a[0]), quantized_coordinate(a[1])), (quantized_coordinate(b[0]), quantized_coordinate(b[1]))];
                        points.sort_unstable();
                        format!("{}:{}..{}:{}", points[0].0, points[0].1, points[1].0, points[1].1)
                    }
                };
                keys.push(format!("linear_span:{:?}:{:?}:{span}", dim.view, dim.direction));
            }
            keys
        }
        DrawingAnnotation::Angular(dim) => {
            let mut edges = [dim.edges[0].as_str(), dim.edges[1].as_str()];
            edges.sort();
            vec![format!("angular:{}|{}", edges[0], edges[1])]
        }
        DrawingAnnotation::ArcLength(dim) => vec![format!("arc_length:{}", dim.arc)],
        DrawingAnnotation::Radius(dim) => vec![format!("radius:{}", dim.arc)],
        DrawingAnnotation::Diameter(dim) => vec![format!("diameter:{}", dim.diameter_target)],
        DrawingAnnotation::RectSection(dim) => {
            let mut edges = [dim.rect_edges[0].as_str(), dim.rect_edges[1].as_str()];
            edges.sort();
            vec![format!("rect_section:{}|{}", edges[0], edges[1])]
        }
        DrawingAnnotation::Chamfer(dim) => vec![format!("chamfer:{}", dim.chamfer_edge)],
        DrawingAnnotation::Slope(dim) => vec![format!("slope:{}", dim.slope_edge)],
        DrawingAnnotation::Leader(_) | DrawingAnnotation::Roughness(_) => Vec::new(),
    }
}

fn push_duplicate_dimension_issues(page: &DrawingPage, settings: &DrawingAutomationSettings, issues: &mut Vec<NormcontrolIssue>) {
    if page.all_dimensions_reference {
        return;
    }
    let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, annotation) in page.annotations().iter().enumerate() {
        if annotation.reference().is_none() || annotation_reference(annotation, settings) {
            continue;
        }
        for key in dimension_geometry_keys(page, annotation) {
            groups.entry(key).or_default().push(index);
        }
    }
    let mut pairs: BTreeSet<(usize, usize)> = BTreeSet::new();
    for indices in groups.values() {
        for (position, &first) in indices.iter().enumerate() {
            for &second in &indices[position + 1..] {
                let (first, second) = if first < second { (first, second) } else { (second, first) };
                if first != second {
                    pairs.insert((first, second));
                }
            }
        }
    }
    for (first_annotation, second_annotation) in pairs {
        issues.push(NormcontrolIssue::DuplicateDimension { first_annotation, second_annotation });
    }
}

fn collect_simple_cycles(
    start: i64,
    current: i64,
    adjacency: &BTreeMap<i64, Vec<(i64, usize)>>,
    visited: &mut BTreeSet<i64>,
    edges: &mut Vec<usize>,
    cycles: &mut BTreeSet<Vec<usize>>,
) {
    for &(next, annotation) in adjacency.get(&current).into_iter().flatten() {
        if next == start {
            if edges.len() + 1 >= 3 {
                let mut cycle = edges.clone();
                cycle.push(annotation);
                cycle.sort_unstable();
                cycle.dedup();
                if cycle.len() >= 3 {
                    cycles.insert(cycle);
                }
            }
            continue;
        }
        if next < start || visited.contains(&next) || edges.contains(&annotation) {
            continue;
        }
        visited.insert(next);
        edges.push(annotation);
        collect_simple_cycles(start, next, adjacency, visited, edges, cycles);
        edges.pop();
        visited.remove(&next);
    }
}

fn push_closed_chain_issues(page: &DrawingPage, settings: &DrawingAutomationSettings, issues: &mut Vec<NormcontrolIssue>) {
    if page.all_dimensions_reference {
        return;
    }
    let mut by_direction: BTreeMap<(DimensionView, LinearDirection), Vec<usize>> = BTreeMap::new();
    for (index, annotation) in page.annotations().iter().enumerate() {
        let DrawingAnnotation::Linear(dim) = annotation else { continue };
        if dim.from_zero || annotation_reference(annotation, settings) {
            continue;
        }
        if !matches!(dim.direction, LinearDirection::Horizontal | LinearDirection::Vertical) {
            continue;
        }
        by_direction.entry((dim.view, dim.direction)).or_default().push(index);
    }
    for ((view, direction), indices) in by_direction {
        if indices.len() < 3 {
            continue;
        }
        let Some(geometry) = page.dimension_views.get(&view) else { continue };
        let axis = usize::from(direction == LinearDirection::Vertical);
        let mut adjacency: BTreeMap<i64, Vec<(i64, usize)>> = BTreeMap::new();
        for index in indices {
            let DrawingAnnotation::Linear(dim) = &page.annotations()[index] else { continue };
            let (Some(a), Some(b)) = (geometry.anchor_point(&dim.anchors[0]), geometry.anchor_point(&dim.anchors[1])) else { continue };
            let from = quantized_coordinate(a[axis]);
            let to = quantized_coordinate(b[axis]);
            if from == to {
                continue;
            }
            adjacency.entry(from).or_default().push((to, index));
            adjacency.entry(to).or_default().push((from, index));
        }
        for neighbors in adjacency.values_mut() {
            neighbors.sort_unstable();
            neighbors.dedup();
        }
        let mut cycles: BTreeSet<Vec<usize>> = BTreeSet::new();
        let starts: Vec<i64> = adjacency.keys().copied().collect();
        for start in starts {
            let mut visited = BTreeSet::from([start]);
            let mut edges = Vec::new();
            collect_simple_cycles(start, start, &adjacency, &mut visited, &mut edges, &mut cycles);
        }
        for cycle in cycles {
            issues.push(NormcontrolIssue::ClosedDimensionChain { view, direction, annotations: cycle });
        }
    }
}

fn push_machined_unmachined_issues(page: &DrawingPage, settings: &DrawingAutomationSettings, issues: &mut Vec<NormcontrolIssue>) {
    if page.all_dimensions_reference {
        return;
    }
    let mut by_direction: BTreeMap<LinearDirection, Vec<usize>> = BTreeMap::new();
    for (index, annotation) in page.annotations().iter().enumerate() {
        let DrawingAnnotation::Linear(dim) = annotation else { continue };
        if !matches!(dim.direction, LinearDirection::Horizontal | LinearDirection::Vertical) {
            continue;
        }
        if annotation_reference(annotation, settings) {
            continue;
        }
        if dim.surface_link == SurfaceLink::MachinedToUnmachined {
            by_direction.entry(dim.direction).or_default().push(index);
        }
    }
    for (direction, mut indices) in by_direction {
        if indices.len() > 1 {
            indices.sort_unstable();
            issues.push(NormcontrolIssue::MachinedUnmachinedMultipleLinks { direction, annotations: indices });
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum DimensionRefPrefix {
    None,
    Diameter,
    Radius,
}

#[derive(Clone, Debug, PartialEq)]
struct ParsedDimensionRef {
    raw: String,
    value: f64,
    star: bool,
    prefix: DimensionRefPrefix,
    start: usize,
}

fn parse_dimension_ref_at(chars: &[char], start_pos: usize, allow_prefix: bool, require_prefix: bool) -> Option<(ParsedDimensionRef, usize)> {
    let mut pos = start_pos;
    let mut prefix = DimensionRefPrefix::None;
    if allow_prefix && pos < chars.len() {
        match chars[pos] {
            'Ø' | '⌀' => {
                prefix = DimensionRefPrefix::Diameter;
                pos += 1;
            }
            'R' => {
                prefix = DimensionRefPrefix::Radius;
                pos += 1;
            }
            _ => {}
        }
    }
    if require_prefix && prefix == DimensionRefPrefix::None {
        return None;
    }
    while pos < chars.len() && chars[pos].is_whitespace() {
        pos += 1;
    }
    let number_start = pos;
    let mut sees_digit = false;
    while pos < chars.len() && chars[pos].is_ascii_digit() {
        sees_digit = true;
        pos += 1;
    }
    if !sees_digit {
        return None;
    }
    if pos + 1 < chars.len() && matches!(chars[pos], ',' | '.') && chars[pos + 1].is_ascii_digit() {
        pos += 1;
        while pos < chars.len() && chars[pos].is_ascii_digit() {
            pos += 1;
        }
    }
    let number: String = chars[number_start..pos].iter().collect();
    let value: f64 = number.replace(',', ".").parse().ok()?;
    let mut raw_end = pos;
    let mut star = false;
    let mut star_pos = pos;
    while star_pos < chars.len() && chars[star_pos].is_whitespace() {
        star_pos += 1;
    }
    if star_pos < chars.len() && chars[star_pos] == '*' {
        star = true;
        star_pos += 1;
        raw_end = star_pos;
        pos = star_pos;
    }
    while raw_end > start_pos && chars[raw_end - 1].is_whitespace() {
        raw_end -= 1;
    }
    let raw: String = chars[start_pos..raw_end].iter().collect();
    Some((ParsedDimensionRef { raw, value, star, prefix, start: start_pos }, pos))
}

fn parse_tt_dimension_refs(line: &str) -> Vec<ParsedDimensionRef> {
    let chars: Vec<char> = line.chars().collect();
    let lower: Vec<char> = chars.iter().map(|c| c.to_lowercase().next().unwrap_or(*c)).collect();
    let roots = ["размер", "размера", "размеру", "размером", "размере", "размеры", "размеров", "размерам", "размерами"];
    let mut out = Vec::new();
    let mut covered_ranges: Vec<std::ops::Range<usize>> = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        if !chars[index].is_alphabetic() || (index > 0 && chars[index - 1].is_alphabetic()) {
            index += 1;
            continue;
        }
        let mut end = index;
        while end < chars.len() && chars[end].is_alphabetic() {
            end += 1;
        }
        let word: String = lower[index..end].iter().collect();
        let is_size_word = roots.contains(&word.as_str())
            || word.strip_prefix("размер").is_some_and(|suffix| matches!(suffix, "а" | "у" | "ом" | "е" | "ы" | "ов" | "ам" | "ами"));
        if is_size_word {
            let mut pos = end;
            let mut first = true;
            loop {
                while pos < chars.len() && (chars[pos].is_whitespace() || (first && matches!(chars[pos], ':' | '-' | '–' | '—' | '='))) {
                    pos += 1;
                }
                first = false;
                if pos >= chars.len() {
                    break;
                }
                let Some((parsed, next)) = parse_dimension_ref_at(&chars, pos, true, false) else { break };
                covered_ranges.push(parsed.start..next);
                out.push(parsed);
                pos = next;
                while pos < chars.len() && chars[pos].is_whitespace() {
                    pos += 1;
                }
                if pos >= chars.len() {
                    break;
                }
                if chars[pos] == ',' && chars.get(pos + 1).is_some_and(|c| c.is_whitespace()) {
                    pos += 1;
                    continue;
                }
                if lower.get(pos) == Some(&'и') && chars.get(pos + 1).is_none_or(|c| !c.is_alphabetic()) {
                    pos += 1;
                    continue;
                }
                break;
            }
        }
        index = end;
    }
    // Standalone diameter/radius tokens such as "Ø12" or "R5".
    let mut pos = 0;
    while pos < chars.len() {
        if matches!(chars[pos], 'Ø' | '⌀' | 'R')
            && (pos == 0 || (!chars[pos - 1].is_alphabetic() && chars[pos - 1] != '_'))
            && !covered_ranges.iter().any(|range| range.contains(&pos))
            && let Some((parsed, next)) = parse_dimension_ref_at(&chars, pos, true, true)
        {
            covered_ranges.push(parsed.start..next);
            out.push(parsed);
            pos = next;
            continue;
        }
        pos += 1;
    }
    out.sort_by_key(|reference| reference.start);
    out
}

fn numeric_tokens(text: &str) -> Vec<(f64, bool, DimensionRefPrefix)> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < chars.len() {
        if chars[pos].is_ascii_digit() {
            let start = pos;
            while pos < chars.len() && chars[pos].is_ascii_digit() {
                pos += 1;
            }
            if pos + 1 < chars.len() && matches!(chars[pos], ',' | '.') && chars[pos + 1].is_ascii_digit() {
                pos += 1;
                while pos < chars.len() && chars[pos].is_ascii_digit() {
                    pos += 1;
                }
            }
            let number: String = chars[start..pos].iter().collect();
            if let Ok(value) = number.replace(',', ".").parse::<f64>() {
                let prefix = if start > 0 {
                    match chars[start - 1] {
                        'Ø' | '⌀' => DimensionRefPrefix::Diameter,
                        'R' => DimensionRefPrefix::Radius,
                        _ => DimensionRefPrefix::None,
                    }
                } else {
                    DimensionRefPrefix::None
                };
                let mut star_pos = pos;
                while star_pos < chars.len() && chars[star_pos].is_whitespace() {
                    star_pos += 1;
                }
                let star = chars.get(star_pos) == Some(&'*');
                out.push((value, star, prefix));
            }
        } else {
            pos += 1;
        }
    }
    out
}

fn collect_available_dimension_refs(
    page: &DrawingPage,
    settings: &DrawingAutomationSettings,
) -> (BTreeSet<i64>, BTreeSet<i64>, BTreeSet<i64>, BTreeSet<i64>) {
    let mut any = BTreeSet::new();
    let mut stars = BTreeSet::new();
    let mut diameters = BTreeSet::new();
    let mut radii = BTreeSet::new();
    let mut add = |value: f64, star: bool, prefix: DimensionRefPrefix| {
        let key = quantized_coordinate(value);
        any.insert(key);
        if star {
            stars.insert(key);
        }
        match prefix {
            DimensionRefPrefix::Diameter => {
                diameters.insert(key);
            }
            DimensionRefPrefix::Radius => {
                radii.insert(key);
            }
            DimensionRefPrefix::None => {}
        }
    };
    for (index, annotation) in page.annotations().iter().enumerate() {
        if matches!(annotation, DrawingAnnotation::Leader(_)) {
            continue;
        }
        let is_reference = annotation_reference(annotation, settings) || page.all_dimensions_reference;
        if let Some(text) = page.dimension_label(index).map(|mark| mark.text.as_str()) {
            for (value, star, prefix) in numeric_tokens(text) {
                add(value, star || is_reference, prefix);
            }
        }
    }
    (any, stars, diameters, radii)
}

fn push_dangling_tt_dimension_refs(page: &DrawingPage, settings: &DrawingAutomationSettings, lines: &[String], issues: &mut Vec<NormcontrolIssue>) {
    let (any, stars, diameters, radii) = collect_available_dimension_refs(page, settings);
    let mut reported: BTreeSet<(usize, String)> = BTreeSet::new();
    for (line_index, line) in lines.iter().enumerate() {
        for reference in parse_tt_dimension_refs(line) {
            let key = quantized_coordinate(reference.value);
            let exists = match reference.prefix {
                DimensionRefPrefix::None => any.contains(&key),
                DimensionRefPrefix::Diameter => diameters.contains(&key),
                DimensionRefPrefix::Radius => radii.contains(&key),
            } && (!reference.star || stars.contains(&key));
            if !exists && reported.insert((line_index, reference.raw.clone())) {
                issues.push(NormcontrolIssue::DanglingTtDimensionRef { value: reference.raw, line_index });
            }
        }
    }
}

/// Checks technical requirement references, letter links and leader intersections on a sheet.
fn roughness_core_key(designation: &mcadr_drawing::roughness::RoughnessDesignation) -> String {
    let mut normalized = designation.clone();
    normalized.parenthesized = false;
    normalized.all_around = false;
    normalized.semantic_key()
}

fn push_roughness_ambiguity_issues(page: &DrawingPage, issues: &mut Vec<NormcontrolIssue>) {
    let locals = &page.roughness_marks;
    let Some(overall) = &page.overall_roughness else { return };
    let main_key = roughness_core_key(&overall.designation);
    let effective_exception = overall.effective_exception(&locals.iter().map(|mark| mark.designation.clone()).collect::<Vec<_>>());
    let exception_key = effective_exception.as_ref().map(roughness_core_key);
    match overall.scope {
        super::dimensions::OverallRoughnessScope::PartOfSurfaces => {
            if locals.is_empty() {
                issues.push(NormcontrolIssue::RoughnessPartOfSurfacesWithoutLocal);
            }
            let matching = locals.iter().any(|mark| roughness_core_key(&mark.designation) == main_key);
            if !locals.is_empty() && !matching {
                issues.push(NormcontrolIssue::RoughnessPartOfSurfacesWithoutLocal);
            }
            for mark in locals {
                let key = roughness_core_key(&mark.designation);
                if key != main_key && exception_key.as_deref() != Some(key.as_str()) {
                    issues.push(NormcontrolIssue::RoughnessLocalWithoutExceptionBracket { annotation: mark.annotation });
                }
            }
        }
        super::dimensions::OverallRoughnessScope::AllSurfaces => {
            for mark in locals {
                let key = roughness_core_key(&mark.designation);
                if key == main_key {
                    issues.push(NormcontrolIssue::RoughnessDuplicateOverall { annotation: mark.annotation });
                } else if exception_key.as_deref() != Some(key.as_str()) {
                    issues.push(NormcontrolIssue::RoughnessLocalWithoutExceptionBracket { annotation: mark.annotation });
                }
            }
        }
    }
    if let Some(exception_key) = exception_key {
        let has_local = locals.iter().any(|mark| roughness_core_key(&mark.designation) == exception_key);
        if !has_local {
            issues.push(NormcontrolIssue::RoughnessExceptionWithoutLocal);
        }
    }
}

fn push_roughness_lost_issues(page: &DrawingPage, issues: &mut Vec<NormcontrolIssue>) {
    for index in page.lost_dimension_indices() {
        if matches!(page.annotations().get(index), Some(DrawingAnnotation::Roughness(_))) {
            issues.push(NormcontrolIssue::RoughnessLostBinding { annotation: index });
        }
    }
}

fn sheet_rects_overlap(a: SheetRect, b: SheetRect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

fn push_roughness_collision_issues(page: &DrawingPage, issues: &mut Vec<NormcontrolIssue>) {
    let marks = &page.roughness_marks;
    for (mark_index, mark) in marks.iter().enumerate() {
        let rect = SheetRect { x: mark.rect[0], y: mark.rect[1], w: mark.rect[2], h: mark.rect[3] };
        let mut contour_hit = false;
        if !mark.direct {
            contour_hit = page.strokes.iter().any(|stroke| stroke.element == DrawingElement::Contour && stroke_intersects_rect(*stroke, rect))
                || page
                    .dimensions
                    .contour_views
                    .iter()
                    .any(|(_, range)| page.dimensions.contours[range.clone()].iter().any(|(stroke, _)| stroke_intersects_rect(*stroke, rect)));
        }
        if contour_hit {
            issues.push(NormcontrolIssue::RoughnessCollision { annotation: mark.annotation, target: RoughnessCollisionTarget::Contour });
        }
        let mut collided_dimensions = BTreeSet::new();
        for (&dimension_index, label) in &page.dimension_labels {
            if dimension_index == mark.annotation {
                continue;
            }
            let label_rect = SheetRect { x: label.anchor[0], y: label.anchor[1], w: label.width_mm, h: label.height_mm };
            if sheet_rects_overlap(rect, label_rect) {
                collided_dimensions.insert(dimension_index);
            }
        }
        for hit in page.dimension_hits() {
            if hit.annotation == mark.annotation {
                continue;
            }
            if page.dimension_hit_rect(hit).is_some_and(|text_rect| sheet_rects_overlap(rect, text_rect)) {
                collided_dimensions.insert(hit.annotation);
            }
        }
        for dimension_index in collided_dimensions {
            issues.push(NormcontrolIssue::RoughnessCollision {
                annotation: mark.annotation,
                target: RoughnessCollisionTarget::Dimension(dimension_index),
            });
        }
        for hit in page.dimension_hits() {
            if hit.annotation == mark.annotation {
                continue;
            }
            let Some(annotation) = page.annotations().get(hit.annotation) else { continue };
            if !matches!(annotation, DrawingAnnotation::Leader(_)) {
                continue;
            }
            let text_hit = hit.texts().any(|text_index| {
                page.sheet.texts.get(text_index).is_some_and(|text| {
                    let text_rect = SheetRect { x: text.anchor[0], y: text.anchor[1], w: text.width_mm, h: text.style.height_mm };
                    sheet_rects_overlap(rect, text_rect)
                })
            });
            let stroke_hit =
                page.strokes.get(hit.strokes.clone()).is_some_and(|strokes| strokes.iter().any(|stroke| stroke_intersects_rect(*stroke, rect)));
            if text_hit || stroke_hit {
                issues.push(NormcontrolIssue::RoughnessCollision {
                    annotation: mark.annotation,
                    target: RoughnessCollisionTarget::Annotation(hit.annotation),
                });
            }
        }
        for other in marks.iter().skip(mark_index + 1) {
            let other_rect = SheetRect { x: other.rect[0], y: other.rect[1], w: other.rect[2], h: other.rect[3] };
            if sheet_rects_overlap(rect, other_rect) {
                issues.push(NormcontrolIssue::RoughnessCollision {
                    annotation: mark.annotation,
                    target: RoughnessCollisionTarget::Roughness(other.annotation),
                });
            }
        }
        if let Some(overall) = page.overall_roughness_rect {
            let overall_rect = SheetRect { x: overall[0], y: overall[1], w: overall[2], h: overall[3] };
            if sheet_rects_overlap(rect, overall_rect) {
                issues.push(NormcontrolIssue::RoughnessCollision { annotation: mark.annotation, target: RoughnessCollisionTarget::Overall });
            }
        }
        for table in [page.bend_table_rect, page.hole_table_rect, page.tolerance_table_rect].into_iter().flatten() {
            let table_rect = SheetRect { x: table[0], y: table[1], w: table[2], h: table[3] };
            if sheet_rects_overlap(rect, table_rect) {
                issues.push(NormcontrolIssue::RoughnessCollision { annotation: mark.annotation, target: RoughnessCollisionTarget::Table });
                break;
            }
        }
    }
}

fn push_sheet_thickness_issues(page: &DrawingPage, settings: &DrawingAutomationSettings, issues: &mut Vec<NormcontrolIssue>) {
    if page.views.is_empty() {
        return;
    }
    let Some(body) = page.source_body.as_ref().and_then(|v| v.body()) else { return };
    let reqs = extract_sheet_requirements(body, settings);
    let Some(thickness_mm) = reqs.thickness_mm.filter(|t| t.is_finite() && *t > 0.0) else { return };
    if reqs.bends.is_empty() && thickness_mm > 10.0 {
        return;
    }
    let thickness_req = reqs.items.iter().find(|item| matches!(item.id, RequirementId::SheetThickness { .. }));

    let mut hits: Vec<usize> = Vec::new();
    for (index, ann) in page.annotations().iter().enumerate() {
        let is_thickness = match ann {
            DrawingAnnotation::Leader(leader) => leader.thickness_callout,
            DrawingAnnotation::Linear(dim) => {
                if dim.no_removal {
                    true
                } else if let Some(item) = thickness_req {
                    let nominal = linear_annotation_nominal(page, dim);
                    let id_match =
                        !item.support_ids.is_empty() && dim.anchors.iter().any(|a| item.support_ids.iter().any(|id| format!("{id:?}") == a.id));
                    let val_match = nominal.is_some_and(|v| (v - item.nominal).abs() <= 0.1);
                    (id_match && val_match) || (item.support_ids.is_empty() && val_match)
                } else {
                    false
                }
            }
            _ => false,
        };
        if is_thickness {
            hits.push(index);
        }
    }
    if hits.is_empty() {
        issues.push(NormcontrolIssue::SheetThicknessMissing { thickness_mm: super::dimensions::format_sheet_thickness_label(thickness_mm) });
    } else if hits.len() > 1 {
        issues.push(NormcontrolIssue::SheetThicknessDuplicate { annotations: hits });
    }
}

fn push_tolerance_field_issues(page: &DrawingPage, issues: &mut Vec<NormcontrolIssue>) {
    let mut nominals: BTreeMap<usize, f64> = BTreeMap::new();
    for (placed, annotation) in page.dimensions.dimensions.iter().zip(&page.dimensions.placed_annotations) {
        if let Some(index) = *annotation
            && let Some(nominal) = placed.geometry.nominal_mm()
            && nominal.is_finite()
        {
            nominals.insert(index, nominal);
        }
    }
    for (index, annotation) in page.annotations().iter().enumerate() {
        let Some(tolerance) = annotation.tolerance() else { continue };
        if matches!(annotation, DrawingAnnotation::Angular(_)) && matches!(tolerance, mcadr_drawing::tolerance::DimensionTolerance::Field { .. }) {
            issues.push(NormcontrolIssue::AngularDimensionFieldTolerance { annotation: index });
        }
        let mcadr_drawing::tolerance::DimensionTolerance::Field { field, show_numeric_in_parens, upper_mm, lower_mm, ledge, .. } = tolerance else {
            continue;
        };
        let field_text = field.trim().to_owned();
        let nominal = nominals.get(&index).copied();
        let lookup = nominal.and_then(|nominal| mcadr_drawing::tolerance::lookup_tolerance_field(nominal, &field_text));
        let resolved_values = match (*upper_mm, *lower_mm) {
            (Some(upper), Some(lower)) => Some((upper, lower)),
            (Some(upper), None) => lookup.as_ref().map(|resolved| (upper, resolved.lower_mm)),
            (None, Some(lower)) => lookup.as_ref().map(|resolved| (resolved.upper_mm, lower)),
            (None, None) => lookup.as_ref().map(|resolved| (resolved.upper_mm, resolved.lower_mm)),
        };
        let shows_numeric = *show_numeric_in_parens && resolved_values.is_some();
        if let Some(nominal) = nominal
            && !mcadr_drawing::tolerance::is_gost_6636_normal(nominal)
            && !shows_numeric
        {
            issues.push(NormcontrolIssue::ToleranceFieldNeedsNumericValues {
                annotation: index,
                field: field_text.clone(),
                reason: ToleranceFieldNumericReason::NotNormalSize,
            });
        }
        if !lookup.as_ref().is_some_and(|resolved| resolved.standard_25347) && !shows_numeric {
            issues.push(NormcontrolIssue::ToleranceFieldNeedsNumericValues {
                annotation: index,
                field: field_text.clone(),
                reason: ToleranceFieldNumericReason::NonStandardField,
            });
        }
        if *ledge && resolved_values.is_some_and(|(upper, lower)| (upper + lower).abs() > 1e-9) && !shows_numeric {
            issues.push(NormcontrolIssue::ToleranceFieldNeedsNumericValues {
                annotation: index,
                field: field_text,
                reason: ToleranceFieldNumericReason::LedgedAsymmetricField,
            });
        }
    }
}

fn tt_has_general_tolerance(lines: &[String]) -> bool {
    lines.iter().any(|line| {
        let text = line.to_lowercase().replace('ё', "е");
        text.contains("общие допуски") || text.contains("30893.1")
    })
}

fn push_general_tolerance_issues(page: &DrawingPage, lines: &[String], issues: &mut Vec<NormcontrolIssue>) {
    if page.general_tolerance.is_some() || tt_has_general_tolerance(lines) {
        return;
    }
    let missing_explicit = page.annotations().iter().any(|annotation| {
        !matches!(annotation, DrawingAnnotation::Leader(_) | DrawingAnnotation::Roughness(_) | DrawingAnnotation::Slope(_))
            && annotation.reference() != Some(true)
            && annotation.qualifier() != Some(mcadr_drawing::dimension::DimensionQualifier::Approximate)
            && annotation.tolerance().is_none()
    });
    if missing_explicit {
        issues.push(NormcontrolIssue::MissingGeneralToleranceRecord);
    }
}

pub fn analyze_leaders_and_tt_normcontrol(page: &DrawingPage, settings: &DrawingAutomationSettings) -> NormcontrolReport {
    analyze_leaders_and_tt_normcontrol_with_lines(page, settings, &page.technical_requirements)
}

/// Same norm-control report, but evaluating an edited technical-requirements list before it is
/// saved to the sheet (used by the live editor preview).
pub fn analyze_leaders_and_tt_normcontrol_with_lines(
    page: &DrawingPage,
    settings: &DrawingAutomationSettings,
    lines: &[String],
) -> NormcontrolReport {
    let mut issues = Vec::new();
    let ref_style = &page.reference_dim;
    let ref_suffix = if settings.reference_suffix.trim().is_empty() { "*" } else { settings.reference_suffix.trim() };
    let (has_reference, has_controlled) = sheet_mark_flags(page, settings);
    let (reference_mark, controlled_mark, controlled_phrase) = tt_note_flags(lines, settings, ref_style);
    if settings.tt_check_reference_sync {
        if !page.all_dimensions_reference {
            if has_reference && !reference_mark {
                issues.push(NormcontrolIssue::MissingReferenceNote);
            }
            if reference_mark && !has_reference {
                issues.push(NormcontrolIssue::DanglingReferenceNote);
            }
        }
        if has_controlled && !(controlled_mark || controlled_phrase) {
            issues.push(NormcontrolIssue::MissingControlledNote);
        }
        if controlled_mark && !has_controlled {
            issues.push(NormcontrolIssue::DanglingControlledNote);
        }
    }
    if settings.tt_check_all_reference_mode {
        let dimension_count = page.annotations().iter().filter(|annotation| annotation.reference().is_some()).count();
        let reference_count = page.annotations().iter().filter(|annotation| annotation_reference(annotation, settings)).count();
        if page.all_dimensions_reference {
            let all_note = normalize_note_text(&ref_style.all_reference_note);
            let has_all_note = !all_note.is_empty() && lines.iter().any(|line| normalize_note_text(strip_tt_item_number(line)) == all_note);
            if !has_all_note {
                issues.push(NormcontrolIssue::MissingAllReferenceNote);
            }
            let single_body = normalize_note_text(strip_note_marks(&ref_style.reference_note_single));
            let plural_body = normalize_note_text(strip_note_marks(&ref_style.reference_note_plural));
            let star_note = lines.iter().any(|line| {
                let body = strip_tt_item_number(line);
                let normalized = normalize_note_text(strip_note_marks(body));
                !ref_suffix.is_empty()
                    && body.trim_start().starts_with(ref_suffix)
                    && (normalized.contains("справок") || normalized == single_body || normalized == plural_body)
            });
            let ctrl_suffix = if settings.controlled_suffix.trim().is_empty() { "**" } else { settings.controlled_suffix.trim() };
            let manual_star = page.annotations().iter().any(|annotation| {
                [annotation.note(), annotation.note_below()].into_iter().flatten().any(|note| {
                    let note = note.trim_start();
                    !ref_suffix.is_empty() && note.starts_with(ref_suffix) && !note.starts_with(ctrl_suffix)
                })
            });
            if star_note || manual_star {
                issues.push(NormcontrolIssue::AllReferenceModeHasStar);
            }
        } else if dimension_count > 0 && reference_count == dimension_count {
            issues.push(NormcontrolIssue::AllDimensionsMarkedReference);
        }
    }
    if settings.tt_check_tool_and_fitting_notes {
        let tool_count = page.annotations().iter().filter(|annotation| annotation.qualifier() == Some(DimensionQualifier::ToolControlled)).count();
        let fitting_count =
            page.annotations().iter().filter(|annotation| annotation.qualifier() == Some(DimensionQualifier::FittingAllowance)).count();
        let has_tool_note = tt_mentions_note(lines, &ref_style.tool_controlled_note);
        let has_fitting_note = tt_mentions_note(lines, &ref_style.fitting_allowance_note);
        if tool_count > 0 && !has_tool_note {
            issues.push(NormcontrolIssue::MissingToolControlledNote);
        }
        if tool_count == 0 && has_tool_note {
            issues.push(NormcontrolIssue::DanglingToolControlledNote);
        }
        if fitting_count > 0 && !has_fitting_note {
            issues.push(NormcontrolIssue::MissingFittingAllowanceNote);
        }
        if fitting_count == 0 && has_fitting_note {
            issues.push(NormcontrolIssue::DanglingFittingAllowanceNote);
        }
    }
    if settings.dim_check_approx_no_tolerance {
        for (index, annotation) in page.annotations().iter().enumerate() {
            let sensitive = annotation.reference() == Some(true) || annotation.qualifier() == Some(DimensionQualifier::Approximate);
            if !sensitive {
                continue;
            }
            let text = [annotation.note().unwrap_or(""), annotation.note_below().unwrap_or("")].join(" ");
            if annotation.tolerance().is_some() || note_has_tolerance(&text) {
                issues.push(NormcontrolIssue::ReferenceOrApproxHasTolerance { annotation: index });
            }
        }
    }
    if settings.tt_check_letter_links {
        let sheet_letters = sheet_designation_letters(page);
        let mut seen = BTreeSet::new();
        for (line_index, line) in lines.iter().enumerate() {
            for letter in extract_designation_letters(line) {
                if !sheet_letters.contains(&letter) && seen.insert((letter, line_index)) {
                    issues.push(NormcontrolIssue::DanglingLetterLink { letter: letter.to_string(), line_index });
                }
            }
        }
    }
    if settings.leader_check_intersections {
        let (leaders, dimensions) = annotation_leader_and_dimension_lines(page);
        let leader_ids: Vec<usize> = leaders.keys().copied().collect();
        for (position, &first_id) in leader_ids.iter().enumerate() {
            for &second_id in &leader_ids[position + 1..] {
                if segment_lists_intersect(&leaders[&first_id], &leaders[&second_id]) {
                    issues.push(NormcontrolIssue::LeaderIntersection { first_annotation: first_id, second_annotation: second_id });
                }
            }
        }
        for (&leader_id, leader_segments) in &leaders {
            for (&dimension_id, dimension_segments) in &dimensions {
                if leader_id == dimension_id || !segment_lists_intersect(leader_segments, dimension_segments) {
                    continue;
                }
                let (first_annotation, second_annotation) =
                    if leader_id < dimension_id { (leader_id, dimension_id) } else { (dimension_id, leader_id) };
                issues.push(NormcontrolIssue::LeaderIntersection { first_annotation, second_annotation });
            }
        }
    }
    if settings.bend_check_table_sync || settings.bend_check_angle_match_end_view {
        let leaders = sheet_leader_style(page);
        if settings.bend_check_table_sync {
            push_bend_sync_issues(page, leaders, &mut issues);
        }
        if settings.bend_check_angle_match_end_view {
            push_bend_angle_issues(page, leaders, &mut issues);
        }
    }
    if settings.bend_check_callout_collisions {
        push_bend_collision_issues(page, &mut issues);
    }
    if settings.hole_check_table_sync {
        push_hole_sync_issues(page, &mut issues);
    }
    if settings.hole_check_duplicate_dims {
        push_hole_duplicate_dim_issues(page, &mut issues);
    }
    if settings.hole_check_callout_collisions {
        push_hole_collision_issues(page, &mut issues);
    }
    if settings.dim_check_duplicates {
        push_duplicate_dimension_issues(page, settings, &mut issues);
    }
    if settings.dim_check_closed_chains {
        push_closed_chain_issues(page, settings, &mut issues);
    }
    if settings.dim_check_machined_unmachined {
        push_machined_unmachined_issues(page, settings, &mut issues);
    }
    if settings.tt_check_dimension_refs {
        push_dangling_tt_dimension_refs(page, settings, lines, &mut issues);
    }
    if settings.dim_check_sheet_thickness {
        push_sheet_thickness_issues(page, settings, &mut issues);
    }
    if settings.roughness_check_overall_ambiguity {
        push_roughness_ambiguity_issues(page, &mut issues);
    }
    if settings.roughness_check_lost_bindings {
        push_roughness_lost_issues(page, &mut issues);
    }
    if settings.roughness_check_collisions {
        push_roughness_collision_issues(page, &mut issues);
    }
    if settings.dim_check_tolerance_fields {
        push_tolerance_field_issues(page, &mut issues);
    }
    if settings.dim_check_general_tolerance {
        push_general_tolerance_issues(page, lines, &mut issues);
    }
    let mut active = Vec::new();
    let mut muted = Vec::new();
    for issue in issues {
        if page.muted_normcontrol_issues.contains(&issue.stable_key()) {
            muted.push(issue);
        } else {
            active.push(issue);
        }
    }
    NormcontrolReport { issues: active, muted }
}

/// Recommends a shelf placement point for `leader` avoiding the current obstacles on `page`.
pub fn suggest_leader_placement(page: &DrawingPage, leader: &LeaderAnnotation, settings: &DrawingAutomationSettings) -> Option<[f64; 2]> {
    let geometry = page.dimension_views.get(&leader.view)?;
    let callout = geometry.resolve_leader(leader, page.detected_sheet_thickness_mm())?;
    let face = page.label_face.as_ref()?;
    let target_index =
        page.annotations().iter().position(|annotation| matches!(annotation, DrawingAnnotation::Leader(existing) if existing == leader));
    let target_hit = target_index.and_then(|index| page.dimension_hits().iter().find(|hit| hit.annotation == index));
    let pad = geometry.width_mm();
    let mut forbidden_rects = Vec::new();
    for view in page.dimension_views.keys() {
        if *view == leader.view {
            continue;
        }
        if let Some([x, y, w, h]) = page.view_contour_rect(*view) {
            forbidden_rects.push(SheetRect { x: x - pad, y: y - pad, w: w + 2.0 * pad, h: h + 2.0 * pad });
        }
    }
    forbidden_rects.extend(page.dimensions.reserved_rects.iter().copied());
    forbidden_rects.extend(page.tech_req_rects.iter().copied());
    if let Some([x, y, w, h]) = page.bend_table_rect {
        forbidden_rects.push(SheetRect { x, y, w, h });
    }
    for (index, mask) in nominal_text_masks(page.sheet.texts.iter()).into_iter().enumerate() {
        if target_hit.is_some_and(|hit| hit.texts().contains(&index)) {
            continue;
        }
        let [x0, y0, x1, y1] = mask;
        forbidden_rects.push(SheetRect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 });
    }
    let excluded = target_hit.map(|hit| hit.strokes.clone());
    let existing_lines = page
        .strokes
        .iter()
        .enumerate()
        .filter_map(|(index, stroke)| {
            if excluded.as_ref().is_some_and(|range| range.contains(&index)) || stroke.element != DrawingElement::DimensionLine {
                return None;
            }
            let Geometry::Line { from, to } = stroke.geometry else { return None };
            (from != to).then_some([from, to])
        })
        .collect();
    let obstacles = LeaderObstacles { frame: page.sheet.frame, forbidden_rects, existing_lines };
    let laid = callout.layout_avoiding_obstacles(
        geometry.style,
        geometry.leaders,
        geometry.width_mm(),
        geometry.text_style(),
        face,
        &obstacles,
        settings.leader_avoid_obstacles,
    );
    Some(laid.placement)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drawing::layout_graph_sheets;
    use mcadr_drawing::font::FontStore;
    use mcadr_graph::Evaluator;
    use std::path::PathBuf;

    fn repo_fonts() -> FontStore {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap().to_path_buf();
        FontStore::load_dirs(&[root.join("fonts")]).unwrap()
    }

    #[test]
    fn extracts_bends_and_thickness_from_flange_model_deterministically() {
        let graph = crate::parse(include_str!("../../../../tests/models/sheet_flange.json")).unwrap();
        let eval = Evaluator::default().evaluate(&graph);
        let body = eval.final_values(&graph).into_iter().find_map(|v| v.body()).expect("flange body");
        let settings = DrawingAutomationSettings::default();
        let req1 = extract_sheet_requirements(body, &settings);
        let req2 = extract_sheet_requirements(body, &settings);
        assert_eq!(req1, req2, "extraction must be deterministic");
        assert!(!req1.bends.is_empty(), "sheet_flange must yield at least one 3D bend");
        assert!(req1.thickness_mm.is_some_and(|t| t > 0.1), "thickness must be inferred from coaxial bend cylinders");
        assert!(req1.items.iter().any(|r| matches!(r.id, RequirementId::FlangeLength { .. })));
        assert!(req1.items.iter().any(|r| matches!(r.id, RequirementId::SheetThickness { .. })));
    }

    #[test]
    fn flat_plate_detects_thickness_without_bends_and_builds_occupancy_map() {
        let source = r#"{
          "format": "mcadr/1",
          "features": [
            {"name":"plate","op":"prism","polygon":[[0,0],[125,0],[125,276],[0,276]],"z0":0,"z1":0.7},
            {"name":"drawing","op":"drawing_sheet","inputs":["plate"],"standard":"ESKD","format":"A4"}
          ]
        }"#;
        let graph = crate::parse(source).unwrap();
        let eval = Evaluator::default().evaluate(&graph);
        let body = eval.final_values(&graph).into_iter().find_map(|v| v.body()).expect("plate body");
        let fonts = repo_fonts();
        let pages = layout_graph_sheets(&graph, &eval, None, &BTreeMap::new(), &fonts).unwrap();
        let page = &pages[0];
        let tpl: StandardTemplate = serde_json::from_value(mcadr_drawing::standard_files::built_in_eskd().unwrap()).unwrap();

        let analysis = analyze_sheet_bends(body, page, &tpl);
        assert!(analysis.requirements.bends.is_empty());
        assert!(analysis.requirements.thickness_mm.is_some_and(|t| (t - 0.7).abs() < 1e-3));
        assert!(analysis.occupancy.views.contains_key(&DimensionView::Top));
        assert!(analysis.occupancy.views.contains_key(&DimensionView::Front));
        // Thickness must be suited to edge views (Front / Left), not the Top face view.
        let thick_req = analysis.requirements.items.iter().find(|r| matches!(r.id, RequirementId::SheetThickness { .. })).unwrap();
        let thick_views = &analysis.suitability[&thick_req.id];
        assert!(thick_views.iter().all(|c| c.view != DimensionView::Top), "thickness is not visible on flat Top view: {thick_views:?}");
        assert!(thick_views.iter().any(|c| c.view == DimensionView::Front || c.view == DimensionView::Left));
    }

    #[test]
    fn occupancy_shifts_to_less_crowded_view_when_primary_is_full() {
        let mut map = ViewOccupancyMap::default();
        let full_side = SideOccupancy { clearance_mm: 20.0, dim_count: 3, used_tiers: 3, remaining_tiers: 0 };
        let free_side = SideOccupancy { clearance_mm: 25.0, dim_count: 0, used_tiers: 0, remaining_tiers: 3 };
        let mut front_sides = BTreeMap::new();
        let mut left_sides = BTreeMap::new();
        for s in ViewSide::ALL {
            front_sides.insert(s, full_side);
            left_sides.insert(s, free_side);
        }
        let rect = SheetRect { x: 0.0, y: 0.0, w: 50.0, h: 50.0 };
        map.views.insert(DimensionView::Front, ViewOccupancy { rect, symmetry: SymmetryAxes::default(), sides: front_sides });
        map.views.insert(DimensionView::Left, ViewOccupancy { rect, symmetry: SymmetryAxes::default(), sides: left_sides });

        let candidates = vec![
            ViewSuitability { view: DimensionView::Front, true_size: true, visible_supports: 2, score: 40 },
            ViewSuitability { view: DimensionView::Left, true_size: true, visible_supports: 2, score: 40 },
        ];
        let settings = DrawingAutomationSettings::default();
        let picked = map.pick_best_view_and_side(&candidates, &settings, &BTreeMap::new()).unwrap();
        assert_eq!(picked.0, DimensionView::Left, "must move dimension to less crowded view");
    }

    #[test]
    fn synthesizes_resolving_dimensions_for_flat_plate_without_duplicates() {
        let source = r#"{
          "format": "mcadr/1",
          "features": [
            {"name":"plate","op":"prism","polygon":[[0,0],[125,0],[125,276],[0,276]],"z0":0,"z1":0.7},
            {"name":"drawing","op":"drawing_sheet","inputs":["plate"],"standard":"ESKD","format":"A4"}
          ]
        }"#;
        let graph = crate::parse(source).unwrap();
        let eval = Evaluator::default().evaluate(&graph);
        let body = eval.final_values(&graph).into_iter().find_map(|v| v.body()).expect("plate body");
        let fonts = repo_fonts();
        let pages = layout_graph_sheets(&graph, &eval, None, &BTreeMap::new(), &fonts).unwrap();
        let page = &pages[0];
        let tpl: StandardTemplate = serde_json::from_value(mcadr_drawing::standard_files::built_in_eskd().unwrap()).unwrap();

        let synth1 = synthesize_sheet_bend_dimensions(body, page, &tpl);
        let synth2 = synthesize_sheet_bend_dimensions(body, page, &tpl);
        assert_eq!(serde_json::to_value(&synth1.added).unwrap(), serde_json::to_value(&synth2.added).unwrap(), "synthesis must be deterministic");
        assert!(!synth1.added.is_empty(), "must synthesize dimensions for flat plate");
        for ann in &synth1.added {
            assert!(page.dimension_resolves(ann), "every synthesized annotation must resolve cleanly: {ann:?}");
        }
        // Thickness must be placed on an edge view (Front/Left), not Top.
        assert!(
            synth1.added.iter().any(|ann| matches!(ann, DrawingAnnotation::Linear(_)) && ann.view() != DimensionView::Top),
            "expected thickness dimension on an edge view"
        );
    }

    #[test]
    fn synthesizes_bend_dimensions_on_flange_and_preserves_manual_ones() {
        let source = include_str!("../../../../tests/models/drawing-flange.json");
        let graph = crate::parse(source).unwrap();
        let eval = Evaluator::default().evaluate(&graph);
        let body = eval.final_values(&graph).into_iter().find_map(|v| v.body()).expect("flange body");
        let fonts = repo_fonts();
        let pages = layout_graph_sheets(&graph, &eval, None, &BTreeMap::new(), &fonts).unwrap();
        let page = &pages[0];
        let tpl: StandardTemplate = serde_json::from_value(mcadr_drawing::standard_files::built_in_eskd().unwrap()).unwrap();

        let synth = synthesize_sheet_bend_dimensions(body, page, &tpl);
        assert!(!synth.added.is_empty(), "drawing-flange must yield synthesized dimensions");
        for ann in &synth.added {
            assert!(page.dimension_resolves(ann), "every synthesized flange annotation must resolve: {ann:?}");
        }
        // Re-running after adding synthesized annotations into a fresh page must not duplicate them.
        let mut graph2 = graph.clone();
        let sheet_ix = graph2.nodes().iter().position(|n| matches!(n.op, mcadr_ops::Op::DrawingSheet { .. })).expect("drawing sheet node")
            as mcadr_graph::NodeIx;
        let mut meta = graph2.nodes()[sheet_ix as usize].metadata.clone();
        meta.insert(super::super::dimensions::METADATA_KEY.into(), serde_json::to_value(&synth.added).unwrap());
        graph2.set_metadata(sheet_ix, meta);
        let eval2 = Evaluator::default().evaluate(&graph2);
        let pages2 = layout_graph_sheets(&graph2, &eval2, None, &BTreeMap::new(), &fonts).unwrap();
        let synth2 = synthesize_sheet_bend_dimensions(body, &pages2[0], &tpl);
        assert!(
            synth2.added.len() < synth.added.len(),
            "existing dimensions must be recognized as covered (first={}, second={})",
            synth.added.len(),
            synth2.added.len()
        );
    }

    #[test]
    fn session_auto_dimension_bends_appends_dimensions_without_overwriting_manual() {
        let model = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/drawing-flange.json");
        let mut session = crate::Session::default();
        session.execute("open", &serde_json::json!({"path": model.display().to_string()})).unwrap();
        let before = session.drawing_pages().unwrap().0[0].annotations().len();
        session.execute("auto_dimension_bends", &serde_json::json!({"sheet": "drawing"})).unwrap();
        let pages_after = session.drawing_pages().unwrap().0;
        let after = pages_after[0].annotations().len();
        assert!(after > before, "auto_dimension_bends must add dimensions (before={before}, after={after})");
        for ann in pages_after[0].annotations() {
            assert!(pages_after[0].dimension_resolves(ann), "added annotation must resolve on rebuilt page");
        }
    }

    #[test]
    fn non_orthogonal_bend_synthesizes_angle_with_controlled_suffix() {
        let source = r#"{
          "format": "mcadr/1",
          "features": [
            {
              "name": "path",
              "op": "sketch",
              "sketch": {
                "points": { "a": [0, 0], "b": [40, 0], "c": [66, 15] },
                "lines": { "ab": { "from": "a", "to": "b" }, "bc": { "from": "b", "to": "c" } }
              }
            },
            {
              "name": "sheet",
              "op": "sheet",
              "inputs": ["path"],
              "thickness": 1.5,
              "radius": 2.0,
              "side": "left",
              "z0": 0,
              "z1": 40
            },
            {
              "name": "drawing",
              "op": "drawing_sheet",
              "inputs": ["sheet"],
              "standard": "ESKD",
              "format": "A4"
            }
          ]
        }"#;
        let graph = crate::parse(source).unwrap();
        let eval = Evaluator::default().evaluate(&graph);
        let body = eval.final_values(&graph).into_iter().find_map(|v| v.body()).expect("bent sheet body");
        let fonts = repo_fonts();
        let pages = layout_graph_sheets(&graph, &eval, None, &BTreeMap::new(), &fonts).unwrap();
        let tpl: StandardTemplate = serde_json::from_value(mcadr_drawing::standard_files::built_in_eskd().unwrap()).unwrap();
        let synth = synthesize_sheet_bend_dimensions(body, &pages[0], &tpl);
        let angle = synth.added.iter().find(|a| matches!(a, DrawingAnnotation::Angular(_)));
        assert!(
            angle.is_some(),
            "non-orthogonal ~150 deg bend must synthesize an angular dimension; reqs={:?}, planned={:?}, added={:?}",
            synth.analysis.requirements.items,
            synth.analysis.planned,
            synth.added
        );
        assert_eq!(angle.unwrap().note(), Some("**"), "controlled angle must carry ** suffix");
        // The angular dimension must lie in the sector between the outward flange rays, not the opposite one.
        let DrawingAnnotation::Angular(angular) = angle.unwrap() else { unreachable!() };
        let geom = &pages[0].dimension_views[&angular.view];
        let line = geom.resolve_angle(angular).expect("angle must resolve");
        let bend = synth.analysis.requirements.bends.iter().find(|b| !b.single_flange).expect("planar bend");
        let frame = *pages[0].view_frames.get(&angular.view).expect("view frame");
        let (_, ray0) = linear_direction_for_vec3(bend.flanges[0].tangent_dir, frame);
        let (_, ray1) = linear_direction_for_vec3(bend.flanges[1].tangent_dir, frame);
        let (ang_u, delta) = signed_ray_sector(ray0, ray1);
        let bisector = ang_u + 0.5 * delta;
        let placement_angle = libm::atan2(angular.placement[1] - line.center[1], angular.placement[0] - line.center[0]);
        assert!(
            libm::cos(placement_angle - bisector) > 0.0,
            "angular placement must project onto the outward-flange bisector (placement={}, bisector={})",
            placement_angle,
            bisector
        );
        assert!((line.sweep_rad.to_degrees() - bend.angle_deg).abs() <= 0.6);
        assert!(
            synth.added.iter().any(|a| matches!(a, DrawingAnnotation::Linear(d) if d.direction == LinearDirection::Aligned)),
            "sloped flange must synthesize an Aligned linear dimension"
        );
        for ann in &synth.added {
            assert!(pages[0].dimension_resolves(ann), "every synthesized annotation must resolve cleanly: {ann:?}");
        }
    }

    #[test]
    fn obt_rolled_flange_bend_uses_detail_sector_and_tangent_corner() {
        let obt_src = r#"{
          "format": "mcadr/1",
          "features": [
            {
              "name": "sketch1",
              "op": "sketch",
              "plane": { "normal": [1.0, 0.0, 0.0], "origin": [0.0, 0.0, 0.0], "x_axis": [0.0, 1.0, 0.0] },
              "sketch": {
                "arcs": { "a1": { "center": "p5", "from": "p4", "to": "p3" } },
                "constraints": [
                  { "line": "l1", "type": "length", "value": 20.0 },
                  { "line": "l1", "type": "horizontal" },
                  { "line": "l2", "type": "vertical" },
                  { "curves": ["l3", "a1"], "type": "tangent" }
                ],
                "lines": {
                  "l1": { "from": "origin", "to": "p1" },
                  "l2": { "from": "p1", "to": "p2" },
                  "l3": { "from": "p2", "to": "p3" },
                  "l4": { "from": "p4", "to": "p6" }
                },
                "points": {
                  "p1": [20.0, 0.0],
                  "p2": [20.0, 46.90325210325928],
                  "p3": [-10.981619843313638, 99.65213502857247],
                  "p4": [44.1832424526246, 166.49423094919834],
                  "p5": [28.791248775612765, 123.01240025683029],
                  "p6": [48.612537965437156, 176.96347488857347]
                }
              }
            },
            {
              "inputs": ["sketch1"],
              "name": "sheet1",
              "op": "sheet",
              "path": "l1",
              "side": "left",
              "start": "p6",
              "thickness": 2.0,
              "radius": 2.0,
              "z0": 0.0,
              "z1": 1000.0
            },
            {
              "name": "drawing",
              "op": "drawing_sheet",
              "inputs": ["sheet1"],
              "standard": "ESKD",
              "format": "A4"
            }
          ]
        }"#;
        let graph = crate::parse(obt_src).unwrap();
        let eval = Evaluator::default().evaluate(&graph);
        let body = eval.final_values(&graph).into_iter().find_map(|v| v.body()).unwrap();
        let dir = std::env::temp_dir().join(format!("mcadr-obt-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let part_path = dir.join("obt.mpt");
        let drawing_path = dir.join("obt.mdw");
        std::fs::write(&part_path, obt_src).unwrap();
        std::fs::write(
            &drawing_path,
            r#"{"format":"mcadr-drawing/1","sheets":[{"name":"sheet","op":"drawing_sheet","standard":"ESKD","format":"A4"}]}"#,
        )
        .unwrap();
        let mut session = crate::drawing::DrawingSession::open(&drawing_path).unwrap();
        let mut preview = crate::drawing::DrawingPreview::default();
        preview.set_bending_config(mcadr_bends::PartBendingConfig { auto_dimension_bends: true, ..Default::default() });
        session.auto_layout_sheet_with_default(0, Some((&part_path, None)), &mut preview, &|_| None).unwrap();
        let rendered = preview.render(session.doc()).unwrap();
        let page = &rendered.pages[0];
        let tpl: StandardTemplate = serde_json::from_value(mcadr_drawing::standard_files::built_in_eskd().unwrap()).unwrap();
        let reqs = extract_sheet_requirements(body, &tpl.automation);
        let rolled = reqs.bends.iter().find(|b| b.rolled_neighbor.is_some()).expect("arc-to-flange bend");
        assert!((rolled.angle_deg - 95.68432951291379).abs() < 0.05, "obt arc-to-flange bend angle must be ~95°41'4\", got {}", rolled.angle_deg);
        let roll_face = rolled.rolled_neighbor.unwrap();
        let flange = rolled.flanges.iter().find(|f| f.face_id != roll_face).expect("flange of rolled bend");
        let flange_req = reqs
            .items
            .iter()
            .find(|r| matches!(r.id, RequirementId::FlangeLength { bend_face, .. } if bend_face == rolled.inner_face))
            .expect("upper flange requirement");
        let added = page.annotations();

        let mut checked_angle = false;
        for ann in added {
            let DrawingAnnotation::Angular(dim) = ann else { continue };
            let geom = &page.dimension_views[&dim.view];
            let Some(line) = geom.resolve_angle(dim) else { continue };
            let sweep = line.sweep_rad.to_degrees();
            if (sweep - rolled.angle_deg).abs() > 0.6 {
                continue;
            }
            let frame = *page.view_frames.get(&dim.view).expect("view frame");
            let f_ids = face_topo_ids(body, flange.face_id);
            let e_id = geom.straight_edges_map().keys().copied().find(|id| f_ids.contains(id)).expect("flange edge");
            let seg = &geom.straight_edges_map()[&e_id];
            let r_ids = face_topo_ids(body, roll_face);
            let (_, arc) = geom.arcs_map().iter().find(|(id, _)| r_ids.contains(id)).expect("roll arc");
            let (s0, c0) = libm::sincos(arc.start);
            let (s1, c1) = libm::sincos(arc.start + arc.sweep);
            let p0 = Vec2::new(arc.center.x + arc.radius * c0, arc.center.y + arc.radius * s0);
            let p1 = Vec2::new(arc.center.x + arc.radius * c1, arc.center.y + arc.radius * s1);
            let d_seg = |p: Vec2| {
                libm::hypot(p.x - seg.endpoints[0].x, p.y - seg.endpoints[0].y).min(libm::hypot(p.x - seg.endpoints[1].x, p.y - seg.endpoints[1].y))
            };
            let t_arc = if d_seg(p0) <= d_seg(p1) { Vec2::new(-s0, c0) } else { Vec2::new(s1, -c1) };
            let (_, f_ray) = linear_direction_for_vec3(flange.tangent_dir, frame);
            let expected = angle_between_rays(f_ray, t_arc).to_degrees();
            assert!((sweep - expected).abs() <= 0.6, "sweep {sweep} must match actual angle {expected}");
            assert!((sweep - (180.0 - expected)).abs() > 5.0, "sweep must be the bend angle, not its supplement");
            let (ang_u, delta) = signed_ray_sector(f_ray, t_arc);
            let bisector = ang_u + 0.5 * delta;
            let placement_angle = libm::atan2(dim.placement[1] - line.center[1], dim.placement[0] - line.center[0]);
            assert!(libm::cos(placement_angle - bisector) > 0.0, "angle must lie between the flange and rolled-arc rays");
            checked_angle = true;
        }
        assert!(checked_angle, "arc-to-flange controlled angle must be synthesized");

        let mut checked_flange = false;
        for ann in added {
            let DrawingAnnotation::Linear(dim) = ann else { continue };
            let geom = &page.dimension_views[&dim.view];
            let Some(line) = geom.resolve(dim) else { continue };
            if (line.nominal_mm - flange_req.nominal).abs() > 0.35 {
                continue;
            }
            assert!(
                dim.anchors.iter().any(|a| a.kind == AnchorKind::RoundedCorner),
                "upper flange dimension must anchor at the theoretical tangent corner: {:?}",
                dim.anchors
            );
            assert!(
                !dim.anchors.iter().any(|a| matches!(
                    a.kind,
                    AnchorKind::TangentLeft | AnchorKind::TangentRight | AnchorKind::TangentBottom | AnchorKind::TangentTop
                )),
                "upper flange dimension must not anchor at a tangent point: {:?}",
                dim.anchors
            );
            checked_flange = true;
        }
        assert!(checked_flange, "upper flange dimension matching {:?} must be synthesized", flange_req.nominal);
        let upper_label =
            page.sheet.texts.iter().find(|t| t.text == "13,14**").expect("rendered obt.mpt sheet must contain 13,14** upper flange label");
        assert!(
            upper_label.style.angle_deg.abs() < 1e-6,
            "13,14** lies in the GOST shaded sector and must be horizontal on a shelf, got angle {}",
            upper_label.style.angle_deg
        );
        let radius_label =
            page.sheet.texts.iter().find(|t| t.text.starts_with("R44,")).expect("rendered obt.mpt sheet must contain rolled radius label");
        assert!(
            radius_label.style.angle_deg.abs() > 1.0,
            "rolled radius must sit along the radial line when it fits, got angle {}",
            radius_label.style.angle_deg
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn synthetic_flat(w: f64, h: f64, center_hole: bool) -> Flat {
        // Build a real U-channel sheet unfold with width `w` (extruded length) and unfolded height ~`h`.
        let leg = (h * 0.25).max(15.0);
        let web = (h - 2.0 * leg).max(20.0);
        let sheet_src = format!(
            r#"{{
              "format": "mcadr/1",
              "features": [
                {{
                  "name": "path",
                  "op": "sketch",
                  "sketch": {{
                    "points": {{ "a": [0, {leg}], "b": [0, 0], "c": [{web}, 0], "d": [{web}, {leg}] }},
                    "lines": {{
                      "ab": {{ "from": "a", "to": "b" }},
                      "bc": {{ "from": "b", "to": "c" }},
                      "cd": {{ "from": "c", "to": "d" }}
                    }}
                  }}
                }},
                {{ "name": "s", "op": "sheet", "inputs": ["path"], "thickness": 1.0, "radius": 1.5, "side": "left", "z0": 0, "z1": {w} }}
              ]
            }}"#
        );
        let sheet_graph = crate::parse(&sheet_src).unwrap();
        let sheet_eval = Evaluator::default().evaluate(&sheet_graph);
        let body = sheet_eval.final_values(&sheet_graph).into_iter().find_map(|v| v.body()).expect("sheet body");
        let face_id = body
            .faces()
            .iter()
            .enumerate()
            .filter(|(_, f)| matches!(f.surface, Surface::Plane(_)))
            .max_by(|(i, _), (j, _)| body.face_area(*i as Ix).abs().total_cmp(&body.face_area(*j as Ix).abs()))
            .map(|(_, f)| f.id)
            .expect("planar sheet face");
        let unfold_src = format!(
            r#"{{
              "format": "mcadr/1",
              "features": [
                {{
                  "name": "path",
                  "op": "sketch",
                  "sketch": {{
                    "points": {{ "a": [0, {leg}], "b": [0, 0], "c": [{web}, 0], "d": [{web}, {leg}] }},
                    "lines": {{
                      "ab": {{ "from": "a", "to": "b" }},
                      "bc": {{ "from": "b", "to": "c" }},
                      "cd": {{ "from": "c", "to": "d" }}
                    }}
                  }}
                }},
                {{ "name": "s", "op": "sheet", "inputs": ["path"], "thickness": 1.0, "radius": 1.5, "side": "left", "z0": 0, "z1": {w} }},
                {{ "name": "u", "op": "unfold", "inputs": ["s"], "face": "{face_id:?}", "k_factor": 0.4 }}
              ]
            }}"#
        );
        let graph = crate::parse(&unfold_src).unwrap();
        let eval = Evaluator::default().evaluate(&graph);
        let base = eval.final_values(&graph).into_iter().find_map(|v| v.flat().cloned()).expect("unfolded flat");
        // Ensure requested orientation (w × h) by rotating if needed.
        let mut flat = if (w >= h) != (base.size.x >= base.size.y) { base.rotated_90_ccw() } else { base };
        if center_hole {
            flat.pieces.push(FlatPiece::Circle { center: Vec2::new(flat.size.x * 0.5, flat.size.y * 0.5), radius: 3.0 });
        }
        flat
    }

    #[test]
    fn flat_orientation_enforces_horizontal_and_rotates_tall_blanks() {
        let tall = synthetic_flat(100.0, 500.0, false);
        assert!(tall.size.y > tall.size.x);
        let (oriented, rotated) = orient_flat_for_drawing(&tall, FlatViewOrientation::Horizontal);
        assert!(rotated, "tall blank must rotate 90 deg for Horizontal orientation");
        assert!((oriented.size.x - tall.size.y).abs() < 1e-6);
        assert!((oriented.size.y - tall.size.x).abs() < 1e-6);

        let (kept, rot_model) = orient_flat_for_drawing(&tall, FlatViewOrientation::Model);
        assert!(!rot_model);
        assert!((kept.size.x - tall.size.x).abs() < 1e-6);
    }

    #[test]
    fn flat_auto_break_uses_two_breaks_around_symmetry_axis_and_one_when_unprotected() {
        let tpl: StandardTemplate = serde_json::from_value(mcadr_drawing::standard_files::built_in_eskd().unwrap()).unwrap();

        // 1. Plain long symmetric U-channel with default `break_protect_symmetry_axis = true` -> 2 symmetric breaks
        // flanking the central symmetry axis.
        let plain = synthetic_flat(500.0, 140.0, false);
        let sym_plain = detect_flat_symmetry_axes(&plain);
        let breaks_sym = plan_flat_auto_breaks(&plain, BreakAxis::Horizontal, 2.0, 140.0, sym_plain, &tpl)
            .expect("plain long symmetric flange must plan 2 breaks around symmetry axis");
        assert_eq!(breaks_sym.len(), 2, "protected symmetry axis must split into 2 breaks: {breaks_sym:?}");
        assert!(breaks_sym[0].end < 250.0 && breaks_sym[1].start > 250.0);

        // 2. When `break_protect_symmetry_axis = false` and centre is clear -> 1 central break.
        let mut tpl_unprotected = tpl.clone();
        tpl_unprotected.automation.break_protect_symmetry_axis = false;
        let breaks1 = plan_flat_auto_breaks(&plain, BreakAxis::Horizontal, 2.0, 140.0, sym_plain, &tpl_unprotected)
            .expect("unprotected plain long flange must plan 1 break");
        assert_eq!(breaks1.len(), 1, "unprotected clear centre must produce a single break: {breaks1:?}");
        assert!(breaks1[0].start > 50.0 && breaks1[0].end < 450.0);

        // 3. Long blank with a central hole on the symmetry axis (like `Язык`/`Обтекатель`) -> 2 symmetric breaks.
        let with_hole = synthetic_flat(500.0, 140.0, true);
        let sym_hole = detect_flat_symmetry_axes(&with_hole);
        let breaks2 =
            plan_flat_auto_breaks(&with_hole, BreakAxis::Horizontal, 2.0, 140.0, sym_hole, &tpl).expect("blank with centre hole must plan 2 breaks");
        assert_eq!(breaks2.len(), 2, "central hole on symmetry axis must split into 2 breaks: {breaks2:?}");
        assert!(breaks2[0].end < 247.0, "left break must stay clear of central hole: {:?}", breaks2[0]);
        assert!(breaks2[1].start > 253.0, "right break must stay clear of central hole: {:?}", breaks2[1]);
    }

    #[test]
    fn flat_auto_layout_fits_on_sheet1_when_free_space_exists_and_overflows_when_crowded() {
        let source = r#"{
          "format": "mcadr/1",
          "features": [
            {"name":"plate","op":"prism","polygon":[[0,0],[80,0],[80,25],[0,25]],"z0":0,"z1":1.0},
            {"name":"drawing","op":"drawing_sheet","inputs":["plate"],"standard":"ESKD","format":"A4"}
          ]
        }"#;
        let graph = crate::parse(source).unwrap();
        let eval = Evaluator::default().evaluate(&graph);
        let fonts = repo_fonts();
        let mut pages = layout_graph_sheets(&graph, &eval, None, &BTreeMap::new(), &fonts).unwrap();
        let tpl: StandardTemplate = serde_json::from_value(mcadr_drawing::standard_files::built_in_eskd().unwrap()).unwrap();

        // Free space available on sheet 1 -> fits on sheet 1 with 1 break (like `Flange`).
        let flat = synthetic_flat(500.0, 120.0, false);
        let plan1 = plan_flat_auto_layout(&flat, &pages[0], &tpl).expect("must plan flat on sheet 1");
        assert!(!plan1.overflow_to_new_sheet, "must stay on sheet 1 when free zone is sufficient: {plan1:?}");
        assert!(!plan1.rotated_90);

        // Crowd almost the entire view area of sheet 1 -> overflows to sheet 2.
        let area = pages[0].view_area;
        pages[0].dimensions.reserved_rects.push(SheetRect { x: area.x, y: area.y, w: area.w, h: area.h - 5.0 });
        let plan2 = plan_flat_auto_layout(&flat, &pages[0], &tpl).expect("must overflow to sheet 2");
        assert!(plan2.overflow_to_new_sheet, "crowded sheet 1 must trigger sheet-2 overflow");
    }

    fn v_tabs_page(fonts: &FontStore, standard: Option<serde_json::Value>, callouts: Option<serde_json::Value>) -> DrawingPage {
        let mut model: serde_json::Value = serde_json::from_str(include_str!("../../../../tests/models/sheet_v_tabs.json")).unwrap();
        let mut metadata = serde_json::Map::new();
        if let Some(standard) = standard {
            metadata.insert(crate::drawing::STANDARD_KEY.into(), standard);
        }
        if let Some(callouts) = callouts {
            metadata.insert(crate::drawing::BEND_CALLOUTS_KEY.into(), callouts);
        }
        model["features"].as_array_mut().unwrap().push(serde_json::json!({
            "name": "drawing",
            "op": "drawing_sheet",
            "standard": "ESKD",
            "format": "A4",
            "orientation": "landscape",
            "inputs": ["blank"],
            "metadata": serde_json::Value::Object(metadata),
        }));
        let graph = crate::parse(&model.to_string()).unwrap();
        let evaluation = Evaluator::default().evaluate(&graph);
        crate::drawing::layout_graph_sheets(&graph, &evaluation, None, &BTreeMap::new(), fonts).unwrap().remove(0)
    }

    fn edited_eskd(edit: impl FnOnce(&mut StandardTemplate)) -> serde_json::Value {
        let base = crate::drawing::load_standard("ESKD", None).unwrap();
        let base_value = serde_json::to_value(&base).unwrap();
        let mut edited = base;
        edit(&mut edited);
        crate::drawing::edited_standard(&base_value, edited).unwrap()
    }

    fn bend_angle_page(fonts: &FontStore, standard: Option<serde_json::Value>) -> DrawingPage {
        let mut model: serde_json::Value = serde_json::from_str(include_str!("../../../../tests/models/bend.json")).unwrap();
        let features = model["features"].as_array_mut().unwrap();
        features.truncate(3);
        features[2]["sketch"]["points"] = serde_json::json!({"p1": [25.0, 0.0], "p2": [25.0, 40.0]});
        features.push(serde_json::json!({
            "name": "fold", "op": "bend", "inputs": ["plate1", "sketch2"], "line": "l1",
            "angle": 60, "radius": 2, "thickness": 2, "k_factor": 0.44
        }));
        features.push(serde_json::json!({
            "name": "flat", "op": "unfold", "inputs": ["fold"],
            "face": "38be82401c2aee62fb8866e88be8ce1e", "k_factor": 0.44
        }));
        let mut metadata = serde_json::Map::new();
        if let Some(standard) = standard {
            metadata.insert(crate::drawing::STANDARD_KEY.into(), standard);
        }
        features.push(serde_json::json!({
            "name": "drawing",
            "op": "drawing_sheet",
            "standard": "ESKD",
            "format": "A4",
            "orientation": "landscape",
            "inputs": ["flat"],
            "metadata": serde_json::Value::Object(metadata),
        }));
        let graph = crate::parse(&model.to_string()).unwrap();
        let evaluation = Evaluator::default().evaluate(&graph);
        crate::drawing::layout_graph_sheets(&graph, &evaluation, None, &BTreeMap::new(), fonts).unwrap().remove(0)
    }

    fn add_end_view_angular(page: &mut DrawingPage, text: &str) -> usize {
        let index = page.annotations().len();
        page.dimensions.annotations.push(DrawingAnnotation::Angular(crate::drawing::dimensions::AngularDimension {
            view: DimensionView::Front,
            edges: ["edge-0".into(), "edge-1".into()],
            placement: [0.0, 0.0],
            from_zero: false,
            reference: false,
            note: None,
            note_below: None,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        }));
        page.dimension_labels.insert(
            index,
            crate::drawing::DimensionLabelMark { anchor: [0.0, 0.0], width_mm: 10.0, height_mm: 3.0, center: [0.0, 0.0], text: text.into() },
        );
        index
    }

    fn bend_issues(report: &NormcontrolReport) -> Vec<NormcontrolIssue> {
        report
            .issues
            .iter()
            .filter(|issue| {
                matches!(
                    issue,
                    NormcontrolIssue::BendCalloutMissingRow { .. }
                        | NormcontrolIssue::BendTableRowMissingCallout { .. }
                        | NormcontrolIssue::BendNumberMismatch { .. }
                        | NormcontrolIssue::BendLsCountMismatch { .. }
                        | NormcontrolIssue::BendLsCalloutMissing
                        | NormcontrolIssue::BendTableAngleMismatch { .. }
                        | NormcontrolIssue::BendAngleEndViewMismatch { .. }
                        | NormcontrolIssue::BendCalloutCollision { .. }
                        | NormcontrolIssue::BendCalloutOverlap { .. }
                )
            })
            .cloned()
            .collect()
    }

    #[test]
    fn bend_normcontrol_sync_checks_numbers_ls_and_table() {
        let fonts = repo_fonts();
        let settings = DrawingAutomationSettings::default();
        let base = v_tabs_page(&fonts, None, None);
        let clean = analyze_leaders_and_tt_normcontrol(&base, &settings);
        assert!(clean.issues.is_empty(), "{clean:?}");

        let ls_key = crate::drawing::BEND_LS_CALLOUT_KEY;
        let key3 = base.bend_callouts.iter().find(|callout| callout.key != ls_key && callout.order == 3).unwrap().key.clone();
        let row3 = base.bend_table_rows.iter().find(|row| row.key == key3).unwrap();
        let hidden_page = v_tabs_page(&fonts, None, Some(serde_json::json!({ (key3.clone()): {"hidden": true} })));
        let hidden_issues = bend_issues(&analyze_leaders_and_tt_normcontrol(&hidden_page, &settings));
        assert_eq!(
            hidden_issues,
            vec![NormcontrolIssue::BendTableRowMissingCallout { key: key3.clone(), order_label: row3.order_label.clone() }],
            "{hidden_issues:?}"
        );

        let mut extra_page = v_tabs_page(&fonts, None, None);
        let mut extra = extra_page.bend_callouts.iter().find(|callout| callout.key != ls_key).unwrap().clone();
        extra.key = "bend-extra".into();
        extra.order = 4;
        extra.rect = [1000.0, 1000.0, 5.0, 5.0];
        extra_page.bend_callouts.push(extra);
        let extra_issues = bend_issues(&analyze_leaders_and_tt_normcontrol(&extra_page, &settings));
        assert!(extra_issues.contains(&NormcontrolIssue::BendCalloutMissingRow { key: "bend-extra".into(), order: 4 }), "{extra_issues:?}");

        let mut total_page = v_tabs_page(&fonts, None, None);
        total_page.bend_total_count = 5;
        let total_issues = bend_issues(&analyze_leaders_and_tt_normcontrol(&total_page, &settings));
        assert_eq!(total_issues, vec![NormcontrolIssue::BendLsCountMismatch { shown: 3, expected: 5 }], "{total_issues:?}");

        let mut no_ls_page = v_tabs_page(&fonts, None, None);
        no_ls_page.bend_callouts.retain(|callout| callout.key != ls_key);
        let no_ls_issues = bend_issues(&analyze_leaders_and_tt_normcontrol(&no_ls_page, &settings));
        assert_eq!(no_ls_issues, vec![NormcontrolIssue::BendLsCalloutMissing], "{no_ls_issues:?}");

        let mut order_page = v_tabs_page(&fonts, None, None);
        let key1 = order_page.bend_callouts.iter().find(|callout| callout.key != ls_key && callout.order == 1).unwrap().key.clone();
        let row1 = order_page.bend_table_rows.iter().find(|row| row.key == key1).unwrap();
        let row1_label = row1.order_label.clone();
        order_page.bend_callouts.iter_mut().find(|callout| callout.key == key1).unwrap().order = 2;
        let order_issues = bend_issues(&analyze_leaders_and_tt_normcontrol(&order_page, &settings));
        assert!(
            order_issues.contains(&NormcontrolIssue::BendNumberMismatch { key: key1.clone(), callout_order: 2, row_order_label: row1_label }),
            "{order_issues:?}"
        );

        let mut disabled_page = v_tabs_page(&fonts, None, None);
        disabled_page.bend_total_count = 5;
        disabled_page.bend_callouts.retain(|callout| callout.key != ls_key);
        let no_sync = DrawingAutomationSettings { bend_check_table_sync: false, ..Default::default() };
        let disabled_issues = bend_issues(&analyze_leaders_and_tt_normcontrol(&disabled_page, &no_sync));
        assert!(disabled_issues.is_empty(), "{disabled_issues:?}");
    }

    #[test]
    fn bend_normcontrol_angle_matches_end_view_for_both_modes() {
        let fonts = repo_fonts();
        let settings = DrawingAutomationSettings::default();

        let mut inner = bend_angle_page(&fonts, None);
        assert_eq!(inner.bend_table_rows.len(), 1);
        assert_eq!(inner.bend_table_rows[0].angle_text, "120");
        let inner_label = add_end_view_angular(&mut inner, "60°");
        let inner_issues = bend_issues(&analyze_leaders_and_tt_normcontrol(&inner, &settings));
        assert!(inner_issues.is_empty(), "{inner_issues:?}");

        let turn_standard = edited_eskd(|template| {
            template.leaders.bend_table_angle_mode = mcadr_bends::BendTableAngleMode::TurnAngle;
        });
        let mut turn = bend_angle_page(&fonts, Some(turn_standard));
        assert_eq!(turn.bend_table_rows[0].angle_text, "60");
        add_end_view_angular(&mut turn, "60°");
        let turn_issues = bend_issues(&analyze_leaders_and_tt_normcontrol(&turn, &settings));
        assert!(turn_issues.is_empty(), "{turn_issues:?}");

        let key = inner.bend_table_rows[0].key.clone();
        let order_label = inner.bend_table_rows[0].order_label.clone();
        inner.bend_table_rows[0].angle_text = "45".into();
        let table_issues = bend_issues(&analyze_leaders_and_tt_normcontrol(&inner, &settings));
        assert!(
            table_issues.contains(&NormcontrolIssue::BendTableAngleMismatch {
                key: key.clone(),
                order_label: order_label.clone(),
                shown: "45".into(),
                expected: "120".into(),
            }),
            "{table_issues:?}"
        );
        assert!(!table_issues.iter().any(|issue| matches!(issue, NormcontrolIssue::BendAngleEndViewMismatch { .. })));

        inner.bend_table_rows[0].angle_text = "120".into();
        inner.dimension_labels.get_mut(&inner_label).unwrap().text = "45°".into();
        let end_view_issues = bend_issues(&analyze_leaders_and_tt_normcontrol(&inner, &settings));
        assert!(
            end_view_issues.contains(&NormcontrolIssue::BendAngleEndViewMismatch {
                key: key.clone(),
                order_label: order_label.clone(),
                table_angle: "120".into(),
                end_view_angle: "45°".into(),
            }),
            "{end_view_issues:?}"
        );
        assert!(!end_view_issues.iter().any(|issue| matches!(issue, NormcontrolIssue::BendTableAngleMismatch { .. })));

        let no_angle = DrawingAutomationSettings { bend_check_angle_match_end_view: false, ..Default::default() };
        let disabled_issues = bend_issues(&analyze_leaders_and_tt_normcontrol(&inner, &no_angle));
        assert!(disabled_issues.is_empty(), "{disabled_issues:?}");
    }

    #[test]
    fn bend_normcontrol_collisions_detect_table_contour_dimension_and_overlap() {
        let fonts = repo_fonts();
        let settings = DrawingAutomationSettings::default();
        let base = v_tabs_page(&fonts, None, None);
        let ls_key = crate::drawing::BEND_LS_CALLOUT_KEY;
        let key1 = base.bend_callouts.iter().find(|callout| callout.key != ls_key && callout.order == 1).unwrap().key.clone();
        let table = base.bend_table_rect.expect("bend table rect");

        let table_placement = [table[0] + table[2] * 0.5, table[1] + table[3] * 0.5];
        let manual_page = v_tabs_page(&fonts, None, Some(serde_json::json!({ (key1.clone()): {"placement": table_placement} })));
        assert!(manual_page.bend_callouts.iter().find(|callout| callout.key == key1).unwrap().is_manual);
        let table_issues = bend_issues(&analyze_leaders_and_tt_normcontrol(&manual_page, &settings));
        assert!(
            table_issues.contains(&NormcontrolIssue::BendCalloutCollision { key: key1.clone(), target: BendCollisionTarget::BendTable }),
            "{table_issues:?}"
        );

        let contour_point = {
            let (_, range) = base.dimensions.contour_views.iter().find(|(view, _)| *view == DimensionView::Flat).expect("flat contour");
            base.dimensions.contours[range.clone()]
                .iter()
                .find_map(|(stroke, _)| match stroke.geometry {
                    Geometry::Line { from, to } if from != to => Some([f64::midpoint(from[0], to[0]), f64::midpoint(from[1], to[1])]),
                    _ => None,
                })
                .expect("contour line")
        };
        let mut contour_page = v_tabs_page(&fonts, None, None);
        contour_page.bend_callouts.iter_mut().find(|callout| callout.key == key1).unwrap().rect =
            [contour_point[0] - 0.1, contour_point[1] - 0.1, 0.2, 0.2];
        let contour_issues = bend_issues(&analyze_leaders_and_tt_normcontrol(&contour_page, &settings));
        assert!(
            contour_issues.contains(&NormcontrolIssue::BendCalloutCollision { key: key1.clone(), target: BendCollisionTarget::Contour }),
            "{contour_issues:?}"
        );

        let dimension_index = 7usize;
        let label_center = [30.0, 30.0];
        let mut label_page = v_tabs_page(&fonts, None, None);
        label_page.dimension_labels.insert(
            dimension_index,
            crate::drawing::DimensionLabelMark { anchor: label_center, width_mm: 10.0, height_mm: 3.0, center: label_center, text: "50".into() },
        );
        label_page.bend_callouts.iter_mut().find(|callout| callout.key == key1).unwrap().rect =
            [label_center[0] - 0.5, label_center[1] - 0.5, 1.0, 1.0];
        let label_issues = bend_issues(&analyze_leaders_and_tt_normcontrol(&label_page, &settings));
        assert!(
            label_issues
                .contains(&NormcontrolIssue::BendCalloutCollision { key: key1.clone(), target: BendCollisionTarget::Dimension(dimension_index) }),
            "{label_issues:?}"
        );

        let line_index = 9usize;
        let line_point = [40.0, 150.0];
        let mut line_page = v_tabs_page(&fonts, None, None);
        let start = line_page.strokes.len();
        line_page.strokes.push(mcadr_drawing::pdf::Stroke {
            element: DrawingElement::DimensionLine,
            geometry: Geometry::Line { from: [line_point[0] - 5.0, line_point[1]], to: [line_point[0] + 5.0, line_point[1]] },
            width_mm: 0.25,
            dash_mm: &[],
            dash_phase_mm: 0.0,
            round_caps: false,
        });
        line_page.sources.push(None);
        line_page.dimensions.hits.push(crate::drawing::DimensionHit { annotation: line_index, text: 0, text_end: 0, strokes: start..start + 1 });
        line_page.bend_callouts.iter_mut().find(|callout| callout.key == key1).unwrap().rect = [line_point[0] - 0.1, line_point[1] - 0.1, 0.2, 0.2];
        let line_issues = bend_issues(&analyze_leaders_and_tt_normcontrol(&line_page, &settings));
        assert!(
            line_issues.contains(&NormcontrolIssue::BendCalloutCollision { key: key1.clone(), target: BendCollisionTarget::Dimension(line_index) }),
            "{line_issues:?}"
        );

        let mut overlap_page = v_tabs_page(&fonts, None, None);
        let visible_indices: Vec<usize> =
            overlap_page.bend_callouts.iter().enumerate().filter(|(_, callout)| !callout.hidden).map(|(index, _)| index).collect();
        let first_index = visible_indices[0];
        let second_index = visible_indices[1];
        let first_key = overlap_page.bend_callouts[first_index].key.clone();
        let second_key = overlap_page.bend_callouts[second_index].key.clone();
        let first_rect = overlap_page.bend_callouts[first_index].rect;
        overlap_page.bend_callouts[second_index].rect = first_rect;
        let overlap_issues = bend_issues(&analyze_leaders_and_tt_normcontrol(&overlap_page, &settings));
        assert!(overlap_issues.contains(&NormcontrolIssue::BendCalloutOverlap { first: first_key, second: second_key }), "{overlap_issues:?}");

        let mut disabled_page = v_tabs_page(&fonts, None, None);
        let visible_indices: Vec<usize> =
            disabled_page.bend_callouts.iter().enumerate().filter(|(_, callout)| !callout.hidden).map(|(index, _)| index).collect();
        for &index in &visible_indices[..2] {
            disabled_page.bend_callouts[index].rect = [table[0], table[1], table[2], table[3]];
        }
        let no_collisions = DrawingAutomationSettings { bend_check_callout_collisions: false, ..Default::default() };
        let disabled_issues = bend_issues(&analyze_leaders_and_tt_normcontrol(&disabled_page, &no_collisions));
        assert!(disabled_issues.is_empty(), "{disabled_issues:?}");
    }

    #[test]
    fn bend_normcontrol_is_deterministic() {
        let fonts = repo_fonts();
        let settings = DrawingAutomationSettings::default();
        let mut page = v_tabs_page(&fonts, None, None);
        page.bend_total_count = 7;
        if let Some(ls) = page.bend_callouts.iter_mut().find(|callout| callout.key == crate::drawing::BEND_LS_CALLOUT_KEY) {
            ls.text = "ЛС (?)".into();
        }
        page.bend_table_rows[0].angle_text = "45".into();
        let visible_indices: Vec<usize> =
            page.bend_callouts.iter().enumerate().filter(|(_, callout)| !callout.hidden).map(|(index, _)| index).collect();
        if visible_indices.len() >= 2 {
            page.bend_callouts[visible_indices[1]].rect = page.bend_callouts[visible_indices[0]].rect;
        }
        let first = analyze_leaders_and_tt_normcontrol(&page, &settings);
        let second = analyze_leaders_and_tt_normcontrol(&page, &settings);
        assert_eq!(first, second);
        assert_eq!(serde_json::to_string(&first).unwrap(), serde_json::to_string(&second).unwrap());
        let issues = bend_issues(&first);
        assert!(issues.iter().any(|issue| matches!(issue, NormcontrolIssue::BendLsCountMismatch { .. })), "{issues:?}");
        assert!(issues.iter().any(|issue| matches!(issue, NormcontrolIssue::BendTableAngleMismatch { .. })), "{issues:?}");
        assert!(issues.iter().any(|issue| matches!(issue, NormcontrolIssue::BendCalloutOverlap { .. })), "{issues:?}");
    }

    fn hole_table_page(fonts: &FontStore, metadata: serde_json::Value) -> DrawingPage {
        let mut model: serde_json::Value = serde_json::from_str(include_str!("../../../../tests/models/sheet_pattern_cuts.json")).unwrap();
        model["features"].as_array_mut().unwrap().push(serde_json::json!({
            "name": "drawing",
            "op": "drawing_sheet",
            "standard": "ESKD",
            "format": "A4",
            "orientation": "landscape",
            "inputs": ["blank"],
            "metadata": metadata,
        }));
        let graph = crate::parse(&model.to_string()).unwrap();
        let evaluation = Evaluator::default().evaluate(&graph);
        layout_graph_sheets(&graph, &evaluation, None, &BTreeMap::new(), fonts).unwrap().remove(0)
    }

    fn hole_issues(report: &NormcontrolReport) -> Vec<NormcontrolIssue> {
        report
            .issues
            .iter()
            .filter(|issue| {
                matches!(
                    issue,
                    NormcontrolIssue::HoleCalloutMissingRow { .. }
                        | NormcontrolIssue::HoleTableRowMissingCallout { .. }
                        | NormcontrolIssue::HoleNumberMismatch { .. }
                        | NormcontrolIssue::HoleSummaryCountMismatch { .. }
                        | NormcontrolIssue::HoleTableDatumLost
                        | NormcontrolIssue::HoleDuplicateDimension { .. }
                        | NormcontrolIssue::HoleCalloutCollision { .. }
                        | NormcontrolIssue::HoleCalloutOverlap { .. }
                )
            })
            .cloned()
            .collect()
    }

    fn hole_collision_issues(report: &NormcontrolReport) -> Vec<NormcontrolIssue> {
        report
            .issues
            .iter()
            .filter(|issue| matches!(issue, NormcontrolIssue::HoleCalloutCollision { .. } | NormcontrolIssue::HoleCalloutOverlap { .. }))
            .cloned()
            .collect()
    }

    fn hole_non_collision_issues(report: &NormcontrolReport) -> Vec<NormcontrolIssue> {
        hole_issues(report)
            .into_iter()
            .filter(|issue| !matches!(issue, NormcontrolIssue::HoleCalloutCollision { .. } | NormcontrolIssue::HoleCalloutOverlap { .. }))
            .collect()
    }

    #[test]
    fn hole_normcontrol_sync_coordinate_and_summary() {
        let fonts = repo_fonts();
        let settings = DrawingAutomationSettings::default();
        let table_key = crate::drawing::HOLE_TABLE_KEY;
        let callouts_key = crate::drawing::HOLE_CALLOUTS_KEY;

        let base = hole_table_page(&fonts, serde_json::json!({ (table_key): {"view": "flat"} }));
        assert!(base.hole_table_shown);
        assert_eq!(base.hole_table_mode, Some(HoleTableMode::Coordinate));
        let clean = analyze_leaders_and_tt_normcontrol(&base, &settings);
        assert!(hole_non_collision_issues(&clean).is_empty(), "{clean:?}");

        let key = base.hole_table_rows[0].key.clone();
        let number = base.hole_table_rows[0].number.unwrap();
        let hidden = hole_table_page(
            &fonts,
            serde_json::json!({
                (table_key): {"view": "flat"},
                (callouts_key): { (key.clone()): {"hidden": true} }
            }),
        );
        let hidden_issues = hole_non_collision_issues(&analyze_leaders_and_tt_normcontrol(&hidden, &settings));
        assert_eq!(
            hidden_issues,
            vec![NormcontrolIssue::HoleTableRowMissingCallout { key: key.clone(), label: number.to_string() }],
            "{hidden_issues:?}"
        );

        let mut extra_page = hole_table_page(&fonts, serde_json::json!({ (table_key): {"view": "flat"} }));
        let mut extra = extra_page.hole_callouts[0].clone();
        extra.key = "hole-extra".into();
        extra.text = "X".into();
        extra.rect = [1000.0, 1000.0, 5.0, 5.0];
        extra_page.hole_callouts.push(extra);
        let extra_issues = hole_non_collision_issues(&analyze_leaders_and_tt_normcontrol(&extra_page, &settings));
        assert!(extra_issues.contains(&NormcontrolIssue::HoleCalloutMissingRow { key: "hole-extra".into(), label: "X".into() }), "{extra_issues:?}");

        let mut number_page = hole_table_page(&fonts, serde_json::json!({ (table_key): {"view": "flat"} }));
        number_page.hole_table_rows[0].number = Some(number + 1);
        let number_issues = hole_non_collision_issues(&analyze_leaders_and_tt_normcontrol(&number_page, &settings));
        assert_eq!(
            number_issues,
            vec![NormcontrolIssue::HoleNumberMismatch { key: key.clone(), callout_number: number, row_number: number + 1 }],
            "{number_issues:?}"
        );

        let summary = hole_table_page(
            &fonts,
            serde_json::json!({
                (table_key): {"view": "flat", "mode": "summary", "marker": "letter"}
            }),
        );
        assert_eq!(summary.hole_table_mode, Some(HoleTableMode::Summary));
        assert_eq!(summary.hole_table_rows.len(), 1);
        let summary_row = &summary.hole_table_rows[0];
        let marker = summary_row.marker.clone().unwrap();
        let actual = u32::try_from(summary_row.hole_keys.len()).unwrap();
        assert_eq!(summary_row.count, actual);
        let clean_summary = analyze_leaders_and_tt_normcontrol(&summary, &settings);
        assert!(hole_non_collision_issues(&clean_summary).is_empty(), "{clean_summary:?}");

        let mut count_page = hole_table_page(
            &fonts,
            serde_json::json!({
                (table_key): {"view": "flat", "mode": "summary", "marker": "letter"}
            }),
        );
        count_page.hole_table_rows[0].count = actual - 1;
        let count_issues = hole_non_collision_issues(&analyze_leaders_and_tt_normcontrol(&count_page, &settings));
        assert_eq!(
            count_issues,
            vec![NormcontrolIssue::HoleSummaryCountMismatch {
                group_key: summary_row.key.clone(),
                marker: marker.clone(),
                shown: actual - 1,
                actual,
            }],
            "{count_issues:?}"
        );

        let group_key = summary_row.hole_keys[0].clone();
        let missing_summary = hole_table_page(
            &fonts,
            serde_json::json!({
                (table_key): {"view": "flat", "mode": "summary", "marker": "letter"},
                (callouts_key): { (group_key.clone()): {"hidden": true} }
            }),
        );
        let missing_summary_issues = hole_non_collision_issues(&analyze_leaders_and_tt_normcontrol(&missing_summary, &settings));
        assert_eq!(
            missing_summary_issues,
            vec![NormcontrolIssue::HoleTableRowMissingCallout { key: group_key.clone(), label: marker.clone() }],
            "{missing_summary_issues:?}"
        );

        let missing_anchor = format!("{:?}", TopoId::derive("missing.hole.datum").finish());
        let lost = hole_table_page(
            &fonts,
            serde_json::json!({
                (table_key): {"view": "flat", "datum": {"id": missing_anchor, "kind": "center"}}
            }),
        );
        assert!(lost.hole_table_shown && lost.hole_table_datum_lost);
        let lost_issues = hole_non_collision_issues(&analyze_leaders_and_tt_normcontrol(&lost, &settings));
        assert_eq!(lost_issues, vec![NormcontrolIssue::HoleTableDatumLost], "{lost_issues:?}");

        let no_sync = DrawingAutomationSettings { hole_check_table_sync: false, ..Default::default() };
        let disabled_issues = hole_non_collision_issues(&analyze_leaders_and_tt_normcontrol(&hidden, &no_sync));
        assert!(disabled_issues.is_empty(), "{disabled_issues:?}");
    }

    #[test]
    fn hole_normcontrol_duplicate_dimensions() {
        let fonts = repo_fonts();
        let settings = DrawingAutomationSettings::default();
        let table_key = crate::drawing::HOLE_TABLE_KEY;
        let base = hole_table_page(&fonts, serde_json::json!({ (table_key): {"view": "flat"} }));
        let row_key = base.hole_table_rows[0].key.clone();
        let hole_id = hole_topo_id_from_key(&row_key).expect("hole key");
        let hole_topo = format!("{hole_id:?}");
        let other_key = base.hole_table_rows[1].key.clone();
        let other_id = hole_topo_id_from_key(&other_key).expect("second hole key");
        let other_topo = format!("{other_id:?}");

        let mut page = hole_table_page(&fonts, serde_json::json!({ (table_key): {"view": "flat"} }));
        let index = page.annotations().len();
        let diameter: DrawingAnnotation = serde_json::from_value(serde_json::json!({
            "view": "flat", "diameter_target": hole_topo, "fraction": 0.5, "placement": [0.0, 0.0]
        }))
        .unwrap();
        page.dimensions.annotations.push(diameter);
        let issues = hole_non_collision_issues(&analyze_leaders_and_tt_normcontrol(&page, &settings));
        assert_eq!(issues, vec![NormcontrolIssue::HoleDuplicateDimension { annotation: index, hole_key: row_key.clone() }], "{issues:?}");

        let linear = |reference: bool, view: DimensionView, second: &str| {
            DrawingAnnotation::Linear(DrawingDimension {
                view,
                anchors: [Anchor { id: hole_topo.clone(), kind: AnchorKind::Center }, Anchor { id: second.to_owned(), kind: AnchorKind::Center }],
                direction: mcadr_drawing::dimension::LinearDirection::Horizontal,
                placement: [0.0, 0.0],
                square: false,
                from_zero: false,
                reference,
                no_removal: false,
                label_offset: None,
                number_placement: NumberPlacement::Auto,
                note: None,
                note_below: None,
                role: Default::default(),
                qualifier: Default::default(),
                surface_link: Default::default(),
                tolerance: None,
            })
        };
        let mut linear_page = hole_table_page(&fonts, serde_json::json!({ (table_key): {"view": "flat"} }));
        let linear_index = linear_page.annotations().len();
        linear_page.dimensions.annotations.push(linear(false, DimensionView::Flat, &other_topo));
        let linear_issues = hole_non_collision_issues(&analyze_leaders_and_tt_normcontrol(&linear_page, &settings));
        assert_eq!(
            linear_issues,
            vec![NormcontrolIssue::HoleDuplicateDimension { annotation: linear_index, hole_key: row_key.clone() }],
            "{linear_issues:?}"
        );

        let mut reference_page = hole_table_page(&fonts, serde_json::json!({ (table_key): {"view": "flat"} }));
        reference_page.dimensions.annotations.push(linear(true, DimensionView::Flat, &other_topo));
        assert!(hole_non_collision_issues(&analyze_leaders_and_tt_normcontrol(&reference_page, &settings)).is_empty());

        let mut other_view_page = hole_table_page(&fonts, serde_json::json!({ (table_key): {"view": "flat"} }));
        other_view_page.dimensions.annotations.push(linear(false, DimensionView::Front, &other_topo));
        assert!(hole_non_collision_issues(&analyze_leaders_and_tt_normcontrol(&other_view_page, &settings)).is_empty());

        let no_duplicates = DrawingAutomationSettings { hole_check_duplicate_dims: false, ..Default::default() };
        let disabled_issues = hole_non_collision_issues(&analyze_leaders_and_tt_normcontrol(&page, &no_duplicates));
        assert!(disabled_issues.is_empty(), "{disabled_issues:?}");
    }

    #[test]
    fn hole_normcontrol_collisions() {
        let fonts = repo_fonts();
        let settings = DrawingAutomationSettings::default();
        let table_key = crate::drawing::HOLE_TABLE_KEY;
        let callouts_key = crate::drawing::HOLE_CALLOUTS_KEY;
        let base = hole_table_page(&fonts, serde_json::json!({ (table_key): {"view": "flat"} }));
        let key1 = base.hole_callouts[0].key.clone();
        let table = base.hole_table_rect.expect("hole table rect");
        let table_placement = [table[0] + table[2] * 0.5, table[1] + table[3] * 0.5];
        let manual_page = hole_table_page(
            &fonts,
            serde_json::json!({
                (table_key): {"view": "flat"},
                (callouts_key): { (key1.clone()): {"placement": table_placement} }
            }),
        );
        assert!(manual_page.hole_callouts.iter().find(|callout| callout.key == key1).unwrap().is_manual);
        let table_issues = hole_collision_issues(&analyze_leaders_and_tt_normcontrol(&manual_page, &settings));
        assert!(
            table_issues.contains(&NormcontrolIssue::HoleCalloutCollision { key: key1.clone(), target: HoleCollisionTarget::HoleTable }),
            "{table_issues:?}"
        );

        let contour_point = {
            let (_, range) = base.dimensions.contour_views.iter().find(|(view, _)| *view == DimensionView::Flat).expect("flat contour");
            base.dimensions.contours[range.clone()]
                .iter()
                .find_map(|(stroke, _)| match stroke.geometry {
                    Geometry::Line { from, to } if from != to => Some([f64::midpoint(from[0], to[0]), f64::midpoint(from[1], to[1])]),
                    _ => None,
                })
                .expect("contour line")
        };
        let mut contour_page = hole_table_page(&fonts, serde_json::json!({ (table_key): {"view": "flat"} }));
        contour_page.hole_callouts.iter_mut().find(|callout| callout.key == key1).unwrap().rect =
            [contour_point[0] - 0.1, contour_point[1] - 0.1, 0.2, 0.2];
        let contour_issues = hole_collision_issues(&analyze_leaders_and_tt_normcontrol(&contour_page, &settings));
        assert!(
            contour_issues.contains(&NormcontrolIssue::HoleCalloutCollision { key: key1.clone(), target: HoleCollisionTarget::Contour }),
            "{contour_issues:?}"
        );

        let dimension_index = 7usize;
        let label_center = [30.0, 30.0];
        let mut label_page = hole_table_page(&fonts, serde_json::json!({ (table_key): {"view": "flat"} }));
        label_page.dimension_labels.insert(
            dimension_index,
            crate::drawing::DimensionLabelMark { anchor: label_center, width_mm: 10.0, height_mm: 3.0, center: label_center, text: "50".into() },
        );
        label_page.hole_callouts.iter_mut().find(|callout| callout.key == key1).unwrap().rect =
            [label_center[0] - 0.5, label_center[1] - 0.5, 1.0, 1.0];
        let label_issues = hole_collision_issues(&analyze_leaders_and_tt_normcontrol(&label_page, &settings));
        assert!(
            label_issues
                .contains(&NormcontrolIssue::HoleCalloutCollision { key: key1.clone(), target: HoleCollisionTarget::Dimension(dimension_index) }),
            "{label_issues:?}"
        );

        let line_index = 9usize;
        let line_point = [40.0, 150.0];
        let mut line_page = hole_table_page(&fonts, serde_json::json!({ (table_key): {"view": "flat"} }));
        let start = line_page.strokes.len();
        line_page.strokes.push(mcadr_drawing::pdf::Stroke {
            element: DrawingElement::DimensionLine,
            geometry: Geometry::Line { from: [line_point[0] - 5.0, line_point[1]], to: [line_point[0] + 5.0, line_point[1]] },
            width_mm: 0.25,
            dash_mm: &[],
            dash_phase_mm: 0.0,
            round_caps: false,
        });
        line_page.sources.push(None);
        line_page.dimensions.hits.push(crate::drawing::DimensionHit { annotation: line_index, text: 0, text_end: 0, strokes: start..start + 1 });
        line_page.hole_callouts.iter_mut().find(|callout| callout.key == key1).unwrap().rect = [line_point[0] - 0.1, line_point[1] - 0.1, 0.2, 0.2];
        let line_issues = hole_collision_issues(&analyze_leaders_and_tt_normcontrol(&line_page, &settings));
        assert!(
            line_issues.contains(&NormcontrolIssue::HoleCalloutCollision { key: key1.clone(), target: HoleCollisionTarget::Dimension(line_index) }),
            "{line_issues:?}"
        );

        let mut overlap_page = hole_table_page(&fonts, serde_json::json!({ (table_key): {"view": "flat"} }));
        let first_index = overlap_page.hole_callouts.iter().position(|callout| !callout.hidden).unwrap();
        let second_index = overlap_page.hole_callouts.iter().enumerate().skip(first_index + 1).find(|(_, callout)| !callout.hidden).unwrap().0;
        let first_key = overlap_page.hole_callouts[first_index].key.clone();
        let second_key = overlap_page.hole_callouts[second_index].key.clone();
        let first_rect = overlap_page.hole_callouts[first_index].rect;
        overlap_page.hole_callouts[second_index].rect = first_rect;
        let overlap_issues = hole_collision_issues(&analyze_leaders_and_tt_normcontrol(&overlap_page, &settings));
        assert!(overlap_issues.contains(&NormcontrolIssue::HoleCalloutOverlap { first: first_key, second: second_key }), "{overlap_issues:?}");

        let mut hidden_page = hole_table_page(&fonts, serde_json::json!({ (table_key): {"view": "flat"} }));
        hidden_page.hole_callouts[0].hidden = true;
        hidden_page.hole_callouts[0].rect = [table[0], table[1], table[2], table[3]];
        let hidden_issues = hole_collision_issues(&analyze_leaders_and_tt_normcontrol(&hidden_page, &settings));
        assert!(
            !hidden_issues
                .iter()
                .any(|issue| matches!(issue, NormcontrolIssue::HoleCalloutCollision { key, .. } if key == &hidden_page.hole_callouts[0].key)),
            "{hidden_issues:?}"
        );

        let mut disabled_page = hole_table_page(&fonts, serde_json::json!({ (table_key): {"view": "flat"} }));
        disabled_page.hole_callouts[0].rect = [table[0], table[1], table[2], table[3]];
        disabled_page.hole_callouts[1].rect = [table[0], table[1], table[2], table[3]];
        let no_collisions = DrawingAutomationSettings { hole_check_callout_collisions: false, ..Default::default() };
        let disabled_issues = hole_collision_issues(&analyze_leaders_and_tt_normcontrol(&disabled_page, &no_collisions));
        assert!(disabled_issues.is_empty(), "{disabled_issues:?}");
    }

    #[test]
    fn hole_normcontrol_is_deterministic() {
        let fonts = repo_fonts();
        let settings = DrawingAutomationSettings::default();
        let table_key = crate::drawing::HOLE_TABLE_KEY;
        let mut page = hole_table_page(&fonts, serde_json::json!({ (table_key): {"view": "flat"} }));
        let row_key = page.hole_table_rows[0].key.clone();
        let hole_id = hole_topo_id_from_key(&row_key).unwrap();
        page.hole_table_rows[0].number = Some(99);
        page.hole_callouts[1].hidden = true;
        let table = page.hole_table_rect.unwrap();
        page.hole_callouts[2].rect = [table[0], table[1], table[2], table[3]];
        page.hole_callouts[3].rect = [table[0], table[1], table[2], table[3]];
        let diameter: DrawingAnnotation = serde_json::from_value(serde_json::json!({
            "view": "flat", "diameter_target": format!("{hole_id:?}"), "fraction": 0.5, "placement": [0.0, 0.0]
        }))
        .unwrap();
        page.dimensions.annotations.push(diameter);
        let first = analyze_leaders_and_tt_normcontrol(&page, &settings);
        let second = analyze_leaders_and_tt_normcontrol(&page, &settings);
        assert_eq!(first, second);
        assert_eq!(serde_json::to_string(&first).unwrap(), serde_json::to_string(&second).unwrap());
        let issues = hole_issues(&first);
        assert!(issues.iter().any(|issue| matches!(issue, NormcontrolIssue::HoleTableRowMissingCallout { .. })), "{issues:?}");
        assert!(issues.iter().any(|issue| matches!(issue, NormcontrolIssue::HoleNumberMismatch { .. })), "{issues:?}");
        assert!(issues.iter().any(|issue| matches!(issue, NormcontrolIssue::HoleDuplicateDimension { .. })), "{issues:?}");
        assert!(issues.iter().any(|issue| matches!(issue, NormcontrolIssue::HoleCalloutCollision { .. })), "{issues:?}");
        assert!(issues.iter().any(|issue| matches!(issue, NormcontrolIssue::HoleCalloutOverlap { .. })), "{issues:?}");
    }
}
