//! Drawing automation solver foundation (D502, stage 3 of `status/drawing-bends-auto.md`).
//!
//! Pure, deterministic (BTreeMap/BTreeSet) analysis over 3D B-rep topology (`TopoId`),
//! active sheet views, existing manual/automatic annotations, symmetry axes, and free
//! paper corridors around views. Shared by both normcontrol analysis and synthesis
//! (stages 4–5).

use std::collections::{BTreeMap, BTreeSet};

use mcadr_brep::{Body, Ix, Surface, TopoId};
use mcadr_drawing::dimension::LinearDirection;
use mcadr_drawing::pdf::Geometry;
use mcadr_drawing::sheet::{
    BendAngleDimMode, BendChainMode, BendFlangeDimMode, BendRadiusDimMode, DrawingAutomationSettings, SheetRect, StandardTemplate,
};
use mcadr_math::{Vec2, Vec3};

use super::dimensions::{AnchorKind, DrawingAnnotation};
use super::{DimensionView, DrawingPage, SymmetryAxes};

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

/// Extracts 3D sheet-metal bends, thickness, and technological requirements directly from `body` topology.
pub fn extract_sheet_requirements(body: &Body, settings: &DrawingAutomationSettings) -> SheetRequirements {
    let face_adj = build_face_adjacency(body);
    let mut cyl_groups: BTreeMap<([i64; 3], [i64; 3]), Vec<Ix>> = BTreeMap::new();

    for (fi, face) in body.faces().iter().enumerate() {
        let Surface::Cylinder(cyl) = face.surface else { continue };
        let planar_neighbors = adjacent_planar_faces(body, &face_adj, fi as Ix);
        if planar_neighbors.len() < 2 {
            continue;
        }
        let axis = canonical_unit(cyl.axis);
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

        // Choose face for flange discovery according to outer/inner mode (falling back to primary).
        let flange_host = match settings.bend_flange_mode {
            BendFlangeDimMode::Outer => outer_ix.unwrap_or(primary_ix),
            BendFlangeDimMode::Inner => inner_ix.unwrap_or(primary_ix),
        };
        let mut adj_planes = adjacent_planar_faces(body, &face_adj, flange_host);
        if adj_planes.len() < 2 {
            adj_planes = adjacent_planar_faces(body, &face_adj, primary_ix);
        }
        if adj_planes.len() < 2 {
            continue;
        }
        adj_planes.sort_by_key(|&(f, _)| body.faces()[f as usize].id);
        let (f0_ix, f1_ix) = (adj_planes[0].0, adj_planes[1].0);
        let (Some(p0), Some(p1)) = (body.faces()[f0_ix as usize].surface.plane(), body.faces()[f1_ix as usize].surface.plane()) else {
            continue;
        };
        if thickness_normal.is_none() {
            thickness_normal = Some(canonical_unit(p0.normal));
        }

        let cos_n = p0.normal.dot(p1.normal).clamp(-1.0, 1.0);
        let bend_sweep_deg = libm::acos(cos_n).to_degrees();
        let angle_deg = (180.0 - bend_sweep_deg).clamp(0.0, 180.0);
        let axis = canonical_unit(primary_cyl.axis);
        let orthogonal = is_world_aligned(p0.normal) && is_world_aligned(p1.normal);

        let flange0 = build_flange_info(body, f0_ix, axis, primary_cyl.origin, outer_r, inner_r, settings.bend_flange_mode);
        let flange1 = build_flange_info(body, f1_ix, axis, primary_cyl.origin, outer_r, inner_r, settings.bend_flange_mode);

        bends.push(BendFeature3D {
            inner_face: body.faces()[primary_ix as usize].id,
            outer_face: outer_ix.map(|ix| body.faces()[ix as usize].id),
            axis,
            origin: primary_cyl.origin,
            inner_radius_mm: inner_r,
            outer_radius_mm: outer_r,
            angle_deg,
            orthogonal,
            flanges: [flange0, flange1],
        });
    }

    bends.sort_by_key(|b| b.inner_face);

    // Fallback thickness detection for flat plates without bends (largest parallel opposite planar pair).
    let mut thickness_faces: Option<[TopoId; 2]> = None;
    if inferred_thickness.is_none() {
        if let Some((t, normal, pair)) = detect_flat_sheet_thickness(body) {
            inferred_thickness = Some(t);
            thickness_normal = Some(normal);
            thickness_faces = Some(pair);
        }
    } else if let Some(t) = inferred_thickness {
        thickness_faces = find_thickness_face_pair(body, t);
    }

    let mut items = Vec::new();
    let ref_suffix = if settings.mark_overall_reference { settings.reference_suffix.clone() } else { String::new() };
    let angle_suffix = if settings.mark_bend_angles_controlled { settings.controlled_suffix.clone() } else { String::new() };

    for bend in &bends {
        for flange in &bend.flanges {
            if flange.length_mm > 0.1 {
                let mut supports = vec![bend.inner_face, flange.face_id];
                if let Some(edge_id) = flange.outer_edge_id {
                    supports.push(edge_id);
                }
                items.push(SheetRequirement {
                    id: RequirementId::FlangeLength { bend_face: bend.inner_face, flange_face: flange.face_id },
                    nominal: flange.length_mm,
                    profile_axis: Some(bend.axis),
                    measure_dir: Some(flange.tangent_dir),
                    support_ids: supports,
                    suffix: ref_suffix.clone(),
                    reference: settings.mark_overall_reference,
                });
            }
        }

        let need_angle = match settings.bend_angle_mode {
            BendAngleDimMode::None => false,
            BendAngleDimMode::All => true,
            BendAngleDimMode::NonOrthogonalOnly => (bend.angle_deg - 90.0).abs() > 0.25,
            BendAngleDimMode::NonOrthogonalAndRotated => (bend.angle_deg - 90.0).abs() > 0.25 || !bend.orthogonal,
        };
        if need_angle {
            let mut fpair = [bend.flanges[0].face_id, bend.flanges[1].face_id];
            fpair.sort();
            items.push(SheetRequirement {
                id: RequirementId::BendAngle { bend_face: bend.inner_face, flange_faces: fpair },
                nominal: bend.angle_deg,
                profile_axis: Some(bend.axis),
                measure_dir: None,
                support_ids: vec![bend.inner_face, fpair[0], fpair[1]],
                suffix: angle_suffix.clone(),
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
                suffix: String::new(),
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
            items.push(SheetRequirement {
                id: RequirementId::OverallSpan { axis_index },
                nominal: span,
                profile_axis: None,
                measure_dir: Some(dirs[axis_index as usize]),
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
            let true_size = match (item.profile_axis, item.measure_dir) {
                (Some(axis), _) => axis.dot(vz).abs() >= 0.998,
                (None, Some(dir)) => dir.dot(vz).abs() <= 0.02 && (dir.dot(vx).abs() > 0.02 || dir.dot(vy).abs() > 0.02),
                (None, None) => true,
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
            let score = base + (visible_supports as i32) * 10;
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

    for ann in &page.dimensions.annotations {
        let view = ann.view();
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
                        hits.entry(item.id).or_default().push(view);
                    }
                }
            }
            DrawingAnnotation::Angular(ang) => {
                for item in &reqs.items {
                    if let RequirementId::BendAngle { .. } = item.id {
                        let id_match = ang.edges.iter().any(|e| item.support_ids.iter().any(|id| format!("{id:?}") == *e));
                        if id_match {
                            hits.entry(item.id).or_default().push(view);
                        }
                    }
                }
            }
            DrawingAnnotation::Radius(rad) => {
                for item in &reqs.items {
                    if let RequirementId::BendRadius { bend_face } = item.id
                        && format!("{bend_face:?}") == rad.arc
                    {
                        hits.entry(item.id).or_default().push(view);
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
        if settings.deduplicate_across_views && views.len() > 1 {
            report.duplicates.push((req_id, views));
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
        let mut best: Option<(i32, DimensionView, ViewSide)> = None;
        for cand in candidates {
            let Some(occ) = self.views.get(&cand.view) else { continue };
            for side in ViewSide::ALL {
                let Some(side_occ) = occ.sides.get(&side) else { continue };
                let extra = extra_used.get(&(cand.view, side)).copied().unwrap_or(0);
                let rem = side_occ.remaining_tiers.saturating_sub(extra);
                let space_bonus = if settings.prefer_less_crowded_view {
                    if rem > 0 { (rem as i32) * 15 + (side_occ.clearance_mm.min(40.0) as i32) } else { -100 }
                } else {
                    if rem > 0 { 5 } else { -20 }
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
        let Some((view, side)) = occupancy.pick_best_view_and_side(candidates, settings, &extra_used) else {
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

fn adjacent_planar_faces(body: &Body, adj: &BTreeMap<Ix, BTreeSet<Ix>>, face_ix: Ix) -> Vec<(Ix, Vec3)> {
    let Some(neighbors) = adj.get(&face_ix) else { return Vec::new() };
    let mut out = Vec::new();
    for &n in neighbors {
        if let Surface::Plane(plane) = body.faces()[n as usize].surface {
            out.push((n, plane.normal));
        }
    }
    out
}

fn build_flange_info(
    body: &Body,
    face_ix: Ix,
    bend_axis: Vec3,
    bend_origin: Vec3,
    outer_r: f64,
    inner_r: f64,
    mode: BendFlangeDimMode,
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

    // Add outer bend radius for Outer envelope mode (or inner radius for Inner mode).
    let rad_add = match mode {
        BendFlangeDimMode::Outer => outer_r,
        BendFlangeDimMode::Inner => inner_r,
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
            planes.push((area, fi as Ix, p.normal, p.origin));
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

fn find_thickness_face_pair(body: &Body, thickness: f64) -> Option<[TopoId; 2]> {
    let mut planes: Vec<(f64, Ix, Vec3, Vec3)> = Vec::new();
    for (fi, face) in body.faces().iter().enumerate() {
        let Surface::Plane(p) = face.surface else { continue };
        planes.push((body.face_area(fi as Ix).abs(), fi as Ix, p.normal, p.origin));
    }
    planes.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| body.faces()[a.1 as usize].id.cmp(&body.faces()[b.1 as usize].id)));
    for i in 0..planes.len() {
        let (_, fi, ni, oi) = planes[i];
        for &(_, fj, nj, oj) in &planes[i + 1..] {
            if ni.dot(nj) <= -0.999 && ((oi - oj).dot(ni).abs() - thickness).abs() <= 0.05 {
                let mut pair = [body.faces()[fi as usize].id, body.faces()[fj as usize].id];
                pair.sort();
                return Some(pair);
            }
        }
    }
    None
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
}
