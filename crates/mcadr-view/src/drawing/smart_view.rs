//! Context-aware Smart View tool (`A`) for rapid drawing layout.
//!
//! Automatically switches behavior based on selection, pointer position, and picked points:
//! - Empty sheet or no selected view → Base view placement (`Tab` orientation, `Space` ESKD anchors).
//! - Selected view, cursor outside → Derived view (`Tab` Projected / Auxiliary / Isometric, `Space` slots).
//! - Selected view, inclined edge → Auxiliary view perpendicular to the edge.
//! - Selected view, 2 points inside → `Detail` (default) → `DetailSection` → `Local` → `Section` → `Crop` → `PartBreak`
//!   (order and default configured via `SmartViewSettings`).
//! - Selected view, 3+ points inside → `LocalSection` (closing click) or `ComplexSection`.

use std::path::Path;

use egui::{Align2, Color32, CornerRadius, FontId, Painter, Pos2, Rect, Stroke, Vec2};
use mcadr_drawing::sheet::{Orientation, SheetSpec, SmartViewInsideMode, SmartViewSettings, StandardTemplate};
use mcadr_model::drawing::dimensions::DimensionView;
use mcadr_model::drawing::{
    AuxiliaryView, BreakAxis, BreakLineStyle, ComplexSection, ComplexSectionPath, CropSide, DetailView, DrawingPage, DrawingView as ModelView,
    HalfSectionSide, LocalBoundary, LocalSection, LocalSectionDepth, LocalView, PartBreak, PlacementCandidate, ProjectionDirection, ProjectionSide,
    SectionKind, SectionSupports, SectionView, ViewBreak, ViewSource, base_view_candidates, derived_view_candidates,
};

use super::SELECTED;
use super::placement::{next_instance, preview_stroke};
use super::view_tools::{
    ComplexKind, ToolCommit, crop_cut_segment, direction_from_edge, format_scale_badge, local_view_fits, paint_complex_section_path,
    paint_detail_callout_on_parent, paint_edge_normal_arrow, paint_local_boundary_on_parent, paint_local_section_polygon, paint_part_break_preview,
    perp_unit, point_to_segment_distance, preview_section_fill, rect_fits_sheet,
};
use crate::i18n::I18n;
use crate::icons;

/// Maximum distance in sheet mm from a segment for inclined-edge hover/click detection.
const INCLINED_EDGE_PICK_MM: f64 = 5.0;

/// Minimum segment length in sheet mm to consider as an inclined edge target.
const INCLINED_EDGE_MIN_LEN_MM: f64 = 1.0;

/// Angular margin in degrees from horizontal/vertical axes for inclined edge classification.
const INCLINED_EDGE_TOL_DEG: f64 = 3.0;

/// Closing snap distance in sheet mm for `LocalSection` polygon detection.
const LOCAL_SECTION_CLOSE_MM: f64 = 6.0;

/// Default estimated size (sheet mm) when no rendered projection bbox is available yet.
const DEFAULT_BASE_SIZE_MM: [f64; 2] = [50.0, 40.0];

/// Default estimated size (sheet mm) for derived view auto-placement fallback.
const DEFAULT_DERIVED_SIZE_MM: [f64; 2] = [44.0, 36.0];

/// Derived-view mode when the cursor is outside the selected parent view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum OutsideMode {
    #[default]
    Projected,
    Auxiliary,
    Isometric,
}

impl OutsideMode {
    fn next(self) -> Self {
        match self {
            Self::Projected => Self::Auxiliary,
            Self::Auxiliary => Self::Isometric,
            Self::Isometric => Self::Projected,
        }
    }

    fn label(self, lang: &I18n) -> &str {
        match self {
            Self::Projected => lang.t("drawing-smart-view-projected", "Projected"),
            Self::Auxiliary => lang.t("drawing-smart-view-auxiliary", "Auxiliary"),
            Self::Isometric => lang.t("drawing-smart-view-isometric", "Isometric"),
        }
    }
}

/// Deterministic unit isometric projection direction (front-right-top).
pub(crate) fn isometric_direction() -> ProjectionDirection {
    let inv_s2 = 1.0 / libm::sqrt(2.0);
    let inv_s3 = 1.0 / libm::sqrt(3.0);
    ProjectionDirection::Inclined { x_axis: [inv_s2, -inv_s2, 0.0], normal: [inv_s3, inv_s3, inv_s3] }
}

/// Base view orientation cycle triggered by `Tab` in base-view mode.
fn base_orientations() -> [ProjectionDirection; 7] {
    [
        ProjectionDirection::Front,
        ProjectionDirection::Top,
        ProjectionDirection::Left,
        ProjectionDirection::Right,
        ProjectionDirection::Back,
        ProjectionDirection::Bottom,
        isometric_direction(),
    ]
}

fn base_direction_label(dir: ProjectionDirection, lang: &I18n) -> &str {
    match dir {
        ProjectionDirection::Front => lang.t("cube-front", "FRONT"),
        ProjectionDirection::Top => lang.t("cube-top", "TOP"),
        ProjectionDirection::Left => lang.t("cube-left", "LEFT"),
        ProjectionDirection::Right => lang.t("cube-right", "RIGHT"),
        ProjectionDirection::Back => lang.t("cube-back", "BACK"),
        ProjectionDirection::Bottom => lang.t("cube-bottom", "BOTTOM"),
        ProjectionDirection::Inclined { .. } => lang.t("drawing-smart-view-isometric", "Isometric"),
    }
}

fn inside_mode_label(mode: SmartViewInsideMode, lang: &I18n) -> &str {
    match mode {
        SmartViewInsideMode::Detail => lang.t("drawing-smart-view-detail", "Detail"),
        SmartViewInsideMode::DetailSection => lang.t("drawing-smart-view-detail-section", "Detail section"),
        SmartViewInsideMode::Local => lang.t("drawing-smart-view-local", "Local"),
        SmartViewInsideMode::Section => lang.t("drawing-smart-view-section", "Section"),
        SmartViewInsideMode::Crop => lang.t("drawing-smart-view-crop", "Crop"),
        SmartViewInsideMode::PartBreak => lang.t("drawing-smart-view-part-break", "Part break"),
    }
}

fn is_modifier_inside_mode(mode: SmartViewInsideMode) -> bool {
    matches!(mode, SmartViewInsideMode::Crop | SmartViewInsideMode::PartBreak)
}

/// Inputs passed to [`SmartViewTool::preview_and_interact`] for the active frame.
pub(crate) struct SmartViewFrame<'a> {
    pub(crate) page_index: usize,
    pub(crate) page: &'a DrawingPage,
    pub(crate) spec: &'a SheetSpec,
    pub(crate) template: &'a StandardTemplate,
    pub(crate) selected_view: Option<(usize, DimensionView)>,
    pub(crate) default_source: Option<&'a DefaultSourceInfo>,
    pub(crate) default_scale: Option<f64>,
    pub(crate) lang: &'a I18n,
    pub(crate) painter: &'a Painter,
    pub(crate) sheet_rect: Rect,
    pub(crate) hover_paper: Option<[f64; 2]>,
    pub(crate) click_paper: Option<[f64; 2]>,
    pub(crate) tab_pressed: bool,
    pub(crate) space_pressed: bool,
    pub(crate) enter_pressed: bool,
    pub(crate) dark_mode: bool,
}

/// Undoable edit emitted by Smart View, annotated with base-view source and parent tracking.
#[derive(Clone, Debug)]
pub(crate) struct SmartViewCommit {
    pub(crate) commit: ToolCommit,
    pub(crate) source: Option<ViewSource>,
    pub(crate) is_base: bool,
    pub(crate) parent: Option<DimensionView>,
}

/// Per-sheet cached configuration and resolved default source for Smart View.
#[derive(Clone, Debug)]
struct CachedSheetConfig {
    sheet_name: String,
    generation: u64,
    spec: SheetSpec,
    template: StandardTemplate,
}

/// Resolved default model source and optional 3D body bounds for empty-sheet auto-scaling.
#[derive(Clone, Debug)]
pub(crate) struct DefaultSourceInfo {
    pub(crate) source: ViewSource,
    pub(crate) body_bounds: Option<([f64; 3], [f64; 3])>,
}

/// Context-aware Smart View interactive state machine.
#[derive(Clone, Debug, Default)]
pub(crate) struct SmartViewTool {
    pub(crate) base_orient_idx: usize,
    pub(crate) outside_mode: OutsideMode,
    pub(crate) inside_mode_idx: usize,
    /// Picked points inside the selected parent view, in view-local model coordinates.
    pub(crate) inside_points: Vec<[f64; 2]>,
    /// True once a 3+ point inside polyline has closed back onto point 0 (`LocalSection`).
    pub(crate) closed_local_section: bool,
    /// Picked inclined edge on the selected parent view: `(p0, p1, outward_normal)` in paper mm.
    pub(crate) inclined_edge: Option<([f64; 2], [f64; 2], [f64; 2])>,
    /// Active auto-placement candidate index cycled by `Space`.
    pub(crate) space_idx: Option<usize>,
    /// Per-session override for fitting elongated base views by their short side with auto-break.
    /// `None` follows `template.smart_view.fit_short_side_with_break`.
    pub(crate) fit_short_side_override: Option<bool>,
    /// Per-session override for planned number of views on the sheet (1..=6) used by auto-scale.
    /// `None` follows `template.smart_view.planned_view_count`.
    pub(crate) planned_views_override: Option<u8>,
    /// True when the user explicitly selected an inside-view mode in the panel before picking point 1.
    pub(crate) prefer_inside_mode: bool,
    /// Cached resolved default `ViewSource` (and 3D bounds) for empty-sheet base view placement.
    cached_source: Option<(u64, Option<DefaultSourceInfo>)>,
    /// Cached active sheet spec and resolved `StandardTemplate`.
    cached_sheet: Option<CachedSheetConfig>,
    /// Tracks which sheet/view the tool last synced with for clean reset on selection change.
    synced_target: Option<(usize, DimensionView)>,
}

impl SmartViewTool {
    /// Steps back one level on `Esc`.
    ///
    /// Returns `true` when `Esc` was handled internally (tool stays active), or `false` when
    /// the tool should exit completely.
    pub(crate) fn step_back_or_exit(&mut self) -> bool {
        if !self.inside_points.is_empty() || self.inclined_edge.is_some() || self.closed_local_section || self.prefer_inside_mode {
            self.inside_points.clear();
            self.closed_local_section = false;
            self.inclined_edge = None;
            self.prefer_inside_mode = false;
            self.space_idx = None;
            return true;
        }
        if self.space_idx.is_some() {
            self.space_idx = None;
            return true;
        }
        false
    }

    /// Clears transient picking state after a successful commit while keeping mode defaults.
    pub(crate) fn reset_after_commit(&mut self) {
        self.inside_points.clear();
        self.closed_local_section = false;
        self.inclined_edge = None;
        self.prefer_inside_mode = false;
        self.inside_mode_idx = 0;
        self.space_idx = None;
    }

    /// Currently active base orientation (`Tab` cycle when placing a base view).
    pub(crate) fn active_base_direction(&self) -> ProjectionDirection {
        let orients = base_orientations();
        orients[self.base_orient_idx % orients.len()]
    }

    /// Currently active inside-view mode according to `settings.effective_cycle()`.
    pub(crate) fn active_inside_mode(&self, settings: &SmartViewSettings) -> SmartViewInsideMode {
        let cycle = settings.effective_cycle();
        cycle[self.inside_mode_idx % cycle.len()]
    }

    fn next_inside_mode(&self, settings: &SmartViewSettings) -> SmartViewInsideMode {
        let cycle = settings.effective_cycle();
        cycle[(self.inside_mode_idx + 1) % cycle.len()]
    }

    fn sync_target(&mut self, page_index: usize, view_key: Option<DimensionView>) {
        let next = view_key.map(|k| (page_index, k));
        if self.synced_target != next {
            self.synced_target = next;
            self.inside_points.clear();
            self.closed_local_section = false;
            self.inclined_edge = None;
            self.space_idx = None;
        }
    }

    fn cached_default_source(&self, generation: u64) -> Option<Option<&DefaultSourceInfo>> {
        self.cached_source.as_ref().filter(|(g, _)| *g == generation).map(|(_, s)| s.as_ref())
    }

    fn store_default_source(&mut self, generation: u64, source: Option<DefaultSourceInfo>) {
        self.cached_source = Some((generation, source));
    }

    fn cached_sheet_config(&self, sheet_name: &str, generation: u64) -> Option<(&SheetSpec, &StandardTemplate)> {
        self.cached_sheet.as_ref().filter(|c| c.sheet_name == sheet_name && c.generation == generation).map(|c| (&c.spec, &c.template))
    }

    fn store_sheet_config(&mut self, sheet_name: String, generation: u64, spec: SheetSpec, template: StandardTemplate) {
        self.cached_sheet = Some(CachedSheetConfig { sheet_name, generation, spec, template });
    }

    /// Runs one interactive frame of Smart View using cached sheet config and default source.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn interact_with_cache(
        &mut self,
        page_index: usize,
        page: &DrawingPage,
        generation: u64,
        selected_view: Option<(usize, DimensionView)>,
        default_scale: Option<f64>,
        lang: &I18n,
        painter: &Painter,
        sheet_rect: Rect,
        hover_paper: Option<[f64; 2]>,
        click_paper: Option<[f64; 2]>,
        tab_pressed: bool,
        space_pressed: bool,
        enter_pressed: bool,
        dark_mode: bool,
        point: impl Fn([f64; 2]) -> Pos2,
    ) -> Option<SmartViewCommit> {
        let (spec, template) = if let Some(cached) = self.cached_sheet.as_ref().filter(|c| c.sheet_name == page.name && c.generation == generation) {
            (cached.spec.clone(), cached.template.clone())
        } else {
            let tpl = mcadr_model::drawing::load_standard("ESKD", None).ok()?;
            let spec = SheetSpec {
                format: "A4".into(),
                orientation: Some(Orientation::Portrait),
                title_block: None,
                gap_mm: None,
                properties: std::collections::BTreeMap::new(),
            };
            (spec, tpl)
        };
        let default_source = self.cached_source.as_ref().filter(|(g, _)| *g == generation).and_then(|(_, s)| s.clone());
        let frame = SmartViewFrame {
            page_index,
            page,
            spec: &spec,
            template: &template,
            selected_view,
            default_source: default_source.as_ref(),
            default_scale,
            lang,
            painter,
            sheet_rect,
            hover_paper,
            click_paper,
            tab_pressed,
            space_pressed,
            enter_pressed,
            dark_mode,
        };
        self.preview_and_interact(frame, point)
    }

    /// Runs one interactive frame of Smart View on `frame.page`.
    pub(crate) fn preview_and_interact(&mut self, frame: SmartViewFrame<'_>, point: impl Fn([f64; 2]) -> Pos2) -> Option<SmartViewCommit> {
        let parent_view = frame
            .selected_view
            .filter(|(p, key)| *p == frame.page_index && *key != DimensionView::Flat)
            .and_then(|(_, key)| frame.page.views.iter().find(|v| v.key() == key));

        self.sync_target(frame.page_index, parent_view.map(ModelView::key));

        // Context 1: Empty sheet or no selected view → base view mode.
        let Some(parent) = parent_view else {
            return self.interact_base(&frame, &point);
        };

        // Context 4: One or more points already picked inside the selected view.
        if !self.inside_points.is_empty() {
            return self.interact_inside(&frame, parent, &point);
        }

        // Context 3: An inclined edge was already picked → auxiliary view perpendicular to edge.
        if let Some((ep0, ep1, n2d)) = self.inclined_edge {
            return self.interact_inclined_edge(&frame, parent, ep0, ep1, n2d, &point);
        }

        // Context 2: Selected view with no inside points and no picked inclined edge.
        self.interact_outside(&frame, parent, &point)
    }

    fn interact_base(&mut self, frame: &SmartViewFrame<'_>, point: &impl Fn([f64; 2]) -> Pos2) -> Option<SmartViewCommit> {
        let orients = base_orientations();
        if frame.tab_pressed {
            self.base_orient_idx = (self.base_orient_idx + 1) % orients.len();
            self.space_idx = None;
        }
        let dir = self.active_base_direction();
        let next_dir = orients[(self.base_orient_idx + 1) % orients.len()];
        let area = mcadr_drawing::sheet::view_area(frame.template, frame.spec, frame.page.sheet.frame);
        let fit_short_with_break = self.fit_short_side_override.unwrap_or(frame.template.smart_view.fit_short_side_with_break);
        let planned_views = self.planned_views_override.unwrap_or(frame.template.smart_view.planned_view_count);
        let plan = plan_base_view_placement(frame, area, dir, fit_short_with_break, planned_views);
        let scale = plan.scale;
        let est_size = plan.paper_size;
        let candidates = base_view_candidates(frame.page, frame.spec, frame.template, est_size);
        let active_candidate = self.cycle_space(frame.space_pressed, &candidates);

        let clamp_to_area = |raw: [f64; 2]| -> [f64; 2] {
            let max_x = (area.x + area.w - est_size[0]).max(area.x);
            let max_y = (area.y + area.h - est_size[1]).max(area.y);
            [raw[0].clamp(area.x, max_x), raw[1].clamp(area.y, max_y)]
        };

        let placement = active_candidate
            .map(|c| (clamp_to_area(c.candidate.origin), Some((c.index, candidates.len(), c.candidate.label.as_str()))))
            .or_else(|| frame.hover_paper.map(|p| (clamp_to_area([p[0] - est_size[0] * 0.5, p[1] - est_size[1] * 0.5]), None)))
            .or_else(|| frame.click_paper.map(|p| (clamp_to_area([p[0] - est_size[0] * 0.5, p[1] - est_size[1] * 0.5]), None)));

        let scale_tag = format_scale_ratio(scale);
        let break_suffix =
            if plan.breaks.is_empty() { String::new() } else { format!(" ({})", frame.lang.t("drawing-smart-view-auto-break-badge", "break")) };

        if let Some((origin, slot)) = placement {
            let valid = rect_fits_sheet(frame.page, origin, est_size);
            let title = format!(
                "{} ({}, {scale_tag}{break_suffix})",
                frame.lang.t("drawing-smart-view-base", "Base view"),
                base_direction_label(dir, frame.lang)
            );
            let badge = slot.map(|(i, n, _)| format!("{} {}/{n}", frame.lang.t("drawing-smart-view-slot", "Slot"), i + 1));
            paint_placement_box(frame.painter, origin, est_size, &title, badge.as_deref(), valid, point);
        }

        let hud = HudInfo {
            mode: format!(
                "{} · {} · {scale_tag}{break_suffix}",
                frame.lang.t("drawing-smart-view-base", "Base view"),
                base_direction_label(dir, frame.lang)
            ),
            next_mode: Some(base_direction_label(next_dir, frame.lang).to_owned()),
            slot: active_candidate.map(|c| (c.index + 1, candidates.len())),
            hint: frame.lang.t("drawing-smart-view-hint-keys", "Tab: mode • Space: slot • Enter/LMB: place • Esc: back/exit"),
        };
        paint_hud(frame.painter, frame.sheet_rect, &hud, frame.dark_mode);

        let commit_origin = if frame.enter_pressed {
            active_candidate.map(|c| clamp_to_area(c.candidate.origin))
        } else {
            frame.click_paper.map(|click| clamp_to_area([click[0] - est_size[0] * 0.5, click[1] - est_size[1] * 0.5]))
        };

        if let Some(origin) = commit_origin
            && let Some(source_info) = frame.default_source
            && let Some(id) = next_instance(frame.page.views.iter().filter_map(|v| v.id))
        {
            let view = ModelView {
                support: None,
                plane: None,
                parent: None,
                section: None,
                complex_section: None,
                auxiliary: None,
                local: None,
                detail: None,
                crop: None,
                local_sections: Vec::new(),
                breaks: plan.breaks,
                side: None,
                legacy_key: None,
                detached: false,
                id: Some(id),
                direction: dir,
                origin,
                scale,
                label_note: None,
                label_offset: None,
                arrow_offset: None,
            };
            return Some(SmartViewCommit {
                commit: ToolCommit::AddView { sheet: frame.page_index, view: Box::new(view) },
                source: Some(source_info.source.clone()),
                is_base: true,
                parent: None,
            });
        }
        None
    }

    fn interact_outside(&mut self, frame: &SmartViewFrame<'_>, parent: &ModelView, point: &impl Fn([f64; 2]) -> Pos2) -> Option<SmartViewCommit> {
        let parent_key = parent.key();
        let cursor = frame.click_paper.or(frame.hover_paper);
        let hovering_inside = frame.hover_paper.is_some_and(|p| inside_parent_local(frame.page, parent_key, p).is_some());

        // Check if cursor clicked inside (or near the edge of) the parent view bounding box.
        // When `prefer_inside_mode` is active, allow a 10 mm margin outside the tight contour so
        // detail circles on corners and section lines starting outside the contour work smoothly.
        if self.prefer_inside_mode
            && let Some(click) = frame.click_paper
            && let Some(local) = inside_parent_local_with_margin(frame.page, parent_key, click, 10.0)
        {
            self.inside_points.push(local);
            self.closed_local_section = false;
            self.space_idx = None;
            return None;
        }

        // Check inclined edge hover/click before treating click as inside-point or outside placement.
        if !self.prefer_inside_mode
            && let Some(pos) = cursor
            && let Some((ep0, ep1, n2d)) = find_inclined_edge(frame.page, parent, pos, INCLINED_EDGE_PICK_MM)
        {
            paint_edge_normal_arrow(frame.painter, ep0, ep1, n2d, point, SELECTED);
            let hud = HudInfo {
                mode: frame.lang.t("drawing-smart-view-inclined-edge", "Inclined edge → Auxiliary").to_owned(),
                next_mode: Some(self.outside_mode.next().label(frame.lang).to_owned()),
                slot: None,
                hint: frame.lang.t("drawing-smart-view-hint-keys", "Tab: mode • Space: slot • Enter/LMB: place • Esc: back/exit"),
            };
            paint_hud(frame.painter, frame.sheet_rect, &hud, frame.dark_mode);
            if frame.click_paper.is_some() {
                self.inclined_edge = Some((ep0, ep1, n2d));
                self.space_idx = None;
            }
            return None;
        }

        // Check if cursor clicked inside the parent view bounding box → enter Context 4 (inside points).
        if let Some(click) = frame.click_paper
            && let Some(local) = inside_parent_local(frame.page, parent_key, click)
        {
            self.inside_points.push(local);
            self.closed_local_section = false;
            self.space_idx = None;
            return None;
        }

        // When hovering inside the selected view (and not actively cycling `Space` slots) or after
        // explicitly choosing an inside mode in the panel, `Tab` cycles all inside-view modes
        // immediately before the first click, and HUD shows them!
        if self.prefer_inside_mode || (hovering_inside && self.space_idx.is_none() && !frame.space_pressed && !frame.enter_pressed) {
            let cycle = frame.template.smart_view.effective_cycle();
            if frame.tab_pressed && !cycle.is_empty() {
                self.inside_mode_idx = (self.inside_mode_idx + 1) % cycle.len();
            }
            let mode = self.active_inside_mode(&frame.template.smart_view);
            let next_mode = cycle[(self.inside_mode_idx + 1) % cycle.len()];
            let hud = HudInfo {
                mode: inside_mode_label(mode, frame.lang).to_owned(),
                next_mode: Some(inside_mode_label(next_mode, frame.lang).to_owned()),
                slot: None,
                hint: frame.lang.t("drawing-smart-view-hint-inside-start", "LMB inside view: 1st point • Tab: mode • Esc: back/exit"),
            };
            paint_hud(frame.painter, frame.sheet_rect, &hud, frame.dark_mode);
            return None;
        }

        if frame.tab_pressed {
            self.outside_mode = self.outside_mode.next();
            self.space_idx = None;
        }

        let align_projection = self.outside_mode == OutsideMode::Projected;
        let area = mcadr_drawing::sheet::view_area(frame.template, frame.spec, frame.page.sheet.frame);
        let fit_short_with_break = self.fit_short_side_override.unwrap_or(frame.template.smart_view.fit_short_side_with_break);
        let scale = frame.default_scale.unwrap_or(parent.scale).max(0.05);
        let parent_rect = mcadr_model::drawing::smart_view::view_rect_on_page(frame.page, parent_key).unwrap_or(mcadr_drawing::sheet::SheetRect {
            x: parent.origin[0],
            y: parent.origin[1],
            w: 40.0,
            h: 30.0,
        });
        let gap = frame.template.smart_view.auto_place_gap_mm.max(frame.template.view_gap_mm);

        // Determine the active projection side FIRST so size, direction, wireframe and auto-break
        // all match the exact side being previewed.
        let hover_side = cursor.map(|p| nearest_projection_side(frame.page, parent, p)).unwrap_or(ProjectionSide::Right);
        let seed_dir = derived_direction_for(parent, self.outside_mode, hover_side);
        let seed_max = available_space_on_side(area, parent_rect, hover_side, gap, align_projection);
        let (seed_size, _, _) = plan_derived_size_and_breaks(
            frame.page,
            parent,
            parent_rect,
            hover_side,
            align_projection,
            seed_dir,
            scale,
            seed_max,
            fit_short_with_break,
            frame.template,
        );

        let candidates = derived_view_candidates(frame.page, frame.template, parent_key, seed_size, align_projection);
        let active_candidate = self.cycle_space(frame.space_pressed, &candidates);

        let active_side = active_candidate.and_then(|c| c.candidate.side).unwrap_or(hover_side);
        let direction = derived_direction_for(parent, self.outside_mode, active_side);
        let side_max = available_space_on_side(area, parent_rect, active_side, gap, align_projection);
        let (est_size, breaks, inherited_break) = plan_derived_size_and_breaks(
            frame.page,
            parent,
            parent_rect,
            active_side,
            align_projection,
            direction,
            scale,
            side_max,
            fit_short_with_break,
            frame.template,
        );

        let align_origin = |raw_center: [f64; 2], side: ProjectionSide| -> [f64; 2] {
            let max_x = (area.x + area.w - est_size[0]).max(area.x);
            let max_y = (area.y + area.h - est_size[1]).max(area.y);
            if align_projection {
                // Strict orthogonal alignment to parent view's projection axis.
                let parent_cx = parent_rect.x + parent_rect.w * 0.5;
                let parent_cy = parent_rect.y + parent_rect.h * 0.5;
                match side {
                    ProjectionSide::Right => {
                        let min_x = (parent_rect.x + parent_rect.w + gap).min(max_x);
                        let x = (raw_center[0] - est_size[0] * 0.5).clamp(min_x, max_x);
                        let y = (parent_cy - est_size[1] * 0.5).clamp(area.y, max_y);
                        [x, y]
                    }
                    ProjectionSide::Left => {
                        let max_left_x = (parent_rect.x - gap - est_size[0]).max(area.x);
                        let x = (raw_center[0] - est_size[0] * 0.5).clamp(area.x, max_left_x);
                        let y = (parent_cy - est_size[1] * 0.5).clamp(area.y, max_y);
                        [x, y]
                    }
                    ProjectionSide::Below => {
                        let x = (parent_cx - est_size[0] * 0.5).clamp(area.x, max_x);
                        let max_below_y = (parent_rect.y - gap - est_size[1]).max(area.y);
                        let y = (raw_center[1] - est_size[1] * 0.5).clamp(area.y, max_below_y);
                        [x, y]
                    }
                    ProjectionSide::Above => {
                        let x = (parent_cx - est_size[0] * 0.5).clamp(area.x, max_x);
                        let min_above_y = (parent_rect.y + parent_rect.h + gap).min(max_y);
                        let y = (raw_center[1] - est_size[1] * 0.5).clamp(min_above_y, max_y);
                        [x, y]
                    }
                }
            } else {
                [(raw_center[0] - est_size[0] * 0.5).clamp(area.x, max_x), (raw_center[1] - est_size[1] * 0.5).clamp(area.y, max_y)]
            }
        };

        let placement = active_candidate
            .map(|c| {
                let s = c.candidate.side.unwrap_or(active_side);
                (align_origin(c.candidate.center, s), s, Some((c.index, candidates.len())))
            })
            .or_else(|| if hovering_inside { None } else { frame.hover_paper.map(|p| (align_origin(p, active_side), active_side, None)) });

        let dir_label = base_direction_label(direction, frame.lang);
        let has_any_break = !breaks.is_empty() || inherited_break;
        let break_suffix = if has_any_break { format!(" ({})", frame.lang.t("drawing-smart-view-auto-break-badge", "break")) } else { String::new() };
        let box_title = format!("{} · {dir_label}{break_suffix}", self.outside_mode.label(frame.lang));

        if let Some((origin, side, slot)) = placement {
            let valid = rect_fits_sheet(frame.page, origin, est_size);
            let badge = slot.map(|(i, n)| format!("{} {}/{n}", frame.lang.t("drawing-smart-view-slot", "Slot"), i + 1));
            paint_placement_box(frame.painter, origin, est_size, &box_title, badge.as_deref(), valid, point);

            // Paint live projected contour preview so the user sees exactly which view will appear.
            if !has_any_break && let Ok(proj) = frame.page.prepare_projection(direction) {
                let probe = ModelView {
                    support: None,
                    plane: None,
                    parent: Some(parent_key),
                    section: None,
                    complex_section: None,
                    auxiliary: None,
                    local: None,
                    detail: None,
                    crop: None,
                    local_sections: Vec::new(),
                    breaks: Vec::new(),
                    side: Some(side),
                    legacy_key: None,
                    detached: false,
                    id: Some(1),
                    direction,
                    origin,
                    scale,
                    label_note: None,
                    label_offset: None,
                    arrow_offset: None,
                };
                let wire_color =
                    if valid { Color32::from_rgba_unmultiplied(120, 195, 255, 190) } else { Color32::from_rgba_unmultiplied(235, 110, 110, 180) };
                let wire_stroke = Stroke::new(1.0, wire_color);
                for [a, b] in proj.view_lines(&probe) {
                    frame.painter.line_segment([point(a), point(b)], wire_stroke);
                }
                for (center, radius, start, sweep) in proj.view_arcs(&probe) {
                    let pts = super::arc_points(center, radius, start, sweep, point);
                    if pts.len() >= 2 {
                        frame.painter.add(egui::Shape::line(pts, wire_stroke));
                    }
                }
            }

            if align_projection && let Some(pc) = frame.page.view_center(parent) {
                let cc = [origin[0] + est_size[0] * 0.5, origin[1] + est_size[1] * 0.5];
                frame.painter.add(egui::Shape::dashed_line(&[point(pc), point(cc)], Stroke::new(1.0, SELECTED), 4.0, 3.0));
            }
        }

        let hud = HudInfo {
            mode: box_title,
            next_mode: Some(self.outside_mode.next().label(frame.lang).to_owned()),
            slot: active_candidate.map(|c| (c.index + 1, candidates.len())),
            hint: frame.lang.t("drawing-smart-view-hint-keys", "Tab: mode • Space: slot • Enter/LMB: place • Esc: back/exit"),
        };
        paint_hud(frame.painter, frame.sheet_rect, &hud, frame.dark_mode);

        let commit_target = if frame.enter_pressed {
            active_candidate.map(|c| {
                let s = c.candidate.side.unwrap_or(active_side);
                (align_origin(c.candidate.center, s), s)
            })
        } else if let Some(click) = frame.click_paper {
            let s = nearest_projection_side(frame.page, parent, click);
            Some((align_origin(click, s), s))
        } else {
            None
        };

        let (origin, side) = commit_target?;
        let next_id = next_instance(frame.page.views.iter().filter_map(|v| v.id))?;
        let letter = frame.page.next_section_letter.clone();
        let final_dir = derived_direction_for(parent, self.outside_mode, side);
        let final_max = available_space_on_side(area, parent_rect, side, gap, align_projection);
        let (_, final_breaks, _) = plan_derived_size_and_breaks(
            frame.page,
            parent,
            parent_rect,
            side,
            align_projection,
            final_dir,
            scale,
            final_max,
            fit_short_with_break,
            frame.template,
        );

        let view = match self.outside_mode {
            OutsideMode::Projected => ModelView {
                support: None,
                plane: None,
                parent: Some(parent_key),
                section: None,
                complex_section: None,
                auxiliary: None,
                local: None,
                detail: None,
                crop: None,
                local_sections: Vec::new(),
                breaks: final_breaks,
                side: Some(side),
                legacy_key: None,
                detached: false,
                id: Some(next_id),
                direction: final_dir,
                origin,
                scale,
                label_note: None,
                label_offset: None,
                arrow_offset: None,
            },
            OutsideMode::Auxiliary => ModelView {
                support: None,
                plane: None,
                parent: Some(parent_key),
                section: None,
                complex_section: None,
                auxiliary: Some(AuxiliaryView { letter: Some(letter), rotation_deg: 0.0 }),
                local: None,
                detail: None,
                crop: None,
                local_sections: Vec::new(),
                breaks: final_breaks,
                side: None,
                legacy_key: None,
                detached: true,
                id: Some(next_id),
                direction: final_dir,
                origin,
                scale,
                label_note: None,
                label_offset: None,
                arrow_offset: None,
            },
            OutsideMode::Isometric => ModelView {
                support: None,
                plane: None,
                parent: Some(parent_key),
                section: None,
                complex_section: None,
                auxiliary: Some(AuxiliaryView { letter: Some(letter), rotation_deg: 0.0 }),
                local: None,
                detail: None,
                crop: None,
                local_sections: Vec::new(),
                breaks: Vec::new(),
                side: None,
                legacy_key: None,
                detached: true,
                id: Some(next_id),
                direction: isometric_direction(),
                origin,
                scale,
                label_note: None,
                label_offset: None,
                arrow_offset: None,
            },
        };

        Some(SmartViewCommit {
            commit: ToolCommit::AddView { sheet: frame.page_index, view: Box::new(view) },
            source: None,
            is_base: false,
            parent: Some(parent_key),
        })
    }

    fn interact_inclined_edge(
        &mut self,
        frame: &SmartViewFrame<'_>,
        parent: &ModelView,
        ep0: [f64; 2],
        ep1: [f64; 2],
        n2d: [f64; 2],
        point: &impl Fn([f64; 2]) -> Pos2,
    ) -> Option<SmartViewCommit> {
        let parent_key = parent.key();
        if frame.tab_pressed {
            self.inclined_edge = None;
            self.outside_mode = self.outside_mode.next();
            self.space_idx = None;
            return None;
        }
        // Seamless transition into inside-view 2-point mode if user clicks inside the parent view.
        if let Some(click) = frame.click_paper
            && let Some(local) = inside_parent_local(frame.page, parent_key, click)
        {
            self.inclined_edge = None;
            self.inside_points.push(local);
            self.space_idx = None;
            return None;
        }

        paint_edge_normal_arrow(frame.painter, ep0, ep1, n2d, point, SELECTED);
        let est_size = DEFAULT_DERIVED_SIZE_MM;
        let candidates = derived_view_candidates(frame.page, frame.template, parent_key, est_size, false);
        let active_candidate = self.cycle_space(frame.space_pressed, &candidates);

        let placement = active_candidate
            .map(|c| (c.candidate.origin, Some((c.index, candidates.len()))))
            .or_else(|| frame.hover_paper.map(|p| ([p[0] - est_size[0] * 0.5, p[1] - est_size[1] * 0.5], None)));

        if let Some((origin, slot)) = placement {
            let valid = rect_fits_sheet(frame.page, origin, est_size);
            let badge = slot.map(|(i, n)| format!("{} {}/{n}", frame.lang.t("drawing-smart-view-slot", "Slot"), i + 1));
            paint_placement_box(
                frame.painter,
                origin,
                est_size,
                frame.lang.t("drawing-smart-view-auxiliary", "Auxiliary"),
                badge.as_deref(),
                valid,
                point,
            );
        }

        let hud = HudInfo {
            mode: frame.lang.t("drawing-smart-view-inclined-edge", "Inclined edge → Auxiliary").to_owned(),
            next_mode: Some(frame.lang.t("drawing-smart-view-projected", "Projected").to_owned()),
            slot: active_candidate.map(|c| (c.index + 1, candidates.len())),
            hint: frame.lang.t("drawing-smart-view-hint-keys", "Tab: mode • Space: slot • Enter/LMB: place • Esc: back/exit"),
        };
        paint_hud(frame.painter, frame.sheet_rect, &hud, frame.dark_mode);

        let commit_origin = if frame.enter_pressed {
            active_candidate.map(|c| c.candidate.origin)
        } else {
            frame.click_paper.map(|click| [click[0] - est_size[0] * 0.5, click[1] - est_size[1] * 0.5])
        };

        let origin = commit_origin?;
        let direction = direction_from_edge(parent, ep0, ep1, n2d)?;
        let next_id = next_instance(frame.page.views.iter().filter_map(|v| v.id))?;
        let scale = frame.default_scale.unwrap_or(parent.scale);
        let letter = frame.page.next_section_letter.clone();
        let view = ModelView {
            support: None,
            plane: None,
            parent: Some(parent_key),
            section: None,
            complex_section: None,
            auxiliary: Some(AuxiliaryView { letter: Some(letter), rotation_deg: 0.0 }),
            local: None,
            detail: None,
            crop: None,
            local_sections: Vec::new(),
            breaks: Vec::new(),
            side: None,
            legacy_key: None,
            detached: true,
            id: Some(next_id),
            direction,
            origin,
            scale,
            label_note: None,
            label_offset: None,
            arrow_offset: None,
        };
        Some(SmartViewCommit {
            commit: ToolCommit::AddView { sheet: frame.page_index, view: Box::new(view) },
            source: None,
            is_base: false,
            parent: Some(parent_key),
        })
    }

    fn interact_inside(&mut self, frame: &SmartViewFrame<'_>, parent: &ModelView, point: &impl Fn([f64; 2]) -> Pos2) -> Option<SmartViewCommit> {
        let settings = &frame.template.smart_view;
        let parent_key = parent.key();
        let cycle = settings.effective_cycle();
        if frame.tab_pressed && self.inside_points.len() <= 2 {
            self.inside_mode_idx = (self.inside_mode_idx + 1) % cycle.len();
            self.space_idx = None;
        }

        // 1st point picked — waiting for 2nd point (allow extending past the tight view bounds so
        // detail circles on corners and ESKD section cut lines work freely).
        if self.inside_points.len() == 1 {
            let p0 = self.inside_points[0];
            if let Some(click) = frame.click_paper
                && let Some(local) = frame.page.view_paper_to_local(parent_key, click)
            {
                self.inside_points.push(local);
                self.space_idx = None;
                return None;
            }
            let mode = self.active_inside_mode(settings);
            let next_mode = self.next_inside_mode(settings);
            if let Some(p0_paper) = frame.page.view_local_to_paper(parent_key, p0) {
                let sp = point(p0_paper);
                frame.painter.line_segment([sp - Vec2::new(6.0, 0.0), sp + Vec2::new(6.0, 0.0)], Stroke::new(1.5, SELECTED));
                frame.painter.line_segment([sp - Vec2::new(0.0, 6.0), sp + Vec2::new(0.0, 6.0)], Stroke::new(1.5, SELECTED));
                if let Some(hover) = frame.hover_paper
                    && let Some(local) = frame.page.view_paper_to_local(parent_key, hover)
                {
                    let r = paper_radius_to_model(frame.page, parent_key, parent.scale, p0, hover)
                        .unwrap_or_else(|| libm::hypot(local[0] - p0[0], local[1] - p0[1]).max(0.5));
                    match mode {
                        SmartViewInsideMode::Detail | SmartViewInsideMode::DetailSection => {
                            paint_detail_callout_on_parent(
                                frame.page,
                                parent_key,
                                parent.scale,
                                p0,
                                r,
                                None,
                                &frame.page.next_section_letter,
                                frame.painter,
                                point,
                                SELECTED,
                            );
                        }
                        SmartViewInsideMode::Local => {
                            paint_local_boundary_on_parent(frame.page, parent_key, p0, r, LocalBoundary::Wavy, frame.painter, point, SELECTED);
                        }
                        SmartViewInsideMode::Section => {
                            let arrow_dir = perp_unit(p0, local).unwrap_or([0.0, 1.0]);
                            paint_complex_section_path(
                                frame.page,
                                parent_key,
                                &[p0, local],
                                arrow_dir,
                                ComplexKind::Planar,
                                &frame.page.next_section_letter,
                                frame.painter,
                                point,
                                SELECTED,
                            );
                        }
                        SmartViewInsideMode::Crop | SmartViewInsideMode::PartBreak => {
                            if let Some(p1_paper) = frame.page.view_local_to_paper(parent_key, local) {
                                frame.painter.add(egui::Shape::dashed_line(&[sp, point(p1_paper)], Stroke::new(1.4, SELECTED), 5.0, 3.0));
                            }
                        }
                    }
                }
            }
            let hud = HudInfo {
                mode: inside_mode_label(mode, frame.lang).to_owned(),
                next_mode: Some(inside_mode_label(next_mode, frame.lang).to_owned()),
                slot: None,
                hint: frame.lang.t("drawing-smart-view-hint-keys", "Tab: mode • Space: slot • Enter/LMB: place • Esc: back/exit"),
            };
            paint_hud(frame.painter, frame.sheet_rect, &hud, frame.dark_mode);
            return None;
        }

        // 3+ points picked → LocalSection (when closed) or ComplexSection (polyline).
        if self.inside_points.len() >= 3 {
            return self.interact_multi_point(frame, parent, point);
        }

        // Exactly 2 points picked inside the parent view.
        let p0 = self.inside_points[0];
        let p1 = self.inside_points[1];
        let mode = self.active_inside_mode(settings);
        let next_mode = self.next_inside_mode(settings);

        // Modifier modes (Crop, PartBreak) apply immediately on Space or Enter.
        if is_modifier_inside_mode(mode) {
            return self.interact_two_point_modifier(frame, parent, p0, p1, mode, next_mode, point);
        }

        // View-creating modes (Detail, DetailSection, Local, Section).
        // Only Section mode transitions on a 3rd inside click into ComplexSection / LocalSection;
        // Detail and Local modes always place the view on the 3rd click.
        if mode == SmartViewInsideMode::Section
            && let Some(click) = frame.click_paper
            && let Some(local) = inside_parent_local(frame.page, parent_key, click)
        {
            self.inside_points.push(local);
            self.space_idx = None;
            return None;
        }

        // Compute radius from paper distance when possible so picking near/across a PartBreak
        // on a broken parent view never inflates the circle by the removed break span.
        let radius = match (frame.page.view_local_to_paper(parent_key, p0), frame.page.view_local_to_paper(parent_key, p1)) {
            (Some(a), Some(b)) => (libm::hypot(b[0] - a[0], b[1] - a[1]) * parent.scale.max(0.05)).max(1.0),
            _ => libm::hypot(p1[0] - p0[0], p1[1] - p0[1]).max(1.0),
        };
        let letter = frame.page.next_section_letter.clone();
        let arrow_dir = perp_unit(p0, p1).unwrap_or([0.0, 1.0]);
        let area = mcadr_drawing::sheet::view_area(frame.template, frame.spec, frame.page.sheet.frame);
        let max_detail_d = (area.w.min(area.h) * 0.75).max(20.0);
        let (scale, est_size) = match mode {
            SmartViewInsideMode::Detail | SmartViewInsideMode::DetailSection => {
                let s = frame.default_scale.unwrap_or_else(|| next_enlarged_eskd_scale(parent.scale, radius, max_detail_d));
                let d = (2.0 * radius / s).max(8.0);
                (s, [d, d])
            }
            SmartViewInsideMode::Local => {
                let s = frame.default_scale.unwrap_or(parent.scale);
                let d = (2.0 * radius / s).max(8.0);
                (s, [d, d])
            }
            SmartViewInsideMode::Section => (frame.default_scale.unwrap_or(parent.scale), DEFAULT_DERIVED_SIZE_MM),
            _ => unreachable!(),
        };

        // Paint parent-view geometry for the active mode.
        match mode {
            SmartViewInsideMode::Detail | SmartViewInsideMode::DetailSection => {
                paint_detail_callout_on_parent(frame.page, parent_key, parent.scale, p0, radius, None, &letter, frame.painter, point, SELECTED);
            }
            SmartViewInsideMode::Local => {
                paint_local_boundary_on_parent(frame.page, parent_key, p0, radius, LocalBoundary::Wavy, frame.painter, point, SELECTED);
            }
            SmartViewInsideMode::Section => {
                paint_complex_section_path(
                    frame.page,
                    parent_key,
                    &[p0, p1],
                    arrow_dir,
                    ComplexKind::Planar,
                    &letter,
                    frame.painter,
                    point,
                    SELECTED,
                );
            }
            _ => unreachable!(),
        }

        let candidates = derived_view_candidates(frame.page, frame.template, parent_key, est_size, mode == SmartViewInsideMode::Section);
        let active_candidate = self.cycle_space(frame.space_pressed, &candidates);

        let hovering_inside = frame.hover_paper.is_some_and(|p| inside_parent_local(frame.page, parent_key, p).is_some());
        let clamp_origin = |raw: [f64; 2]| -> [f64; 2] {
            let max_x = (area.x + area.w - est_size[0]).max(area.x);
            let max_y = (area.y + area.h - est_size[1]).max(area.y);
            [raw[0].clamp(area.x, max_x), raw[1].clamp(area.y, max_y)]
        };

        let placement = active_candidate.map(|c| (clamp_origin(c.candidate.origin), Some((c.index, candidates.len())))).or_else(|| {
            let show_hover = mode != SmartViewInsideMode::Section || !hovering_inside;
            show_hover.then_some(frame.hover_paper).flatten().map(|p| (clamp_origin([p[0] - est_size[0] * 0.5, p[1] - est_size[1] * 0.5]), None))
        });

        if let Some((origin, slot)) = placement {
            let valid = match mode {
                SmartViewInsideMode::Detail | SmartViewInsideMode::DetailSection | SmartViewInsideMode::Local => {
                    local_view_fits(frame.page, origin, est_size[0])
                }
                _ => rect_fits_sheet(frame.page, origin, est_size),
            };
            let title = format!("{} ({})", inside_mode_label(mode, frame.lang), format_scale_badge(scale));
            let badge = slot.map(|(i, n)| format!("{} {}/{n}", frame.lang.t("drawing-smart-view-slot", "Slot"), i + 1));
            if matches!(mode, SmartViewInsideMode::Detail | SmartViewInsideMode::DetailSection | SmartViewInsideMode::Local) {
                let d_mm = est_size[0];
                let center_paper = [origin[0] + d_mm * 0.5, origin[1] + d_mm * 0.5];
                let outline = super::view_tools::circular_wavy_points(center_paper, d_mm * 0.5);
                let screen_pts: Vec<Pos2> = outline.into_iter().map(point).collect();
                let stroke = super::placement::preview_stroke(valid);
                if screen_pts.len() >= 3 {
                    frame.painter.add(egui::Shape::convex_polygon(screen_pts.clone(), preview_section_fill(), Stroke::NONE));
                    frame.painter.add(egui::Shape::closed_line(screen_pts, stroke));
                }
                // Paint enlarged contour geometry clipped inside the detail/local preview circle.
                if matches!(mode, SmartViewInsideMode::Detail | SmartViewInsideMode::Local)
                    && let Ok(proj) = frame.page.prepare_projection(parent.direction)
                    && let Some((lo, _)) = frame.page.view_local_bounds(parent_key)
                {
                    let probe = ModelView {
                        support: None,
                        plane: None,
                        parent: None,
                        section: None,
                        complex_section: None,
                        auxiliary: None,
                        local: None,
                        detail: None,
                        crop: None,
                        local_sections: Vec::new(),
                        breaks: Vec::new(),
                        side: None,
                        legacy_key: None,
                        detached: false,
                        id: Some(1),
                        direction: parent.direction,
                        origin: [0.0, 0.0],
                        scale: 1.0,
                        label_note: None,
                        label_offset: None,
                        arrow_offset: None,
                    };
                    let map_detail =
                        |m: [f64; 2]| -> [f64; 2] { [origin[0] + (m[0] - (p0[0] - radius)) / scale, origin[1] + (m[1] - (p0[1] - radius)) / scale] };
                    let wire_stroke = Stroke::new(1.0, Color32::from_rgba_unmultiplied(150, 215, 255, 220));
                    for [a, b] in proj.view_lines(&probe) {
                        let ma = [a[0] + lo[0], a[1] + lo[1]];
                        let mb = [b[0] + lo[0], b[1] + lo[1]];
                        if let Some([ca, cb]) = clip_segment_to_circle(ma, mb, p0, radius) {
                            frame.painter.line_segment([point(map_detail(ca)), point(map_detail(cb))], wire_stroke);
                        }
                    }
                }
                let label_text = match badge {
                    Some(b) => format!("{title} · {b}"),
                    None => title,
                };
                frame.painter.text(
                    point([center_paper[0], origin[1] + d_mm + 4.0]),
                    egui::Align2::CENTER_BOTTOM,
                    label_text,
                    FontId::proportional(12.0),
                    stroke.color,
                );
            } else {
                paint_placement_box(frame.painter, origin, est_size, &title, badge.as_deref(), valid, point);
            }
        }

        let hud = HudInfo {
            mode: inside_mode_label(mode, frame.lang).to_owned(),
            next_mode: Some(inside_mode_label(next_mode, frame.lang).to_owned()),
            slot: active_candidate.map(|c| (c.index + 1, candidates.len())),
            hint: frame.lang.t("drawing-smart-view-hint-keys", "Tab: mode • Space: slot • Enter/LMB: place • Esc: back/exit"),
        };
        paint_hud(frame.painter, frame.sheet_rect, &hud, frame.dark_mode);

        let commit_origin = if frame.enter_pressed {
            active_candidate.map(|c| clamp_origin(c.candidate.origin))
        } else {
            frame.click_paper.map(|click| clamp_origin([click[0] - est_size[0] * 0.5, click[1] - est_size[1] * 0.5]))
        };

        let origin = commit_origin?;
        let next_id = next_instance(frame.page.views.iter().filter_map(|v| v.id))?;
        let view = match mode {
            SmartViewInsideMode::Detail => ModelView {
                support: None,
                plane: None,
                parent: Some(parent_key),
                section: None,
                complex_section: None,
                auxiliary: None,
                local: None,
                detail: Some(DetailView { center: p0, radius, letter: Some(letter), shelf_offset: None, as_section: None }),
                crop: None,
                local_sections: Vec::new(),
                breaks: Vec::new(),
                side: None,
                legacy_key: None,
                detached: true,
                id: Some(next_id),
                direction: parent.direction,
                origin,
                scale,
                label_note: None,
                label_offset: None,
                arrow_offset: None,
            },
            SmartViewInsideMode::DetailSection => {
                let section_dir = parent.direction.projected(ProjectionSide::Right).unwrap_or(ProjectionDirection::Top);
                ModelView {
                    support: None,
                    plane: None,
                    parent: Some(parent_key),
                    section: None,
                    complex_section: None,
                    auxiliary: None,
                    local: None,
                    detail: Some(DetailView {
                        center: p0,
                        radius,
                        letter: Some(letter.clone()),
                        shelf_offset: None,
                        as_section: Some(SectionView {
                            supports: SectionSupports::Axis,
                            offset: 0.0,
                            letter: Some(letter),
                            kind: SectionKind::Full,
                            rotation_deg: 0.0,
                            half_side: HalfSectionSide::Right,
                        }),
                    }),
                    crop: None,
                    local_sections: Vec::new(),
                    breaks: Vec::new(),
                    side: None,
                    legacy_key: None,
                    detached: true,
                    id: Some(next_id),
                    direction: section_dir,
                    origin,
                    scale,
                    label_note: None,
                    label_offset: None,
                    arrow_offset: None,
                }
            }
            SmartViewInsideMode::Local => ModelView {
                support: None,
                plane: None,
                parent: Some(parent_key),
                section: None,
                complex_section: None,
                auxiliary: None,
                local: Some(LocalView { center: p0, radius, boundary: LocalBoundary::Wavy, letter: Some(letter) }),
                detail: None,
                crop: None,
                local_sections: Vec::new(),
                breaks: Vec::new(),
                side: None,
                legacy_key: None,
                detached: true,
                id: Some(next_id),
                direction: parent.direction,
                origin,
                scale,
                label_note: None,
                label_offset: None,
                arrow_offset: None,
            },
            SmartViewInsideMode::Section => {
                let section_dir = parent.direction.projected(ProjectionSide::Right).unwrap_or(ProjectionDirection::Top);
                ModelView {
                    support: None,
                    plane: None,
                    parent: Some(parent_key),
                    section: None,
                    complex_section: Some(ComplexSection {
                        path: ComplexSectionPath::Planar { points: [p0, p1], arrow_dir },
                        letter: Some(letter),
                        auto_unhatch_ribs: false,
                        max_rib_thickness_mm: 12.0,
                        unhatched: Vec::new(),
                    }),
                    auxiliary: None,
                    local: None,
                    detail: None,
                    crop: None,
                    local_sections: Vec::new(),
                    breaks: Vec::new(),
                    side: None,
                    legacy_key: None,
                    detached: true,
                    id: Some(next_id),
                    direction: section_dir,
                    origin,
                    scale,
                    label_note: None,
                    label_offset: None,
                    arrow_offset: None,
                }
            }
            _ => unreachable!(),
        };

        Some(SmartViewCommit {
            commit: ToolCommit::AddView { sheet: frame.page_index, view: Box::new(view) },
            source: None,
            is_base: false,
            parent: Some(parent_key),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn interact_two_point_modifier(
        &mut self,
        frame: &SmartViewFrame<'_>,
        parent: &ModelView,
        p0: [f64; 2],
        p1: [f64; 2],
        mode: SmartViewInsideMode,
        next_mode: SmartViewInsideMode,
        point: &impl Fn([f64; 2]) -> Pos2,
    ) -> Option<SmartViewCommit> {
        let parent_key = parent.key();
        let bounds = frame.page.view_local_bounds(parent_key);

        match mode {
            SmartViewInsideMode::Crop => {
                let (side, position) = crop_from_points(bounds, p0, p1);
                if let Some((lo, hi)) = bounds {
                    let (a, b, removed) = crop_cut_segment(lo, hi, side, position, 0.0);
                    let poly: Vec<Pos2> = removed.iter().filter_map(|&p| frame.page.view_local_to_paper(parent_key, p)).map(point).collect();
                    if poly.len() >= 3 {
                        frame.painter.add(egui::Shape::convex_polygon(poly, Color32::from_rgba_unmultiplied(200, 60, 45, 42), Stroke::NONE));
                    }
                    if let (Some(pa), Some(pb)) = (frame.page.view_local_to_paper(parent_key, a), frame.page.view_local_to_paper(parent_key, b)) {
                        frame.painter.line_segment([point(pa), point(pb)], Stroke::new(1.8, SELECTED));
                    }
                }
                let hud = HudInfo {
                    mode: inside_mode_label(mode, frame.lang).to_owned(),
                    next_mode: Some(inside_mode_label(next_mode, frame.lang).to_owned()),
                    slot: None,
                    hint: frame.lang.t("drawing-smart-view-hint-modifier", "Tab: mode • Space/Enter: apply • Esc: back/exit"),
                };
                paint_hud(frame.painter, frame.sheet_rect, &hud, frame.dark_mode);
                if frame.space_pressed || frame.enter_pressed {
                    return Some(SmartViewCommit {
                        commit: ToolCommit::SetCrop {
                            sheet: frame.page_index,
                            view: parent_key,
                            crop: Some(ViewBreak { side, position, style: BreakLineStyle::Wavy, tilt_deg: 0.0 }),
                        },
                        source: None,
                        is_base: false,
                        parent: Some(parent_key),
                    });
                }
            }
            SmartViewInsideMode::PartBreak => {
                let (axis, start, end) = part_break_from_points(p0, p1);
                if let Some((lo, hi)) = bounds {
                    paint_part_break_preview(frame.page, parent_key, lo, hi, axis, start, end, None, 0.0, parent.scale, frame.painter, point, true);
                }
                let hud = HudInfo {
                    mode: inside_mode_label(mode, frame.lang).to_owned(),
                    next_mode: Some(inside_mode_label(next_mode, frame.lang).to_owned()),
                    slot: None,
                    hint: frame.lang.t("drawing-smart-view-hint-modifier", "Tab: mode • Space/Enter: apply • Esc: back/exit"),
                };
                paint_hud(frame.painter, frame.sheet_rect, &hud, frame.dark_mode);
                if frame.space_pressed || frame.enter_pressed {
                    let mut breaks = parent.breaks.clone();
                    breaks.push(PartBreak { axis, start, end, gap_mm: None, style: None, tilt_deg: 0.0 });
                    return Some(SmartViewCommit {
                        commit: ToolCommit::SetPartBreaks { sheet: frame.page_index, view: parent_key, breaks, close: true },
                        source: None,
                        is_base: false,
                        parent: Some(parent_key),
                    });
                }
            }
            _ => unreachable!(),
        }
        None
    }

    fn interact_multi_point(&mut self, frame: &SmartViewFrame<'_>, parent: &ModelView, point: &impl Fn([f64; 2]) -> Pos2) -> Option<SmartViewCommit> {
        let parent_key = parent.key();
        let letter = frame.page.next_section_letter.clone();

        // Allow adding points inside parent or closing back onto point 0 for LocalSection.
        if !self.closed_local_section
            && let Some(click) = frame.click_paper
            && let Some(local) = inside_parent_local(frame.page, parent_key, click)
        {
            let first = self.inside_points[0];
            let dist_mm = libm::hypot(local[0] - first[0], local[1] - first[1]) / parent.scale.max(1e-6);
            if dist_mm <= LOCAL_SECTION_CLOSE_MM {
                self.closed_local_section = true;
            } else {
                self.inside_points.push(local);
            }
            self.space_idx = None;
            return None;
        }

        if self.closed_local_section {
            paint_local_section_polygon(
                frame.page,
                parent_key,
                &self.inside_points,
                BreakLineStyle::Wavy,
                true,
                parent.scale,
                frame.painter,
                point,
                SELECTED,
                Some(preview_section_fill()),
            );
            let hud = HudInfo {
                mode: frame.lang.t("drawing-smart-view-local-section", "Local section").to_owned(),
                next_mode: None,
                slot: None,
                hint: frame.lang.t("drawing-smart-view-hint-modifier", "Tab: mode • Space/Enter: apply • Esc: back/exit"),
            };
            paint_hud(frame.painter, frame.sheet_rect, &hud, frame.dark_mode);
            if frame.space_pressed || frame.enter_pressed {
                let mut local_sections = parent.local_sections.clone();
                local_sections.push(LocalSection {
                    boundary: self.inside_points.clone(),
                    style: BreakLineStyle::Wavy,
                    depth: LocalSectionDepth::Offset { value: 0.0 },
                });
                return Some(SmartViewCommit {
                    commit: ToolCommit::SetLocalSections { sheet: frame.page_index, view: parent_key, local_sections, close: true },
                    source: None,
                    is_base: false,
                    parent: Some(parent_key),
                });
            }
            return None;
        }

        // Open 3+ point polyline → ComplexSection (broken or stepped).
        let arrow_dir = perp_unit(self.inside_points[0], self.inside_points[1]).unwrap_or([0.0, 1.0]);
        let kind = if self.inside_points.len() == 3 { ComplexKind::Broken } else { ComplexKind::Stepped };
        paint_complex_section_path(frame.page, parent_key, &self.inside_points, arrow_dir, kind, &letter, frame.painter, point, SELECTED);

        let est_size = DEFAULT_DERIVED_SIZE_MM;
        let candidates = derived_view_candidates(frame.page, frame.template, parent_key, est_size, false);
        let active_candidate = self.cycle_space(frame.space_pressed, &candidates);

        let hovering_inside = frame.hover_paper.is_some_and(|p| inside_parent_local(frame.page, parent_key, p).is_some());
        let placement = active_candidate.map(|c| (c.candidate.origin, Some((c.index, candidates.len())))).or_else(|| {
            (!hovering_inside).then_some(frame.hover_paper).flatten().map(|p| ([p[0] - est_size[0] * 0.5, p[1] - est_size[1] * 0.5], None))
        });

        if let Some((origin, slot)) = placement {
            let valid = rect_fits_sheet(frame.page, origin, est_size);
            let badge = slot.map(|(i, n)| format!("{} {}/{n}", frame.lang.t("drawing-smart-view-slot", "Slot"), i + 1));
            paint_placement_box(
                frame.painter,
                origin,
                est_size,
                frame.lang.t("drawing-smart-view-complex-section", "Complex section"),
                badge.as_deref(),
                valid,
                point,
            );
        }

        let hud = HudInfo {
            mode: frame.lang.t("drawing-smart-view-complex-section", "Complex section").to_owned(),
            next_mode: None,
            slot: active_candidate.map(|c| (c.index + 1, candidates.len())),
            hint: frame.lang.t("drawing-smart-view-hint-keys", "Tab: mode • Space: slot • Enter/LMB: place • Esc: back/exit"),
        };
        paint_hud(frame.painter, frame.sheet_rect, &hud, frame.dark_mode);

        let commit_origin = if frame.enter_pressed {
            active_candidate.map(|c| c.candidate.origin)
        } else {
            frame.click_paper.map(|click| [click[0] - est_size[0] * 0.5, click[1] - est_size[1] * 0.5])
        };

        let origin = commit_origin?;
        let path = if self.inside_points.len() == 3 {
            ComplexSectionPath::Broken { points: [self.inside_points[0], self.inside_points[1], self.inside_points[2]], arrow_dir }
        } else {
            let mut pts = self.inside_points.clone();
            if !pts.len().is_multiple_of(2) {
                pts.pop();
            }
            ComplexSectionPath::Stepped { points: pts, arrow_dir }
        };
        let next_id = next_instance(frame.page.views.iter().filter_map(|v| v.id))?;
        let section_dir = parent.direction.projected(ProjectionSide::Right).unwrap_or(ProjectionDirection::Top);
        let scale = frame.default_scale.unwrap_or(parent.scale);
        let view = ModelView {
            support: None,
            plane: None,
            parent: Some(parent_key),
            section: None,
            complex_section: Some(ComplexSection {
                path,
                letter: Some(letter),
                auto_unhatch_ribs: false,
                max_rib_thickness_mm: 12.0,
                unhatched: Vec::new(),
            }),
            auxiliary: None,
            local: None,
            detail: None,
            crop: None,
            local_sections: Vec::new(),
            breaks: Vec::new(),
            side: None,
            legacy_key: None,
            detached: true,
            id: Some(next_id),
            direction: section_dir,
            origin,
            scale,
            label_note: None,
            label_offset: None,
            arrow_offset: None,
        };
        Some(SmartViewCommit {
            commit: ToolCommit::AddView { sheet: frame.page_index, view: Box::new(view) },
            source: None,
            is_base: false,
            parent: Some(parent_key),
        })
    }

    fn cycle_space<'a>(&mut self, space_pressed: bool, candidates: &'a [PlacementCandidate]) -> Option<IndexedCandidate<'a>> {
        if candidates.is_empty() {
            self.space_idx = None;
            return None;
        }
        if space_pressed {
            self.space_idx = Some(match self.space_idx {
                None => 0,
                Some(idx) => (idx + 1) % candidates.len(),
            });
        }
        let idx = self.space_idx?;
        let wrapped = idx % candidates.len();
        Some(IndexedCandidate { index: wrapped, candidate: &candidates[wrapped] })
    }
}

#[derive(Clone, Copy)]
struct IndexedCandidate<'a> {
    index: usize,
    candidate: &'a PlacementCandidate,
}

struct HudInfo<'a> {
    mode: String,
    next_mode: Option<String>,
    slot: Option<(usize, usize)>,
    hint: &'a str,
}

fn paint_placement_box(
    painter: &Painter,
    origin: [f64; 2],
    size: [f64; 2],
    title: &str,
    slot_badge: Option<&str>,
    valid: bool,
    point: &impl Fn([f64; 2]) -> Pos2,
) {
    let stroke = preview_stroke(valid);
    let p0 = point(origin);
    let p1 = point([origin[0] + size[0], origin[1] + size[1]]);
    let rect = Rect::from_two_pos(p0, p1);
    painter.rect_filled(rect, 0.0, stroke.color.gamma_multiply(0.1));
    let corners = [rect.left_top(), rect.right_top(), rect.right_bottom(), rect.left_bottom()];
    for i in 0..4 {
        painter.add(egui::Shape::dashed_line(&[corners[i], corners[(i + 1) % 4]], stroke, 5.0, 3.0));
    }
    painter.text(rect.center(), Align2::CENTER_CENTER, title, FontId::proportional(11.5), stroke.color);
    if let Some(badge) = slot_badge {
        let badge_pos = Pos2::new(rect.left() + 4.0, rect.top() + 4.0);
        let galley = painter.layout_no_wrap(badge.to_owned(), FontId::proportional(10.5), Color32::WHITE);
        let bg = Rect::from_min_size(badge_pos, galley.size() + Vec2::new(8.0, 4.0));
        painter.rect_filled(bg, CornerRadius::same(3), stroke.color);
        painter.galley(bg.min + Vec2::new(4.0, 2.0), galley, Color32::WHITE);
    }
}

fn paint_hud(painter: &Painter, sheet_rect: Rect, hud: &HudInfo<'_>, dark_mode: bool) {
    let (bg, border, text_color, muted_color) = if dark_mode {
        (
            Color32::from_rgba_unmultiplied(30, 32, 38, 225),
            Color32::from_rgb(90, 96, 110),
            Color32::from_rgb(235, 238, 244),
            Color32::from_rgb(175, 182, 196),
        )
    } else {
        (
            Color32::from_rgba_unmultiplied(250, 251, 254, 235),
            Color32::from_rgb(180, 186, 198),
            Color32::from_rgb(28, 32, 40),
            Color32::from_rgb(92, 98, 112),
        )
    };

    let mut top_line = hud.mode.clone();
    if let Some(next) = &hud.next_mode {
        top_line.push_str("  →  ");
        top_line.push_str(next);
    }
    if let Some((idx, total)) = hud.slot {
        top_line.push_str(&format!("   [{idx}/{total}]"));
    }

    let g_top = painter.layout_no_wrap(top_line, FontId::proportional(12.0), text_color);
    let g_hint = painter.layout_no_wrap(hud.hint.to_owned(), FontId::proportional(10.5), muted_color);
    let width = g_top.size().x.max(g_hint.size().x) + 18.0;
    let height = g_top.size().y + g_hint.size().y + 14.0;
    let min = Pos2::new(sheet_rect.left() + 10.0, sheet_rect.top() + 10.0);
    let rect = Rect::from_min_size(min, Vec2::new(width, height));
    painter.rect_filled(rect, CornerRadius::same(6), bg);
    painter.rect_stroke(rect, CornerRadius::same(6), Stroke::new(1.0, border), egui::StrokeKind::Inside);
    painter.galley(min + Vec2::new(9.0, 5.0), g_top, text_color);
    painter.galley(min + Vec2::new(9.0, 5.0 + height * 0.5 - 2.0), g_hint, muted_color);
}

fn clip_segment_to_circle(a: [f64; 2], b: [f64; 2], center: [f64; 2], radius: f64) -> Option<[[f64; 2]; 2]> {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let fx = a[0] - center[0];
    let fy = a[1] - center[1];
    let aa = dx * dx + dy * dy;
    let r2 = radius * radius;
    if aa < 1e-12 {
        return (fx * fx + fy * fy <= r2).then_some([a, b]);
    }
    let bb = 2.0 * (fx * dx + fy * dy);
    let cc = fx * fx + fy * fy - r2;
    let disc = bb * bb - 4.0 * aa * cc;
    if disc < 0.0 {
        return None;
    }
    let sqrt_d = libm::sqrt(disc);
    let t0 = ((-bb - sqrt_d) / (2.0 * aa)).max(0.0);
    let t1 = ((-bb + sqrt_d) / (2.0 * aa)).min(1.0);
    if t1 <= t0 {
        return None;
    }
    Some([[a[0] + dx * t0, a[1] + dy * t0], [a[0] + dx * t1, a[1] + dy * t1]])
}

fn paper_radius_to_model(page: &DrawingPage, parent_key: DimensionView, parent_scale: f64, p0_local: [f64; 2], p1_paper: [f64; 2]) -> Option<f64> {
    let p0_paper = page.view_local_to_paper(parent_key, p0_local)?;
    Some((libm::hypot(p1_paper[0] - p0_paper[0], p1_paper[1] - p0_paper[1]) * parent_scale.max(0.05)).max(0.5))
}

/// Picks the next enlarged standard GOST 2.302-68 scale relative to `parent_scale` whose resulting
/// detail diameter `2 * radius / s` fits within `max_d_mm`.
fn next_enlarged_eskd_scale(parent_scale: f64, radius: f64, max_d_mm: f64) -> f64 {
    const ALL_ESKD: &[f64] =
        &[0.01, 0.02, 0.025, 0.05, 0.1, 0.2, 0.25, 0.4, 0.5, 1.0, 2.0, 2.5, 4.0, 5.0, 10.0, 15.0, 20.0, 25.0, 40.0, 50.0, 75.0, 100.0, 200.0];
    let target = (parent_scale * 0.5).max(0.05);
    // Prefer the closest standard scale <= target that fits within max_d_mm; otherwise step up
    // to a smaller magnification that fits.
    let start_idx = ALL_ESKD.iter().position(|&s| s >= target - 1e-9).unwrap_or(ALL_ESKD.len() - 1);
    for &s in &ALL_ESKD[start_idx..] {
        if 2.0 * radius / s <= max_d_mm {
            return s;
        }
    }
    *ALL_ESKD.last().unwrap_or(&200.0)
}

fn inside_parent_local(page: &DrawingPage, parent_key: DimensionView, paper: [f64; 2]) -> Option<[f64; 2]> {
    inside_parent_local_with_margin(page, parent_key, paper, 0.0)
}

fn inside_parent_local_with_margin(page: &DrawingPage, parent_key: DimensionView, paper: [f64; 2], margin_paper_mm: f64) -> Option<[f64; 2]> {
    let local = page.view_paper_to_local(parent_key, paper)?;
    if let Some((lo, hi)) = page.view_local_bounds(parent_key) {
        let scale = page.views.iter().find(|v| v.key() == parent_key).map_or(1.0, |v| v.scale.max(0.05));
        let margin_local = margin_paper_mm * scale;
        (local[0] >= lo[0] - margin_local && local[0] <= hi[0] + margin_local && local[1] >= lo[1] - margin_local && local[1] <= hi[1] + margin_local)
            .then_some(local)
    } else {
        Some(local)
    }
}

fn find_inclined_edge(page: &DrawingPage, parent: &ModelView, cursor: [f64; 2], max_dist_mm: f64) -> Option<([f64; 2], [f64; 2], [f64; 2])> {
    let parent_center = page.view_center(parent)?;
    let sin_tol = libm::sin(INCLINED_EDGE_TOL_DEG.to_radians());
    let mut best: Option<(f64, [f64; 2], [f64; 2])> = None;
    page.for_each_view_segment(parent, |[p0, p1]| {
        let dx = p1[0] - p0[0];
        let dy = p1[1] - p0[1];
        let len = libm::hypot(dx, dy);
        if len < INCLINED_EDGE_MIN_LEN_MM {
            return;
        }
        // Reject horizontal and vertical segments within INCLINED_EDGE_TOL_DEG.
        if dx.abs() <= len * sin_tol || dy.abs() <= len * sin_tol {
            return;
        }
        let dist = point_to_segment_distance(cursor, p0, p1);
        if dist <= max_dist_mm && best.is_none_or(|(best_d, _, _)| dist < best_d) {
            best = Some((dist, p0, p1));
        }
    });
    let (_, p0, p1) = best?;
    let mut n2d = perp_unit(p0, p1)?;
    let mid = [f64::midpoint(p0[0], p1[0]), f64::midpoint(p0[1], p1[1])];
    if (mid[0] - parent_center[0]) * n2d[0] + (mid[1] - parent_center[1]) * n2d[1] < 0.0 {
        n2d = [-n2d[0], -n2d[1]];
    }
    Some((p0, p1, n2d))
}

fn nearest_projection_side(page: &DrawingPage, parent: &ModelView, point: [f64; 2]) -> ProjectionSide {
    let Some(c) = page.view_center(parent) else {
        return ProjectionSide::Right;
    };
    let dx = point[0] - c[0];
    let dy = point[1] - c[1];
    if dx.abs() >= dy.abs() {
        if dx >= 0.0 { ProjectionSide::Right } else { ProjectionSide::Left }
    } else if dy >= 0.0 {
        ProjectionSide::Above
    } else {
        ProjectionSide::Below
    }
}

fn projected_bounds_model_mm(bounds: ([f64; 3], [f64; 3]), dir: ProjectionDirection) -> Option<[f64; 2]> {
    let [x_axis, y_axis, _] = dir.frame().ok()?;
    let (lo, hi) = bounds;
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for ix in 0..2 {
        for iy in 0..2 {
            for iz in 0..2 {
                let p = mcadr_math::Vec3::new(
                    if ix == 0 { lo[0] } else { hi[0] },
                    if iy == 0 { lo[1] } else { hi[1] },
                    if iz == 0 { lo[2] } else { hi[2] },
                );
                let px = p.dot(x_axis);
                let py = p.dot(y_axis);
                min_x = min_x.min(px);
                max_x = max_x.max(px);
                min_y = min_y.min(py);
                max_y = max_y.max(py);
            }
        }
    }
    let w = max_x - min_x;
    let h = max_y - min_y;
    (w.is_finite() && h.is_finite() && w > 1e-3 && h > 1e-3).then_some([w, h])
}

#[derive(Clone, Debug)]
struct BasePlacementPlan {
    scale: f64,
    paper_size: [f64; 2],
    breaks: Vec<PartBreak>,
}

fn format_scale_ratio(scale: f64) -> String {
    if (scale - 1.0).abs() < 1e-6 {
        "1:1".to_owned()
    } else if scale > 1.0 {
        let denom = if (scale.fract()).abs() < 1e-6 { format!("{scale:.0}") } else { format!("{scale:.1}") };
        format!("1:{denom}")
    } else {
        let num = 1.0 / scale;
        let num_s = if (num.fract()).abs() < 1e-6 { format!("{num:.0}") } else { format!("{num:.1}") };
        format!("{num_s}:1")
    }
}

fn planned_view_budget(count: u8) -> (f64, f64) {
    match count {
        0 | 1 => (0.85, 0.85),
        2 => (0.45, 0.72),
        3 => (0.42, 0.42),
        _ => (0.36, 0.36),
    }
}

fn derived_direction_for(parent: &ModelView, mode: OutsideMode, side: ProjectionSide) -> ProjectionDirection {
    match mode {
        OutsideMode::Projected => parent.direction.projected(side).unwrap_or(parent.direction),
        OutsideMode::Auxiliary => parent.direction.projected(side).unwrap_or_else(|_| isometric_direction()),
        OutsideMode::Isometric => isometric_direction(),
    }
}

fn available_space_on_side(
    area: mcadr_drawing::sheet::SheetRect,
    parent_rect: mcadr_drawing::sheet::SheetRect,
    side: ProjectionSide,
    gap: f64,
    align_projection: bool,
) -> [f64; 2] {
    if !align_projection {
        return [(area.w * 0.85).max(32.0), (area.h * 0.85).max(32.0)];
    }
    match side {
        ProjectionSide::Right => [((area.x + area.w) - (parent_rect.x + parent_rect.w + gap)).max(32.0), (area.h * 0.90).max(32.0)],
        ProjectionSide::Left => [(parent_rect.x - gap - area.x).max(32.0), (area.h * 0.90).max(32.0)],
        ProjectionSide::Below => [(area.w * 0.90).max(32.0), (parent_rect.y - gap - area.y).max(32.0)],
        ProjectionSide::Above => [(area.w * 0.90).max(32.0), ((area.y + area.h) - (parent_rect.y + parent_rect.h + gap)).max(32.0)],
    }
}

fn compute_auto_break_for_size(model_size: [f64; 2], scale: f64, max_paper: [f64; 2], template: &StandardTemplate) -> ([f64; 2], Vec<PartBreak>) {
    let [model_w, model_h] = model_size;
    let mut paper_w = (model_w / scale).max(4.0);
    let mut paper_h = (model_h / scale).max(4.0);
    let mut breaks = Vec::new();
    let gap_mm = template.part_break.gap_mm;
    let min_cut_paper = template.automation.break_min_cut_mm;

    let overflow_w = paper_w > max_paper[0] + 1e-3;
    let overflow_h = paper_h > max_paper[1] + 1e-3;
    if overflow_w || overflow_h {
        let horizontal = if overflow_w && overflow_h { model_w >= model_h } else { overflow_w };
        let (long_len, long_avail) = if horizontal { (model_w, max_paper[0]) } else { (model_h, max_paper[1]) };
        let target_long_paper = long_avail.min(long_len / scale).max(32.0);
        let kept_model = (target_long_paper - gap_mm).max(16.0) * scale;
        let cut_model = long_len - kept_model;
        if cut_model >= min_cut_paper * scale {
            let start = 0.5 * (long_len - cut_model);
            let axis = if horizontal { BreakAxis::Horizontal } else { BreakAxis::Vertical };
            breaks.push(PartBreak {
                axis,
                start,
                end: start + cut_model,
                gap_mm: Some(gap_mm),
                style: Some(template.part_break.default_style),
                tilt_deg: 0.0,
            });
            let broken_paper = ((long_len - cut_model) / scale + gap_mm).max(12.0);
            if horizontal {
                paper_w = broken_paper;
            } else {
                paper_h = broken_paper;
            }
        }
    }
    ([paper_w, paper_h], breaks)
}

#[allow(clippy::too_many_arguments)]
fn plan_derived_size_and_breaks(
    page: &DrawingPage,
    parent: &ModelView,
    parent_rect: mcadr_drawing::sheet::SheetRect,
    side: ProjectionSide,
    align_projection: bool,
    dir: ProjectionDirection,
    scale: f64,
    max_paper: [f64; 2],
    fit_short_side_with_break: bool,
    template: &StandardTemplate,
) -> ([f64; 2], Vec<PartBreak>, bool) {
    let model_size = page.prepare_projection(dir).ok().and_then(|proj| {
        let probe = ModelView {
            support: None,
            plane: None,
            parent: None,
            section: None,
            complex_section: None,
            auxiliary: None,
            local: None,
            detail: None,
            crop: None,
            local_sections: Vec::new(),
            breaks: Vec::new(),
            side: None,
            legacy_key: None,
            detached: false,
            id: Some(1),
            direction: dir,
            origin: [0.0, 0.0],
            scale: 1.0,
            label_note: None,
            label_offset: None,
            arrow_offset: None,
        };
        let sz = proj.view_size(&probe);
        (sz[0].is_finite() && sz[1].is_finite() && sz[0] > 1e-3 && sz[1] > 1e-3).then_some(sz)
    });
    let Some(ms) = model_size else {
        return (DEFAULT_BASE_SIZE_MM, Vec::new(), false);
    };

    // Linked projection views inherit `parent.breaks` along the shared projection axis
    // (`effective_view_breaks` in mcadr-model): do not add a duplicate break on that axis,
    // and adopt the parent's broken span along that axis so alignment & preview match 1:1.
    let shared_axis = align_projection.then_some(match side {
        ProjectionSide::Above | ProjectionSide::Below => BreakAxis::Horizontal,
        ProjectionSide::Left | ProjectionSide::Right => BreakAxis::Vertical,
    });
    let inherited_v = shared_axis == Some(BreakAxis::Vertical) && parent.breaks.iter().any(|b| b.axis == BreakAxis::Vertical);
    let inherited_h = shared_axis == Some(BreakAxis::Horizontal) && parent.breaks.iter().any(|b| b.axis == BreakAxis::Horizontal);
    let inherited = inherited_v || inherited_h;

    if inherited {
        let mut paper_w = if inherited_h { parent_rect.w } else { (ms[0] / scale).max(4.0) };
        let mut paper_h = if inherited_v { parent_rect.h } else { (ms[1] / scale).max(4.0) };
        let mut extra_breaks = Vec::new();
        if fit_short_side_with_break {
            // Only auto-break the *non-inherited* axis if it still overflows its available space.
            if !inherited_h && paper_w > max_paper[0] + 1e-3 {
                let ([bw, _], brks) = compute_auto_break_for_size([ms[0], 1.0], scale, [max_paper[0], 1e6], template);
                paper_w = bw;
                extra_breaks.extend(brks);
            } else if !inherited_v && paper_h > max_paper[1] + 1e-3 {
                let ([_, bh], brks) = compute_auto_break_for_size([1.0, ms[1]], scale, [1e6, max_paper[1]], template);
                paper_h = bh;
                extra_breaks.extend(brks);
            }
        }
        return ([paper_w, paper_h], extra_breaks, true);
    }

    if fit_short_side_with_break {
        let (sz, brks) = compute_auto_break_for_size(ms, scale, max_paper, template);
        (sz, brks, false)
    } else {
        ([(ms[0] / scale).max(4.0), (ms[1] / scale).max(4.0)], Vec::new(), false)
    }
}

fn plan_base_view_placement(
    frame: &SmartViewFrame<'_>,
    area: mcadr_drawing::sheet::SheetRect,
    dir: ProjectionDirection,
    fit_short_side_with_break: bool,
    planned_view_count: u8,
) -> BasePlacementPlan {
    let page = frame.page;
    let template = frame.template;
    let default_scale = frame.default_scale;
    let body_bounds = frame.default_source.and_then(|s| s.body_bounds);
    let model_size = if let Ok(proj) = page.prepare_projection(dir) {
        let probe = ModelView {
            support: None,
            plane: None,
            parent: None,
            section: None,
            complex_section: None,
            auxiliary: None,
            local: None,
            detail: None,
            crop: None,
            local_sections: Vec::new(),
            breaks: Vec::new(),
            side: None,
            legacy_key: None,
            detached: false,
            id: Some(1),
            direction: dir,
            origin: [0.0, 0.0],
            scale: 1.0,
            label_note: None,
            label_offset: None,
            arrow_offset: None,
        };
        let sz = proj.view_size(&probe);
        if sz[0].is_finite() && sz[1].is_finite() && sz[0] > 1e-3 && sz[1] > 1e-3 {
            Some(sz)
        } else {
            body_bounds.and_then(|b| projected_bounds_model_mm(b, dir))
        }
    } else {
        body_bounds.and_then(|b| projected_bounds_model_mm(b, dir))
    };

    let Some([model_w, model_h]) = model_size else {
        return BasePlacementPlan { scale: default_scale.unwrap_or(1.0).max(0.05), paper_size: DEFAULT_BASE_SIZE_MM, breaks: Vec::new() };
    };

    let (frac_w, frac_h) = planned_view_budget(planned_view_count);
    let avail_w = (area.w * frac_w).max(20.0);
    let avail_h = (area.h * frac_h).max(20.0);
    let horizontal_long = model_w >= model_h;
    let long_len = model_w.max(model_h);
    let short_len = model_w.min(model_h);
    let short_avail = if horizontal_long { avail_h } else { avail_w };
    let elongated = long_len > 1.8 * short_len.max(1e-3);

    let scale = default_scale
        .unwrap_or_else(|| {
            if fit_short_side_with_break && elongated {
                // Fit the short side into the per-view budget; the long side shortens via PartBreak.
                let short_target = short_avail.max(12.0);
                mcadr_model::drawing::SCALE_DENOMINATORS
                    .iter()
                    .copied()
                    .find(|&s| short_len / s <= short_target)
                    .unwrap_or(*mcadr_model::drawing::SCALE_DENOMINATORS.last().unwrap_or(&200.0))
            } else {
                mcadr_model::drawing::SCALE_DENOMINATORS
                    .iter()
                    .copied()
                    .find(|&s| model_w / s <= avail_w && model_h / s <= avail_h)
                    .unwrap_or(*mcadr_model::drawing::SCALE_DENOMINATORS.last().unwrap_or(&200.0))
            }
        })
        .max(0.05);

    let (paper_size, breaks) = if fit_short_side_with_break {
        compute_auto_break_for_size([model_w, model_h], scale, [avail_w, avail_h], template)
    } else {
        ([(model_w / scale).max(4.0), (model_h / scale).max(4.0)], Vec::new())
    };

    BasePlacementPlan { scale, paper_size, breaks }
}

fn crop_from_points(bounds: Option<([f64; 2], [f64; 2])>, p0: [f64; 2], p1: [f64; 2]) -> (CropSide, f64) {
    let dx = p1[0] - p0[0];
    let dy = p1[1] - p0[1];
    let (side, mut pos) = if dx.abs() >= dy.abs() {
        if dx >= 0.0 { (CropSide::Right, p0[0]) } else { (CropSide::Left, p0[0]) }
    } else if dy >= 0.0 {
        (CropSide::Top, p0[1])
    } else {
        (CropSide::Bottom, p0[1])
    };
    if let Some((lo, hi)) = bounds {
        let margin = 1.0;
        pos = match side {
            CropSide::Left | CropSide::Right => pos.clamp(lo[0] + margin, (hi[0] - margin).max(lo[0] + margin)),
            CropSide::Bottom | CropSide::Top => pos.clamp(lo[1] + margin, (hi[1] - margin).max(lo[1] + margin)),
        };
    }
    (side, pos)
}

fn part_break_from_points(p0: [f64; 2], p1: [f64; 2]) -> (BreakAxis, f64, f64) {
    let dx = (p1[0] - p0[0]).abs();
    let dy = (p1[1] - p0[1]).abs();
    if dx >= dy {
        let (a, b) = if p0[0] <= p1[0] { (p0[0], p1[0]) } else { (p1[0], p0[0]) };
        let end = if (b - a).abs() < 1.0 { a + 1.0 } else { b };
        (BreakAxis::Horizontal, a, end)
    } else {
        let (a, b) = if p0[1] <= p1[1] { (p0[1], p1[1]) } else { (p1[1], p0[1]) };
        let end = if (b - a).abs() < 1.0 { a + 1.0 } else { b };
        (BreakAxis::Vertical, a, end)
    }
}

fn sheet_spec_from_json(sheet: &serde_json::Map<String, serde_json::Value>, template: &StandardTemplate) -> SheetSpec {
    let format = sheet.get("format").and_then(serde_json::Value::as_str).unwrap_or("A4").to_owned();
    let orientation = sheet
        .get("orientation")
        .and_then(|v| serde_json::from_value::<Orientation>(v.clone()).ok())
        .or_else(|| template.formats.get(&format).map(|fmt| fmt.default_orientation));
    let title_block = sheet.get("title_block").and_then(serde_json::Value::as_str).map(str::to_owned);
    let gap_mm = sheet.get("gap_mm").and_then(serde_json::Value::as_f64);
    SheetSpec { format, orientation, title_block, gap_mm, properties: std::collections::BTreeMap::new() }
}

fn resolve_default_source(drawing_path: &Path, doc: &mcadr_model::drawing::DrawingDocument, models: &super::OpenModels) -> Option<DefaultSourceInfo> {
    // 1. Reuse an existing view's source if any view is already placed.
    for s in 0..doc.sheets().len() {
        let entries = doc.sheets()[s].get("metadata").and_then(|m| m.get(mcadr_model::drawing::VIEWS_KEY)).and_then(serde_json::Value::as_array);
        if let Some(entries) = entries {
            for entry in entries {
                if let Some(key) = super::metadata_view_key(entry)
                    && let Ok(Some(src)) = doc.view_source(s, key)
                {
                    let model_path = drawing_path.parent().map_or_else(|| std::path::PathBuf::from(&src.document), |p| p.join(&src.document));
                    let body_bounds =
                        first_source_from_model(drawing_path, &model_path, src.level.as_deref(), models).and_then(|info| info.body_bounds);
                    return Some(DefaultSourceInfo { source: src, body_bounds });
                }
            }
        }
    }
    // 2. Fall back to the document-wide `source` model file.
    if let Some(rel) = doc.source() {
        let model_path = drawing_path.parent().map_or_else(|| std::path::PathBuf::from(rel), |p| p.join(rel));
        if let Some(info) = first_source_from_model(drawing_path, &model_path, None, models) {
            return Some(info);
        }
    }
    // 3. Fall back to the default / first open model.
    if let Some(open) = models.default_model().or_else(|| models.open_models().first())
        && let Some(info) = first_source_from_model(drawing_path, &open.path, open.level.as_deref(), models)
    {
        return Some(info);
    }
    None
}

fn first_source_from_model(drawing_path: &Path, model_path: &Path, level: Option<&str>, models: &super::OpenModels) -> Option<DefaultSourceInfo> {
    let disk;
    let model_doc = if let Some(doc) = models.lookup(model_path) {
        doc
    } else {
        disk = mcadr_model::parse_doc(&std::fs::read_to_string(model_path).ok()?).ok()?;
        &disk
    };
    let choices = ViewSource::choices(drawing_path, model_path, model_doc, level).ok()?;
    choices.outputs.into_iter().next().map(|(_, source, value)| {
        let body_bounds = value.body().map(|body| {
            let (lo, hi) = body.bounds();
            (lo.into(), hi.into())
        });
        DefaultSourceInfo { source, body_bounds }
    })
}

// ---------------------------------------------------------------------------
// Standalone integration: toolbar tile, toggle, config caching, commits
// ---------------------------------------------------------------------------

impl super::Standalone {
    pub(crate) fn smart_view_ready(&self) -> bool {
        self.preview_ready() && self.session.is_some() && !self.pages().is_empty()
    }

    pub(crate) fn smart_view_active(&self) -> bool {
        self.view.smart_view.is_some()
    }

    pub(crate) fn toggle_smart_view(&mut self) {
        let already = self.smart_view_active();
        self.cancel_command();
        if !already && self.smart_view_ready() {
            self.view.smart_view = Some(SmartViewTool::default());
        }
    }

    pub(super) fn smart_view_toolbar_tile(&mut self, ui: &mut egui::Ui, lang: &I18n) {
        let name = lang.t("act-drawing-smart-view", "Smart view");
        let hint = lang.t(
            "act-drawing-smart-view-about",
            "Context-aware view tool: base, projection, detail, local, section, crop and part break (Tab: mode, Space: slot)",
        );
        let active = self.smart_view_active();
        let enabled = self.smart_view_ready();
        if icons::tile(ui, name, hint, active, enabled, icons::view_smart).clicked() {
            self.toggle_smart_view();
        }
    }

    /// Compact parameter panel for the active Smart View tool (scale, short-side fit with
    /// automatic break, orientation / mode selection).
    pub(super) fn smart_view_panel(&mut self, ui: &mut egui::Ui, lang: &I18n) {
        if self.view.smart_view.is_none() {
            return;
        }
        let default_fit_short =
            self.view.smart_view.as_ref().and_then(|t| t.cached_sheet.as_ref()).is_none_or(|c| c.template.smart_view.fit_short_side_with_break);
        let default_view_count =
            self.view.smart_view.as_ref().and_then(|t| t.cached_sheet.as_ref()).map_or(3, |c| c.template.smart_view.planned_view_count);
        let has_selected_parent = self
            .view
            .selected_view
            .is_some_and(|(pi, key)| key != DimensionView::Flat && self.pages().get(pi).is_some_and(|p| p.views.iter().any(|v| v.key() == key)));

        const SCALE_CHOICES: &[(&str, f64)] = &[
            ("1:1", 1.0),
            ("1:2", 2.0),
            ("1:2.5", 2.5),
            ("1:4", 4.0),
            ("1:5", 5.0),
            ("1:10", 10.0),
            ("1:15", 15.0),
            ("1:20", 20.0),
            ("1:25", 25.0),
            ("1:50", 50.0),
            ("1:100", 100.0),
            ("2:1", 0.5),
            ("4:1", 0.25),
            ("5:1", 0.2),
        ];

        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.strong(lang.t("drawing-smart-view-panel-title", "View settings"));
            ui.horizontal(|ui| {
                ui.label(lang.t("drawing-smart-view-scale", "Scale:"));
                let selected_text =
                    self.view.scale.map(format_scale_ratio).unwrap_or_else(|| lang.t("drawing-smart-view-scale-auto", "Auto").to_owned());
                egui::ComboBox::from_id_salt("smart-view-scale-combo").selected_text(selected_text).width(88.0).show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.view.scale, None, lang.t("drawing-smart-view-scale-auto", "Auto"));
                    for &(label, val) in SCALE_CHOICES {
                        ui.selectable_value(&mut self.view.scale, Some(val), label);
                    }
                });
            });

            if let Some(tool) = self.view.smart_view.as_mut() {
                ui.horizontal(|ui| {
                    ui.label(lang.t("drawing-smart-view-count", "Views on sheet:"));
                    let mut count = tool.planned_views_override.unwrap_or(default_view_count);
                    for n in 1u8..=4 {
                        if ui.selectable_value(&mut count, n, format!("{n}")).clicked() {
                            tool.planned_views_override = Some(count);
                        }
                    }
                });

                let mut fit_short = tool.fit_short_side_override.unwrap_or(default_fit_short);
                if ui.checkbox(&mut fit_short, lang.t("drawing-smart-view-fit-short-break", "Fit by short side + auto-break")).changed() {
                    tool.fit_short_side_override = Some(fit_short);
                }

                if !has_selected_parent {
                    ui.label(lang.t("drawing-smart-view-orientation", "Orientation:"));
                    ui.horizontal_wrapped(|ui| {
                        for (idx, dir) in base_orientations().into_iter().enumerate() {
                            let selected = tool.base_orient_idx % 7 == idx;
                            if ui.selectable_label(selected, base_direction_label(dir, lang)).clicked() {
                                tool.base_orient_idx = idx;
                            }
                        }
                    });
                } else {
                    let inside_cycle = tool
                        .cached_sheet
                        .as_ref()
                        .map(|c| c.template.smart_view.effective_cycle())
                        .unwrap_or_else(|| SmartViewInsideMode::ALL.to_vec());
                    let inside_active = tool.prefer_inside_mode || !tool.inside_points.is_empty();

                    ui.label(lang.t("drawing-smart-view-outside-group", "Outside view:"));
                    ui.horizontal_wrapped(|ui| {
                        for mode in [OutsideMode::Projected, OutsideMode::Auxiliary, OutsideMode::Isometric] {
                            let selected = !inside_active && tool.outside_mode == mode;
                            if ui.selectable_label(selected, mode.label(lang)).clicked() {
                                tool.outside_mode = mode;
                                tool.prefer_inside_mode = false;
                                tool.inside_points.clear();
                                tool.closed_local_section = false;
                                tool.space_idx = None;
                            }
                        }
                    });

                    ui.label(lang.t("drawing-smart-view-inside-group", "Inside view (by points):"));
                    ui.horizontal_wrapped(|ui| {
                        for (idx, mode) in inside_cycle.iter().copied().enumerate() {
                            let selected = inside_active && (tool.inside_mode_idx % inside_cycle.len()) == idx;
                            if ui.selectable_label(selected, inside_mode_label(mode, lang)).clicked() {
                                tool.inside_mode_idx = idx;
                                tool.prefer_inside_mode = true;
                                tool.space_idx = None;
                            }
                        }
                    });
                }
            }
        });
    }

    pub(super) fn capture_smart_view_keys(&mut self, ui: &mut egui::Ui) {
        if self.view.smart_view.is_some() && !ui.ctx().text_edit_focused() {
            let (tab, space, enter) = ui.input_mut(|i| {
                let tab = i.consume_key(egui::Modifiers::NONE, egui::Key::Tab);
                let space = i.consume_key(egui::Modifiers::NONE, egui::Key::Space);
                let enter = i.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
                (tab, space, enter)
            });
            self.view.pending_smart_view_tab |= tab;
            self.view.pending_smart_view_space |= space;
            self.view.pending_smart_view_enter |= enter;
        }
    }

    pub(super) fn prepare_smart_view_context(&mut self, models: &super::OpenModels) {
        if self.view.smart_view.is_none() {
            return;
        }
        let generation = self.pages_generation;
        let selected = self.selected_sheet();
        let Some(doc) = self.doc() else { return };
        let sheet_name = doc.sheets().get(selected).and_then(|s| s.get("name")).and_then(serde_json::Value::as_str).map(str::to_owned);
        let needs_source = self.view.smart_view.as_ref().is_some_and(|t| t.cached_default_source(generation).is_none());
        let needs_sheet = sheet_name
            .as_deref()
            .is_some_and(|name| self.view.smart_view.as_ref().is_some_and(|t| t.cached_sheet_config(name, generation).is_none()));

        let resolved_source = if needs_source { Some(resolve_default_source(&self.path, doc, models)) } else { None };
        let resolved_sheet = if needs_sheet
            && let Some(name) = sheet_name
            && let Some(sheet) = doc.sheets().get(selected)
            && let Ok(template) = doc.sheet_standard(selected).or_else(|_| mcadr_model::drawing::load_standard("ESKD", None))
        {
            let spec = sheet_spec_from_json(sheet, &template);
            Some((name, spec, template))
        } else {
            None
        };

        if let Some(tool) = self.view.smart_view.as_mut() {
            if let Some(src) = resolved_source {
                tool.store_default_source(generation, src);
            }
            if let Some((name, spec, template)) = resolved_sheet {
                tool.store_sheet_config(name, generation, spec, template);
            }
        }
    }

    #[cfg(test)]
    pub(super) fn resolve_smart_view_sheet_config(&self, page_index: usize) -> (SheetSpec, StandardTemplate) {
        if let Some(page) = self.pages().get(page_index)
            && let Some(tool) = &self.view.smart_view
            && let Some((spec, template)) = tool.cached_sheet_config(&page.name, self.pages_generation)
        {
            return (spec.clone(), template.clone());
        }
        if let Some(doc) = self.doc()
            && let Some(page) = self.pages().get(page_index)
            && let Some(sheet_idx) = doc.sheets().iter().position(|s| s["name"] == page.name)
            && let Ok(template) = doc.sheet_standard(sheet_idx)
        {
            let spec = sheet_spec_from_json(&doc.sheets()[sheet_idx], &template);
            return (spec, template);
        }
        let template = mcadr_model::drawing::load_standard("ESKD", None).expect("built-in ESKD standard");
        let spec = SheetSpec {
            format: "A4".into(),
            orientation: Some(Orientation::Portrait),
            title_block: None,
            gap_mm: None,
            properties: std::collections::BTreeMap::new(),
        };
        (spec, template)
    }

    pub(super) fn apply_smart_view_commit(&mut self, page_name: &str, smart_commit: SmartViewCommit) {
        let Some(sheet) = self.doc().and_then(|doc| doc.sheets().iter().position(|s| s["name"] == page_name)) else {
            self.error = Some(format!("unknown drawing sheet `{page_name}`"));
            return;
        };
        let page_index = self.pages().iter().position(|p| p.name == page_name).unwrap_or(sheet);
        let stay_active = self.doc().and_then(|d| d.sheet_standard(sheet).ok()).is_none_or(|tpl| tpl.smart_view.stay_active_after_place);

        let added_key = match &smart_commit.commit {
            ToolCommit::AddView { view, .. } => Some(view.key()),
            _ => None,
        };
        let commit = smart_commit.commit.with_sheet(sheet);
        let result = match commit {
            ToolCommit::AddView { sheet, view } => self.session_edit(|session| session.add_view(sheet, *view, smart_commit.source.as_ref())),
            ToolCommit::SetCrop { sheet, view, crop } => self.session_edit(|session| session.set_view_crop(sheet, view, crop)),
            ToolCommit::SetPartBreaks { sheet, view, breaks, .. } => self.session_edit(|session| session.set_view_breaks(sheet, view, breaks)),
            ToolCommit::SetLocalSections { sheet, view, local_sections, .. } => {
                self.session_edit(|session| session.set_view_local_sections(sheet, view, local_sections))
            }
            other => {
                self.apply_view_tool_commit(other);
                return;
            }
        };

        if let Err(err) = result {
            self.error = Some(err);
            return;
        }

        if smart_commit.is_base {
            if let Some(new_key) = added_key {
                self.selected_sheet = sheet;
                self.view.selected_view = Some((page_index, new_key));
            }
            if stay_active {
                if let Some(tool) = &mut self.view.smart_view {
                    tool.reset_after_commit();
                }
            } else {
                self.view.smart_view = None;
            }
        } else {
            // Derived view or modifier: keep parent selected for rapid multi-projection chaining.
            if let Some(parent_key) = smart_commit.parent {
                self.view.selected_view = Some((page_index, parent_key));
            }
            if stay_active {
                if let Some(tool) = &mut self.view.smart_view {
                    tool.reset_after_commit();
                }
            } else {
                self.view.smart_view = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    use egui::{Color32, Event, Key, Modifiers, PointerButton, Pos2, Rect};
    use mcadr_drawing::sheet::SmartViewInsideMode;
    use mcadr_model::drawing::VIEWS_KEY;
    use mcadr_model::drawing::dimensions::DimensionView;

    use super::*;
    use crate::actions::{Act, Context};
    use crate::drawing::{OpenModels, Standalone};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("mcadr-smart-view-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn flange_drawing(
        dir: &Path,
        name: &str,
        inputs: serde_json::Value,
        views: serde_json::Value,
        standard_override: Option<serde_json::Value>,
    ) -> PathBuf {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/drawings");
        std::fs::copy(root.join("flange-drill.json"), dir.join("flange-drill.json")).unwrap();
        let mut metadata = serde_json::Map::new();
        if !views.as_array().is_some_and(Vec::is_empty) {
            metadata.insert(VIEWS_KEY.to_owned(), views);
        }
        if let Some(std_json) = standard_override {
            metadata.insert(mcadr_model::drawing::STANDARD_KEY.to_owned(), std_json);
        }
        let doc = serde_json::json!({
            "format": "mcadr-drawing/1",
            "source": "flange-drill.json",
            "sheets": [{
                "name": "sheet",
                "op": "drawing_sheet",
                "inputs": inputs,
                "standard": "ESKD",
                "format": "A4",
                "orientation": "landscape",
                "metadata": metadata
            }]
        });
        let path = dir.join(format!("{name}.drawing.json"));
        std::fs::write(&path, serde_json::to_string_pretty(&doc).unwrap()).unwrap();
        path
    }

    fn drawing_harness(path: PathBuf) -> egui_kittest::Harness<'static, Standalone> {
        let mut drawing = Standalone::open(path, egui::Context::default(), OpenModels::default());
        drawing.wait_preview();
        assert!(drawing.error_text().is_none(), "{:?}", drawing.error_text());
        let lang = I18n::of("en");
        let mut h = egui_kittest::Harness::builder().with_size([1360., 960.]).build_ui_state(
            move |ui, drawing: &mut Standalone| {
                drawing.show_with_sections(ui, &BTreeMap::new(), &lang, |_| None, OpenModels::default);
            },
            drawing,
        );
        h.run();
        h
    }

    fn wait_ready(h: &mut egui_kittest::Harness<'_, Standalone>) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            h.step();
            if h.state().preview_ready() {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "preview did not finish");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        h.run();
    }

    fn paper_rect(h: &egui_kittest::Harness<'_, Standalone>, index: usize) -> Rect {
        let mut papers: Vec<Rect> = h
            .output()
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(rect) if crate::drawing::is_paper_rect(rect) && rect.rect.width() > 100.0 => Some(rect.rect),
                _ => None,
            })
            .collect();
        papers.sort_by(|a, b| a.left().total_cmp(&b.left()));
        papers.get(index).copied().unwrap_or_else(|| panic!("sheet paper {index} was not drawn"))
    }

    fn screen_on(h: &egui_kittest::Harness<'_, Standalone>, index: usize, size: [f64; 2], [x, y]: [f64; 2]) -> Pos2 {
        let paper = paper_rect(h, index);
        egui::pos2(paper.left() + (x / size[0]) as f32 * paper.width(), paper.bottom() - (y / size[1]) as f32 * paper.height())
    }

    fn click_at(h: &mut egui_kittest::Harness<'_, Standalone>, pos: Pos2) {
        h.hover_at(pos);
        h.run();
        for pressed in [true, false] {
            h.event(Event::PointerButton { pos, pressed, button: PointerButton::Primary, modifiers: Modifiers::NONE });
            h.step();
        }
        h.run();
    }

    fn hover_at(h: &mut egui_kittest::Harness<'_, Standalone>, pos: Pos2) {
        h.hover_at(pos);
        h.run();
    }

    fn press_key(h: &mut egui_kittest::Harness<'_, Standalone>, key: Key) {
        h.event(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
        h.step();
        h.run();
    }

    fn select_view_by_click(h: &mut egui_kittest::Harness<'_, Standalone>, view_key: DimensionView) {
        let (size, center) = {
            let page = &h.state().pages()[0];
            let v = page.views.iter().find(|v| v.key() == view_key).expect("view present on page");
            let sz = page.view_size(v).expect("view size");
            (page.sheet.size_mm, [v.origin[0] + sz[0] * 0.5, v.origin[1] + sz[1] * 0.5])
        };
        let pos = screen_on(h, 0, size, center);
        click_at(h, pos);
        assert_eq!(h.state().selection(), Some((0, view_key)));
    }

    fn export_pdf_bytes_with_threads(path: &Path, threads: usize) -> Vec<u8> {
        let pdf_path = path.with_extension(format!("t{threads}.pdf"));
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
        pool.install(|| {
            mcadr_model::drawing::write_pdf_files([path], None, None, &pdf_path, Default::default()).unwrap();
        });
        let bytes = std::fs::read(&pdf_path).unwrap();
        let _ = std::fs::remove_file(&pdf_path);
        bytes
    }

    fn color_shapes_count(h: &egui_kittest::Harness<'_, Standalone>, color: Color32) -> usize {
        fn count(shape: &egui::Shape, color: Color32) -> usize {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().map(|s| count(s, color)).sum(),
                egui::Shape::LineSegment { stroke, .. } if stroke.color == color => 1,
                egui::Shape::Path(path) => {
                    let stroke_match = matches!(&path.stroke.color, egui::epaint::ColorMode::Solid(c) if *c == color);
                    usize::from(stroke_match)
                }
                _ => 0,
            }
        }
        h.output().shapes.iter().map(|c| count(&c.shape, color)).sum()
    }

    #[test]
    fn smart_view_action_key_a_no_conflict_with_pattern() {
        let sv = Act::DrawingSmartView.action();
        let pat = Act::Pattern.action();
        assert_eq!(sv.key.map(|k| k.logical_key), Some(Key::A));
        assert_eq!(sv.context, Context::Drawing);
        assert_eq!(pat.context, Context::ModelOrSketch);
        assert_ne!(sv.context, pat.context);
    }

    #[test]
    fn smart_view_empty_sheet_space_cycles_anchors_and_chains_projections() {
        let dir = TempDir::new("empty-chain");
        let path = flange_drawing(dir.path(), "empty", serde_json::json!([]), serde_json::json!([]), None);
        let mut h = drawing_harness(path);

        assert_eq!(h.state().pages()[0].views.len(), 0);
        h.state_mut().toggle_smart_view();
        h.run();
        assert!(h.state().smart_view_active());

        // Press Space twice to cycle through optimal ESKD format anchors.
        press_key(&mut h, Key::Space);
        assert_eq!(h.state().view.smart_view.as_ref().unwrap().space_idx, Some(0));
        press_key(&mut h, Key::Space);
        assert_eq!(h.state().view.smart_view.as_ref().unwrap().space_idx, Some(1));

        // Enter places the base view at anchor 2, keeps Smart View active, and selects the new view.
        press_key(&mut h, Key::Enter);
        wait_ready(&mut h);
        assert_eq!(h.state().pages()[0].views.len(), 1, "error: {:?}", h.state().error_text());
        assert!(h.state().smart_view_active(), "Smart View should stay active after base placement");
        let base_key = h.state().pages()[0].views[0].key();
        assert_eq!(h.state().selection(), Some((0, base_key)));

        // Chain a projection immediately: Space picks the first free projection slot, Enter places it.
        press_key(&mut h, Key::Space);
        assert_eq!(h.state().view.smart_view.as_ref().unwrap().space_idx, Some(0));
        press_key(&mut h, Key::Enter);
        wait_ready(&mut h);
        assert_eq!(h.state().pages()[0].views.len(), 2, "error: {:?}", h.state().error_text());
        assert!(h.state().smart_view_active());
    }

    #[test]
    fn smart_view_inside_view_tab_cycles_all_modes_and_respects_settings() {
        let dir = TempDir::new("inside-cycle");
        let path = flange_drawing(
            dir.path(),
            "cycle",
            serde_json::json!(["drill"]),
            serde_json::json!([{"id": 1, "direction": "front", "origin": [80.0, 90.0], "scale": 1.0}]),
            None,
        );
        let mut h = drawing_harness(path);
        select_view_by_click(&mut h, DimensionView::Instance(1));

        h.state_mut().toggle_smart_view();
        h.run();

        let (sheet_size, p0_paper, p1_paper) = {
            let page = &h.state().pages()[0];
            let v = &page.views[0];
            let sz = page.view_size(v).unwrap();
            let p0 = [v.origin[0] + sz[0] * 0.4, v.origin[1] + sz[1] * 0.5];
            let p1 = [v.origin[0] + sz[0] * 0.65, v.origin[1] + sz[1] * 0.5];
            (page.sheet.size_mm, p0, p1)
        };
        let s0 = screen_on(&h, 0, sheet_size, p0_paper);
        let s1 = screen_on(&h, 0, sheet_size, p1_paper);
        click_at(&mut h, s0);
        click_at(&mut h, s1);

        let expected = [
            SmartViewInsideMode::Detail,
            SmartViewInsideMode::DetailSection,
            SmartViewInsideMode::Local,
            SmartViewInsideMode::Section,
            SmartViewInsideMode::Crop,
            SmartViewInsideMode::PartBreak,
        ];
        for (i, want) in expected.iter().enumerate() {
            let tpl = h.state().resolve_smart_view_sheet_config(0).1;
            let got = h.state().view.smart_view.as_ref().unwrap().active_inside_mode(&tpl.smart_view);
            assert_eq!(got, *want, "step {i}");
            press_key(&mut h, Key::Tab);
        }

        // Wrapped back to Detail; place a Detail view via Space + Enter.
        press_key(&mut h, Key::Space);
        press_key(&mut h, Key::Enter);
        wait_ready(&mut h);
        assert_eq!(h.state().pages()[0].views.len(), 2, "error: {:?}", h.state().error_text());
        assert!(h.state().pages()[0].views[1].detail.is_some());

        // Apply a Crop modifier via Tab → Crop → Space. Parent stays selected after chaining.
        assert_eq!(h.state().selection(), Some((0, DimensionView::Instance(1))));
        click_at(&mut h, s0);
        click_at(&mut h, s1);
        for _ in 0..4 {
            press_key(&mut h, Key::Tab);
        }
        let tpl = h.state().resolve_smart_view_sheet_config(0).1;
        assert_eq!(h.state().view.smart_view.as_ref().unwrap().active_inside_mode(&tpl.smart_view), SmartViewInsideMode::Crop);
        press_key(&mut h, Key::Space);
        wait_ready(&mut h);
        assert!(h.state().pages()[0].views[0].crop.is_some(), "expected crop applied via Space");

        // Verify custom SmartViewSettings::inside_default = Section starts in Section.
        let mut custom_tpl = mcadr_model::drawing::load_standard("ESKD", None).unwrap();
        custom_tpl.smart_view.inside_default = SmartViewInsideMode::Section;
        let path2 = flange_drawing(
            dir.path(),
            "custom-default",
            serde_json::json!(["drill"]),
            serde_json::json!([{"id": 1, "direction": "front", "origin": [80.0, 90.0], "scale": 1.0}]),
            Some(serde_json::to_value(&custom_tpl).unwrap()),
        );
        let mut h2 = drawing_harness(path2);
        select_view_by_click(&mut h2, DimensionView::Instance(1));
        h2.state_mut().toggle_smart_view();
        h2.run();
        let tpl2 = h2.state().resolve_smart_view_sheet_config(0).1;
        assert_eq!(h2.state().view.smart_view.as_ref().unwrap().active_inside_mode(&tpl2.smart_view), SmartViewInsideMode::Section);
    }

    #[test]
    fn smart_view_esc_step_back_then_exit_and_undo_redo() {
        let dir = TempDir::new("esc-undo");
        let path = flange_drawing(
            dir.path(),
            "esc-undo",
            serde_json::json!(["drill"]),
            serde_json::json!([{"id": 1, "direction": "front", "origin": [80.0, 90.0], "scale": 1.0}]),
            None,
        );
        let mut h = drawing_harness(path);
        select_view_by_click(&mut h, DimensionView::Instance(1));
        h.state_mut().toggle_smart_view();
        h.run();

        let (sheet_size, p0_paper) = {
            let page = &h.state().pages()[0];
            let v = &page.views[0];
            let sz = page.view_size(v).unwrap();
            (page.sheet.size_mm, [v.origin[0] + sz[0] * 0.5, v.origin[1] + sz[1] * 0.5])
        };
        let s0 = screen_on(&h, 0, sheet_size, p0_paper);
        click_at(&mut h, s0);
        assert_eq!(h.state().view.smart_view.as_ref().unwrap().inside_points.len(), 1);

        // First Esc clears picked points and keeps Smart View active.
        press_key(&mut h, Key::Escape);
        assert!(h.state().smart_view_active());
        assert!(h.state().view.smart_view.as_ref().unwrap().inside_points.is_empty());

        // Second Esc exits Smart View completely.
        press_key(&mut h, Key::Escape);
        assert!(!h.state().smart_view_active());

        // Test Undo/Redo on a Smart View commit (1 step).
        h.state_mut().toggle_smart_view();
        h.run();
        press_key(&mut h, Key::Space);
        press_key(&mut h, Key::Enter);
        wait_ready(&mut h);
        assert_eq!(h.state().pages()[0].views.len(), 2);

        h.state_mut().undo().unwrap();
        wait_ready(&mut h);
        assert_eq!(h.state().pages()[0].views.len(), 1);

        h.state_mut().redo().unwrap();
        wait_ready(&mut h);
        assert_eq!(h.state().pages()[0].views.len(), 2);
        // Ensure preview shapes are rendered during hover when Smart View is active.
        h.state_mut().toggle_smart_view();
        h.run();
        let hover_pos = screen_on(&h, 0, sheet_size, [200.0, 120.0]);
        hover_at(&mut h, hover_pos);
        assert!(color_shapes_count(&h, Color32::from_rgb(0, 125, 190)) + color_shapes_count(&h, Color32::RED) > 0);
    }

    #[test]
    fn smart_view_pdf_determinism_1_4_16_threads() {
        let dir = TempDir::new("pdf-det");
        let path = flange_drawing(dir.path(), "det", serde_json::json!([]), serde_json::json!([]), None);
        let mut h = drawing_harness(path.clone());

        h.state_mut().toggle_smart_view();
        h.run();
        press_key(&mut h, Key::Space);
        press_key(&mut h, Key::Enter);
        wait_ready(&mut h);
        assert_eq!(h.state().pages()[0].views.len(), 1, "error: {:?}", h.state().error_text());

        press_key(&mut h, Key::Space);
        press_key(&mut h, Key::Enter);
        wait_ready(&mut h);
        assert_eq!(h.state().pages()[0].views.len(), 2, "error: {:?}", h.state().error_text());

        h.state_mut().save().unwrap();
        let pdf_1 = export_pdf_bytes_with_threads(&path, 1);
        let pdf_4 = export_pdf_bytes_with_threads(&path, 4);
        let pdf_16 = export_pdf_bytes_with_threads(&path, 16);
        assert!(!pdf_1.is_empty());
        assert_eq!(pdf_1, pdf_4, "PDF differed between 1 and 4 Rayon threads");
        assert_eq!(pdf_1, pdf_16, "PDF differed between 1 and 16 Rayon threads");
    }

    #[test]
    fn smart_view_detail_on_broken_parent_by_click() {
        let dir = TempDir::new("detail-broken-click");
        let path = flange_drawing(dir.path(), "detail_broken", serde_json::json!([]), serde_json::json!([]), None);
        let mut h = drawing_harness(path);
        h.state_mut().toggle_smart_view();
        h.run();
        // Place base view via Space + Enter (per-view source).
        press_key(&mut h, Key::Space);
        press_key(&mut h, Key::Enter);
        wait_ready(&mut h);
        assert_eq!(h.state().error_text(), None, "base view error: {:?}", h.state().error_text());
        assert_eq!(h.state().pages()[0].views.len(), 1);

        let (sheet_size, p0_paper, p1_paper, outside_paper) = {
            let page = &h.state().pages()[0];
            let v = &page.views[0];
            let sz = page.view_size(v).unwrap();
            let p0 = [v.origin[0] + sz[0] * 0.5, v.origin[1] + sz[1] * 0.2];
            let p1 = [v.origin[0] + sz[0] * 0.85, v.origin[1] + sz[1] * 0.2];
            let outside = [150.0, 120.0];
            (page.sheet.size_mm, p0, p1, outside)
        };
        let s0 = screen_on(&h, 0, sheet_size, p0_paper);
        let s1 = screen_on(&h, 0, sheet_size, p1_paper);
        let sout = screen_on(&h, 0, sheet_size, outside_paper);
        click_at(&mut h, s0);
        assert_eq!(h.state().view.smart_view.as_ref().unwrap().inside_points.len(), 1);
        click_at(&mut h, s1);
        assert_eq!(h.state().view.smart_view.as_ref().unwrap().inside_points.len(), 2);
        hover_at(&mut h, sout);
        assert_eq!(h.state().view.smart_view.as_ref().unwrap().inside_points.len(), 2, "hover outside must keep 2 points");
        click_at(&mut h, sout);
        wait_ready(&mut h);
        assert_eq!(h.state().error_text(), None, "unexpected error: {:?}", h.state().error_text());
        assert_eq!(h.state().pages()[0].views.len(), 2, "detail view should be added");
        assert!(h.state().pages()[0].views[1].detail.is_some());
        assert!(h.state().pages()[0].detail_callout(DimensionView::Instance(2)).is_some(), "callout missing");
    }

    #[test]
    fn smart_view_sheet_panel_tabs_exact_repro() {
        let dir = TempDir::new("sheet-panel-tabs-repro");
        let model_src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/sheet_panel_tabs.json");
        let model_dst = dir.path().join("sheet_panel_tabs.json");
        std::fs::copy(&model_src, &model_dst).unwrap();
        let drawing_path = dir.path().join("sheet_panel_tabs.mdw");
        std::fs::write(
            &drawing_path,
            serde_json::json!({
                "format": "mcadr-drawing/1",
                "source": "sheet_panel_tabs.json",
                "sheets": [{
                    "name": "sheet",
                    "op": "drawing_sheet",
                    "inputs": [],
                    "standard": "ESKD",
                    "format": "A4",
                    "orientation": "portrait",
                    "metadata": { VIEWS_KEY: [] }
                }]
            })
            .to_string(),
        )
        .unwrap();
        let mut h = drawing_harness(drawing_path);
        h.state_mut().toggle_smart_view();
        h.run();
        // Place base view (Front, auto-scaled + auto-broken), then Below (Top) and Right (Left).
        press_key(&mut h, Key::Space);
        press_key(&mut h, Key::Enter);
        wait_ready(&mut h);
        // Chain 2 projections via Space + Enter (Right, then Below).
        press_key(&mut h, Key::Space);
        press_key(&mut h, Key::Enter);
        wait_ready(&mut h);
        press_key(&mut h, Key::Space);
        press_key(&mut h, Key::Enter);
        wait_ready(&mut h);
        assert_eq!(h.state().pages()[0].views.len(), 3);

        // Place Detail view by 2 clicks inside base view + 1 click at bottom-right.
        let (sheet_size, p0_paper, p1_paper, place_paper) = {
            let page = &h.state().pages()[0];
            let v = &page.views[0];
            let sz = page.view_size(v).unwrap();
            let p0 = [v.origin[0] + sz[0] * 0.75, v.origin[1] + sz[1] * 0.15];
            let p1 = [v.origin[0] + sz[0] * 0.95, v.origin[1] + sz[1] * 0.15];
            let place = [155.0, 105.0];
            (page.sheet.size_mm, p0, p1, place)
        };
        let s0 = screen_on(&h, 0, sheet_size, p0_paper);
        let s1 = screen_on(&h, 0, sheet_size, p1_paper);
        let splace = screen_on(&h, 0, sheet_size, place_paper);
        click_at(&mut h, s0);
        click_at(&mut h, s1);
        hover_at(&mut h, splace);
        click_at(&mut h, splace);
        wait_ready(&mut h);
        let page = &h.state().pages()[0];
        assert_eq!(h.state().error_text(), None);
        assert_eq!(page.views.len(), 4);
        assert!(page.detail_callout(DimensionView::Instance(4)).is_some());
    }
}
