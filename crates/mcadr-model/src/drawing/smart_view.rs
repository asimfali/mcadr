//! Deterministic auto-placement solver for Smart View (`Space` cycling).
//!
//! Resolves collision-free candidate positions inside `page.view_area` using ESKD format anchor
//! priorities for base views and first-angle projection sides for derived views.

use std::collections::BTreeSet;

use mcadr_drawing::pdf::Geometry;
use mcadr_drawing::sheet::{Orientation, SheetRect, SheetSpec, StandardTemplate};

use super::{DimensionView, DrawingPage, ProjectionSide};

/// Minimum distance in paper millimetres used to deduplicate candidate origins.
const DEDUP_DIST_MM: f64 = 2.0;

/// Grid columns and rows used for deterministic free-slot fallback cycling.
const GRID_COLS: usize = 5;
const GRID_ROWS: usize = 4;

/// A candidate view placement returned by the Smart View auto-placement solver.
#[derive(Clone, Debug, PartialEq)]
pub struct PlacementCandidate {
    /// Bottom-left origin of the view bounding box in sheet millimetres.
    pub origin: [f64; 2],
    /// Center of the view bounding box in sheet millimetres.
    pub center: [f64; 2],
    /// First-angle projection side relative to the parent view, when applicable.
    pub side: Option<ProjectionSide>,
    /// Short deterministic label describing the candidate slot.
    pub label: String,
}

/// Returns the axis-aligned bounding rectangle of `key` on `page` in sheet millimetres.
///
/// Prefers rendered contour bounds from `page.dimensions.contour_views`, falling back to
/// `page.targets` paired with the matching view's `origin`.
pub fn view_rect_on_page(page: &DrawingPage, key: DimensionView) -> Option<SheetRect> {
    if let Some((_, range)) = page.dimensions.contour_views.iter().find(|(view, _)| *view == key) {
        let mut lo = [f64::INFINITY; 2];
        let mut hi = [f64::NEG_INFINITY; 2];
        for (stroke, _) in &page.dimensions.contours[range.clone()] {
            expand_stroke_bounds(stroke.geometry, &mut lo, &mut hi);
        }
        if lo[0].is_finite() && lo[1].is_finite() && hi[0] > lo[0] && hi[1] > lo[1] {
            return Some(SheetRect { x: lo[0], y: lo[1], w: hi[0] - lo[0], h: hi[1] - lo[1] });
        }
    }

    let view = page.views.iter().find(|v| v.key() == key)?;
    let target = page.targets.get(&key)?;
    let [w, h] = target.size;
    if w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0 { Some(SheetRect { x: view.origin[0], y: view.origin[1], w, h }) } else { None }
}

/// Collects bounding rectangles of all obstacles on `page` in deterministic order.
///
/// Includes existing views (except `exclude_view`), `reserved_rects` (title block and stamps),
/// and `bend_table_rect` when present.
pub fn sheet_obstacles(page: &DrawingPage, exclude_view: Option<DimensionView>) -> Vec<SheetRect> {
    let (mut views, reserved) = collect_obstacles(page, exclude_view);
    views.extend(reserved);
    views
}

/// Computes ordered, collision-free candidate placements for a new base view on `page`.
///
/// Evaluates ESKD format anchors first, then appends deterministic free-grid slots inside
/// `page.view_area`. Always returns at least one candidate even when the sheet is packed.
pub fn base_view_candidates(page: &DrawingPage, spec: &SheetSpec, template: &StandardTemplate, view_size_mm: [f64; 2]) -> Vec<PlacementCandidate> {
    let size = sanitize_size(view_size_mm);
    let area = page.view_area;
    let orientation =
        spec.orientation.or_else(|| template.formats.get(&spec.format).map(|fmt| fmt.default_orientation)).unwrap_or(Orientation::Portrait);
    let gap = template.smart_view.auto_place_gap_mm.max(template.view_gap_mm);
    let anchors = template.smart_view.anchors_for(&spec.format, orientation, area);

    let (view_rects, reserved_rects) = collect_obstacles(page, None);
    let mut inflated: Vec<SheetRect> = Vec::with_capacity(view_rects.len() + reserved_rects.len());
    for rect in view_rects {
        inflated.push(inflate_rect(rect, gap));
    }
    for rect in reserved_rects {
        inflated.push(inflate_rect(rect, gap * 0.5));
    }

    let mut candidates = Vec::new();
    for (idx, &[cx, cy]) in anchors.iter().enumerate() {
        let origin = clamp_origin([cx - size[0] * 0.5, cy - size[1] * 0.5], size, area);
        let rect = rect_from_origin(origin, size);
        if !overlaps_any(rect, &inflated) {
            push_candidate(&mut candidates, origin, size, None, format!("anchor {}", idx + 1));
        }
    }

    // Append deterministic top-to-bottom, left-to-right free grid slots for additional Space cycling.
    for row in 0..GRID_ROWS {
        let ry = 1.0 - (row as f64 + 0.5) / GRID_ROWS as f64;
        let cy = area.y + area.h * ry;
        for col in 0..GRID_COLS {
            let rx = (col as f64 + 0.5) / GRID_COLS as f64;
            let cx = area.x + area.w * rx;
            let origin = clamp_origin([cx - size[0] * 0.5, cy - size[1] * 0.5], size, area);
            let rect = rect_from_origin(origin, size);
            if !overlaps_any(rect, &inflated) {
                push_candidate(&mut candidates, origin, size, None, format!("grid {},{}", row + 1, col + 1));
            }
        }
    }

    if candidates.is_empty() {
        let fallback_center = anchors.first().copied().unwrap_or([area.x + area.w * 0.5, area.y + area.h * 0.5]);
        let origin = clamp_origin([fallback_center[0] - size[0] * 0.5, fallback_center[1] - size[1] * 0.5], size, area);
        push_candidate(&mut candidates, origin, size, None, "anchor 1".to_owned());
    }

    candidates
}

/// Computes ordered, collision-free candidate placements for a view derived from `parent_key`.
///
/// Evaluates the four ESKD projection sides in exact order: `Right`, `Below`, `Above`, `Left`.
/// When `!align_projection` (details, sections, local, auxiliary, isometric views), also appends
/// deterministic free slots inside `page.view_area` sorted by distance to the parent center.
pub fn derived_view_candidates(
    page: &DrawingPage,
    template: &StandardTemplate,
    parent_key: DimensionView,
    view_size_mm: [f64; 2],
    align_projection: bool,
) -> Vec<PlacementCandidate> {
    let size = sanitize_size(view_size_mm);
    let area = page.view_area;
    let gap = template.smart_view.auto_place_gap_mm.max(template.view_gap_mm);
    let parent_rect = view_rect_on_page(page, parent_key).unwrap_or(SheetRect { x: area.x + area.w * 0.5, y: area.y + area.h * 0.5, w: 0.0, h: 0.0 });
    let parent_cx = parent_rect.x + parent_rect.w * 0.5;
    let parent_cy = parent_rect.y + parent_rect.h * 0.5;

    let (view_rects, reserved_rects) = collect_obstacles(page, Some(parent_key));
    let mut inflated: Vec<SheetRect> = Vec::with_capacity(view_rects.len() + reserved_rects.len());
    for rect in view_rects.into_iter().chain(reserved_rects) {
        inflated.push(inflate_rect(rect, gap * 0.5));
    }

    let side_specs: [(ProjectionSide, [f64; 2], &'static str); 4] = [
        (ProjectionSide::Right, [parent_rect.x + parent_rect.w + gap, parent_cy - size[1] * 0.5], "right"),
        (ProjectionSide::Below, [parent_cx - size[0] * 0.5, parent_rect.y - gap - size[1]], "below"),
        (ProjectionSide::Above, [parent_cx - size[0] * 0.5, parent_rect.y + parent_rect.h + gap], "above"),
        (ProjectionSide::Left, [parent_rect.x - gap - size[0], parent_cy - size[1] * 0.5], "left"),
    ];

    let mut candidates = Vec::new();
    for (side, origin, label) in side_specs {
        let rect = rect_from_origin(origin, size);
        if rect_inside(rect, area) && !overlaps_any(rect, &inflated) {
            push_candidate(&mut candidates, origin, size, Some(side), label.to_owned());
        }
    }

    if !align_projection {
        let parent_obstacle = inflate_rect(parent_rect, gap * 0.5);
        let mut free_slots: Vec<(f64, usize, usize, [f64; 2])> = Vec::new();
        for row in 0..GRID_ROWS {
            let ry = 1.0 - (row as f64 + 0.5) / GRID_ROWS as f64;
            let cy = area.y + area.h * ry;
            for col in 0..GRID_COLS {
                let rx = (col as f64 + 0.5) / GRID_COLS as f64;
                let cx = area.x + area.w * rx;
                let origin = clamp_origin([cx - size[0] * 0.5, cy - size[1] * 0.5], size, area);
                let rect = rect_from_origin(origin, size);
                if !overlaps_any(rect, &inflated) && !rects_overlap(rect, parent_obstacle) {
                    let center_x = origin[0] + size[0] * 0.5;
                    let center_y = origin[1] + size[1] * 0.5;
                    let dist_sq = (center_x - parent_cx).powi(2) + (center_y - parent_cy).powi(2);
                    free_slots.push((dist_sq, row, col, origin));
                }
            }
        }
        free_slots.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)).then_with(|| a.2.cmp(&b.2)));
        for (_, row, col, origin) in free_slots {
            push_candidate(&mut candidates, origin, size, None, format!("free {},{}", row + 1, col + 1));
        }
    }

    if candidates.is_empty() {
        for (side, origin, label) in side_specs {
            let clamped = clamp_origin(origin, size, area);
            push_candidate(&mut candidates, clamped, size, Some(side), label.to_owned());
        }
    }

    candidates
}

fn collect_obstacles(page: &DrawingPage, exclude_view: Option<DimensionView>) -> (Vec<SheetRect>, Vec<SheetRect>) {
    let mut views = Vec::new();
    let mut seen = BTreeSet::new();

    for (key, _) in &page.dimensions.contour_views {
        if exclude_view == Some(*key) || !seen.insert(*key) {
            continue;
        }
        if let Some(rect) = view_rect_on_page(page, *key) {
            views.push(rect);
        }
    }

    for view in &page.views {
        let key = view.key();
        if exclude_view == Some(key) || !seen.insert(key) {
            continue;
        }
        if let Some(rect) = view_rect_on_page(page, key) {
            views.push(rect);
        }
    }

    let mut reserved = page.dimensions.reserved_rects.clone();
    if let Some([x, y, w, h]) = page.bend_table_rect {
        reserved.push(SheetRect { x, y, w, h });
    }
    (views, reserved)
}

fn sanitize_size(size: [f64; 2]) -> [f64; 2] {
    [if size[0].is_finite() { size[0].max(0.0) } else { 0.0 }, if size[1].is_finite() { size[1].max(0.0) } else { 0.0 }]
}

fn clamp_origin(origin: [f64; 2], size: [f64; 2], area: SheetRect) -> [f64; 2] {
    let max_x = (area.x + area.w - size[0]).max(area.x);
    let max_y = (area.y + area.h - size[1]).max(area.y);
    [origin[0].clamp(area.x, max_x), origin[1].clamp(area.y, max_y)]
}

fn rect_from_origin(origin: [f64; 2], size: [f64; 2]) -> SheetRect {
    SheetRect { x: origin[0], y: origin[1], w: size[0], h: size[1] }
}

fn inflate_rect(r: SheetRect, margin: f64) -> SheetRect {
    SheetRect { x: r.x - margin, y: r.y - margin, w: r.w + 2.0 * margin, h: r.h + 2.0 * margin }
}

fn rects_overlap(a: SheetRect, b: SheetRect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

fn overlaps_any(rect: SheetRect, obstacles: &[SheetRect]) -> bool {
    obstacles.iter().any(|&obs| rects_overlap(rect, obs))
}

fn rect_inside(inner: SheetRect, outer: SheetRect) -> bool {
    inner.x >= outer.x - 0.5
        && inner.y >= outer.y - 0.5
        && inner.x + inner.w <= outer.x + outer.w + 0.5
        && inner.y + inner.h <= outer.y + outer.h + 0.5
}

fn push_candidate(out: &mut Vec<PlacementCandidate>, origin: [f64; 2], size: [f64; 2], side: Option<ProjectionSide>, label: String) {
    if out.iter().any(|c| libm::hypot(c.origin[0] - origin[0], c.origin[1] - origin[1]) < DEDUP_DIST_MM) {
        return;
    }
    let center = [origin[0] + size[0] * 0.5, origin[1] + size[1] * 0.5];
    out.push(PlacementCandidate { origin, center, side, label });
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::Arc;

    use mcadr_drawing::font::FontStore;
    use mcadr_drawing::pdf::Stroke;
    use mcadr_drawing::sheet::{DrawingElement, Orientation, SheetRect, SheetSpec, layout_sheet};

    use super::*;
    use crate::drawing::{DimensionLayers, DrawingPage, load_standard, view_text_style};

    fn repo_fonts() -> FontStore {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap().to_path_buf();
        FontStore::load_dirs(&[root.join("fonts")]).unwrap()
    }

    fn make_test_page(format: &str, orientation: Orientation, area: SheetRect) -> (DrawingPage, SheetSpec, StandardTemplate) {
        let template = load_standard("ESKD", None).unwrap();
        let fonts = repo_fonts();
        let spec = SheetSpec { format: format.into(), orientation: Some(orientation), title_block: None, gap_mm: None, properties: BTreeMap::new() };
        let sheet = layout_sheet(&template, &spec, &BTreeMap::new(), &fonts, 0.0).unwrap();
        let label_style = view_text_style(&template);
        let label_margin = 2.0 * label_style.height_mm;
        let label_face = fonts.resolve_style(&label_style).ok().cloned();
        let page = DrawingPage {
            targets: BTreeMap::new(),
            body_name: None,
            lost_supports: BTreeMap::new(),
            views: Vec::new(),
            centers: template.formats.get(&spec.format).and_then(|fmt| fmt.centers(spec.orientation)),
            view_area: area,
            projections: Vec::new(),
            sections: BTreeMap::new(),
            section_marks: BTreeMap::new(),
            detail_callouts: BTreeMap::new(),
            view_labels: BTreeMap::new(),
            view_arrows: BTreeMap::new(),
            dimension_labels: BTreeMap::new(),
            section_break_cells: BTreeMap::new(),
            unbroken_targets: BTreeMap::new(),
            local_section_hatches: Vec::new(),
            local_section_previews: BTreeMap::new(),
            label_margin,
            label_style,
            label_face,
            source_body: None,
            work_planes: BTreeMap::new(),
            can_fill_table: false,
            standard_name: template.name.clone(),
            available_standards: Arc::default(),
            standard_changes: Ok(Vec::new()),
            standard_tables: Arc::default(),
            linked_table: None,
            table_rows: Vec::new(),
            has_flat_view: false,
            bend_table_shown: false,
            bend_table_override: None,
            bend_table_rect: None,
            bend_callouts: Vec::new(),
            bend_table_rows: Vec::new(),
            bend_total_count: 0,
            hole_table_shown: false,
            hole_table_rect: None,
            hole_table_view: None,
            hole_table_mode: None,
            hole_table_rows: Vec::new(),
            hole_callouts: Vec::new(),
            hole_table_datum_lost: false,
            hole_table_config: None,
            overall_roughness: None,
            overall_roughness_exception: None,
            overall_roughness_rect: None,
            overall_roughness_placement: None,
            hole_roughness: BTreeMap::new(),
            general_tolerance: None,
            tolerance_table_config: None,
            tolerance_table_shown: false,
            tolerance_table_rect: None,
            tolerance_table_rows: Vec::new(),
            tolerance_zone_boundaries: Vec::new(),
            tolerance_notes: Vec::new(),
            general_tolerance_rect: None,
            tolerance_note_rects: BTreeMap::new(),
            roughness_marks: Vec::new(),
            hatch: template.hatch,
            section_mark: template.section_mark.clone(),
            thick_line_mm: template.strokes_mm.thick,
            next_section_letter: "А".into(),
            dimensions: DimensionLayers::default(),
            name: format!("test_{format}"),
            sheet,
            strokes: Vec::new(),
            unfold: None,
            sources: Vec::new(),
            dimension_views: BTreeMap::new(),
            view_frames: BTreeMap::new(),
            unresolved_dimensions: Vec::new(),
            technical_requirements: Vec::new(),
            all_dimensions_reference: false,
            reference_dim: Default::default(),
            muted_normcontrol_issues: Default::default(),
            tech_req_rects: Vec::new(),
            title_block_rect: None,
            title_block_template: None,
            title_block_overrides: BTreeMap::new(),
            title_block_properties: BTreeMap::new(),
            title_block_model_source: None,
            dimensioned_arcs: BTreeSet::new(),
        };
        (page, spec, template)
    }

    fn push_contour_rect(page: &mut DrawingPage, key: DimensionView, rect: SheetRect) {
        let start = page.dimensions.contours.len();
        let x0 = rect.x;
        let y0 = rect.y;
        let x1 = rect.x + rect.w;
        let y1 = rect.y + rect.h;
        let stroke = |from, to| {
            (
                Stroke {
                    element: DrawingElement::Contour,
                    geometry: Geometry::Line { from, to },
                    width_mm: 0.5,
                    dash_mm: &[],
                    dash_phase_mm: 0.0,
                    round_caps: false,
                },
                None,
            )
        };
        page.dimensions.contours.push(stroke([x0, y0], [x1, y0]));
        page.dimensions.contours.push(stroke([x1, y0], [x1, y1]));
        page.dimensions.contours.push(stroke([x1, y1], [x0, y1]));
        page.dimensions.contours.push(stroke([x0, y1], [x0, y0]));
        page.dimensions.contour_views.push((key, start..page.dimensions.contours.len()));
    }

    #[test]
    fn base_view_starts_at_first_eskd_anchor_on_empty_sheets() {
        let cases = [
            ("A4", Orientation::Portrait, SheetRect { x: 20.0, y: 5.0, w: 185.0, h: 287.0 }),
            ("A3", Orientation::Landscape, SheetRect { x: 20.0, y: 5.0, w: 395.0, h: 287.0 }),
        ];
        let size = [40.0, 30.0];
        for (format, orientation, area) in cases {
            let (page, spec, template) = make_test_page(format, orientation, area);
            let anchors = template.smart_view.anchors_for(format, orientation, area);
            let candidates = base_view_candidates(&page, &spec, &template, size);
            assert!(candidates.len() >= anchors.len(), "expected anchors plus free slots for {format}");
            assert_eq!(candidates[0].label, "anchor 1");
            assert_eq!(candidates[0].side, None);
            assert!((candidates[0].center[0] - anchors[0][0]).abs() < 1e-6);
            assert!((candidates[0].center[1] - anchors[0][1]).abs() < 1e-6);
            assert_eq!(candidates[1].label, "anchor 2");
        }
    }

    #[test]
    fn base_view_skips_occupied_first_anchor() {
        let area = SheetRect { x: 20.0, y: 5.0, w: 185.0, h: 287.0 };
        let (mut page, spec, template) = make_test_page("A4", Orientation::Portrait, area);
        let anchors = template.smart_view.anchors_for("A4", Orientation::Portrait, area);
        let first = anchors[0];
        push_contour_rect(&mut page, DimensionView::Front, SheetRect { x: first[0] - 20.0, y: first[1] - 15.0, w: 40.0, h: 30.0 });

        let candidates = base_view_candidates(&page, &spec, &template, [40.0, 30.0]);
        assert!(!candidates.is_empty());
        assert_ne!(candidates[0].label, "anchor 1");
        // With a 40x30 view and 15 mm ESKD gap, anchors 2 and 3 fall inside anchor 1's clearance zone.
        assert_eq!(candidates[0].label, "anchor 4");
    }

    #[test]
    fn derived_view_aligned_orders_sides_and_skips_blocked() {
        let area = SheetRect { x: 20.0, y: 5.0, w: 395.0, h: 287.0 };
        let (mut page, _, template) = make_test_page("A3", Orientation::Landscape, area);
        let parent = SheetRect { x: 160.0, y: 120.0, w: 60.0, h: 40.0 };
        push_contour_rect(&mut page, DimensionView::Front, parent);

        let all_sides = derived_view_candidates(&page, &template, DimensionView::Front, [40.0, 40.0], true);
        let sides: Vec<ProjectionSide> = all_sides.iter().filter_map(|c| c.side).collect();
        assert_eq!(sides, vec![ProjectionSide::Right, ProjectionSide::Below, ProjectionSide::Above, ProjectionSide::Left]);

        // Block the Right side with another view and Below with a reserved rect (e.g. title block).
        push_contour_rect(&mut page, DimensionView::Left, SheetRect { x: 230.0, y: 120.0, w: 50.0, h: 40.0 });
        page.dimensions.reserved_rects.push(SheetRect { x: 150.0, y: 50.0, w: 80.0, h: 60.0 });

        let filtered = derived_view_candidates(&page, &template, DimensionView::Front, [40.0, 40.0], true);
        let filtered_sides: Vec<ProjectionSide> = filtered.iter().filter_map(|c| c.side).collect();
        assert_eq!(filtered_sides, vec![ProjectionSide::Above, ProjectionSide::Left]);
    }

    #[test]
    fn derived_view_unaligned_appends_free_slots() {
        let area = SheetRect { x: 20.0, y: 5.0, w: 395.0, h: 287.0 };
        let (mut page, _, template) = make_test_page("A3", Orientation::Landscape, area);
        push_contour_rect(&mut page, DimensionView::Front, SheetRect { x: 160.0, y: 120.0, w: 60.0, h: 40.0 });

        let candidates = derived_view_candidates(&page, &template, DimensionView::Front, [40.0, 40.0], false);
        assert!(candidates.len() > 4, "expected free slots appended after projection sides");
        assert_eq!(candidates[0].side, Some(ProjectionSide::Right));
        assert_eq!(candidates[1].side, Some(ProjectionSide::Below));
        assert_eq!(candidates[2].side, Some(ProjectionSide::Above));
        assert_eq!(candidates[3].side, Some(ProjectionSide::Left));
        assert!(candidates[4..].iter().all(|c| c.side.is_none()));
    }

    #[test]
    fn candidates_are_deterministic_and_include_bend_table_obstacle() {
        let area = SheetRect { x: 20.0, y: 5.0, w: 395.0, h: 287.0 };
        let (mut page, spec, template) = make_test_page("A3", Orientation::Landscape, area);
        push_contour_rect(&mut page, DimensionView::Front, SheetRect { x: 100.0, y: 150.0, w: 60.0, h: 40.0 });
        page.bend_table_rect = Some([220.0, 100.0, 100.0, 60.0]);

        let obstacles = sheet_obstacles(&page, None);
        assert!(obstacles.contains(&SheetRect { x: 220.0, y: 100.0, w: 100.0, h: 60.0 }));
        let without_front = sheet_obstacles(&page, Some(DimensionView::Front));
        assert_eq!(without_front.len() + 1, obstacles.len());

        let base_a = base_view_candidates(&page, &spec, &template, [40.0, 30.0]);
        let base_b = base_view_candidates(&page, &spec, &template, [40.0, 30.0]);
        assert_eq!(base_a, base_b);

        let derived_a = derived_view_candidates(&page, &template, DimensionView::Front, [40.0, 30.0], false);
        let derived_b = derived_view_candidates(&page, &template, DimensionView::Front, [40.0, 30.0], false);
        assert_eq!(derived_a, derived_b);
    }
}
