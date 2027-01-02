//! Paper preview of the same laid-out drawing exported to PDF.

use mcadr_model::drawing::{DrawingDocument, DrawingPreview, DrawingSession, ProjectionDirection, VIEWS_KEY};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use egui::{Color32, Pos2, Rect, Stroke, Vec2};
use mcadr_brep::TopoId;
use mcadr_drawing::dimension::NumberPlacement;
use mcadr_drawing::font::FontStore;
use mcadr_drawing::pdf::Geometry;
use mcadr_drawing::roughness::RoughnessDesignation;
use mcadr_drawing::tolerance::GeneralTolerance;
use mcadr_model::drawing::dimensions::{
    CurveRotation, DimensionView, DrawingAnnotation, LeaderAnnotation, METADATA_KEY, OverallRoughness, RoughnessAnnotation, RoughnessAttachment,
    TECHNICAL_REQUIREMENTS_KEY,
};
use mcadr_model::drawing::{
    BEND_LS_CALLOUT_KEY, BreakAxis, CropSide, DimensionOverlay, DrawingPage, HoleTableConfig, LocalSection, PartBreak, PlacedBendCallout,
    PlacedHoleCallout, STANDARD_KEY, SectionMarkGeometry, TABLE_KEY, ToleranceNote, ToleranceTableConfig, ToleranceZoneBoundary, ViewBreak,
};
use serde::Deserialize;
use serde_json::Value;

use crate::app::OpenModels;
use crate::canvas::Canvas;

mod creation;
mod dimensions;
mod leaders;
mod placement;
mod roughness;
mod sketch_view;
mod smart_dimension;
mod smart_view;
mod title_block_editor;
mod tolerance;
mod view_tools;
use dimensions::DimensionTool;
pub(crate) use dimensions::view_label;
pub(crate) use placement::{Control, DirectionPick};
pub(crate) use view_tools::ViewToolKind;

use mcadr_drawing::sheet::{DrawingElement, HoleSummaryMarker, HoleSummarySymbol, HoleTableMode, HoleTableSortOrder, LayerAssignments};
/// Shared button for triggering automatic 3D bend dimensioning on the current drawing sheet.
pub(crate) fn auto_dimension_bends_button(ui: &mut egui::Ui, lang: &crate::i18n::I18n, enabled: bool) -> bool {
    let label = lang.t("drawing-auto-dimension-bends", "Auto-dimension bends on views");
    let hint = lang.t(
        "drawing-auto-dimension-bends-hint",
        "Automatically place missing bend, flange, angle, radius and thickness dimensions on 3D views of the sheet",
    );
    ui.horizontal_wrapped(|ui| {
        let clicked = crate::icons::button(ui, crate::icons::Icon::Dimension, label, hint, enabled).clicked();
        ui.add(egui::Label::new(label).wrap()).on_hover_text(hint);
        clicked
    })
    .inner
}

fn auto_layout_flat_button(ui: &mut egui::Ui, lang: &crate::i18n::I18n) -> bool {
    let label = lang.t("drawing-auto-layout-flat", "Auto-layout flat pattern");
    let hint = lang.t("drawing-auto-layout-flat-hint", "Orient the flat pattern, pick a standard ESKD scale, add auto-breaks, or move to sheet 2");
    ui.horizontal_wrapped(|ui| {
        let clicked = crate::icons::button(ui, crate::icons::Icon::Flat, label, hint, true).clicked();
        ui.add(egui::Label::new(label).wrap()).on_hover_text(hint);
        clicked
    })
    .inner
}

fn auto_layout_sheet_button(ui: &mut egui::Ui, lang: &crate::i18n::I18n) -> bool {
    let label = lang.t("drawing-auto-layout-sheet", "Auto-layout sheet");
    let hint = lang.t("drawing-auto-layout-sheet-hint", "Auto-layout flat pattern and dimension 3D bends on this sheet in one step");
    ui.horizontal_wrapped(|ui| {
        let clicked = crate::icons::button(ui, crate::icons::Icon::Standard, label, hint, true).clicked();
        ui.add(egui::Label::new(label).wrap()).on_hover_text(hint);
        clicked
    })
    .inner
}

/// Result of a click in the non-intrusive norm-control panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NormcontrolUiAction {
    SelectAnnotation(usize),
    Mute { key: String },
    ClearMuted,
}

fn normcontrol_issue_annotations(issue: &mcadr_model::drawing::automation::NormcontrolIssue) -> Vec<usize> {
    use mcadr_model::drawing::automation::{BendCollisionTarget, HoleCollisionTarget, NormcontrolIssue};
    match issue {
        NormcontrolIssue::DuplicateDimension { first_annotation, second_annotation } => {
            vec![*first_annotation, *second_annotation]
        }
        NormcontrolIssue::ClosedDimensionChain { annotations, .. } => annotations.clone(),
        NormcontrolIssue::MachinedUnmachinedMultipleLinks { annotations, .. } => annotations.clone(),
        NormcontrolIssue::ReferenceOrApproxHasTolerance { annotation }
        | NormcontrolIssue::ToleranceFieldNeedsNumericValues { annotation, .. }
        | NormcontrolIssue::AngularDimensionFieldTolerance { annotation } => vec![*annotation],
        NormcontrolIssue::HoleDuplicateDimension { annotation, .. } => vec![*annotation],
        NormcontrolIssue::BendCalloutCollision { target: BendCollisionTarget::Dimension(index), .. } => vec![*index],
        NormcontrolIssue::HoleCalloutCollision { target: HoleCollisionTarget::Dimension(index), .. } => vec![*index],
        NormcontrolIssue::RoughnessDuplicateOverall { annotation }
        | NormcontrolIssue::RoughnessLocalWithoutExceptionBracket { annotation }
        | NormcontrolIssue::RoughnessLostBinding { annotation }
        | NormcontrolIssue::RoughnessCollision { annotation, .. } => vec![*annotation],
        NormcontrolIssue::SheetThicknessDuplicate { annotations } => annotations.clone(),
        _ => Vec::new(),
    }
}

/// Compact norm-control indicator and expandable issue list on a sheet panel.
pub(crate) fn normcontrol_panel(
    ui: &mut egui::Ui,
    lang: &crate::i18n::I18n,
    page: &DrawingPage,
    selected_annotation: Option<usize>,
) -> Option<NormcontrolUiAction> {
    if page.automation_settings().normcontrol_hint_mode == mcadr_drawing::sheet::NormcontrolHintMode::Quiet {
        return None;
    }
    let report = mcadr_model::drawing::automation::analyze_leaders_and_tt_normcontrol(page, &page.automation_settings());
    let mut action = None;
    ui.group(|ui| {
        let ok_text = lang.t("drawing-normcontrol-ok", "Нормоконтроль: ОК");
        let title = if report.issues.is_empty() {
            ok_text.to_owned()
        } else {
            lang.f("drawing-normcontrol-count", "Нормоконтроль: { $count }", &[("count", &report.issues.len().to_string())])
        };
        egui::CollapsingHeader::new(title).id_salt("drawing-normcontrol-panel").default_open(true).show(ui, |ui| {
            for issue in &report.issues {
                let text = leaders::normcontrol_issue_text(lang, issue);
                let annotations = normcontrol_issue_annotations(issue);
                ui.horizontal_wrapped(|ui| {
                    let selected = annotations.iter().any(|index| selected_annotation == Some(*index));
                    let label = if annotations.is_empty() { ui.label(text) } else { ui.selectable_label(selected, text) };
                    if label.clicked()
                        && let Some(index) = annotations.first().copied()
                    {
                        action = Some(NormcontrolUiAction::SelectAnnotation(index));
                    }
                    let hide = lang.t("drawing-normcontrol-hide", "Скрыть");
                    if ui.small_button(hide).clicked() {
                        action = Some(NormcontrolUiAction::Mute { key: issue.stable_key() });
                    }
                });
            }
            let hidden = report.muted.len().max(page.muted_normcontrol_issues.len());
            if hidden > 0 {
                let label = lang.f("drawing-normcontrol-show-hidden", "Показать скрытые ({ $count })", &[("count", &hidden.to_string())]);
                if ui.button(label).clicked() {
                    action = Some(NormcontrolUiAction::ClearMuted);
                }
            }
        });
    });
    action
}

pub(crate) const SELECTED: Color32 = Color32::from_rgb(225, 106, 32);

pub type PreviewResult = Arc<Result<Preview, String>>;

#[derive(Default)]
pub struct Cache {
    values: Vec<(TopoId, Option<mcadr_graph::ValueRef>, [Option<serde_json::Value>; 4])>,
    preview: Option<PreviewResult>,
}

impl Cache {
    pub fn update(&mut self, session: &mcadr_model::Session) -> PreviewResult {
        let nodes = session.graph().nodes();
        // A linked source can depend on features and parameters outside the sheet's inputs.
        // Rebuild on worker updates, keeping the resulting preview for all UI frames.
        if nodes.iter().any(|n| matches!(n.op, mcadr_ops::Op::DrawingSheet { .. }) && n.metadata.contains_key(TABLE_KEY)) {
            self.preview = None;
            self.values.clear();
            return Arc::new(Preview::new(session));
        }
        let evaluated = &session.evaluation().results;
        let values: Vec<_> = nodes
            .iter()
            .enumerate()
            .filter(|(_, node)| matches!(node.op, mcadr_ops::Op::DrawingSheet { .. } | mcadr_ops::Op::Plane { .. }))
            .flat_map(|(index, node)| std::iter::once(index).chain(node.inputs.iter().map(|&input| input as usize)))
            .map(|index| {
                (
                    nodes[index].id,
                    evaluated[index].as_ref().ok().cloned(),
                    [METADATA_KEY, TECHNICAL_REQUIREMENTS_KEY, STANDARD_KEY, mcadr_model::drawing::VIEWS_KEY]
                        .map(|key| nodes[index].metadata.get(key)),
                )
            })
            .collect();
        if let Some(preview) = &self.preview
            && preview.is_ok()
            && values.iter().all(|(_, value, _)| value.is_some())
            && values.len() == self.values.len()
            && values.iter().zip(&self.values).all(|((id, value, metadata), (old_id, old_value, old_metadata))| {
                id == old_id
                    && metadata.iter().zip(old_metadata).all(|(new, old)| *new == old.as_ref())
                    && match (value, old_value) {
                        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                        (None, None) => true,
                        _ => false,
                    }
            })
        {
            return preview.clone();
        }
        let preview = Arc::new(Preview::new(session));
        self.values = values.into_iter().map(|(id, value, metadata)| (id, value, metadata.map(|v| v.cloned()))).collect();
        self.preview = Some(preview.clone());
        preview
    }
}

struct ViewMove {
    page: usize,
    selected: DimensionView,
    family: BTreeSet<DimensionView>,
    start: [f64; 2],
    delta: [f64; 2],
    all: bool,
    axes: BTreeSet<usize>,
}

impl ViewMove {
    fn keys(&self) -> BTreeSet<DimensionView> {
        if self.all { self.family.clone() } else { BTreeSet::from([self.selected]) }
    }
}

struct DimensionDrag {
    page: usize,
    annotation: usize,
    original: DrawingAnnotation,
    start: [f64; 2],
    delta: [f64; 2],
    along: Option<[f64; 2]>,
    initial_offset: Option<f64>,
    shift: bool,
    number_placement: NumberPlacement,
    rotation: Option<CurveRotation>,
    rotation_angle: f64,
    rotation_last_angle: Option<f64>,
}

impl DimensionDrag {
    fn update_rotation(&mut self, local: [f64; 2], shift: bool) {
        self.shift = shift;
        let Some(rotation) = self.rotation else { return };
        let angle = libm::atan2(local[1] - rotation.center[1], local[0] - rotation.center[0]);
        if let Some(previous) = self.rotation_last_angle {
            let delta = (angle - previous + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI;
            if shift {
                self.rotation_angle += delta;
            }
        }
        self.rotation_last_angle = Some(angle);
    }

    fn candidate(&self) -> DrawingAnnotation {
        if self.shift
            && let Some(rotation) = self.rotation
            && self.rotation_angle != 0.0
            && let Some(rotated) = rotation.rotate(&self.original, self.rotation_angle)
        {
            return rotated;
        }
        let mut candidate = self.original.clone();
        candidate.set_number_placement(self.number_placement);
        let displacement = if self.shift || self.along.is_none() {
            self.delta
        } else {
            let along = self.along.unwrap_or([1.0, 0.0]);
            let normal = [-along[1], along[0]];
            let amount = self.delta[0] * normal[0] + self.delta[1] * normal[1];
            [normal[0] * amount, normal[1] * amount]
        };
        let [x, y] = candidate.placement();
        candidate.set_placement([x + displacement[0], y + displacement[1]]);
        if displacement != [0.0, 0.0]
            && let DrawingAnnotation::Roughness(roughness) = &mut candidate
            && !matches!(roughness.attachment, RoughnessAttachment::Standalone)
        {
            roughness.leader = true;
        }
        if self.shift
            && let Some(along) = self.along
        {
            let initial = self.initial_offset.unwrap_or(0.0);
            let shift = self.delta[0] * along[0] + self.delta[1] * along[1];
            candidate.set_label_offset(Some(initial + shift));
        }
        candidate
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TableDragKind {
    Bend,
    Hole,
    Tolerance,
}

struct TableDrag {
    kind: TableDragKind,
    page: usize,
    origin: [f64; 2],
    size: [f64; 2],
    frame: mcadr_drawing::sheet::SheetRect,
    start: [f64; 2],
    delta: [f64; 2],
}

impl TableDrag {
    fn clamped_origin(&self) -> [f64; 2] {
        let max_x = (self.frame.x + self.frame.w - self.size[0]).max(self.frame.x);
        let max_y = (self.frame.y + self.frame.h - self.size[1]).max(self.frame.y);
        [(self.origin[0] + self.delta[0]).clamp(self.frame.x, max_x), (self.origin[1] + self.delta[1]).clamp(self.frame.y, max_y)]
    }
}

struct BendCalloutDrag {
    page: usize,
    key: String,
    callout: PlacedBendCallout,
    start_paper: [f64; 2],
    delta: [f64; 2],
}

impl BendCalloutDrag {
    fn placement(&self) -> [f64; 2] {
        [self.callout.placement[0] + self.delta[0], self.callout.placement[1] + self.delta[1]]
    }
}

struct HoleCalloutDrag {
    page: usize,
    key: String,
    callout: PlacedHoleCallout,
    start_paper: [f64; 2],
    delta: [f64; 2],
}

impl HoleCalloutDrag {
    fn placement(&self) -> [f64; 2] {
        [self.callout.placement[0] + self.delta[0], self.callout.placement[1] + self.delta[1]]
    }
}

struct OverallRoughnessDrag {
    page: usize,
    start: [f64; 2],
    base_placement: [f64; 2],
    delta: [f64; 2],
}

struct FlatDrag {
    page: usize,
    origin: [f64; 2],
    rect: [f64; 4],
    frame: mcadr_drawing::sheet::SheetRect,
    start: [f64; 2],
    delta: [f64; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BreakDragMode {
    Start,
    End,
    Both,
}

struct BreakDrag {
    page: usize,
    view: DimensionView,
    axis: BreakAxis,
    mode: BreakDragMode,
    start_model: f64,
    end_model: f64,
    rect: [f64; 4],
    start_paper: [f64; 2],
    delta_paper: [f64; 2],
    scale: f64,
}

fn break_drag_edge(axis: BreakAxis, rect: [f64; 4], local: [f64; 2]) -> BreakDragMode {
    match axis {
        BreakAxis::Horizontal => {
            let mid_x = rect[0] + rect[2] * 0.5;
            if local[0] < mid_x { BreakDragMode::Start } else { BreakDragMode::End }
        }
        BreakAxis::Vertical => {
            let mid_y = rect[1] + rect[3] * 0.5;
            if local[1] < mid_y { BreakDragMode::Start } else { BreakDragMode::End }
        }
    }
}

fn break_edge_segment(axis: BreakAxis, rect: [f64; 4], mode: BreakDragMode) -> Option<[[f64; 2]; 2]> {
    match (axis, mode) {
        (BreakAxis::Horizontal, BreakDragMode::Start) => Some([[rect[0], rect[1]], [rect[0], rect[1] + rect[3]]]),
        (BreakAxis::Horizontal, BreakDragMode::End) => Some([[rect[0] + rect[2], rect[1]], [rect[0] + rect[2], rect[1] + rect[3]]]),
        (BreakAxis::Vertical, BreakDragMode::Start) => Some([[rect[0], rect[1]], [rect[0] + rect[2], rect[1]]]),
        (BreakAxis::Vertical, BreakDragMode::End) => Some([[rect[0], rect[1] + rect[3]], [rect[0] + rect[2], rect[1] + rect[3]]]),
        (_, BreakDragMode::Both) => None,
    }
}

fn break_matches(a: BreakAxis, s0: f64, e0: f64, b: BreakAxis, s1: f64, e1: f64) -> bool {
    a == b && (s0 - s1).abs() < 1e-6 && (e0 - e1).abs() < 1e-6
}

fn hit_break_on_page(page: &DrawingPage, pos: Pos2, point: impl Fn([f64; 2]) -> Pos2) -> Option<(DimensionView, BreakAxis, f64, f64, [f64; 4])> {
    for view_key in page.views.iter().map(|v| v.key()).chain(page.has_flat_view.then_some(DimensionView::Flat)) {
        for (axis, start, end, rect) in page.part_break_rects(view_key) {
            if paper_rect_screen(rect, &point).contains(pos) {
                return Some((view_key, axis, start, end, rect));
            }
        }
    }
    None
}

impl FlatDrag {
    fn clamped_delta(&self) -> [f64; 2] {
        let dx = if self.rect[2] <= self.frame.w {
            let min_dx = self.frame.x - self.rect[0];
            let max_dx = self.frame.x + self.frame.w - self.rect[2] - self.rect[0];
            self.delta[0].clamp(min_dx, max_dx)
        } else {
            self.delta[0]
        };
        let dy = if self.rect[3] <= self.frame.h {
            let min_dy = self.frame.y - self.rect[1];
            let max_dy = self.frame.y + self.frame.h - self.rect[3] - self.rect[1];
            self.delta[1].clamp(min_dy, max_dy)
        } else {
            self.delta[1]
        };
        [dx, dy]
    }
}

fn paper_rect_screen(rect_mm: [f64; 4], point: impl Fn([f64; 2]) -> Pos2) -> Rect {
    Rect::from_two_pos(point([rect_mm[0], rect_mm[1]]), point([rect_mm[0] + rect_mm[2], rect_mm[1] + rect_mm[3]]))
}

const CALLOUT_RECT_PADDING_PX: f32 = 2.5;

/// Visible bend callout under `pos`: its shelf box first, then its leader leg.
fn bend_callout_hit<'a>(page: &'a DrawingPage, pos: Pos2, point: &impl Fn([f64; 2]) -> Pos2) -> Option<&'a PlacedBendCallout> {
    const LEG_TOLERANCE_PX: f32 = 6.0;
    for callout in &page.bend_callouts {
        if !callout.hidden && paper_rect_screen(callout.rect, point).expand(CALLOUT_RECT_PADDING_PX).contains(pos) {
            return Some(callout);
        }
    }
    let mut best: Option<(f32, &'a PlacedBendCallout)> = None;
    for callout in &page.bend_callouts {
        if callout.hidden {
            continue;
        }
        let distance = path_distance_sq(pos, &[point(callout.tip), point(callout.placement)]);
        if distance <= LEG_TOLERANCE_PX * LEG_TOLERANCE_PX && best.is_none_or(|(best_distance, _)| distance < best_distance) {
            best = Some((distance, callout));
        }
    }
    best.map(|(_, callout)| callout)
}

/// Visible hole designation under `pos`: its frame only, since designations have no leader.
fn hole_callout_hit<'a>(page: &'a DrawingPage, pos: Pos2, point: &impl Fn([f64; 2]) -> Pos2) -> Option<&'a PlacedHoleCallout> {
    page.hole_callouts.iter().find(|callout| !callout.hidden && paper_rect_screen(callout.rect, point).expand(CALLOUT_RECT_PADDING_PX).contains(pos))
}

/// Localized label of a hole summary sign.
fn hole_symbol_label(lang: &crate::i18n::I18n, symbol: HoleSummarySymbol) -> &str {
    match symbol {
        HoleSummarySymbol::Quadrant => lang.t("drawing-hole-symbol-quadrant", "quadrant (top-right)"),
        HoleSummarySymbol::Half => lang.t("drawing-hole-symbol-half", "right half"),
        HoleSummarySymbol::ThreeQuarters => lang.t("drawing-hole-symbol-three-quarters", "three quarters (except top-left)"),
        HoleSummarySymbol::Diagonals => lang.t("drawing-hole-symbol-diagonals", "diagonals (top-left & bottom-right)"),
    }
}

/// Header and tree row text of one placed hole designation.
fn hole_callout_label(lang: &crate::i18n::I18n, callout: &PlacedHoleCallout) -> String {
    if callout.symbol.is_some() {
        return hole_callout_title(lang, callout);
    }
    let text = if callout.text.trim().is_empty() { callout.number.to_string() } else { callout.text.clone() };
    lang.f("drawing-hole-callout-row", "{ $text } — hole designation", &[("text", text.as_str())])
}

/// Short title of one hole designation inside the note editor heading.
fn hole_callout_title(lang: &crate::i18n::I18n, callout: &PlacedHoleCallout) -> String {
    if let Some(symbol) = callout.symbol {
        let symbol = hole_symbol_label(lang, symbol);
        return lang.f("drawing-hole-callout-row-symbol", "Hole designation: { $symbol }", &[("symbol", symbol)]);
    }
    if !callout.text.trim().is_empty() { callout.text.clone() } else { callout.number.to_string() }
}

enum NotePopupOutcome {
    Keep,
    Commit(Option<String>),
    Reset,
    Cancel,
}

#[allow(clippy::too_many_arguments)]
fn show_note_popup(
    ui: &mut egui::Ui,
    view: &DrawingView,
    rect: Rect,
    title: &str,
    kind_label: &str,
    hint: &str,
    area_id: &str,
    input_salt: &str,
    note: &mut String,
    anchor_mm: [f64; 2],
    origin_x_mm: f64,
    focus_requested: &mut bool,
    is_manual: bool,
    reset_label: &str,
    apply_label: &str,
    cancel_label: &str,
) -> NotePopupOutcome {
    let screen_anchor = view.canvas.screen(rect, [anchor_mm[0] + origin_x_mm, anchor_mm[1]]);
    let popup_pos = egui::pos2(
        (screen_anchor.x - 110.0).clamp(rect.left() + 4.0, (rect.right() - 240.0).max(rect.left() + 4.0)),
        (screen_anchor.y + 6.0).clamp(rect.top() + 4.0, (rect.bottom() - 96.0).max(rect.top() + 4.0)),
    );
    let mut commit = false;
    let mut cancel = ui.input(|i| i.key_pressed(egui::Key::Escape));
    let mut reset = false;
    let just_opened = *focus_requested;
    let area_resp = egui::Area::new(egui::Id::new(area_id)).order(egui::Order::Foreground).fixed_pos(popup_pos).show(ui.ctx(), |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            let heading = format!("{title} — {kind_label}");
            ui.label(egui::RichText::new(heading).small().strong());
            ui.horizontal(|ui| {
                let text_resp = ui.add(egui::TextEdit::singleline(note).id_salt(input_salt).hint_text(hint).desired_width(160.0));
                if *focus_requested {
                    text_resp.request_focus();
                    *focus_requested = false;
                }
                if crate::icons::button(ui, crate::icons::Icon::Done, apply_label, apply_label, true).clicked() {
                    commit = true;
                }
                if crate::icons::button(ui, crate::icons::Icon::Failed, cancel_label, cancel_label, true).clicked() {
                    cancel = true;
                }
                if (text_resp.has_focus() || text_resp.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    commit = true;
                }
            });
            if is_manual && ui.button(reset_label).clicked() {
                reset = true;
            }
        });
    });
    if !cancel
        && !just_opened
        && ui.input(|i| i.pointer.any_pressed())
        && ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| !area_resp.response.rect.contains(p))
    {
        cancel = true;
    }
    if cancel {
        NotePopupOutcome::Cancel
    } else if commit {
        let trimmed = note.trim();
        NotePopupOutcome::Commit((!trimmed.is_empty()).then(|| trimmed.to_owned()))
    } else if reset {
        NotePopupOutcome::Reset
    } else {
        NotePopupOutcome::Keep
    }
}

fn paint_drag_preview(painter: &egui::Painter, preview_rect: Rect) {
    let stroke = Stroke::new(1.5, SELECTED);
    let corners = [preview_rect.left_top(), preview_rect.right_top(), preview_rect.right_bottom(), preview_rect.left_bottom()];
    for i in 0..4 {
        painter.add(egui::Shape::dashed_line(&[corners[i], corners[(i + 1) % 4]], stroke, 6.0, 4.0));
    }
    painter.rect_filled(preview_rect, 0.0, SELECTED.gamma_multiply(0.08));
}

#[allow(clippy::too_many_arguments)]
fn paint_overlay_preview(
    page: &DrawingPage,
    overlay: &DimensionOverlay,
    screen_colors: &BTreeMap<String, [u8; 3]>,
    dark_paper: bool,
    painter: &egui::Painter,
    fonts: &FontStore,
    text_galleys: &mut crate::fonts::GalleyCache,
    point: impl Fn([f64; 2]) -> Pos2,
    scale: f32,
) {
    for (stroke, _, active) in page.preview_strokes(overlay) {
        if !active {
            continue;
        }
        let width = (stroke.width_mm as f32 * scale).max(1.0);
        match stroke.geometry {
            Geometry::Line { from, to } => {
                let [from, to] = [point(from), point(to)];
                if stroke.round_caps && from == to {
                    painter.circle_filled(from, width * 0.5, SELECTED);
                } else {
                    painter.line_segment([from, to], Stroke::new(width, SELECTED));
                    if stroke.round_caps {
                        painter.circle_filled(from, width * 0.5, SELECTED);
                        painter.circle_filled(to, width * 0.5, SELECTED);
                    }
                }
            }
            Geometry::Triangle { points } => {
                let points = points.map(&point);
                painter.add(egui::Shape::convex_polygon(points.to_vec(), SELECTED, Stroke::NONE));
            }
            Geometry::Arc { center, radius_mm, start_rad, sweep_rad } => {
                let points = arc_points(center, radius_mm, start_rad, sweep_rad, &point);
                painter.add(egui::Shape::line(points, Stroke::new(width, SELECTED)));
            }
        }
    }
    let mut families = BTreeMap::new();
    for (text, active) in page.preview_texts(overlay) {
        if page.sheet.texts.iter().any(|base| std::ptr::eq(base, text)) {
            continue;
        }
        let Ok(face) = fonts.resolve_style(&text.style) else { continue };
        let color = if active { SELECTED } else { screen_color(page, screen_colors, text.element, dark_paper) };
        let family = families.entry(face.hash().0).or_insert_with(|| crate::fonts::project_family(painter.ctx(), face));
        if let Some(family) = family {
            crate::fonts::paint_placed_cached(painter, face, family.clone(), text, point(text.anchor), scale, color, text_galleys);
        }
    }
}

const DETAIL_SHELF_HANDLE_HIT_PX: f32 = 8.0;

struct DetailShelfDrag {
    page: usize,
    view: mcadr_model::drawing::dimensions::DimensionView,
    center: [f64; 2],
    radius_mm: f64,
    offset: [f64; 2],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ViewCalloutKind {
    Arrow,
    Label,
}

struct ViewCalloutDrag {
    page: usize,
    view: mcadr_model::drawing::dimensions::DimensionView,
    kind: ViewCalloutKind,
    start_paper: [f64; 2],
    base_offset: [f64; 2],
    delta: [f64; 2],
}

fn view_label_handle_mm(label: &mcadr_model::drawing::ViewLabelMark) -> [f64; 2] {
    [label.anchor[0] - 2.0, label.anchor[1] + label.height_mm * 0.5]
}

fn view_label_screen_rect(label: &mcadr_model::drawing::ViewLabelMark, point: &impl Fn([f64; 2]) -> Pos2) -> Rect {
    Rect::from_two_pos(point(label.anchor), point([label.anchor[0] + label.width_mm, label.anchor[1] + label.height_mm]))
}

fn text_screen_rect(text: &mcadr_drawing::sheet::PlacedText, point: &impl Fn([f64; 2]) -> Pos2) -> Rect {
    let (sin, cos) = libm::sincos(text.style.angle_deg.to_radians());
    let w = text.width_mm;
    let h = text.style.height_mm;
    let p0 = point(text.anchor);
    let mut rect = Rect::from_min_max(p0, p0);
    rect.extend_with(point([text.anchor[0] + w * cos, text.anchor[1] + w * sin]));
    rect.extend_with(point([text.anchor[0] - h * sin, text.anchor[1] + h * cos]));
    rect.extend_with(point([text.anchor[0] + w * cos - h * sin, text.anchor[1] + w * sin + h * cos]));
    rect
}

fn dimension_label_screen_rect(
    page: &DrawingPage,
    dim_index: usize,
    label: &mcadr_model::drawing::DimensionLabelMark,
    point: &impl Fn([f64; 2]) -> Pos2,
) -> Rect {
    if let Some(hit) = page.dimension_hits().iter().find(|h| h.annotation == dim_index) {
        let mut union: Option<Rect> = None;
        for index in hit.texts() {
            let Some(text) = page.sheet.texts.get(index) else { continue };
            let rect = text_screen_rect(text, point);
            union = Some(union.map_or(rect, |current| current.union(rect)));
        }
        if let Some(rect) = union {
            return rect;
        }
    }
    let hw = label.width_mm * 0.5;
    let hh = label.height_mm * 0.5;
    Rect::from_two_pos(point([label.center[0] - hw, label.center[1] - hh]), point([label.center[0] + hw, label.center[1] + hh]))
}

fn strip_trailing_note(text: &str, note: Option<&str>) -> String {
    if let Some(note) = note.map(str::trim).filter(|s| !s.is_empty())
        && let Some(prefix) = text.strip_suffix(note)
    {
        let trimmed = prefix.trim_end();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    text.to_owned()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToleranceSelection {
    General { page: usize },
    Zone { page: usize, index: usize },
    Note { page: usize, index: usize },
}

#[derive(Clone, PartialEq, Eq)]
enum LabelHit {
    View { page_index: usize, view_key: DimensionView },
    Dimension { page_index: usize, dim_index: usize },
    BendCallout { page_index: usize, key: String },
    HoleCallout { page_index: usize, key: String },
    BendTable { page_index: usize },
    HoleTable { page_index: usize },
    ToleranceTable { page_index: usize },
    ToleranceZone { page_index: usize, index: usize },
    ToleranceNote { page_index: usize, index: usize },
    GeneralTolerance { page_index: usize },
    OverallRoughness { page_index: usize },
    TechnicalRequirements { page_index: usize },
}

enum InlineNoteEdit {
    View {
        sheet_name: String,
        page_index: usize,
        view_key: DimensionView,
        title: String,
        note: String,
        anchor_mm: [f64; 2],
        origin_x_mm: f64,
        focus_requested: bool,
    },
    BendCallout {
        sheet_name: String,
        page_index: usize,
        key: String,
        title: String,
        note: String,
        anchor_mm: [f64; 2],
        origin_x_mm: f64,
        focus_requested: bool,
        is_manual: bool,
    },
    HoleCallout {
        sheet_name: String,
        page_index: usize,
        key: String,
        title: String,
        note: String,
        anchor_mm: [f64; 2],
        origin_x_mm: f64,
        focus_requested: bool,
        is_manual: bool,
    },
}

fn open_inline_view_note(view: &mut DrawingView, page: &DrawingPage, page_index: usize, view_key: DimensionView) {
    let Some(mark) = page.view_label(view_key) else { return };
    let note = page.views.iter().find(|v| v.key() == view_key).and_then(|v| v.label_note.as_deref());
    let title = strip_trailing_note(&mark.text, note);
    let anchor_mm = [mark.anchor[0] + mark.width_mm * 0.5, mark.anchor[1]];
    view.selected_view = Some((page_index, view_key));
    view.highlighted_view_label = Some((page_index, view_key));
    view.selected_break = None;
    view.selected_modifier = None;
    view.selected_dimension = None;
    view.selected_leader = None;
    view.selected_requirements = None;
    view.selected_table = None;
    view.selected_bend_callout = None;
    view.selected_hole_callout = None;
    view.label_context_menu = None;
    view.inline_note_edit = Some(InlineNoteEdit::View {
        sheet_name: page.name.clone(),
        page_index,
        view_key,
        title,
        note: note.unwrap_or_default().to_owned(),
        anchor_mm,
        origin_x_mm: page.sheet.origin_x_mm,
        focus_requested: true,
    });
}

fn open_bend_callout_note(view: &mut DrawingView, page: &DrawingPage, page_index: usize, key: &str) {
    let Some(callout) = page.bend_callouts.iter().find(|callout| callout.key == key) else { return };
    view.selected_view = None;
    view.selected_break = None;
    view.selected_modifier = None;
    view.selected_dimension = None;
    view.selected_leader = None;
    view.selected_requirements = None;
    view.selected_table = None;
    view.highlighted_view_label = None;
    view.selected_edge = None;
    view.selected_bend_callout = Some((page_index, key.to_owned()));
    view.selected_hole_callout = None;
    view.label_context_menu = None;
    view.inline_note_edit = Some(InlineNoteEdit::BendCallout {
        sheet_name: page.name.clone(),
        page_index,
        key: key.to_owned(),
        title: callout.text.clone(),
        note: callout.note.clone().unwrap_or_default(),
        anchor_mm: [callout.rect[0] + callout.rect[2] * 0.5, callout.rect[1]],
        origin_x_mm: page.sheet.origin_x_mm,
        focus_requested: true,
        is_manual: callout.is_manual,
    });
}

fn open_hole_callout_note(view: &mut DrawingView, page: &DrawingPage, page_index: usize, key: &str, lang: &crate::i18n::I18n) {
    let Some(callout) = page.hole_callouts.iter().find(|callout| callout.key == key) else { return };
    select_hole_callout_only(view, page_index, key.to_owned());
    view.label_context_menu = None;
    view.inline_note_edit = Some(InlineNoteEdit::HoleCallout {
        sheet_name: page.name.clone(),
        page_index,
        key: key.to_owned(),
        title: hole_callout_title(lang, callout),
        note: callout.note.clone().unwrap_or_default(),
        anchor_mm: [callout.rect[0] + callout.rect[2] * 0.5, callout.rect[1]],
        origin_x_mm: page.sheet.origin_x_mm,
        focus_requested: true,
        is_manual: callout.is_manual,
    });
}

fn open_dimension_editor(view: &mut DrawingView, page: &DrawingPage, page_index: usize, dim_index: usize) {
    let Some(original) = page.annotations().get(dim_index).cloned() else { return };
    if matches!(original, DrawingAnnotation::Leader(_)) {
        open_leader_editor(view, page, page_index, dim_index);
        return;
    }
    if matches!(original, DrawingAnnotation::Roughness(_)) {
        open_roughness_editor(view, page, page_index, dim_index);
        return;
    }
    let nominal = page
        .dimension_label(dim_index)
        .map(|mark| strip_trailing_note(&mark.text, original.note()))
        .unwrap_or_else(|| crate::drawing::dimensions::annotation_label(&crate::i18n::I18n::of("ru"), &original).to_owned());
    let editor = leaders::DimensionEditor::open(page, page_index, dim_index, original, nominal);
    view.selected_view = None;
    view.highlighted_view_label = None;
    view.selected_break = None;
    view.selected_modifier = None;
    view.selected_edge = None;
    view.selected_dimension = Some((page_index, dim_index));
    view.selected_leader = None;
    view.selected_requirements = None;
    view.selected_table = None;
    view.selected_tolerance_item = None;
    view.selected_bend_callout = None;
    view.selected_hole_callout = None;
    view.label_context_menu = None;
    view.dimension_editor = Some(editor);
}

/// What a click on the drawing sheet may pick when elements overlap (D520).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DrawingSelectionMode {
    #[default]
    All,
    Views,
    Dimensions,
    Leaders,
    Roughness,
    Tables,
}

impl DrawingSelectionMode {
    pub(crate) const ALL: [Self; 6] = [Self::All, Self::Views, Self::Dimensions, Self::Leaders, Self::Roughness, Self::Tables];

    pub(crate) fn allows_views(self) -> bool {
        matches!(self, Self::All | Self::Views)
    }

    pub(crate) fn allows_dimensions(self) -> bool {
        matches!(self, Self::All | Self::Dimensions)
    }

    pub(crate) fn allows_leaders(self) -> bool {
        matches!(self, Self::All | Self::Leaders)
    }

    pub(crate) fn allows_roughness(self) -> bool {
        matches!(self, Self::All | Self::Roughness)
    }

    pub(crate) fn allows_tables(self) -> bool {
        matches!(self, Self::All | Self::Tables)
    }
}

fn open_leader_editor(view: &mut DrawingView, page: &DrawingPage, page_index: usize, index: usize) {
    let Some(annotation) = page.annotations().get(index) else { return };
    let Some(editor) = leaders::LeaderEditor::open(page, page_index, index, annotation) else { return };
    view.selected_leader = Some((page_index, index));
    view.selected_view = None;
    view.selected_dimension = None;
    view.selected_requirements = None;
    view.selected_table = None;
    view.selected_bend_callout = None;
    view.selected_hole_callout = None;
    view.highlighted_view_label = None;
    view.label_context_menu = None;
    view.leader_editor = Some(editor);
}

fn open_roughness_editor(view: &mut DrawingView, page: &DrawingPage, page_index: usize, index: usize) {
    let Some(annotation) = page.annotations().get(index) else { return };
    let Some(editor) = roughness::RoughnessEditor::open(page_index, index, annotation) else { return };
    view.selected_dimension = Some((page_index, index));
    view.selected_leader = None;
    view.selected_view = None;
    view.selected_requirements = None;
    view.selected_table = None;
    view.selected_bend_callout = None;
    view.selected_hole_callout = None;
    view.selected_overall_roughness = None;
    view.highlighted_view_label = None;
    view.label_context_menu = None;
    view.roughness_editor = Some(editor);
}

fn open_overall_roughness_editor(view: &mut DrawingView, page: &DrawingPage, page_index: usize) {
    view.selected_overall_roughness = Some(page_index);
    view.selected_view = None;
    view.selected_dimension = None;
    view.selected_leader = None;
    view.selected_requirements = None;
    view.selected_table = None;
    view.selected_bend_callout = None;
    view.selected_hole_callout = None;
    view.highlighted_view_label = None;
    view.label_context_menu = None;
    view.overall_roughness_editor = Some(roughness::OverallRoughnessEditor::open(page_index, page));
}

fn open_general_tolerance_editor(view: &mut DrawingView, page_index: usize, current: Option<&GeneralTolerance>) {
    view.selected_tolerance_item = Some(ToleranceSelection::General { page: page_index });
    view.selected_view = None;
    view.selected_break = None;
    view.selected_modifier = None;
    view.selected_dimension = None;
    view.selected_leader = None;
    view.selected_requirements = None;
    view.selected_table = None;
    view.selected_bend_callout = None;
    view.selected_hole_callout = None;
    view.selected_overall_roughness = None;
    view.highlighted_view_label = None;
    view.label_context_menu = None;
    view.general_tolerance_editor = Some(tolerance::GeneralToleranceEditor::open(page_index, current));
}

fn open_tolerance_table_editor(view: &mut DrawingView, page: &DrawingPage, page_index: usize) {
    select_table_only(view, page_index, TABLE_INDEX_TOLERANCE);
    view.label_context_menu = None;
    view.inline_note_edit = None;
    view.hole_datum_pick = None;
    view.bend_table_editor = None;
    view.hole_table_editor = None;
    view.tolerance_table_editor = Some(TablePopup { page_index, sheet_name: page.name.clone(), just_opened: true, view: None });
}

fn open_hole_roughness_editor(view: &mut DrawingView, page_index: usize, key: String, current: Option<RoughnessDesignation>) {
    view.label_context_menu = None;
    view.hole_roughness_editor = Some(roughness::HoleGroupRoughnessEditor::open(page_index, key, current));
}

fn open_requirements_editor(view: &mut DrawingView, page: &DrawingPage, page_index: usize, viewport: Option<Rect>) {
    let viewport = viewport.or(view.last_viewport);
    let editor = leaders::RequirementsEditor::open(page, page_index, &mut view.canvas, viewport);
    view.selected_requirements = Some(page_index);
    view.selected_view = None;
    view.selected_dimension = None;
    view.selected_leader = None;
    view.selected_table = None;
    view.selected_bend_callout = None;
    view.selected_hole_callout = None;
    view.highlighted_view_label = None;
    view.label_context_menu = None;
    view.requirements_editor = Some(editor);
}

const TABLE_INDEX_BEND: usize = 0;
const TABLE_INDEX_LINKED: usize = 1;
const TABLE_INDEX_HOLE: usize = 2;
const TABLE_INDEX_TOLERANCE: usize = 3;

#[derive(Clone)]
struct TablePopup {
    page_index: usize,
    sheet_name: String,
    just_opened: bool,
    /// The view a hole table editor belongs to; `None` for the bend table editor.
    view: Option<DimensionView>,
}

/// Selects only the given table on `page_index`, clearing every other picked element.
fn select_table_only(view: &mut DrawingView, page_index: usize, table_index: usize) {
    view.selected_view = None;
    view.selected_break = None;
    view.selected_modifier = None;
    view.selected_dimension = None;
    view.selected_leader = None;
    view.selected_requirements = None;
    view.selected_bend_callout = None;
    view.selected_hole_callout = None;
    view.selected_edge = None;
    view.highlighted_view_label = None;
    view.section_offset = None;
    view.section_letter = None;
    view.selected_tolerance_item = None;
    view.selected_table = Some((page_index, table_index));
}

/// Selects only the given hole callout on `page_index`, clearing every other picked element.
fn select_hole_callout_only(view: &mut DrawingView, page_index: usize, key: String) {
    view.selected_view = None;
    view.selected_break = None;
    view.selected_modifier = None;
    view.selected_dimension = None;
    view.selected_leader = None;
    view.selected_requirements = None;
    view.selected_bend_callout = None;
    view.selected_table = None;
    view.selected_edge = None;
    view.highlighted_view_label = None;
    view.section_offset = None;
    view.section_letter = None;
    view.hole_callout_drag = None;
    view.selected_hole_callout = Some((page_index, key));
}

fn open_bend_table_editor(view: &mut DrawingView, page: &DrawingPage, page_index: usize) {
    select_table_only(view, page_index, TABLE_INDEX_BEND);
    view.label_context_menu = None;
    view.inline_note_edit = None;
    view.hole_datum_pick = None;
    view.hole_table_editor = None;
    view.bend_table_editor = Some(TablePopup { page_index, sheet_name: page.name.clone(), just_opened: true, view: None });
}

fn open_hole_table_editor(view: &mut DrawingView, page_index: usize, sheet_name: String, table_view: DimensionView) {
    select_table_only(view, page_index, TABLE_INDEX_HOLE);
    view.label_context_menu = None;
    view.inline_note_edit = None;
    view.hole_datum_pick = None;
    view.bend_table_editor = None;
    view.hole_table_editor = Some(TablePopup { page_index, sheet_name, just_opened: true, view: Some(table_view) });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ViewModifierKind {
    Crop,
    PartBreak(usize),
    LocalSection(usize),
}

struct ViewModifierRow {
    kind: ViewModifierKind,
    label: String,
    target_mm: Option<[f64; 2]>,
}

#[derive(Default)]
pub(crate) struct DrawingView {
    canvas: Canvas,
    selected_edge: Option<TopoId>,
    selected_view: Option<(usize, mcadr_model::drawing::dimensions::DimensionView)>,
    selected_break: Option<(usize, DimensionView, BreakAxis, f64, f64)>,
    selected_modifier: Option<(usize, DimensionView, ViewModifierKind)>,
    selected_dimension: Option<(usize, usize)>,
    selected_leader: Option<(usize, usize)>,
    selected_requirements: Option<usize>,
    selected_table: Option<(usize, usize)>,
    selected_tolerance_item: Option<ToleranceSelection>,
    selected_bend_callout: Option<(usize, String)>,
    selected_hole_callout: Option<(usize, String)>,
    selection_mode: DrawingSelectionMode,
    leader_tool: Option<leaders::LeaderTool>,
    leader_editor: Option<leaders::LeaderEditor>,
    dimension_editor: Option<leaders::DimensionEditor>,
    roughness_editor: Option<roughness::RoughnessEditor>,
    overall_roughness_editor: Option<roughness::OverallRoughnessEditor>,
    hole_roughness_editor: Option<roughness::HoleGroupRoughnessEditor>,
    general_tolerance_editor: Option<tolerance::GeneralToleranceEditor>,
    roughness_tool: Option<roughness::RoughnessTool>,
    selected_overall_roughness: Option<usize>,
    overall_roughness_drag: Option<OverallRoughnessDrag>,
    requirements_editor: Option<leaders::RequirementsEditor>,
    last_viewport: Option<Rect>,
    highlighted_view_label: Option<(usize, DimensionView)>,
    focus_target_mm: Option<[f64; 2]>,
    inline_note_edit: Option<InlineNoteEdit>,
    bend_table_editor: Option<TablePopup>,
    hole_table_editor: Option<TablePopup>,
    tolerance_table_editor: Option<TablePopup>,
    /// Page whose hole table datum is being picked with the next click on the sheet.
    hole_datum_pick: Option<usize>,
    label_context_menu: Option<(LabelHit, Pos2)>,
    title_block_editor: Option<title_block_editor::TitleBlockEditor>,
    /// Whether the active drawing belongs to a project (enables project property write-back target).
    pub(crate) has_project: bool,
    /// Whether the host is a standalone drawing that consumes sheet actions and draws popups.
    standalone_host: bool,
    /// Active sheet index mirrored from `Standalone` to highlight the active sheet border when multiple sheets are open.
    active_sheet: Option<usize>,
    cap_texture: Option<egui::TextureHandle>,
    text_galleys: crate::fonts::GalleyCache,
    dimension: Option<DimensionTool>,
    creation: Option<creation::Command>,
    pub(crate) view_tool: Option<view_tools::ViewTool>,
    pending_view_tool_tab: bool,
    pending_view_tool_enter: bool,
    pub(crate) smart_view: Option<smart_view::SmartViewTool>,
    pending_smart_view_tab: bool,
    pending_smart_view_space: bool,
    pending_smart_view_enter: bool,
    pub(crate) aux_edit: Option<view_tools::AuxiliaryEditState>,
    pub(crate) local_edit: Option<view_tools::LocalEditState>,
    pub(crate) detail_edit: Option<view_tools::DetailEditState>,
    pub(crate) complex_edit: Option<view_tools::ComplexSectionEditState>,
    pages_generation: u64,
    linear: Option<mcadr_drawing::dimension::LinearDirection>,
    placement: Option<placement::Tool>,
    move_drag: Option<ViewMove>,
    dimension_drag: Option<DimensionDrag>,
    table_drag: Option<TableDrag>,
    bend_callout_drag: Option<BendCalloutDrag>,
    hole_callout_drag: Option<HoleCalloutDrag>,
    pending_bend_callout_action: Option<BendCalloutAction>,
    pending_hole_callout_action: Option<HoleCalloutAction>,
    pending_hole_action: Option<HoleAction>,
    flat_drag: Option<FlatDrag>,
    break_drag: Option<BreakDrag>,
    detail_shelf_drag: Option<DetailShelfDrag>,
    view_callout_drag: Option<ViewCalloutDrag>,
    pub(crate) repair: Option<(String, DrawingAnnotation)>,
    /// The scale chosen for new views; `None` lets the sheet's blank pick one.
    pub(crate) scale: Option<f64>,
    /// Local sketch ID being placed on the sheet by the next click.
    fragment_place: Option<String>,
    /// Linked model sketch template being placed on the sheet by the next click.
    sketch_place: Option<mcadr_model::drawing::SketchView>,
    /// Text being edited for the selected section contour's offset.
    section_offset: Option<(String, mcadr_model::drawing::dimensions::DimensionView, u64, String)>,
    /// Keep the drawing sheet white even when the UI uses the dark theme.
    pub(crate) white_sheet_in_dark_theme: bool,
    /// Text being edited for the selected section contour's designation letter.
    section_letter: Option<(String, mcadr_model::drawing::dimensions::DimensionView, Option<String>, String)>,
}

impl DrawingView {
    /// The view picked in the sheet: its page and key.
    pub(crate) fn selected_view(&self) -> Option<(usize, DimensionView)> {
        self.selected_view
    }

    /// The sheet page of the picked view.
    pub(crate) fn selected_sheet(&self) -> Option<usize> {
        self.selected_view.map(|(page, _)| page)
    }

    /// The dimension picked from the tree or canvas: its page and annotation index.
    #[cfg(test)]
    pub(crate) fn selected_dimension(&self) -> Option<(usize, usize)> {
        self.selected_dimension
    }

    #[cfg(test)]
    pub(crate) fn selected_overall_roughness(&self) -> Option<usize> {
        self.selected_overall_roughness
    }

    #[cfg(test)]
    pub(crate) fn roughness_editor_open(&self) -> bool {
        self.roughness_editor.is_some()
    }

    #[cfg(test)]
    pub(crate) fn overall_roughness_editor_open(&self) -> bool {
        self.overall_roughness_editor.is_some()
    }

    pub(crate) fn selected_dimension_annotation(&self) -> Option<(usize, usize)> {
        self.selected_dimension
    }

    pub(crate) fn select_dimension_annotation(&mut self, page_index: usize, annotation_index: usize) {
        self.selected_dimension = Some((page_index, annotation_index));
        self.selected_leader = None;
        self.selected_view = None;
        self.selected_bend_callout = None;
        self.selected_hole_callout = None;
        self.selected_requirements = None;
        self.selected_table = None;
        self.selected_tolerance_item = None;
    }

    /// The leader picked from the tree or canvas: its page and annotation index.
    #[cfg(test)]
    pub(crate) fn selected_leader(&self) -> Option<(usize, usize)> {
        self.selected_leader
    }

    /// The sheet page whose technical requirements block is selected.
    #[cfg(test)]
    pub(crate) fn selected_requirements(&self) -> Option<usize> {
        self.selected_requirements
    }

    /// The bend callout picked from the tree or canvas: its page and callout key.
    pub(crate) fn selected_bend_callout(&self) -> Option<(usize, String)> {
        self.selected_bend_callout.clone()
    }

    /// The hole callout picked from the tree or canvas: its page and callout key.
    pub(crate) fn selected_hole_callout(&self) -> Option<(usize, String)> {
        self.selected_hole_callout.clone()
    }

    pub(crate) fn selection_mode(&self) -> DrawingSelectionMode {
        self.selection_mode
    }

    pub(crate) fn set_selection_mode(&mut self, mode: DrawingSelectionMode) {
        self.selection_mode = mode;
    }

    pub(crate) fn leader_tool_active(&self) -> bool {
        self.leader_tool.is_some()
    }

    pub(crate) fn roughness_tool_active(&self) -> bool {
        self.roughness_tool.is_some()
    }

    pub(crate) fn thickness_tool_active(&self) -> bool {
        self.leader_tool.as_ref().is_some_and(|tool| tool.thickness_callout)
    }

    fn clear_active_tools(&mut self) {
        self.leader_editor = None;
        self.dimension_editor = None;
        self.roughness_editor = None;
        self.general_tolerance_editor = None;
        self.tolerance_table_editor = None;
        self.roughness_tool = None;
        self.leader_tool = None;
        self.inline_note_edit = None;
        self.label_context_menu = None;
        self.dimension = None;
        self.repair = None;
        self.creation = None;
        self.view_tool = None;
        self.placement = None;
        self.smart_view = None;
        self.move_drag = None;
        self.dimension_drag = None;
        self.table_drag = None;
        self.hole_datum_pick = None;
        self.bend_callout_drag = None;
        self.hole_callout_drag = None;
        self.flat_drag = None;
        self.break_drag = None;
        self.detail_shelf_drag = None;
        self.view_callout_drag = None;
    }

    pub(crate) fn toggle_leader_tool(&mut self, sheet_name: String) {
        if self.leader_tool.is_some() {
            self.leader_tool = None;
            return;
        }
        self.clear_active_tools();
        self.leader_tool = Some(leaders::LeaderTool::new(sheet_name));
        self.selected_leader = None;
        self.selected_dimension = None;
        self.selected_bend_callout = None;
        self.selected_hole_callout = None;
    }

    pub(crate) fn toggle_thickness_tool(&mut self, sheet_name: String) {
        if self.thickness_tool_active() {
            self.leader_tool = None;
            return;
        }
        self.clear_active_tools();
        self.leader_tool = Some(leaders::LeaderTool::new_thickness(sheet_name));
        self.selected_leader = None;
        self.selected_dimension = None;
        self.selected_bend_callout = None;
        self.selected_hole_callout = None;
    }

    pub(crate) fn toggle_roughness_tool(&mut self, sheet_name: String) {
        if self.roughness_tool.is_some() {
            self.roughness_tool = None;
            return;
        }
        self.clear_active_tools();
        self.roughness_tool = Some(roughness::RoughnessTool::new(sheet_name));
        self.selected_leader = None;
        self.selected_dimension = None;
        self.selected_overall_roughness = None;
        self.selected_bend_callout = None;
        self.selected_hole_callout = None;
    }

    #[cfg(test)]
    pub(crate) fn leader_editor_open(&self) -> bool {
        self.leader_editor.is_some()
    }

    #[cfg(test)]
    pub(crate) fn dimension_editor_open(&self) -> bool {
        self.dimension_editor.is_some()
    }

    #[cfg(test)]
    pub(crate) fn selected_tolerance_item(&self) -> Option<ToleranceSelection> {
        self.selected_tolerance_item
    }

    #[cfg(test)]
    pub(crate) fn general_tolerance_editor_open(&self) -> bool {
        self.general_tolerance_editor.is_some()
    }

    #[cfg(test)]
    pub(crate) fn tolerance_table_editor_open(&self) -> bool {
        self.tolerance_table_editor.is_some()
    }

    #[cfg(test)]
    pub(crate) fn requirements_editor_open(&self) -> bool {
        self.requirements_editor.is_some()
    }

    #[cfg(test)]
    pub(crate) fn bend_table_editor_open(&self) -> bool {
        self.bend_table_editor.is_some()
    }

    pub(crate) fn hole_table_editor_open(&self) -> bool {
        self.hole_table_editor.is_some()
    }

    /// The view label highlighted from the tree or canvas: its page and view key.
    #[cfg(test)]
    pub(crate) fn highlighted_view_label(&self) -> Option<(usize, DimensionView)> {
        self.highlighted_view_label
    }

    /// The view modifier selected from the drawing tree: its page, view key, and kind.
    #[cfg(test)]
    pub(crate) fn selected_modifier(&self) -> Option<(usize, DimensionView, ViewModifierKind)> {
        self.selected_modifier
    }

    /// The part break selected on the drawing canvas: `(page, view, axis, start, end)`.
    #[cfg(test)]
    pub(crate) fn selected_break(&self) -> Option<(usize, DimensionView, BreakAxis, f64, f64)> {
        self.selected_break
    }

    pub(crate) fn is_editing_title_block(&self) -> bool {
        self.title_block_editor.is_some()
            || self.requirements_editor.is_some()
            || self.leader_editor.is_some()
            || self.dimension_editor.is_some()
            || self.roughness_editor.is_some()
            || self.overall_roughness_editor.is_some()
            || self.hole_roughness_editor.is_some()
            || self.general_tolerance_editor.is_some()
            || self.tolerance_table_editor.is_some()
            || self.roughness_tool.is_some()
            || self.hole_table_editor_open()
            || self.hole_datum_pick.is_some()
            || self.leader_tool.as_ref().is_some_and(leaders::LeaderTool::editor_active)
    }
}

#[derive(Clone, Debug, PartialEq)]
enum BendCalloutAction {
    Placement { page_index: usize, key: String, placement: Option<[f64; 2]> },
    Hidden { page_index: usize, key: String, hidden: bool },
    Note { page_index: usize, key: String, note: Option<String> },
    ShowAll { page_index: usize },
}

#[derive(Clone, Debug, PartialEq)]
enum HoleCalloutAction {
    Placement { page_index: usize, key: String, placement: Option<[f64; 2]> },
    Hidden { page_index: usize, key: String, hidden: bool },
    Note { page_index: usize, key: String, note: Option<String> },
    ShowAll { page_index: usize },
}

#[derive(Clone, Debug, PartialEq)]
enum HoleAction {
    SetTable { page_index: usize, table: Option<HoleTableConfig>, select: bool },
    SetOrigin { page_index: usize, origin: Option<[f64; 2]> },
}

#[allow(clippy::large_enum_variant)] // Dimension annotations carry structured tolerance blocks.
pub(crate) enum DrawingAction<'a> {
    Create(Box<mcadr_model::drawing::DrawingView>),
    Views(&'a DrawingPage, Vec<mcadr_model::drawing::DrawingView>),
    Move(&'a DrawingPage, Vec<mcadr_model::drawing::DrawingView>),
    Select(&'a DrawingPage, TopoId),
    SelectSheet(&'a DrawingPage),
    AddDimension(&'a DrawingPage, DrawingAnnotation),
    AddLeader(&'a DrawingPage, LeaderAnnotation),
    AddRoughness(&'a DrawingPage, RoughnessAnnotation),
    SetOverallRoughness(&'a DrawingPage, Option<OverallRoughness>),
    SetHoleGroupRoughness(&'a DrawingPage, String, Option<RoughnessDesignation>),
    SetGeneralTolerance(&'a DrawingPage, Option<GeneralTolerance>),
    SetToleranceTable(&'a DrawingPage, Option<ToleranceTableConfig>),
    SetToleranceTableOrigin { sheet_index: usize, origin: Option<[f64; 2]> },
    SetToleranceZoneBoundaries(&'a DrawingPage, Vec<ToleranceZoneBoundary>),
    SetToleranceNotes(&'a DrawingPage, Vec<ToleranceNote>),
    MoveDimension(&'a DrawingPage, DrawingAnnotation, DrawingAnnotation),
    SetTechnicalRequirements(&'a DrawingPage, Vec<String>),
    SetAllDimensionsReference(&'a DrawingPage, bool),
    SyncReferenceTechnicalRequirements(&'a DrawingPage),
    SetBendTableOrigin { sheet_index: usize, origin: Option<[f64; 2]> },
    MoveFlat { sheet_index: usize, origin: [f64; 2] },
    EditPartBreak { page_index: usize, view: DimensionView, axis: BreakAxis, start: f64, end: f64 },
    ShiftPartBreak { sheet_index: usize, view: DimensionView, axis: BreakAxis, old_start: f64, old_end: f64, delta_model: f64, mode: BreakDragMode },
    PlaceFragment(&'a DrawingPage, [f64; 2]),
    PlaceSketchView(&'a DrawingPage, [f64; 2]),
    ViewTool(&'a DrawingPage, view_tools::ToolCommit),
    SmartView(&'a DrawingPage, smart_view::SmartViewCommit),
    EditTitleBlock(Box<mcadr_model::drawing::TitleBlockEdit>),
}

pub struct Preview {
    pub pages: Vec<DrawingPage>,
    fonts: FontStore,
}

/// Independent of the active model tab and its editing tools.
pub(crate) struct Standalone {
    path: std::path::PathBuf,
    session: Option<DrawingSession>,
    pending: Option<std::sync::mpsc::Receiver<Result<LoadedDrawing, String>>>,
    loaded: Option<Result<LoadedDrawing, String>>,
    checking: Option<std::sync::mpsc::Receiver<Result<Replacement, String>>>,
    replacement: Option<Replacement>,
    error: Option<String>,
    view: DrawingView,
    selected_sheet: usize,
    rename: Option<(usize, String)>,
    standards: Option<Vec<String>>,
    tree: Option<(String, Vec<SheetRow>)>,
    orientation: Option<(usize, Option<mcadr_drawing::sheet::Orientation>)>,
    render_needed: bool,
    /// Selected local sketch ID (or the first when none chosen).
    fragment: Option<String>,
    sketch_tool: sketch_view::SketchViewTool,
    /// Model projection cache shared by every preview of this document, including undo/redo.
    preview: Arc<Mutex<DrawingPreview>>,
    /// Flat-pattern bend-up/bend-down line styles from Part settings (passed to the render thread).
    flat_display: crate::settings::FlatDisplaySettings,
    /// Bending equipment/tooling catalog and rules from Part settings (passed to the render thread).
    bending_config: mcadr_bends::PartBendingConfig,
    /// A bend table template was changed in the sheet editor and must be persisted by the host.
    bending_config_changed: bool,
    /// The sheet editor asked to open Part settings on the bend table section.
    pending_open_bend_settings: bool,
    /// Per-run overrides shown in the quick panel next to the "Auto-layout sheet" button.
    auto_layout_options: mcadr_model::drawing::AutoLayoutOptions,
    auto_layout_opts_open: bool,
    pub(crate) isolation: Option<crate::app::Isolation>,
    /// A view to select once the rendered pages are ready: sheet name and root view.
    pending_link: Option<(String, DimensionView)>,
    /// A relink preview was saved: the drawing's file links changed.
    relinked: bool,
    /// Incremented whenever rendered pages are replaced, invalidating creation previews.
    pages_generation: u64,
}

struct LoadedDrawing {
    preview: Preview,
    warnings: BTreeMap<PathBuf, Vec<String>>,
    #[cfg(test)]
    projections: (usize, usize),
}

struct Replacement {
    original: Vec<u8>,
    doc: DrawingDocument,
    drawing: LoadedDrawing,
    description: String,
}

impl Replacement {
    fn prepare(path: &Path, base: &DrawingDocument, old: &Path, selected: &Path, sources: &OpenModels) -> Result<Self, String> {
        let original = std::fs::read(path).map_err(|e| e.to_string())?;
        let mut doc = base.clone();
        let base_path = path.canonicalize().map_err(|e| e.to_string())?;
        let file = selected.canonicalize().map_err(|e| e.to_string())?;
        let dir = base_path.parent().ok_or("missing drawing directory")?;
        let (depth, tail) = dir
            .ancestors()
            .enumerate()
            .find_map(|(n, root)| file.strip_prefix(root).ok().map(|p| (n, p)))
            .ok_or("expected a model on the same drive as the drawing")?;
        let mut new = PathBuf::new();
        for _ in 0..depth {
            new.push("..");
        }
        new.push(tail);
        let result = DrawingPreview::default().relink_with(&mut doc, old, &new, &|p| sources.lookup(p))?;
        let drawing = LoadedDrawing::from_result(&doc, result)?;
        Ok(Self { original, doc, drawing, description: format!("{} → {}", old.display(), new.display()) })
    }

    fn save(&self, path: &Path, session: &mut DrawingSession, changed: &str) -> Result<(), String> {
        if std::fs::read(path).map_err(|e| e.to_string())? != self.original {
            return Err(changed.into());
        }
        let doc = self.doc.clone();
        session.edit(|target| {
            *target = doc;
            Ok(())
        })?;
        session.save()
    }
}

impl LoadedDrawing {
    fn from_result(doc: &DrawingDocument, result: mcadr_model::drawing::PreviewResult) -> Result<Self, String> {
        #[cfg(test)]
        let projections = (result.computed_projections, result.reused_projections);
        let mcadr_model::drawing::PreviewResult { fonts, pages, unavailable, unavailable_sketches, .. } = result;
        let mut warnings = BTreeMap::<PathBuf, Vec<String>>::new();
        for ((sheet, view), error) in unavailable {
            let index = doc.sheets().iter().position(|s| s["name"] == sheet).ok_or("unknown sheet")?;
            let source = doc.view_source(index, view)?.ok_or("missing source")?;
            warnings.entry(source.document).or_default().push(format!("{sheet} · {view:?} — {error}"));
        }
        for ((sheet, view), error) in unavailable_sketches {
            let index = doc.sheets().iter().position(|s| s["name"] == sheet).ok_or("unknown sheet")?;
            let source = doc.sketch_views(index)?.get(view).ok_or("missing sketch view")?.document.clone();
            warnings.entry(source).or_default().push(format!("{sheet} · sketch {} — {error}", view + 1));
        }
        Ok(Self {
            preview: Preview { pages, fonts },
            warnings,
            #[cfg(test)]
            projections,
        })
    }
}

fn metadata_view_key(view: &Value) -> Option<DimensionView> {
    if let Some(key) = view.get("legacy_key") {
        return DimensionView::deserialize(key).ok();
    }
    if let Some(id) = view.get("id").and_then(Value::as_u64) {
        return u32::try_from(id).ok().map(DimensionView::Instance);
    }
    match view.get("direction").and_then(Value::as_str) {
        Some("front") => Some(DimensionView::Front),
        Some("top") => Some(DimensionView::Top),
        Some("left") => Some(DimensionView::Left),
        _ => None,
    }
}

fn direction_label(lang: &crate::i18n::I18n, direction: ProjectionDirection) -> &str {
    match direction {
        ProjectionDirection::Front => lang.t("cube-front", "FRONT"),
        ProjectionDirection::Top => lang.t("cube-top", "TOP"),
        ProjectionDirection::Left => lang.t("cube-left", "LEFT"),
        ProjectionDirection::Back => lang.t("cube-back", "BACK"),
        ProjectionDirection::Bottom => lang.t("cube-bottom", "BOTTOM"),
        ProjectionDirection::Right => lang.t("cube-right", "RIGHT"),
        ProjectionDirection::Inclined { .. } => lang.t("drawing-tree-inclined", "Inclined"),
    }
}

fn section_side_label(lang: &crate::i18n::I18n, direction: ProjectionDirection) -> &str {
    match direction {
        ProjectionDirection::Top => lang.t("drawing-section-from-plus-z", "From +Z"),
        ProjectionDirection::Bottom => lang.t("drawing-section-from-minus-z", "From −Z"),
        _ => direction_label(lang, direction),
    }
}

#[allow(clippy::too_many_arguments)]
fn format_specialized_view_label<'a>(
    lang: &crate::i18n::I18n,
    key: DimensionView,
    direction: ProjectionDirection,
    scale: Option<f64>,
    label_note: Option<&str>,
    detail_letter: Option<Option<&'a str>>,
    aux: Option<(Option<&'a str>, f64)>,
    local_letter: Option<Option<&'a str>>,
    complex_letter: Option<Option<&'a str>>,
    section_letter: Option<Option<&'a str>>,
    page: Option<&'a DrawingPage>,
) -> Option<String> {
    let pick_letter = |explicit: Option<&'a str>| -> Option<&'a str> {
        explicit
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| page.and_then(|p| p.view_arrow(key)).map(|a| a.letter.as_str()).filter(|s| !s.is_empty()))
            .or_else(|| page.and_then(|p| p.detail_callout(key)).map(|c| c.letter.as_str()).filter(|s| !s.is_empty()))
    };
    let append_note = |label: &mut String| {
        if let Some(note) = label_note.map(str::trim).filter(|s| !s.is_empty()) {
            label.push(' ');
            label.push_str(note);
        }
    };
    if let Some(explicit) = detail_letter {
        let mut label = lang.t("drawing-tree-detail", "Detail").to_owned();
        if let Some(letter) = pick_letter(explicit) {
            label.push(' ');
            label.push_str(letter);
        } else if let DimensionView::Instance(id) = key {
            label.push_str(&format!(" #{id}"));
        }
        if let Some(scale) = scale {
            label.push_str(&format!(" ({})", view_tools::format_scale_badge(scale)));
        }
        append_note(&mut label);
        return Some(label);
    }
    if let Some((explicit, rotation_deg)) = aux {
        let mut label = lang.t("drawing-tree-auxiliary", "Auxiliary").to_owned();
        if let Some(letter) = pick_letter(explicit) {
            label.push(' ');
            label.push_str(letter);
        } else if let DimensionView::Instance(id) = key {
            label.push_str(&format!(" #{id}"));
        }
        if rotation_deg != 0.0 || matches!(direction, ProjectionDirection::Inclined { .. }) {
            label.push_str(" \u{21BA}");
        }
        append_note(&mut label);
        return Some(label);
    }
    if let Some(explicit) = local_letter {
        let mut label = lang.t("drawing-tree-local", "Local").to_owned();
        if let Some(letter) = pick_letter(explicit) {
            label.push(' ');
            label.push_str(letter);
        } else if let DimensionView::Instance(id) = key {
            label.push_str(&format!(" #{id}"));
        }
        append_note(&mut label);
        return Some(label);
    }
    if let Some(explicit) = complex_letter {
        let mut label = lang.t("drawing-tree-section", "Section").to_owned();
        if let Some(letter) = pick_letter(explicit) {
            label.push_str(&format!(" {letter}\u{2013}{letter}"));
        } else if let DimensionView::Instance(id) = key {
            label.push_str(&format!(" #{id}"));
        }
        append_note(&mut label);
        return Some(label);
    }
    if let Some(explicit) = section_letter
        && let Some(letter) = explicit.map(str::trim).filter(|s| !s.is_empty())
    {
        let mut label = lang.t("drawing-tree-section", "Section").to_owned();
        label.push_str(&format!(" {letter}\u{2013}{letter}"));
        append_note(&mut label);
        return Some(label);
    }
    None
}

/// The view a new hole table on `page` belongs to: the picked view, else the flat pattern,
/// else the first view on the sheet.
fn hole_table_target_view(page: &DrawingPage, selected: Option<DimensionView>) -> Option<DimensionView> {
    if let Some(key) = selected {
        return Some(key);
    }
    if page.has_flat_view || page.dimension_views.contains_key(&DimensionView::Flat) {
        return Some(DimensionView::Flat);
    }
    page.views.first().map(|view| view.key()).or_else(|| page.dimension_views.keys().next().copied())
}

fn view_center_mm(page: &DrawingPage, key: DimensionView) -> Option<[f64; 2]> {
    if key == DimensionView::Flat {
        let [x, y, w, h] = page.flat_rect()?;
        return Some([x + w * 0.5, y + h * 0.5]);
    }
    let model_view = page.views.iter().find(|v| v.key() == key)?;
    let [w, h] = page.view_size(model_view)?;
    Some([model_view.origin[0] + w * 0.5, model_view.origin[1] + h * 0.5])
}

fn crop_side_label(lang: &crate::i18n::I18n, side: CropSide) -> String {
    let raw = match side {
        CropSide::Left => lang.t("drawing-view-param-crop-left", "Left"),
        CropSide::Right => lang.t("drawing-view-param-crop-right", "Right"),
        CropSide::Top => lang.t("drawing-view-param-crop-top", "Top"),
        CropSide::Bottom => lang.t("drawing-view-param-crop-bottom", "Bottom"),
    };
    if lang.code() == "ru" { raw.to_lowercase() } else { raw.to_owned() }
}

fn view_modifier_rows(
    lang: &crate::i18n::I18n,
    key: DimensionView,
    crop: Option<&ViewBreak>,
    breaks: &[PartBreak],
    local_sections: &[LocalSection],
    page: Option<&DrawingPage>,
) -> Vec<ViewModifierRow> {
    let mut rows = Vec::new();
    let fallback_center = page.and_then(|p| view_center_mm(p, key));
    if let Some(crop) = crop {
        let target_mm = page
            .and_then(|p| {
                let (lo, hi) = p.view_local_bounds(key)?;
                let (start, end, _) = view_tools::crop_cut_segment(lo, hi, crop.side, crop.position, crop.tilt_deg);
                let mid = [f64::midpoint(start[0], end[0]), f64::midpoint(start[1], end[1])];
                p.view_local_to_paper(key, mid)
            })
            .or(fallback_center);
        let label = format!("{} ({})", lang.t("drawing-tree-crop", "Crop"), crop_side_label(lang, crop.side));
        rows.push(ViewModifierRow { kind: ViewModifierKind::Crop, label, target_mm });
    }
    for (i, brk) in breaks.iter().enumerate() {
        let target_mm = page
            .and_then(|p| {
                let (lo, hi) = p.view_local_bounds(key)?;
                let pos = f64::midpoint(brk.start, brk.end);
                let mid = match brk.axis {
                    BreakAxis::Horizontal => [pos, f64::midpoint(lo[1], hi[1])],
                    BreakAxis::Vertical => [f64::midpoint(lo[0], hi[0]), pos],
                };
                p.view_local_to_paper(key, mid)
            })
            .or(fallback_center);
        let label = format!("{} #{}", lang.t("drawing-tree-break", "Break"), i + 1);
        rows.push(ViewModifierRow { kind: ViewModifierKind::PartBreak(i), label, target_mm });
    }
    for (i, ls) in local_sections.iter().enumerate() {
        let target_mm = page
            .and_then(|p| {
                if ls.boundary.is_empty() {
                    return None;
                }
                let n = ls.boundary.len() as f64;
                let (sx, sy) = ls.boundary.iter().fold((0.0, 0.0), |(ax, ay), pt| (ax + pt[0], ay + pt[1]));
                p.view_local_to_paper(key, [sx / n, sy / n])
            })
            .or(fallback_center);
        let label = format!("{} #{}", lang.t("drawing-tree-local-section", "Local section"), i + 1);
        rows.push(ViewModifierRow { kind: ViewModifierKind::LocalSection(i), label, target_mm });
    }
    rows
}

#[allow(clippy::too_many_arguments)]
fn view_entry(
    lang: &crate::i18n::I18n,
    key: DimensionView,
    parent: Option<DimensionView>,
    direction: ProjectionDirection,
    section: bool,
    specialized_label: Option<String>,
    label_note: Option<&str>,
    modifiers: Vec<ViewModifierRow>,
    page: Option<&DrawingPage>,
) -> ViewEntry {
    let is_specialized = specialized_label.is_some() || section;
    let mut label = if let Some(special) = specialized_label {
        special
    } else if section {
        let mut label = lang.t("drawing-section-tree", "Section contours").to_owned();
        if let DimensionView::Instance(id) = key {
            label.push_str(&format!(" #{id}"));
        }
        label.push_str(&format!(" · {}", section_side_label(lang, direction)));
        if let Some(note) = label_note.map(str::trim).filter(|s| !s.is_empty()) {
            label.push(' ');
            label.push_str(note);
        }
        label
    } else {
        let mut label = direction_label(lang, direction).to_owned();
        if let DimensionView::Instance(id) = key {
            label.push_str(&format!(" #{id}"));
        }
        if let Some(note) = label_note.map(str::trim).filter(|s| !s.is_empty()) {
            label.push(' ');
            label.push_str(note);
        }
        label
    };
    if let Some(parent) = parent {
        label.push_str(&format!(" · {} {}", lang.t("drawing-view-parent", "parent"), dimensions::view_label(lang, parent)));
    }
    let (callout_label, callout_anchor_mm) = page
        .and_then(|p| p.view_label(key))
        .map_or((None, None), |mark| (Some(mark.text.clone()), Some([mark.anchor[0] + mark.width_mm * 0.5, mark.anchor[1] + mark.height_mm * 0.5])));
    ViewEntry { key, parent, label, is_specialized, callout_label, callout_anchor_mm, modifiers }
}

struct SheetRow {
    name: String,
    standard: String,
    format: String,
    page_index: Option<usize>,
    has_flat: bool,
    views: Vec<ViewRow>,
    dimensions: Vec<DimensionRow>,
    leaders: Vec<DimensionRow>,
    roughness: Vec<DimensionRow>,
    overall_roughness: bool,
    general_tolerance: Option<String>,
    tolerance_zones: Vec<DimensionRow>,
    tolerance_notes: Vec<DimensionRow>,
    bend_callouts: Vec<BendCalloutRow>,
    hole_callouts: Vec<HoleCalloutRow>,
    tables: Vec<DimensionRow>,
    requirements: Option<Vec<String>>,
}

struct DimensionRow {
    index: usize,
    label: String,
}

struct BendCalloutRow {
    key: String,
    label: String,
    hidden: bool,
    is_manual: bool,
}

struct HoleCalloutRow {
    key: String,
    label: String,
    hidden: bool,
    is_manual: bool,
}

enum BendCalloutTreeAction {
    Reset { sheet_index: usize, key: String },
    SetHidden { sheet_index: usize, key: String, hidden: bool },
    ShowAll { sheet_index: usize },
}

enum HoleCalloutTreeAction {
    Reset { sheet_index: usize, key: String },
    SetHidden { sheet_index: usize, key: String, hidden: bool },
    ShowAll { sheet_index: usize },
}

struct ViewRow {
    key: DimensionView,
    label: String,
    depth: usize,
    is_specialized: bool,
    callout_label: Option<String>,
    callout_anchor_mm: Option<[f64; 2]>,
    modifiers: Vec<ViewModifierRow>,
}

struct ViewEntry {
    key: DimensionView,
    parent: Option<DimensionView>,
    label: String,
    is_specialized: bool,
    callout_label: Option<String>,
    callout_anchor_mm: Option<[f64; 2]>,
    modifiers: Vec<ViewModifierRow>,
}

fn nested_views(mut entries: Vec<ViewEntry>) -> Vec<ViewRow> {
    let keys: BTreeSet<DimensionView> = entries.iter().map(|entry| entry.key).collect();
    let mut used = BTreeSet::new();
    let mut rows = Vec::new();
    collect_views(&mut entries, None, 0, &keys, &mut used, &mut rows);
    rows
}

fn collect_views(
    entries: &mut [ViewEntry],
    parent: Option<DimensionView>,
    depth: usize,
    keys: &BTreeSet<DimensionView>,
    used: &mut BTreeSet<DimensionView>,
    rows: &mut Vec<ViewRow>,
) {
    for i in 0..entries.len() {
        let top = entries[i].parent.is_none_or(|parent| !keys.contains(&parent));
        let matches = match parent {
            None => top,
            Some(parent) => entries[i].parent == Some(parent),
        };
        if matches && used.insert(entries[i].key) {
            let key = entries[i].key;
            let row = ViewRow {
                key,
                label: entries[i].label.clone(),
                depth,
                is_specialized: entries[i].is_specialized,
                callout_label: entries[i].callout_label.clone(),
                callout_anchor_mm: entries[i].callout_anchor_mm,
                modifiers: std::mem::take(&mut entries[i].modifiers),
            };
            rows.push(row);
            collect_views(entries, Some(key), depth + 1, keys, used, rows);
        }
    }
}

fn metadata_layout(entries: &[Value], page: Option<&DrawingPage>, lang: &crate::i18n::I18n) -> Vec<ViewEntry> {
    entries
        .iter()
        .filter_map(|view| {
            let key = metadata_view_key(view)?;
            let direction = ProjectionDirection::deserialize(view.get("direction")?).ok()?;
            let parent = view.get("parent").and_then(|value| DimensionView::deserialize(value).ok());
            let scale = view.get("scale").and_then(Value::as_f64);
            let label_note = view.get("label_note").and_then(Value::as_str);
            let detail_letter = view.get("detail").map(|d| d.get("letter").and_then(Value::as_str));
            let aux = view
                .get("auxiliary")
                .map(|a| (a.get("letter").and_then(Value::as_str), a.get("rotation_deg").and_then(Value::as_f64).unwrap_or(0.0)));
            let local_letter = view.get("local").map(|l| l.get("letter").and_then(Value::as_str));
            let complex_letter = view.get("complex_section").map(|c| c.get("letter").and_then(Value::as_str));
            let section_letter = view.get("section").map(|s| s.get("letter").and_then(Value::as_str));
            let specialized = format_specialized_view_label(
                lang,
                key,
                direction,
                scale,
                label_note,
                detail_letter,
                aux,
                local_letter,
                complex_letter,
                section_letter,
                page,
            );
            let crop = view.get("crop").and_then(|v| ViewBreak::deserialize(v).ok());
            let breaks: Vec<PartBreak> = view.get("breaks").and_then(|v| Vec::deserialize(v).ok()).unwrap_or_default();
            let local_sections: Vec<LocalSection> = view.get("local_sections").and_then(|v| Vec::deserialize(v).ok()).unwrap_or_default();
            let modifiers = view_modifier_rows(lang, key, crop.as_ref(), &breaks, &local_sections, page);
            let mut entry = view_entry(lang, key, parent, direction, view.get("section").is_some(), specialized, label_note, modifiers, page);
            if parent.is_none()
                && let Some(source) = view.get("source").and_then(Value::as_object)
            {
                let document = source.get("document").and_then(Value::as_str).unwrap_or_default();
                let level = source.get("level").and_then(Value::as_str);
                let output = source.get("output").and_then(Value::as_str).unwrap_or_default();
                let text = match (document.is_empty(), level) {
                    (false, Some(level)) => format!("{document} [{level}]"),
                    (false, None) => document.to_string(),
                    (true, _) => output.to_string(),
                };
                if !text.is_empty() {
                    entry.label.push_str(&format!(" · {} {text}", lang.t("drawing-view-source", "source")));
                }
            }
            Some(entry)
        })
        .collect()
}

fn preview_layout(page: &DrawingPage, lang: &crate::i18n::I18n) -> Vec<ViewEntry> {
    page.views
        .iter()
        .map(|view| {
            let key = view.key();
            let detail_letter = view.detail.as_ref().map(|d| d.letter.as_deref());
            let aux = view.auxiliary.as_ref().map(|a| (a.letter.as_deref(), a.rotation_deg));
            let local_letter = view.local.as_ref().map(|l| l.letter.as_deref());
            let complex_letter = view.complex_section.as_ref().map(|c| c.letter.as_deref());
            let section_letter = view.section.as_ref().map(|s| s.letter.as_deref());
            let specialized = format_specialized_view_label(
                lang,
                key,
                view.direction,
                Some(view.scale),
                view.label_note.as_deref(),
                detail_letter,
                aux,
                local_letter,
                complex_letter,
                section_letter,
                Some(page),
            );
            let modifiers = view_modifier_rows(lang, key, view.crop.as_ref(), &view.breaks, &view.local_sections, Some(page));
            view_entry(lang, key, view.parent, view.direction, view.is_section(), specialized, view.label_note.as_deref(), modifiers, Some(page))
        })
        .collect()
}

fn annotation_rows(
    metadata: Option<&Value>,
    page: Option<&DrawingPage>,
    lang: &crate::i18n::I18n,
) -> (Vec<DimensionRow>, Vec<DimensionRow>, Vec<DimensionRow>) {
    let mut dimensions = Vec::new();
    let mut leaders = Vec::new();
    let mut roughness_rows = Vec::new();
    let entries = metadata.and_then(|metadata| metadata.get(METADATA_KEY)).and_then(Value::as_array);
    for (index, value) in entries.into_iter().flatten().enumerate() {
        let Ok(annotation) = DrawingAnnotation::deserialize(value) else {
            dimensions.push(DimensionRow { index, label: format!("{}: ?", index + 1) });
            continue;
        };
        let view = dimensions::view_label(lang, annotation.view());
        if let DrawingAnnotation::Leader(leader) = &annotation {
            let text = leader
                .text_above
                .iter()
                .chain(&leader.text_below)
                .find(|line| !line.trim().is_empty())
                .map(|line| line.trim())
                .unwrap_or_else(|| lang.t("drawing-leader-untitled", "Leader"));
            let label = lang.f(
                "drawing-leader-row",
                "{ $index }: Leader “{ $text }” ({ $view })",
                &[("index", &(index + 1).to_string()), ("text", text), ("view", &view)],
            );
            leaders.push(DimensionRow { index, label });
            continue;
        }
        if let DrawingAnnotation::Roughness(roughness) = &annotation {
            let summary = roughness::designation_summary(&roughness.designation, mcadr_drawing::sheet::RoughnessStyle::default());
            let label = lang.f(
                "drawing-roughness-row",
                "{ $index }: Roughness “{ $summary }” ({ $view })",
                &[("index", &(index + 1).to_string()), ("summary", &summary), ("view", &view)],
            );
            roughness_rows.push(DimensionRow { index, label });
            continue;
        }
        let kind = dimensions::annotation_label(lang, &annotation);
        let mut marks: Vec<String> = Vec::new();
        if annotation.reference() == Some(true) && !page.is_some_and(|p| p.all_dimensions_reference) {
            marks.push("*".into());
        }
        match annotation.role() {
            Some(mcadr_drawing::dimension::DimensionRole::Overall) => marks.push(lang.t("drawing-tree-mark-overall", "Габ.").into()),
            Some(mcadr_drawing::dimension::DimensionRole::Mounting) => marks.push(lang.t("drawing-tree-mark-mounting", "Уст.").into()),
            Some(mcadr_drawing::dimension::DimensionRole::Mating) => marks.push(lang.t("drawing-tree-mark-mating", "Прис.").into()),
            _ => {}
        }
        match annotation.qualifier() {
            Some(mcadr_drawing::dimension::DimensionQualifier::Approximate) => marks.push("≈".into()),
            Some(mcadr_drawing::dimension::DimensionQualifier::ToolControlled) => marks.push(lang.t("drawing-tree-mark-tool", "Инстр.").into()),
            Some(mcadr_drawing::dimension::DimensionQualifier::FittingAllowance) => marks.push(lang.t("drawing-tree-mark-fitting", "Приг.").into()),
            _ => {}
        }
        if annotation.surface_link() == Some(mcadr_drawing::dimension::SurfaceLink::MachinedToUnmachined) {
            marks.push(lang.t("drawing-tree-mark-4-15", "п.4.15").into());
        }
        let marks = if marks.is_empty() { String::new() } else { format!(" [{}]", marks.join(" ")) };
        let kind = format!("{kind}{marks}");
        let label = if let Some(mark) = page.and_then(|p| p.dimension_label(index)) {
            format!("{}: {kind} {} ({view})", index + 1, mark.text)
        } else if let Some(note) = annotation.note() {
            format!("{}: {kind} {note} ({view})", index + 1)
        } else {
            format!("{}: {kind} ({view})", index + 1)
        };
        dimensions.push(DimensionRow { index, label });
    }
    (dimensions, leaders, roughness_rows)
}

#[cfg(test)]
fn dimension_rows(metadata: Option<&Value>, page: Option<&DrawingPage>, lang: &crate::i18n::I18n) -> Vec<DimensionRow> {
    annotation_rows(metadata, page, lang).0
}

fn requirement_lines(metadata: Option<&Value>) -> Option<Vec<String>> {
    metadata
        .and_then(|metadata| metadata.get(TECHNICAL_REQUIREMENTS_KEY))
        .and_then(Value::as_array)
        .map(|lines| lines.iter().map(|line| line.as_str().map(str::to_owned).unwrap_or_else(|| line.to_string())).collect::<Vec<_>>())
        .filter(|lines| !lines.is_empty())
}

fn linked_view_keys(page: &DrawingPage, view: DimensionView) -> BTreeSet<DimensionView> {
    let mut linked = BTreeSet::from([view]);
    let mut grew = true;
    while grew {
        grew = false;
        for candidate in &page.views {
            if let Some(parent) = candidate.parent
                && linked.contains(&parent)
                && linked.insert(candidate.key())
            {
                grew = true;
            }
        }
    }
    linked
}

/// Views connected to `view` through `parent`, in either direction, transitively.
fn linked_family(page: &DrawingPage, view: DimensionView) -> BTreeSet<DimensionView> {
    let mut family = BTreeSet::from([view]);
    let mut grew = true;
    while grew {
        grew = false;
        for candidate in &page.views {
            let key = candidate.key();
            if family.contains(&key)
                && let Some(parent) = candidate.parent
                && family.insert(parent)
            {
                grew = true;
            }
            if candidate.parent.is_some_and(|parent| family.contains(&parent)) && family.insert(key) {
                grew = true;
            }
        }
    }
    family
}

/// The coordinate axes (0 = X, 1 = Y) shared with the parent or with non-detached
/// directly aligned children.
fn linked_axes(page: &DrawingPage, view: &mcadr_model::drawing::DrawingView) -> BTreeSet<usize> {
    if let Some(side) = view.side {
        return BTreeSet::from([side.axis()]);
    }
    page.views
        .iter()
        .filter(|child| child.parent == Some(view.key()) && !child.detached)
        .filter_map(|child| child.side.map(|side| side.axis()))
        .collect()
}

fn constrained_delta(raw: [f64; 2], axes: &BTreeSet<usize>, shift: bool) -> [f64; 2] {
    let mut delta = raw;
    if shift {
        let axis = match axes.len() {
            0 => None,
            1 => axes.iter().next().copied(),
            _ => Some(if raw[0].abs() >= raw[1].abs() { 1 } else { 0 }),
        };
        if let Some(axis) = axis {
            delta[axis] = 0.0;
        }
    }
    delta
}

fn detached_for_move(page: &DrawingPage, selected: DimensionView, delta: [f64; 2], all: bool) -> BTreeSet<DimensionView> {
    if all {
        return BTreeSet::new();
    }
    let Some(view) = page.views.iter().find(|view| view.key() == selected) else { return BTreeSet::new() };
    let mut detached = BTreeSet::new();
    if view.side.is_some_and(|side| delta[side.axis()] != 0.) {
        detached.insert(selected);
    }
    for child in page.views.iter().filter(|child| child.parent == Some(selected) && !child.detached) {
        if child.side.is_some_and(|side| delta[side.axis()] != 0.) {
            detached.insert(child.key());
        }
    }
    detached
}

fn view_rect(page: &DrawingPage, view: &mcadr_model::drawing::DrawingView, point: impl Fn([f64; 2]) -> Pos2) -> Option<Rect> {
    let [x, y] = view.origin;
    let [w, h] = page.view_size(view)?;
    Some(Rect::from_two_pos(point([x, y]), point([x + w, y + h])))
}

/// Picks the best view under screen point `at`: prefers a detail callout rim/shelf hit, then the
/// smallest-area (or topmost on tie) view whose bounding rectangle contains `at`.
fn pick_view_at(page: &DrawingPage, at: Pos2, point: impl Fn([f64; 2]) -> Pos2) -> Option<DimensionView> {
    for v in page.views.iter().rev() {
        if let Some(callout) = page.detail_callout(v.key()) {
            let c = point(callout.center);
            let r_px = (point([callout.center[0] + callout.radius_mm, callout.center[1]]).x - c.x).abs();
            let d = at.distance(c);
            let on_rim = (d - r_px).abs() <= 6.0;
            let on_shelf = path_distance_sq(at, &[point(callout.start), point(callout.knee), point(callout.shelf_end)]) <= 36.0;
            if on_rim || on_shelf {
                return Some(v.key());
            }
        }
    }
    let mut best: Option<(f32, usize, DimensionView)> = None;
    for (i, v) in page.views.iter().enumerate() {
        if let Some(rect) = view_rect(page, v, &point)
            && rect.expand(3.0).contains(at)
        {
            let area = rect.width() * rect.height();
            let better = match best {
                None => true,
                Some((best_area, best_i, _)) => area < best_area - 1.0 || ((area - best_area).abs() <= 1.0 && i > best_i),
            };
            if better {
                best = Some((area, i, v.key()));
            }
        }
    }
    best.map(|(_, _, key)| key)
}

/// Paper area for display, selection and view placement: views may extend above the top edge.
fn page_area(canvas: Rect, paper: Rect) -> Rect {
    Rect::from_min_max(egui::pos2(paper.left(), canvas.top().min(paper.top())), paper.max)
}

pub(crate) const DARK_PAPER_FILL: Color32 = Color32::from_rgb(38, 43, 53); // #262B35
pub(crate) const DARK_PAPER_STROKE: Color32 = Color32::from_rgb(112, 122, 140); // #707A8C
pub(crate) const LIGHT_PASTEBOARD_FILL: Color32 = Color32::from_rgb(218, 222, 228); // #DADEE4
pub(crate) const DARK_PASTEBOARD_FILL: Color32 = Color32::from_rgb(16, 18, 22); // #101216

/// Returns true if `rect` is a drawing sheet paper shape in either light or dark theme.
#[cfg(test)]
pub(crate) fn is_paper_rect(rect: &egui::epaint::RectShape) -> bool {
    (rect.fill == Color32::WHITE && rect.stroke.color == Color32::from_gray(128))
        || (rect.fill == DARK_PAPER_FILL && rect.stroke.color == DARK_PAPER_STROKE)
}

/// Adapts a drawing layer/element RGB color for legibility on the dark drawing sheet.
/// PDF export is unaffected and always uses the original colors on white paper.
pub(crate) fn adapt_color_for_dark_paper(rgb: [u8; 3]) -> Color32 {
    let mut r = f32::from(rgb[0]) / 255.0;
    let mut g = f32::from(rgb[1]) / 255.0;
    let mut b = f32::from(rgb[2]) / 255.0;
    let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let chroma = max - min;
    if chroma < 0.08 {
        let t = 1.0 - luma;
        Color32::from_rgb((56.0 + 170.0 * t).round() as u8, (62.0 + 168.0 * t).round() as u8, (72.0 + 164.0 * t).round() as u8)
    } else if luma >= 0.42 {
        Color32::from_rgb(rgb[0], rgb[1], rgb[2])
    } else {
        let target_luma = 0.52_f32;
        let scale = (target_luma / luma.max(1e-4)).min(1.0 / max);
        r *= scale;
        g *= scale;
        b *= scale;
        let luma2 = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        if luma2 < target_luma {
            let alpha = ((target_luma - luma2) / (1.0 - luma2).max(1e-4)).clamp(0.0, 1.0);
            r += (1.0 - r) * alpha;
            g += (1.0 - g) * alpha;
            b += (1.0 - b) * alpha;
        }
        Color32::from_rgb(
            (r * 255.0).round().clamp(0.0, 255.0) as u8,
            (g * 255.0).round().clamp(0.0, 255.0) as u8,
            (b * 255.0).round().clamp(0.0, 255.0) as u8,
        )
    }
}

fn screen_color(page: &DrawingPage, screen_colors: &BTreeMap<String, [u8; 3]>, element: DrawingElement, dark_paper: bool) -> Color32 {
    let rgb = screen_colors.get(LayerAssignments::field_key(element)).copied().unwrap_or_else(|| page.sheet.color(element));
    if dark_paper { adapt_color_for_dark_paper(rgb) } else { Color32::from_rgb(rgb[0], rgb[1], rgb[2]) }
}

fn same_sheet_point(a: [f64; 2], b: [f64; 2]) -> bool {
    (a[0] - b[0]).abs() <= 1e-6 && (a[1] - b[1]).abs() <= 1e-6
}

/// The largest cosine of a turn inside one merged round-cap chain. Epaint strokes a polyline
/// with miter joins; at right angles the miter tip sticks out ~41% of the cap radius beyond the
/// round cap disc, so sharper turns stay separate chains and keep one round cap on each side.
const MIN_CHAIN_TURN_COS: f64 = 0.9;

fn turn_cos(prev: [f64; 2], corner: [f64; 2], next: [f64; 2]) -> Option<f64> {
    let ax = corner[0] - prev[0];
    let ay = corner[1] - prev[1];
    let bx = next[0] - corner[0];
    let by = next[1] - corner[1];
    let la = libm::hypot(ax, ay);
    let lb = libm::hypot(bx, by);
    if la <= 1e-12 || lb <= 1e-12 {
        return None;
    }
    Some((ax * bx + ay * by) / (la * lb))
}

fn turn_below_cos(prev: [f64; 2], corner: [f64; 2], next: [f64; 2], cos_limit: f64) -> bool {
    let ax = corner[0] - prev[0];
    let ay = corner[1] - prev[1];
    let bx = next[0] - corner[0];
    let by = next[1] - corner[1];
    let la2 = ax * ax + ay * ay;
    let lb2 = bx * bx + by * by;
    if la2 <= 1e-24 || lb2 <= 1e-24 {
        return false;
    }
    let dot = ax * bx + ay * by;
    dot <= 0.0 || dot * dot < cos_limit * cos_limit * la2 * lb2
}

fn not_hairpin(prev: [f64; 2], corner: [f64; 2], next: [f64; 2], min_dot: f64) -> bool {
    turn_cos(prev, corner, next).is_some_and(|cos| cos > min_dot)
}

fn pair_join(a0: [f64; 2], b0: [f64; 2], nf: [f64; 2], nt: [f64; 2]) -> Option<([f64; 2], [f64; 2], [f64; 2])> {
    if same_sheet_point(b0, nf) && not_hairpin(a0, b0, nt, -0.95) {
        Some((a0, b0, nt))
    } else if same_sheet_point(b0, nt) && not_hairpin(a0, b0, nf, -0.95) {
        Some((a0, b0, nf))
    } else if same_sheet_point(a0, nf) && not_hairpin(b0, a0, nt, -0.95) {
        Some((b0, a0, nt))
    } else if same_sheet_point(a0, nt) && not_hairpin(b0, a0, nf, -0.95) {
        Some((b0, a0, nf))
    } else {
        None
    }
}

fn butt_line(stroke: &mcadr_drawing::pdf::Stroke<'_>) -> Option<([f64; 2], [f64; 2])> {
    if stroke.round_caps || !stroke.dash_mm.is_empty() {
        return None;
    }
    match stroke.geometry {
        Geometry::Line { from, to } if !same_sheet_point(from, to) => Some((from, to)),
        _ => None,
    }
}

fn same_butt_style(a: &mcadr_drawing::pdf::Stroke<'_>, b: &mcadr_drawing::pdf::Stroke<'_>) -> bool {
    a.element == b.element && a.width_mm.to_bits() == b.width_mm.to_bits() && !b.round_caps && b.dash_mm.is_empty()
}

fn round_cap_line(stroke: &mcadr_drawing::pdf::Stroke<'_>) -> Option<([f64; 2], [f64; 2])> {
    if !stroke.round_caps || !stroke.dash_mm.is_empty() {
        return None;
    }
    match stroke.geometry {
        Geometry::Line { from, to } if !same_sheet_point(from, to) => Some((from, to)),
        _ => None,
    }
}

fn same_round_cap_style(a: &mcadr_drawing::pdf::Stroke<'_>, b: &mcadr_drawing::pdf::Stroke<'_>) -> bool {
    a.round_caps
        && b.round_caps
        && a.element == b.element
        && a.width_mm.to_bits() == b.width_mm.to_bits()
        && a.dash_mm.is_empty()
        && b.dash_mm.is_empty()
}

/// Paints section designation strokes and texts with the sheet fonts, as `paint_page` does.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_section_mark(
    painter: &egui::Painter,
    fonts: &FontStore,
    page: &DrawingPage,
    screen_colors: &BTreeMap<String, [u8; 3]>,
    dark_paper: bool,
    mark: &SectionMarkGeometry,
    point: impl Fn([f64; 2]) -> Pos2,
    scale: f32,
) {
    let mut iter = mark.strokes.iter().peekable();
    while let Some(stroke) = iter.next() {
        let color = screen_color(page, screen_colors, stroke.element, dark_paper);
        let width = stroke.width_mm as f32 * scale;
        if let Some((a0, b0)) = butt_line(stroke)
            && let Some(next) = iter.peek()
            && same_butt_style(stroke, next)
            && let Some((nf, nt)) = butt_line(next)
            && let Some((p0, p1, p2)) = pair_join(a0, b0, nf, nt)
        {
            iter.next();
            let mut pts = vec![point(p0), point(p1), point(p2)];
            let mut prev = p1;
            let mut tail = p2;
            while let Some(cand) = iter.peek()
                && same_butt_style(stroke, cand)
                && let Some((cf, ct)) = butt_line(cand)
            {
                let next_pt = if same_sheet_point(tail, cf) && not_hairpin(prev, tail, ct, -0.95) {
                    ct
                } else if same_sheet_point(tail, ct) && not_hairpin(prev, tail, cf, -0.95) {
                    cf
                } else {
                    break;
                };
                iter.next();
                prev = tail;
                tail = next_pt;
                pts.push(point(next_pt));
            }
            painter.add(egui::Shape::line(pts, Stroke::new(width, color)));
            continue;
        }
        match stroke.geometry {
            Geometry::Line { from, to } => {
                painter.line_segment([point(from), point(to)], Stroke::new(width, color));
            }
            Geometry::Triangle { points } => {
                painter.add(egui::Shape::convex_polygon(points.map(&point).to_vec(), color, egui::Stroke::NONE));
            }
            Geometry::Arc { center, radius_mm, start_rad, sweep_rad } => {
                let points = arc_points(center, radius_mm, start_rad, sweep_rad, &point);
                painter.add(egui::Shape::line(points, Stroke::new(width, color)));
            }
        }
    }
    let mut families = BTreeMap::new();
    for text in &mark.texts {
        let Ok(face) = fonts.resolve_style(&text.style) else { continue };
        let family = families.entry(face.hash().0).or_insert_with(|| crate::fonts::project_family(painter.ctx(), face));
        if let Some(family) = family {
            let color = screen_color(page, screen_colors, text.element, dark_paper);
            crate::fonts::paint_placed(painter, face, family.clone(), text, point(text.anchor), scale, color);
        }
    }
}

fn moved_views(
    page: &DrawingPage,
    keys: &BTreeSet<DimensionView>,
    delta: [f64; 2],
    detach: &BTreeSet<DimensionView>,
) -> Vec<mcadr_model::drawing::DrawingView> {
    page.views
        .iter()
        .map(|view| {
            let mut moved = view.clone();
            if keys.contains(&moved.key()) {
                moved.origin = [moved.origin[0] + delta[0], moved.origin[1] + delta[1]];
            }
            if detach.contains(&moved.key()) {
                moved.detached = true;
            }
            moved
        })
        .collect()
}

fn moved_views_fit(page: &DrawingPage, keys: &BTreeSet<DimensionView>, delta: [f64; 2]) -> bool {
    page.views.iter().filter(|view| keys.contains(&view.key())).all(|view| {
        let mut moved = view.clone();
        moved.origin = [moved.origin[0] + delta[0], moved.origin[1] + delta[1]];
        page.view_fits_sheet(&moved)
    })
}

/// `view` and every view linked to it through `parent`, transitively, all at `scale`. Each scaled
/// view keeps the centre of its frame in sheet millimetres; section contours are centred on
/// their own geometry and keep their cutting plane and supports.
pub(crate) fn scaled_views(page: &DrawingPage, view: DimensionView, scale: f64) -> Vec<mcadr_model::drawing::DrawingView> {
    let linked = linked_view_keys(page, view);
    page.views
        .iter()
        .map(|view| {
            if !linked.contains(&view.key()) {
                return view.clone();
            }
            let mut scaled = view.clone();
            let center = page.view_center(view);
            scaled.scale = scale;
            if let Some(center) = center {
                page.center_view(&mut scaled, center);
            }
            scaled
        })
        .collect()
}

/// A selectable label for the narrow side bar: wraps long text and shows it whole on hover.
fn selectable_wrapped(ui: &mut egui::Ui, selected: bool, text: &str) -> egui::Response {
    ui.add(egui::Button::selectable(selected, text).wrap()).on_hover_text(text)
}

/// A weak label for the narrow side bar: wraps long text and shows it whole on hover.
fn weak_wrapped(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(egui::Label::new(egui::RichText::new(text).weak()).wrap()).on_hover_text(text)
}

struct PartBreakShift {
    page_index: usize,
    view: DimensionView,
    axis: BreakAxis,
    old_start: f64,
    old_end: f64,
    delta_model: f64,
    mode: BreakDragMode,
}

impl Standalone {
    pub(crate) fn open(path: std::path::PathBuf, ctx: egui::Context, sources: OpenModels) -> Self {
        let mut standalone = Self {
            path,
            session: None,
            pending: None,
            loaded: None,
            checking: None,
            replacement: None,
            error: None,
            view: Default::default(),
            selected_sheet: 0,
            rename: None,
            standards: None,
            tree: None,
            orientation: None,
            render_needed: false,
            fragment: None,
            sketch_tool: Default::default(),
            preview: Arc::new(Mutex::new(DrawingPreview::default())),
            flat_display: crate::settings::FlatDisplaySettings::default(),
            bending_config: mcadr_bends::PartBendingConfig::default(),
            bending_config_changed: false,
            pending_open_bend_settings: false,
            auto_layout_options: mcadr_model::drawing::AutoLayoutOptions::default(),
            auto_layout_opts_open: false,
            isolation: None,
            pending_link: None,
            relinked: false,
            pages_generation: 0,
        };
        match DrawingSession::open(&standalone.path) {
            Ok(session) => {
                standalone.session = Some(session);
                standalone.start_render(ctx, sources);
            }
            Err(error) => standalone.loaded = Some(Err(error)),
        }
        standalone
    }

    fn render_doc(preview: &mut DrawingPreview, doc: &DrawingDocument, sources: &OpenModels) -> Result<LoadedDrawing, String> {
        let result = preview.render_with(doc, &|path| sources.lookup(path))?;
        LoadedDrawing::from_result(doc, result)
    }

    /// Apply flat-pattern bend-up/bend-down line styles from Part settings and trigger re-render
    /// without blocking the UI thread on the background preview mutex.
    pub fn set_flat_display(&mut self, display: crate::settings::FlatDisplaySettings, ctx: egui::Context, sources: OpenModels) {
        if self.flat_display == display {
            return;
        }
        self.flat_display = display;
        if self.session.is_some() {
            if self.pending.is_some() {
                self.render_needed = true;
            } else {
                self.start_render(ctx, sources);
            }
        }
    }

    /// Apply bending equipment/tooling catalog and rules from Part settings and trigger re-render
    /// without blocking the UI thread on the background preview mutex.
    pub fn set_bending_config(&mut self, config: mcadr_bends::PartBendingConfig, ctx: egui::Context, sources: OpenModels) {
        if self.bending_config == config {
            return;
        }
        self.bending_config = config;
        if self.session.is_some() {
            if self.pending.is_some() {
                self.render_needed = true;
            } else {
                self.start_render(ctx, sources);
            }
        }
    }

    /// A template selected in the sheet's bend table editor, taken once by the host to persist it.
    pub(crate) fn take_bending_config_change(&mut self) -> Option<mcadr_bends::PartBendingConfig> {
        if !self.bending_config_changed {
            return None;
        }
        self.bending_config_changed = false;
        Some(self.bending_config.clone())
    }

    /// Whether the sheet editor requested opening Part settings on the bend table section.
    pub(crate) fn take_open_bend_settings(&mut self) -> bool {
        std::mem::take(&mut self.pending_open_bend_settings)
    }

    /// Override whether the bend table is shown on a sheet (`None` inherits
    /// `auto_insert_bend_table`) and trigger a re-render.
    pub fn set_sheet_bend_table(&mut self, sheet_index: usize, show: Option<bool>, ctx: egui::Context, sources: OpenModels) {
        if self.session_edit(|session| session.set_sheet_bend_table(sheet_index, show)).is_ok() {
            if self.pending.is_some() {
                self.render_needed = true;
            } else {
                self.start_render(ctx, sources);
            }
        }
    }

    /// Override the bend table bottom-left origin in sheet mm (`None` resets it above the title
    /// block) and trigger a re-render.
    pub fn set_sheet_bend_table_origin(&mut self, sheet_index: usize, origin: Option<[f64; 2]>, ctx: egui::Context, sources: OpenModels) {
        if self.session_edit(|session| session.set_sheet_bend_table_origin(sheet_index, origin)).is_ok() {
            if self.pending.is_some() {
                self.render_needed = true;
            } else {
                self.start_render(ctx, sources);
            }
        }
    }

    /// Set or remove (`None`) the hole table configuration of a sheet and trigger a re-render.
    pub fn set_sheet_hole_table(&mut self, sheet_index: usize, table: Option<HoleTableConfig>, ctx: egui::Context, sources: OpenModels) {
        if self.session_edit(|session| session.set_sheet_hole_table(sheet_index, table)).is_ok() {
            self.render_after_edit(ctx, sources);
        }
    }

    /// Override the hole table bottom-left origin in sheet mm (`None` restores automatic
    /// placement) and trigger a re-render.
    pub fn set_sheet_hole_table_origin(&mut self, sheet_index: usize, origin: Option<[f64; 2]>, ctx: egui::Context, sources: OpenModels) {
        if self.session_edit(|session| session.set_sheet_hole_table_origin(sheet_index, origin)).is_ok() {
            self.render_after_edit(ctx, sources);
        }
    }

    fn open_hole_table_editor_for(&mut self, page_index: usize) -> bool {
        let info = self.pages().get(page_index).and_then(|page| {
            let table_view = page.hole_table_config.as_ref().map(|config| config.view).or(page.hole_table_view)?;
            Some((page.name.clone(), table_view))
        });
        let Some((sheet_name, table_view)) = info else { return false };
        open_hole_table_editor(&mut self.view, page_index, sheet_name, table_view);
        true
    }

    fn apply_hole_table_config(&mut self, page_index: usize, config: HoleTableConfig, ctx: egui::Context, sources: OpenModels) -> bool {
        let Some(sheet_index) = self.sheet_index_for_page(page_index) else { return false };
        match self.session_edit(|session| session.set_sheet_hole_table(sheet_index, Some(config))) {
            Ok(()) => {
                self.render_after_edit(ctx, sources);
                true
            }
            Err(error) => {
                self.error = Some(error);
                false
            }
        }
    }

    fn render_after_edit(&mut self, ctx: egui::Context, sources: OpenModels) {
        if self.pending.is_some() {
            self.render_needed = true;
        } else {
            self.start_render(ctx, sources);
        }
    }

    /// Set or reset (`None`) the manual shelf placement of a bend callout and re-render.
    pub fn set_sheet_bend_callout_placement(
        &mut self,
        sheet_index: usize,
        key: &str,
        placement: Option<[f64; 2]>,
        ctx: egui::Context,
        sources: OpenModels,
    ) {
        if self.session_edit(|session| session.set_sheet_bend_callout_placement(sheet_index, key, placement)).is_ok() {
            self.render_after_edit(ctx, sources);
        }
    }

    /// Hide or show one bend callout and re-render.
    pub fn set_sheet_bend_callout_hidden(&mut self, sheet_index: usize, key: &str, hidden: bool, ctx: egui::Context, sources: OpenModels) {
        if self.session_edit(|session| session.set_sheet_bend_callout_hidden(sheet_index, key, hidden)).is_ok() {
            self.render_after_edit(ctx, sources);
        }
    }

    /// Set or clear the note under one bend callout and re-render.
    pub fn set_sheet_bend_callout_note(&mut self, sheet_index: usize, key: &str, note: Option<String>, ctx: egui::Context, sources: OpenModels) {
        if self.session_edit(|session| session.set_sheet_bend_callout_note(sheet_index, key, note)).is_ok() {
            self.render_after_edit(ctx, sources);
        }
    }

    /// Clear the hidden flag on every bend callout of a sheet and re-render.
    pub fn show_all_bend_callouts(&mut self, sheet_index: usize, ctx: egui::Context, sources: OpenModels) {
        if self.session_edit(|session| session.show_all_bend_callouts(sheet_index)).is_ok() {
            self.render_after_edit(ctx, sources);
        }
    }

    /// Set or reset (`None`) the manual shelf placement of a hole callout and re-render.
    pub fn set_sheet_hole_callout_placement(
        &mut self,
        sheet_index: usize,
        key: &str,
        placement: Option<[f64; 2]>,
        ctx: egui::Context,
        sources: OpenModels,
    ) {
        if self.session_edit(|session| session.set_sheet_hole_callout_placement(sheet_index, key, placement)).is_ok() {
            self.render_after_edit(ctx, sources);
        }
    }

    /// Hide or show one hole callout and re-render.
    pub fn set_sheet_hole_callout_hidden(&mut self, sheet_index: usize, key: &str, hidden: bool, ctx: egui::Context, sources: OpenModels) {
        if self.session_edit(|session| session.set_sheet_hole_callout_hidden(sheet_index, key, hidden)).is_ok() {
            self.render_after_edit(ctx, sources);
        }
    }

    /// Set or clear the note under one hole callout and re-render.
    pub fn set_sheet_hole_callout_note(&mut self, sheet_index: usize, key: &str, note: Option<String>, ctx: egui::Context, sources: OpenModels) {
        if self.session_edit(|session| session.set_sheet_hole_callout_note(sheet_index, key, note)).is_ok() {
            self.render_after_edit(ctx, sources);
        }
    }

    /// Clear the hidden flag on every hole callout of a sheet and re-render.
    pub fn show_all_hole_callouts(&mut self, sheet_index: usize, ctx: egui::Context, sources: OpenModels) {
        if self.session_edit(|session| session.show_all_hole_callouts(sheet_index)).is_ok() {
            self.render_after_edit(ctx, sources);
        }
    }

    /// Move the flat pattern view on `sheet_index` to `origin` in paper mm while preserving its
    /// source, scale, rotation, and breaks, and trigger a re-render.
    pub fn move_sheet_flat(&mut self, sheet_index: usize, origin: [f64; 2], ctx: egui::Context, sources: OpenModels) {
        let Some(mut flat) = self.doc().and_then(|doc| doc.sheet_flat(sheet_index).ok().flatten()) else { return };
        flat.origin = Some(origin);
        if self.session_edit(|session| session.set_sheet_flat(sheet_index, Some(flat))).is_ok() {
            if self.pending.is_some() {
                self.render_needed = true;
            } else {
                self.start_render(ctx, sources);
            }
        }
    }

    /// Synthesize and append missing 3D bend dimensions on the selected sheet and trigger a re-render.
    pub fn auto_dimension_bends(&mut self, ctx: egui::Context, sources: OpenModels) {
        let sheet_index = self.selected_sheet();
        let flat_display = self.flat_display;
        let bending_config = self.bending_config.clone();
        let mut preview = DrawingPreview::default();
        preview.set_flat_bend_line_types(flat_display.bend_up.as_line_type(), flat_display.bend_down.as_line_type());
        preview.set_bending_config(bending_config);
        let result = self.session_edit(|session| session.auto_dimension_bends(sheet_index, &mut preview, &|path| sources.lookup(path)));
        if result.is_ok() {
            if self.pending.is_some() {
                self.render_needed = true;
            } else {
                self.start_render(ctx, sources);
            }
        }
    }

    /// Automatically orient, scale, break, and place the flat pattern on the selected sheet,
    /// switching to the new sheet when it overflows, and trigger a re-render.
    pub fn auto_layout_flat(&mut self, ctx: &egui::Context, sources: OpenModels) {
        let sheet_index = self.selected_sheet();
        let flat_display = self.flat_display;
        let bending_config = self.bending_config.clone();
        let mut preview = DrawingPreview::default();
        preview.set_flat_bend_line_types(flat_display.bend_up.as_line_type(), flat_display.bend_down.as_line_type());
        preview.set_bending_config(bending_config);
        let options = self.auto_layout_options.clone();
        let result =
            self.session_edit(|session| session.auto_layout_flat_with_options(sheet_index, &options, &mut preview, &|path| sources.lookup(path)));
        if let Ok(outcome) = result {
            if outcome.created_new_sheet {
                self.select_sheet(outcome.target_sheet);
            }
            if self.pending.is_some() {
                self.render_needed = true;
            } else {
                self.start_render(ctx.clone(), sources);
            }
        }
    }

    pub fn auto_layout_sheet(&mut self, ctx: &egui::Context, sources: OpenModels) {
        let sheet_index = self.selected_sheet();
        let flat_display = self.flat_display;
        let bending_config = self.bending_config.clone();
        let mut preview = DrawingPreview::default();
        preview.set_flat_bend_line_types(flat_display.bend_up.as_line_type(), flat_display.bend_down.as_line_type());
        preview.set_bending_config(bending_config);
        let default_model = sources.default_model().map(|m| (m.path.as_path(), m.level.as_deref()));
        let options = self.auto_layout_options.clone();
        let result = self.session_edit(|session| {
            session.auto_layout_sheet_with_options(sheet_index, default_model, &options, &mut preview, &|path| sources.lookup(path))
        });
        if let Ok((_, flat_outcome)) = result {
            if let Some(outcome) = flat_outcome
                && outcome.created_new_sheet
            {
                self.select_sheet(outcome.target_sheet);
            }
            if self.pending.is_some() {
                self.render_needed = true;
            } else {
                self.start_render(ctx.clone(), sources);
            }
        }
    }

    #[cfg(test)]
    fn load(path: &std::path::Path, sources: &OpenModels) -> Result<LoadedDrawing, String> {
        let doc = DrawingDocument::open(path)?;
        Self::render_doc(&mut DrawingPreview::default(), &doc, sources)
    }

    fn start_render(&mut self, ctx: egui::Context, sources: OpenModels) {
        let Some(session) = &self.session else { return };
        let doc = session.doc().clone();
        let preview = Arc::clone(&self.preview);
        let flat_display = self.flat_display;
        let bending_config = self.bending_config.clone();
        let (tx, pending) = std::sync::mpsc::channel();
        self.pending = Some(pending);
        self.render_needed = false;
        std::thread::spawn(move || {
            let mut preview = preview.lock().unwrap_or_else(|error| error.into_inner());
            preview.set_flat_bend_line_types(flat_display.bend_up.as_line_type(), flat_display.bend_down.as_line_type());
            preview.set_bending_config(bending_config);
            let _ = tx.send(Self::render_doc(&mut preview, &doc, &sources));
            ctx.request_repaint();
        });
    }

    fn poll_preview(&mut self) {
        let outcome = self.pending.as_ref().and_then(|receiver| match receiver.try_recv() {
            Ok(result) => Some(Ok(result)),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(error) => Some(Err(error)),
        });
        if let Some(outcome) = outcome {
            self.pending = None;
            self.tree = None;
            self.loaded = Some(match outcome {
                Ok(result) => result,
                Err(error) => Err(error.to_string()),
            });
            self.pages_generation = self.pages_generation.wrapping_add(1);
            self.view.section_offset = None;
            self.view.section_letter = None;
            let pending = self.pending_link.take();
            if self.loaded.as_ref().is_some_and(|loaded| loaded.is_ok())
                && let Some((sheet, view)) = pending
            {
                self.apply_link_selection(&sheet, view);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn wait_preview(&mut self) {
        for _ in 0..500 {
            self.poll_preview();
            if self.pending.is_none() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn session(&self) -> Option<&DrawingSession> {
        self.session.as_ref()
    }

    pub(crate) fn doc(&self) -> Option<&DrawingDocument> {
        self.session.as_ref().map(DrawingSession::doc)
    }

    pub(crate) fn is_open(&self) -> bool {
        self.session.is_some()
    }

    pub(crate) fn error_text(&self) -> Option<String> {
        match &self.loaded {
            Some(Err(error)) => Some(error.clone()),
            _ => self.error.clone(),
        }
    }

    pub(crate) fn report_error(&mut self, error: String) {
        self.error = Some(error);
    }

    pub(crate) fn clear_error(&mut self) {
        self.error = None;
    }

    pub(crate) fn is_modified(&self) -> bool {
        self.session.as_ref().is_some_and(DrawingSession::is_modified)
    }

    pub(crate) fn can_undo(&self) -> bool {
        self.session.as_ref().is_some_and(DrawingSession::can_undo)
    }

    pub(crate) fn can_redo(&self) -> bool {
        self.session.as_ref().is_some_and(DrawingSession::can_redo)
    }

    pub(crate) fn save(&mut self) -> Result<(), String> {
        let result = match self.session.as_mut() {
            Some(session) => session.save(),
            None => Err("the drawing is not open".into()),
        };
        match &result {
            Ok(()) => self.error = None,
            Err(error) => self.error = Some(error.clone()),
        }
        result
    }

    pub(crate) fn save_as(&mut self, path: std::path::PathBuf) -> Result<(), String> {
        let result = match self.session.as_mut() {
            Some(session) => session.save_as(&path),
            None => Err("the drawing is not open".into()),
        };
        match &result {
            Ok(()) => {
                self.path = path;
                self.error = None;
                self.standards = None;
                self.tree = None;
                self.render_needed = true;
            }
            Err(error) => self.error = Some(error.clone()),
        }
        result
    }

    pub(crate) fn undo(&mut self) -> Result<(), String> {
        self.restore_history(DrawingSession::undo)
    }

    pub(crate) fn redo(&mut self) -> Result<(), String> {
        self.restore_history(DrawingSession::redo)
    }

    fn restore_history(&mut self, step: fn(&mut DrawingSession) -> Result<(), String>) -> Result<(), String> {
        self.session_edit(step)?;
        self.clear_selection();
        self.rename = None;
        self.clamp_selected_sheet();
        Ok(())
    }

    fn session_edit<R>(&mut self, edit: impl FnOnce(&mut DrawingSession) -> Result<R, String>) -> Result<R, String> {
        let result = match self.session.as_mut() {
            Some(session) => edit(session),
            None => Err("the drawing is not open".into()),
        };
        match &result {
            Ok(_) => {
                // A relink preview is a snapshot of the document before this edit.
                self.checking = None;
                if self.replacement.take().is_some() {
                    self.clear_selection();
                }
                self.tree = None;
                self.orientation = None;
                self.render_needed = true;
                self.error = None;
                self.view.section_offset = None;
                self.view.section_letter = None;
            }
            Err(error) => self.error = Some(error.clone()),
        }
        result
    }

    pub(crate) fn add_sheet(&mut self, standard: &str, format: &str) -> Result<usize, String> {
        let result = self.session_edit(|session| session.add_sheet(standard, format));
        if let Ok(index) = result {
            self.select_sheet(index);
        }
        result
    }

    pub(crate) fn remove_sheet(&mut self, index: usize) -> Result<(), String> {
        let result = self.session_edit(|session| session.remove_sheet(index));
        if result.is_ok() {
            self.clear_selection();
            self.rename = None;
            self.clamp_selected_sheet();
        }
        result
    }

    pub(crate) fn rename_sheet(&mut self, index: usize, name: &str) -> Result<(), String> {
        self.cancel_command();
        self.session_edit(|session| session.rename_sheet(index, name))
    }

    pub(crate) fn update_sheet_format(&mut self, index: usize, format: &str, orientation: Option<&str>) -> Result<(), String> {
        self.cancel_command();
        self.session_edit(|session| session.update_sheet_format(index, format, orientation))
    }

    pub(crate) fn update_sheet_standard(&mut self, index: usize, standard: &str) -> Result<(), String> {
        self.cancel_command();
        self.session_edit(|session| session.update_sheet_standard(index, standard))
    }

    pub(crate) fn add_sheet_copy(&mut self) -> Result<usize, String> {
        let selected = self.selected_sheet();
        let (standard, format) = self
            .doc()
            .and_then(|doc| doc.sheets().get(selected))
            .map(|sheet| {
                (
                    sheet.get("standard").and_then(Value::as_str).unwrap_or("ESKD").to_string(),
                    sheet.get("format").and_then(Value::as_str).unwrap_or("A4").to_string(),
                )
            })
            .unwrap_or_else(|| ("ESKD".to_string(), "A4".to_string()));
        self.add_sheet(&standard, &format)
    }

    pub(crate) fn remove_selected_sheet(&mut self) -> Result<(), String> {
        let index = self.selected_sheet();
        self.remove_sheet(index)
    }

    fn clamp_selected_sheet(&mut self) {
        let len = self.doc().map_or(0, |doc| doc.sheets().len());
        if len == 0 {
            self.selected_sheet = 0;
        } else if self.selected_sheet >= len {
            self.selected_sheet = len - 1;
        }
    }

    pub(crate) fn selected_sheet(&self) -> usize {
        let len = self.doc().map_or(0, |doc| doc.sheets().len());
        if len == 0 { 0 } else { self.selected_sheet.min(len - 1) }
    }

    pub(crate) fn selected_orientation(&mut self) -> Option<mcadr_drawing::sheet::Orientation> {
        let index = self.selected_sheet();
        if let Some((cached, orientation)) = self.orientation
            && cached == index
        {
            return orientation;
        }
        let orientation = self.doc()?.sheet_orientation(index).ok();
        self.orientation = Some((index, orientation));
        orientation
    }

    fn ensure_standards(&mut self) {
        if self.standards.is_none() {
            let root = mcadr_model::workspace::project_root(&self.path);
            self.standards =
                Some(mcadr_model::library::load("drawing", root.as_deref()).entries.iter().map(|entry| entry.name().to_string()).collect());
        }
    }

    pub(crate) fn pages(&self) -> &[DrawingPage] {
        self.current().map_or(&[], |drawing| drawing.preview.pages.as_slice())
    }

    pub(crate) fn selected_view(&self) -> Option<(&DrawingPage, mcadr_model::drawing::DrawingView)> {
        let (index, key) = self.selection()?;
        let page = self.current()?.preview.pages.get(index)?;
        let view = page.views.iter().find(|view| view.key() == key)?;
        Some((page, view.clone()))
    }

    pub(crate) fn view_scale(&self) -> Option<f64> {
        self.view.scale
    }

    pub(crate) fn set_view_scale(&mut self, scale: Option<f64>) {
        self.view.scale = scale;
    }

    pub(crate) fn fragment_selected(&self, doc: &DrawingDocument) -> Option<String> {
        self.fragment.clone().filter(|id| doc.local_sketch(id).is_some()).or_else(|| doc.local_sketches().keys().next().cloned())
    }

    pub(crate) fn select_fragment(&mut self, id: Option<String>) {
        self.fragment = id;
    }

    pub(crate) fn fragment_placing(&self) -> bool {
        self.view.fragment_place.is_some()
    }

    pub(crate) fn toggle_fragment_place(&mut self, id: Option<String>) {
        if id.is_some() {
            self.cancel_command();
        }
        self.view.fragment_place = id;
    }

    pub(crate) fn place_local_fragment(&mut self, sheet: usize, sketch: &str, origin: [f64; 2], scale: f64) -> Result<usize, String> {
        self.session_edit(|session| session.place_local_fragment(sheet, sketch, origin, scale))
    }

    pub(crate) fn place_sketch_view(&mut self, sheet: usize, view: mcadr_model::drawing::SketchView) -> Result<usize, String> {
        self.session_edit(|session| session.place_sketch_view(sheet, view))
    }

    #[cfg(test)]
    pub(crate) fn sketch_view_tool_active(&self) -> bool {
        self.sketch_tool.is_active()
    }

    pub(crate) fn commit_local_sketch(&mut self, id: &str, sketch: mcadr_sketch::Sketch) -> Result<(), String> {
        self.session_edit(|session| session.replace_local_sketch(id, sketch))
    }

    pub(crate) fn command_active(&self) -> bool {
        self.view.dimension.is_some()
            || self.view.creation.is_some()
            || self.view.view_tool.is_some()
            || self.view.smart_view.is_some()
            || self.view.leader_tool.is_some()
            || self.view.roughness_tool.is_some()
            || self.view.roughness_editor.is_some()
            || self.view.overall_roughness_editor.is_some()
            || self.view.hole_roughness_editor.is_some()
            || self.view.general_tolerance_editor.is_some()
            || self.view.tolerance_table_editor.is_some()
    }

    pub(crate) fn cancel_command(&mut self) {
        self.view.creation = None;
        self.view.dimension = None;
        self.view.view_tool = None;
        self.view.pending_view_tool_tab = false;
        self.view.pending_view_tool_enter = false;
        self.view.smart_view = None;
        self.view.pending_smart_view_tab = false;
        self.view.pending_smart_view_space = false;
        self.view.pending_smart_view_enter = false;
        self.view.leader_tool = None;
        self.view.move_drag = None;
        self.view.dimension_drag = None;
        self.view.table_drag = None;
        self.view.bend_callout_drag = None;
        self.view.hole_callout_drag = None;
        self.view.flat_drag = None;
        self.view.break_drag = None;
        self.view.inline_note_edit = None;
        self.view.bend_table_editor = None;
        self.view.hole_table_editor = None;
        self.view.tolerance_table_editor = None;
        self.view.hole_datum_pick = None;
        self.view.pending_hole_action = None;
        self.view.label_context_menu = None;
        self.view.leader_editor = None;
        self.view.dimension_editor = None;
        self.view.roughness_tool = None;
        self.view.roughness_editor = None;
        self.view.overall_roughness_editor = None;
        self.view.hole_roughness_editor = None;
        self.view.general_tolerance_editor = None;
        self.view.overall_roughness_drag = None;
        if let Some(editor) = self.view.title_block_editor.take()
            && let Some((center, scale)) = editor.prev_canvas()
        {
            self.view.canvas.restore(center, scale);
        }
        if let Some(editor) = self.view.requirements_editor.take()
            && let Some((center, scale)) = editor.prev_canvas()
        {
            self.view.canvas.restore(center, scale);
        }
        self.cancel_flat_placement();
    }

    fn cancel_flat_placement(&mut self) {
        self.view.fragment_place = None;
        self.sketch_tool.cancel();
        self.view.sketch_place = None;
    }

    pub(crate) fn preview_ready(&self) -> bool {
        self.pending.is_none() && !self.render_needed && self.replacement.is_none() && self.checking.is_none()
    }

    /// Selects `sheet` and its root `view` once the preview is ready.
    pub(crate) fn show_link(&mut self, sheet: &str, view: DimensionView) {
        if self.session.is_none() {
            return;
        }
        self.pending_link = Some((sheet.to_owned(), view));
        if self.preview_ready()
            && self.loaded.as_ref().is_some_and(|loaded| loaded.is_ok())
            && let Some((sheet, view)) = self.pending_link.take()
        {
            self.apply_link_selection(&sheet, view);
        }
    }

    fn apply_link_selection(&mut self, sheet: &str, view: DimensionView) {
        let sheet_index = self.doc().and_then(|doc| doc.sheets().iter().position(|s| s.get("name").and_then(Value::as_str) == Some(sheet)));
        let Some(page_index) = self.pages().iter().position(|page| page.name == sheet) else {
            if let Some(index) = sheet_index {
                self.selected_sheet = index;
                self.clamp_selected_sheet();
            }
            return;
        };
        if self.pages().get(page_index).is_some_and(|page| page.views.iter().any(|candidate| candidate.key() == view)) {
            self.select_view(page_index, view);
        } else if let Some(index) = sheet_index {
            self.select_sheet(index);
        }
    }

    /// Whether the drawing's dimensions can be placed now.
    pub(crate) fn dimension_ready(&self) -> bool {
        self.preview_ready() && self.pages().iter().any(|page| !page.dimension_views.is_empty())
    }

    /// The tree of the drawing: sheets, views, dimensions and technical requirements, with
    /// selection only; the sheet commands live in their own side bar section.
    pub(crate) fn show_tree(&mut self, ui: &mut egui::Ui, lang: &crate::i18n::I18n) {
        if self.session.is_none() {
            return;
        }
        self.refresh_tree(lang);
        let selected = self.selected_sheet();
        let Some((_, rows)) = &self.tree else { return };
        if rows.get(selected).is_none() {
            return;
        }
        let selected_view = self.view.selected_view;
        let selected_modifier = self.view.selected_modifier;
        let selected_dimension = self.view.selected_dimension;
        let selected_leader = self.view.selected_leader;
        let selected_overall_roughness = self.view.selected_overall_roughness;
        let selected_requirements = self.view.selected_requirements;
        let selected_table = self.view.selected_table;
        let selected_tolerance_item = self.view.selected_tolerance_item;
        let selected_bend_callout = self.view.selected_bend_callout.clone();
        let selected_hole_callout = self.view.selected_hole_callout.clone();
        let highlighted_view_label = self.view.highlighted_view_label;
        let mut sheet_click = None;
        let mut view_click = None;
        let mut view_double_click = None;
        let mut flat_delete = None;
        let mut view_label_click = None;
        let mut view_label_double_click = None;
        let mut modifier_click = None;
        let mut modifier_double_click = None;
        let mut dim_click = None;
        let mut dim_double_click = None;
        let mut leader_click = None;
        let mut leader_double_click = None;
        let mut roughness_click = None;
        let mut roughness_double_click = None;
        let mut overall_roughness_click = None;
        let mut overall_roughness_double_click = None;
        let mut req_click = None;
        let mut req_double_click = None;
        let mut table_click = None;
        let mut table_double_click = None;
        let mut general_tolerance_click = None;
        let mut general_tolerance_double_click = None;
        let mut tolerance_zone_click = None;
        let mut tolerance_note_click = None;
        let mut tolerance_delete = None;
        let mut bend_callout_click = None;
        let mut bend_callout_double_click = None;
        let mut bend_callout_action = None;
        let mut hole_callout_click = None;
        let mut hole_callout_double_click = None;
        let mut hole_callout_action = None;
        let tree_height = (ui.available_height() * 0.35).clamp(120.0, 360.0);
        egui::ScrollArea::vertical().max_height(tree_height).id_salt("drawing-document-tree").auto_shrink([false, true]).show(ui, |ui| {
            for (index, row) in rows.iter().enumerate() {
                let title = format!("{} — {} {}", row.name, row.standard, row.format);
                if selectable_wrapped(ui, selected == index, &title).clicked() {
                    sheet_click = Some(index);
                }
                if row.views.is_empty()
                    && !row.has_flat
                    && row.dimensions.is_empty()
                    && row.leaders.is_empty()
                    && row.bend_callouts.is_empty()
                    && row.hole_callouts.is_empty()
                    && row.tables.is_empty()
                    && row.general_tolerance.is_none()
                    && row.tolerance_zones.is_empty()
                    && row.tolerance_notes.is_empty()
                    && row.requirements.is_none()
                {
                    continue;
                }
                ui.indent(("drawing-sheet-details", index), |ui| {
                    for view in &row.views {
                        ui.horizontal_wrapped(|ui| {
                            if view.depth > 0 {
                                ui.add_space(view.depth as f32 * 16.0);
                            }
                            let on = row.page_index.is_some_and(|page| selected_view == Some((page, view.key)));
                            let resp = selectable_wrapped(ui, on, &view.label);
                            if resp.double_clicked() && view.is_specialized {
                                view_double_click = Some((index, row.page_index, view.key));
                            } else if resp.clicked() {
                                view_click = Some((index, row.page_index, view.key));
                            }
                        });
                        if let Some(callout_text) = &view.callout_label {
                            ui.horizontal_wrapped(|ui| {
                                ui.add_space((view.depth + 1) as f32 * 16.0);
                                let on = row.page_index.is_some_and(|page| highlighted_view_label == Some((page, view.key)));
                                let resp = selectable_wrapped(ui, on, callout_text);
                                if resp.double_clicked() {
                                    view_label_double_click = Some((index, row.page_index, view.key, view.callout_anchor_mm));
                                } else if resp.clicked() {
                                    view_label_click = Some((index, row.page_index, view.key, view.callout_anchor_mm));
                                }
                            });
                        }
                        for modifier in &view.modifiers {
                            ui.horizontal_wrapped(|ui| {
                                ui.add_space((view.depth + 1) as f32 * 16.0);
                                let on = row.page_index.is_some_and(|page| selected_modifier == Some((page, view.key, modifier.kind)));
                                let resp = selectable_wrapped(ui, on, &modifier.label);
                                if resp.double_clicked() {
                                    modifier_double_click = Some((index, row.page_index, view.key, modifier.kind, modifier.target_mm));
                                } else if resp.clicked() {
                                    modifier_click = Some((index, row.page_index, view.key, modifier.kind, modifier.target_mm));
                                }
                            });
                        }
                    }
                    if row.has_flat {
                        let on = row.page_index.is_some_and(|page| selected_view == Some((page, DimensionView::Flat)));
                        let flat_label = dimensions::view_label(lang, DimensionView::Flat);
                        let remove_label = lang.t("drawing-view-flat-remove", "Remove flat pattern");
                        let mut deleted = false;
                        let resp = ui
                            .horizontal_wrapped(|ui| {
                                let resp = selectable_wrapped(ui, on, &flat_label);
                                if ui.small_button("×").on_hover_text(remove_label).clicked() {
                                    deleted = true;
                                }
                                resp
                            })
                            .inner;
                        resp.context_menu(|ui| {
                            if ui.button(remove_label).clicked() {
                                deleted = true;
                                ui.close();
                            }
                        });
                        if deleted {
                            flat_delete = Some(index);
                        } else if resp.clicked() {
                            view_click = Some((index, row.page_index, DimensionView::Flat));
                        }
                    }
                    if !row.dimensions.is_empty() {
                        ui.label(format!("{}: {}", lang.t("drawing-dimensions", "Dimensions"), row.dimensions.len()));
                        for dimension in &row.dimensions {
                            let on = row.page_index.is_some_and(|page| selected_dimension == Some((page, dimension.index)));
                            let resp = selectable_wrapped(ui, on, &dimension.label);
                            if resp.double_clicked() {
                                dim_double_click = Some((index, row.page_index, dimension.index));
                            } else if resp.clicked() {
                                dim_click = Some((index, row.page_index, dimension.index));
                            }
                        }
                    }
                    if !row.leaders.is_empty() {
                        ui.label(format!("{}: {}", lang.t("drawing-leaders", "Leaders & notes"), row.leaders.len()));
                        for leader in &row.leaders {
                            let on = row.page_index.is_some_and(|page| selected_leader == Some((page, leader.index)));
                            let resp = selectable_wrapped(ui, on, &leader.label);
                            if resp.double_clicked() {
                                leader_double_click = Some((index, row.page_index, leader.index));
                            } else if resp.clicked() {
                                leader_click = Some((index, row.page_index, leader.index));
                            }
                        }
                    }
                    if !row.roughness.is_empty() || row.overall_roughness {
                        let count = row.roughness.len() + usize::from(row.overall_roughness);
                        ui.label(format!("{}: {}", lang.t("drawing-roughness-group", "Roughness"), count));
                        for item in &row.roughness {
                            let on = row.page_index.is_some_and(|page| selected_dimension == Some((page, item.index)));
                            let resp = selectable_wrapped(ui, on, &item.label);
                            if resp.double_clicked() {
                                roughness_double_click = Some((index, row.page_index, item.index));
                            } else if resp.clicked() {
                                roughness_click = Some((index, row.page_index, item.index));
                            }
                        }
                        if row.overall_roughness {
                            let label = lang.t("drawing-roughness-overall-row", "Overall roughness (top-right corner)");
                            let on = row.page_index.is_some_and(|page| selected_overall_roughness == Some(page));
                            let resp = selectable_wrapped(ui, on, label);
                            if resp.double_clicked() {
                                overall_roughness_double_click = Some((index, row.page_index));
                            } else if resp.clicked() {
                                overall_roughness_click = Some((index, row.page_index));
                            }
                        }
                    }
                    if row.general_tolerance.is_some() || !row.tolerance_zones.is_empty() || !row.tolerance_notes.is_empty() {
                        let count = usize::from(row.general_tolerance.is_some()) + row.tolerance_zones.len() + row.tolerance_notes.len();
                        ui.label(format!("{}: {}", lang.t("drawing-tolerances-group", "Tolerances"), count));
                        if let Some(text) = &row.general_tolerance {
                            let on = row.page_index.is_some_and(|page| selected_tolerance_item == Some(ToleranceSelection::General { page }));
                            let label = format!("{}: {text}", lang.t("drawing-general-tolerance-row", "General tolerance"));
                            let resp = selectable_wrapped(ui, on, &label);
                            if resp.double_clicked() {
                                general_tolerance_double_click = Some((index, row.page_index));
                            } else if resp.clicked() {
                                general_tolerance_click = Some((index, row.page_index));
                            }
                        }
                        for zone in &row.tolerance_zones {
                            let on = row
                                .page_index
                                .is_some_and(|page| selected_tolerance_item == Some(ToleranceSelection::Zone { page, index: zone.index }));
                            let resp = selectable_wrapped(ui, on, &zone.label);
                            if row.page_index.is_some() {
                                resp.context_menu(|ui| {
                                    if ui.button(lang.t("drawing-delete", "Delete")).clicked() {
                                        tolerance_delete = row.page_index.map(|page| ToleranceSelection::Zone { page, index: zone.index });
                                        ui.close();
                                    }
                                });
                            }
                            if resp.clicked() {
                                tolerance_zone_click = Some((index, row.page_index, zone.index));
                            }
                        }
                        for note in &row.tolerance_notes {
                            let on = row
                                .page_index
                                .is_some_and(|page| selected_tolerance_item == Some(ToleranceSelection::Note { page, index: note.index }));
                            let resp = selectable_wrapped(ui, on, &note.label);
                            if row.page_index.is_some() {
                                resp.context_menu(|ui| {
                                    if ui.button(lang.t("drawing-delete", "Delete")).clicked() {
                                        tolerance_delete = row.page_index.map(|page| ToleranceSelection::Note { page, index: note.index });
                                        ui.close();
                                    }
                                });
                            }
                            if resp.clicked() {
                                tolerance_note_click = Some((index, row.page_index, note.index));
                            }
                        }
                    }
                    if !row.bend_callouts.is_empty() {
                        ui.label(format!("{}: {}", lang.t("drawing-bend-callouts", "Bend callouts"), row.bend_callouts.len()));
                        for callout in &row.bend_callouts {
                            let on = row.page_index.is_some_and(|page| {
                                selected_bend_callout.as_ref().is_some_and(|(selected_page, key)| *selected_page == page && *key == callout.key)
                            });
                            let label = if callout.hidden {
                                format!("{} {}", callout.label, lang.t("drawing-bend-callout-hidden-suffix", "(hidden)"))
                            } else {
                                callout.label.clone()
                            };
                            let resp = selectable_wrapped(ui, on, &label);
                            if row.page_index.is_some() {
                                resp.context_menu(|ui| {
                                    if callout.is_manual
                                        && ui.button(lang.t("drawing-bend-callout-reset-position", "Reset to auto position")).clicked()
                                    {
                                        bend_callout_action = Some(BendCalloutTreeAction::Reset { sheet_index: index, key: callout.key.clone() });
                                        ui.close();
                                    }
                                    let toggle = if callout.hidden {
                                        lang.t("drawing-bend-callout-show", "Show")
                                    } else {
                                        lang.t("drawing-bend-callout-hide", "Hide")
                                    };
                                    if ui.button(toggle).clicked() {
                                        bend_callout_action = Some(BendCalloutTreeAction::SetHidden {
                                            sheet_index: index,
                                            key: callout.key.clone(),
                                            hidden: !callout.hidden,
                                        });
                                        ui.close();
                                    }
                                    if ui.button(lang.t("drawing-bend-callout-show-all", "Show hidden bend callouts")).clicked() {
                                        bend_callout_action = Some(BendCalloutTreeAction::ShowAll { sheet_index: index });
                                        ui.close();
                                    }
                                });
                            }
                            if resp.double_clicked() {
                                bend_callout_double_click = Some((index, row.page_index, callout.key.clone()));
                            } else if resp.clicked() {
                                bend_callout_click = Some((index, row.page_index, callout.key.clone()));
                            }
                        }
                    }
                    if !row.hole_callouts.is_empty() {
                        ui.label(format!("{}: {}", lang.t("drawing-hole-callouts", "Hole designations"), row.hole_callouts.len()));
                        for callout in &row.hole_callouts {
                            let on = row.page_index.is_some_and(|page| {
                                selected_hole_callout.as_ref().is_some_and(|(selected_page, key)| *selected_page == page && *key == callout.key)
                            });
                            let label = if callout.hidden {
                                format!("{} {}", callout.label, lang.t("drawing-hole-callout-hidden-suffix", "(hidden)"))
                            } else {
                                callout.label.clone()
                            };
                            let resp = selectable_wrapped(ui, on, &label);
                            if row.page_index.is_some() {
                                resp.context_menu(|ui| {
                                    if callout.is_manual
                                        && ui.button(lang.t("drawing-hole-callout-reset-position", "Reset to auto position")).clicked()
                                    {
                                        hole_callout_action = Some(HoleCalloutTreeAction::Reset { sheet_index: index, key: callout.key.clone() });
                                        ui.close();
                                    }
                                    let toggle = if callout.hidden {
                                        lang.t("drawing-hole-callout-show", "Show")
                                    } else {
                                        lang.t("drawing-hole-callout-hide", "Hide")
                                    };
                                    if ui.button(toggle).clicked() {
                                        hole_callout_action = Some(HoleCalloutTreeAction::SetHidden {
                                            sheet_index: index,
                                            key: callout.key.clone(),
                                            hidden: !callout.hidden,
                                        });
                                        ui.close();
                                    }
                                    if ui.button(lang.t("drawing-hole-callout-show-all", "Show hidden hole designations")).clicked() {
                                        hole_callout_action = Some(HoleCalloutTreeAction::ShowAll { sheet_index: index });
                                        ui.close();
                                    }
                                });
                            }
                            if resp.double_clicked() {
                                hole_callout_double_click = Some((index, row.page_index, callout.key.clone()));
                            } else if resp.clicked() {
                                hole_callout_click = Some((index, row.page_index, callout.key.clone()));
                            }
                        }
                    }
                    if let Some(requirements) = &row.requirements {
                        let heading = format!("{}: {}", lang.t("drawing-technical-requirements", "Technical requirements"), requirements.len());
                        let on = row.page_index.is_some_and(|page| selected_requirements == Some(page));
                        let resp = selectable_wrapped(ui, on, &heading);
                        if resp.double_clicked() {
                            req_double_click = Some((index, row.page_index));
                        } else if resp.clicked() {
                            req_click = Some((index, row.page_index));
                        }
                        for line in requirements {
                            weak_wrapped(ui, line);
                        }
                    }
                    if !row.tables.is_empty() {
                        ui.label(format!("{}: {}", lang.t("drawing-tables-group", "Tables"), row.tables.len()));
                        for table in &row.tables {
                            let on = row.page_index.is_some_and(|page| selected_table == Some((page, table.index)));
                            let resp = selectable_wrapped(ui, on, &table.label);
                            if resp.double_clicked() {
                                table_double_click = Some((index, row.page_index, table.index));
                            } else if resp.clicked() {
                                table_click = Some((index, row.page_index, table.index));
                            }
                        }
                    }
                });
            }
        });
        if let Some(index) = sheet_click {
            self.select_sheet(index);
        }
        if let Some(sheet) = flat_delete {
            self.apply_view_tool_commit(view_tools::ToolCommit::SetSheetFlat { sheet, flat: None });
            if self.view.selected_view.is_some_and(|(_, key)| key == DimensionView::Flat) {
                self.view.selected_view = None;
            }
        }
        if let Some((sheet, page_index, key)) = view_click.or(view_double_click) {
            let open_editor = view_double_click.is_some();
            let command = if open_editor { None } else { self.view.creation.take() };
            self.select_sheet(sheet);
            self.view.section_offset = None;
            self.view.section_letter = None;
            self.view.creation = command;
            self.view.selected_view = page_index.map(|page| (page, key));
            self.view.selected_modifier = None;
            self.view.selected_dimension = None;
            self.view.selected_leader = None;
            self.view.selected_overall_roughness = None;
            self.view.selected_requirements = None;
            self.view.selected_table = None;
            self.view.selected_bend_callout = None;
            self.view.selected_hole_callout = None;
            self.view.highlighted_view_label = None;
            self.view.focus_target_mm = page_index.and_then(|pi| {
                let page = self.pages().get(pi)?;
                let center = view_center_mm(page, key)?;
                Some([center[0] + page.sheet.origin_x_mm, center[1]])
            });
            if open_editor {
                self.cancel_command();
                self.view.aux_edit = None;
                self.view.local_edit = None;
                self.view.detail_edit = None;
                self.view.complex_edit = None;
            }
            self.rename = None;
        }
        if let Some((sheet, page_index, key, kind, target_mm)) = modifier_click.or(modifier_double_click) {
            let open_editor = modifier_double_click.is_some();
            let command = self.view.creation.take();
            self.select_sheet(sheet);
            self.view.section_offset = None;
            self.view.section_letter = None;
            self.view.creation = command;
            self.view.selected_view = page_index.map(|page| (page, key));
            self.view.selected_modifier = page_index.map(|page| (page, key, kind));
            self.view.selected_dimension = None;
            self.view.selected_table = None;
            self.view.selected_bend_callout = None;
            self.view.selected_hole_callout = None;
            self.view.highlighted_view_label = None;
            self.view.focus_target_mm = page_index.and_then(|pi| {
                let page = self.pages().get(pi)?;
                let target = target_mm.or_else(|| view_center_mm(page, key))?;
                Some([target[0] + page.sheet.origin_x_mm, target[1]])
            });
            if open_editor && let Some(pi) = page_index {
                self.open_view_modifier_editor(pi, key, kind);
            }
            self.rename = None;
        }
        if let Some((sheet, page_index, key, anchor_mm)) = view_label_click.or(view_label_double_click) {
            let open_editor = view_label_double_click.is_some();
            let command = self.view.creation.take();
            self.select_sheet(sheet);
            self.view.section_offset = None;
            self.view.section_letter = None;
            self.view.creation = command;
            self.view.selected_view = page_index.map(|page| (page, key));
            self.view.selected_modifier = None;
            self.view.selected_dimension = None;
            self.view.selected_table = None;
            self.view.selected_bend_callout = None;
            self.view.selected_hole_callout = None;
            self.view.highlighted_view_label = page_index.map(|page| (page, key));
            self.view.focus_target_mm = page_index.and_then(|pi| {
                let page = self.pages().get(pi)?;
                let anchor = anchor_mm.or_else(|| {
                    let mark = page.view_label(key)?;
                    Some([mark.anchor[0] + mark.width_mm * 0.5, mark.anchor[1] + mark.height_mm * 0.5])
                })?;
                Some([anchor[0] + page.sheet.origin_x_mm, anchor[1]])
            });
            if open_editor
                && let Some(pi) = page_index
                && let Some(page) = self
                    .replacement
                    .as_ref()
                    .map(|r| &r.drawing)
                    .or_else(|| self.loaded.as_ref()?.as_ref().ok())
                    .and_then(|d| d.preview.pages.get(pi))
            {
                open_inline_view_note(&mut self.view, page, pi, key);
            }
            self.rename = None;
        }
        if let Some((sheet, page_index, dim_index)) = dim_click.or(dim_double_click) {
            let open_editor = dim_double_click.is_some();
            self.select_sheet(sheet);
            self.view.selected_view = None;
            self.view.selected_modifier = None;
            self.view.highlighted_view_label = None;
            self.view.selected_edge = None;
            self.view.selected_dimension = page_index.map(|page| (page, dim_index));
            self.view.selected_leader = None;
            self.view.selected_requirements = None;
            self.view.selected_table = None;
            self.view.selected_bend_callout = None;
            self.view.selected_hole_callout = None;
            self.view.focus_target_mm = page_index.and_then(|pi| {
                let page = self.pages().get(pi)?;
                let mark = page.dimension_label(dim_index)?;
                Some([mark.center[0] + page.sheet.origin_x_mm, mark.center[1]])
            });
            if open_editor
                && let Some(pi) = page_index
                && let Some(page) = self
                    .replacement
                    .as_ref()
                    .map(|r| &r.drawing)
                    .or_else(|| self.loaded.as_ref()?.as_ref().ok())
                    .and_then(|d| d.preview.pages.get(pi))
            {
                open_dimension_editor(&mut self.view, page, pi, dim_index);
            }
            self.rename = None;
        }
        if let Some((sheet, page_index, annotation_index)) = leader_click.or(leader_double_click) {
            let open_editor = leader_double_click.is_some();
            self.select_sheet(sheet);
            self.view.selected_view = None;
            self.view.selected_modifier = None;
            self.view.selected_dimension = None;
            self.view.selected_requirements = None;
            self.view.selected_table = None;
            self.view.selected_bend_callout = None;
            self.view.selected_hole_callout = None;
            self.view.selected_edge = None;
            self.view.highlighted_view_label = None;
            self.view.selected_leader = page_index.map(|page| (page, annotation_index));
            self.view.focus_target_mm = page_index.and_then(|pi| {
                let page = self.pages().get(pi)?;
                let mark = page.dimension_label(annotation_index)?;
                Some([mark.center[0] + page.sheet.origin_x_mm, mark.center[1]])
            });
            if open_editor
                && let Some(pi) = page_index
                && let Some(page) = self
                    .replacement
                    .as_ref()
                    .map(|r| &r.drawing)
                    .or_else(|| self.loaded.as_ref()?.as_ref().ok())
                    .and_then(|d| d.preview.pages.get(pi))
            {
                open_leader_editor(&mut self.view, page, pi, annotation_index);
            }
            self.rename = None;
        }
        if let Some((sheet, page_index, annotation_index)) = roughness_click.or(roughness_double_click) {
            let open_editor = roughness_double_click.is_some();
            self.select_sheet(sheet);
            self.view.selected_view = None;
            self.view.selected_modifier = None;
            self.view.selected_leader = None;
            self.view.selected_requirements = None;
            self.view.selected_table = None;
            self.view.selected_bend_callout = None;
            self.view.selected_hole_callout = None;
            self.view.selected_edge = None;
            self.view.highlighted_view_label = None;
            self.view.selected_overall_roughness = None;
            self.view.selected_dimension = page_index.map(|page| (page, annotation_index));
            if open_editor
                && let Some(pi) = page_index
                && let Some(page) = self
                    .replacement
                    .as_ref()
                    .map(|r| &r.drawing)
                    .or_else(|| self.loaded.as_ref()?.as_ref().ok())
                    .and_then(|d| d.preview.pages.get(pi))
            {
                open_roughness_editor(&mut self.view, page, pi, annotation_index);
            }
            self.rename = None;
        }
        if let Some((sheet, page_index)) = overall_roughness_click.or(overall_roughness_double_click) {
            let open_editor = overall_roughness_double_click.is_some();
            self.select_sheet(sheet);
            self.view.selected_view = None;
            self.view.selected_modifier = None;
            self.view.selected_dimension = None;
            self.view.selected_leader = None;
            self.view.selected_requirements = None;
            self.view.selected_table = None;
            self.view.selected_bend_callout = None;
            self.view.selected_hole_callout = None;
            self.view.selected_edge = None;
            self.view.highlighted_view_label = None;
            self.view.selected_overall_roughness = page_index;
            if open_editor && let Some(pi) = page_index {
                self.open_overall_roughness_editor_at(pi);
            }
            self.rename = None;
        }
        if let Some((sheet, page_index)) = req_click.or(req_double_click) {
            let open_editor = req_double_click.is_some();
            self.select_sheet(sheet);
            self.view.selected_view = None;
            self.view.selected_modifier = None;
            self.view.selected_dimension = None;
            self.view.selected_leader = None;
            self.view.selected_table = None;
            self.view.selected_bend_callout = None;
            self.view.selected_hole_callout = None;
            self.view.selected_edge = None;
            self.view.highlighted_view_label = None;
            self.view.selected_requirements = page_index;
            if open_editor && let Some(pi) = page_index {
                self.open_requirements_editor_at(pi);
            }
            self.rename = None;
        }
        if let Some((sheet, page_index, table_index)) = table_click.or(table_double_click) {
            let open_editor = table_double_click.is_some();
            self.select_sheet(sheet);
            self.view.selected_view = None;
            self.view.selected_modifier = None;
            self.view.selected_dimension = None;
            self.view.selected_leader = None;
            self.view.selected_requirements = None;
            self.view.selected_bend_callout = None;
            self.view.selected_hole_callout = None;
            self.view.selected_edge = None;
            self.view.highlighted_view_label = None;
            self.view.selected_table = page_index.map(|page| (page, table_index));
            self.view.selected_tolerance_item = None;
            self.view.focus_target_mm = page_index.and_then(|pi| {
                let page = self.pages().get(pi)?;
                let rect = match table_index {
                    TABLE_INDEX_HOLE => page.hole_table_rect?,
                    TABLE_INDEX_BEND => page.bend_table_rect?,
                    TABLE_INDEX_TOLERANCE => page.tolerance_table_rect?,
                    _ => return None,
                };
                let [x, y, w, h] = rect;
                Some([x + w * 0.5 + page.sheet.origin_x_mm, y + h * 0.5])
            });
            if open_editor && let Some(pi) = page_index {
                if table_index == TABLE_INDEX_BEND {
                    if let Some(page) = self
                        .replacement
                        .as_ref()
                        .map(|r| &r.drawing)
                        .or_else(|| self.loaded.as_ref()?.as_ref().ok())
                        .and_then(|d| d.preview.pages.get(pi))
                    {
                        open_bend_table_editor(&mut self.view, page, pi);
                    }
                } else if table_index == TABLE_INDEX_HOLE {
                    self.open_hole_table_editor_for(pi);
                } else if table_index == TABLE_INDEX_TOLERANCE
                    && let Some(page) = self
                        .replacement
                        .as_ref()
                        .map(|r| &r.drawing)
                        .or_else(|| self.loaded.as_ref()?.as_ref().ok())
                        .and_then(|d| d.preview.pages.get(pi))
                {
                    open_tolerance_table_editor(&mut self.view, page, pi);
                }
            }
            self.rename = None;
        }
        if let Some((sheet, page_index)) = general_tolerance_click.or(general_tolerance_double_click) {
            let open_editor = general_tolerance_double_click.is_some();
            self.select_sheet(sheet);
            self.view.selected_view = None;
            self.view.selected_modifier = None;
            self.view.selected_dimension = None;
            self.view.selected_leader = None;
            self.view.selected_requirements = None;
            self.view.selected_table = None;
            self.view.selected_bend_callout = None;
            self.view.selected_hole_callout = None;
            self.view.selected_edge = None;
            self.view.highlighted_view_label = None;
            self.view.selected_tolerance_item = page_index.map(|page| ToleranceSelection::General { page });
            self.view.focus_target_mm = page_index.and_then(|pi| {
                let page = self.pages().get(pi)?;
                let [x, y, w, h] = page.general_tolerance_rect?;
                Some([x + w * 0.5 + page.sheet.origin_x_mm, y + h * 0.5])
            });
            if open_editor
                && let Some(pi) = page_index
                && let Some(current) = self.pages().get(pi).and_then(|page| page.general_tolerance.clone())
            {
                self.cancel_command();
                open_general_tolerance_editor(&mut self.view, pi, Some(&current));
            }
            self.rename = None;
        }
        if let Some((sheet, page_index, zone_index)) = tolerance_zone_click {
            self.select_sheet(sheet);
            self.view.selected_view = None;
            self.view.selected_modifier = None;
            self.view.selected_dimension = None;
            self.view.selected_leader = None;
            self.view.selected_requirements = None;
            self.view.selected_table = None;
            self.view.selected_bend_callout = None;
            self.view.selected_hole_callout = None;
            self.view.selected_edge = None;
            self.view.highlighted_view_label = None;
            self.view.selected_tolerance_item = page_index.map(|page| ToleranceSelection::Zone { page, index: zone_index });
            self.view.focus_target_mm = page_index.and_then(|pi| {
                let page = self.pages().get(pi)?;
                let point = page.tolerance_zone_boundaries.get(zone_index)?.points.first()?;
                Some([point[0] + page.sheet.origin_x_mm, point[1]])
            });
            self.rename = None;
        }
        if let Some((sheet, page_index, note_index)) = tolerance_note_click {
            self.select_sheet(sheet);
            self.view.selected_view = None;
            self.view.selected_modifier = None;
            self.view.selected_dimension = None;
            self.view.selected_leader = None;
            self.view.selected_requirements = None;
            self.view.selected_table = None;
            self.view.selected_bend_callout = None;
            self.view.selected_hole_callout = None;
            self.view.selected_edge = None;
            self.view.highlighted_view_label = None;
            self.view.selected_tolerance_item = page_index.map(|page| ToleranceSelection::Note { page, index: note_index });
            self.view.focus_target_mm = page_index.and_then(|pi| {
                let page = self.pages().get(pi)?;
                let [x, y, w, h] = *page.tolerance_note_rects.get(&note_index)?;
                Some([x + w * 0.5 + page.sheet.origin_x_mm, y + h * 0.5])
            });
            self.rename = None;
        }
        if let Some(selection) = tolerance_delete {
            self.delete_tolerance_selection(selection);
        }
        let bend_callout_activate = bend_callout_click.or(bend_callout_double_click.clone());
        if let Some((sheet, page_index, key)) = bend_callout_activate {
            let open_editor = bend_callout_double_click.is_some();
            self.select_sheet(sheet);
            self.view.selected_view = None;
            self.view.selected_break = None;
            self.view.selected_modifier = None;
            self.view.selected_dimension = None;
            self.view.selected_leader = None;
            self.view.selected_requirements = None;
            self.view.selected_table = None;
            self.view.selected_edge = None;
            self.view.highlighted_view_label = None;
            self.view.section_offset = None;
            self.view.section_letter = None;
            self.view.selected_bend_callout = page_index.map(|page| (page, key.clone()));
            self.view.selected_hole_callout = None;
            self.view.focus_target_mm = page_index.and_then(|pi| {
                let page = self.pages().get(pi)?;
                let callout = page.bend_callouts.iter().find(|callout| callout.key == key)?;
                Some([callout.rect[0] + callout.rect[2] * 0.5 + page.sheet.origin_x_mm, callout.rect[1] + callout.rect[3] * 0.5])
            });
            if open_editor
                && let Some(pi) = page_index
                && let Some(page) = self
                    .replacement
                    .as_ref()
                    .map(|r| &r.drawing)
                    .or_else(|| self.loaded.as_ref()?.as_ref().ok())
                    .and_then(|d| d.preview.pages.get(pi))
            {
                open_bend_callout_note(&mut self.view, page, pi, &key);
            }
            self.rename = None;
        }
        if let Some(action) = bend_callout_action {
            let result = match action {
                BendCalloutTreeAction::Reset { sheet_index, key } => {
                    self.session_edit(|session| session.set_sheet_bend_callout_placement(sheet_index, &key, None))
                }
                BendCalloutTreeAction::SetHidden { sheet_index, key, hidden } => {
                    self.session_edit(|session| session.set_sheet_bend_callout_hidden(sheet_index, &key, hidden))
                }
                BendCalloutTreeAction::ShowAll { sheet_index } => self.session_edit(|session| session.show_all_bend_callouts(sheet_index)),
            };
            if let Err(error) = result {
                self.error = Some(error);
            }
            self.rename = None;
        }
        let hole_callout_activate = hole_callout_click.or(hole_callout_double_click.clone());
        if let Some((sheet, page_index, key)) = hole_callout_activate {
            let open_editor = hole_callout_double_click.is_some();
            self.select_sheet(sheet);
            self.view.selected_view = None;
            self.view.selected_break = None;
            self.view.selected_modifier = None;
            self.view.selected_dimension = None;
            self.view.selected_leader = None;
            self.view.selected_requirements = None;
            self.view.selected_table = None;
            self.view.selected_bend_callout = None;
            self.view.selected_hole_callout = None;
            self.view.selected_edge = None;
            self.view.highlighted_view_label = None;
            self.view.section_offset = None;
            self.view.section_letter = None;
            self.view.selected_hole_callout = page_index.map(|page| (page, key.clone()));
            self.view.focus_target_mm = page_index.and_then(|pi| {
                let page = self.pages().get(pi)?;
                let callout = page.hole_callouts.iter().find(|callout| callout.key == key)?;
                Some([callout.rect[0] + callout.rect[2] * 0.5 + page.sheet.origin_x_mm, callout.rect[1] + callout.rect[3] * 0.5])
            });
            if open_editor
                && let Some(pi) = page_index
                && let Some(page) = self
                    .replacement
                    .as_ref()
                    .map(|r| &r.drawing)
                    .or_else(|| self.loaded.as_ref()?.as_ref().ok())
                    .and_then(|d| d.preview.pages.get(pi))
            {
                open_hole_callout_note(&mut self.view, page, pi, &key, lang);
            }
            self.rename = None;
        }
        if let Some(action) = hole_callout_action {
            let result = match action {
                HoleCalloutTreeAction::Reset { sheet_index, key } => {
                    self.session_edit(|session| session.set_sheet_hole_callout_placement(sheet_index, &key, None))
                }
                HoleCalloutTreeAction::SetHidden { sheet_index, key, hidden } => {
                    self.session_edit(|session| session.set_sheet_hole_callout_hidden(sheet_index, &key, hidden))
                }
                HoleCalloutTreeAction::ShowAll { sheet_index } => self.session_edit(|session| session.show_all_hole_callouts(sheet_index)),
            };
            if let Err(error) = result {
                self.error = Some(error);
            }
            self.rename = None;
        }
        self.clamp_selected_sheet();
    }

    fn refresh_tree(&mut self, lang: &crate::i18n::I18n) {
        self.clamp_selected_sheet();
        if self.tree.as_ref().is_none_or(|(code, _)| code != lang.code()) {
            self.tree = Some((lang.code().to_owned(), self.sheet_tree(lang)));
        }
    }

    /// The "Sheet" section: add, remove and rename a sheet, and its standard.
    fn capture_view_tool_keys(&mut self, ui: &mut egui::Ui) {
        self.capture_smart_view_keys(ui);
        if let Some(tool) = self.view.view_tool.as_ref()
            && !ui.ctx().text_edit_focused()
            && self.selection().is_some()
        {
            let (tab, enter) = ui.input_mut(|i| {
                let tab = tool.wants_tab() && i.consume_key(egui::Modifiers::NONE, egui::Key::Tab);
                let enter = tool.wants_enter() && i.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
                (tab, enter)
            });
            self.view.pending_view_tool_tab |= tab;
            self.view.pending_view_tool_enter |= enter;
        }
    }

    pub(crate) fn sheet_controls(&mut self, ui: &mut egui::Ui, lang: &crate::i18n::I18n) {
        use crate::icons::{self, Icon};
        self.capture_view_tool_keys(ui);
        if self.session.is_none() {
            return;
        }
        self.ensure_standards();
        self.refresh_tree(lang);
        let selected = self.selected_sheet();
        let Some((_, rows)) = &self.tree else { return };
        let Some(row) = rows.get(selected) else { return };
        let count = rows.len();
        let standard = row.standard.clone();
        let name = row.name.clone();
        let standards = self.standards.clone().unwrap_or_default();
        let mut rename = self.rename.take();
        let mut start_rename = None;
        let mut commit_rename = None;
        let mut cancel_rename = false;
        let mut add = false;
        let mut remove = false;
        let mut standard_change = None;
        let add_label = lang.t("drawing-sheet-add", "Add sheet");
        let remove_label = lang.t("drawing-sheet-remove", "Remove sheet");
        let rename_label = lang.t("drawing-sheet-rename", "Rename");
        ui.horizontal_wrapped(|ui| {
            if icons::button(ui, Icon::SheetAdd, add_label, add_label, true).clicked() {
                add = true;
            }
            if icons::button(ui, Icon::SheetRemove, remove_label, remove_label, count > 1).clicked() {
                remove = true;
            }
            if rename.as_ref().is_none_or(|(index, _)| *index != selected)
                && icons::button(ui, Icon::Edit, rename_label, rename_label, true).clicked()
            {
                start_rename = Some((selected, name.clone()));
            }
            for standard_name in &standards {
                if icons::tile(ui, standard_name, standard_name, *standard_name == standard, true, |p, c, colour| {
                    icons::paint(p, c, Icon::Standard, colour)
                })
                .clicked()
                    && *standard_name != standard
                {
                    standard_change = Some(standard_name.clone());
                }
            }
        });
        if let Some((index, text)) = &mut rename
            && *index == selected
        {
            ui.horizontal_wrapped(|ui| {
                ui.label(lang.t("drawing-sheet-name", "Name"));
                let response = ui.add(egui::TextEdit::singleline(text).id_salt("drawing-sheet-rename").desired_width(140.0));
                let escape = ui.input(|input| input.key_pressed(egui::Key::Escape));
                let enter = ui.input(|input| input.key_pressed(egui::Key::Enter));
                let clicked = icons::button(ui, Icon::Done, rename_label, rename_label, true).clicked();
                if escape {
                    cancel_rename = true;
                } else if clicked || enter || response.lost_focus() {
                    commit_rename = Some((*index, text.clone()));
                }
            });
        }
        if let Some((index, text)) = start_rename {
            rename = Some((index, text));
        }
        if cancel_rename {
            rename = None;
        }
        if let Some((index, text)) = commit_rename {
            if self.rename_sheet(index, &text).is_ok() {
                rename = None;
            } else {
                rename = Some((index, text));
            }
        }
        if add {
            let _ = self.add_sheet_copy();
            rename = None;
        }
        if remove {
            let _ = self.remove_selected_sheet();
            rename = None;
        }
        if let Some(name) = standard_change {
            let _ = self.update_sheet_standard(selected, &name);
        }
        self.rename = rename;
        self.clamp_selected_sheet();
    }

    /// The "Views" section: view tools, the base orientation, linked and local sketches, and the
    /// active view tool's parameters.
    pub(crate) fn views_section(
        &mut self,
        ui: &mut egui::Ui,
        lang: &crate::i18n::I18n,
        mut pick: impl FnMut(Option<PathBuf>) -> Option<PathBuf>,
        mut sources: impl FnMut() -> OpenModels,
    ) {
        self.capture_view_tool_keys(ui);
        ui.horizontal_wrapped(|ui| {
            self.smart_view_toolbar_tile(ui, lang);
            self.view_toolbar(ui, lang);
            self.view_tools_toolbar(ui, lang);
            self.orientation_tiles(ui, lang, &mut sources);
            self.sketch_tool.button(ui, lang, &self.path, &mut sources);
        });
        let sheet = self.selected_sheet();
        let has_flat = self.doc().and_then(|d| d.sheet_flat(sheet).ok().flatten()).is_some();
        let mut run_auto_layout = false;
        ui.horizontal(|ui| {
            if auto_layout_sheet_button(ui, lang) {
                run_auto_layout = true;
            }
            let opts_hint = lang.t("drawing-auto-layout-opts-hint", "Quick auto-layout options: flat orientation, sheet 1/2 formats, flat sheet");
            if ui.selectable_label(self.auto_layout_opts_open, "⚙").on_hover_text(opts_hint).clicked() {
                self.auto_layout_opts_open = !self.auto_layout_opts_open;
            }
        });
        if self.auto_layout_opts_open {
            self.auto_layout_options_panel(ui, lang);
        }
        if run_auto_layout {
            self.auto_layout_sheet(ui.ctx(), sources());
        }
        if has_flat && auto_layout_flat_button(ui, lang) {
            self.auto_layout_flat(ui.ctx(), sources());
        }
        let template = self.sketch_tool.panel(ui, lang, &self.path, &mut pick, &mut sources);
        self.view.sketch_place = template;
        if self.sketch_tool.is_active() {
            self.view.creation = None;
            self.view.dimension = None;
            self.view.view_tool = None;
            self.view.pending_view_tool_tab = false;
            self.view.pending_view_tool_enter = false;
            self.view.smart_view = None;
            self.view.pending_smart_view_tab = false;
            self.view.pending_smart_view_space = false;
            self.view.pending_smart_view_enter = false;
            self.view.move_drag = None;
            self.view.dimension_drag = None;
            self.view.table_drag = None;
            self.view.bend_callout_drag = None;
            self.view.hole_callout_drag = None;
            self.view.flat_drag = None;
            self.view.fragment_place = None;
        }
        self.creation_panel(ui, lang, &mut pick, &mut sources);
        if self.view.creation.is_some() {
            self.view.view_tool = None;
            self.view.pending_view_tool_tab = false;
            self.view.pending_view_tool_enter = false;
            self.view.smart_view = None;
            self.view.pending_smart_view_tab = false;
            self.view.pending_smart_view_space = false;
            self.view.pending_smart_view_enter = false;
            self.cancel_flat_placement();
        }
        if self.view.view_tool.is_some() {
            self.view.creation = None;
            self.view.dimension = None;
            self.view.smart_view = None;
            self.view.pending_smart_view_tab = false;
            self.view.pending_smart_view_space = false;
            self.view.pending_smart_view_enter = false;
            self.view.move_drag = None;
            self.view.dimension_drag = None;
            self.view.table_drag = None;
            self.view.bend_callout_drag = None;
            self.view.hole_callout_drag = None;
            self.view.flat_drag = None;
            self.cancel_flat_placement();
        }
        self.view_tools_panel(ui, lang, &mut pick, &mut sources);
        self.smart_view_panel(ui, lang);
        self.section_panel(ui, lang, &mut sources);
        self.auxiliary_local_edit_panel(ui, lang);
    }

    fn auto_layout_options_panel(&mut self, ui: &mut egui::Ui, lang: &crate::i18n::I18n) {
        use mcadr_drawing::sheet::FlatViewOrientation;
        use mcadr_model::drawing::FlatPlacementMode;

        const FORMATS: &[&str] = &["A4", "A3", "A2", "A1", "A0"];

        egui::Frame::group(ui.style()).show(ui, |ui| {
            egui::Grid::new("drawing-auto-layout-options-grid").num_columns(2).spacing([6.0, 4.0]).show(ui, |ui| {
                ui.label(lang.t("drawing-auto-opt-flat-ori", "Flat:"));
                let ori_label = match self.auto_layout_options.flat_orientation {
                    None => lang.t("drawing-auto-opt-auto", "Auto"),
                    Some(FlatViewOrientation::Horizontal) => lang.t("drawing-auto-opt-horiz", "Horizontal"),
                    Some(FlatViewOrientation::Vertical) => lang.t("drawing-auto-opt-vert", "Vertical"),
                    Some(FlatViewOrientation::Model) => lang.t("drawing-auto-opt-model", "As in model"),
                };
                egui::ComboBox::from_id_salt("auto-layout-flat-ori").selected_text(ori_label).width(105.0).show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.auto_layout_options.flat_orientation, None, lang.t("drawing-auto-opt-auto", "Auto"));
                    ui.selectable_value(
                        &mut self.auto_layout_options.flat_orientation,
                        Some(FlatViewOrientation::Horizontal),
                        lang.t("drawing-auto-opt-horiz", "Horizontal"),
                    );
                    ui.selectable_value(
                        &mut self.auto_layout_options.flat_orientation,
                        Some(FlatViewOrientation::Vertical),
                        lang.t("drawing-auto-opt-vert", "Vertical"),
                    );
                    ui.selectable_value(
                        &mut self.auto_layout_options.flat_orientation,
                        Some(FlatViewOrientation::Model),
                        lang.t("drawing-auto-opt-model", "As in model"),
                    );
                });
                ui.end_row();

                ui.label(lang.t("drawing-auto-opt-flat-place", "Flat sheet:"));
                let place_label = match self.auto_layout_options.flat_placement {
                    FlatPlacementMode::Auto => lang.t("drawing-auto-opt-auto", "Auto"),
                    FlatPlacementMode::Sheet1 => lang.t("drawing-auto-opt-sheet1", "Sheet 1"),
                    FlatPlacementMode::Sheet2 => lang.t("drawing-auto-opt-sheet2", "Sheet 2"),
                };
                egui::ComboBox::from_id_salt("auto-layout-flat-place").selected_text(place_label).width(105.0).show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut self.auto_layout_options.flat_placement,
                        FlatPlacementMode::Auto,
                        lang.t("drawing-auto-opt-auto", "Auto"),
                    );
                    ui.selectable_value(
                        &mut self.auto_layout_options.flat_placement,
                        FlatPlacementMode::Sheet1,
                        lang.t("drawing-auto-opt-sheet1", "Sheet 1"),
                    );
                    ui.selectable_value(
                        &mut self.auto_layout_options.flat_placement,
                        FlatPlacementMode::Sheet2,
                        lang.t("drawing-auto-opt-sheet2", "Sheet 2"),
                    );
                });
                ui.end_row();

                ui.label(lang.t("drawing-auto-opt-fmt1", "Sheet 1:"));
                let fmt1_label = self.auto_layout_options.sheet1_format.as_deref().unwrap_or_else(|| lang.t("drawing-auto-opt-current", "Current"));
                egui::ComboBox::from_id_salt("auto-layout-fmt1").selected_text(fmt1_label).width(105.0).show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.auto_layout_options.sheet1_format, None, lang.t("drawing-auto-opt-current", "Current"));
                    for &fmt in FORMATS {
                        ui.selectable_value(&mut self.auto_layout_options.sheet1_format, Some(fmt.to_owned()), fmt);
                    }
                });
                ui.end_row();

                ui.label(lang.t("drawing-auto-opt-fmt2", "Sheet 2:"));
                let fmt2_label =
                    self.auto_layout_options.sheet2_format.as_deref().unwrap_or_else(|| lang.t("drawing-auto-opt-same-as-1", "Same as 1"));
                egui::ComboBox::from_id_salt("auto-layout-fmt2").selected_text(fmt2_label).width(105.0).show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.auto_layout_options.sheet2_format, None, lang.t("drawing-auto-opt-same-as-1", "Same as 1"));
                    for &fmt in FORMATS {
                        ui.selectable_value(&mut self.auto_layout_options.sheet2_format, Some(fmt.to_owned()), fmt);
                    }
                });
                ui.end_row();
            });
        });
    }

    /// The "Decoration" section: per-sheet tables, leaders and technical requirements.
    pub(crate) fn decoration_section(&mut self, ui: &mut egui::Ui, lang: &crate::i18n::I18n, mut sources: impl FnMut() -> OpenModels) {
        let selected = self.selected_sheet();
        let selected_name = self.doc().and_then(|doc| doc.sheets().get(selected)).and_then(|sheet| sheet["name"].as_str()).map(str::to_owned);
        let page_index = self
            .pages()
            .iter()
            .position(|p| selected_name.as_deref() == Some(p.name.as_str()))
            .or_else(|| (selected < self.pages().len()).then_some(selected));
        let selected_view_on_page = self.view.selected_view.filter(|(page, _)| Some(*page) == page_index).map(|(_, key)| key);
        let (
            page_name,
            has_flat_view,
            bend_table_shown,
            has_hidden_bend_callouts,
            has_hidden_hole_callouts,
            hole_target_view,
            hole_table_shown,
            hole_table_on_target,
            has_hole_views,
        ) = match page_index.and_then(|index| self.pages().get(index)) {
            Some(page) => {
                let target = hole_table_target_view(page, selected_view_on_page);
                let on_target = target.is_some() && page.hole_table_config.as_ref().is_some_and(|config| Some(config.view) == target);
                (
                    page.name.clone(),
                    page.has_flat_view,
                    page.bend_table_shown,
                    page.bend_callouts.iter().any(|callout| callout.hidden),
                    page.hole_callouts.iter().any(|callout| callout.hidden),
                    target,
                    page.hole_table_shown,
                    on_target,
                    !page.views.is_empty() || !page.dimension_views.is_empty(),
                )
            }
            None => (selected_name.unwrap_or_else(|| "sheet".into()), false, false, false, false, None, false, false, false),
        };
        let hole_table_button_enabled = has_hole_views && hole_target_view.is_some();
        let mut toggle_bend_table = None;
        let mut hole_table_clicked = false;
        let mut show_hidden_bend_callouts = false;
        let mut show_hidden_hole_callouts = false;
        let mut start_leader = false;
        let mut open_requirements = false;
        let all_reference_mode = page_index.and_then(|index| self.pages().get(index)).is_some_and(|page| page.all_dimensions_reference);
        let mut toggle_all_reference = None;
        let mut sync_reference = false;
        let mut normcontrol_action: Option<NormcontrolUiAction> = None;
        let tolerance_table_on = page_index.and_then(|index| self.pages().get(index)).is_some_and(|page| page.tolerance_table_config.is_some());
        let mut open_general_tolerance = false;
        let mut toggle_tolerance_table = false;
        let mut start_roughness = false;
        let mut open_overall_roughness = false;
        let mut finish_roughness_area = false;
        let mut reset_roughness_area = false;
        let mut hole_roughness_edit: Option<(String, Option<RoughnessDesignation>)> = None;
        let hole_roughness_rows = page_index.and_then(|index| self.pages().get(index)).map(roughness::hole_roughness_rows).unwrap_or_default();
        let has_hole_roughness = page_index.and_then(|index| self.pages().get(index)).is_some_and(roughness::has_hole_roughness_column);

        ui.group(|ui| {
            ui.strong(lang.t("drawing-tables-group", "Tables"));
            ui.horizontal_wrapped(|ui| {
                let label = lang.t("drawing-bend-table", "Bend table");
                let response = ui.add_enabled(has_flat_view, egui::Button::selectable(bend_table_shown, label));
                let response = if !has_flat_view {
                    response.on_disabled_hover_text(lang.t("drawing-bend-table-no-flat", "The sheet has no flat pattern view"))
                } else {
                    response
                };
                if response.clicked() {
                    toggle_bend_table = Some(!bend_table_shown);
                }
                let hole_label = lang.t("drawing-hole-table", "Hole table");
                let response = ui.add_enabled(hole_table_button_enabled, egui::Button::selectable(hole_table_shown, hole_label));
                let response = if !hole_table_button_enabled {
                    response.on_disabled_hover_text(lang.t("drawing-hole-table-no-view", "The sheet has no views for the hole table"))
                } else {
                    response
                };
                if response.clicked() {
                    hole_table_clicked = true;
                }
            });
        });

        ui.separator();
        let mut arm_pointer = false;
        let mut start_thickness_callout = false;
        ui.group(|ui| {
            ui.strong(lang.t("drawing-leaders-group", "Leaders & notes"));
            ui.horizontal_wrapped(|ui| {
                let leader_label = lang.t("drawing-leader-tool-button", "Leader / note");
                let on = self.view.leader_tool.as_ref().is_some_and(|tool| tool.sheet_matches(&page_name) && !tool.thickness_callout);
                if crate::icons::tile(ui, leader_label, leader_label, on, true, |p, c, colour| {
                    crate::icons::paint(p, c, crate::icons::Icon::Dimension, colour)
                })
                .clicked()
                {
                    start_leader = true;
                }
                let thickness_label = lang.t("drawing-thickness-callout-button", "Thickness (s)");
                let thickness_hint = lang.t(
                    "drawing-thickness-callout-hint",
                    "Sheet thickness callout s<t> with dot on surface and GOST 2.309 no-removal signs on both sides at 1/3 of the leader",
                );
                let thickness_on = self.view.leader_tool.as_ref().is_some_and(|tool| tool.sheet_matches(&page_name) && tool.thickness_callout);
                if crate::icons::tile(ui, thickness_label, thickness_hint, thickness_on, true, |p, c, colour| {
                    crate::icons::paint(p, c, crate::icons::Icon::Dimension, colour)
                })
                .clicked()
                {
                    start_thickness_callout = true;
                }
                let tr_label = lang.t("drawing-tr-editor-button", "Technical requirements");
                if crate::icons::tile(ui, tr_label, tr_label, self.view.requirements_editor.is_some(), true, |p, c, colour| {
                    crate::icons::paint(p, c, crate::icons::Icon::Edit, colour)
                })
                .clicked()
                {
                    open_requirements = true;
                }
            });
            ui.horizontal_wrapped(|ui| {
                let mut all_ref = all_reference_mode;
                let all_label = lang.t("drawing-all-reference-mode", "All dimensions reference");
                if ui.checkbox(&mut all_ref, all_label).changed() {
                    toggle_all_reference = Some(all_ref);
                }
                let sync_label = lang.t("drawing-sync-reference-tt", "Sync GOST notes in TT");
                if ui.button(sync_label).clicked() {
                    sync_reference = true;
                }
            });
            ui.horizontal_wrapped(|ui| {
                let show_all_hint = lang.t("drawing-bend-callout-show-all-hint", "No hidden bend callouts on this sheet");
                if ui
                    .add_enabled(has_hidden_bend_callouts, egui::Button::new(lang.t("drawing-bend-callout-show-all", "Show hidden bend callouts")))
                    .on_disabled_hover_text(show_all_hint)
                    .clicked()
                {
                    show_hidden_bend_callouts = true;
                }
                let show_all_hole_hint = lang.t("drawing-hole-callout-show-all-hint", "No hidden hole designations on this sheet");
                if ui
                    .add_enabled(
                        has_hidden_hole_callouts,
                        egui::Button::new(lang.t("drawing-hole-callout-show-all", "Show hidden hole designations")),
                    )
                    .on_disabled_hover_text(show_all_hole_hint)
                    .clicked()
                {
                    show_hidden_hole_callouts = true;
                }
            });
            if let Some(tool) = self.view.leader_tool.as_ref().filter(|tool| tool.sheet_matches(&page_name)) {
                let status = if tool.editor_active() {
                    format!(
                        "{} — {}",
                        lang.t("drawing-leader-tool-place", "Place leader"),
                        lang.t("drawing-leader-tool-place-hint", "Place the shelf and text on the sheet")
                    )
                } else if tool.pointer_count() == 0 {
                    lang.t("drawing-leader-tool-pick-support", "click a contour, surface or point").to_owned()
                } else {
                    format!(
                        "{} · {}",
                        lang.f("drawing-leader-tool-pointers", "{ $n } pointer(s), shelf placed", &[("n", &tool.pointer_count().to_string())]),
                        lang.t("drawing-leader-tool-pick-shelf", "click the shelf position")
                    )
                };
                let shelf_text =
                    tool.placement().map(|[x, y]| format!(" · {}: {x:.1}, {y:.1}", lang.t("drawing-leader-tool-shelf", "Shelf"))).unwrap_or_default();
                let view_text = tool
                    .view()
                    .map(|view| format!(" · {}: {}", lang.t("drawing-leader-tool-view", "View"), view_label(lang, view)))
                    .unwrap_or_default();
                ui.weak(format!("{} · {status}{shelf_text}{view_text}", lang.t("drawing-leader-tool-title", "Leader / note")));
                if !tool.editor_active()
                    && ui.add(egui::Button::selectable(tool.add_pointer, lang.t("drawing-leader-tool-add-pointer", "Add pointer (N)"))).clicked()
                {
                    arm_pointer = true;
                }
            }
        });

        ui.group(|ui| {
            ui.strong(lang.t("drawing-roughness-group", "Roughness (GOST 2.309)"));
            ui.horizontal_wrapped(|ui| {
                let roughness_label = lang.t("drawing-roughness-tool-button", "Roughness");
                let on = self.view.roughness_tool.as_ref().is_some_and(|tool| tool.sheet_matches(&page_name));
                if crate::icons::tile(ui, roughness_label, roughness_label, on, true, |p, c, colour| {
                    crate::icons::paint(p, c, crate::icons::Icon::Dimension, colour)
                })
                .clicked()
                {
                    start_roughness = true;
                }
                let overall_label = lang.t("drawing-roughness-overall-button", "Overall roughness");
                if crate::icons::tile(ui, overall_label, overall_label, self.view.overall_roughness_editor.is_some(), true, |p, c, colour| {
                    crate::icons::paint(p, c, crate::icons::Icon::Edit, colour)
                })
                .clicked()
                {
                    open_overall_roughness = true;
                }
            });
            if let Some(tool) = self.view.roughness_tool.as_mut().filter(|tool| tool.sheet_matches(&page_name)) {
                ui.horizontal_wrapped(|ui| {
                    ui.label(lang.t("drawing-roughness-attachment", "Attachment"));
                    egui::ComboBox::from_id_salt("roughness-tool-mode").selected_text(tool.mode.label(lang)).show_ui(ui, |ui| {
                        for mode in roughness::RoughnessAttachmentMode::ALL {
                            if ui.selectable_value(&mut tool.mode, mode, mode.label(lang)).changed() {
                                tool.reset_area();
                            }
                        }
                    });
                    if matches!(tool.mode, roughness::RoughnessAttachmentMode::Contour | roughness::RoughnessAttachmentMode::AllAround) {
                        ui.checkbox(&mut tool.leader, lang.t("drawing-roughness-leader", "On a leader shelf"));
                        if ui
                            .add(egui::Button::selectable(
                                tool.add_pointer || tool.collecting,
                                lang.t("drawing-roughness-add-pointer", "Add leader pointer (N)"),
                            ))
                            .clicked()
                        {
                            tool.arm_add_pointer();
                        }
                        if tool.pointer_count() > 0 {
                            ui.weak(lang.f("drawing-roughness-pointers", "{ $n } pointer(s)", &[("n", &tool.pointer_count().to_string())]));
                        }
                    }
                });
                roughness::edit_designation_ui(ui, lang, &mut tool.designation, "roughness-tool", false);
                if tool.mode == roughness::RoughnessAttachmentMode::Area {
                    ui.horizontal_wrapped(|ui| {
                        ui.weak(format!("{}: {}", lang.t("drawing-roughness-area-points", "Area boundary points"), tool.area_points.len()));
                        if ui
                            .add_enabled(tool.area_points.len() >= 2, egui::Button::new(lang.t("drawing-roughness-area-finish", "Finish area")))
                            .clicked()
                        {
                            finish_roughness_area = true;
                        }
                        if ui
                            .add_enabled(!tool.area_points.is_empty(), egui::Button::new(lang.t("drawing-roughness-area-reset", "Reset points")))
                            .clicked()
                        {
                            reset_roughness_area = true;
                        }
                    });
                }
                ui.weak(lang.t("drawing-roughness-tool-hint", "Click the sheet to place the sign; drag places it on a shelf"));
            }
            if has_hole_roughness && !hole_roughness_rows.is_empty() {
                ui.label(lang.t("drawing-roughness-hole-groups", "Hole group roughness"));
                for (key, label, current) in &hole_roughness_rows {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(label);
                        let text = current.as_ref().map(|d| roughness::designation_summary(d, mcadr_drawing::sheet::RoughnessStyle::default()));
                        let button_text = text.unwrap_or_else(|| lang.t("drawing-roughness-set", "Set").to_owned());
                        if ui.small_button(button_text).clicked() {
                            hole_roughness_edit = Some((key.clone(), current.clone()));
                        }
                    });
                }
            }
        });

        ui.group(|ui| {
            ui.strong(lang.t("drawing-tolerances-group", "Tolerances (GOST 2.307)"));
            ui.horizontal_wrapped(|ui| {
                let label = lang.t("drawing-general-tolerance-button", "General tolerance");
                if crate::icons::tile(ui, label, label, self.view.general_tolerance_editor.is_some(), true, |p, c, color| {
                    crate::icons::paint(p, c, crate::icons::Icon::Edit, color)
                })
                .clicked()
                {
                    open_general_tolerance = true;
                }
                let table_label = lang.t("drawing-tolerance-table", "Limit deviations table (table 2)");
                let response = ui.add(egui::Button::selectable(tolerance_table_on, table_label));
                let response = response.on_hover_text(lang.t(
                    "drawing-tolerance-table-toggle-hint",
                    "Add or remove the automatically generated limit-deviation table (GOST 2.307 table 2)",
                ));
                if response.clicked() {
                    toggle_tolerance_table = true;
                }
            });
        });

        if let Some(page) = page_index.and_then(|index| self.pages().get(index)) {
            let selected_annotation = self.view.selected_dimension.filter(|(page, _)| Some(*page) == page_index).map(|(_, index)| index);
            normcontrol_action = normcontrol_panel(ui, lang, page, selected_annotation);
        }
        if let Some(action) = normcontrol_action {
            match action {
                NormcontrolUiAction::SelectAnnotation(annotation) => {
                    if let Some(page_index) = page_index {
                        self.view.select_dimension_annotation(page_index, annotation);
                    }
                }
                NormcontrolUiAction::Mute { key } => {
                    self.mute_normcontrol_issue(&page_name, &key, true).ok();
                }
                NormcontrolUiAction::ClearMuted => {
                    self.clear_muted_normcontrol_issues(&page_name).ok();
                }
            }
        }
        if open_general_tolerance && let Some(index) = page_index {
            self.cancel_command();
            let current = self.pages().get(index).and_then(|page| page.general_tolerance.clone());
            open_general_tolerance_editor(&mut self.view, index, current.as_ref());
        }
        if toggle_tolerance_table && let Some(index) = page_index {
            if tolerance_table_on {
                if let Some(sheet_index) = self.sheet_index_for_page(index) {
                    self.set_sheet_tolerance_table(sheet_index, None, ui.ctx().clone(), sources());
                }
                if self.view.selected_table == Some((index, TABLE_INDEX_TOLERANCE)) {
                    self.view.selected_table = None;
                }
                if self.view.tolerance_table_editor.as_ref().is_some_and(|editor| editor.page_index == index) {
                    self.view.tolerance_table_editor = None;
                }
            } else if let Some(sheet_index) = self.sheet_index_for_page(index) {
                self.cancel_command();
                self.set_sheet_tolerance_table(sheet_index, Some(ToleranceTableConfig::default()), ui.ctx().clone(), sources());
                if self.error.is_none() {
                    select_table_only(&mut self.view, index, TABLE_INDEX_TOLERANCE);
                    self.selected_sheet = sheet_index;
                }
            }
        }
        if let Some(enabled) = toggle_all_reference {
            self.set_all_dimensions_reference(&page_name, enabled).ok();
        }
        if sync_reference {
            self.sync_reference_technical_requirements(&page_name).ok();
        }
        if let Some(show) = toggle_bend_table {
            self.set_sheet_bend_table(selected, Some(show), ui.ctx().clone(), sources());
        }
        if hole_table_clicked && let (Some(page_index), Some(target)) = (page_index, hole_target_view) {
            if hole_table_on_target {
                self.open_hole_table_editor_for(page_index);
            } else if let Some(sheet_index) = self.sheet_index_for_page(page_index) {
                let config = HoleTableConfig { view: target, ..Default::default() };
                self.set_sheet_hole_table(sheet_index, Some(config), ui.ctx().clone(), sources());
                if self.error.is_none() {
                    select_table_only(&mut self.view, page_index, TABLE_INDEX_HOLE);
                    self.view.hole_table_editor = None;
                    self.view.hole_datum_pick = None;
                    self.selected_sheet = sheet_index;
                }
            }
        }
        if show_hidden_bend_callouts && page_index.is_some() {
            self.show_all_bend_callouts(selected, ui.ctx().clone(), sources());
        }
        if show_hidden_hole_callouts && page_index.is_some() {
            self.show_all_hole_callouts(selected, ui.ctx().clone(), sources());
        }
        if arm_pointer && let Some(tool) = self.view.leader_tool.as_mut() {
            tool.add_pointer = true;
        }
        if start_leader {
            let active = self.view.leader_tool.as_ref().is_some_and(|tool| tool.sheet_matches(&page_name) && !tool.thickness_callout);
            if active {
                self.view.leader_tool = None;
            } else {
                self.cancel_command();
                self.view.leader_tool = Some(leaders::LeaderTool::new(page_name.clone()));
                self.view.selected_leader = None;
                self.view.selected_dimension = None;
                self.view.selected_bend_callout = None;
                self.view.selected_hole_callout = None;
            }
        }
        if start_thickness_callout {
            let active = self.view.leader_tool.as_ref().is_some_and(|tool| tool.sheet_matches(&page_name) && tool.thickness_callout);
            if active {
                self.view.leader_tool = None;
            } else {
                self.cancel_command();
                self.view.leader_tool = Some(leaders::LeaderTool::new_thickness(page_name.clone()));
                self.view.selected_leader = None;
                self.view.selected_dimension = None;
                self.view.selected_bend_callout = None;
                self.view.selected_hole_callout = None;
            }
        }
        if open_requirements
            && self.view.requirements_editor.is_none()
            && let Some(index) = page_index
        {
            self.open_requirements_editor_at(index);
        }
        if start_roughness {
            let active = self.view.roughness_tool.as_ref().is_some_and(|tool| tool.sheet_matches(&page_name));
            if active {
                self.view.roughness_tool = None;
            } else {
                self.cancel_command();
                self.view.roughness_tool = Some(roughness::RoughnessTool::new(page_name.clone()));
                self.view.selected_leader = None;
                self.view.selected_dimension = None;
                self.view.selected_overall_roughness = None;
                self.view.selected_bend_callout = None;
                self.view.selected_hole_callout = None;
            }
        }
        if reset_roughness_area && let Some(tool) = self.view.roughness_tool.as_mut() {
            tool.reset_area();
        }
        if open_overall_roughness && let Some(index) = page_index {
            self.open_overall_roughness_editor_at(index);
        }
        if finish_roughness_area {
            let mut tool = self.view.roughness_tool.take();
            let annotation = tool.as_mut().and_then(|tool| {
                let page = self.pages().iter().find(|page| page.name == page_name)?;
                tool.finish_area(page)
            });
            self.view.roughness_tool = tool;
            if let Some(annotation) = annotation {
                let sources = sources();
                if let Err(error) = self.add_roughness(&page_name, annotation, sources) {
                    self.error = Some(error);
                }
            }
        }
        if let Some((key, current)) = hole_roughness_edit
            && let Some(page_index) = page_index
        {
            self.cancel_command();
            open_hole_roughness_editor(&mut self.view, page_index, key, current);
        }
    }

    /// The "Dimensions" section: dimension tools and the active tool's parameters.
    pub(crate) fn dimensions_section(
        &mut self,
        ui: &mut egui::Ui,
        lang: &crate::i18n::I18n,
        keys: &crate::actions::Keys,
        mut sources: impl FnMut() -> OpenModels,
    ) {
        let ready = self.dimension_ready();
        ui.add_enabled_ui(ready, |ui| self.view.dimension_toolbar(ui, lang, keys));
        if auto_dimension_bends_button(ui, lang, ready) {
            self.auto_dimension_bends(ui.ctx().clone(), sources());
        }
        if self.view.dimension.is_some() {
            self.view.creation = None;
            self.view.view_tool = None;
            self.view.pending_view_tool_tab = false;
            self.view.pending_view_tool_enter = false;
        }
        if self.view.dimension.is_some() || self.view.creation.is_some() {
            self.cancel_flat_placement();
        }
        self.view.dimension_panel(ui, lang);
    }

    /// The "Document" section: refresh, the file, warnings and relinking, lost dimensions and errors.
    pub(crate) fn document_section(
        &mut self,
        ui: &mut egui::Ui,
        lang: &crate::i18n::I18n,
        mut pick: impl FnMut(Option<PathBuf>) -> Option<PathBuf>,
        mut sources: impl FnMut() -> OpenModels,
    ) {
        use crate::icons::{self, Icon};
        if self.checking.is_some() {
            ui.spinner();
        }
        if let Some(candidate) = self.replacement.take() {
            ui.label(&candidate.description);
            let mut save_clicked = false;
            let mut cancel = false;
            let save_label = lang.t("drawing-relink-save", "Save replacement on all sheets");
            let cancel_label = lang.t("cancel", "Cancel");
            ui.horizontal_wrapped(|ui| {
                if icons::button(ui, Icon::Done, save_label, save_label, true).clicked() {
                    save_clicked = true;
                } else if icons::button(ui, Icon::Remove, cancel_label, cancel_label, true).clicked() {
                    cancel = true;
                }
            });
            if save_clicked {
                let changed = lang.t("drawing-relink-changed", "Drawing changed on disk. Cancel and refresh.");
                let result = match self.session.as_mut() {
                    Some(session) => candidate.save(&self.path, session, changed),
                    None => Err("the drawing is not open".into()),
                };
                match result {
                    Ok(()) => {
                        self.loaded = Some(Ok(candidate.drawing));
                        self.pending = None;
                        self.render_needed = false;
                        self.error = None;
                        self.relinked = true;
                        self.pages_generation = self.pages_generation.wrapping_add(1);
                        self.view.section_offset = None;
                        self.view.section_letter = None;
                    }
                    Err(error) => {
                        self.error = Some(error);
                        self.replacement = Some(candidate);
                    }
                }
            } else if cancel {
                self.clear_selection();
                self.error = None;
            } else {
                self.replacement = Some(candidate);
            }
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            if self.replacement.is_none() {
                self.tree = None;
            }
            self.sync_selected_sheet();
            if self.replacement.is_some() {
                return;
            }
        }
        let reload_label = lang.t("drawing-reload", "Refresh drawing");
        let reload = ui
            .horizontal_wrapped(|ui| {
                let clicked = icons::button(ui, Icon::Refresh, reload_label, reload_label, true).clicked();
                let name = self.path.file_name().unwrap_or_default().to_string_lossy();
                ui.add(egui::Label::new(name.as_ref()).wrap()).on_hover_text(self.path.display().to_string());
                clicked
            })
            .inner;
        if reload {
            self.refresh(ui.ctx(), lang, sources());
            return;
        }
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        let mut chosen = None;
        if let Some(drawing) = self.current()
            && !drawing.warnings.is_empty()
        {
            egui::ScrollArea::vertical().max_height(140.0).show(ui, |ui| {
                for (old, reasons) in &drawing.warnings {
                    ui.push_id(old, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let locate = lang.t("drawing-relink", "Locate file…");
                            if self.replacement.is_none() && icons::button(ui, Icon::LocateFile, locate, locate, true).clicked() {
                                chosen = Some(old.clone());
                            }
                            let shown = old.display().to_string();
                            ui.add(egui::Label::new(egui::RichText::new(&shown).color(ui.visuals().warn_fg_color)).wrap()).on_hover_text(&shown);
                        });
                        ui.add(egui::Label::new(&reasons[0]).wrap()).on_hover_text(reasons.join("\n"));
                    });
                }
            });
        }
        if let Some(old) = chosen
            && let Some(file) = pick(self.path.parent().map(Path::to_path_buf))
        {
            let ctx = ui.ctx().clone();
            let models = sources();
            self.begin_relink(old, file, ctx, models);
        }
        match &self.loaded {
            Some(Ok(drawing)) => {
                for page in drawing.preview.pages.iter().filter(|p| !p.unresolved_dimensions.is_empty()) {
                    for dimension in page.lost_dimensions() {
                        let view = dimension.view();
                        let [x, y] = dimension.placement();
                        let reason = if page.dimension_views.contains_key(&view) {
                            lang.t("drawing-repair-anchor", "Dimension anchors unavailable on this view")
                        } else {
                            lang.t("drawing-repair-view", "Dimension view missing")
                        };
                        let label = dimensions::view_label(lang, view);
                        ui.colored_label(ui.visuals().error_fg_color, format!("{reason} · {} · {label} · ({x:.2}, {y:.2})", page.name));
                    }
                }
            }
            Some(Err(error)) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            None => {
                ui.weak(lang.t("drawing-loading", "Loading drawing…"));
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn sections_for_test(
        &mut self,
        ui: &mut egui::Ui,
        lang: &crate::i18n::I18n,
        mut pick: impl FnMut(Option<PathBuf>) -> Option<PathBuf>,
        mut sources: impl FnMut() -> OpenModels,
    ) {
        let keys = crate::actions::Keys::default();
        self.sheet_controls(ui, lang);
        self.views_section(ui, lang, &mut pick, &mut sources);
        self.dimensions_section(ui, lang, &keys, &mut sources);
        self.document_section(ui, lang, &mut pick, &mut sources);
    }

    /// Test harness: the side bar's sections in a fixed-width column beside the canvas, as the
    /// window lays them out (so selecting a view does not move the sheet).
    #[cfg(test)]
    pub(crate) fn show_with_sections(
        &mut self,
        ui: &mut egui::Ui,
        colors: &BTreeMap<String, [u8; 3]>,
        lang: &crate::i18n::I18n,
        mut pick: impl FnMut(Option<PathBuf>) -> Option<PathBuf>,
        mut sources: impl FnMut() -> OpenModels,
    ) {
        let total = ui.available_size();
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(egui::vec2(340.0, total.y.max(1.0)), egui::Layout::top_down(egui::Align::Min), |ui| {
                self.sections_for_test(ui, lang, &mut pick, &mut sources);
            });
            ui.allocate_ui_with_layout(egui::vec2((total.x - 340.0).max(1.0), total.y.max(1.0)), egui::Layout::top_down(egui::Align::Min), |ui| {
                self.show(ui, colors, lang, &mut sources)
            });
        });
    }

    pub(crate) fn leader_tool_active(&self) -> bool {
        self.view.leader_tool.is_some()
    }

    pub(crate) fn roughness_tool_active(&self) -> bool {
        self.view.roughness_tool.is_some()
    }

    pub(crate) fn thickness_tool_active(&self) -> bool {
        self.view.thickness_tool_active()
    }

    fn selected_sheet_name(&self) -> Option<String> {
        self.doc()
            .and_then(|doc| doc.sheets().get(self.selected_sheet()))
            .and_then(|sheet| sheet.get("name"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    }

    pub(crate) fn toggle_leader_tool(&mut self) {
        if self.view.leader_tool.is_some() {
            self.view.leader_tool = None;
            return;
        }
        self.cancel_command();
        if let Some(sheet) = self.selected_sheet_name() {
            self.view.toggle_leader_tool(sheet);
        }
    }

    pub(crate) fn toggle_thickness_tool(&mut self) {
        if self.view.thickness_tool_active() {
            self.view.leader_tool = None;
            return;
        }
        self.cancel_command();
        if let Some(sheet) = self.selected_sheet_name() {
            self.view.toggle_thickness_tool(sheet);
        }
    }

    pub(crate) fn toggle_roughness_tool(&mut self) {
        if self.view.roughness_tool.is_some() {
            self.view.roughness_tool = None;
            return;
        }
        self.cancel_command();
        if let Some(sheet) = self.selected_sheet_name() {
            self.view.toggle_roughness_tool(sheet);
        }
    }

    fn sheet_index(&self, name: &str) -> Option<usize> {
        self.doc().and_then(|doc| doc.sheets().iter().position(|sheet| sheet.get("name").and_then(Value::as_str) == Some(name)))
    }

    fn sheet_index_for_page(&self, page_index: usize) -> Option<usize> {
        let name = self.pages().get(page_index)?.name.clone();
        self.sheet_index(&name)
    }

    pub(crate) fn add_leader(&mut self, sheet_name: &str, leader: LeaderAnnotation, sources: OpenModels) -> Result<(), String> {
        let index = self.sheet_index(sheet_name).ok_or("missing drawing sheet")?;
        let new_index = self.pages().iter().find(|page| page.name == sheet_name).map_or(0, |page| page.annotations().len());
        let mut preview = DrawingPreview::default();
        let flat_display = self.flat_display;
        preview.set_flat_bend_line_types(flat_display.bend_up.as_line_type(), flat_display.bend_down.as_line_type());
        let result = self.session_edit(|session| session.add_leader(index, leader.clone(), &mut preview, &|path| sources.lookup(path)));
        if result.is_ok() {
            self.selected_sheet = index;
            if let Some(page_index) = self.pages().iter().position(|page| page.name == sheet_name) {
                self.view.selected_leader = Some((page_index, new_index));
                self.view.selected_view = None;
                self.view.selected_dimension = None;
                self.view.selected_requirements = None;
                self.view.selected_table = None;
                self.view.selected_bend_callout = None;
                self.view.selected_hole_callout = None;
            }
        }
        result
    }

    pub(crate) fn add_roughness(&mut self, sheet_name: &str, roughness: RoughnessAnnotation, sources: OpenModels) -> Result<(), String> {
        let index = self.sheet_index(sheet_name).ok_or("missing drawing sheet")?;
        let new_index = self.pages().iter().find(|page| page.name == sheet_name).map_or(0, |page| page.annotations().len());
        let mut preview = DrawingPreview::default();
        let flat_display = self.flat_display;
        preview.set_flat_bend_line_types(flat_display.bend_up.as_line_type(), flat_display.bend_down.as_line_type());
        let result = self.session_edit(|session| session.add_roughness(index, roughness.clone(), &mut preview, &|path| sources.lookup(path)));
        if result.is_ok() {
            self.selected_sheet = index;
            if let Some(page_index) = self.pages().iter().position(|page| page.name == sheet_name) {
                self.view.selected_dimension = Some((page_index, new_index));
                self.view.selected_leader = None;
                self.view.selected_overall_roughness = None;
                self.view.selected_view = None;
                self.view.selected_requirements = None;
                self.view.selected_table = None;
                self.view.selected_bend_callout = None;
                self.view.selected_hole_callout = None;
            }
        }
        result
    }

    pub(crate) fn set_overall_roughness(&mut self, sheet_name: &str, overall: Option<OverallRoughness>) -> Result<(), String> {
        let index = self.sheet_index(sheet_name).ok_or("missing drawing sheet")?;
        self.session_edit(|session| session.set_overall_roughness(index, overall))
    }

    pub(crate) fn set_general_tolerance(&mut self, sheet_name: &str, tolerance: Option<GeneralTolerance>) -> Result<(), String> {
        let index = self.sheet_index(sheet_name).ok_or("missing drawing sheet")?;
        self.session_edit(|session| session.set_general_tolerance(index, tolerance))
    }

    pub(crate) fn set_sheet_tolerance_table(
        &mut self,
        sheet_index: usize,
        table: Option<ToleranceTableConfig>,
        ctx: egui::Context,
        sources: OpenModels,
    ) {
        if self.session_edit(|session| session.set_sheet_tolerance_table(sheet_index, table)).is_ok() {
            self.render_after_edit(ctx, sources);
        }
    }

    pub(crate) fn set_sheet_tolerance_table_origin(&mut self, sheet_index: usize, origin: Option<[f64; 2]>, ctx: egui::Context, sources: OpenModels) {
        if self.session_edit(|session| session.set_sheet_tolerance_table_origin(sheet_index, origin)).is_ok() {
            self.render_after_edit(ctx, sources);
        }
    }

    pub(crate) fn set_tolerance_zone_boundaries(&mut self, sheet_name: &str, boundaries: Vec<ToleranceZoneBoundary>) -> Result<(), String> {
        let index = self.sheet_index(sheet_name).ok_or("missing drawing sheet")?;
        self.session_edit(|session| session.set_tolerance_zone_boundaries(index, boundaries))
    }

    pub(crate) fn set_tolerance_notes(&mut self, sheet_name: &str, notes: Vec<ToleranceNote>) -> Result<(), String> {
        let index = self.sheet_index(sheet_name).ok_or("missing drawing sheet")?;
        self.session_edit(|session| session.set_tolerance_notes(index, notes))
    }

    pub(crate) fn set_hole_group_roughness(&mut self, sheet_name: &str, key: &str, roughness: Option<RoughnessDesignation>) -> Result<(), String> {
        let index = self.sheet_index(sheet_name).ok_or("missing drawing sheet")?;
        self.session_edit(|session| session.set_hole_group_roughness(index, key, roughness))
    }

    pub(crate) fn set_technical_requirements(&mut self, sheet_name: &str, lines: Vec<String>) -> Result<(), String> {
        let index = self.sheet_index(sheet_name).ok_or("missing drawing sheet")?;
        self.session_edit(|session| session.set_technical_requirements(index, lines))
    }

    pub(crate) fn set_all_dimensions_reference(&mut self, sheet_name: &str, enabled: bool) -> Result<(), String> {
        let index = self.sheet_index(sheet_name).ok_or("missing drawing sheet")?;
        self.session_edit(|session| session.set_all_dimensions_reference(index, enabled))
    }

    pub(crate) fn mute_normcontrol_issue(&mut self, sheet_name: &str, key: &str, muted: bool) -> Result<(), String> {
        let index = self.sheet_index(sheet_name).ok_or("missing drawing sheet")?;
        self.session_edit(|session| session.mute_normcontrol_issue(index, key, muted))
    }

    pub(crate) fn clear_muted_normcontrol_issues(&mut self, sheet_name: &str) -> Result<(), String> {
        let index = self.sheet_index(sheet_name).ok_or("missing drawing sheet")?;
        self.session_edit(|session| session.clear_muted_normcontrol_issues(index))
    }

    pub(crate) fn sync_reference_technical_requirements(&mut self, sheet_name: &str) -> Result<(), String> {
        let index = self.sheet_index(sheet_name).ok_or("missing drawing sheet")?;
        self.session_edit(|session| {
            let sheet = session.doc().sheets().get(index).ok_or("missing drawing sheet")?;
            let name = sheet.get("name").and_then(Value::as_str).ok_or("missing sheet name")?.to_owned();
            let template = session.doc().sheet_standard(index)?;
            let mut preview = DrawingPreview::default();
            let rendered = preview.render_with(session.doc(), &|_| None)?;
            let page = rendered.pages.iter().find(|page| page.name == name).ok_or("missing drawing page")?;
            let lines = mcadr_model::drawing::automation::sync_reference_technical_requirements(page, &template);
            session.set_technical_requirements(index, lines)
        })
    }

    pub(crate) fn remove_annotation(&mut self, sheet_name: &str, annotation: &DrawingAnnotation) -> Result<(), String> {
        let index = self.sheet_index(sheet_name).ok_or("missing drawing sheet")?;
        self.session_edit(|session| session.remove_annotation(index, annotation))
    }

    fn open_overall_roughness_editor_at(&mut self, page_index: usize) {
        self.cancel_command();
        let pages = match &self.replacement {
            Some(replacement) => Some(&replacement.drawing.preview.pages),
            None => self.loaded.as_ref().and_then(|loaded| loaded.as_ref().ok()).map(|drawing| &drawing.preview.pages),
        };
        if let Some(page) = pages.and_then(|pages| pages.get(page_index)) {
            open_overall_roughness_editor(&mut self.view, page, page_index);
        }
    }

    fn open_requirements_editor_at(&mut self, page_index: usize) {
        self.cancel_command();
        let viewport = self.view.last_viewport;
        let pages = match &self.replacement {
            Some(replacement) => Some(&replacement.drawing.preview.pages),
            None => self.loaded.as_ref().and_then(|loaded| loaded.as_ref().ok()).map(|drawing| &drawing.preview.pages),
        };
        if let Some(page) = pages.and_then(|pages| pages.get(page_index)) {
            open_requirements_editor(&mut self.view, page, page_index, viewport);
        }
    }

    fn add_dimension(&mut self, name: &str, mut dimension: DrawingAnnotation) -> Result<(), String> {
        let key = dimension.view();
        let page = self.pages().iter().position(|p| p.name == name && p.dimension_views.contains_key(&key)).ok_or("missing drawing view")?;
        if self.pages()[page].annotation_closes_chain(&dimension) {
            dimension.set_reference(true);
        }
        let sheet = self.session_edit(|session| {
            session.edit(|doc| {
                let (index, sheet) = doc
                    .sheets_mut()
                    .iter_mut()
                    .enumerate()
                    .find(|(_, s)| s.get("name").and_then(Value::as_str) == Some(name))
                    .ok_or("missing drawing sheet")?;
                let metadata = sheet
                    .entry("metadata")
                    .or_insert_with(|| Value::Object(serde_json::Map::new()))
                    .as_object_mut()
                    .ok_or("invalid sheet metadata")?;
                metadata
                    .entry(METADATA_KEY)
                    .or_insert_with(|| Value::Array(Vec::new()))
                    .as_array_mut()
                    .ok_or("invalid drawing dimensions")?
                    .push(serde_json::to_value(dimension).map_err(|e| e.to_string())?);
                Ok(index)
            })
        })?;
        self.selected_sheet = sheet;
        self.view.selected_view = Some((page, key));
        self.view.selected_bend_callout = None;
        self.view.selected_hole_callout = None;
        Ok(())
    }

    pub(crate) fn update_dimension(&mut self, name: &str, previous: &DrawingAnnotation, dimension: DrawingAnnotation) -> Result<(), String> {
        let key = dimension.view();
        let page = self.pages().iter().position(|p| p.name == name && p.dimension_views.contains_key(&key)).ok_or("missing drawing view")?;
        let previous_value = serde_json::to_value(previous).map_err(|e| e.to_string())?;
        let previous_index = matches!(dimension, DrawingAnnotation::Leader(_) | DrawingAnnotation::Roughness(_))
            .then(|| {
                self.pages().get(page).and_then(|p| {
                    p.annotations().iter().position(|annotation| serde_json::to_value(annotation).ok().as_ref() == Some(&previous_value))
                })
            })
            .flatten();
        let previous = previous_value;
        let sheet = self.session_edit(|session| {
            session.edit(|doc| {
                let (index, sheet) = doc
                    .sheets_mut()
                    .iter_mut()
                    .enumerate()
                    .find(|(_, s)| s.get("name").and_then(Value::as_str) == Some(name))
                    .ok_or("missing drawing sheet")?;
                let metadata = sheet
                    .entry("metadata")
                    .or_insert_with(|| Value::Object(serde_json::Map::new()))
                    .as_object_mut()
                    .ok_or("invalid sheet metadata")?;
                let dimensions =
                    metadata.entry(METADATA_KEY).or_insert_with(|| Value::Array(Vec::new())).as_array_mut().ok_or("invalid drawing dimensions")?;
                let position = dimensions
                    .iter()
                    .position(|entry| {
                        serde_json::from_value::<DrawingAnnotation>(entry.clone())
                            .ok()
                            .and_then(|annotation| serde_json::to_value(annotation).ok())
                            .is_some_and(|value| value == previous)
                    })
                    .ok_or("the previous dimension was not found on the sheet")?;
                dimensions[position] = serde_json::to_value(&dimension).map_err(|e| e.to_string())?;
                Ok(index)
            })
        })?;
        self.selected_sheet = sheet;
        if matches!(dimension, DrawingAnnotation::Leader(_)) {
            self.view.selected_leader = previous_index.map(|idx| (page, idx));
            self.view.selected_dimension = None;
            self.view.selected_view = None;
            self.view.selected_bend_callout = None;
            self.view.selected_hole_callout = None;
        } else if matches!(dimension, DrawingAnnotation::Roughness(_)) {
            self.view.selected_dimension = previous_index.map(|idx| (page, idx));
            self.view.selected_leader = None;
            self.view.selected_view = None;
            self.view.selected_bend_callout = None;
            self.view.selected_hole_callout = None;
            self.view.selected_overall_roughness = None;
        } else {
            self.view.selected_view = Some((page, key));
            self.view.selected_bend_callout = None;
            self.view.selected_hole_callout = None;
        }
        Ok(())
    }

    fn move_views(
        &mut self,
        name: &str,
        old: &[mcadr_model::drawing::DrawingView],
        views: Vec<mcadr_model::drawing::DrawingView>,
    ) -> Result<(), String> {
        let old_by: BTreeMap<DimensionView, &mcadr_model::drawing::DrawingView> = old.iter().map(|view| (view.key(), view)).collect();
        let changed: BTreeMap<DimensionView, mcadr_model::drawing::DrawingView> = views
            .iter()
            .filter_map(|new| {
                let old = old_by.get(&new.key())?;
                (new.origin != old.origin || new.detached != old.detached).then(|| (new.key(), new.clone()))
            })
            .collect();
        if changed.is_empty() {
            return Ok(());
        }
        let shifts: BTreeMap<DimensionView, [f64; 2]> = changed
            .iter()
            .filter_map(|(key, new)| {
                let old = old_by.get(key)?;
                (new.origin != old.origin).then(|| (*key, [new.origin[0] - old.origin[0], new.origin[1] - old.origin[1]]))
            })
            .collect();
        self.session_edit(|session| {
            session.edit(|doc| {
                let index = doc
                    .sheets()
                    .iter()
                    .position(|sheet| sheet.get("name").and_then(Value::as_str) == Some(name))
                    .ok_or_else(|| format!("unknown drawing sheet `{name}`"))?;
                let metadata = doc.sheets_mut()[index].get_mut("metadata").and_then(Value::as_object_mut).ok_or("missing sheet metadata")?;
                let entries = metadata.get_mut(VIEWS_KEY).and_then(Value::as_array_mut).ok_or("missing drawing views")?;
                for entry in entries {
                    if let Some(key) = metadata_view_key(entry)
                        && let Some(new) = changed.get(&key)
                        && let Some(object) = entry.as_object_mut()
                    {
                        object.insert("origin".into(), serde_json::json!(new.origin));
                        if new.detached {
                            object.insert("detached".into(), serde_json::json!(true));
                        } else {
                            object.remove("detached");
                        }
                    }
                }
                if let Some(dimensions) = metadata.get_mut(METADATA_KEY).and_then(Value::as_array_mut) {
                    for value in dimensions {
                        let Ok(mut annotation) = serde_json::from_value::<DrawingAnnotation>(value.clone()) else { continue };
                        if let Some([dx, dy]) = shifts.get(&annotation.view()) {
                            let [x, y] = annotation.placement();
                            annotation.set_placement([x + dx, y + dy]);
                            *value = serde_json::to_value(annotation).map_err(|error| error.to_string())?;
                        }
                    }
                }
                Ok(())
            })
        })
    }

    pub(crate) fn scale_selected_view(&mut self, scale: f64) -> Result<(), String> {
        self.cancel_command();
        let Some((page, view)) = self.selected_view() else { return Err("no drawing view selected".into()) };
        let scaled = scaled_views(page, view.key(), scale);
        let changed: BTreeMap<DimensionView, mcadr_model::drawing::DrawingView> =
            page.views.iter().zip(scaled).filter(|(old, new)| *old != new).map(|(old, new)| (old.key(), new)).collect();
        let sheet_name = page.name.clone();
        self.session_edit(|session| {
            session.edit(|doc| {
                let index = doc
                    .sheets()
                    .iter()
                    .position(|sheet| sheet.get("name").and_then(serde_json::Value::as_str) == Some(sheet_name.as_str()))
                    .ok_or_else(|| format!("unknown drawing sheet `{sheet_name}`"))?;
                let metadata =
                    doc.sheets_mut()[index].get_mut("metadata").and_then(serde_json::Value::as_object_mut).ok_or("missing sheet metadata")?;
                let views = metadata.get_mut(VIEWS_KEY).and_then(serde_json::Value::as_array_mut).ok_or("missing drawing views")?;
                for entry in views {
                    let Some(key) = metadata_view_key(entry) else { continue };
                    let Some(new) = changed.get(&key) else { continue };
                    let Some(object) = entry.as_object_mut() else { continue };
                    object.insert("scale".into(), serde_json::json!(new.scale));
                    object.insert("origin".into(), serde_json::json!(new.origin));
                }
                Ok(())
            })
        })
    }

    /// Starts the existing relink replacement for `old` (the relative document in the drawing)
    /// with `file` chosen by the engineer; the replacement is saved from the Document section.
    pub(crate) fn begin_relink(&mut self, old: PathBuf, file: PathBuf, ctx: egui::Context, sources: OpenModels) -> bool {
        let Some(base) = self.doc().cloned() else { return false };
        let path = self.path.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.cancel_command();
        self.checking = Some(rx);
        self.error = None;
        self.replacement = None;
        std::thread::spawn(move || {
            let _ = tx.send(Replacement::prepare(&path, &base, &old, &file, &sources));
            ctx.request_repaint();
        });
        true
    }

    /// Whether a relink replacement was saved since the last call.
    pub(crate) fn take_relinked(&mut self) -> bool {
        std::mem::take(&mut self.relinked)
    }

    pub(crate) fn begin_view_tool(&mut self, kind: ViewToolKind) {
        self.cancel_command();
        self.view.view_tool = Some(view_tools::ViewTool::new(kind));
    }

    fn open_view_modifier_editor(&mut self, page_index: usize, key: DimensionView, kind: ViewModifierKind) {
        let tool_kind = match kind {
            ViewModifierKind::Crop => ViewToolKind::Crop,
            ViewModifierKind::PartBreak(_) => ViewToolKind::PartBreak,
            ViewModifierKind::LocalSection(_) => ViewToolKind::LocalSection,
        };
        self.begin_view_tool(tool_kind);
        let generation = self.pages_generation;
        let page_opt = self
            .replacement
            .as_ref()
            .map(|r| &r.drawing)
            .or_else(|| self.loaded.as_ref()?.as_ref().ok())
            .and_then(|d| d.preview.pages.get(page_index));
        if let Some(page) = page_opt
            && let Some(model_view) = page.views.iter().find(|v| v.key() == key)
        {
            match (self.view.view_tool.as_mut(), kind) {
                (Some(view_tools::ViewTool::PartBreak(tool)), ViewModifierKind::PartBreak(idx)) => {
                    tool.sync_from(page_index, page, model_view, generation);
                    tool.load_for_edit(idx);
                }
                (Some(view_tools::ViewTool::LocalSection(tool)), ViewModifierKind::LocalSection(idx)) => {
                    tool.sync_from(page_index, model_view, generation);
                    tool.load_for_edit(idx);
                }
                _ => {}
            }
        }
    }

    fn open_part_break_editor(&mut self, page_index: usize, key: DimensionView, axis: BreakAxis, start: f64, end: f64) {
        self.select_view(page_index, key);
        self.view.selected_break = Some((page_index, key, axis, start, end));
        self.begin_view_tool(ViewToolKind::PartBreak);
        let generation = self.pages_generation;
        let breaks_opt = if key == DimensionView::Flat {
            let page_name = self.pages().get(page_index).map(|p| p.name.clone());
            page_name
                .and_then(|name| self.doc()?.sheets().iter().position(|s| s["name"] == name))
                .and_then(|sheet| self.doc()?.sheet_flat(sheet).ok().flatten())
                .map(|flat| flat.breaks)
        } else {
            self.pages().get(page_index).and_then(|page| page.views.iter().find(|v| v.key() == key).map(|v| v.breaks.clone()))
        };
        let Some(breaks) = breaks_opt else { return };
        let edit_idx = breaks.iter().position(|b| break_matches(b.axis, b.start, b.end, axis, start, end));
        let page_opt = self
            .replacement
            .as_ref()
            .map(|r| &r.drawing)
            .or_else(|| self.loaded.as_ref()?.as_ref().ok())
            .and_then(|d| d.preview.pages.get(page_index));
        if let (Some(page), Some(view_tools::ViewTool::PartBreak(tool))) = (page_opt, self.view.view_tool.as_mut()) {
            tool.sync_from_breaks(page_index, page, key, &breaks, generation);
            if let Some(idx) = edit_idx {
                tool.load_for_edit(idx);
            }
        }
    }

    fn shift_part_break(&mut self, shift: PartBreakShift) {
        let PartBreakShift { page_index, view: view_key, axis, old_start, old_end, delta_model, mode } = shift;
        let Some(page) = self.pages().get(page_index) else { return };
        let page_name = page.name.clone();
        let bounds = view_tools::view_bounds_for_break(page, view_key);
        let scale = bounds.map_or(1.0, |(lo, hi)| view_tools::view_scale_for_break(page, view_key, lo, hi));
        let Some(sheet) = self.doc().and_then(|doc| doc.sheets().iter().position(|s| s["name"] == page_name)) else { return };
        let default_gap = self
            .doc()
            .and_then(|doc| doc.sheet_standard(sheet).ok())
            .map_or_else(|| mcadr_drawing::sheet::PartBreakSettings::default().gap_mm, |tpl| tpl.part_break.gap_mm);
        let mut breaks = if view_key == DimensionView::Flat {
            let Some(flat) = self.doc().and_then(|doc| doc.sheet_flat(sheet).ok().flatten()) else { return };
            flat.breaks
        } else {
            let Some(view) = self.pages().get(page_index).and_then(|p| p.views.iter().find(|v| v.key() == view_key)) else { return };
            view.breaks.clone()
        };
        let Some(idx) = breaks.iter().position(|b| break_matches(b.axis, b.start, b.end, axis, old_start, old_end)) else { return };
        let cur_start = breaks[idx].start;
        let cur_end = breaks[idx].end;
        let len = cur_end - cur_start;
        let gap_mm = breaks[idx].gap_mm.unwrap_or(default_gap);
        let min_width = gap_mm * scale + 1.0;
        let (new_start, new_end) = if let Some((lo, hi)) = bounds {
            let a = usize::from(axis == BreakAxis::Vertical);
            let margin = 1.0;
            let mut min_bound = lo[a] + margin;
            let mut max_bound = hi[a] - margin;
            for (i, other) in breaks.iter().enumerate() {
                if i == idx || other.axis != axis {
                    continue;
                }
                if other.end <= cur_start {
                    min_bound = min_bound.max(other.end + margin);
                } else if other.start >= cur_end {
                    max_bound = max_bound.min(other.start - margin);
                }
            }
            match mode {
                BreakDragMode::Start => {
                    let max_s = cur_end - min_width;
                    if max_s < min_bound {
                        return;
                    }
                    let s = (cur_start + delta_model).clamp(min_bound, max_s);
                    (s, cur_end)
                }
                BreakDragMode::End => {
                    let min_e = cur_start + min_width;
                    if max_bound < min_e {
                        return;
                    }
                    let e = (cur_end + delta_model).clamp(min_e, max_bound);
                    (cur_start, e)
                }
                BreakDragMode::Both => {
                    let max_s = max_bound - len;
                    if max_s < min_bound {
                        return;
                    }
                    let s = (cur_start + delta_model).clamp(min_bound, max_s);
                    (s, s + len)
                }
            }
        } else {
            match mode {
                BreakDragMode::Start => ((cur_start + delta_model).min(cur_end - min_width), cur_end),
                BreakDragMode::End => (cur_start, (cur_end + delta_model).max(cur_start + min_width)),
                BreakDragMode::Both => (cur_start + delta_model, cur_end + delta_model),
            }
        };
        if (new_start - cur_start).abs() < 1e-6 && (new_end - cur_end).abs() < 1e-6 {
            return;
        }
        breaks[idx].start = new_start;
        breaks[idx].end = new_end;
        self.apply_view_tool_commit(view_tools::ToolCommit::SetPartBreaks { sheet, view: view_key, breaks, close: true });
        if self.error.is_none() {
            self.view.selected_break = Some((page_index, view_key, axis, new_start, new_end));
        }
    }

    pub(crate) fn select_view(&mut self, index: usize, key: DimensionView) {
        self.view.hole_table_editor = None;
        self.view.hole_datum_pick = None;
        if self.view.selected_view != Some((index, key)) {
            self.view.section_offset = None;
            self.view.section_letter = None;
            self.view.highlighted_view_label = None;
            self.view.selected_modifier = None;
            self.view.selected_break = None;
        }
        self.view.selected_view = Some((index, key));
        self.view.selected_dimension = None;
        self.view.selected_table = None;
        self.view.selected_bend_callout = None;
        self.view.selected_hole_callout = None;
        let name = self.pages().get(index).map(|page| page.name.clone());
        let sheet = name.and_then(|name| {
            self.doc().and_then(|doc| doc.sheets().iter().position(|sheet| sheet.get("name").and_then(Value::as_str) == Some(name.as_str())))
        });
        self.selected_sheet = sheet.unwrap_or(index);
        self.clamp_selected_sheet();
    }

    pub(crate) fn select_sheet(&mut self, index: usize) {
        self.clear_selection();
        self.selected_sheet = index;
        self.rename = None;
        self.clamp_selected_sheet();
    }

    pub(crate) fn clear_selection(&mut self) {
        self.cancel_command();
        self.pending_link = None;
        self.view.selected_view = None;
        self.view.selected_break = None;
        self.view.selected_modifier = None;
        self.view.selected_dimension = None;
        self.view.selected_leader = None;
        self.view.selected_requirements = None;
        self.view.selected_table = None;
        self.view.selected_tolerance_item = None;
        self.view.selected_bend_callout = None;
        self.view.selected_hole_callout = None;
        self.view.selected_overall_roughness = None;
        self.view.overall_roughness_drag = None;
        self.view.bend_callout_drag = None;
        self.view.hole_callout_drag = None;
        self.view.table_drag = None;
        self.view.highlighted_view_label = None;
        self.view.focus_target_mm = None;
        self.view.selected_edge = None;
        self.view.section_offset = None;
        self.view.section_letter = None;
        self.isolation = None;
    }

    fn sheet_tree(&self, lang: &crate::i18n::I18n) -> Vec<SheetRow> {
        let Some(doc) = self.doc() else { return Vec::new() };
        let pages = self.pages();
        doc.sheets()
            .iter()
            .enumerate()
            .map(|(sheet_idx, sheet)| {
                let name = sheet.get("name").and_then(Value::as_str).unwrap_or("?").to_string();
                let metadata = sheet.get("metadata");
                let page_index = pages.iter().position(|page| page.name == name);
                let page = page_index.and_then(|pi| pages.get(pi));
                let has_flat = doc.sheet_flat(sheet_idx).ok().flatten().is_some();
                let views = metadata.and_then(|metadata| metadata.get(VIEWS_KEY)).and_then(Value::as_array).filter(|views| !views.is_empty());
                let views = match views {
                    Some(views) => nested_views(metadata_layout(views, page, lang)),
                    None => page.map_or_else(Vec::new, |page| nested_views(preview_layout(page, lang))),
                };
                let (dimensions, leaders, roughness) = annotation_rows(metadata, page, lang);
                let bend_callouts = page.map_or_else(Vec::new, |page| {
                    page.bend_callouts
                        .iter()
                        .map(|callout| {
                            let label = if callout.key == BEND_LS_CALLOUT_KEY {
                                callout.text.clone()
                            } else {
                                lang.f("drawing-bend-callout-row", "{ $text } — bend callout", &[("text", callout.text.as_str())])
                            };
                            BendCalloutRow { key: callout.key.clone(), label, hidden: callout.hidden, is_manual: callout.is_manual }
                        })
                        .collect()
                });
                let hole_callouts = page.map_or_else(Vec::new, |page| {
                    page.hole_callouts
                        .iter()
                        .map(|callout| HoleCalloutRow {
                            key: callout.key.clone(),
                            label: hole_callout_label(lang, callout),
                            hidden: callout.hidden,
                            is_manual: callout.is_manual,
                        })
                        .collect()
                });
                let mut tables = Vec::new();
                if let Some(page) = page {
                    if page.bend_table_shown {
                        tables.push(DimensionRow { index: TABLE_INDEX_BEND, label: lang.t("drawing-bend-table", "Bend table").to_owned() });
                    }
                    if page.linked_table.is_some() {
                        tables.push(DimensionRow { index: TABLE_INDEX_LINKED, label: lang.t("drawing-table-linked", "Linked table").to_owned() });
                    }
                    if page.hole_table_shown {
                        tables.push(DimensionRow { index: TABLE_INDEX_HOLE, label: lang.t("drawing-hole-table", "Hole table").to_owned() });
                    }
                    if page.tolerance_table_config.is_some() {
                        tables.push(DimensionRow {
                            index: TABLE_INDEX_TOLERANCE,
                            label: lang.t("drawing-tolerance-table", "Limit deviations table (table 2)").to_owned(),
                        });
                    }
                }
                let general_tolerance = page.and_then(|page| page.general_tolerance.as_ref().map(|general| general.record_text()));
                let tolerance_zones = page.map_or_else(Vec::new, |page| {
                    page.tolerance_zone_boundaries
                        .iter()
                        .enumerate()
                        .map(|(index, _)| DimensionRow {
                            index,
                            label: lang.f("drawing-tolerance-zone-row", "Zone boundary { $n }", &[("n", &(index + 1).to_string())]),
                        })
                        .collect()
                });
                let tolerance_notes = page.map_or_else(Vec::new, |page| {
                    page.tolerance_notes
                        .iter()
                        .enumerate()
                        .map(|(index, note)| DimensionRow {
                            index,
                            label: lang.f("drawing-tolerance-note-row", "Tolerance note: { $text }", &[("text", note.record_text().as_str())]),
                        })
                        .collect()
                });
                SheetRow {
                    standard: sheet.get("standard").and_then(Value::as_str).unwrap_or_default().to_string(),
                    format: sheet.get("format").and_then(Value::as_str).unwrap_or_default().to_string(),
                    name,
                    page_index,
                    has_flat,
                    views,
                    dimensions,
                    leaders,
                    roughness,
                    overall_roughness: page.is_some_and(|page| page.overall_roughness.is_some()),
                    general_tolerance,
                    tolerance_zones,
                    tolerance_notes,
                    bend_callouts,
                    hole_callouts,
                    tables,
                    requirements: requirement_lines(metadata),
                }
            })
            .collect()
    }

    fn sync_selected_sheet(&mut self) {
        let page_index = self
            .view
            .selected_view
            .map(|(page, _)| page)
            .or_else(|| self.view.selected_dimension.map(|(page, _)| page))
            .or_else(|| self.view.selected_leader.map(|(page, _)| page))
            .or(self.view.selected_overall_roughness)
            .or_else(|| self.view.selected_bend_callout().map(|(page, _)| page))
            .or_else(|| self.view.selected_hole_callout().map(|(page, _)| page))
            .or(self.view.selected_requirements)
            .or_else(|| self.view.selected_table.map(|(page, _)| page));
        let Some(page_index) = page_index else { return };
        let name = self.current().and_then(|drawing| drawing.preview.pages.get(page_index)).map(|page| page.name.clone());
        if let Some(name) = name {
            let sheet =
                self.doc().and_then(|doc| doc.sheets().iter().position(|sheet| sheet.get("name").and_then(Value::as_str) == Some(name.as_str())));
            self.selected_sheet = sheet.unwrap_or(page_index);
            self.clamp_selected_sheet();
        }
    }

    pub(crate) fn drawing_selection_mode(&self) -> DrawingSelectionMode {
        self.view.selection_mode()
    }

    pub(crate) fn set_drawing_selection_mode(&mut self, mode: DrawingSelectionMode) {
        self.view.set_selection_mode(mode);
    }

    pub(crate) fn selection(&self) -> Option<(usize, mcadr_model::drawing::dimensions::DimensionView)> {
        self.view.selected_view
    }

    pub(crate) fn selected_edge(&self) -> Option<TopoId> {
        self.view.selected_edge
    }

    pub(crate) fn target(&self) -> Option<&mcadr_model::drawing::ViewTarget> {
        let (index, key) = self.selection()?;
        self.current()?.preview.pages.get(index)?.targets.get(&key)
    }

    fn current(&self) -> Option<&LoadedDrawing> {
        self.replacement.as_ref().map(|r| &r.drawing).or_else(|| self.loaded.as_ref()?.as_ref().ok())
    }

    /// Re-reads the drawing and its linked models, asking about unsaved changes; keeps the view
    /// and clamps the selected sheet.
    pub(crate) fn refresh(&mut self, ctx: &egui::Context, lang: &crate::i18n::I18n, sources: OpenModels) {
        let modified = self.is_modified();
        #[cfg(test)]
        assert!(!modified, "a test must save the drawing before refresh to avoid a native dialog");
        let cancel = modified
            && rfd::MessageDialog::new()
                .set_title("MCADR")
                .set_description(lang.t("drawing-reload-unsaved", "The drawing has unsaved changes. Reload and discard them?"))
                .set_buttons(rfd::MessageButtons::YesNo)
                .show()
                != rfd::MessageDialogResult::Yes;
        if cancel {
            return;
        }
        let selected_sheet = self.selected_sheet;
        let mut next = Self::open(self.path.clone(), ctx.clone(), sources);
        self.clear_selection();
        next.view = std::mem::take(&mut self.view);
        *self = next;
        self.selected_sheet = selected_sheet;
        self.clamp_selected_sheet();
        self.rename = None;
    }

    pub(crate) fn set_white_sheet_in_dark_theme(&mut self, white: bool) {
        self.view.white_sheet_in_dark_theme = white;
    }

    fn delete_tolerance_selection(&mut self, selection: ToleranceSelection) {
        let result = match selection {
            ToleranceSelection::General { page } => {
                let Some(name) = self.pages().get(page).map(|p| p.name.clone()) else { return };
                self.set_general_tolerance(&name, None)
            }
            ToleranceSelection::Zone { page, index } => {
                let Some((name, boundaries)) = self.pages().get(page).map(|p| (p.name.clone(), p.tolerance_zone_boundaries.clone())) else {
                    return;
                };
                if index >= boundaries.len() {
                    return;
                }
                let mut next = boundaries;
                next.remove(index);
                self.set_tolerance_zone_boundaries(&name, next)
            }
            ToleranceSelection::Note { page, index } => {
                let Some((name, notes)) = self.pages().get(page).map(|p| (p.name.clone(), p.tolerance_notes.clone())) else { return };
                if index >= notes.len() {
                    return;
                }
                let mut next = notes;
                next.remove(index);
                self.set_tolerance_notes(&name, next)
            }
        };
        if let Err(error) = result {
            self.error = Some(error);
        }
        self.view.selected_tolerance_item = None;
    }

    fn delete_selected_view_shortcut(&mut self, ui: &mut egui::Ui) {
        if !self.preview_ready()
            || self.view.dimension.is_some()
            || self.view.placement.is_some()
            || self.view.creation.is_some()
            || self.view.view_tool.is_some()
            || self.view.smart_view.is_some()
            || self.view.leader_tool.is_some()
            || self.view.leader_editor.is_some()
            || self.view.dimension_editor.is_some()
            || self.view.roughness_tool.is_some()
            || self.view.roughness_editor.is_some()
            || self.view.overall_roughness_editor.is_some()
            || self.view.hole_roughness_editor.is_some()
            || self.view.general_tolerance_editor.is_some()
            || self.view.requirements_editor.is_some()
            || self.view.bend_table_editor.is_some()
            || self.view.hole_table_editor.is_some()
            || self.view.tolerance_table_editor.is_some()
            || self.view.hole_datum_pick.is_some()
            || self.view.inline_note_edit.is_some()
            || self.view.label_context_menu.is_some()
            || self.rename.is_some()
            || ui.ctx().text_edit_focused()
        {
            return;
        }
        if let Some(selection) = self.view.selected_tolerance_item
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Delete))
        {
            self.delete_tolerance_selection(selection);
            return;
        }
        if let Some((page_index, annotation_index)) = self.view.selected_leader.or(self.view.selected_dimension) {
            if !ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Delete)) {
                return;
            }
            self.view.selected_bend_callout = None;
            self.view.selected_hole_callout = None;
            let Some(page_name) = self.pages().get(page_index).map(|page| page.name.clone()) else {
                self.view.selected_leader = None;
                self.view.selected_dimension = None;
                return;
            };
            let Some(annotation) = self.pages().get(page_index).and_then(|page| page.annotations().get(annotation_index)).cloned() else {
                self.view.selected_leader = None;
                self.view.selected_dimension = None;
                return;
            };
            if let Err(error) = self.remove_annotation(&page_name, &annotation) {
                self.error = Some(error);
            }
            self.view.selected_leader = None;
            self.view.selected_dimension = None;
            return;
        }
        if let Some(page_index) = self.view.selected_overall_roughness {
            if !ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Delete)) {
                return;
            }
            if let Some(page_name) = self.pages().get(page_index).map(|page| page.name.clone())
                && let Err(error) = self.set_overall_roughness(&page_name, None)
            {
                self.error = Some(error);
            }
            self.view.selected_overall_roughness = None;
            return;
        }
        if let Some(page_index) = self.view.selected_requirements {
            if !ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Delete)) {
                return;
            }
            if let Some(page_name) = self.pages().get(page_index).map(|page| page.name.clone())
                && let Err(error) = self.set_technical_requirements(&page_name, Vec::new())
            {
                self.error = Some(error);
            }
            self.view.selected_requirements = None;
            return;
        }
        if let Some((page_index, table_index)) = self.view.selected_table {
            if !ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Delete)) {
                return;
            }
            let sheet_index = self.pages().get(page_index).and_then(|page| {
                self.doc().and_then(|doc| doc.sheets().iter().position(|sheet| sheet.get("name").and_then(Value::as_str) == Some(page.name.as_str())))
            });
            if let Some(sheet_index) = sheet_index {
                let result = match table_index {
                    0 => self.session_edit(|session| session.set_sheet_bend_table(sheet_index, Some(false))),
                    1 => self.session_edit(|session| {
                        session.edit(|doc| {
                            let sheet = doc.sheets_mut().get_mut(sheet_index).ok_or("missing drawing sheet")?;
                            if let Some(metadata) = sheet.get_mut("metadata").and_then(Value::as_object_mut) {
                                metadata.remove(TABLE_KEY);
                            }
                            Ok(())
                        })
                    }),
                    TABLE_INDEX_HOLE => self.session_edit(|session| session.set_sheet_hole_table(sheet_index, None)),
                    TABLE_INDEX_TOLERANCE => self.session_edit(|session| session.set_sheet_tolerance_table(sheet_index, None)),
                    _ => Ok(()),
                };
                if let Err(error) = result {
                    self.error = Some(error);
                }
            }
            if table_index == TABLE_INDEX_HOLE {
                self.view.hole_table_editor = None;
                self.view.hole_datum_pick = None;
            }
            if table_index == TABLE_INDEX_TOLERANCE {
                self.view.tolerance_table_editor = None;
            }
            self.view.selected_table = None;
            return;
        }
        if let Some((page_index, key)) = self.view.selected_hole_callout() {
            if !ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Delete)) {
                return;
            }
            if let Some(sheet_index) = self.sheet_index_for_page(page_index)
                && let Err(error) = self.session_edit(|session| session.set_sheet_hole_callout_hidden(sheet_index, &key, true))
            {
                self.error = Some(error);
            }
            self.view.selected_hole_callout = None;
            return;
        }
        if let Some((page_index, key)) = self.view.selected_bend_callout() {
            if !ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Delete)) {
                return;
            }
            if let Some(sheet_index) = self.sheet_index_for_page(page_index)
                && let Err(error) = self.session_edit(|session| session.set_sheet_bend_callout_hidden(sheet_index, &key, true))
            {
                self.error = Some(error);
            }
            self.view.selected_bend_callout = None;
            self.view.selected_hole_callout = None;
            return;
        }
        if let Some((page_index, view_key, axis, start, end)) = self.view.selected_break {
            if !ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Delete)) {
                return;
            }
            let Some(page_name) = self.pages().get(page_index).map(|page| page.name.clone()) else {
                self.view.selected_break = None;
                return;
            };
            let Some(sheet) = self.doc().and_then(|doc| doc.sheets().iter().position(|sheet| sheet["name"] == page_name)) else {
                self.view.selected_break = None;
                return;
            };
            let breaks_opt = if view_key == DimensionView::Flat {
                self.doc().and_then(|doc| doc.sheet_flat(sheet).ok().flatten()).map(|flat| flat.breaks)
            } else {
                self.pages().get(page_index).and_then(|page| page.views.iter().find(|v| v.key() == view_key).map(|v| v.breaks.clone()))
            };
            if let Some(mut breaks) = breaks_opt
                && let Some(idx) = breaks.iter().position(|b| break_matches(b.axis, b.start, b.end, axis, start, end))
            {
                breaks.remove(idx);
                self.apply_view_tool_commit(view_tools::ToolCommit::SetPartBreaks { sheet, view: view_key, breaks, close: true });
            }
            self.view.selected_break = None;
            return;
        }
        if let Some((page_index, key)) = self.selection() {
            if !ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Delete)) {
                return;
            }
            let Some(page_name) = self.pages().get(page_index).map(|page| page.name.clone()) else { return };
            let Some(sheet) = self.doc().and_then(|doc| doc.sheets().iter().position(|sheet| sheet["name"] == page_name)) else { return };
            let commit = if key == DimensionView::Flat {
                view_tools::ToolCommit::SetSheetFlat { sheet, flat: None }
            } else {
                view_tools::ToolCommit::DeleteView { sheet, view: key }
            };
            self.apply_view_tool_commit(commit);
            if key == DimensionView::Flat && self.doc().and_then(|doc| doc.sheet_flat(sheet).ok().flatten()).is_none() {
                self.view.selected_view = None;
            }
        } else if self.doc().is_some_and(|doc| doc.sheets().len() > 1)
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Delete))
        {
            let _ = self.remove_selected_sheet();
        }
    }

    fn apply_title_block_edit(&mut self, edit: mcadr_model::drawing::TitleBlockEdit) {
        let page_index = self.pages().iter().position(|p| p.name == edit.sheet);
        if edit.has_project_changes() {
            let Some(project) = mcadr_model::workspace::project_root(&self.path) else {
                self.error = Some("no active project directory for project property write-back".into());
                return;
            };
            if let Err(err) = mcadr_model::drawing::write_project_properties(&project, &edit.project_set, &edit.project_remove) {
                self.error = Some(err);
                return;
            }
        }
        if edit.has_model_changes() {
            let source = page_index.and_then(|idx| self.pages().get(idx)).and_then(|p| p.title_block_model_source.clone());
            let Some(model_path) = source.as_ref().and_then(|s| s.path.clone()) else {
                self.error = Some("no linked model file for model property write-back".into());
                return;
            };
            let level = source.as_ref().and_then(|s| s.level.as_deref());
            if let Err(err) = mcadr_model::drawing::write_model_properties(&model_path, level, &edit.model_set, &edit.model_remove) {
                self.error = Some(err);
                return;
            }
        }
        let prev_overrides = page_index.and_then(|idx| self.pages().get(idx)).map(|p| &p.title_block_overrides);
        let has_drawing_changes = !edit.drawing_set.is_empty()
            || !edit.drawing_remove.is_empty()
            || !edit.sheet_set.is_empty()
            || !edit.sheet_remove.is_empty()
            || prev_overrides.is_some_and(|prev| prev != &edit.cell_overrides);
        if has_drawing_changes {
            let _ = self.session_edit(|session| session.apply_title_block_edit(&edit));
        } else {
            self.tree = None;
            self.render_needed = true;
            self.error = None;
        }
    }

    fn show_bend_table_editor(&mut self, ui: &mut egui::Ui, lang: &crate::i18n::I18n, sources: &mut impl FnMut() -> OpenModels) {
        let Some(mut editor) = self.view.bend_table_editor.take() else { return };
        let Some(rect) = self.view.last_viewport else {
            self.view.bend_table_editor = Some(editor);
            return;
        };
        if !self.pages().get(editor.page_index).is_some_and(|page| page.name == editor.sheet_name) {
            return;
        }
        let anchor = self.pages().get(editor.page_index).and_then(|page| {
            let [x, y, w, h] = page.bend_table_rect?;
            Some(self.view.canvas.screen(rect, [x + w + page.sheet.origin_x_mm, y + h]))
        });
        let templates: Vec<String> = self.bending_config.effective_table_templates().into_iter().map(|template| template.name).collect();
        let active = self.bending_config.active_table_template_resolved().name;
        let just_opened = editor.just_opened;
        editor.just_opened = false;
        let desired = anchor.map_or_else(|| rect.center() - egui::vec2(130.0, 90.0), |point| point + egui::vec2(8.0, 8.0));
        let pos = egui::pos2(
            desired.x.clamp(rect.left() + 4.0, (rect.right() - 260.0).max(rect.left() + 4.0)),
            desired.y.clamp(rect.top() + 4.0, (rect.bottom() - 160.0).max(rect.top() + 4.0)),
        );
        let mut selected_template = None;
        let mut reset_origin = false;
        let mut open_settings = false;
        let mut close = ui.input(|input| input.key_pressed(egui::Key::Escape));
        let area = egui::Area::new(egui::Id::new("drawing-bend-table-editor")).order(egui::Order::Foreground).fixed_pos(pos).show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_min_width(230.0);
                ui.label(egui::RichText::new(lang.t("drawing-bend-table-editor-title", "Bend table")).strong());
                ui.add_space(4.0);
                ui.label(lang.t("drawing-bend-table-editor-template", "Template"));
                egui::ComboBox::from_id_salt("drawing-bend-table-editor-template").selected_text(active.as_str()).width(210.0).show_ui(ui, |ui| {
                    for name in &templates {
                        if ui.selectable_label(*name == active, name).clicked() && *name != active {
                            selected_template = Some(name.clone());
                        }
                    }
                });
                ui.label(
                    egui::RichText::new(lang.t("drawing-bend-table-editor-template-hint", "The template defines the bend table columns"))
                        .weak()
                        .small(),
                );
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button(lang.t("drawing-bend-table-reset-position", "Reset bend table position")).clicked() {
                        reset_origin = true;
                    }
                    if ui.button(lang.t("drawing-bend-table-editor-open-settings", "Bending settings…")).clicked() {
                        open_settings = true;
                    }
                    if ui.button(lang.t("drawing-bend-table-editor-close", "Close")).clicked() {
                        close = true;
                    }
                });
            });
        });
        if !close
            && !just_opened
            && selected_template.is_none()
            && !reset_origin
            && !open_settings
            && ui.input(|input| input.pointer.any_pressed())
            && ui.input(|input| input.pointer.interact_pos()).is_some_and(|point| !area.response.rect.contains(point))
        {
            close = true;
        }
        if let Some(name) = selected_template {
            let mut config = self.bending_config.clone();
            config.active_table_template = name;
            if config != self.bending_config {
                self.set_bending_config(config, ui.ctx().clone(), sources());
                self.bending_config_changed = true;
            }
            ui.ctx().request_repaint();
        }
        if reset_origin && let Some(sheet_index) = self.sheet_index_for_page(editor.page_index) {
            self.set_sheet_bend_table_origin(sheet_index, None, ui.ctx().clone(), sources());
        }
        if open_settings {
            self.pending_open_bend_settings = true;
            close = true;
        }
        if close {
            ui.ctx().request_repaint();
        } else {
            self.view.bend_table_editor = Some(editor);
        }
    }

    fn show_hole_table_editor(&mut self, ui: &mut egui::Ui, lang: &crate::i18n::I18n, sources: &mut impl FnMut() -> OpenModels) {
        let Some(mut editor) = self.view.hole_table_editor.take() else { return };
        let Some(rect) = self.view.last_viewport else {
            self.view.hole_table_editor = Some(editor);
            return;
        };
        let snapshot = match self.pages().get(editor.page_index) {
            Some(page) if page.name == editor.sheet_name => {
                let marker_from_rows = page.hole_table_rows.iter().find_map(|row| {
                    if row.marker_symbol.is_some() {
                        Some(HoleSummaryMarker::Symbol)
                    } else if row.marker.is_some() {
                        Some(HoleSummaryMarker::Letter)
                    } else {
                        None
                    }
                });
                Some((
                    page.hole_table_config.clone(),
                    page.hole_table_rect,
                    page.sheet.origin_x_mm,
                    page.hole_table_mode,
                    page.hole_table_datum_lost,
                    marker_from_rows,
                ))
            }
            _ => None,
        };
        let Some((config, table_rect, origin_x, table_mode, datum_lost, marker_from_rows)) = snapshot else { return };
        let config = config.unwrap_or_else(|| HoleTableConfig { view: editor.view.unwrap_or(DimensionView::Flat), ..Default::default() });
        if Some(config.view) != editor.view {
            return;
        }
        let current_mode = config.mode.unwrap_or(table_mode.unwrap_or(HoleTableMode::Coordinate));
        let current_marker = config.marker.or(marker_from_rows).unwrap_or(HoleSummaryMarker::Letter);
        let current_sort = config.sort_order.unwrap_or(HoleTableSortOrder::ByXY);
        let datum_pick_active = self.view.hole_datum_pick == Some(editor.page_index);
        let error_text = self.error.clone();
        let anchor = table_rect.map(|[x, y, w, h]| self.view.canvas.screen(rect, [x + w + origin_x, y + h]));
        let just_opened = editor.just_opened;
        editor.just_opened = false;
        let desired = anchor.map_or_else(|| rect.center() - egui::vec2(140.0, 110.0), |point| point + egui::vec2(8.0, 8.0));
        let pos = egui::pos2(
            desired.x.clamp(rect.left() + 4.0, (rect.right() - 280.0).max(rect.left() + 4.0)),
            desired.y.clamp(rect.top() + 4.0, (rect.bottom() - 220.0).max(rect.top() + 4.0)),
        );
        let mut set_mode = None;
        let mut set_marker = None;
        let mut set_sort = None;
        let mut pick_datum = false;
        let mut reset_datum = false;
        let mut reset_origin = false;
        let mut close = ui.input(|input| input.key_pressed(egui::Key::Escape));
        let area = egui::Area::new(egui::Id::new("drawing-hole-table-editor")).order(egui::Order::Foreground).fixed_pos(pos).show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_min_width(250.0);
                ui.label(egui::RichText::new(lang.t("drawing-hole-table-editor-title", "Hole table")).strong());
                ui.add_space(4.0);
                ui.label(lang.t("drawing-hole-table-editor-mode", "Mode"));
                let mode_label = |mode: HoleTableMode| match mode {
                    HoleTableMode::Coordinate => lang.t("drawing-hole-table-mode-coordinate", "Coordinate"),
                    HoleTableMode::Summary => lang.t("drawing-hole-table-mode-summary", "Summary"),
                };
                egui::ComboBox::from_id_salt("drawing-hole-table-editor-mode").selected_text(mode_label(current_mode)).width(220.0).show_ui(
                    ui,
                    |ui| {
                        for mode in [HoleTableMode::Coordinate, HoleTableMode::Summary] {
                            if ui.selectable_label(mode == current_mode, mode_label(mode)).clicked() && mode != current_mode {
                                set_mode = Some(mode);
                            }
                        }
                    },
                );
                ui.label(lang.t("drawing-hole-table-editor-marker", "Group marker"));
                let marker_label = |marker: HoleSummaryMarker| match marker {
                    HoleSummaryMarker::Letter => lang.t("drawing-hole-table-marker-letter", "ESKD letters"),
                    HoleSummaryMarker::Symbol => lang.t("drawing-hole-table-marker-symbol", "Symbols"),
                };
                egui::ComboBox::from_id_salt("drawing-hole-table-editor-marker").selected_text(marker_label(current_marker)).width(220.0).show_ui(
                    ui,
                    |ui| {
                        for marker in [HoleSummaryMarker::Letter, HoleSummaryMarker::Symbol] {
                            if ui.selectable_label(marker == current_marker, marker_label(marker)).clicked() && marker != current_marker {
                                set_marker = Some(marker);
                            }
                        }
                    },
                );
                ui.label(lang.t("drawing-hole-table-editor-sort", "Sorting"));
                let sort_label = |sort: HoleTableSortOrder| match sort {
                    HoleTableSortOrder::ByXY => lang.t("drawing-hole-table-sort-xy", "By X, then Y"),
                    HoleTableSortOrder::ByDiameterThenXY => lang.t("drawing-hole-table-sort-diameter", "By diameter, then X, Y"),
                };
                egui::ComboBox::from_id_salt("drawing-hole-table-editor-sort").selected_text(sort_label(current_sort)).width(220.0).show_ui(
                    ui,
                    |ui| {
                        for sort in [HoleTableSortOrder::ByXY, HoleTableSortOrder::ByDiameterThenXY] {
                            if ui.selectable_label(sort == current_sort, sort_label(sort)).clicked() && sort != current_sort {
                                set_sort = Some(sort);
                            }
                        }
                    },
                );
                if datum_lost {
                    ui.colored_label(ui.visuals().error_fg_color, lang.t("drawing-hole-table-datum-lost", "Datum is lost — pick a new one"));
                }
                if datum_pick_active {
                    ui.label(lang.t("drawing-hole-table-datum-pick-hint", "Pick a datum on the view (Esc to cancel)"));
                }
                if let Some(error) = &error_text {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button(lang.t("drawing-hole-table-pick-datum", "Pick datum on view")).clicked() {
                        pick_datum = true;
                    }
                    let can_reset_datum = config.datum.is_some() || datum_lost;
                    if ui.add_enabled(can_reset_datum, egui::Button::new(lang.t("drawing-hole-table-reset-datum", "Reset datum"))).clicked() {
                        reset_datum = true;
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    if ui.button(lang.t("drawing-hole-table-reset-position", "Reset hole table position")).clicked() {
                        reset_origin = true;
                    }
                    if ui.button(lang.t("drawing-hole-table-editor-close", "Close")).clicked() {
                        close = true;
                    }
                });
            });
        });
        let changed = set_mode.is_some() || set_marker.is_some() || set_sort.is_some() || pick_datum || reset_datum || reset_origin;
        if !close
            && !just_opened
            && !changed
            && !datum_pick_active
            && ui.input(|input| input.pointer.button_pressed(egui::PointerButton::Primary))
            && ui.input(|input| input.pointer.interact_pos()).is_some_and(|point| !area.response.rect.contains(point))
        {
            close = true;
        }
        if let Some(mode) = set_mode {
            let mut next = config.clone();
            next.mode = Some(mode);
            self.apply_hole_table_config(editor.page_index, next, ui.ctx().clone(), sources());
        }
        if let Some(marker) = set_marker {
            let mut next = config.clone();
            next.marker = Some(marker);
            self.apply_hole_table_config(editor.page_index, next, ui.ctx().clone(), sources());
        }
        if let Some(sort) = set_sort {
            let mut next = config.clone();
            next.sort_order = Some(sort);
            self.apply_hole_table_config(editor.page_index, next, ui.ctx().clone(), sources());
        }
        if pick_datum {
            self.view.hole_datum_pick = Some(editor.page_index);
            ui.ctx().request_repaint();
        }
        if reset_datum {
            let mut next = config;
            next.datum = None;
            self.apply_hole_table_config(editor.page_index, next, ui.ctx().clone(), sources());
        }
        if reset_origin && let Some(sheet_index) = self.sheet_index_for_page(editor.page_index) {
            self.set_sheet_hole_table_origin(sheet_index, None, ui.ctx().clone(), sources());
        }
        if close {
            ui.ctx().request_repaint();
        } else {
            self.view.hole_table_editor = Some(editor);
        }
    }

    fn show_tolerance_table_editor(&mut self, ui: &mut egui::Ui, lang: &crate::i18n::I18n, sources: &mut impl FnMut() -> OpenModels) {
        let Some(mut editor) = self.view.tolerance_table_editor.take() else { return };
        let Some(rect) = self.view.last_viewport else {
            self.view.tolerance_table_editor = Some(editor);
            return;
        };
        let Some(page) = self.pages().get(editor.page_index).filter(|page| page.name == editor.sheet_name) else { return };
        let anchor = page.tolerance_table_rect.map(|[x, y, w, h]| self.view.canvas.screen(rect, [x + w + page.sheet.origin_x_mm, y + h]));
        let just_opened = editor.just_opened;
        editor.just_opened = false;
        let desired = anchor.map_or_else(|| rect.center() - egui::vec2(130.0, 90.0), |point| point + egui::vec2(8.0, 8.0));
        let pos = egui::pos2(
            desired.x.clamp(rect.left() + 4.0, (rect.right() - 270.0).max(rect.left() + 4.0)),
            desired.y.clamp(rect.top() + 4.0, (rect.bottom() - 180.0).max(rect.top() + 4.0)),
        );
        let mut reset_origin = false;
        let mut delete_table = false;
        let mut close = ui.input(|input| input.key_pressed(egui::Key::Escape));
        let rows: Vec<String> = page.tolerance_table_rows.iter().map(|row| row.size.clone()).collect();
        let area =
            egui::Area::new(egui::Id::new("drawing-tolerance-table-editor")).order(egui::Order::Foreground).fixed_pos(pos).show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_min_width(250.0);
                    ui.label(egui::RichText::new(lang.t("drawing-tolerance-table-title", "Limit deviations table (GOST 2.307, table 2)")).strong());
                    ui.add_space(4.0);
                    ui.weak(lang.t(
                        "drawing-tolerance-table-hint",
                        "Rows are generated automatically from dimensions with tolerance fields. Drag the table on the sheet or reset its position.",
                    ));
                    if !rows.is_empty() {
                        ui.label(format!("{}: {}", lang.t("drawing-tolerance-table-rows", "Sizes in table"), rows.join(", ")));
                    }
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui.button(lang.t("drawing-tolerance-table-reset-position", "Reset table position")).clicked() {
                            reset_origin = true;
                        }
                        if ui.button(lang.t("drawing-tolerance-table-delete", "Delete table")).clicked() {
                            delete_table = true;
                        }
                        if ui.button(lang.t("drawing-bend-table-editor-close", "Close")).clicked() {
                            close = true;
                        }
                    });
                });
            });
        if !close
            && !just_opened
            && !reset_origin
            && !delete_table
            && ui.input(|input| input.pointer.any_pressed())
            && ui.input(|input| input.pointer.interact_pos()).is_some_and(|point| !area.response.rect.contains(point))
        {
            close = true;
        }
        if reset_origin {
            if let Some(sheet_index) = self.sheet_index_for_page(editor.page_index) {
                self.set_sheet_tolerance_table_origin(sheet_index, None, ui.ctx().clone(), sources());
            }
            self.view.selected_table = Some((editor.page_index, TABLE_INDEX_TOLERANCE));
            return;
        }
        if delete_table {
            if let Some(sheet_index) = self.sheet_index_for_page(editor.page_index) {
                self.set_sheet_tolerance_table(sheet_index, None, ui.ctx().clone(), sources());
                if self.view.selected_table == Some((editor.page_index, TABLE_INDEX_TOLERANCE)) {
                    self.view.selected_table = None;
                }
            }
            return;
        }
        if close {
            ui.ctx().request_repaint();
        } else {
            self.view.tolerance_table_editor = Some(editor);
        }
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        colors: &BTreeMap<String, [u8; 3]>,
        lang: &crate::i18n::I18n,
        mut sources: impl FnMut() -> OpenModels,
    ) {
        self.view.standalone_host = true;
        if let Some(rx) = &self.checking {
            match rx.try_recv() {
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Ok(Ok(candidate)) => {
                    self.clear_selection();
                    self.replacement = Some(candidate);
                    self.pages_generation = self.pages_generation.wrapping_add(1);
                    self.view.section_offset = None;
                    self.view.section_letter = None;
                }
                Ok(Err(error)) => self.error = Some(error),
                Err(error) => self.error = Some(error.to_string()),
            }
            self.checking = None;
            self.tree = None;
        }
        self.poll_preview();
        #[cfg(not(test))]
        if self.pending.is_some() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(40));
        }
        self.view.pages_generation = self.pages_generation;
        self.view.has_project = mcadr_model::workspace::project_root(&self.path).is_some();
        let editing_title_block = self.view.title_block_editor.is_some()
            || self.view.requirements_editor.is_some()
            || self.view.leader_editor.is_some()
            || self.view.dimension_editor.is_some()
            || self.view.roughness_editor.is_some()
            || self.view.overall_roughness_editor.is_some()
            || self.view.hole_roughness_editor.is_some()
            || self.view.general_tolerance_editor.is_some()
            || self.view.leader_tool.is_some();
        if !editing_title_block {
            self.view.handle_smart_keys(ui);
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                if self.view.inline_note_edit.is_some() || self.view.label_context_menu.is_some() {
                    self.view.inline_note_edit = None;
                    self.view.label_context_menu = None;
                } else if let Some(tool) = self.view.smart_view.as_mut() {
                    if !tool.step_back_or_exit() {
                        self.view.smart_view = None;
                        self.view.pending_smart_view_tab = false;
                        self.view.pending_smart_view_space = false;
                        self.view.pending_smart_view_enter = false;
                    }
                } else {
                    self.view.selected_break = None;
                    self.cancel_command();
                }
            }
        }
        if let Some(candidate) = &self.replacement {
            candidate.drawing.preview.show(ui, &mut self.view, colors, lang, |_, _| false);
            self.sync_selected_sheet();
            return;
        }
        if !editing_title_block {
            self.arrow_projection(ui);
            self.delete_selected_view_shortcut(ui);
        }
        self.sync_flat_part_break_tool();
        if self.view.smart_view.is_some() {
            let models = sources();
            self.prepare_smart_view_context(&models);
        }
        match &self.loaded {
            Some(Ok(drawing)) => {
                let ready = self.preview_ready();
                self.view.active_sheet = Some(self.selected_sheet());
                let action = ui.add_enabled_ui(ready, |ui| drawing.preview.show(ui, &mut self.view, colors, lang, |_, _| false)).inner;
                if let Some(DrawingAction::Create(view)) = action {
                    let models = sources();
                    let lookup = |path: &Path| models.lookup(path);
                    if let Err(error) = self.commit_view(*view, &lookup) {
                        self.error = Some(error);
                    }
                } else if let Some(DrawingAction::AddDimension(page, dimension)) = action {
                    let name = page.name.clone();
                    if let Err(error) = self.add_dimension(&name, dimension) {
                        self.cancel_command();
                        self.error = Some(error);
                    }
                } else if let Some(DrawingAction::AddLeader(page, leader)) = action {
                    let name = page.name.clone();
                    if let Err(error) = self.add_leader(&name, leader, sources()) {
                        self.error = Some(error);
                    }
                } else if let Some(DrawingAction::AddRoughness(page, roughness)) = action {
                    let name = page.name.clone();
                    if let Err(error) = self.add_roughness(&name, roughness, sources()) {
                        self.error = Some(error);
                    }
                } else if let Some(DrawingAction::SetOverallRoughness(page, overall)) = action {
                    let name = page.name.clone();
                    if let Err(error) = self.set_overall_roughness(&name, overall) {
                        self.error = Some(error);
                    }
                } else if let Some(DrawingAction::SetGeneralTolerance(page, tolerance)) = action {
                    let name = page.name.clone();
                    if let Err(error) = self.set_general_tolerance(&name, tolerance) {
                        self.error = Some(error);
                    }
                } else if let Some(DrawingAction::SetToleranceTable(page, table)) = action {
                    let name = page.name.clone();
                    let remove = table.is_none();
                    if let Some(sheet_index) = self.sheet_index(&name) {
                        if let Some(page_index) = self.pages().iter().position(|p| p.name == name)
                            && remove
                        {
                            if self.view.selected_table.is_some_and(|(p, index)| p == page_index && index == TABLE_INDEX_TOLERANCE) {
                                self.view.selected_table = None;
                            }
                            if self.view.tolerance_table_editor.as_ref().is_some_and(|editor| editor.page_index == page_index) {
                                self.view.tolerance_table_editor = None;
                            }
                        }
                        self.set_sheet_tolerance_table(sheet_index, table, ui.ctx().clone(), sources());
                    }
                } else if let Some(DrawingAction::SetToleranceTableOrigin { sheet_index, origin }) = action {
                    let sheet = self.sheet_index_for_page(sheet_index).unwrap_or(sheet_index);
                    self.set_sheet_tolerance_table_origin(sheet, origin, ui.ctx().clone(), sources());
                } else if let Some(DrawingAction::SetToleranceZoneBoundaries(page, boundaries)) = action {
                    let name = page.name.clone();
                    if let Err(error) = self.set_tolerance_zone_boundaries(&name, boundaries) {
                        self.error = Some(error);
                    }
                } else if let Some(DrawingAction::SetToleranceNotes(page, notes)) = action {
                    let name = page.name.clone();
                    if let Err(error) = self.set_tolerance_notes(&name, notes) {
                        self.error = Some(error);
                    }
                } else if let Some(DrawingAction::SetHoleGroupRoughness(page, key, roughness)) = action {
                    let name = page.name.clone();
                    if let Err(error) = self.set_hole_group_roughness(&name, &key, roughness) {
                        self.error = Some(error);
                    }
                } else if let Some(DrawingAction::MoveDimension(page, previous, dimension)) = action {
                    let name = page.name.clone();
                    if let Err(error) = self.update_dimension(&name, &previous, dimension) {
                        self.cancel_command();
                        self.error = Some(error);
                    }
                } else if let Some(DrawingAction::SetTechnicalRequirements(page, lines)) = action {
                    let name = page.name.clone();
                    if let Err(error) = self.set_technical_requirements(&name, lines) {
                        self.error = Some(error);
                    }
                } else if let Some(DrawingAction::SetAllDimensionsReference(page, enabled)) = action {
                    let name = page.name.clone();
                    if let Err(error) = self.set_all_dimensions_reference(&name, enabled) {
                        self.error = Some(error);
                    }
                } else if let Some(DrawingAction::SyncReferenceTechnicalRequirements(page)) = action {
                    let name = page.name.clone();
                    if let Err(error) = self.sync_reference_technical_requirements(&name) {
                        self.error = Some(error);
                    }
                } else if let Some(DrawingAction::SetBendTableOrigin { sheet_index, origin }) = action {
                    let sheet = self.sheet_index_for_page(sheet_index).unwrap_or(sheet_index);
                    self.set_sheet_bend_table_origin(sheet, origin, ui.ctx().clone(), sources());
                } else if let Some(DrawingAction::MoveFlat { sheet_index, origin }) = action {
                    self.move_sheet_flat(sheet_index, origin, ui.ctx().clone(), sources());
                } else if let Some(DrawingAction::EditPartBreak { page_index, view, axis, start, end }) = action {
                    self.open_part_break_editor(page_index, view, axis, start, end);
                } else if let Some(DrawingAction::ShiftPartBreak { sheet_index, view, axis, old_start, old_end, delta_model, mode }) = action {
                    self.shift_part_break(PartBreakShift { page_index: sheet_index, view, axis, old_start, old_end, delta_model, mode });
                } else if let Some(DrawingAction::Move(page, views)) = action {
                    let name = page.name.clone();
                    let old = page.views.clone();
                    if let Err(error) = self.move_views(&name, &old, views) {
                        self.error = Some(error);
                    }
                } else if let Some(DrawingAction::PlaceFragment(page, origin)) = action {
                    let name = page.name.clone();
                    let Some(sketch) = self.view.fragment_place.clone() else { return };
                    let Some(sheet) = self.doc().and_then(|doc| doc.sheets().iter().position(|sheet| sheet["name"] == name)) else {
                        self.error = Some(format!("unknown drawing sheet `{name}`"));
                        return;
                    };
                    let scale = self.view_scale().unwrap_or(1.0);
                    if let Err(error) = self.place_local_fragment(sheet, &sketch, origin, scale) {
                        self.error = Some(error);
                    } else {
                        self.selected_sheet = sheet;
                    }
                } else if let Some(DrawingAction::PlaceSketchView(page, origin)) = action {
                    let name = page.name.clone();
                    let Some(mut view) = self.view.sketch_place.clone() else { return };
                    let Some(sheet) = self.doc().and_then(|doc| doc.sheets().iter().position(|sheet| sheet["name"] == name)) else {
                        self.error = Some(format!("unknown drawing sheet `{name}`"));
                        return;
                    };
                    view.origin = origin;
                    view.scale = self.view_scale().unwrap_or(1.0);
                    if let Err(error) = self.place_sketch_view(sheet, view) {
                        self.error = Some(error);
                    } else {
                        self.selected_sheet = sheet;
                    }
                } else if let Some(DrawingAction::ViewTool(page, commit)) = action {
                    let name = page.name.clone();
                    let Some(sheet) = self.doc().and_then(|doc| doc.sheets().iter().position(|sheet| sheet["name"] == name)) else {
                        self.error = Some(format!("unknown drawing sheet `{name}`"));
                        return;
                    };
                    self.apply_view_tool_commit(commit.with_sheet(sheet));
                } else if let Some(DrawingAction::SmartView(page, smart_commit)) = action {
                    let name = page.name.clone();
                    self.apply_smart_view_commit(&name, smart_commit);
                } else if let Some(DrawingAction::EditTitleBlock(edit)) = action {
                    self.apply_title_block_edit(*edit);
                } else if let Some(DrawingAction::SelectSheet(page)) = action {
                    let name = page.name.clone();
                    if let Some(sheet) = self.doc().and_then(|doc| doc.sheets().iter().position(|sheet| sheet["name"] == name)) {
                        self.select_sheet(sheet);
                    }
                }
            }
            Some(Err(_)) => {}
            None => {
                ui.spinner();
            }
        }
        if let Some(action) = self.view.pending_bend_callout_action.take() {
            match action {
                BendCalloutAction::Placement { page_index, key, placement } => {
                    if let Some(sheet_index) = self.sheet_index_for_page(page_index) {
                        self.set_sheet_bend_callout_placement(sheet_index, &key, placement, ui.ctx().clone(), sources());
                    }
                }
                BendCalloutAction::Hidden { page_index, key, hidden } => {
                    if let Some(sheet_index) = self.sheet_index_for_page(page_index) {
                        if hidden && self.view.selected_bend_callout.as_ref().is_some_and(|(page, selected)| *page == page_index && selected == &key)
                        {
                            self.view.selected_bend_callout = None;
                            self.view.selected_hole_callout = None;
                        }
                        self.set_sheet_bend_callout_hidden(sheet_index, &key, hidden, ui.ctx().clone(), sources());
                    }
                }
                BendCalloutAction::Note { page_index, key, note } => {
                    if let Some(sheet_index) = self.sheet_index_for_page(page_index) {
                        self.set_sheet_bend_callout_note(sheet_index, &key, note, ui.ctx().clone(), sources());
                    }
                }
                BendCalloutAction::ShowAll { page_index } => {
                    if let Some(sheet_index) = self.sheet_index_for_page(page_index) {
                        self.show_all_bend_callouts(sheet_index, ui.ctx().clone(), sources());
                    }
                }
            }
        }
        if let Some(action) = self.view.pending_hole_callout_action.take() {
            match action {
                HoleCalloutAction::Placement { page_index, key, placement } => {
                    if let Some(sheet_index) = self.sheet_index_for_page(page_index) {
                        self.set_sheet_hole_callout_placement(sheet_index, &key, placement, ui.ctx().clone(), sources());
                    }
                }
                HoleCalloutAction::Hidden { page_index, key, hidden } => {
                    if let Some(sheet_index) = self.sheet_index_for_page(page_index) {
                        if hidden && self.view.selected_hole_callout.as_ref().is_some_and(|(page, selected)| *page == page_index && selected == &key)
                        {
                            self.view.selected_hole_callout = None;
                        }
                        self.set_sheet_hole_callout_hidden(sheet_index, &key, hidden, ui.ctx().clone(), sources());
                    }
                }
                HoleCalloutAction::Note { page_index, key, note } => {
                    if let Some(sheet_index) = self.sheet_index_for_page(page_index) {
                        self.set_sheet_hole_callout_note(sheet_index, &key, note, ui.ctx().clone(), sources());
                    }
                }
                HoleCalloutAction::ShowAll { page_index } => {
                    if let Some(sheet_index) = self.sheet_index_for_page(page_index) {
                        self.show_all_hole_callouts(sheet_index, ui.ctx().clone(), sources());
                    }
                }
            }
        }
        self.show_bend_table_editor(ui, lang, &mut sources);
        self.show_hole_table_editor(ui, lang, &mut sources);
        self.show_tolerance_table_editor(ui, lang, &mut sources);
        if let Some(action) = self.view.pending_hole_action.take() {
            match action {
                HoleAction::SetTable { page_index, table, select } => {
                    if let Some(sheet_index) = self.sheet_index_for_page(page_index) {
                        let remove = table.is_none();
                        if self.session_edit(|session| session.set_sheet_hole_table(sheet_index, table)).is_ok() {
                            self.view.hole_datum_pick = None;
                            if remove {
                                if self.view.selected_table.is_some_and(|(page, index)| page == page_index && index == TABLE_INDEX_HOLE) {
                                    self.view.selected_table = None;
                                }
                                if self.view.selected_hole_callout.as_ref().is_some_and(|(page, _)| *page == page_index) {
                                    self.view.selected_hole_callout = None;
                                }
                                if self.view.hole_table_editor.as_ref().is_some_and(|editor| editor.page_index == page_index) {
                                    self.view.hole_table_editor = None;
                                }
                            } else if select {
                                select_table_only(&mut self.view, page_index, TABLE_INDEX_HOLE);
                                self.view.bend_table_editor = None;
                                self.view.hole_table_editor = None;
                                self.view.hole_datum_pick = None;
                                self.selected_sheet = sheet_index;
                            }
                            self.render_after_edit(ui.ctx().clone(), sources());
                        }
                    }
                }
                HoleAction::SetOrigin { page_index, origin } => {
                    if let Some(sheet_index) = self.sheet_index_for_page(page_index) {
                        self.set_sheet_hole_table_origin(sheet_index, origin, ui.ctx().clone(), sources());
                    }
                }
            }
        }
        self.sync_selected_sheet();
        if self.render_needed && self.session.is_some() {
            self.start_render(ui.ctx().clone(), sources());
        }
    }
}

impl Preview {
    pub fn new(session: &mcadr_model::Session) -> Result<Self, String> {
        let (pages, fonts) = session.drawing_pages()?;
        Ok(Self { pages, fonts })
    }

    fn hit_break_at(&self, view: &DrawingView, rect: Rect, pos: Pos2) -> Option<(usize, DimensionView, BreakAxis, f64, f64)> {
        for (index, page) in self.pages.iter().enumerate() {
            let point = |[x, y]: [f64; 2]| view.canvas.screen(rect, [x + page.sheet.origin_x_mm, y]);
            let paper = Rect::from_two_pos(point([0.0, 0.0]), point(page.sheet.size_mm));
            if !page_area(rect, paper).contains(pos) {
                continue;
            }
            if let Some((view_key, axis, start, end, _)) = hit_break_on_page(page, pos, point) {
                return Some((index, view_key, axis, start, end));
            }
        }
        None
    }

    fn hit_title_block_at(&self, view: &DrawingView, rect: Rect, pos: Pos2) -> Option<usize> {
        for (index, page) in self.pages.iter().enumerate() {
            let Some(tb) = page.title_block_rect else { continue };
            let point = |[x, y]: [f64; 2]| view.canvas.screen(rect, [x + page.sheet.origin_x_mm, y]);
            let paper = Rect::from_two_pos(point([0.0, 0.0]), point(page.sheet.size_mm));
            if !page_area(rect, paper).contains(pos) {
                continue;
            }
            if paper_rect_screen(tb, point).contains(pos) {
                return Some(index);
            }
        }
        None
    }

    fn hit_label_at(&self, view: &DrawingView, rect: Rect, pos: Pos2) -> Option<LabelHit> {
        for (index, page) in self.pages.iter().enumerate() {
            let point = |[x, y]: [f64; 2]| view.canvas.screen(rect, [x + page.sheet.origin_x_mm, y]);
            let paper = Rect::from_two_pos(point([0.0, 0.0]), point(page.sheet.size_mm));
            if !page_area(rect, paper).contains(pos) {
                continue;
            }
            let local = view.canvas.local(rect, pos, [page.sheet.origin_x_mm, 0.0]);
            if let Some(hit) = roughness::roughness_hit(page, local) {
                return Some(match hit {
                    roughness::RoughnessHit::Local(index) => LabelHit::Dimension { page_index: index, dim_index: index },
                    roughness::RoughnessHit::Overall => LabelHit::OverallRoughness { page_index: index },
                });
            }
            for (&view_key, label) in &page.view_labels {
                if view_label_screen_rect(label, &point).expand(3.0).contains(pos) {
                    return Some(LabelHit::View { page_index: index, view_key });
                }
            }
            for (&dim_index, label) in &page.dimension_labels {
                if dimension_label_screen_rect(page, dim_index, label, &point).expand(3.0).contains(pos) {
                    return Some(LabelHit::Dimension { page_index: index, dim_index });
                }
            }
            if let Some(callout) = bend_callout_hit(page, pos, &point) {
                return Some(LabelHit::BendCallout { page_index: index, key: callout.key.clone() });
            }
            if let Some(callout) = hole_callout_hit(page, pos, &point) {
                return Some(LabelHit::HoleCallout { page_index: index, key: callout.key.clone() });
            }
            if let Some(bt) = page.bend_table_rect
                && paper_rect_screen(bt, point).contains(pos)
            {
                return Some(LabelHit::BendTable { page_index: index });
            }
            if let Some(ht) = page.hole_table_rect
                && paper_rect_screen(ht, point).contains(pos)
            {
                return Some(LabelHit::HoleTable { page_index: index });
            }
            if let Some(tt) = page.tolerance_table_rect
                && paper_rect_screen(tt, point).contains(pos)
            {
                return Some(LabelHit::ToleranceTable { page_index: index });
            }
            if let Some(selection) = tolerance::tolerance_item_at(page, local, 8.0 / view.canvas.scale.max(1e-6), index) {
                return Some(match selection {
                    ToleranceSelection::General { page } => LabelHit::GeneralTolerance { page_index: page },
                    ToleranceSelection::Zone { page, index } => LabelHit::ToleranceZone { page_index: page, index },
                    ToleranceSelection::Note { page, index } => LabelHit::ToleranceNote { page_index: page, index },
                });
            }
            let in_requirements_column =
                page.tech_req_rects.iter().any(|rect| paper_rect_screen([rect.x, rect.y, rect.w, rect.h], point).expand(2.0).contains(pos));
            let in_requirements_text = page.technical_requirement_texts().iter().any(|text| text_screen_rect(text, &point).expand(2.0).contains(pos));
            if in_requirements_column || in_requirements_text {
                return Some(LabelHit::TechnicalRequirements { page_index: index });
            }
        }
        None
    }

    fn hit_technical_requirements_at(&self, view: &DrawingView, rect: Rect, pos: Pos2) -> Option<usize> {
        for (index, page) in self.pages.iter().enumerate() {
            let point = |[x, y]: [f64; 2]| view.canvas.screen(rect, [x + page.sheet.origin_x_mm, y]);
            let paper = Rect::from_two_pos(point([0.0, 0.0]), point(page.sheet.size_mm));
            if !page_area(rect, paper).contains(pos) {
                continue;
            }
            let local = view.canvas.local(rect, pos, [page.sheet.origin_x_mm, 0.0]);
            let inside = |rect: &[f64; 4]| {
                local[0] >= rect[0] - 0.4 && local[0] <= rect[0] + rect[2] + 0.4 && local[1] >= rect[1] - 0.4 && local[1] <= rect[1] + rect[3] + 0.4
            };
            if page.general_tolerance_rect.as_ref().is_some_and(inside) || page.tolerance_note_rects.values().any(inside) {
                return None;
            }
            let in_text = page.technical_requirement_texts().iter().any(|text| text_screen_rect(text, &point).expand(2.0).contains(pos));
            let in_column = page.tech_req_rects.iter().any(|r| paper_rect_screen([r.x, r.y, r.w, r.h], point).expand(2.0).contains(pos));
            if in_text || in_column {
                return Some(index);
            }
        }
        None
    }

    fn hit_annotation_at(&self, view: &DrawingView, rect: Rect, pos: Pos2) -> Option<(usize, usize)> {
        for (index, page) in self.pages.iter().enumerate() {
            let point = |[x, y]: [f64; 2]| view.canvas.screen(rect, [x + page.sheet.origin_x_mm, y]);
            let local = view.canvas.local(rect, pos, [page.sheet.origin_x_mm, 0.0]);
            if let Some(hit) = dimension_hit(page, local, &point, view.canvas.scale as f32) {
                return Some((index, hit.annotation));
            }
        }
        None
    }

    /// Paints the visible sheets on one canvas and reports the sheet and source picked.
    pub(crate) fn show(
        &self,
        ui: &mut egui::Ui,
        view: &mut DrawingView,
        screen_colors: &BTreeMap<String, [u8; 3]>,
        lang: &crate::i18n::I18n,
        selected: impl Fn(&DrawingPage, TopoId) -> bool,
    ) -> Option<DrawingAction<'_>> {
        let size = self
            .pages
            .iter()
            .fold([0.0_f64; 2], |size, page| [size[0].max(page.sheet.origin_x_mm + page.sheet.size_mm[0]), size[1].max(page.sheet.size_mm[1])]);
        let (rect, response) = ui.allocate_exact_size(ui.available_size().max(Vec2::splat(1.0)), egui::Sense::click_and_drag());
        view.last_viewport = Some(rect);
        if view.leader_tool.as_ref().is_some_and(|tool| !tool.editor_active()) && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            view.leader_tool = None;
            ui.ctx().request_repaint();
        }
        if view.roughness_tool.is_some() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            view.roughness_tool = None;
            ui.ctx().request_repaint();
        }
        if (view.fragment_place.is_some() || view.sketch_place.is_some()) && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            view.fragment_place = None;
            view.sketch_place = None;
            ui.ctx().request_repaint();
        }
        if view.dimension_drag.is_some() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            view.dimension_drag = None;
            ui.ctx().request_repaint();
        } else if view.dimension_drag.as_ref().is_some_and(|drag| drag.original.number_placement().is_some())
            && !ui.ctx().text_edit_focused()
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Tab))
            && let Some(drag) = view.dimension_drag.as_mut()
        {
            drag.number_placement = drag.number_placement.next();
            ui.ctx().request_repaint();
        }
        if view.table_drag.is_some() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            view.table_drag = None;
            ui.ctx().request_repaint();
        }
        if view.bend_callout_drag.is_some() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            view.bend_callout_drag = None;
            ui.ctx().request_repaint();
        }
        if view.hole_callout_drag.is_some() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            view.hole_callout_drag = None;
            ui.ctx().request_repaint();
        }
        if view.flat_drag.is_some() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            view.flat_drag = None;
            ui.ctx().request_repaint();
        }
        if view.break_drag.is_some() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            view.break_drag = None;
            ui.ctx().request_repaint();
        }
        let datum_pick_was_active = view.hole_datum_pick.is_some();
        if datum_pick_was_active && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            view.hole_datum_pick = None;
            ui.ctx().request_repaint();
        }
        if datum_pick_was_active && response.secondary_clicked() {
            view.hole_datum_pick = None;
            ui.ctx().request_repaint();
        }
        let view_tool_active = view.view_tool.is_some();
        let smart_view_active = view.smart_view.is_some();
        let editing_tb = view.title_block_editor.is_some();
        let editing_tt = view.requirements_editor.is_some();
        let leader_tool_active = view.leader_tool.is_some();
        let editing_leader_tool = view.leader_tool.as_ref().is_some_and(leaders::LeaderTool::editor_active);
        let roughness_tool_active = view.roughness_tool.is_some();
        let editing_overlay = editing_tb
            || editing_tt
            || editing_leader_tool
            || view.leader_editor.is_some()
            || view.dimension_editor.is_some()
            || view.general_tolerance_editor.is_some()
            || view.roughness_editor.is_some()
            || view.overall_roughness_editor.is_some()
            || view.hole_roughness_editor.is_some();
        if leader_tool_active
            && !editing_overlay
            && !ui.ctx().text_edit_focused()
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::N))
            && let Some(tool) = view.leader_tool.as_mut()
        {
            tool.add_pointer = true;
            ui.ctx().request_repaint();
        }
        if roughness_tool_active
            && !editing_overlay
            && !ui.ctx().text_edit_focused()
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::N))
            && let Some(tool) = view.roughness_tool.as_mut()
        {
            tool.arm_add_pointer();
            ui.ctx().request_repaint();
        }
        let command_active = editing_overlay
            || view.dimension.is_some()
            || view.creation.is_some()
            || view_tool_active
            || smart_view_active
            || leader_tool_active
            || roughness_tool_active
            || view.placement.is_some()
            || view.fragment_place.is_some()
            || view.sketch_place.is_some()
            || view.hole_datum_pick.is_some();
        let latest_pointer = ui.input(|input| input.pointer.latest_pos());
        let double_click_pos = (!command_active && response.double_clicked()).then(|| response.interact_pointer_pos().or(latest_pointer)).flatten();
        // Technical requirements are a text block, not a widget: accept egui's double-click
        // anywhere over the sheet (even when another widget consumed the canvas response) and
        // hit-test the actual placed text lines as well as their column rectangles.
        let pointer_double_clicked = ui.input(|input| input.pointer.button_double_clicked(egui::PointerButton::Primary));
        let double_click_tt_pos = (!editing_overlay
            && !leader_tool_active
            && !roughness_tool_active
            && !datum_pick_was_active
            && (response.double_clicked() || pointer_double_clicked))
            .then(|| response.interact_pointer_pos().or_else(|| ui.input(|input| input.pointer.interact_pos())).or(latest_pointer))
            .flatten()
            .filter(|pos| rect.contains(*pos));
        let double_click_tt = double_click_tt_pos.and_then(|pos| self.hit_technical_requirements_at(view, rect, pos));
        let double_click_tb = if double_click_tt.is_none() {
            double_click_pos.and_then(|pos| self.hit_title_block_at(view, rect, pos).map(|idx| (idx, pos)))
        } else {
            None
        };
        let double_click_label = if double_click_tt.is_none() && double_click_tb.is_none() {
            double_click_pos.and_then(|pos| self.hit_label_at(view, rect, pos))
        } else {
            None
        };
        let double_click_break = if double_click_tt.is_none() && double_click_tb.is_none() && double_click_label.is_none() {
            double_click_pos.and_then(|pos| self.hit_break_at(view, rect, pos))
        } else {
            None
        };
        let double_click_annotation =
            if double_click_tt.is_none() && double_click_tb.is_none() && double_click_label.is_none() && double_click_break.is_none() {
                double_click_pos.and_then(|pos| self.hit_annotation_at(view, rect, pos))
            } else {
                None
            };
        if !editing_overlay
            && double_click_tt.is_none()
            && double_click_tb.is_none()
            && double_click_label.is_none()
            && double_click_break.is_none()
            && (!view.canvas.adjusted || !command_active && response.double_clicked())
        {
            view.canvas.fit(size, rect);
        }
        let fit = view.canvas.fit_scale;
        if !editing_overlay {
            view.canvas.navigate(ui, &response, fit / 16.0..=fit * 32.0);
        }
        if let Some(target) = view.focus_target_mm.take() {
            let p = view.canvas.screen(rect, target);
            if !rect.shrink(40.0).contains(p) {
                view.canvas.center_on(target);
            }
        }
        let painter = ui.painter_at(rect);
        let dark_mode = ui.visuals().dark_mode;
        let dark_paper = dark_mode && !view.white_sheet_in_dark_theme;
        painter.rect_filled(rect, 0.0, if dark_mode { DARK_PASTEBOARD_FILL } else { LIGHT_PASTEBOARD_FILL });
        let pointer = (!editing_overlay
            && !datum_pick_was_active
            && view.hole_datum_pick.is_none()
            && response.clicked()
            && (view.dimension.is_some() || view.creation.is_some() || view_tool_active || smart_view_active || !response.double_clicked()))
        .then(|| response.interact_pointer_pos())
        .flatten();
        let initial_selection = view.selected_view;
        let selected_parent = initial_selection.and_then(|(sheet, key)| self.pages.get(sheet)?.views.iter().find(|view| view.key() == key).cloned());
        let placing = view.creation.as_ref().is_some_and(|cmd| cmd.placing(selected_parent));
        let placing_fragment = view.fragment_place.is_some();
        let placing_sketch = view.sketch_place.is_some();
        let mut datum_click_consumed = false;
        if datum_pick_was_active
            && view.hole_datum_pick.is_some()
            && response.clicked()
            && let Some(at) = response.interact_pointer_pos().or(latest_pointer)
            && let Some(page_index) = view.hole_datum_pick
            && let Some(page) = self.pages.get(page_index)
        {
            datum_click_consumed = true;
            let local = view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]);
            let config = page.hole_table_config.clone();
            let anchor = page
                .hole_table_view
                .or_else(|| config.as_ref().map(|config| config.view))
                .and_then(|view_key| page.dimension_views.get(&view_key))
                .and_then(|geometry| geometry.nearest_anchor(local, 12.0));
            if let Some(anchor) = anchor {
                let mut next =
                    config.unwrap_or_else(|| HoleTableConfig { view: page.hole_table_view.unwrap_or(DimensionView::Flat), ..Default::default() });
                next.datum = Some(anchor);
                view.pending_hole_action = Some(HoleAction::SetTable { page_index, table: Some(next), select: false });
                ui.ctx().request_repaint();
            }
        }
        if !editing_overlay
            && !datum_pick_was_active
            && !datum_click_consumed
            && response.clicked()
            && !placing
            && !placing_fragment
            && !placing_sketch
            && !view_tool_active
            && !smart_view_active
        {
            view.selected_view = None;
            view.selected_break = None;
            view.selected_modifier = None;
            view.selected_dimension = None;
            view.selected_leader = None;
            view.selected_requirements = None;
            view.selected_table = None;
            view.selected_bend_callout = None;
            view.selected_hole_callout = None;
            view.selected_tolerance_item = None;
            view.selected_overall_roughness = None;
            view.overall_roughness_drag = None;
            view.highlighted_view_label = None;
            view.selected_edge = None;
            view.section_offset = None;
            view.section_letter = None;
            view.hole_callout_drag = None;
            view.bend_table_editor = None;
            view.hole_table_editor = None;
            view.tolerance_table_editor = None;
            view.hole_datum_pick = None;
            ui.ctx().request_repaint();
        }
        let mut pick = None;
        if let Some(page_index) = double_click_tt {
            if let Some(page) = self.pages.get(page_index) {
                open_requirements_editor(view, page, page_index, Some(rect));
                ui.ctx().request_repaint();
            }
        } else if let Some((page_index, pos)) = double_click_tb
            && let Some(page) = self.pages.get(page_index)
            && let Some(editor) = title_block_editor::TitleBlockEditor::open(page, view.has_project, &mut view.canvas, rect, pos)
        {
            view.inline_note_edit = None;
            view.label_context_menu = None;
            view.title_block_editor = Some(editor);
            ui.ctx().request_repaint();
        } else if let Some(hit) = double_click_label {
            match hit {
                LabelHit::View { page_index, view_key } => {
                    if let Some(page) = self.pages.get(page_index) {
                        open_inline_view_note(view, page, page_index, view_key);
                        ui.ctx().request_repaint();
                    }
                }
                LabelHit::Dimension { page_index, dim_index } => {
                    if let Some(page) = self.pages.get(page_index) {
                        if matches!(page.annotations().get(dim_index), Some(DrawingAnnotation::Leader(_))) {
                            open_leader_editor(view, page, page_index, dim_index);
                        } else {
                            open_dimension_editor(view, page, page_index, dim_index);
                        }
                        ui.ctx().request_repaint();
                    }
                }
                LabelHit::BendCallout { page_index, key } => {
                    if let Some(page) = self.pages.get(page_index) {
                        open_bend_callout_note(view, page, page_index, &key);
                        ui.ctx().request_repaint();
                    }
                }
                LabelHit::HoleCallout { page_index, key } => {
                    if let Some(page) = self.pages.get(page_index) {
                        open_hole_callout_note(view, page, page_index, &key, lang);
                        ui.ctx().request_repaint();
                    }
                }
                LabelHit::BendTable { page_index } => {
                    if view.standalone_host {
                        if view.selection_mode.allows_tables()
                            && let Some(page) = self.pages.get(page_index)
                        {
                            open_bend_table_editor(view, page, page_index);
                            ui.ctx().request_repaint();
                        }
                    } else {
                        pick = Some(DrawingAction::SetBendTableOrigin { sheet_index: page_index, origin: None });
                    }
                }
                LabelHit::HoleTable { page_index } => {
                    if view.standalone_host
                        && view.selection_mode.allows_tables()
                        && let Some(page) = self.pages.get(page_index)
                        && let Some(table_view) = page.hole_table_config.as_ref().map(|config| config.view)
                    {
                        open_hole_table_editor(view, page_index, page.name.clone(), table_view);
                        ui.ctx().request_repaint();
                    }
                }
                LabelHit::ToleranceTable { page_index } => {
                    if view.standalone_host
                        && view.selection_mode.allows_tables()
                        && let Some(page) = self.pages.get(page_index)
                    {
                        open_tolerance_table_editor(view, page, page_index);
                        ui.ctx().request_repaint();
                    }
                }
                LabelHit::GeneralTolerance { page_index } => {
                    if let Some(page) = self.pages.get(page_index) {
                        open_general_tolerance_editor(view, page_index, page.general_tolerance.as_ref());
                        ui.ctx().request_repaint();
                    }
                }
                LabelHit::ToleranceZone { page_index, .. } | LabelHit::ToleranceNote { page_index, .. } => {
                    if let Some(page) = self.pages.get(page_index) {
                        let _ = page;
                        ui.ctx().request_repaint();
                    }
                }
                LabelHit::OverallRoughness { page_index } => {
                    if let Some(page) = self.pages.get(page_index) {
                        open_overall_roughness_editor(view, page, page_index);
                        ui.ctx().request_repaint();
                    }
                }
                LabelHit::TechnicalRequirements { page_index } => {
                    if let Some(page) = self.pages.get(page_index) {
                        open_requirements_editor(view, page, page_index, Some(rect));
                        ui.ctx().request_repaint();
                    }
                }
            }
        } else if let Some((page_index, annotation_index)) = double_click_annotation {
            if let Some(page) = self.pages.get(page_index) {
                match page.annotations().get(annotation_index) {
                    Some(DrawingAnnotation::Leader(_)) => {
                        open_leader_editor(view, page, page_index, annotation_index);
                        ui.ctx().request_repaint();
                    }
                    Some(DrawingAnnotation::Roughness(_)) => {
                        open_roughness_editor(view, page, page_index, annotation_index);
                        ui.ctx().request_repaint();
                    }
                    _ => {}
                }
            }
        } else if let Some((page_index, view_key, axis, start, end)) = double_click_break {
            if view.selected_view != Some((page_index, view_key)) {
                view.section_offset = None;
                view.section_letter = None;
                view.selected_modifier = None;
                view.selected_dimension = None;
                view.highlighted_view_label = None;
                view.selected_edge = None;
            }
            view.selected_view = Some((page_index, view_key));
            view.selected_bend_callout = None;
            view.selected_hole_callout = None;
            view.selected_break = Some((page_index, view_key, axis, start, end));
            pick = Some(DrawingAction::EditPartBreak { page_index, view: view_key, axis, start, end });
            ui.ctx().request_repaint();
        }
        if !command_active
            && !datum_pick_was_active
            && response.secondary_clicked()
            && let Some(pos) = response.interact_pointer_pos().or(latest_pointer)
        {
            view.label_context_menu = self.hit_label_at(view, rect, pos).map(|hit| (hit, pos));
        }
        let hover = response.hover_pos();
        if view.hole_datum_pick.is_some() && hover.is_some_and(|pos| rect.contains(pos)) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        }
        let text_focused = ui.ctx().text_edit_focused();
        let view_tool_double_clicked = view_tool_active && response.double_clicked();
        let pending_tab = std::mem::take(&mut view.pending_view_tool_tab);
        let pending_enter = std::mem::take(&mut view.pending_view_tool_enter);
        let (view_tool_tab, view_tool_enter) = match view.view_tool.as_ref() {
            Some(tool) if !text_focused && view.selected_view.is_some() => ui.input_mut(|i| {
                let tab = pending_tab || (tool.wants_tab() && i.consume_key(egui::Modifiers::NONE, egui::Key::Tab));
                let enter = pending_enter || (tool.wants_enter() && i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
                (tab, enter)
            }),
            _ => (false, false),
        };
        let pending_sv_tab = std::mem::take(&mut view.pending_smart_view_tab);
        let pending_sv_space = std::mem::take(&mut view.pending_smart_view_space);
        let pending_sv_enter = std::mem::take(&mut view.pending_smart_view_enter);
        let (smart_view_tab, smart_view_space, smart_view_enter) = if smart_view_active && !text_focused {
            ui.input_mut(|i| {
                let tab = pending_sv_tab || i.consume_key(egui::Modifiers::NONE, egui::Key::Tab);
                let space = pending_sv_space || i.consume_key(egui::Modifiers::NONE, egui::Key::Space);
                let enter = pending_sv_enter || i.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
                (tab, space, enter)
            })
        } else {
            (false, false, false)
        };
        let drag_enabled = !editing_overlay
            && view.title_block_editor.is_none()
            && view.requirements_editor.is_none()
            && view.leader_tool.is_none()
            && view.roughness_tool.is_none()
            && view.creation.is_none()
            && view.dimension.is_none()
            && view.placement.is_none()
            && !view_tool_active
            && !smart_view_active
            && !placing_fragment
            && !placing_sketch
            && view.hole_datum_pick.is_none();
        if !drag_enabled {
            view.detail_shelf_drag = None;
            view.view_callout_drag = None;
            view.table_drag = None;
            view.bend_callout_drag = None;
            view.hole_callout_drag = None;
            view.flat_drag = None;
            view.break_drag = None;
        }
        let press_origin = ui.input(|input| input.pointer.press_origin());
        let (ctrl, shift) = ui.input(|input| (input.modifiers.ctrl, input.modifiers.shift));
        if drag_enabled
            && response.drag_started_by(egui::PointerButton::Primary)
            && let Some(origin) = press_origin
        {
            for (index, page) in self.pages.iter().enumerate() {
                let point = |[x, y]: [f64; 2]| view.canvas.screen(rect, [x + page.sheet.origin_x_mm, y]);
                let paper = Rect::from_two_pos(point([0.0, 0.0]), point(page.sheet.size_mm));
                if !page_area(rect, paper).contains(origin) {
                    continue;
                }
                if let Some((selected_page, view_key)) = initial_selection
                    && selected_page == index
                {
                    let start_paper = view.canvas.local(rect, origin, [page.sheet.origin_x_mm, 0.0]);
                    if let Some(arrow) = page.view_arrow(view_key)
                        && point(arrow.tail).distance(origin) <= DETAIL_SHELF_HANDLE_HIT_PX
                    {
                        let base_offset = page.views.iter().find(|v| v.key() == view_key).and_then(|v| v.arrow_offset).unwrap_or([0.0, 0.0]);
                        view.view_callout_drag = Some(ViewCalloutDrag {
                            page: index,
                            view: view_key,
                            kind: ViewCalloutKind::Arrow,
                            start_paper,
                            base_offset,
                            delta: [0.0, 0.0],
                        });
                        view.move_drag = None;
                        view.dimension_drag = None;
                        view.detail_shelf_drag = None;
                        break;
                    }
                    if let Some(label) = page.view_label(view_key)
                        && (point(view_label_handle_mm(label)).distance(origin) <= DETAIL_SHELF_HANDLE_HIT_PX
                            || view_label_screen_rect(label, &point).expand(2.0).contains(origin))
                    {
                        let base_offset = page.views.iter().find(|v| v.key() == view_key).and_then(|v| v.label_offset).unwrap_or([0.0, 0.0]);
                        view.view_callout_drag = Some(ViewCalloutDrag {
                            page: index,
                            view: view_key,
                            kind: ViewCalloutKind::Label,
                            start_paper,
                            base_offset,
                            delta: [0.0, 0.0],
                        });
                        view.move_drag = None;
                        view.dimension_drag = None;
                        view.detail_shelf_drag = None;
                        break;
                    }
                    if let Some(callout) = page.detail_callout(view_key)
                        && point(callout.knee).distance(origin) <= DETAIL_SHELF_HANDLE_HIT_PX
                    {
                        let offset = [callout.knee[0] - callout.center[0], callout.knee[1] - callout.center[1]];
                        view.detail_shelf_drag =
                            Some(DetailShelfDrag { page: index, view: view_key, center: callout.center, radius_mm: callout.radius_mm, offset });
                        view.move_drag = None;
                        view.dimension_drag = None;
                        view.view_callout_drag = None;
                        break;
                    }
                }
                let local = view.canvas.local(rect, origin, [page.sheet.origin_x_mm, 0.0]);
                if matches!(roughness::roughness_hit(page, local), Some(roughness::RoughnessHit::Overall)) && view.selection_mode.allows_roughness() {
                    let selected = view.selected_overall_roughness == Some(index);
                    if !selected {
                        view.selected_view = None;
                        view.selected_break = None;
                        view.selected_modifier = None;
                        view.selected_edge = None;
                        view.highlighted_view_label = None;
                        view.selected_dimension = None;
                        view.selected_leader = None;
                        view.selected_requirements = None;
                        view.selected_table = None;
                        view.selected_bend_callout = None;
                        view.selected_hole_callout = None;
                        view.selected_overall_roughness = Some(index);
                        view.move_drag = None;
                        view.dimension_drag = None;
                        view.overall_roughness_drag = None;
                        ui.ctx().request_repaint();
                        break;
                    }
                    if let Some(page) = self.pages.get(index)
                        && let Some(placement) = page.overall_roughness_placement
                    {
                        view.overall_roughness_drag =
                            Some(OverallRoughnessDrag { page: index, start: local, base_placement: placement, delta: [0.0, 0.0] });
                        view.move_drag = None;
                        view.dimension_drag = None;
                        view.flat_drag = None;
                        view.break_drag = None;
                        view.table_drag = None;
                        view.bend_callout_drag = None;
                        view.hole_callout_drag = None;
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                        break;
                    }
                }
                if let Some(hit) = dimension_hit(page, local, &point, view.canvas.scale as f32) {
                    let annotation_kind = page.annotations().get(hit.annotation);
                    let is_leader = matches!(annotation_kind, Some(DrawingAnnotation::Leader(_)));
                    let is_roughness = matches!(annotation_kind, Some(DrawingAnnotation::Roughness(_)));
                    let allowed = if is_leader {
                        view.selection_mode.allows_leaders()
                    } else if is_roughness {
                        view.selection_mode.allows_roughness()
                    } else {
                        view.selection_mode.allows_dimensions()
                    };
                    if allowed {
                        let selected = if is_leader {
                            view.selected_leader == Some((index, hit.annotation))
                        } else {
                            view.selected_dimension == Some((index, hit.annotation))
                        };
                        if !selected {
                            // A drag on an unselected annotation selects it only; moving starts
                            // on a later drag once the element is visibly highlighted.
                            view.selected_view = None;
                            view.selected_break = None;
                            view.selected_modifier = None;
                            view.selected_edge = None;
                            view.highlighted_view_label = None;
                            view.selected_requirements = None;
                            view.selected_table = None;
                            view.selected_bend_callout = None;
                            view.selected_hole_callout = None;
                            view.selected_overall_roughness = None;
                            if is_leader {
                                view.selected_dimension = None;
                                view.selected_leader = Some((index, hit.annotation));
                            } else {
                                view.selected_leader = None;
                                view.selected_dimension = Some((index, hit.annotation));
                            }
                            view.section_offset = None;
                            view.section_letter = None;
                            view.move_drag = None;
                            view.flat_drag = None;
                            view.dimension_drag = None;
                            view.detail_shelf_drag = None;
                            view.view_callout_drag = None;
                            view.break_drag = None;
                            view.table_drag = None;
                            view.bend_callout_drag = None;
                            view.hole_callout_drag = None;
                            ui.ctx().request_repaint();
                            break;
                        }
                        let original = page.annotations()[hit.annotation].clone();
                        let frame = page.dimension_line_frame(&original);
                        let initial_offset = frame.and_then(|(mid, along)| {
                            let text = page.sheet.texts.get(hit.text)?;
                            let (sin, cos) = libm::sincos(text.style.angle_deg.to_radians());
                            let centre = [text.anchor[0] + cos * text.width_mm / 2.0, text.anchor[1] + sin * text.width_mm / 2.0];
                            Some((centre[0] - mid[0]) * along[0] + (centre[1] - mid[1]) * along[1])
                        });
                        let number_placement = original.number_placement().unwrap_or_default();
                        let rotation = page.dimension_views.get(&original.view()).and_then(|geometry| geometry.curve_rotation(&original));
                        let rotation_last_angle = rotation.map(|rotation| libm::atan2(local[1] - rotation.center[1], local[0] - rotation.center[0]));
                        view.dimension_drag = Some(DimensionDrag {
                            page: index,
                            annotation: hit.annotation,
                            original,
                            start: local,
                            delta: [0.0, 0.0],
                            along: frame.map(|(_, along)| along),
                            initial_offset,
                            shift,
                            number_placement,
                            rotation,
                            rotation_angle: 0.0,
                            rotation_last_angle,
                        });
                        view.move_drag = None;
                        view.flat_drag = None;
                        view.break_drag = None;
                        view.bend_callout_drag = None;
                        view.hole_callout_drag = None;
                        view.selected_overall_roughness = None;
                        break;
                    }
                }
                if let Some(callout) = bend_callout_hit(page, origin, &point)
                    && view.selection_mode.allows_leaders()
                {
                    let selected = view.selected_bend_callout.as_ref().is_some_and(|(page, key)| *page == index && *key == callout.key);
                    if !selected {
                        // Like annotations, the first drag on an unselected callout only selects it.
                        view.selected_view = None;
                        view.selected_break = None;
                        view.selected_modifier = None;
                        view.selected_dimension = None;
                        view.selected_leader = None;
                        view.selected_requirements = None;
                        view.selected_table = None;
                        view.selected_edge = None;
                        view.highlighted_view_label = None;
                        view.selected_bend_callout = Some((index, callout.key.clone()));
                        view.selected_hole_callout = None;
                        view.section_offset = None;
                        view.section_letter = None;
                        view.move_drag = None;
                        view.flat_drag = None;
                        view.dimension_drag = None;
                        view.break_drag = None;
                        view.table_drag = None;
                        view.detail_shelf_drag = None;
                        view.view_callout_drag = None;
                        view.bend_callout_drag = None;
                        view.hole_callout_drag = None;
                        ui.ctx().request_repaint();
                        break;
                    }
                    view.selected_hole_callout = None;
                    view.bend_callout_drag = Some(BendCalloutDrag {
                        page: index,
                        key: callout.key.clone(),
                        callout: callout.clone(),
                        start_paper: local,
                        delta: [0.0, 0.0],
                    });
                    view.move_drag = None;
                    view.flat_drag = None;
                    view.dimension_drag = None;
                    view.break_drag = None;
                    view.table_drag = None;
                    view.detail_shelf_drag = None;
                    view.view_callout_drag = None;
                    break;
                }
                if let Some(callout) = hole_callout_hit(page, origin, &point)
                    && view.selection_mode.allows_leaders()
                {
                    let selected = view.selected_hole_callout.as_ref().is_some_and(|(page, key)| *page == index && *key == callout.key);
                    if !selected {
                        // Like other annotations, the first drag on an unselected callout only selects it.
                        view.selected_view = None;
                        view.selected_break = None;
                        view.selected_modifier = None;
                        view.selected_dimension = None;
                        view.selected_leader = None;
                        view.selected_requirements = None;
                        view.selected_table = None;
                        view.selected_bend_callout = None;
                        view.selected_edge = None;
                        view.highlighted_view_label = None;
                        view.section_offset = None;
                        view.section_letter = None;
                        view.selected_hole_callout = Some((index, callout.key.clone()));
                        view.move_drag = None;
                        view.flat_drag = None;
                        view.dimension_drag = None;
                        view.break_drag = None;
                        view.table_drag = None;
                        view.detail_shelf_drag = None;
                        view.view_callout_drag = None;
                        view.bend_callout_drag = None;
                        view.hole_callout_drag = None;
                        ui.ctx().request_repaint();
                        break;
                    }
                    view.hole_callout_drag = Some(HoleCalloutDrag {
                        page: index,
                        key: callout.key.clone(),
                        callout: callout.clone(),
                        start_paper: local,
                        delta: [0.0, 0.0],
                    });
                    view.move_drag = None;
                    view.flat_drag = None;
                    view.dimension_drag = None;
                    view.break_drag = None;
                    view.table_drag = None;
                    view.detail_shelf_drag = None;
                    view.view_callout_drag = None;
                    view.bend_callout_drag = None;
                    break;
                }
                if view.selection_mode.allows_tables()
                    && let Some(bt) = page.bend_table_rect
                    && paper_rect_screen(bt, point).contains(origin)
                {
                    view.selected_view = None;
                    view.selected_break = None;
                    view.selected_modifier = None;
                    view.selected_dimension = None;
                    view.selected_leader = None;
                    view.selected_requirements = None;
                    view.selected_bend_callout = None;
                    view.selected_hole_callout = None;
                    view.selected_edge = None;
                    view.highlighted_view_label = None;
                    view.section_offset = None;
                    view.section_letter = None;
                    view.selected_table = Some((index, TABLE_INDEX_BEND));
                    view.selected_tolerance_item = None;
                    view.bend_table_editor = None;
                    view.hole_table_editor = None;
                    view.tolerance_table_editor = None;
                    view.hole_datum_pick = None;
                    view.table_drag = Some(TableDrag {
                        kind: TableDragKind::Bend,
                        page: index,
                        origin: [bt[0], bt[1]],
                        size: [bt[2], bt[3]],
                        frame: page.sheet.frame,
                        start: local,
                        delta: [0.0, 0.0],
                    });
                    view.move_drag = None;
                    view.flat_drag = None;
                    view.dimension_drag = None;
                    view.detail_shelf_drag = None;
                    view.view_callout_drag = None;
                    view.bend_callout_drag = None;
                    view.hole_callout_drag = None;
                    break;
                }
                if view.selection_mode.allows_tables()
                    && let Some(ht) = page.hole_table_rect
                    && paper_rect_screen(ht, point).contains(origin)
                {
                    view.selected_view = None;
                    view.selected_break = None;
                    view.selected_modifier = None;
                    view.selected_dimension = None;
                    view.selected_leader = None;
                    view.selected_requirements = None;
                    view.selected_bend_callout = None;
                    view.selected_hole_callout = None;
                    view.selected_edge = None;
                    view.highlighted_view_label = None;
                    view.section_offset = None;
                    view.section_letter = None;
                    view.selected_table = Some((index, TABLE_INDEX_HOLE));
                    view.selected_tolerance_item = None;
                    view.bend_table_editor = None;
                    view.hole_table_editor = None;
                    view.tolerance_table_editor = None;
                    view.hole_datum_pick = None;
                    view.table_drag = Some(TableDrag {
                        kind: TableDragKind::Hole,
                        page: index,
                        origin: [ht[0], ht[1]],
                        size: [ht[2], ht[3]],
                        frame: page.sheet.frame,
                        start: local,
                        delta: [0.0, 0.0],
                    });
                    view.move_drag = None;
                    view.flat_drag = None;
                    view.dimension_drag = None;
                    view.detail_shelf_drag = None;
                    view.view_callout_drag = None;
                    view.bend_callout_drag = None;
                    view.hole_callout_drag = None;
                    break;
                }
                if view.selection_mode.allows_tables()
                    && let Some(tt) = page.tolerance_table_rect
                    && paper_rect_screen(tt, point).contains(origin)
                {
                    view.selected_view = None;
                    view.selected_break = None;
                    view.selected_modifier = None;
                    view.selected_dimension = None;
                    view.selected_leader = None;
                    view.selected_requirements = None;
                    view.selected_bend_callout = None;
                    view.selected_hole_callout = None;
                    view.selected_tolerance_item = None;
                    view.selected_edge = None;
                    view.highlighted_view_label = None;
                    view.section_offset = None;
                    view.section_letter = None;
                    view.selected_table = Some((index, TABLE_INDEX_TOLERANCE));
                    view.bend_table_editor = None;
                    view.hole_table_editor = None;
                    view.tolerance_table_editor = None;
                    view.hole_datum_pick = None;
                    view.table_drag = Some(TableDrag {
                        kind: TableDragKind::Tolerance,
                        page: index,
                        origin: [tt[0], tt[1]],
                        size: [tt[2], tt[3]],
                        frame: page.sheet.frame,
                        start: local,
                        delta: [0.0, 0.0],
                    });
                    view.move_drag = None;
                    view.flat_drag = None;
                    view.dimension_drag = None;
                    view.detail_shelf_drag = None;
                    view.view_callout_drag = None;
                    view.bend_callout_drag = None;
                    view.hole_callout_drag = None;
                    break;
                }
                if let Some((view_key, axis, start_model, end_model, br_rect)) = hit_break_on_page(page, origin, point) {
                    let bounds = view_tools::view_bounds_for_break(page, view_key);
                    let scale = bounds.map_or(1.0, |(lo, hi)| view_tools::view_scale_for_break(page, view_key, lo, hi));
                    if view.selected_view != Some((index, view_key)) {
                        view.section_offset = None;
                        view.section_letter = None;
                        view.selected_modifier = None;
                        view.selected_dimension = None;
                        view.highlighted_view_label = None;
                    }
                    view.selected_view = Some((index, view_key));
                    view.selected_bend_callout = None;
                    view.selected_hole_callout = None;
                    view.selected_break = Some((index, view_key, axis, start_model, end_model));
                    view.selected_edge = None;
                    view.move_drag = None;
                    view.flat_drag = None;
                    view.dimension_drag = None;
                    view.table_drag = None;
                    view.detail_shelf_drag = None;
                    view.view_callout_drag = None;
                    view.bend_callout_drag = None;
                    view.hole_callout_drag = None;
                    let mode = if shift { BreakDragMode::Both } else { break_drag_edge(axis, br_rect, local) };
                    view.break_drag = Some(BreakDrag {
                        page: index,
                        view: view_key,
                        axis,
                        mode,
                        start_model,
                        end_model,
                        rect: br_rect,
                        start_paper: local,
                        delta_paper: [0.0, 0.0],
                        scale,
                    });
                    break;
                }
                let under = |v: &mcadr_model::drawing::DrawingView| view_rect(page, v, point).is_some_and(|rect| rect.expand(3.).contains(origin));
                let selected = initial_selection
                    .filter(|(sheet, _)| *sheet == index)
                    .map(|(_, key)| key)
                    .filter(|key| page.views.iter().any(|v| v.key() == *key && under(v)));
                let key = selected.or_else(|| pick_view_at(page, origin, point));
                if let Some(key) = key {
                    let axes = page.views.iter().find(|candidate| candidate.key() == key).map_or_else(BTreeSet::new, |view| linked_axes(page, view));
                    if view.selected_view != Some((index, key)) {
                        view.section_offset = None;
                        view.section_letter = None;
                        view.selected_modifier = None;
                    }
                    view.selected_view = Some((index, key));
                    view.selected_dimension = None;
                    view.selected_leader = None;
                    view.selected_requirements = None;
                    view.selected_table = None;
                    view.selected_bend_callout = None;
                    view.selected_hole_callout = None;
                    view.selected_break = None;
                    view.selected_edge = None;
                    view.flat_drag = None;
                    view.break_drag = None;
                    view.bend_callout_drag = None;
                    view.hole_callout_drag = None;
                    view.move_drag = Some(ViewMove {
                        page: index,
                        selected: key,
                        family: linked_family(page, key),
                        start: view.canvas.local(rect, origin, [page.sheet.origin_x_mm, 0.0]),
                        delta: [0.0, 0.0],
                        all: ctrl,
                        axes,
                    });
                } else if let Some(flat_rect_mm) = page.flat_rect()
                    && let Some(flat_origin) = page.flat_origin()
                    && paper_rect_screen(flat_rect_mm, point).expand(3.).contains(origin)
                {
                    if view.selected_view != Some((index, DimensionView::Flat)) {
                        view.section_offset = None;
                        view.section_letter = None;
                        view.selected_modifier = None;
                        view.selected_dimension = None;
                        view.highlighted_view_label = None;
                    }
                    view.selected_view = Some((index, DimensionView::Flat));
                    view.selected_dimension = None;
                    view.selected_leader = None;
                    view.selected_requirements = None;
                    view.selected_table = None;
                    view.selected_bend_callout = None;
                    view.selected_hole_callout = None;
                    view.selected_break = None;
                    view.selected_edge = None;
                    view.move_drag = None;
                    view.dimension_drag = None;
                    view.table_drag = None;
                    view.detail_shelf_drag = None;
                    view.view_callout_drag = None;
                    view.break_drag = None;
                    view.bend_callout_drag = None;
                    view.hole_callout_drag = None;
                    view.flat_drag = Some(FlatDrag {
                        page: index,
                        origin: flat_origin,
                        rect: flat_rect_mm,
                        frame: page.sheet.frame,
                        start: local,
                        delta: [0.0, 0.0],
                    });
                }
                break;
            }
        }
        if view.view_callout_drag.is_some() && response.dragged_by(egui::PointerButton::Primary) {
            let page_index = view.view_callout_drag.as_ref().map(|drag| drag.page);
            if let (Some(at), Some(page_index)) = (latest_pointer, page_index) {
                let local = self.pages.get(page_index).map(|page| view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]));
                if let (Some(local), Some(drag)) = (local, &mut view.view_callout_drag) {
                    drag.delta = [local[0] - drag.start_paper[0], local[1] - drag.start_paper[1]];
                }
            }
        }
        if response.drag_stopped_by(egui::PointerButton::Primary)
            && let Some(mut drag) = view.view_callout_drag.take()
            && let Some(page) = self.pages.get(drag.page)
        {
            if let Some(at) = latest_pointer {
                let local = view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]);
                drag.delta = [local[0] - drag.start_paper[0], local[1] - drag.start_paper[1]];
            }
            if let Some(model_view) = page.views.iter().find(|v| v.key() == drag.view) {
                let next_offset = [drag.base_offset[0] + drag.delta[0], drag.base_offset[1] + drag.delta[1]];
                let (label_offset, arrow_offset) = match drag.kind {
                    ViewCalloutKind::Label => (Some(next_offset), model_view.arrow_offset),
                    ViewCalloutKind::Arrow => (model_view.label_offset, Some(next_offset)),
                };
                pick = Some(DrawingAction::ViewTool(
                    page,
                    view_tools::ToolCommit::SetViewCallout {
                        sheet: 0,
                        view: drag.view,
                        label_note: model_view.label_note.clone(),
                        label_offset,
                        arrow_offset,
                    },
                ));
            }
        }
        if view.detail_shelf_drag.is_some() && response.dragged_by(egui::PointerButton::Primary) {
            let page_index = view.detail_shelf_drag.as_ref().map(|drag| drag.page);
            if let (Some(at), Some(page_index)) = (latest_pointer, page_index) {
                let local = self.pages.get(page_index).map(|page| view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]));
                if let (Some(local), Some(drag)) = (local, &mut view.detail_shelf_drag) {
                    let raw = [local[0] - drag.center[0], local[1] - drag.center[1]];
                    drag.offset = mcadr_model::drawing::detail_callout_leader(drag.center, drag.radius_mm, raw).2;
                }
            }
        }
        if response.drag_stopped_by(egui::PointerButton::Primary)
            && let Some(mut drag) = view.detail_shelf_drag.take()
            && let Some(page) = self.pages.get(drag.page)
        {
            if let Some(at) = latest_pointer {
                let local = view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]);
                let raw = [local[0] - drag.center[0], local[1] - drag.center[1]];
                drag.offset = mcadr_model::drawing::detail_callout_leader(drag.center, drag.radius_mm, raw).2;
            }
            if let Some(mut detail) = page.views.iter().find(|v| v.key() == drag.view).and_then(|v| v.detail.clone()) {
                detail.shelf_offset = Some(drag.offset);
                pick = Some(DrawingAction::ViewTool(
                    page,
                    view_tools::ToolCommit::SetDetail { sheet: 0, view: drag.view, detail: Some(detail), scale: None },
                ));
            }
        }
        if view.table_drag.is_some() && response.dragged_by(egui::PointerButton::Primary) {
            let page_index = view.table_drag.as_ref().map(|drag| drag.page);
            if let (Some(at), Some(page_index)) = (latest_pointer, page_index) {
                let local = self.pages.get(page_index).map(|page| view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]));
                if let (Some(local), Some(drag)) = (local, &mut view.table_drag) {
                    drag.delta = [local[0] - drag.start[0], local[1] - drag.start[1]];
                }
            }
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        }
        if response.drag_stopped_by(egui::PointerButton::Primary)
            && let Some(mut drag) = view.table_drag.take()
        {
            if let (Some(at), Some(page)) = (latest_pointer, self.pages.get(drag.page)) {
                let local = view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]);
                drag.delta = [local[0] - drag.start[0], local[1] - drag.start[1]];
            }
            if libm::hypot(drag.delta[0], drag.delta[1]) > 0.1 {
                let origin = Some(drag.clamped_origin());
                match drag.kind {
                    TableDragKind::Bend => pick = Some(DrawingAction::SetBendTableOrigin { sheet_index: drag.page, origin }),
                    TableDragKind::Hole => view.pending_hole_action = Some(HoleAction::SetOrigin { page_index: drag.page, origin }),
                    TableDragKind::Tolerance => pick = Some(DrawingAction::SetToleranceTableOrigin { sheet_index: drag.page, origin }),
                }
            }
        }
        if let Some(drag) = view.overall_roughness_drag.as_mut()
            && response.dragged_by(egui::PointerButton::Primary)
            && let Some(at) = latest_pointer
            && let Some(page) = self.pages.get(drag.page)
        {
            let local = view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]);
            drag.delta = [local[0] - drag.start[0], local[1] - drag.start[1]];
        }
        if response.drag_stopped_by(egui::PointerButton::Primary)
            && let Some(mut drag) = view.overall_roughness_drag.take()
        {
            if let (Some(at), Some(page)) = (latest_pointer, self.pages.get(drag.page)) {
                let local = view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]);
                drag.delta = [local[0] - drag.start[0], local[1] - drag.start[1]];
            }
            if libm::hypot(drag.delta[0], drag.delta[1]) > 0.1
                && let Some(page) = self.pages.get(drag.page)
                && let Some(overall) = page.overall_roughness.clone()
            {
                let mut next = overall;
                next.placement = Some([drag.base_placement[0] + drag.delta[0], drag.base_placement[1] + drag.delta[1]]);
                pick = Some(DrawingAction::SetOverallRoughness(page, Some(next)));
            }
        }
        if view.bend_callout_drag.is_some() && response.dragged_by(egui::PointerButton::Primary) {
            let page_index = view.bend_callout_drag.as_ref().map(|drag| drag.page);
            if let (Some(at), Some(page_index)) = (latest_pointer, page_index) {
                let local = self.pages.get(page_index).map(|page| view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]));
                if let (Some(local), Some(drag)) = (local, &mut view.bend_callout_drag) {
                    drag.delta = [local[0] - drag.start_paper[0], local[1] - drag.start_paper[1]];
                }
            }
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        }
        if response.drag_stopped_by(egui::PointerButton::Primary)
            && let Some(mut drag) = view.bend_callout_drag.take()
        {
            if let (Some(at), Some(page)) = (latest_pointer, self.pages.get(drag.page)) {
                let local = view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]);
                drag.delta = [local[0] - drag.start_paper[0], local[1] - drag.start_paper[1]];
            }
            if libm::hypot(drag.delta[0], drag.delta[1]) > 0.1 {
                let placement = drag.placement();
                view.pending_bend_callout_action =
                    Some(BendCalloutAction::Placement { page_index: drag.page, key: drag.key, placement: Some(placement) });
            }
        }
        if view.hole_callout_drag.is_some() && response.dragged_by(egui::PointerButton::Primary) {
            let page_index = view.hole_callout_drag.as_ref().map(|drag| drag.page);
            if let (Some(at), Some(page_index)) = (latest_pointer, page_index) {
                let local = self.pages.get(page_index).map(|page| view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]));
                if let (Some(local), Some(drag)) = (local, &mut view.hole_callout_drag) {
                    drag.delta = [local[0] - drag.start_paper[0], local[1] - drag.start_paper[1]];
                }
            }
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        }
        if response.drag_stopped_by(egui::PointerButton::Primary)
            && let Some(mut drag) = view.hole_callout_drag.take()
        {
            if let (Some(at), Some(page)) = (latest_pointer, self.pages.get(drag.page)) {
                let local = view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]);
                drag.delta = [local[0] - drag.start_paper[0], local[1] - drag.start_paper[1]];
            }
            if libm::hypot(drag.delta[0], drag.delta[1]) > 0.1 {
                let placement = drag.placement();
                view.pending_hole_callout_action =
                    Some(HoleCalloutAction::Placement { page_index: drag.page, key: drag.key, placement: Some(placement) });
            }
        }
        if view.flat_drag.is_some() && response.dragged_by(egui::PointerButton::Primary) {
            let page_index = view.flat_drag.as_ref().map(|drag| drag.page);
            if let (Some(at), Some(page_index)) = (latest_pointer, page_index) {
                let local = self.pages.get(page_index).map(|page| view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]));
                if let (Some(local), Some(drag)) = (local, &mut view.flat_drag) {
                    drag.delta = [local[0] - drag.start[0], local[1] - drag.start[1]];
                }
            }
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        }
        if response.drag_stopped_by(egui::PointerButton::Primary)
            && let Some(mut drag) = view.flat_drag.take()
        {
            if let (Some(at), Some(page)) = (latest_pointer, self.pages.get(drag.page)) {
                let local = view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]);
                drag.delta = [local[0] - drag.start[0], local[1] - drag.start[1]];
            }
            let delta = drag.clamped_delta();
            if libm::hypot(delta[0], delta[1]) > 0.1 {
                pick = Some(DrawingAction::MoveFlat { sheet_index: drag.page, origin: [drag.origin[0] + delta[0], drag.origin[1] + delta[1]] });
            }
        }
        if view.break_drag.is_some() && response.dragged_by(egui::PointerButton::Primary) {
            let page_index = view.break_drag.as_ref().map(|drag| drag.page);
            if let (Some(at), Some(page_index)) = (latest_pointer, page_index) {
                let local = self.pages.get(page_index).map(|page| view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]));
                if let (Some(local), Some(drag)) = (local, &mut view.break_drag) {
                    drag.delta_paper = [local[0] - drag.start_paper[0], local[1] - drag.start_paper[1]];
                }
            }
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        }
        if response.drag_stopped_by(egui::PointerButton::Primary)
            && let Some(mut drag) = view.break_drag.take()
        {
            if let (Some(at), Some(page)) = (latest_pointer, self.pages.get(drag.page)) {
                let local = view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]);
                drag.delta_paper = [local[0] - drag.start_paper[0], local[1] - drag.start_paper[1]];
            }
            let axis_delta_paper = match drag.axis {
                BreakAxis::Horizontal => drag.delta_paper[0],
                BreakAxis::Vertical => drag.delta_paper[1],
            };
            if axis_delta_paper.abs() > 0.5 {
                pick = Some(DrawingAction::ShiftPartBreak {
                    sheet_index: drag.page,
                    view: drag.view,
                    axis: drag.axis,
                    old_start: drag.start_model,
                    old_end: drag.end_model,
                    delta_model: axis_delta_paper * drag.scale,
                    mode: drag.mode,
                });
            }
        }
        if view.dimension_drag.is_some() && response.dragged_by(egui::PointerButton::Primary) {
            let page_index = view.dimension_drag.as_ref().map(|drag| drag.page);
            if let (Some(at), Some(page_index)) = (latest_pointer, page_index) {
                let local = self.pages.get(page_index).map(|page| view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]));
                if let (Some(local), Some(drag)) = (local, &mut view.dimension_drag) {
                    drag.delta = [local[0] - drag.start[0], local[1] - drag.start[1]];
                    drag.update_rotation(local, shift);
                }
            }
        }
        if response.drag_stopped_by(egui::PointerButton::Primary)
            && let Some(mut drag) = view.dimension_drag.take()
        {
            if let (Some(at), Some(page)) = (latest_pointer, self.pages.get(drag.page)) {
                let local = view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]);
                drag.delta = [local[0] - drag.start[0], local[1] - drag.start[1]];
                drag.update_rotation(local, shift);
            }
            if drag.delta != [0.0, 0.0] {
                let candidate = drag.candidate();
                let changed = candidate.placement() != drag.original.placement()
                    || candidate.label_offset() != drag.original.label_offset()
                    || candidate.number_placement() != drag.original.number_placement()
                    || candidate.curve_fraction() != drag.original.curve_fraction();
                if changed
                    && let Some(page) = self.pages.get(drag.page)
                    && let Some(overlay) = page.preview_replacement(drag.annotation, &candidate, &self.fonts)
                    && overlay.can_place(page)
                {
                    pick = Some(DrawingAction::MoveDimension(page, drag.original, candidate));
                }
            }
        }
        if view.move_drag.is_some() && response.dragged_by(egui::PointerButton::Primary) {
            let page_index = view.move_drag.as_ref().map(|drag| drag.page);
            if let (Some(at), Some(page_index)) = (latest_pointer, page_index) {
                let local = self.pages.get(page_index).map(|page| view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]));
                if let (Some(local), Some(drag)) = (local, &mut view.move_drag) {
                    let raw = [local[0] - drag.start[0], local[1] - drag.start[1]];
                    drag.delta = constrained_delta(raw, &drag.axes, shift);
                    drag.all = ctrl;
                }
            }
        }
        if response.drag_stopped_by(egui::PointerButton::Primary)
            && let Some(mut drag) = view.move_drag.take()
        {
            if let (Some(at), Some(page)) = (latest_pointer, self.pages.get(drag.page)) {
                let local = view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]);
                drag.delta = [local[0] - drag.start[0], local[1] - drag.start[1]];
            }
            drag.delta = constrained_delta(drag.delta, &drag.axes, shift);
            drag.all = ctrl;
            let keys = drag.keys();
            if drag.delta != [0.0, 0.0]
                && let Some(page) = self.pages.get(drag.page)
                && moved_views_fit(page, &keys, drag.delta)
            {
                let detach = detached_for_move(page, drag.selected, drag.delta, drag.all);
                pick = Some(DrawingAction::Move(page, moved_views(page, &keys, drag.delta, &detach)));
            }
        }
        for (index, page) in self.pages.iter().enumerate() {
            let point = |[x, y]: [f64; 2]| view.canvas.screen(rect, [x + page.sheet.origin_x_mm, y]);
            let paper = Rect::from_two_pos(point([0.0, 0.0]), point(page.sheet.size_mm));
            let area = page_area(rect, paper);
            if !painter.clip_rect().intersects(area) {
                continue;
            }
            let pixel = ui.pixels_per_point().recip();
            let (paper_fill, paper_stroke) =
                if dark_paper { (DARK_PAPER_FILL, DARK_PAPER_STROKE) } else { (Color32::WHITE, Color32::from_gray(128)) };
            painter.rect(paper, 0.0, paper_fill, Stroke::new(pixel, paper_stroke), egui::StrokeKind::Inside);
            if self.pages.len() > 1 && view.active_sheet == Some(index) {
                painter.rect_stroke(paper.expand(2.0 * pixel), 0.0, Stroke::new(2.0 * pixel, SELECTED), egui::StrokeKind::Outside);
            }
            let painter = painter.with_clip_rect(area);
            let pointer = pointer.filter(|&at| area.contains(at));
            let scale = view.canvas.scale as f32;
            let select_pointer = pointer.filter(|_| {
                view.dimension.is_none()
                    && view.placement.is_none()
                    && !placing
                    && !placing_fragment
                    && !smart_view_active
                    && view.leader_tool.is_none()
                    && view.roughness_tool.is_none()
                    && (!view_tool_active || view.selected_view.is_none())
            });
            if placing_fragment
                && response.clicked()
                && let Some(at) = response.interact_pointer_pos().filter(|&at| paper.contains(at))
            {
                let local = view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]);
                pick = Some(DrawingAction::PlaceFragment(page, local));
            }
            if placing_sketch
                && response.clicked()
                && let Some(at) = response.interact_pointer_pos().filter(|&at| paper.contains(at))
            {
                let local = view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]);
                pick = Some(DrawingAction::PlaceSketchView(page, local));
            }
            let tool_click_local = pointer
                .filter(|at| paper.contains(*at) && !response.double_clicked())
                .map(|at| view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]));
            if let Some(local) = tool_click_local
                && let Some(tool) = view.leader_tool.as_mut().filter(|tool| tool.sheet_matches(&page.name) && !tool.editor_active())
            {
                let shift = ui.input(|i| i.modifiers.shift);
                if tool.click(page, local, shift, scale) {
                    if tool.has_pending_thickness_dim()
                        && let Some(placement) = tool.placement()
                        && let Some(dim) = tool.thickness_dim_at(placement)
                    {
                        pick = Some(DrawingAction::AddDimension(page, dim));
                        tool.reset_current();
                    } else if tool.thickness_callout
                        && tool.editor_active()
                        && let Some(annotation) = tool.annotation()
                    {
                        pick = Some(DrawingAction::AddLeader(page, annotation));
                        tool.reset_current();
                    }
                    ui.ctx().request_repaint();
                }
            }
            if let Some(tool) = view.leader_tool.as_mut().filter(|tool| tool.sheet_matches(&page.name) && tool.has_pending_thickness_dim())
                && !ui.ctx().text_edit_focused()
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Space) || i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
            {
                let cursor_local = hover.filter(|&at| paper.contains(at)).map(|at| view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]));
                let seed = cursor_local.unwrap_or([page.sheet.frame.x + page.sheet.frame.w * 0.5, page.sheet.frame.y + page.sheet.frame.h * 0.5]);
                if let Some(mut dim) = tool.thickness_dim_at(seed) {
                    if let Some(standard) = page.smart_placement(&dim, cursor_local, &self.fonts) {
                        dim.set_placement(standard);
                    }
                    pick = Some(DrawingAction::AddDimension(page, dim));
                    tool.reset_current();
                    ui.ctx().request_repaint();
                }
            }
            if let Some(local) = tool_click_local
                && view.roughness_editor.is_none()
                && let Some(tool) = view.roughness_tool.as_mut().filter(|tool| tool.sheet_matches(&page.name))
            {
                if let Some(annotation) = tool.click(page, local, scale) {
                    pick = Some(DrawingAction::AddRoughness(page, annotation));
                }
                ui.ctx().request_repaint();
            }
            let mut hit_view = false;
            let mut hit_break = false;
            if let Some(at) = select_pointer
                && let Some((view_key, axis, start, end, _)) = hit_break_on_page(page, at, point)
            {
                hit_view = true;
                hit_break = true;
                if view.selected_view != Some((index, view_key)) {
                    view.section_offset = None;
                    view.section_letter = None;
                    view.selected_modifier = None;
                    view.selected_dimension = None;
                    view.selected_bend_callout = None;
                    view.selected_hole_callout = None;
                    view.selected_table = None;
                    view.highlighted_view_label = None;
                    view.selected_edge = None;
                }
                view.selected_view = Some((index, view_key));
                view.selected_table = None;
                view.selected_bend_callout = None;
                view.selected_hole_callout = None;
                view.selected_break = Some((index, view_key, axis, start, end));
            }
            let mut hit_annotation = false;
            let selection_mode = view.selection_mode;
            if !hit_break
                && view.leader_tool.is_none()
                && let Some(at) = select_pointer
            {
                let local = view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]);
                if matches!(roughness::roughness_hit(page, local), Some(roughness::RoughnessHit::Overall)) && selection_mode.allows_roughness() {
                    hit_annotation = true;
                    view.selected_view = None;
                    view.selected_break = None;
                    view.selected_modifier = None;
                    view.selected_edge = None;
                    view.highlighted_view_label = None;
                    view.selected_dimension = None;
                    view.selected_leader = None;
                    view.selected_requirements = None;
                    view.selected_table = None;
                    view.selected_bend_callout = None;
                    view.selected_hole_callout = None;
                    view.selected_overall_roughness = Some(index);
                    view.section_offset = None;
                    view.section_letter = None;
                    ui.ctx().request_repaint();
                }
                if !hit_annotation && let Some(hit) = dimension_hit(page, local, &point, scale) {
                    let allowed = match page.annotations().get(hit.annotation) {
                        Some(DrawingAnnotation::Leader(_)) => selection_mode.allows_leaders(),
                        Some(DrawingAnnotation::Roughness(_)) => selection_mode.allows_roughness(),
                        _ => selection_mode.allows_dimensions(),
                    };
                    if allowed {
                        hit_annotation = true;
                        view.selected_view = None;
                        view.selected_break = None;
                        view.selected_modifier = None;
                        view.selected_edge = None;
                        view.highlighted_view_label = None;
                        view.selected_requirements = None;
                        view.selected_table = None;
                        view.selected_bend_callout = None;
                        view.selected_hole_callout = None;
                        view.selected_overall_roughness = None;
                        match page.annotations().get(hit.annotation) {
                            Some(DrawingAnnotation::Leader(_)) => {
                                view.selected_dimension = None;
                                view.selected_leader = Some((index, hit.annotation));
                            }
                            _ => {
                                view.selected_leader = None;
                                view.selected_dimension = Some((index, hit.annotation));
                            }
                        }
                        view.section_offset = None;
                        view.section_letter = None;
                        ui.ctx().request_repaint();
                    }
                }
                if !hit_annotation
                    && selection_mode.allows_leaders()
                    && let Some(callout) = bend_callout_hit(page, at, &point)
                {
                    hit_annotation = true;
                    view.selected_view = None;
                    view.selected_break = None;
                    view.selected_modifier = None;
                    view.selected_edge = None;
                    view.highlighted_view_label = None;
                    view.selected_dimension = None;
                    view.selected_leader = None;
                    view.selected_requirements = None;
                    view.selected_table = None;
                    view.selected_bend_callout = Some((index, callout.key.clone()));
                    view.selected_hole_callout = None;
                    view.section_offset = None;
                    view.section_letter = None;
                    ui.ctx().request_repaint();
                }
                if !hit_annotation
                    && selection_mode.allows_leaders()
                    && let Some(callout) = hole_callout_hit(page, at, &point)
                {
                    hit_annotation = true;
                    view.selected_view = None;
                    view.selected_break = None;
                    view.selected_modifier = None;
                    view.selected_edge = None;
                    view.highlighted_view_label = None;
                    view.selected_dimension = None;
                    view.selected_leader = None;
                    view.selected_requirements = None;
                    view.selected_table = None;
                    view.selected_bend_callout = None;
                    view.section_offset = None;
                    view.section_letter = None;
                    view.hole_callout_drag = None;
                    view.selected_hole_callout = Some((index, callout.key.clone()));
                    ui.ctx().request_repaint();
                }
                if !hit_annotation
                    && selection_mode.allows_tables()
                    && let Some((table_index, _)) = [
                        (TABLE_INDEX_BEND, page.bend_table_rect),
                        (TABLE_INDEX_HOLE, page.hole_table_rect),
                        (TABLE_INDEX_TOLERANCE, page.tolerance_table_rect),
                    ]
                    .into_iter()
                    .find_map(|(table_index, rect)| {
                        let rect = rect?;
                        paper_rect_screen(rect, point).contains(at).then_some((table_index, rect))
                    })
                {
                    hit_annotation = true;
                    view.selected_view = None;
                    view.selected_break = None;
                    view.selected_modifier = None;
                    view.selected_dimension = None;
                    view.selected_leader = None;
                    view.selected_requirements = None;
                    view.selected_bend_callout = None;
                    view.selected_hole_callout = None;
                    view.selected_tolerance_item = None;
                    view.selected_edge = None;
                    view.highlighted_view_label = None;
                    view.section_offset = None;
                    view.section_letter = None;
                    view.selected_table = Some((index, table_index));
                    view.bend_table_editor = None;
                    view.hole_table_editor = None;
                    view.tolerance_table_editor = None;
                    view.hole_datum_pick = None;
                    ui.ctx().request_repaint();
                }
                if !hit_annotation && let Some(selection) = tolerance::tolerance_item_at(page, local, 7.0 / view.canvas.scale.max(1e-6), index) {
                    hit_annotation = true;
                    view.selected_view = None;
                    view.selected_break = None;
                    view.selected_modifier = None;
                    view.selected_dimension = None;
                    view.selected_leader = None;
                    view.selected_requirements = None;
                    view.selected_table = None;
                    view.selected_bend_callout = None;
                    view.selected_hole_callout = None;
                    view.selected_edge = None;
                    view.highlighted_view_label = None;
                    view.section_offset = None;
                    view.section_letter = None;
                    view.selected_tolerance_item = Some(selection);
                    ui.ctx().request_repaint();
                }
                if !hit_annotation
                    && selection_mode.allows_tables()
                    && page.tech_req_rects.iter().any(|rect| paper_rect_screen([rect.x, rect.y, rect.w, rect.h], point).expand(2.0).contains(at))
                {
                    hit_annotation = true;
                    view.selected_view = None;
                    view.selected_break = None;
                    view.selected_modifier = None;
                    view.selected_dimension = None;
                    view.selected_leader = None;
                    view.selected_table = None;
                    view.selected_tolerance_item = None;
                    view.selected_bend_callout = None;
                    view.selected_hole_callout = None;
                    view.selected_edge = None;
                    view.highlighted_view_label = None;
                    view.selected_requirements = Some(index);
                    ui.ctx().request_repaint();
                }
                if !hit_annotation && selection_mode.allows_views() {
                    // ordinary view / flat selection below
                } else if hit_annotation {
                    view.selected_edge = None;
                }
            }
            if !page.views.is_empty() {
                let bounds = |v: &mcadr_model::drawing::DrawingView| view_rect(page, v, point);
                if !hit_break
                    && !hit_annotation
                    && view.selection_mode.allows_views()
                    && let Some(at) = select_pointer
                    && let Some(key) = pick_view_at(page, at, point)
                {
                    hit_view = true;
                    if view.selected_view != Some((index, key)) {
                        view.section_offset = None;
                        view.section_letter = None;
                        view.selected_modifier = None;
                    }
                    view.selected_view = Some((index, key));
                    view.selected_dimension = None;
                    view.selected_leader = None;
                    view.selected_requirements = None;
                    view.selected_table = None;
                    view.selected_bend_callout = None;
                    view.selected_hole_callout = None;
                }
                if let Some((selected_page, key)) = &view.selected_view
                    && *selected_page == index
                    && let Some(rect) = page.views.iter().find(|v| v.key() == *key).and_then(bounds)
                {
                    painter.rect_stroke(rect.expand(3.), 0., Stroke::new(1.5, SELECTED), egui::StrokeKind::Outside);
                }
            }
            if let Some(flat_rect_mm) = page.flat_rect() {
                let flat_screen = paper_rect_screen(flat_rect_mm, point);
                if !hit_view
                    && !hit_annotation
                    && view.selection_mode.allows_views()
                    && let Some(at) = select_pointer
                    && flat_screen.expand(3.).contains(at)
                {
                    hit_view = true;
                    if view.selected_view != Some((index, DimensionView::Flat)) {
                        view.section_offset = None;
                        view.section_letter = None;
                        view.selected_modifier = None;
                    }
                    view.selected_dimension = None;
                    view.selected_leader = None;
                    view.selected_requirements = None;
                    view.selected_table = None;
                    view.selected_bend_callout = None;
                    view.selected_hole_callout = None;
                    view.selected_edge = None;
                    view.highlighted_view_label = None;
                    view.selected_view = Some((index, DimensionView::Flat));
                }
                if view.selected_view == Some((index, DimensionView::Flat)) {
                    painter.rect_stroke(flat_screen.expand(3.), 0., Stroke::new(1.5, SELECTED), egui::StrokeKind::Outside);
                }
            }
            let mut overlay = None;
            if let Some(tool) = &mut view.dimension
                && view.repair.as_ref().is_none_or(|(name, _)| name == &page.name)
            {
                let cursor =
                    pointer.or(hover).filter(|&at| paper.contains(at)).map(|at| (at, view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0])));
                if let Some(mut placement) = tool.on_page(page, &painter, point, cursor, pointer.is_some()) {
                    if placement.standard_placement
                        && let Some(standard) = page.smart_placement(&placement.dimension, cursor.map(|(_, point)| point), &self.fonts)
                    {
                        placement.dimension.set_placement(standard);
                    }
                    overlay = page.preview_annotation(&placement.dimension, &self.fonts);
                    if placement.confirmed
                        && let Some(overlay) = &overlay
                        && overlay.can_place(page)
                        && let Some(resolved) = overlay.placement
                    {
                        placement.dimension.set_placement(resolved);
                        let keep_active = tool.keep_active_after_placement(page, placement.dimension.view());
                        tool.finish(resolved);
                        pick = Some(DrawingAction::AddDimension(page, placement.dimension));
                        if view.repair.is_some() || !keep_active {
                            view.dimension = None;
                        }
                    }
                }
            }
            if overlay.is_none()
                && view.dimension.is_none()
                && let Some(drag) = view.dimension_drag.as_ref().filter(|drag| drag.page == index)
            {
                let candidate = drag.candidate();
                overlay = page.preview_replacement(drag.annotation, &candidate, &self.fonts);
            }
            if overlay.is_none()
                && let Some(tool) = view.leader_tool.as_ref().filter(|tool| tool.sheet_matches(&page.name))
            {
                if let Some(at) = pointer.or(hover).filter(|&at| paper.contains(at)) {
                    let local = view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]);
                    if let Some([a, b]) = tool.hovered_thickness_edge(page, local, scale) {
                        painter.line_segment([point(a), point(b)], Stroke::new(2.5, SELECTED));
                    }
                }
                if tool.has_pending_thickness_dim() {
                    if let Some(at) = pointer.or(hover).filter(|&at| paper.contains(at)) {
                        let local = view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]);
                        if let Some(dim) = tool.preview_drawing_annotation(local) {
                            overlay = page.preview_annotation(&dim, &self.fonts);
                        }
                    }
                } else {
                    let annotation = tool.annotation().or_else(|| {
                        let at = pointer.or(hover).filter(|&at| paper.contains(at))?;
                        let local = view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]);
                        tool.preview_annotation(local)
                    });
                    if let Some(mut annotation) = annotation {
                        if tool.editor_active() {
                            annotation.text_above.clear();
                            annotation.text_below.clear();
                        }
                        overlay = page.preview_annotation(&DrawingAnnotation::Leader(annotation), &self.fonts);
                    }
                }
            }
            if overlay.is_none()
                && view.roughness_editor.is_none()
                && let Some(tool) = view.roughness_tool.as_ref().filter(|tool| tool.sheet_matches(&page.name))
                && let Some(at) = pointer.or(hover).filter(|&at| paper.contains(at))
            {
                let local = view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]);
                if let Some(annotation) = tool.preview_annotation(page, local, scale) {
                    overlay = page.preview_annotation(&DrawingAnnotation::Roughness(annotation), &self.fonts);
                }
            }
            let select_pointer = if hit_annotation { None } else { select_pointer };
            let contour =
                view.selected_view.filter(|(sheet, _)| *sheet == index).and_then(|(_, key)| page.targets.get(&key)).map(|target| &target.contour);
            if let Some(id) = self.paint_page(
                page,
                screen_colors,
                dark_paper,
                overlay.as_ref(),
                &painter,
                &mut view.cap_texture,
                &mut view.text_galleys,
                point,
                scale,
                select_pointer,
                contour,
                |id| selected(page, id) || contour.is_some() && view.selected_edge == Some(id),
            ) {
                if !hit_break && contour.is_some() {
                    view.selected_edge = Some(id);
                } else if !hit_break {
                    pick = Some(DrawingAction::Select(page, id));
                }
            } else if !hit_view
                && pick.is_none()
                && let Some(at) = select_pointer
                && paper.contains(at)
            {
                pick = Some(DrawingAction::SelectSheet(page));
            }
            if let Some(drag) = view.bend_callout_drag.as_ref().filter(|drag| drag.page == index)
                && let Some(overlay) = page.preview_bend_callout(&drag.callout, drag.placement(), drag.callout.note.as_deref(), &self.fonts)
            {
                paint_overlay_preview(page, &overlay, screen_colors, dark_paper, &painter, &self.fonts, &mut view.text_galleys, point, scale);
            }
            if let Some(drag) = view.hole_callout_drag.as_ref().filter(|drag| drag.page == index)
                && let Some(overlay) = page.preview_hole_callout(&drag.callout, drag.placement(), drag.callout.note.as_deref(), &self.fonts)
            {
                paint_overlay_preview(page, &overlay, screen_colors, dark_paper, &painter, &self.fonts, &mut view.text_galleys, point, scale);
            }
            for (kind, table_rect) in [
                (TableDragKind::Bend, page.bend_table_rect),
                (TableDragKind::Hole, page.hole_table_rect),
                (TableDragKind::Tolerance, page.tolerance_table_rect),
            ] {
                let Some(table) = table_rect else { continue };
                let screen_rect = paper_rect_screen(table, point);
                if let Some(drag) = view.table_drag.as_ref().filter(|d| d.page == index && d.kind == kind) {
                    let preview_origin = drag.clamped_origin();
                    let preview_rect = paper_rect_screen([preview_origin[0], preview_origin[1], drag.size[0], drag.size[1]], point);
                    paint_drag_preview(&painter, preview_rect);
                } else if drag_enabled
                    && view.move_drag.is_none()
                    && view.flat_drag.is_none()
                    && view.break_drag.is_none()
                    && view.dimension_drag.is_none()
                    && view.detail_shelf_drag.is_none()
                    && view.view_callout_drag.is_none()
                    && view.bend_callout_drag.is_none()
                    && view.hole_callout_drag.is_none()
                    && hover.is_some_and(|pos| screen_rect.contains(pos))
                {
                    painter.rect_stroke(screen_rect, 0.0, Stroke::new(1.0, SELECTED.gamma_multiply(0.6)), egui::StrokeKind::Outside);
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                }
            }
            if let Some(drag) = view.flat_drag.as_ref().filter(|d| d.page == index) {
                let delta = drag.clamped_delta();
                let preview_rect = paper_rect_screen([drag.rect[0] + delta[0], drag.rect[1] + delta[1], drag.rect[2], drag.rect[3]], point);
                paint_drag_preview(&painter, preview_rect);
            }
            let no_active_drag = view.move_drag.is_none()
                && view.flat_drag.is_none()
                && view.break_drag.is_none()
                && view.table_drag.is_none()
                && view.bend_callout_drag.is_none()
                && view.hole_callout_drag.is_none()
                && view.dimension_drag.is_none()
                && view.detail_shelf_drag.is_none()
                && view.view_callout_drag.is_none();
            for view_key in page.views.iter().map(|v| v.key()).chain(page.has_flat_view.then_some(DimensionView::Flat)) {
                for (axis, start, end, br) in page.part_break_rects(view_key) {
                    let br_screen = paper_rect_screen(br, point);
                    let is_selected = view
                        .selected_break
                        .is_some_and(|(sp, sv, sa, ss, se)| sp == index && sv == view_key && break_matches(sa, ss, se, axis, start, end));
                    if is_selected {
                        painter.rect_filled(br_screen, 0.0, SELECTED.gamma_multiply(0.12));
                        painter.rect_stroke(br_screen, 0.0, Stroke::new(2.0, SELECTED), egui::StrokeKind::Outside);
                    }
                    if drag_enabled
                        && no_active_drag
                        && let Some(hover_pos) = hover.filter(|pos| br_screen.contains(*pos))
                    {
                        let local = view.canvas.local(rect, hover_pos, [page.sheet.origin_x_mm, 0.0]);
                        let edge = if shift { BreakDragMode::Both } else { break_drag_edge(axis, br, local) };
                        if !is_selected {
                            painter.rect_stroke(br_screen, 0.0, Stroke::new(1.0, SELECTED.gamma_multiply(0.6)), egui::StrokeKind::Outside);
                        }
                        if let Some(seg) = break_edge_segment(axis, br, edge) {
                            painter.line_segment(seg.map(&point), Stroke::new(3.0, SELECTED));
                        }
                        ui.ctx().set_cursor_icon(match (axis, edge) {
                            (_, BreakDragMode::Both) => egui::CursorIcon::Grab,
                            (BreakAxis::Horizontal, _) => egui::CursorIcon::ResizeHorizontal,
                            (BreakAxis::Vertical, _) => egui::CursorIcon::ResizeVertical,
                        });
                    }
                }
            }
            if let Some(drag) = view.break_drag.as_ref().filter(|d| d.page == index) {
                let (dx, dy) = match drag.axis {
                    BreakAxis::Horizontal => (drag.delta_paper[0], 0.0),
                    BreakAxis::Vertical => (0.0, drag.delta_paper[1]),
                };
                if let Some(seg) = break_edge_segment(drag.axis, drag.rect, drag.mode) {
                    let moved = seg.map(|p| point([p[0] + dx, p[1] + dy]));
                    painter.add(egui::Shape::dashed_line(&moved, Stroke::new(2.5, SELECTED), 6.0, 4.0));
                } else {
                    let preview_rect = paper_rect_screen([drag.rect[0] + dx, drag.rect[1] + dy, drag.rect[2], drag.rect[3]], point);
                    paint_drag_preview(&painter, preview_rect);
                }
            }
            if let Some(drag) = view.move_drag.as_ref().filter(|drag| drag.page == index && drag.delta != [0.0, 0.0]) {
                let keys = drag.keys();
                let stroke = placement::preview_stroke(moved_views_fit(page, &keys, drag.delta));
                let detach = detached_for_move(page, drag.selected, drag.delta, drag.all);
                for moved in moved_views(page, &keys, drag.delta, &detach).into_iter().filter(|moved| keys.contains(&moved.key())) {
                    page.for_each_view_segment(&moved, |line| {
                        painter.line_segment(line.map(&point), stroke);
                    });
                    page.for_each_view_arc(&moved, |(center, radius, start, sweep)| {
                        painter.add(egui::Shape::line(arc_points(center, radius, start, sweep, point), stroke));
                    });
                }
            }
            if drag_enabled
                && let Some((selected_page, view_key)) = view.selected_view
                && selected_page == index
            {
                let outline = if dark_paper { DARK_PAPER_FILL } else { Color32::WHITE };
                if let Some(arrow) = page.view_arrow(view_key) {
                    if let Some(drag) =
                        view.view_callout_drag.as_ref().filter(|d| d.page == index && d.view == view_key && d.kind == ViewCalloutKind::Arrow)
                    {
                        let tip = [arrow.tip[0] + drag.delta[0], arrow.tip[1] + drag.delta[1]];
                        let tail = [arrow.tail[0] + drag.delta[0], arrow.tail[1] + drag.delta[1]];
                        let preview_stroke = Stroke::new(1.5, SELECTED);
                        painter.line_segment([point(tail), point(tip)], preview_stroke);
                        painter.circle_filled(point(tip), 3.0, SELECTED);
                        painter.text(point(tail), egui::Align2::CENTER_BOTTOM, &arrow.letter, egui::FontId::proportional(13.0), SELECTED);
                        painter.circle(point(tail), 4.5, SELECTED, Stroke::new(1.0, outline));
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                    } else {
                        let handle_pos = point(arrow.tail);
                        let hovered = hover.is_some_and(|at| handle_pos.distance(at) <= DETAIL_SHELF_HANDLE_HIT_PX);
                        let radius = if hovered { 4.5 } else { 3.5 };
                        painter.circle(handle_pos, radius, SELECTED, Stroke::new(1.0, outline));
                        if hovered {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                        }
                    }
                }
                if let Some(label) = page.view_label(view_key) {
                    let handle_mm = view_label_handle_mm(label);
                    if let Some(drag) =
                        view.view_callout_drag.as_ref().filter(|d| d.page == index && d.view == view_key && d.kind == ViewCalloutKind::Label)
                    {
                        let shifted_anchor = [label.anchor[0] + drag.delta[0], label.anchor[1] + drag.delta[1]];
                        let shifted_handle = [handle_mm[0] + drag.delta[0], handle_mm[1] + drag.delta[1]];
                        let shifted_rect = Rect::from_two_pos(
                            point(shifted_anchor),
                            point([shifted_anchor[0] + label.width_mm, shifted_anchor[1] + label.height_mm]),
                        );
                        painter.rect_stroke(shifted_rect.expand(1.5), 2.0, Stroke::new(1.0, SELECTED), egui::StrokeKind::Outside);
                        painter.text(shifted_rect.center(), egui::Align2::CENTER_CENTER, &label.text, egui::FontId::proportional(13.0), SELECTED);
                        painter.circle(point(shifted_handle), 4.5, SELECTED, Stroke::new(1.0, outline));
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                    } else {
                        let handle_pos = point(handle_mm);
                        let label_rect = view_label_screen_rect(label, &point).expand(2.0);
                        let hovered = hover.is_some_and(|at| handle_pos.distance(at) <= DETAIL_SHELF_HANDLE_HIT_PX || label_rect.contains(at));
                        let radius = if hovered { 4.5 } else { 3.5 };
                        painter.circle(handle_pos, radius, SELECTED, Stroke::new(1.0, outline));
                        if hovered {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                        }
                    }
                }
            }
            if drag_enabled
                && let Some((selected_page, detail_key)) = view.selected_view
                && selected_page == index
                && let Some(callout) = page.detail_callout(detail_key)
            {
                let outline = if dark_paper { DARK_PAPER_FILL } else { Color32::WHITE };
                if let Some(drag) = view.detail_shelf_drag.as_ref().filter(|d| d.page == index && d.view == detail_key) {
                    let (start, knee, _) = mcadr_model::drawing::detail_callout_leader(drag.center, drag.radius_mm, drag.offset);
                    let dir_x = if knee[0] >= drag.center[0] { 1.0 } else { -1.0 };
                    let shelf_len = (callout.shelf_end[0] - callout.knee[0]).abs().max(8.0);
                    let shelf_end = [knee[0] + dir_x * shelf_len, knee[1]];
                    let preview_stroke = Stroke::new(1.5, SELECTED);
                    painter.line_segment([point(start), point(knee)], preview_stroke);
                    painter.line_segment([point(knee), point(shelf_end)], preview_stroke);
                    let text_pos = point([f64::midpoint(knee[0], shelf_end[0]), knee[1] + 0.8]);
                    painter.text(text_pos, egui::Align2::CENTER_BOTTOM, &callout.letter, egui::FontId::proportional(13.0), SELECTED);
                    painter.circle(point(knee), 4.5, SELECTED, Stroke::new(1.0, outline));
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                } else {
                    let handle_pos = point(callout.knee);
                    let hovered = hover.is_some_and(|at| handle_pos.distance(at) <= DETAIL_SHELF_HANDLE_HIT_PX);
                    let radius = if hovered { 5.0 } else { 4.0 };
                    painter.circle(handle_pos, radius, SELECTED, Stroke::new(1.0, outline));
                    if hovered {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                    }
                }
            }
            if let Some(cmd) = &mut view.creation
                && let Some(at) = pointer.or(hover).filter(|&p| area.contains(p))
            {
                let local = view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.]);
                let parent = initial_selection
                    .filter(|(sheet, _)| *sheet == index)
                    .and_then(|(_, key)| page.views.iter().find(|view| view.key() == key).cloned());
                let hover_pos = hover.filter(|&p| area.contains(p));
                if let Some(candidate) =
                    cmd.preview(page, parent, view.scale, scale, &painter, &self.fonts, screen_colors, dark_paper, point, local, hover_pos, pointer)
                    && pointer.is_some()
                {
                    pick = Some(DrawingAction::Create(Box::new(candidate)));
                }
            }
            if let Some(tool) = &mut view.placement {
                let local = |at| view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]);
                if let Some(views) = tool.show(page, &painter, point, hover.filter(|&p| area.contains(p)).map(local), pointer.map(local)) {
                    pick = Some(DrawingAction::Views(page, views));
                    view.placement = None;
                }
            }
            let default_scale = view.scale;
            if let Some(tool) = &mut view.view_tool {
                let local = |at| view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]);
                let hover_paper = hover.filter(|&p| area.contains(p)).map(local);
                let click_paper = pointer.map(local);
                if let view_tools::ViewTool::Flat(flat) = tool {
                    if (hover_paper.is_some() || click_paper.is_some())
                        && let Some(commit) = flat.preview_and_interact(index, page, &painter, point, hover_paper, click_paper)
                    {
                        pick = Some(DrawingAction::ViewTool(page, commit));
                    }
                } else if let Some((selected_page, view_key)) = view.selected_view
                    && selected_page == index
                    && let Some(commit) = tool.preview_and_interact(
                        index,
                        page,
                        view_key,
                        view.pages_generation,
                        default_scale,
                        &painter,
                        point,
                        hover_paper,
                        click_paper,
                        view_tool_enter,
                        view_tool_tab,
                        view_tool_double_clicked,
                    )
                {
                    pick = Some(DrawingAction::ViewTool(page, commit));
                }
            }
            if ui.is_enabled()
                && let Some(tool) = &mut view.smart_view
                && view.active_sheet.unwrap_or(0) == index
            {
                let local = |at| view.canvas.local(rect, at, [page.sheet.origin_x_mm, 0.0]);
                let hover_paper = hover.filter(|&p| area.contains(p)).map(local);
                let click_paper = pointer.map(local);
                if let Some(smart_commit) = tool.interact_with_cache(
                    index,
                    page,
                    view.pages_generation,
                    view.selected_view,
                    default_scale,
                    lang,
                    &painter,
                    area,
                    hover_paper,
                    click_paper,
                    smart_view_tab,
                    smart_view_space,
                    smart_view_enter,
                    dark_mode,
                    point,
                ) {
                    pick = Some(DrawingAction::SmartView(page, smart_commit));
                }
            }
            if let Some((selected_page, view_key)) = view.highlighted_view_label
                && selected_page == index
                && let Some(label) = page.view_label(view_key)
            {
                let label_rect = view_label_screen_rect(label, &point).expand(2.5);
                painter.rect_stroke(label_rect, 2.0, Stroke::new(1.5, SELECTED), egui::StrokeKind::Outside);
            }
            if let Some((selected_page, dim_index)) = view.selected_dimension
                && selected_page == index
                && let Some(label) = page.dimension_label(dim_index)
            {
                let label_rect = dimension_label_screen_rect(page, dim_index, label, &point).expand(2.5);
                painter.rect_stroke(label_rect, 2.0, Stroke::new(1.5, SELECTED), egui::StrokeKind::Outside);
            }
            if let Some((selected_page, annotation_index)) = view.selected_leader
                && selected_page == index
                && let Some(label) = page.dimension_label(annotation_index)
            {
                let label_rect = dimension_label_screen_rect(page, annotation_index, label, &point).expand(2.5);
                painter.rect_stroke(label_rect, 2.0, Stroke::new(1.5, SELECTED), egui::StrokeKind::Outside);
            }
            if let Some((selected_page, annotation_index)) = view.selected_dimension
                && selected_page == index
                && let Some(mark) = page.roughness_marks.iter().find(|mark| mark.annotation == annotation_index)
            {
                let rect = paper_rect_screen(mark.rect, point).expand(2.5);
                painter.rect_stroke(rect, 2.0, Stroke::new(1.5, SELECTED), egui::StrokeKind::Outside);
            }
            if view.selected_overall_roughness == Some(index)
                && let Some(rect) = page.overall_roughness_rect
            {
                let rect = paper_rect_screen(rect, point).expand(2.5);
                painter.rect_stroke(rect, 2.0, Stroke::new(1.5, SELECTED), egui::StrokeKind::Outside);
            }
            if view.selected_requirements == Some(index) {
                for rect in &page.tech_req_rects {
                    let r = paper_rect_screen([rect.x, rect.y, rect.w, rect.h], point).expand(2.0);
                    painter.rect_stroke(r, 2.0, Stroke::new(1.5, SELECTED), egui::StrokeKind::Outside);
                }
            }
            if let Some((selected_page, table_index)) = view.selected_table
                && selected_page == index
                && let Some(rect) = match table_index {
                    TABLE_INDEX_BEND => page.bend_table_rect,
                    TABLE_INDEX_HOLE => page.hole_table_rect,
                    TABLE_INDEX_TOLERANCE => page.tolerance_table_rect,
                    _ => None,
                }
            {
                let r = paper_rect_screen(rect, point).expand(2.0);
                painter.rect_stroke(r, 2.0, Stroke::new(1.5, SELECTED), egui::StrokeKind::Outside);
            }
            if let Some(selection) = view.selected_tolerance_item
                && match selection {
                    ToleranceSelection::General { page: page_index }
                    | ToleranceSelection::Zone { page: page_index, .. }
                    | ToleranceSelection::Note { page: page_index, .. } => page_index == index,
                }
            {
                match selection {
                    ToleranceSelection::General { .. } => {
                        if let Some(rect) = page.general_tolerance_rect {
                            let r = paper_rect_screen(rect, point).expand(2.0);
                            painter.rect_stroke(r, 2.0, Stroke::new(1.5, SELECTED), egui::StrokeKind::Outside);
                        }
                    }
                    ToleranceSelection::Note { index: note_index, .. } => {
                        if let Some(rect) = page.tolerance_note_rects.get(&note_index) {
                            let r = paper_rect_screen(*rect, point).expand(2.0);
                            painter.rect_stroke(r, 2.0, Stroke::new(1.5, SELECTED), egui::StrokeKind::Outside);
                        }
                    }
                    ToleranceSelection::Zone { index: zone_index, .. } => {
                        if let Some(boundary) = page.tolerance_zone_boundaries.get(zone_index) {
                            for pair in boundary.points.windows(2) {
                                let from = point([pair[0][0] + page.sheet.origin_x_mm, pair[0][1]]);
                                let to = point([pair[1][0] + page.sheet.origin_x_mm, pair[1][1]]);
                                painter.line_segment([from, to], Stroke::new(2.5, SELECTED));
                            }
                        }
                    }
                }
            }
            if let Some((selected_page, key)) = &view.selected_bend_callout
                && *selected_page == index
                && let Some(callout) = page.bend_callouts.iter().find(|callout| callout.key == *key && !callout.hidden)
            {
                let r = paper_rect_screen(callout.rect, point).expand(2.5);
                painter.rect_stroke(r, 2.0, Stroke::new(1.5, SELECTED), egui::StrokeKind::Outside);
            }
            if let Some((selected_page, key)) = &view.selected_hole_callout
                && *selected_page == index
                && let Some(callout) = page.hole_callouts.iter().find(|callout| callout.key == *key && !callout.hidden)
            {
                let r = paper_rect_screen(callout.rect, point).expand(2.5);
                painter.rect_stroke(r, 2.0, Stroke::new(1.5, SELECTED), egui::StrokeKind::Outside);
            }
            let blocked = overlay.as_ref().map_or_else(|| page.blocked_dimensions(), |overlay| overlay.blocked.as_slice());
            for &placement in page.unresolved_dimensions.iter().chain(blocked) {
                painter.text(point(placement), egui::Align2::CENTER_CENTER, "?", egui::FontId::proportional(16.0), ui.visuals().error_fg_color);
            }
        }
        if pick.is_none() {
            pick = self.show_label_popups(ui, view, rect, lang);
        }
        // Embedded previews have no document command handling: do not keep a sheet action that
        // no host would ever apply.
        if !view.standalone_host {
            view.pending_bend_callout_action = None;
            view.pending_hole_callout_action = None;
            view.pending_hole_action = None;
        }
        pick
    }

    fn show_label_popups(&self, ui: &mut egui::Ui, view: &mut DrawingView, rect: Rect, lang: &crate::i18n::I18n) -> Option<DrawingAction<'_>> {
        let mut pick = None;
        let mut pending_callout = None;
        let mut pending_hole_callout = None;
        let mut pending_hole = None;
        if let Some((hit, menu_pos)) = view.label_context_menu.clone() {
            let mut close_menu = ui.input(|i| i.key_pressed(egui::Key::Escape));
            let pos = egui::pos2(
                menu_pos.x.clamp(rect.left() + 4.0, (rect.right() - 180.0).max(rect.left() + 4.0)),
                menu_pos.y.clamp(rect.top() + 4.0, (rect.bottom() - 80.0).max(rect.top() + 4.0)),
            );
            let area_resp =
                egui::Area::new(egui::Id::new("drawing-label-context-menu")).order(egui::Order::Foreground).fixed_pos(pos).show(ui.ctx(), |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.set_min_width(140.0);
                        match &hit {
                            LabelHit::View { page_index, view_key } => {
                                if ui.button(lang.t("drawing-label-edit-note", "Edit note…")).clicked() {
                                    if let Some(page) = self.pages.get(*page_index) {
                                        open_inline_view_note(view, page, *page_index, *view_key);
                                    }
                                    close_menu = true;
                                }
                                if ui.button(lang.t("drawing-hole-table", "Hole table")).clicked() {
                                    pending_hole = Some(HoleAction::SetTable {
                                        page_index: *page_index,
                                        table: Some(HoleTableConfig { view: *view_key, ..Default::default() }),
                                        select: true,
                                    });
                                    close_menu = true;
                                }
                                let has_offset = self
                                    .pages
                                    .get(*page_index)
                                    .and_then(|p| p.views.iter().find(|v| v.key() == *view_key))
                                    .is_some_and(|v| v.label_offset.is_some() || v.arrow_offset.is_some());
                                if has_offset
                                    && ui.button(lang.t("drawing-view-param-reset-positions", "Reset positions")).clicked()
                                    && let Some(page) = self.pages.get(*page_index)
                                    && let Some(model_view) = page.views.iter().find(|v| v.key() == *view_key)
                                {
                                    pick = Some(DrawingAction::ViewTool(
                                        page,
                                        view_tools::ToolCommit::SetViewCallout {
                                            sheet: 0,
                                            view: *view_key,
                                            label_note: model_view.label_note.clone(),
                                            label_offset: None,
                                            arrow_offset: None,
                                        },
                                    ));
                                    close_menu = true;
                                }
                            }
                            LabelHit::Dimension { page_index, dim_index } => {
                                if ui.button(lang.t("drawing-label-edit-note", "Edit note…")).clicked() {
                                    if let Some(page) = self.pages.get(*page_index) {
                                        if matches!(page.annotations().get(*dim_index), Some(DrawingAnnotation::Leader(_))) {
                                            open_leader_editor(view, page, *page_index, *dim_index);
                                        } else {
                                            open_dimension_editor(view, page, *page_index, *dim_index);
                                        }
                                    }
                                    close_menu = true;
                                }
                            }
                            LabelHit::BendCallout { page_index, key } => {
                                if ui.button(lang.t("drawing-label-edit-note", "Edit note…")).clicked() {
                                    if let Some(page) = self.pages.get(*page_index) {
                                        open_bend_callout_note(view, page, *page_index, key);
                                    }
                                    close_menu = true;
                                }
                                let is_manual = self
                                    .pages
                                    .get(*page_index)
                                    .and_then(|page| page.bend_callouts.iter().find(|callout| callout.key == *key))
                                    .is_some_and(|callout| callout.is_manual);
                                if is_manual && ui.button(lang.t("drawing-bend-callout-reset-position", "Reset to auto position")).clicked() {
                                    pending_callout =
                                        Some(BendCalloutAction::Placement { page_index: *page_index, key: key.clone(), placement: None });
                                    close_menu = true;
                                }
                                if ui.button(lang.t("drawing-bend-callout-hide", "Hide")).clicked() {
                                    pending_callout = Some(BendCalloutAction::Hidden { page_index: *page_index, key: key.clone(), hidden: true });
                                    close_menu = true;
                                }
                                if ui.button(lang.t("drawing-bend-callout-show-all", "Show hidden bend callouts")).clicked() {
                                    pending_callout = Some(BendCalloutAction::ShowAll { page_index: *page_index });
                                    close_menu = true;
                                }
                            }
                            LabelHit::HoleCallout { page_index, key } => {
                                if ui.button(lang.t("drawing-label-edit-note", "Edit note…")).clicked() {
                                    if let Some(page) = self.pages.get(*page_index) {
                                        open_hole_callout_note(view, page, *page_index, key, lang);
                                    }
                                    close_menu = true;
                                }
                                let is_manual = self
                                    .pages
                                    .get(*page_index)
                                    .and_then(|page| page.hole_callouts.iter().find(|callout| callout.key == *key))
                                    .is_some_and(|callout| callout.is_manual);
                                if is_manual && ui.button(lang.t("drawing-hole-callout-reset-position", "Reset to auto position")).clicked() {
                                    pending_hole_callout =
                                        Some(HoleCalloutAction::Placement { page_index: *page_index, key: key.clone(), placement: None });
                                    close_menu = true;
                                }
                                if ui.button(lang.t("drawing-hole-callout-hide", "Hide")).clicked() {
                                    pending_hole_callout =
                                        Some(HoleCalloutAction::Hidden { page_index: *page_index, key: key.clone(), hidden: true });
                                    close_menu = true;
                                }
                                if ui.button(lang.t("drawing-hole-callout-show-all", "Show hidden hole designations")).clicked() {
                                    pending_hole_callout = Some(HoleCalloutAction::ShowAll { page_index: *page_index });
                                    close_menu = true;
                                }
                            }
                            LabelHit::BendTable { page_index } => {
                                if ui.button(lang.t("drawing-bend-table-reset-position", "Reset bend table position")).clicked() {
                                    pick = Some(DrawingAction::SetBendTableOrigin { sheet_index: *page_index, origin: None });
                                    close_menu = true;
                                }
                                if ui.button(lang.t("drawing-bend-callout-show-all", "Show hidden bend callouts")).clicked() {
                                    pending_callout = Some(BendCalloutAction::ShowAll { page_index: *page_index });
                                    close_menu = true;
                                }
                                if ui.button(lang.t("drawing-hole-callout-show-all", "Show hidden hole designations")).clicked() {
                                    pending_hole_callout = Some(HoleCalloutAction::ShowAll { page_index: *page_index });
                                    close_menu = true;
                                }
                            }
                            LabelHit::HoleTable { page_index } => {
                                if ui.button(lang.t("drawing-hole-table-reset-position", "Reset hole table position")).clicked() {
                                    pending_hole = Some(HoleAction::SetOrigin { page_index: *page_index, origin: None });
                                    close_menu = true;
                                }
                                if view.standalone_host && ui.button(lang.t("drawing-hole-table-edit", "Edit…")).clicked() {
                                    if let Some(page) = self.pages.get(*page_index)
                                        && let Some(table_view) = page.hole_table_config.as_ref().map(|config| config.view)
                                    {
                                        open_hole_table_editor(view, *page_index, page.name.clone(), table_view);
                                    }
                                    close_menu = true;
                                }
                                if ui.button(lang.t("drawing-hole-callout-show-all", "Show hidden hole designations")).clicked() {
                                    pending_hole_callout = Some(HoleCalloutAction::ShowAll { page_index: *page_index });
                                    close_menu = true;
                                }
                                if ui.button(lang.t("drawing-hole-table-delete", "Delete hole table")).clicked() {
                                    pending_hole = Some(HoleAction::SetTable { page_index: *page_index, table: None, select: false });
                                    close_menu = true;
                                }
                            }
                            LabelHit::ToleranceTable { page_index } => {
                                if ui.button(lang.t("drawing-tolerance-table-reset-position", "Reset table position")).clicked() {
                                    pick = Some(DrawingAction::SetToleranceTableOrigin { sheet_index: *page_index, origin: None });
                                    close_menu = true;
                                }
                                if view.standalone_host
                                    && ui.button(lang.t("drawing-tolerance-table-edit", "Edit…")).clicked()
                                    && let Some(page) = self.pages.get(*page_index)
                                {
                                    open_tolerance_table_editor(view, page, *page_index);
                                    close_menu = true;
                                }
                                if ui.button(lang.t("drawing-tolerance-table-delete", "Delete table")).clicked()
                                    && let Some(page) = self.pages.get(*page_index)
                                {
                                    pick = Some(DrawingAction::SetToleranceTable(page, None));
                                    close_menu = true;
                                }
                            }
                            LabelHit::GeneralTolerance { page_index } => {
                                if ui.button(lang.t("drawing-label-edit-note", "Edit note…")).clicked() {
                                    if let Some(page) = self.pages.get(*page_index) {
                                        open_general_tolerance_editor(view, *page_index, page.general_tolerance.as_ref());
                                    }
                                    close_menu = true;
                                }
                                if ui.button(lang.t("drawing-roughness-clear", "Clear")).clicked()
                                    && let Some(page) = self.pages.get(*page_index)
                                {
                                    pick = Some(DrawingAction::SetGeneralTolerance(page, None));
                                    close_menu = true;
                                }
                            }
                            LabelHit::ToleranceZone { page_index, index } => {
                                if ui.button(lang.t("drawing-delete", "Delete")).clicked() {
                                    if let Some(page) = self.pages.get(*page_index) {
                                        let mut boundaries = page.tolerance_zone_boundaries.clone();
                                        if *index < boundaries.len() {
                                            boundaries.remove(*index);
                                            pick = Some(DrawingAction::SetToleranceZoneBoundaries(page, boundaries));
                                        }
                                    }
                                    close_menu = true;
                                }
                            }
                            LabelHit::ToleranceNote { page_index, index } => {
                                if ui.button(lang.t("drawing-label-edit-note", "Edit note…")).clicked() {
                                    if let Some(page) = self.pages.get(*page_index) {
                                        open_requirements_editor(view, page, *page_index, Some(rect));
                                    }
                                    close_menu = true;
                                }
                                if ui.button(lang.t("drawing-delete", "Delete")).clicked() {
                                    if let Some(page) = self.pages.get(*page_index) {
                                        let mut notes = page.tolerance_notes.clone();
                                        if *index < notes.len() {
                                            notes.remove(*index);
                                            pick = Some(DrawingAction::SetToleranceNotes(page, notes));
                                        }
                                    }
                                    close_menu = true;
                                }
                            }
                            LabelHit::OverallRoughness { page_index } => {
                                if ui.button(lang.t("drawing-label-edit-note", "Edit note…")).clicked() {
                                    if let Some(page) = self.pages.get(*page_index) {
                                        open_overall_roughness_editor(view, page, *page_index);
                                    }
                                    close_menu = true;
                                }
                                if ui.button(lang.t("drawing-roughness-clear", "Clear")).clicked() {
                                    if let Some(page) = self.pages.get(*page_index) {
                                        pick = Some(DrawingAction::SetOverallRoughness(page, None));
                                    }
                                    close_menu = true;
                                }
                            }
                            LabelHit::TechnicalRequirements { page_index } => {
                                if ui.button(lang.t("drawing-label-edit-note", "Edit note…")).clicked() {
                                    if let Some(page) = self.pages.get(*page_index) {
                                        open_requirements_editor(view, page, *page_index, Some(rect));
                                    }
                                    close_menu = true;
                                }
                            }
                        }
                    });
                });
            if !close_menu
                && ui.input(|i| i.pointer.any_pressed())
                && ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| !area_resp.response.rect.contains(p))
            {
                close_menu = true;
            }
            if close_menu {
                view.label_context_menu = None;
            }
        }
        if let Some(edit) = view.inline_note_edit.take() {
            match edit {
                InlineNoteEdit::View { sheet_name, page_index, view_key, title, mut note, anchor_mm, origin_x_mm, mut focus_requested } => {
                    let screen_anchor = view.canvas.screen(rect, [anchor_mm[0] + origin_x_mm, anchor_mm[1]]);
                    let popup_pos = egui::pos2(
                        (screen_anchor.x - 100.0).clamp(rect.left() + 4.0, (rect.right() - 220.0).max(rect.left() + 4.0)),
                        (screen_anchor.y + 6.0).clamp(rect.top() + 4.0, (rect.bottom() - 68.0).max(rect.top() + 4.0)),
                    );
                    let mut commit = false;
                    let mut cancel = ui.input(|i| i.key_pressed(egui::Key::Escape));
                    egui::Area::new(egui::Id::new("drawing-inline-note-editor")).order(egui::Order::Foreground).fixed_pos(popup_pos).show(
                        ui.ctx(),
                        |ui| {
                            egui::Frame::popup(ui.style()).show(ui, |ui| {
                                ui.label(egui::RichText::new(title.as_str()).small().strong());
                                ui.horizontal(|ui| {
                                    let hint = lang.t("drawing-view-param-label-note-hint", "2 places");
                                    let text_resp = ui.add(
                                        egui::TextEdit::singleline(&mut note)
                                            .id_salt("drawing-inline-note-input")
                                            .hint_text(hint)
                                            .desired_width(132.0),
                                    );
                                    if focus_requested {
                                        text_resp.request_focus();
                                        focus_requested = false;
                                    }
                                    let apply_label = lang.t("drawing-view-apply", "Apply");
                                    let cancel_label = lang.t("cancel", "Cancel");
                                    if crate::icons::button(ui, crate::icons::Icon::Done, apply_label, apply_label, true).clicked() {
                                        commit = true;
                                    }
                                    if crate::icons::button(ui, crate::icons::Icon::Failed, cancel_label, cancel_label, true).clicked() {
                                        cancel = true;
                                    }
                                    if (text_resp.has_focus() || text_resp.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                        commit = true;
                                    }
                                });
                            });
                        },
                    );
                    if commit && !cancel {
                        if let Some(page) = self.pages.get(page_index).filter(|p| p.name == sheet_name)
                            && let Some(model_view) = page.views.iter().find(|v| v.key() == view_key)
                        {
                            let trimmed = note.trim();
                            let next_note = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                            if next_note != model_view.label_note {
                                pick = Some(DrawingAction::ViewTool(
                                    page,
                                    view_tools::ToolCommit::SetViewCallout {
                                        sheet: 0,
                                        view: view_key,
                                        label_note: next_note,
                                        label_offset: model_view.label_offset,
                                        arrow_offset: model_view.arrow_offset,
                                    },
                                ));
                            }
                        }
                    } else if !cancel {
                        view.inline_note_edit =
                            Some(InlineNoteEdit::View { sheet_name, page_index, view_key, title, note, anchor_mm, origin_x_mm, focus_requested });
                    }
                }
                InlineNoteEdit::BendCallout {
                    sheet_name,
                    page_index,
                    key,
                    title,
                    mut note,
                    anchor_mm,
                    origin_x_mm,
                    mut focus_requested,
                    mut is_manual,
                } => {
                    let kind_label = lang.t("drawing-bend-callout-note", "Bend callout note");
                    let hint = lang.t("drawing-bend-callout-note-hint", "Note");
                    let reset_label = lang.t("drawing-bend-callout-reset-position", "Reset to auto position");
                    let apply_label = lang.t("drawing-view-apply", "Apply");
                    let cancel_label = lang.t("cancel", "Cancel");
                    let outcome = show_note_popup(
                        ui,
                        view,
                        rect,
                        &title,
                        kind_label,
                        hint,
                        "drawing-bend-callout-note-editor",
                        "drawing-bend-callout-note-input",
                        &mut note,
                        anchor_mm,
                        origin_x_mm,
                        &mut focus_requested,
                        is_manual,
                        reset_label,
                        apply_label,
                        cancel_label,
                    );
                    match outcome {
                        NotePopupOutcome::Cancel => {}
                        NotePopupOutcome::Commit(next_note) => {
                            if let Some(page) = self.pages.get(page_index).filter(|page| page.name == sheet_name) {
                                let current = page.bend_callouts.iter().find(|callout| callout.key == key).and_then(|callout| callout.note.clone());
                                if next_note != current {
                                    pending_callout = Some(BendCalloutAction::Note { page_index, key, note: next_note });
                                }
                            }
                        }
                        NotePopupOutcome::Reset => {
                            is_manual = false;
                            pending_callout = Some(BendCalloutAction::Placement { page_index, key: key.clone(), placement: None });
                            view.inline_note_edit = Some(InlineNoteEdit::BendCallout {
                                sheet_name,
                                page_index,
                                key,
                                title,
                                note,
                                anchor_mm,
                                origin_x_mm,
                                focus_requested,
                                is_manual,
                            });
                        }
                        NotePopupOutcome::Keep => {
                            view.inline_note_edit = Some(InlineNoteEdit::BendCallout {
                                sheet_name,
                                page_index,
                                key,
                                title,
                                note,
                                anchor_mm,
                                origin_x_mm,
                                focus_requested,
                                is_manual,
                            });
                        }
                    }
                }
                InlineNoteEdit::HoleCallout {
                    sheet_name,
                    page_index,
                    key,
                    title,
                    mut note,
                    anchor_mm,
                    origin_x_mm,
                    mut focus_requested,
                    mut is_manual,
                } => {
                    let kind_label = lang.t("drawing-hole-callout-note", "Hole designation note");
                    let hint = lang.t("drawing-hole-callout-note-hint", "Note");
                    let reset_label = lang.t("drawing-hole-callout-reset-position", "Reset to auto position");
                    let apply_label = lang.t("drawing-view-apply", "Apply");
                    let cancel_label = lang.t("cancel", "Cancel");
                    let outcome = show_note_popup(
                        ui,
                        view,
                        rect,
                        &title,
                        kind_label,
                        hint,
                        "drawing-hole-callout-note-editor",
                        "drawing-hole-callout-note-input",
                        &mut note,
                        anchor_mm,
                        origin_x_mm,
                        &mut focus_requested,
                        is_manual,
                        reset_label,
                        apply_label,
                        cancel_label,
                    );
                    match outcome {
                        NotePopupOutcome::Cancel => {}
                        NotePopupOutcome::Commit(next_note) => {
                            if let Some(page) = self.pages.get(page_index).filter(|page| page.name == sheet_name) {
                                let current = page.hole_callouts.iter().find(|callout| callout.key == key).and_then(|callout| callout.note.clone());
                                if next_note != current {
                                    pending_hole_callout = Some(HoleCalloutAction::Note { page_index, key, note: next_note });
                                }
                            }
                        }
                        NotePopupOutcome::Reset => {
                            is_manual = false;
                            pending_hole_callout = Some(HoleCalloutAction::Placement { page_index, key: key.clone(), placement: None });
                            view.inline_note_edit = Some(InlineNoteEdit::HoleCallout {
                                sheet_name,
                                page_index,
                                key,
                                title,
                                note,
                                anchor_mm,
                                origin_x_mm,
                                focus_requested,
                                is_manual,
                            });
                        }
                        NotePopupOutcome::Keep => {
                            view.inline_note_edit = Some(InlineNoteEdit::HoleCallout {
                                sheet_name,
                                page_index,
                                key,
                                title,
                                note,
                                anchor_mm,
                                origin_x_mm,
                                focus_requested,
                                is_manual,
                            });
                        }
                    }
                }
            }
        }
        if view.leader_tool.as_ref().is_some_and(leaders::LeaderTool::editor_active)
            && let Some(mut tool) = view.leader_tool.take()
        {
            let page = self.pages.iter().find(|page| tool.sheet_matches(&page.name));
            match page {
                Some(page) => match tool.show_inline_editor(ui, rect, &view.canvas, lang, page) {
                    None => view.leader_tool = Some(tool),
                    Some(leaders::LeaderToolEditorOutcome::Commit(annotation)) => {
                        tool.reset_current();
                        view.leader_tool = Some(tool);
                        pick = Some(DrawingAction::AddLeader(page, annotation));
                    }
                    Some(leaders::LeaderToolEditorOutcome::Cancel) => {
                        tool.reset_current();
                        view.leader_tool = Some(tool);
                        ui.ctx().request_repaint();
                    }
                },
                None => view.leader_tool = Some(tool),
            }
        }
        if let Some(mut editor) = view.leader_editor.take() {
            match editor.show(ui, rect, &view.canvas, lang) {
                leaders::LeaderEditorOutcome::Continue => view.leader_editor = Some(editor),
                leaders::LeaderEditorOutcome::Commit(updated) => {
                    if let Some(page) = self.pages.get(editor.page_index) {
                        pick = Some(DrawingAction::MoveDimension(page, editor.original.clone(), updated));
                    }
                }
                leaders::LeaderEditorOutcome::Cancel => {}
            }
        }
        if let Some(mut editor) = view.dimension_editor.take()
            && let Some(page) = self.pages.get(editor.page_index)
        {
            match editor.show(ui, rect, &view.canvas, lang) {
                leaders::DimensionEditorOutcome::Continue => view.dimension_editor = Some(editor),
                leaders::DimensionEditorOutcome::Commit(updated) => {
                    if serde_json::to_value(&updated).ok() != serde_json::to_value(&editor.original).ok() {
                        pick = Some(DrawingAction::MoveDimension(page, editor.original.clone(), updated));
                    }
                }
                leaders::DimensionEditorOutcome::Cancel => {}
            }
        }
        if let Some(mut editor) = view.roughness_editor.take()
            && let Some(page) = self.pages.get(editor.page_index)
        {
            match editor.show(ui, lang) {
                roughness::RoughnessEditorOutcome::Continue => view.roughness_editor = Some(editor),
                roughness::RoughnessEditorOutcome::Commit(updated) => {
                    if serde_json::to_value(&updated).ok() != serde_json::to_value(&editor.original).ok() {
                        pick = Some(DrawingAction::MoveDimension(page, editor.original.clone(), updated));
                    }
                }
                roughness::RoughnessEditorOutcome::Cancel => {}
            }
        }
        if let Some(mut editor) = view.overall_roughness_editor.take()
            && let Some(page) = self.pages.get(editor.page_index)
        {
            match editor.show(ui, lang) {
                roughness::OverallRoughnessEditorOutcome::Continue => view.overall_roughness_editor = Some(editor),
                roughness::OverallRoughnessEditorOutcome::Commit(overall) => {
                    pick = Some(DrawingAction::SetOverallRoughness(page, overall));
                }
                roughness::OverallRoughnessEditorOutcome::Cancel => {}
            }
        }
        if let Some(mut editor) = view.general_tolerance_editor.take()
            && let Some(page) = self.pages.get(editor.page_index)
        {
            match editor.show(ui, lang) {
                tolerance::GeneralToleranceEditorOutcome::Continue => view.general_tolerance_editor = Some(editor),
                tolerance::GeneralToleranceEditorOutcome::Commit(tolerance) => {
                    pick = Some(DrawingAction::SetGeneralTolerance(page, tolerance));
                }
                tolerance::GeneralToleranceEditorOutcome::Cancel => {}
            }
        }
        if let Some(mut editor) = view.hole_roughness_editor.take()
            && let Some(page) = self.pages.get(editor.page_index)
        {
            match editor.show(ui, lang) {
                roughness::HoleGroupRoughnessEditorOutcome::Continue => view.hole_roughness_editor = Some(editor),
                roughness::HoleGroupRoughnessEditorOutcome::Commit(key, designation) => {
                    pick = Some(DrawingAction::SetHoleGroupRoughness(page, key, designation));
                }
                roughness::HoleGroupRoughnessEditorOutcome::Cancel => {}
            }
        }
        if let Some(mut editor) = view.requirements_editor.take()
            && let Some(page) = self.pages.get(editor.page_index)
        {
            match editor.show(ui, rect, &mut view.canvas, lang, page) {
                leaders::RequirementsOutcome::Continue => {
                    view.requirements_editor = Some(editor);
                }
                leaders::RequirementsOutcome::Commit(lines) => {
                    if let Some((center, scale)) = editor.prev_canvas() {
                        view.canvas.restore(center, scale);
                    }
                    pick = Some(DrawingAction::SetTechnicalRequirements(page, lines));
                }
                leaders::RequirementsOutcome::Cancel => {
                    if let Some((center, scale)) = editor.prev_canvas() {
                        view.canvas.restore(center, scale);
                    }
                }
                leaders::RequirementsOutcome::SetAllReference(enabled) => {
                    if let Some((center, scale)) = editor.prev_canvas() {
                        view.canvas.restore(center, scale);
                    }
                    pick = Some(DrawingAction::SetAllDimensionsReference(page, enabled));
                }
                leaders::RequirementsOutcome::SyncReference => {
                    if let Some((center, scale)) = editor.prev_canvas() {
                        view.canvas.restore(center, scale);
                    }
                    pick = Some(DrawingAction::SyncReferenceTechnicalRequirements(page));
                }
            }
        }
        if let Some(mut editor) = view.title_block_editor.take() {
            match editor.show(ui, rect, &view.canvas, lang) {
                title_block_editor::TitleBlockOutcome::Continue => {
                    view.title_block_editor = Some(editor);
                }
                title_block_editor::TitleBlockOutcome::Commit(edit) => {
                    if let Some((center, scale)) = editor.prev_canvas() {
                        view.canvas.restore(center, scale);
                    }
                    pick = Some(DrawingAction::EditTitleBlock(edit));
                }
                title_block_editor::TitleBlockOutcome::Cancel => {
                    if let Some((center, scale)) = editor.prev_canvas() {
                        view.canvas.restore(center, scale);
                    }
                }
            }
        }
        if let Some(action) = pending_callout {
            view.pending_bend_callout_action = Some(action);
        }
        if let Some(action) = pending_hole_callout {
            view.pending_hole_callout_action = Some(action);
        }
        if let Some(action) = pending_hole {
            view.pending_hole_action = Some(action);
        }
        pick
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_page(
        &self,
        page: &DrawingPage,
        screen_colors: &BTreeMap<String, [u8; 3]>,
        dark_paper: bool,
        preview: Option<&DimensionOverlay>,
        painter: &egui::Painter,
        cap: &mut Option<egui::TextureHandle>,
        text_galleys: &mut crate::fonts::GalleyCache,
        point: impl Fn([f64; 2]) -> Pos2,
        scale: f32,
        pointer: Option<Pos2>,
        contour: Option<&std::ops::Range<usize>>,
        selected: impl Fn(TopoId) -> bool,
    ) -> Option<TopoId> {
        let pixels_per_point = painter.ctx().pixels_per_point();
        let pixel = pixels_per_point.recip();
        let mut pick = None;
        let mut distance = 6.0_f32.powi(2);
        let clip = painter.clip_rect();
        let color = |element| screen_color(page, screen_colors, element, dark_paper);
        for line in &page.sheet.lines {
            let [from, to] = line.stroke_endpoints().map(&point);
            let width = line.width_mm as f32 * scale;
            if clip.expand(width + pixel).intersects(Rect::from_two_pos(from, to)) {
                painter.line_segment([from, to], Stroke::new(width, color(line.element)));
            }
        }
        let caps_slot = painter.add(egui::Shape::Noop);
        let mut caps = egui::Mesh::default();
        let mut cap_points = HashSet::new();
        let mut chain_pts = Vec::new();
        // epaint uses its font atlas up to this physical radius.
        let small_cap_radius = 8.0 / libm::powf(2.0, 0.25) / pixels_per_point;
        let placed = page.strokes.iter().cloned().zip(&page.sources).enumerate().map(|(index, (stroke, &source))| {
            let source = if page.unfold.is_some() || contour.is_some_and(|range| range.contains(&index)) { source } else { None };
            (stroke, source, false)
        });
        let mut strokes =
            preview.into_iter().flat_map(|preview| page.preview_strokes(preview)).chain(placed.filter(|_| preview.is_none())).peekable();
        while let Some((stroke, source, active)) = strokes.next() {
            let width = stroke.width_mm as f32 * scale;
            let stroke_clip = clip.expand((width + pixel).max(if pointer.is_some() { 6.0 } else { 0.0 }));
            let ink = || if active || source.is_some_and(&selected) { SELECTED } else { color(stroke.element) };
            // Join consecutive butt-capped solid lines (section bends, leader elbows) without
            // allocating per frame for the common single-line / round-cap contour path.
            if let Some((a0, b0)) = butt_line(&stroke)
                && let Some((next_stroke, next_source, next_active)) = strokes.peek()
                && *next_source == source
                && *next_active == active
                && same_butt_style(&stroke, next_stroke)
                && let Some((nf, nt)) = butt_line(next_stroke)
                && let Some((p0, p1, p2)) = pair_join(a0, b0, nf, nt)
            {
                strokes.next();
                let mut pts = vec![point(p0), point(p1), point(p2)];
                let mut prev = p1;
                let mut tail = p2;
                while let Some((cand, cand_source, cand_active)) = strokes.peek()
                    && *cand_source == source
                    && *cand_active == active
                    && same_butt_style(&stroke, cand)
                    && let Some((cf, ct)) = butt_line(cand)
                {
                    let next_pt = if same_sheet_point(tail, cf) && not_hairpin(prev, tail, ct, -0.95) {
                        ct
                    } else if same_sheet_point(tail, ct) && not_hairpin(prev, tail, cf, -0.95) {
                        cf
                    } else {
                        break;
                    };
                    strokes.next();
                    prev = tail;
                    tail = next_pt;
                    pts.push(point(next_pt));
                }
                if pts.windows(2).any(|w| stroke_clip.intersects(Rect::from_two_pos(w[0], w[1]))) {
                    let ink = ink();
                    if let (Some(pointer), Some(id)) = (pointer, source) {
                        let near = path_distance_sq(pointer, &pts);
                        if near < distance {
                            pick = Some(id);
                            distance = near;
                        }
                    }
                    painter.add(egui::Shape::line(pts, Stroke::new(width, ink)));
                }
                continue;
            }
            let points = match stroke.geometry {
                Geometry::Triangle { points } => {
                    let points = points.map(&point);
                    let bounds = Rect::from_two_pos(points[0], points[1]).union(Rect::from_min_max(points[2], points[2]));
                    if stroke_clip.intersects(bounds) {
                        painter.add(egui::Shape::convex_polygon(points.to_vec(), ink(), Stroke::NONE));
                    }
                    continue;
                }
                Geometry::Line { from, to } => {
                    let [from, to] = [point(from), point(to)];
                    if !stroke_clip.intersects(Rect::from_two_pos(from, to)) {
                        continue;
                    }
                    if stroke.round_caps && from == to {
                        painter.circle_filled(from, width / 2.0, ink());
                        continue;
                    }
                    if let Some((start, mut tail)) = round_cap_line(&stroke)
                        && !active
                        && let Some((next_stroke, next_source, next_active)) = strokes.peek()
                        && *next_source == source
                        && *next_active == active
                        && same_round_cap_style(&stroke, next_stroke)
                        && let Some((nf, nt)) = round_cap_line(next_stroke)
                        && (same_sheet_point(tail, nf) || same_sheet_point(tail, nt))
                    {
                        let mut tail_screen = to;
                        let first_next = tail;
                        let mut prev = start;
                        chain_pts.clear();
                        chain_pts.push(from);
                        chain_pts.push(tail_screen);
                        let mut closed = false;
                        while let Some((cand, cand_source, cand_active)) = strokes.peek()
                            && *cand_source == source
                            && *cand_active == active
                            && same_round_cap_style(&stroke, cand)
                            && let Some((cf, ct)) = round_cap_line(cand)
                        {
                            let next = if same_sheet_point(tail, cf) {
                                ct
                            } else if same_sheet_point(tail, ct) {
                                cf
                            } else {
                                break;
                            };
                            let next_screen = point(next);
                            if !stroke_clip.intersects(Rect::from_two_pos(tail_screen, next_screen)) {
                                break;
                            }
                            if next_screen == tail_screen {
                                break;
                            }
                            if turn_below_cos(prev, tail, next, MIN_CHAIN_TURN_COS) {
                                break;
                            }
                            if same_sheet_point(next, start)
                                && chain_pts.len() + 1 >= 4
                                && turn_below_cos(tail, start, first_next, MIN_CHAIN_TURN_COS)
                            {
                                break;
                            }
                            strokes.next();
                            prev = tail;
                            tail = next;
                            tail_screen = next_screen;
                            chain_pts.push(next_screen);
                            if same_sheet_point(tail, start) && chain_pts.len() >= 4 {
                                closed = true;
                                break;
                            }
                        }
                        if chain_pts.len() >= 3 {
                            let ink = ink();
                            let pen = Stroke::new(width, ink);
                            if let (Some(pointer), Some(id)) = (pointer, source) {
                                for segment in chain_pts.windows(2) {
                                    if !stroke_clip.intersects(Rect::from_two_pos(segment[0], segment[1])) {
                                        continue;
                                    }
                                    let near = path_distance_sq(pointer, segment);
                                    if near < distance {
                                        pick = Some(id);
                                        distance = near;
                                    }
                                }
                            }
                            if closed {
                                chain_pts.pop();
                                paint_chain_caps(painter, &mut caps, &mut cap_points, &chain_pts, pen, ink, clip, pixel, small_cap_radius);
                                painter.add(egui::Shape::closed_line(chain_pts.clone(), pen));
                            } else {
                                paint_chain_caps(painter, &mut caps, &mut cap_points, &chain_pts, pen, ink, clip, pixel, small_cap_radius);
                                painter.add(egui::Shape::line(chain_pts.clone(), pen));
                            }
                            continue;
                        }
                    }
                    let ink = ink();
                    let pen = Stroke::new(width, ink);
                    if let (Some(pointer), Some(id)) = (pointer, source) {
                        let near = path_distance_sq(pointer, &[from, to]);
                        if near < distance {
                            pick = Some(id);
                            distance = near;
                        }
                    }
                    if active {
                        painter.line_segment([from, to], pen);
                    } else if stroke.dash_mm.is_empty() {
                        if stroke.round_caps {
                            paint_round_caps(painter, &mut caps, &mut cap_points, [from, to], pen, ink, clip, pixel, small_cap_radius);
                        }
                        painter.line_segment([from, to], pen);
                    } else {
                        dash(painter, &[from, to], pen, stroke.dash_mm, stroke.dash_phase_mm, scale);
                    }
                    continue;
                }
                Geometry::Arc { center, radius_mm, start_rad, sweep_rad } => {
                    let bounds = Rect::from_center_size(point(center), Vec2::splat(2.0 * radius_mm as f32 * scale));
                    if !stroke_clip.intersects(bounds) {
                        continue;
                    }
                    arc_points(center, radius_mm, start_rad, sweep_rad, &point)
                }
            };
            let ink = ink();
            let pen = Stroke::new(width, ink);
            if let (Some(pointer), Some(id)) = (pointer, source) {
                let near = path_distance_sq(pointer, &points);
                if near < distance {
                    pick = Some(id);
                    distance = near;
                }
            }
            if active && let [from, to] = points.as_slice() {
                painter.line_segment([*from, *to], pen);
            } else if stroke.dash_mm.is_empty() {
                if stroke.round_caps {
                    paint_round_caps(
                        painter,
                        &mut caps,
                        &mut cap_points,
                        [points[0], points[points.len() - 1]],
                        pen,
                        ink,
                        clip,
                        pixel,
                        small_cap_radius,
                    );
                }
                painter.add(egui::Shape::line(points, pen));
            } else {
                dash(painter, &points, pen, stroke.dash_mm, stroke.dash_phase_mm, scale);
            }
        }
        if !caps.is_empty() {
            caps.texture_id = cap.get_or_insert_with(|| cap_texture(painter.ctx())).id();
            painter.set(caps_slot, caps);
        }
        let mut families = BTreeMap::new();
        let placed = page.sheet.texts.iter().map(|text| (text, false));
        let texts = preview.into_iter().flat_map(|preview| page.preview_texts(preview)).chain(placed.filter(|_| preview.is_none()));
        for (text, active) in texts {
            let Ok(face) = self.fonts.resolve_style(&text.style) else { continue };
            let family = families.entry(face.hash().0).or_insert_with(|| crate::fonts::project_family(painter.ctx(), face));
            if let Some(family) = family {
                crate::fonts::paint_placed_cached(
                    painter,
                    face,
                    family.clone(),
                    text,
                    point(text.anchor),
                    scale,
                    if active { SELECTED } else { color(text.element) },
                    text_galleys,
                );
            }
        }
        pick
    }
}

// One reusable mask keeps large caps at two triangles throughout the zoom range.
const CAP_TEXTURE_SIZE: usize = 128;
const CAP_TEXTURE_RADIUS: f32 = CAP_TEXTURE_SIZE as f32 / 2.0 - 1.0;

fn cap_texture(ctx: &egui::Context) -> egui::TextureHandle {
    let mut image = egui::ColorImage::filled([CAP_TEXTURE_SIZE; 2], Color32::TRANSPARENT);
    let center = CAP_TEXTURE_SIZE as f32 / 2.0 - 0.5;
    for y in 0..CAP_TEXTURE_SIZE {
        for x in 0..CAP_TEXTURE_SIZE {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let coverage = (CAP_TEXTURE_RADIUS + 0.5 - libm::sqrtf(dx * dx + dy * dy)).clamp(0.0, 1.0);
            image[(x, y)] = Color32::from_white_alpha((255.0 * coverage).round() as u8);
        }
    }
    ctx.load_texture("drawing contour end", image, egui::TextureOptions::LINEAR)
}

fn add_cap(mesh: &mut egui::Mesh, center: Pos2, radius: f32, ink: Color32) {
    let side = radius * CAP_TEXTURE_SIZE as f32 / CAP_TEXTURE_RADIUS;
    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
    mesh.add_rect_with_uv(Rect::from_center_size(center, Vec2::splat(side)), uv, ink);
}

#[allow(clippy::too_many_arguments)]
fn paint_round_caps(
    painter: &egui::Painter,
    caps: &mut egui::Mesh,
    cap_points: &mut HashSet<(u32, u32, u32, Color32)>,
    ends: [Pos2; 2],
    pen: Stroke,
    ink: Color32,
    clip: Rect,
    pixel: f32,
    small_cap_radius: f32,
) {
    let radius = pen.width / 2.0;
    let cap_clip = clip.expand(radius + pixel);
    for center in ends {
        emit_round_cap(painter, caps, cap_points, center, radius, ink, cap_clip, small_cap_radius);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_chain_caps(
    painter: &egui::Painter,
    caps: &mut egui::Mesh,
    cap_points: &mut HashSet<(u32, u32, u32, Color32)>,
    points: &[Pos2],
    pen: Stroke,
    ink: Color32,
    clip: Rect,
    pixel: f32,
    small_cap_radius: f32,
) {
    let radius = pen.width / 2.0;
    let cap_clip = clip.expand(radius + pixel);
    for &center in points {
        emit_round_cap(painter, caps, cap_points, center, radius, ink, cap_clip, small_cap_radius);
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_round_cap(
    painter: &egui::Painter,
    caps: &mut egui::Mesh,
    cap_points: &mut HashSet<(u32, u32, u32, Color32)>,
    center: Pos2,
    radius: f32,
    ink: Color32,
    cap_clip: Rect,
    small_cap_radius: f32,
) {
    if !cap_clip.contains(center) {
        return;
    }
    if radius <= small_cap_radius {
        painter.circle_filled(center, radius, ink);
    } else if cap_points.insert((center.x.to_bits(), center.y.to_bits(), radius.to_bits(), ink)) {
        add_cap(caps, center, radius, ink);
    }
}

fn dash(painter: &egui::Painter, points: &[Pos2], pen: Stroke, pattern: &[f64], phase_mm: f64, scale: f32) {
    let count = if pattern.len().is_multiple_of(2) { pattern.len() } else { 2 * pattern.len() };
    let mut phase = phase_mm;
    let mut index = 0;
    while phase >= pattern[index % pattern.len()] {
        phase -= pattern[index % pattern.len()];
        index = (index + 1) % count;
    }
    let mut remaining = (pattern[index % pattern.len()] - phase) as f32 * scale;
    for pair in points.windows(2) {
        let segment = pair[1] - pair[0];
        let length = segment.length();
        let mut at = 0.0;
        while at < length {
            let step = remaining.min(length - at);
            if index % 2 == 0 && step > 0.0 {
                painter.line_segment([pair[0] + (at / length) * segment, pair[0] + ((at + step) / length) * segment], pen);
            }
            at += step;
            remaining -= step;
            if remaining <= 0.0 {
                index = (index + 1) % count;
                remaining = pattern[index % pattern.len()] as f32 * scale;
            }
        }
    }
}

/// Samples an arc for display and hit testing, with a screen-pixel chord sagitta of about 0.25 px.
pub(crate) fn arc_points(center: [f64; 2], radius: f64, start: f64, sweep: f64, point: impl Fn([f64; 2]) -> Pos2) -> Vec<Pos2> {
    use std::f64::consts::TAU;
    let center_px = point(center);
    let edge_px = point([center[0] + radius, center[1]]);
    let radius_px = (edge_px - center_px).length() as f64;
    let sagitta = 0.25;
    let per_turn = if radius_px.is_finite() && radius_px > sagitta {
        let step = 2.0 * libm::acos((1.0 - sagitta / radius_px).clamp(-1.0, 1.0));
        if step.is_finite() && step > 0.0 { (TAU / step).ceil() } else { 2.0 }
    } else {
        2.0
    };
    let sweep_mag = sweep.abs();
    let requested = (sweep_mag / TAU * per_turn).ceil();
    let count = if requested.is_finite() { requested.clamp(2.0, 2048.0) as u32 } else { 2 };
    let closed = sweep_mag == TAU;
    let mut points = Vec::with_capacity(count as usize + 1);
    for i in 0..=count {
        if closed && i == count {
            points.push(points[0]);
            continue;
        }
        let (sin, cos) = libm::sincos(start + sweep * f64::from(i) / f64::from(count));
        points.push(point([center[0] + radius * cos, center[1] + radius * sin]));
    }
    points
}

fn dimension_hit(page: &DrawingPage, local: [f64; 2], point: &impl Fn([f64; 2]) -> Pos2, scale: f32) -> Option<mcadr_model::drawing::DimensionHit> {
    const TOLERANCE_PX: f32 = 6.0;
    let tolerance_mm = f64::from(TOLERANCE_PX) / f64::from(scale.max(f32::EPSILON));
    let pointer = point(local);
    let mut best: Option<(u8, f32, usize)> = None;
    let consider = |priority: u8, distance: f32, index: usize, best: &mut Option<(u8, f32, usize)>| {
        let better = match *best {
            None => true,
            Some((best_priority, best_distance, _)) => priority < best_priority || (priority == best_priority && distance < best_distance),
        };
        if better {
            *best = Some((priority, distance, index));
        }
    };
    for (index, hit) in page.dimension_hits().iter().enumerate() {
        let mut text_distance: Option<f32> = None;
        for text_index in hit.texts() {
            let Some(text) = page.sheet.texts.get(text_index) else { continue };
            let (sin, cos) = libm::sincos(text.style.angle_deg.to_radians());
            let dx = local[0] - text.anchor[0];
            let dy = local[1] - text.anchor[1];
            let along = dx * cos + dy * sin;
            let across = -dx * sin + dy * cos;
            if along >= -tolerance_mm
                && along <= text.width_mm + tolerance_mm
                && across >= -tolerance_mm
                && across <= text.style.height_mm + tolerance_mm
            {
                let centre = [text.anchor[0] + cos * text.width_mm / 2.0, text.anchor[1] + sin * text.width_mm / 2.0];
                let distance = libm::hypot(local[0] - centre[0], local[1] - centre[1]) as f32;
                text_distance = Some(text_distance.map_or(distance, |current| current.min(distance)));
            }
        }
        if let Some(distance) = text_distance {
            consider(0, distance * distance, index, &mut best);
            continue;
        }
        let mut stroke_distance: Option<f32> = None;
        for stroke_index in hit.strokes.clone() {
            let Some(stroke) = page.strokes.get(stroke_index) else { continue };
            let points: Vec<Pos2> = match stroke.geometry {
                Geometry::Line { from, to } => vec![point(from), point(to)],
                Geometry::Triangle { points } => {
                    let screen = points.map(point);
                    vec![screen[0], screen[1], screen[2], screen[0]]
                }
                Geometry::Arc { center, radius_mm, start_rad, sweep_rad } => arc_points(center, radius_mm, start_rad, sweep_rad, point),
            };
            let distance = path_distance_sq(pointer, &points);
            if distance < stroke_distance.unwrap_or(f32::INFINITY) {
                stroke_distance = Some(distance);
            }
        }
        if let Some(distance) = stroke_distance
            && distance <= TOLERANCE_PX.powi(2)
        {
            consider(1, distance, index, &mut best);
        }
    }
    best.and_then(|(_, _, index)| page.dimension_hits().get(index).cloned())
}

pub(crate) fn path_distance_sq(at: Pos2, path: &[Pos2]) -> f32 {
    path.windows(2)
        .map(|p| {
            let segment = p[1] - p[0];
            let length = segment.length_sq();
            let t = if length > 0.0 { ((at - p[0]).dot(segment) / length).clamp(0.0, 1.0) } else { 0.0 };
            at.distance_sq(p[0] + t * segment)
        })
        .fold(f32::INFINITY, f32::min)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arc_points_adapts_to_screen_radius_and_stays_bounded() {
        let sample = |scale: f32| {
            let point = |p: [f64; 2]| egui::pos2(p[0] as f32 * scale, p[1] as f32 * scale);
            arc_points([0., 0.], 10., 0., std::f64::consts::PI, point)
        };
        let tiny = sample(1e-9);
        let near = sample(0.1);
        let mid = sample(10.0);
        let far = sample(1e7);
        assert!(near.len() < mid.len(), "near={} mid={}", near.len(), mid.len());
        assert!(mid.len() < far.len(), "mid={} far={}", mid.len(), far.len());
        assert!((3..=2049).contains(&tiny.len()), "tiny={}", tiny.len());
        assert!(far.len() <= 2049, "far={}", far.len());
        let point = |p: [f64; 2]| egui::pos2(p[0] as f32 * 100., p[1] as f32 * 100.);
        let circle = arc_points([0., 0.], 10., 0., std::f64::consts::TAU, point);
        assert!(circle.len() >= 3);
        assert_eq!(circle.first(), circle.last());
        assert!(circle.windows(2).all(|pair| pair[0].distance(pair[1]) > 0.0));
    }

    #[test]
    fn standalone_relink_previews_all_sheets_before_saving() {
        use std::fs;
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/drawings/variants");
        let dir = std::env::temp_dir().join(format!("mcadr-ui-relink-{}", std::process::id()));
        let sheets = dir.join("sheets");
        fs::create_dir_all(&sheets).unwrap();
        let path = sheets.join("example.drawing.json");
        let moved = dir.join("moved.json");
        let wrong = sheets.join("b.json");
        fs::copy(fixtures.join("example.drawing.json"), &path).unwrap();
        fs::copy(fixtures.join("a.json"), &moved).unwrap();
        fs::copy(fixtures.join("b.json"), &wrong).unwrap();
        let original = fs::read(&path).unwrap();
        let mut session = DrawingSession::open(&path).unwrap();
        let base = session.doc().clone();
        let sources = OpenModels::default();
        let old = Path::new("a.json");
        let partial = Standalone::load(&path, &sources).unwrap();
        assert_eq!(partial.warnings.len(), 1);
        assert!(partial.warnings[old].len() >= 3);
        assert!(Replacement::prepare(&path, &base, old, &wrong, &sources).is_err());
        let mut drawing = Standalone::open(path.clone(), egui::Context::default(), OpenModels::default());
        wait_for_preview(&mut drawing);
        drawing.replacement = Some(Replacement::prepare(&path, &base, old, &moved, &sources).unwrap());
        drawing.rename_sheet(0, "renamed").unwrap();
        assert!(drawing.replacement.is_none(), "a stale preview must not overwrite the rename");
        let (_tx, rx) = std::sync::mpsc::channel();
        drawing.checking = Some(rx);
        drawing.undo().unwrap();
        assert!(drawing.checking.is_none(), "undo invalidates an in-flight replacement");
        let candidate = Replacement::prepare(&path, &base, old, &moved, &sources).unwrap();
        assert!(candidate.drawing.warnings.is_empty());
        assert_eq!(candidate.drawing.preview.pages.len(), 2);
        assert_eq!(fs::read(&path).unwrap(), original);
        fs::write(&path, b"external edit").unwrap();
        assert_eq!(candidate.save(&path, &mut session, "changed").unwrap_err(), "changed");
        assert_eq!(fs::read(&path).unwrap(), b"external edit");
        assert!(!session.is_modified() && !session.can_undo());
        fs::write(&path, original).unwrap();
        candidate.save(&path, &mut session, "changed").unwrap();
        assert!(!session.is_modified() && session.can_undo());
        assert!(Standalone::load(&path, &sources).unwrap().warnings.is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn standalone_warns_about_missing_linked_sketch_source_and_keeps_local_fragment_editable() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("mcadr-ui-linked-sketch-missing-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let model = dir.join("part.json");
        let text = r#"{"format":"mcadr/1","features":[{"name":"outline","op":"sketch","sketch":{"points":{"o":[0,0]},"circles":{"c":{"center":"o","diameter":10}}}}]}"#;
        fs::write(&model, text).unwrap();
        let parsed = mcadr_model::parse_doc(text).unwrap();
        let id = parsed.graph(None).unwrap().nodes().iter().find(|node| node.name == "outline").unwrap().id;
        let path = dir.join("sheet.drawing.json");
        let mut session = DrawingSession::new_empty(&path).unwrap();
        let local = session.create_local_sketch().unwrap();
        session
            .edit_local_sketch(
                &local,
                serde_json::json!({"points": {"a": [0, 0], "b": [12, 0]}, "lines": {"l": {"from": "a", "to": "b"}}}).as_object().unwrap(),
            )
            .unwrap();
        session.place_local_fragment(0, &local, [100., 100.], 1.0).unwrap();
        let view = mcadr_model::drawing::SketchView::new(&path, &model, None, mcadr_model::drawing::ViewReference(id), [50., 120.], 1.0).unwrap();
        session.place_sketch_view(0, view).unwrap();
        session.save().unwrap();
        fs::remove_file(&model).unwrap();
        let line_lengths = |drawing: &LoadedDrawing| {
            let mut lengths: Vec<f64> = drawing.preview.pages[0]
                .strokes
                .iter()
                .filter_map(|stroke| match stroke.geometry {
                    mcadr_drawing::pdf::Geometry::Line { from, to } => Some(libm::hypot(to[0] - from[0], to[1] - from[1])),
                    _ => None,
                })
                .collect();
            lengths.sort_by(f64::total_cmp);
            lengths
        };
        let loaded = Standalone::load(&path, &OpenModels::default()).unwrap();
        assert_eq!(loaded.warnings.len(), 1);
        assert!(loaded.warnings[Path::new("part.json")][0].contains("sketch"));
        assert_eq!(line_lengths(&loaded), [12.0]);

        let mut reopened = DrawingSession::open(&path).unwrap();
        reopened.edit_local_sketch(&local, serde_json::json!({"points": {"b": [18, 0]}}).as_object().unwrap()).unwrap();
        reopened.save().unwrap();
        let loaded = Standalone::load(&path, &OpenModels::default()).unwrap();
        assert_eq!(line_lengths(&loaded), [18.0]);
        assert_eq!(loaded.warnings[Path::new("part.json")].len(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    fn wait_for_preview(drawing: &mut Standalone) {
        drawing.wait_preview();
        assert!(drawing.pending.is_none(), "preview did not finish");
    }

    fn run_show(drawing: &mut Standalone, ctx: &egui::Context) {
        let lang = crate::i18n::I18n::of("en");
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 700.0))), ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| {
            drawing.show(ui, &Default::default(), &lang, OpenModels::default);
        });
        output.textures_delta.clear();
    }

    #[test]
    fn standalone_window_reuses_projection_geometry_for_move_and_undo() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/drawings/variants/example.drawing.json");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let first = drawing.loaded.as_ref().unwrap().as_ref().unwrap().projections;
        assert!(first.0 > 0, "the first window preview computes projections");

        drawing
            .session_edit(|session| {
                session.edit(|doc| {
                    let views = doc.sheets_mut()[0]["metadata"][VIEWS_KEY].as_array_mut().unwrap();
                    let origin = views[0]["origin"].as_array_mut().unwrap();
                    origin[0] = serde_json::json!(origin[0].as_f64().unwrap() + 5.0);
                    Ok(())
                })
            })
            .unwrap();
        run_show(&mut drawing, &ctx);
        wait_for_preview(&mut drawing);
        let moved = drawing.loaded.as_ref().unwrap().as_ref().unwrap().projections;
        assert_eq!(moved.0, 0, "moving a view in the window must not re-project");
        assert!(moved.1 > 0);

        drawing.undo().unwrap();
        run_show(&mut drawing, &ctx);
        wait_for_preview(&mut drawing);
        let undone = drawing.loaded.as_ref().unwrap().as_ref().unwrap().projections;
        assert_eq!(undone.0, 0, "undo in the window must not re-project");
        assert!(undone.1 > 0);
    }

    #[test]
    fn standalone_session_edits_refresh_preview_save_undo_and_redo() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("mcadr-ui-standalone-session-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("standalone.drawing.json");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/drawings/standalone.drawing.json");
        fs::copy(fixture, &path).unwrap();
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path.clone(), ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        assert!(drawing.session().is_some());
        assert_eq!(drawing.doc().unwrap().sheets().len(), 1);
        assert!(!drawing.is_modified());
        assert_eq!(drawing.loaded.as_ref().unwrap().as_ref().unwrap().preview.pages.len(), 1);

        assert_eq!(drawing.add_sheet("ESKD", "A3").unwrap(), 1);
        assert!(drawing.is_modified() && drawing.can_undo() && !drawing.can_redo());
        run_show(&mut drawing, &ctx);
        wait_for_preview(&mut drawing);
        assert_eq!(drawing.loaded.as_ref().unwrap().as_ref().unwrap().preview.pages.len(), 2);

        drawing.rename_sheet(0, "main").unwrap();
        drawing.update_sheet_format(0, "A3", Some("landscape")).unwrap();
        run_show(&mut drawing, &ctx);
        wait_for_preview(&mut drawing);
        let page = &drawing.loaded.as_ref().unwrap().as_ref().unwrap().preview.pages[0];
        assert_eq!(page.name, "main");
        assert_eq!(page.sheet.format, "A3");
        assert!(page.sheet.size_mm[0] > page.sheet.size_mm[1]);

        let before = drawing.doc().unwrap().sheets().to_vec();
        assert!(drawing.update_sheet_format(0, "B5", None).is_err());
        assert!(drawing.rename_sheet(0, "sheet2").is_err());
        assert_eq!(drawing.doc().unwrap().sheets(), before.as_slice());
        assert!(drawing.error.as_deref().is_some_and(|error| error.contains("already exists")));

        drawing.save().unwrap();
        assert!(!drawing.is_modified());
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["sheets"].as_array().unwrap().len(), 2);
        assert_eq!(saved["sheets"][0]["name"], "main");

        drawing.undo().unwrap();
        assert!(drawing.is_modified() && drawing.can_redo());
        run_show(&mut drawing, &ctx);
        wait_for_preview(&mut drawing);
        assert_eq!(drawing.loaded.as_ref().unwrap().as_ref().unwrap().preview.pages[0].sheet.format, "A4");
        drawing.redo().unwrap();
        assert!(!drawing.is_modified());
        run_show(&mut drawing, &ctx);
        wait_for_preview(&mut drawing);
        let page = &drawing.loaded.as_ref().unwrap().as_ref().unwrap().preview.pages[0];
        assert_eq!(page.name, "main");
        assert_eq!(page.sheet.format, "A3");

        drawing.remove_sheet(1).unwrap();
        let only = drawing.doc().unwrap().sheets().to_vec();
        assert!(drawing.remove_sheet(0).is_err());
        assert_eq!(drawing.doc().unwrap().sheets(), only.as_slice());
        assert_eq!(only.len(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn standalone_keeps_all_sheets_on_one_canvas() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/drawings/variants/example.drawing.json");
        let drawing = Standalone::load(&path, &OpenModels::default()).unwrap();
        assert!(drawing.warnings.is_empty());
        let pages = &drawing.preview.pages;
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].sheet.origin_x_mm, 0.0);
        assert_eq!(pages[1].sheet.origin_x_mm, pages[0].sheet.size_mm[0]);
    }

    #[test]
    fn standalone_panel_shows_only_the_canvas_and_refresh() {
        use egui_kittest::kittest::Queryable;
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/drawings/standalone.drawing.json");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let lang = crate::i18n::I18n::of("en");
        let mut h = egui_kittest::Harness::builder().with_size([900.0, 700.0]).build_ui_state(
            |ui, drawing: &mut Standalone| {
                drawing.show(ui, &Default::default(), &lang, OpenModels::default);
            },
            drawing,
        );
        h.run();
        for absent in [
            "Refresh drawing",
            "standalone.drawing.json",
            "Add sheet",
            "Remove sheet",
            "Rename",
            "Standard",
            "Format",
            "Orientation",
            "Save",
            "Undo",
            "Redo",
            "Views",
            "Dimensions",
            "Create view",
            "Linear dimension",
        ] {
            assert!(h.query_by_label(absent).is_none(), "{absent}");
        }
        let section = h.into_state();
        let mut h = egui_kittest::Harness::builder().with_size([360.0, 700.0]).build_ui_state(
            |ui, drawing: &mut Standalone| {
                drawing.document_section(ui, &lang, |_| None, OpenModels::default);
            },
            section,
        );
        h.run();
        assert!(h.query_by_label("Refresh drawing").is_some());
        assert!(h.query_by_label("standalone.drawing.json").is_some());
        for absent in ["Add sheet", "Remove sheet", "Rename", "Standard", "Create view", "Linear dimension"] {
            assert!(h.query_by_label(absent).is_none(), "{absent}");
        }
        let _ = h.into_state();
    }

    #[test]
    fn adding_a_sheet_after_picking_a_view_keeps_the_new_sheet_selected() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/drawings/variants/example.drawing.json");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        drawing.select_view(0, DimensionView::Front);
        let added = drawing.add_sheet_copy().unwrap();
        run_show(&mut drawing, &ctx);
        wait_for_preview(&mut drawing);
        run_show(&mut drawing, &ctx);
        assert_eq!(drawing.selection(), None);
        assert_eq!(drawing.selected_sheet(), added);
        drawing.remove_selected_sheet().unwrap();
        assert_eq!(drawing.doc().unwrap().sheets()[0]["name"], "part");
    }

    #[test]
    fn standalone_dimension_records_one_step_on_the_picked_sheet() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/drawings/variants/example.drawing.json");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let before = drawing.doc().unwrap().sheets().to_vec();
        let mut dimension = DrawingAnnotation::deserialize(&before[1]["metadata"][METADATA_KEY][0]).unwrap();
        dimension.set_placement([24., 225.]);
        drawing.add_dimension("compare", dimension).unwrap();
        assert_eq!(drawing.selected_sheet(), 1);
        assert_eq!(drawing.selection().unwrap().1, DimensionView::Instance(1));
        assert!(drawing.is_modified());
        let after = drawing.doc().unwrap().sheets().to_vec();
        assert_eq!(after[0], before[0]);
        assert_eq!(after[1]["metadata"][METADATA_KEY].as_array().unwrap().len(), 4);
        drawing.undo().unwrap();
        assert!(!drawing.is_modified());
        assert_eq!(drawing.doc().unwrap().sheets(), before);
        drawing.redo().unwrap();
        assert_eq!(drawing.doc().unwrap().sheets(), after);
        run_show(&mut drawing, &ctx);
        wait_for_preview(&mut drawing);
        assert!(drawing.pages()[1].unresolved_dimensions.is_empty());
    }

    #[test]
    fn attached_section_detaches_only_when_moved_across_its_link_axis() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("mcadr-section-detach-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        fs::copy(root.join("tests/drawings/flange-drill.json"), dir.join("flange-drill.json")).unwrap();
        let mut drawing: Value = serde_json::from_str(&fs::read_to_string(root.join("tests/drawings/flange-section.drawing.json")).unwrap()).unwrap();
        let view = &mut drawing["sheets"][0]["metadata"][VIEWS_KEY][1];
        view["side"] = serde_json::json!("below");
        view["origin"] = serde_json::json!([60.0, 80.0]);
        let path = dir.join("section.drawing.json");
        fs::write(&path, serde_json::to_vec_pretty(&drawing).unwrap()).unwrap();
        let doc = DrawingDocument::open(&path).unwrap();
        let page = DrawingPreview::default().render(&doc).unwrap().pages.remove(0);
        let section_key = DimensionView::Instance(2);
        let parent_key = DimensionView::Instance(1);
        let section = page.views.iter().find(|view| view.key() == section_key).unwrap();
        assert_eq!(section.side, Some(mcadr_model::drawing::ProjectionSide::Below));
        assert!(!section.detached);
        assert_eq!(section.origin[0], page.views.iter().find(|view| view.key() == parent_key).unwrap().origin[0]);

        let horizontal = detached_for_move(&page, section_key, [1.0, 0.0], false);
        assert!(horizontal.contains(&section_key), "moving a section along its aligned axis detaches it");
        let vertical = detached_for_move(&page, section_key, [0.0, 1.0], false);
        assert!(vertical.is_empty(), "moving a section along the projection direction keeps the link");
        let moved = moved_views(&page, &BTreeSet::from([section_key]), [1.0, 0.0], &horizontal);
        let moved_section = moved.iter().find(|view| view.key() == section_key).unwrap();
        assert!(moved_section.detached);
        assert_eq!(moved_section.origin[0], section.origin[0] + 1.0);

        let parent_detach = detached_for_move(&page, parent_key, [1.0, 0.0], false);
        assert!(parent_detach.contains(&section_key), "moving the parent alone detaches the aligned section");
        assert!(detached_for_move(&page, parent_key, [1.0, 0.0], true).is_empty(), "moving the whole family keeps attachments");
        fs::remove_dir_all(dir).unwrap();
    }

    fn scaling_fixture(tag: &str) -> (PathBuf, PathBuf) {
        use std::fs;
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/drawings/variants");
        let dir = std::env::temp_dir().join(format!("mcadr-ui-scale-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::copy(fixtures.join("a.json"), dir.join("a.json")).unwrap();
        let example: Value = serde_json::from_str(&fs::read_to_string(fixtures.join("example.drawing.json")).unwrap()).unwrap();
        let source = example["sheets"][1]["metadata"][VIEWS_KEY][0]["source"].clone();
        let dimension = example["sheets"][1]["metadata"][METADATA_KEY][0].clone();
        let drawing = serde_json::json!({
            "format": "mcadr-drawing/1",
            "sheets": [{
                "name": "scale",
                "op": "drawing_sheet",
                "standard": "ESKD",
                "format": "A4",
                "properties": {"designation": "А.003", "title": "Scale", "scale": "1:1"},
                "metadata": {
                    VIEWS_KEY: [
                        {"direction": "front", "id": 1, "origin": [37.0, 211.0], "scale": 1.0, "source": source},
                        {"direction": "top", "parent": {"instance": 1}, "id": 2, "origin": [37.0, 163.0], "scale": 1.0},
                        {"direction": "left", "parent": {"instance": 1}, "id": 3, "detached": true, "origin": [150.0, 120.0], "scale": 1.0},
                        {"direction": "front", "id": 4, "origin": [120.0, 60.0], "scale": 1.0, "source": source}
                    ],
                    METADATA_KEY: [dimension],
                    TECHNICAL_REQUIREMENTS_KEY: ["keep me"]
                }
            }]
        });
        let path = dir.join("scaling.drawing.json");
        fs::write(&path, serde_json::to_string_pretty(&drawing).unwrap()).unwrap();
        (dir, path)
    }

    fn projected_centre(page: &DrawingPage, view: &mcadr_model::drawing::DrawingView) -> [f64; 2] {
        let [w, h] = page.view_projection(view).unwrap().view_size(view);
        [view.origin[0] + w / 2.0, view.origin[1] + h / 2.0]
    }

    fn view_centre(page: &DrawingPage, key: mcadr_model::drawing::dimensions::DimensionView) -> [f64; 2] {
        let view = page.views.iter().find(|view| view.key() == key).unwrap();
        projected_centre(page, view)
    }

    #[test]
    fn standalone_scaling_centres_views_undoes_and_saves_at_quarter_scale() {
        use mcadr_model::drawing::dimensions::DimensionView;
        use std::fs;
        let (dir, path) = scaling_fixture("standalone");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path.clone(), ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        assert!(drawing.error_text().is_none(), "{:?}", drawing.error_text());
        drawing.select_view(0, DimensionView::Instance(1));
        let keys = [DimensionView::Instance(1), DimensionView::Instance(2), DimensionView::Instance(3)];
        let initial_centres = keys.map(|key| view_centre(&drawing.pages()[0], key));
        let initial_views = drawing.pages()[0].views.clone();
        let initial_sheet = drawing.doc().unwrap().sheets()[0].clone();
        let initial_dimension = serde_json::from_value::<DrawingAnnotation>(initial_sheet["metadata"][METADATA_KEY][0].clone()).unwrap();

        drawing.scale_selected_view(4.0).unwrap();
        assert!(drawing.is_modified() && drawing.can_undo() && !drawing.can_redo());
        run_show(&mut drawing, &ctx);
        wait_for_preview(&mut drawing);
        let page = &drawing.pages()[0];
        for (key, centre) in keys.iter().zip(initial_centres) {
            let view = page.views.iter().find(|view| view.key() == *key).unwrap();
            assert_eq!(view.scale, 4.0);
            assert_eq!(projected_centre(page, view), centre);
        }
        let root = page.views.iter().find(|view| view.key() == DimensionView::Instance(1)).unwrap();
        let child = page.views.iter().find(|view| view.key() == DimensionView::Instance(2)).unwrap();
        let detached = page.views.iter().find(|view| view.key() == DimensionView::Instance(3)).unwrap();
        assert_eq!((root.id, root.parent, root.detached), (Some(1), None, false));
        assert_eq!((child.id, child.parent, child.detached), (Some(2), Some(DimensionView::Instance(1)), false));
        assert_eq!((detached.id, detached.parent, detached.detached), (Some(3), Some(DimensionView::Instance(1)), true));
        assert_eq!(root.origin[0], child.origin[0], "aligned child stays aligned with its parent");
        let unrelated = page.views.iter().find(|view| view.key() == DimensionView::Instance(4)).unwrap();
        assert_eq!(*unrelated, *initial_views.iter().find(|view| view.key() == DimensionView::Instance(4)).unwrap());
        let scaled_sheet = drawing.doc().unwrap().sheets()[0].clone();
        let raw_views = scaled_sheet["metadata"][VIEWS_KEY].as_array().unwrap();
        let initial_raw_views = initial_sheet["metadata"][VIEWS_KEY].as_array().unwrap();
        assert_eq!(raw_views[0]["source"], initial_raw_views[0]["source"]);
        assert_eq!(raw_views[1]["parent"], serde_json::json!({"instance": 1}));
        assert_eq!(raw_views[2]["detached"], serde_json::json!(true));
        assert_eq!(scaled_sheet["properties"], initial_sheet["properties"]);
        assert_eq!(scaled_sheet["metadata"][TECHNICAL_REQUIREMENTS_KEY], initial_sheet["metadata"][TECHNICAL_REQUIREMENTS_KEY]);
        let scaled_dimension = serde_json::from_value::<DrawingAnnotation>(scaled_sheet["metadata"][METADATA_KEY][0].clone()).unwrap();
        assert_eq!(
            scaled_dimension.placement(),
            initial_dimension.placement(),
            "scaling must leave the manual annotation placement in sheet millimetres"
        );

        drawing.undo().unwrap();
        assert!(!drawing.is_modified() && !drawing.can_undo() && drawing.can_redo());
        assert_eq!(drawing.doc().unwrap().sheets()[0], initial_sheet);
        run_show(&mut drawing, &ctx);
        wait_for_preview(&mut drawing);
        for (key, centre) in keys.iter().zip(initial_centres) {
            assert_eq!(view_centre(&drawing.pages()[0], *key), centre);
        }

        drawing.redo().unwrap();
        assert_eq!(drawing.doc().unwrap().sheets()[0], scaled_sheet);
        run_show(&mut drawing, &ctx);
        wait_for_preview(&mut drawing);
        for (key, centre) in keys.iter().zip(initial_centres) {
            let view = drawing.pages()[0].views.iter().find(|view| view.key() == *key).unwrap();
            assert_eq!(view.scale, 4.0);
            assert_eq!(projected_centre(&drawing.pages()[0], view), centre);
        }

        drawing.save().unwrap();
        assert!(!drawing.is_modified());
        let mut reopened = Standalone::open(path.clone(), ctx, OpenModels::default());
        wait_for_preview(&mut reopened);
        let page = &reopened.pages()[0];
        for (key, centre) in keys.iter().zip(initial_centres) {
            let view = page.views.iter().find(|view| view.key() == *key).unwrap();
            assert_eq!(view.scale, 4.0);
            assert_eq!(projected_centre(page, view), centre);
        }
        let reopened_sheet = reopened.doc().unwrap().sheets()[0].clone();
        let reopened_dimension = serde_json::from_value::<DrawingAnnotation>(reopened_sheet["metadata"][METADATA_KEY][0].clone()).unwrap();
        assert_eq!(reopened_dimension.placement(), initial_dimension.placement());
        assert_eq!(reopened_sheet["metadata"][TECHNICAL_REQUIREMENTS_KEY], serde_json::json!(["keep me"]));
        let saved: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["sheets"][0]["metadata"][VIEWS_KEY][0]["scale"], serde_json::json!(4.0));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn standalone_scales_selected_view_and_its_children_in_the_session() {
        use mcadr_model::drawing::dimensions::DimensionView;
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/drawings/variants/example.drawing.json");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx, OpenModels::default());
        wait_for_preview(&mut drawing);
        drawing.select_view(0, DimensionView::Front);
        drawing.scale_selected_view(1.0).unwrap();
        assert!(drawing.is_modified());
        let sheet = &drawing.doc().unwrap().sheets()[0];
        let views = sheet["metadata"][VIEWS_KEY].as_array().unwrap();
        assert_eq!(views[0]["scale"], serde_json::json!(1.0));
        assert_eq!(views[0]["source"]["document"], serde_json::json!("a.json"));
        assert_eq!(views[1]["scale"], serde_json::json!(1.0));
        assert_eq!(views[0]["direction"], serde_json::json!("front"));
        drawing.undo().unwrap();
        let sheet = &drawing.doc().unwrap().sheets()[0];
        let views = sheet["metadata"][VIEWS_KEY].as_array().unwrap();
        assert_eq!(views[0]["scale"], serde_json::json!(0.5));
        assert_eq!(views[1]["scale"], serde_json::json!(0.5));
    }

    #[test]
    fn clicking_a_view_on_the_second_sheet_and_then_blank_paper() {
        use mcadr_model::drawing::dimensions::DimensionView;
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/drawings/variants/example.drawing.json");
        let loaded = Standalone::load(&path, &OpenModels::default()).unwrap();
        let ctx = egui::Context::default();
        let mut view = DrawingView::default();
        let mut frame = |click: Option<[f64; 2]>| {
            let mut input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100., 750.))), ..Default::default() };
            if let Some(at) = click {
                let pos = view.canvas.screen(input.screen_rect.unwrap(), at);
                input.events.push(egui::Event::PointerMoved(pos));
                for pressed in [true, false] {
                    input.events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    });
                }
            }
            let mut output = ctx.run_ui(input, |ui| {
                loaded.preview.show(ui, &mut view, &Default::default(), &Default::default(), |_, _| false);
            });
            output.textures_delta.clear();
            (view.selected_view, view.selected_edge)
        };
        let key = DimensionView::Instance(2);
        let page = &loaded.preview.pages[1];
        let annotation_clear = |point: [f64; 2]| {
            let screen_point = Pos2::new(point[0] as f32, point[1] as f32);
            page.dimension_hits().iter().all(|hit| {
                let text_clear = hit.texts().all(|index| {
                    let Some(text) = page.sheet.texts.get(index) else { return true };
                    let center = text_center_mm(text);
                    (point[0] - center[0]).abs() > text.width_mm * 0.5 + 8.0 || (point[1] - center[1]).abs() > text.style.height_mm * 0.5 + 8.0
                });
                let stroke_clear = hit.strokes.clone().all(|index| {
                    let Some(stroke) = page.strokes.get(index) else { return true };
                    let Geometry::Line { from, to } = stroke.geometry else { return true };
                    let points = [Pos2::new(from[0] as f32, from[1] as f32), Pos2::new(to[0] as f32, to[1] as f32)];
                    path_distance_sq(screen_point, &points) > 8.0 * 8.0
                });
                text_clear && stroke_clear
            })
        };
        let (at, edge) = page.targets[&key]
            .contour
            .clone()
            .find_map(|i| {
                let Geometry::Line { from, to } = page.strokes[i].geometry else { return None };
                let point = [f64::midpoint(from[0], to[0]), f64::midpoint(from[1], to[1])];
                ((from[0] - to[0]).abs() > 20. && annotation_clear(point))
                    .then(|| ([page.sheet.origin_x_mm + point[0], point[1]], page.sources[i].unwrap()))
            })
            .unwrap();
        assert_eq!(frame(None), (None, None));
        assert_eq!(frame(Some(at)), (Some((1, key)), Some(edge)));
        assert_eq!(frame(Some([210. + 135., 225.])), (Some((1, key)), None));
        assert_eq!(frame(Some([210. + 25., 135.])), (None, None));
    }

    #[test]
    fn preview_refreshes_after_accepting_a_standard_and_undoing_it() {
        use serde_json::json;
        let mut session = mcadr_model::Session::default();
        session.execute("add", &json!({"name":"sheet","op":"drawing_sheet","standard":"ESKD","format":"A4"})).unwrap();
        let mut snapshot = session.graph().nodes()[0].metadata[STANDARD_KEY].clone();
        snapshot["strokes_mm"]["thick"] = json!(0.99);
        session.execute("edit_metadata", &json!({"name":"sheet","target":"feature","set":{(STANDARD_KEY):snapshot}})).unwrap();
        let mut cache = Cache::default();
        let changed = |cache: &mut Cache, s: &mcadr_model::Session| {
            let preview = cache.update(s);
            !preview.as_ref().as_ref().unwrap().pages[0].standard_changes.as_ref().unwrap().is_empty()
        };
        assert!(changed(&mut cache, &session));
        session.execute("update_sheet_standard", &json!({"sheet":"sheet"})).unwrap();
        assert!(!changed(&mut cache, &session));
        session.execute("undo", &json!({})).unwrap();
        assert!(changed(&mut cache, &session));
    }

    #[test]
    fn preview_tracks_sheet_metadata_and_independent_table_parameters() {
        use serde_json::json;
        let mut session = mcadr_model::Session::default();
        session.execute("add", &json!({"name":"sheet", "op":"drawing_sheet", "standard":"ESKD","format":"A4"})).unwrap();
        let mut cache = Cache::default();
        let preview = |cache: &mut Cache, session: &mcadr_model::Session| {
            let result = cache.update(session);
            let page = &result.as_ref().as_ref().unwrap().pages[0];
            (page.technical_requirements.clone(), page.table_rows.clone())
        };
        assert_eq!(preview(&mut cache, &session), (vec![], vec![]));
        session.execute("set_technical_requirements", &json!({"sheet":"sheet","lines":["Ø12"]})).unwrap();
        assert_eq!(preview(&mut cache, &session).0, ["Ø12"]);
        session.execute("undo", &json!({})).unwrap();
        assert_eq!(preview(&mut cache, &session), (vec![], vec![]));
        session.execute("set_parameter", &json!({"name":"length","value":10})).unwrap();
        let mut data = json!({"sheet":"sheet", "table":{"source":"parameters","template":{"columns_mm":[40,40],"rows_mm":[8]}}});
        session.execute("set_sheet_table", &data).unwrap();
        assert_eq!(preview(&mut cache, &session).1[0].values, ["length", "10"]);
        session.execute("set_parameter", &json!({"name":"length","value":20})).unwrap();
        assert_eq!(preview(&mut cache, &session).1[0].values, ["length", "20"]);
        data["table"]["template"]["columns_mm"] = json!([1000]);
        assert!(session.execute("set_sheet_table", &data).is_err());
        assert_eq!(preview(&mut cache, &session).1[0].values, ["length", "20"]);
        session.execute("set_sheet_table", &json!({"sheet":"sheet","table":null})).unwrap();
        assert_eq!(preview(&mut cache, &session), (vec![], vec![]));
    }

    #[test]
    fn designed_form_and_requirements_follow_title_into_preview_and_pdf() {
        use crate::table_designer::{TableDesignerState, show_table_designer};
        use mcadr_drawing::sheet::{BorderStyle, CellBorders};
        use serde_json::json;
        let root = std::env::temp_dir().join(format!("mcadr-form1-{}", std::process::id()));
        let mut standard = mcadr_model::drawing::load_standard("ESKD", None).unwrap();
        standard.name = "Linked".into();
        let form = standard.title_blocks.get_mut("form1").unwrap();
        let cell = form.cells.iter_mut().find(|c| c.text == "{material}").unwrap();
        cell.text = "Лист [Б-ПН-2,0 | 08пс]".into();
        cell.borders = Some(CellBorders { top: Some(BorderStyle::Thin), right: Some(BorderStyle::Thick), ..Default::default() });
        let at = (cell.row, cell.col);
        let mut state = TableDesignerState { selected: at, anchor: at, ..Default::default() };
        let ctx = egui::Context::default();
        let input = || egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200., 900.))), ..Default::default() };
        let mut designer = ctx.run_ui(input(), |ui| {
            show_table_designer(ui, &mut state, form, standard.strokes_mm, &crate::i18n::I18n::of("ru"));
        });
        designer.textures_delta.clear();
        assert!(form.cells.iter().any(|c| (c.row, c.col) == at && c.rich.is_some()));
        mcadr_model::library::save_drawing_settings(&json!(standard), None, Some(&root)).unwrap();
        let graph=mcadr_model::parse(&json!({"format":"mcadr/1","features":[
            {"name":"drawing","op":"drawing_sheet","format":"A4","standard":"Linked","metadata":{(TECHNICAL_REQUIREMENTS_KEY):["{title} ±0,2","Ø10"]}}
        ]}).to_string()).unwrap();
        let evaluation = mcadr_graph::Evaluator::default().evaluate(&graph);
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let render = |title: &str| {
            mcadr_model::drawing::layout_graph_sheets(
                &graph,
                &evaluation,
                Some(&root),
                &std::collections::BTreeMap::from([("title".into(), title.into())]),
                &fonts,
            )
            .unwrap()
        };
        let old = render("Крышка");
        let pages = render("Плита");
        assert_ne!(old[0].sheet.hash, pages[0].sheet.hash);
        let sheet = &pages[0].sheet;
        for text in ["Б-ПН-2,0", "08пс", "1 Плита ±0,2", "2 Ø10"] {
            assert!(sheet.texts.iter().any(|t| t.text == text), "{text}");
        }
        let pdf = mcadr_drawing::pdf::export(&[mcadr_drawing::pdf::Page { sheet, strokes: &pages[0].strokes }], &fonts).unwrap();
        assert!(pdf.starts_with(b"%PDF-"));
        let preview = Preview { pages, fonts };
        let mut view = DrawingView::default();
        let mut output = ctx.run_ui(input(), |ui| {
            preview.show(ui, &mut view, &Default::default(), &Default::default(), |_, _| false);
        });
        output.textures_delta.clear();
        assert!(!output.shapes.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn personal_dimension_colors_leave_inherited_sheet_and_pdf_unchanged() {
        use mcadr_drawing::sheet::{DimensionArrow, DrawingElement as El, LayerStyle};
        use mcadr_model::drawing::{edited_standard, load_standard, resolve_standard};
        use serde_json::json;

        let eskd = load_standard("ESKD", None).unwrap();
        let mut company = eskd.clone();
        company.name = "Company".into();
        company.layers.get_mut("Размеры").unwrap().color = "#0000ff".into();
        company.layers.insert("Размерный текст".into(), LayerStyle { color: "#ff0000".into(), line_type: "solid".into(), width_mm: 0.35 });
        company.layer_assignments.dimension_text = "Размерный текст".into();
        let parent = edited_standard(&json!(eskd), company).unwrap();
        let mut department = resolve_standard(&parent).unwrap();
        department.name = "Department".into();
        department.layers.get_mut("Размеры").unwrap().width_mm = 0.51;
        department.dimensions.arrow = DimensionArrow::OutlineTriangle;
        department.layer_assignments.extension_line = "Тонкие".into();
        let child = edited_standard(&parent, department).unwrap();
        let mut model: serde_json::Value = serde_json::from_str(include_str!("../../../examples/sheet_drawing_a4.json")).unwrap();
        model["features"][5]["standard"] = json!("Department");
        model["features"][5]["metadata"][STANDARD_KEY] = json!(resolve_standard(&child).unwrap());
        let graph = mcadr_model::parse(&model.to_string()).unwrap();
        let evaluation = mcadr_graph::Evaluator::default().evaluate(&graph);
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let pages = mcadr_model::drawing::layout_graph_sheets(&graph, &evaluation, None, &BTreeMap::new(), &fonts).unwrap();
        let preview = Preview { pages, fonts };
        let page = &preview.pages[1];
        for element in [El::DimensionLine, El::DimensionArrow] {
            assert_eq!(page.sheet.color(element), [0, 0, 255]);
            assert!(page.strokes.iter().any(|s| s.element == element && s.width_mm == 0.51));
        }
        assert!(page.strokes.iter().any(|s| s.element == El::ExtensionLine && page.sheet.color(s.element) == [0; 3]));
        assert!(page.sheet.texts.iter().any(|t| t.element == El::DimensionText && page.sheet.color(t.element) == [255, 0, 0]));
        let export =
            || mcadr_drawing::pdf::export(&[mcadr_drawing::pdf::Page { sheet: &page.sheet, strokes: &page.strokes }], &preview.fonts).unwrap();
        let original = export();
        let colors = BTreeMap::from([("dimension_line".into(), [0, 255, 0])]);
        let ctx = egui::Context::default();
        let mut view = DrawingView::default();
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200., 900.))), ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| {
            preview.show(ui, &mut view, &colors, &Default::default(), |_, _| false);
        });
        output.textures_delta.clear();
        let dark_paper = ctx.theme() == egui::Theme::Dark && !view.white_sheet_in_dark_theme;
        for rgb in [[0, 255, 0], [0, 0, 255]] {
            let expected = if dark_paper { adapt_color_for_dark_paper(rgb) } else { Color32::from_rgb(rgb[0], rgb[1], rgb[2]) };
            assert!(
                output.shapes.iter().any(|shape| match &shape.shape {
                    egui::Shape::Path(path) => path.stroke.color == egui::epaint::ColorMode::Solid(expected),
                    egui::Shape::LineSegment { stroke, .. } => stroke.color == expected,
                    _ => false,
                }),
                "{expected:?}"
            );
        }
        assert_eq!(original, export());
    }

    #[test]
    fn paints_both_a4_sheets_side_by_side_in_one_frame() {
        let graph = mcadr_model::parse(include_str!("../../../examples/sheet_drawing_a4.json")).unwrap();
        let evaluation = mcadr_graph::Evaluator::default().evaluate(&graph);
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let pages = mcadr_model::drawing::layout_graph_sheets(&graph, &evaluation, None, &BTreeMap::new(), &fonts).unwrap();
        let preview = Preview { pages, fonts };
        let context = egui::Context::default();
        let mut view = DrawingView::default();
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 600.0))), ..Default::default() };
        let mut output = context.run_ui(input, |ui| {
            preview.show(ui, &mut view, &Default::default(), &Default::default(), |_, _| false);
        });
        output.textures_delta.clear();
        let papers: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect) if is_paper_rect(rect) => Some(rect.rect),
                _ => None,
            })
            .collect();
        let [views, unfold] = papers.as_slice() else { panic!("expected two visible sheets") };
        assert_eq!(views.right(), unfold.left());
        assert_eq!(views.bottom(), unfold.bottom());
        assert!((views.width() - unfold.width()).abs() < 0.001);
    }
    #[test]
    fn tree_translates_non_linear_dimensions_and_inclined_views() {
        let lang = crate::i18n::I18n::of("ru");
        let metadata = serde_json::json!({(METADATA_KEY): [{
            "view": {"instance": 2}, "diameter_target": "circle", "fraction": 0.5, "placement": [10,20]
        }]});
        assert_eq!(dimension_rows(Some(&metadata), None, &lang).into_iter().map(|r| r.label).collect::<Vec<_>>(), ["1: Диаметр (#2)"]);
        let view = serde_json::json!({"id": 2, "parent": "front",
            "direction":{"inclined":{"x_axis":[1,0,0],"normal":[0,0,1]}}});
        let entries = metadata_layout(&[view], None, &lang);
        assert!(entries[0].label.starts_with("Наклонный вид #2"));
        assert!(entries[0].label.ends_with("СПЕРЕДИ"));
    }

    #[test]
    fn standalone_tree_lists_sheets_views_and_layout_and_selects_sheet_and_view() {
        use egui_kittest::kittest::Queryable;
        use mcadr_model::drawing::dimensions::DimensionView;
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/drawings/variants/example.drawing.json");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx, OpenModels::default());
        wait_for_preview(&mut drawing);
        let lang = crate::i18n::I18n::of("en");
        let mut h = egui_kittest::Harness::builder().with_size([420.0, 900.0]).build_ui_state(
            |ui, drawing: &mut Standalone| {
                drawing.show_tree(ui, &lang);
                drawing.sheet_controls(ui, &lang);
            },
            drawing,
        );
        h.run();
        for label in [
            "part — ESKD A4",
            "compare — ESKD A4",
            "FRONT · source a.json [02]",
            "TOP · parent FRONT",
            "FRONT #1 · source a.json [01]",
            "FRONT #2 · source a.json [02]",
            "TOP #3 · parent #1",
            "TOP #4 · parent #2",
            "TOP #5 · source b.json",
            "Dimensions: 3",
            "Technical requirements: 2",
        ] {
            assert!(h.query_by_label(label).is_some(), "{label}");
        }
        assert!(h.query_by_label_contains("1: Vertical dimension").is_some());
        assert!(h.query_by_label("Слева — А.003-01, справа — А.003-02.").is_some());
        let sheet = h.get_by_label("part — ESKD A4").rect();
        let front = h.get_by_label("FRONT · source a.json [02]").rect();
        let top = h.get_by_label("TOP · parent FRONT").rect();
        assert!(front.left() > sheet.left(), "views are indented under the sheet");
        assert!(top.left() > front.left(), "a child view is indented under its parent");

        h.get_by_label_contains("FRONT #2").click();
        h.run();
        assert_eq!(h.state().selection(), Some((1, DimensionView::Instance(2))));
        assert_eq!(h.state().selected_sheet(), 1);
        h.get_by_label("part — ESKD A4").click();
        h.run();
        assert_eq!(h.state().selection(), None);
        assert_eq!(h.state().selected_sheet(), 0);
        h.get_by_label_contains("TOP #3").click();
        h.run();
        assert_eq!(h.state().selection(), Some((1, DimensionView::Instance(3))));
        assert_eq!(h.state().selected_sheet(), 1);
        h.get_by_label("Remove sheet").click();
        h.run();
        assert_eq!(h.state().doc().unwrap().sheets().len(), 1);
        assert_eq!(h.state().selected_sheet(), 0);
        assert!(h.state().selection().is_none(), "removing the sheet clears the selected view");
    }

    #[test]
    fn narrow_drawing_sidebar_wraps_long_sheet_view_and_document_names() {
        use egui_kittest::kittest::Queryable;
        use std::fs;
        let dir = std::env::temp_dir().join(format!("mcadr-drawing-narrow-sidebar-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let long_model = "very_long_linked_model_file_name_for_narrow_sidebar_0123456789.json";
        let long_drawing = "very_long_drawing_file_name_for_narrow_sidebar_0123456789.drawing.json";
        let long_sheet = "Очень длинное имя листа для проверки узкой боковой панели 0123456789";
        fs::write(
            dir.join(long_model),
            r#"{"format":"mcadr/1","features":[{"name":"part","op":"prism","polygon":[[0,0],[4,0],[4,60],[0,60]],"z0":0,"z1":30}]}"#,
        )
        .unwrap();
        let path = dir.join(long_drawing);
        let output = serde_json::to_value(mcadr_model::drawing::ViewReference::feature("part")).unwrap();
        fs::write(
            &path,
            serde_json::to_string_pretty(&serde_json::json!({
                "format": "mcadr-drawing/1",
                "sheets": [{
                    "name": long_sheet, "op": "drawing_sheet", "standard": "ESKD", "format": "A4",
                    "metadata": {"drawing.views": [{"id": 1, "direction": "front", "origin": [50, 150], "scale": 1,
                        "source": {"document": long_model, "output": output}}]}
                }]
            }))
            .unwrap(),
        )
        .unwrap();
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx, OpenModels::default());
        wait_for_preview(&mut drawing);
        let warning_path = format!("{long_model} / very_long_missing_source_path_0123456789");
        if let Some(Ok(loaded)) = &mut drawing.loaded {
            loaded.warnings.insert(PathBuf::from(&warning_path), vec!["missing source".into()]);
        }
        let lang = crate::i18n::I18n::of("en");
        let mut h = egui_kittest::Harness::builder().with_size([420.0, 900.0]).build_ui_state(
            |ui, drawing: &mut Standalone| {
                egui::Panel::left("mcadr_drawing_side_narrow").resizable(true).default_size(180.0).min_size(180.0).max_size(800.0).show(ui, |ui| {
                    drawing.show_tree(ui, &lang);
                    drawing.sections_for_test(ui, &lang, |_| None, OpenModels::default);
                });
            },
            drawing,
        );
        h.run();
        let panel = egui::containers::panel::PanelState::load(&h.ctx, egui::Id::new("mcadr_drawing_side_narrow"))
            .expect("the narrow drawing sidebar was laid out")
            .outer_rect;
        assert!(panel.width() < 230.0, "the drawing sidebar must stay narrow: {panel:?}");
        let title = format!("{long_sheet} — ESKD A4");
        let view = format!("FRONT #1 · source {long_model}");
        for label in [title.as_str(), view.as_str(), long_drawing, warning_path.as_str(), "missing source"] {
            let node = h.query_by_label(label).unwrap_or_else(|| panic!("`{label}` is shown"));
            let rect = node.rect();
            assert!(rect.min.x >= panel.min.x - 0.5 && rect.max.x <= panel.max.x + 0.5, "`{label}` overflows the narrow sidebar {panel:?}: {rect:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn standalone_tree_edits_sheets_rename_and_undo_and_keeps_errors() {
        use egui_kittest::kittest::{NodeT, Queryable};
        use std::fs;
        let dir = std::env::temp_dir().join(format!("mcadr-ui-tree-edits-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("standalone.drawing.json");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/drawings/standalone.drawing.json");
        fs::copy(fixture, &path).unwrap();
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx, OpenModels::default());
        wait_for_preview(&mut drawing);
        let lang = crate::i18n::I18n::of("en");
        let mut h = egui_kittest::Harness::builder().with_size([420.0, 900.0]).build_ui_state(
            |ui, drawing: &mut Standalone| {
                drawing.show_tree(ui, &lang);
                drawing.sheet_controls(ui, &lang);
                drawing.document_section(ui, &lang, |_| None, OpenModels::default);
            },
            drawing,
        );
        h.run();
        assert!(h.get_by_label("Remove sheet").accesskit_node().is_disabled());
        h.get_by_label("Add sheet").click();
        h.run();
        assert_eq!(h.state().doc().unwrap().sheets().len(), 2);
        assert_eq!(h.state().selected_sheet(), 1);
        assert!(h.state().is_modified());
        assert_eq!(h.state().doc().unwrap().sheets()[1]["standard"], serde_json::json!("ESKD"));
        assert_eq!(h.state().doc().unwrap().sheets()[1]["format"], serde_json::json!("A4"));
        assert!(!h.get_by_label("Remove sheet").accesskit_node().is_disabled());
        h.get_by_label("Remove sheet").click();
        h.run();
        assert_eq!(h.state().doc().unwrap().sheets().len(), 1);
        assert_eq!(h.state().selected_sheet(), 0);
        assert!(h.state().selection().is_none());
        assert!(h.get_by_label("Remove sheet").accesskit_node().is_disabled());

        h.get_by_label("Rename").click();
        h.run();
        assert!(matches!(h.state().rename, Some((0, ref text)) if text == "sheet"));
        h.state_mut().rename = Some((0, "main".into()));
        h.run();
        h.get_by_label("Rename").click();
        h.run();
        assert_eq!(h.state().doc().unwrap().sheets()[0]["name"], serde_json::json!("main"));
        assert!(h.state().rename.is_none());
        assert!(h.state().is_modified());

        h.state_mut().rename = Some((0, String::new()));
        h.run();
        h.get_by_label("Rename").click();
        h.run();
        assert_eq!(h.state().doc().unwrap().sheets()[0]["name"], serde_json::json!("main"));
        assert!(h.state().error.as_deref().is_some_and(|error| error.contains("empty")));
        assert!(h.state().rename.is_some(), "the failed rename keeps the field");
        assert!(h.query_by_label_contains("sheet name cannot be empty").is_some());
        assert!(h.query_by_role(egui::accesskit::Role::TextInput).is_some());

        h.state_mut().rename = Some((0, "other".into()));
        h.run();
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(h.state().rename.is_none());
        assert_eq!(h.state().doc().unwrap().sheets()[0]["name"], serde_json::json!("main"));

        h.get_by_label("Add sheet").click();
        h.run();
        assert_eq!(h.state().selected_sheet(), 1);
        h.state_mut().rename = Some((1, "temporary".into()));
        h.run();
        h.state_mut().undo().unwrap();
        h.run();
        assert_eq!(h.state().doc().unwrap().sheets().len(), 1);
        assert!(h.state().selected_sheet() < h.state().doc().unwrap().sheets().len());
        assert!(h.state().rename.is_none());
        h.state_mut().redo().unwrap();
        h.run();
        assert_eq!(h.state().doc().unwrap().sheets().len(), 2);
        assert!(h.state().selected_sheet() < h.state().doc().unwrap().sheets().len());
        assert!(h.state().rename.is_none());
        drop(h);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn standalone_refresh_rereads_and_keeps_view_and_clamps_state() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("mcadr-ui-refresh-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("standalone.drawing.json");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/drawings/standalone.drawing.json");
        fs::copy(fixture, &path).unwrap();
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path.clone(), ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        drawing.view.scale = Some(1.0);
        drawing.selected_sheet = 4;
        drawing.rename = Some((0, "lost".into()));
        let mut saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        saved["sheets"][0]["format"] = serde_json::json!("A3");
        fs::write(&path, serde_json::to_vec_pretty(&saved).unwrap()).unwrap();
        drawing.refresh(&ctx, &crate::i18n::I18n::of("en"), OpenModels::default());
        wait_for_preview(&mut drawing);
        assert_eq!(drawing.doc().unwrap().sheets()[0]["format"], serde_json::json!("A3"));
        assert_eq!(drawing.view_scale(), Some(1.0));
        assert_eq!(drawing.selected_sheet(), 0);
        assert!(drawing.rename.is_none());
        assert!(!drawing.is_modified());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn dragging_a_placed_horizontal_dimension_moves_its_placement_and_number() {
        use mcadr_drawing::dimension::LinearDirection;
        use mcadr_model::drawing::dimensions::DimensionView;
        let model = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/drawing-flange.json");
        let mut session = mcadr_model::Session::default();
        session.execute("open", &serde_json::json!({"path": model.display().to_string()})).unwrap();
        let page = session.drawing_pages().unwrap().0.remove(0);
        let targets: Vec<_> = page.dimension_views[&DimensionView::Front].targets(LinearDirection::Horizontal).collect();
        let (min_id, min_kind, min_points) = targets.iter().min_by(|a, b| a.2[0][0].total_cmp(&b.2[0][0])).unwrap();
        let (max_id, max_kind, max_points) = targets.iter().max_by(|a, b| a.2[0][0].total_cmp(&b.2[0][0])).unwrap();
        assert!(min_points != max_points && (min_id != max_id || min_kind != max_kind));
        let placement = [f64::midpoint(min_points[0][0], max_points[0][0]), min_points[0][1].min(max_points[0][1]) - 12.0];
        session
            .execute(
                "add_drawing_dimension",
                &serde_json::json!({"sheet": "drawing", "dimension": {
                    "view": "front", "direction": "horizontal", "placement": placement,
                    "anchors": [
                        {"id": format!("{min_id:?}"), "kind": min_kind},
                        {"id": format!("{max_id:?}"), "kind": max_kind},
                    ]
                }}),
            )
            .unwrap();
        let (pages, fonts) = session.drawing_pages().unwrap();
        let preview = Preview { pages, fonts };
        let ctx = egui::Context::default();
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 700.0));
        let button =
            |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        let shift_button =
            |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::SHIFT };
        let mut view = DrawingView::default();
        let frame = |view: &mut DrawingView, events: Vec<egui::Event>| -> Option<(DrawingAnnotation, DrawingAnnotation)> {
            let mut action = None;
            let mut output = ctx.run_ui(egui::RawInput { screen_rect: Some(rect), events, ..Default::default() }, |ui| {
                if let Some(DrawingAction::MoveDimension(_, previous, changed)) =
                    preview.show(ui, view, &Default::default(), &Default::default(), |_, _| false)
                {
                    action = Some((previous.clone(), changed));
                }
            });
            output.textures_delta.clear();
            action
        };
        assert!(frame(&mut view, Vec::new()).is_none());
        let page = &preview.pages[0];
        let hit = page.dimension_hits().first().expect("placed dimension hit");
        let text = &page.sheet.texts[hit.text];
        let (sin, cos) = libm::sincos(text.style.angle_deg.to_radians());
        let centre = [text.anchor[0] + cos * text.width_mm / 2.0, text.anchor[1] + sin * text.width_mm / 2.0];
        let original = page.annotations()[hit.annotation].clone();
        let (midpoint, along) = page.dimension_line_frame(&original).expect("horizontal dimension frame");
        let initial_offset = (centre[0] - midpoint[0]) * along[0] + (centre[1] - midpoint[1]) * along[1];
        let start = view.canvas.screen(rect, [centre[0] + page.sheet.origin_x_mm, centre[1]]);
        let shift_mm = 12.0;
        let end = Pos2::new(start.x + (shift_mm * view.canvas.scale) as f32, start.y);
        assert!(frame(&mut view, vec![egui::Event::PointerMoved(start), button(start, true)]).is_none());
        assert!(view.dimension_drag.is_none(), "press alone does not start a drag");
        assert!(frame(&mut view, vec![egui::Event::PointerMoved(end)]).is_none());
        assert!(view.dimension_drag.is_none(), "a drag on an unselected dimension only selects it");
        assert_eq!(view.selected_dimension, Some((0, hit.annotation)), "the first drag selects the dimension");
        assert!(frame(&mut view, vec![egui::Event::PointerMoved(end), button(end, false)]).is_none());
        assert!(view.dimension_drag.is_none(), "the selection drag must not move the dimension");

        // Plain drag is constrained to the normal of the dimension line and keeps the number
        // centred: horizontal movement along the dimension line does nothing.
        assert!(frame(&mut view, vec![egui::Event::PointerMoved(start), button(start, true)]).is_none());
        assert!(view.dimension_drag.is_none(), "press alone does not start a drag");
        assert!(frame(&mut view, vec![egui::Event::PointerMoved(end)]).is_none());
        assert!(view.dimension_drag.is_some(), "dragging an already selected dimension number starts a drag");
        let along_candidate = view.dimension_drag.as_ref().expect("dimension drag active").candidate();
        assert_eq!(along_candidate.placement(), original.placement(), "plain drag ignores movement along the line");
        assert_eq!(along_candidate.label_offset(), original.label_offset(), "plain drag keeps the number centre");
        let normal_px = Vec2::new(0.0, 14.0);
        assert!(frame(&mut view, vec![egui::Event::PointerMoved(end + normal_px)]).is_none());
        let candidate = view.dimension_drag.as_ref().expect("dimension drag active").candidate();
        assert!((candidate.placement()[0] - original.placement()[0]).abs() < 1e-3, "normal drag keeps x");
        assert!(candidate.placement()[1] != original.placement()[1], "normal drag moves the line");
        assert_eq!(candidate.label_offset(), original.label_offset(), "normal drag keeps number centred");
        let overlay = page.preview_replacement(hit.annotation, &candidate, &preview.fonts).expect("replacement preview");
        assert!(overlay.can_place(page), "replacement preview blocked: {:?}", overlay.blocked);
        assert!(frame(&mut view, vec![egui::Event::PointerMoved(start), button(start, false)]).is_none());

        // Shift+drag keeps the previous free 2D movement, including moving the number along the line.
        assert!(
            frame(
                &mut view,
                vec![egui::Event::ModifiersChanged(egui::Modifiers::SHIFT), egui::Event::PointerMoved(start), shift_button(start, true),],
            )
            .is_none()
        );
        assert!(frame(&mut view, vec![egui::Event::PointerMoved(end)]).is_none());
        assert!(view.dimension_drag.is_some(), "shift-dragging an already selected dimension starts a drag");
        let candidate = view.dimension_drag.as_ref().expect("dimension drag active").candidate();
        let overlay = page.preview_replacement(hit.annotation, &candidate, &preview.fonts).expect("replacement preview");
        assert!(overlay.can_place(page), "replacement preview blocked: {:?}", overlay.blocked);
        let (previous, changed) =
            frame(&mut view, vec![egui::Event::PointerMoved(end), shift_button(end, false)]).expect("release emits MoveDimension");
        assert_eq!(previous.placement(), original.placement());
        let moved = changed.placement();
        assert!((moved[0] - original.placement()[0] - shift_mm).abs() < 1e-2, "moved {moved:?}");
        assert!((moved[1] - original.placement()[1]).abs() < 1e-3, "moved {moved:?}");
        let offset = changed.label_offset().expect("shift drag sets the label offset");
        assert!((offset - initial_offset - shift_mm).abs() < 1e-2, "label offset {offset}, initial {initial_offset}");
        assert_eq!(changed.view(), original.view());
        assert!(frame(&mut view, vec![egui::Event::ModifiersChanged(egui::Modifiers::NONE)]).is_none());

        let mut invalid_view = DrawingView::default();
        assert!(frame(&mut invalid_view, Vec::new()).is_none());
        invalid_view.selected_dimension = Some((0, hit.annotation));
        invalid_view.canvas.adjusted = true;
        invalid_view.canvas.scale = 0.5;
        let start = invalid_view.canvas.screen(rect, [centre[0] + page.sheet.origin_x_mm, centre[1]]);
        let far = invalid_view.canvas.screen(
            rect,
            [page.sheet.frame.x + page.sheet.frame.w + 100.0 + page.sheet.origin_x_mm, page.sheet.frame.y + page.sheet.frame.h + 100.0],
        );
        assert!(rect.contains(start) && rect.contains(far), "drag targets on screen: {start:?}, {far:?}");
        assert!(frame(&mut invalid_view, vec![egui::Event::PointerMoved(start), button(start, true)]).is_none());
        assert!(invalid_view.dimension_drag.is_none());
        assert!(frame(&mut invalid_view, vec![egui::Event::PointerMoved(far)]).is_none());
        assert!(invalid_view.dimension_drag.is_some());
        assert!(frame(&mut invalid_view, vec![egui::Event::PointerMoved(far), button(far, false)]).is_none());
        assert!(invalid_view.dimension_drag.is_none(), "an invalid drop must be discarded");
    }

    #[test]
    fn standalone_update_dimension_persists_one_undo_step() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/drawings/variants/example.drawing.json");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let before = drawing.doc().unwrap().sheets()[1].clone();
        let original: DrawingAnnotation = serde_json::from_value(before["metadata"][METADATA_KEY][0].clone()).unwrap();
        let mut changed = original.clone();
        let [x, y] = original.placement();
        changed.set_placement([x + 3.0, y - 2.0]);
        changed.set_label_offset(Some(4.0));
        drawing.update_dimension("compare", &original, changed.clone()).unwrap();
        assert!(drawing.is_modified() && drawing.can_undo());
        let after = drawing.doc().unwrap().sheets()[1].clone();
        let stored: DrawingAnnotation = serde_json::from_value(after["metadata"][METADATA_KEY][0].clone()).unwrap();
        assert_eq!(stored.placement(), [x + 3.0, y - 2.0]);
        assert_eq!(stored.label_offset(), Some(4.0));
        assert!(drawing.update_dimension("compare", &original, changed.clone()).is_err());
        assert_eq!(drawing.doc().unwrap().sheets()[1], after);
        drawing.undo().unwrap();
        assert_eq!(drawing.doc().unwrap().sheets()[1], before);
        drawing.redo().unwrap();
        assert_eq!(drawing.doc().unwrap().sheets()[1], after);
        run_show(&mut drawing, &ctx);
        wait_for_preview(&mut drawing);
        assert!(drawing.pages()[1].unresolved_dimensions.is_empty());
    }

    #[test]
    fn adding_a_closing_chain_dimension_persists_its_reference_star() {
        use mcadr_drawing::dimension::LinearDirection;
        use mcadr_model::drawing::dimensions::AnchorKind;
        let (dir, path) = make_sheet_flange_drawing("closing-chain-reference", false);
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let (sheet_name, dims) = {
            let page = &drawing.pages()[0];
            let view_key = page.views[0].key();
            let geometry = &page.dimension_views[&view_key];
            let mut targets: Vec<_> = geometry.targets(LinearDirection::Horizontal).collect();
            targets.sort_by(|a, b| a.2[0][0].total_cmp(&b.2[0][0]));
            let mut endpoints: Vec<(TopoId, AnchorKind, [[f64; 2]; 2])> = Vec::new();
            for target in targets {
                if endpoints.last().is_none_or(|last| (last.2[0][0] - target.2[0][0]).abs() > 1.0) {
                    endpoints.push(target);
                }
            }
            assert!(endpoints.len() >= 3, "expected three distinct x anchors");
            let a = endpoints[0];
            let b = endpoints[endpoints.len() / 2];
            let c = *endpoints.last().unwrap();
            let y = endpoints.iter().flat_map(|target| target.2.iter()).map(|point| point[1]).fold(f64::INFINITY, f64::min) - 18.0;
            let make = |first: &(TopoId, AnchorKind, [[f64; 2]; 2]), second: &(TopoId, AnchorKind, [[f64; 2]; 2])| {
                let placement = [f64::midpoint(first.2[0][0], second.2[0][0]), y];
                serde_json::from_value(serde_json::json!({
                    "view": view_key,
                    "direction": "horizontal",
                    "placement": placement,
                    "anchors": [
                        { "id": format!("{:?}", first.0), "kind": first.1 },
                        { "id": format!("{:?}", second.0), "kind": second.1 }
                    ]
                }))
                .unwrap()
            };
            (page.name.clone(), [make(&a, &b), make(&b, &c), make(&a, &c)])
        };
        for dim in dims {
            drawing.add_dimension(&sheet_name, dim).unwrap();
            drawing.start_render(ctx.clone(), OpenModels::default());
            wait_for_preview(&mut drawing);
        }
        let page = &drawing.pages()[0];
        assert_eq!(page.annotations().len(), 3);
        assert_eq!(page.annotations()[2].reference(), Some(true), "closing member must be stored as reference");
        let stored = drawing.doc().unwrap().sheets()[0]["metadata"][METADATA_KEY].as_array().unwrap();
        let last: DrawingAnnotation = serde_json::from_value(stored[2].clone()).unwrap();
        assert_eq!(last.reference(), Some(true));
        assert!(
            page.sheet.texts.iter().any(|text| text.element == DrawingElement::DimensionText && text.text.ends_with('*')),
            "reference star must stay visible after placement: {:?}",
            page.sheet.texts.iter().filter(|text| text.element == DrawingElement::DimensionText).map(|text| text.text.as_str()).collect::<Vec<_>>()
        );
        let _ = dir;
    }

    #[test]
    fn adapt_color_for_dark_paper_handles_achromatic_dark_and_bright_colors() {
        let luma = |c: Color32| 0.2126 * f32::from(c.r()) / 255.0 + 0.7152 * f32::from(c.g()) / 255.0 + 0.0722 * f32::from(c.b()) / 255.0;

        assert_eq!(adapt_color_for_dark_paper([0, 0, 0]), Color32::from_rgb(0xE2, 0xE6, 0xEC));

        let dark_blue = adapt_color_for_dark_paper([0, 0, 180]);
        assert!(luma(dark_blue) >= 0.48, "dark blue luma too low: {dark_blue:?}");
        assert!(dark_blue.b() > dark_blue.r() && dark_blue.b() > dark_blue.g(), "blue must stay dominant: {dark_blue:?}");

        let dark_red = adapt_color_for_dark_paper([160, 0, 0]);
        assert!(luma(dark_red) >= 0.48, "dark red luma too low: {dark_red:?}");
        assert!(dark_red.r() > dark_red.g() && dark_red.r() > dark_red.b(), "red must stay dominant: {dark_red:?}");

        let dark_green = adapt_color_for_dark_paper([0, 140, 0]);
        assert!(luma(dark_green) >= 0.48, "dark green luma too low: {dark_green:?}");
        assert!(dark_green.g() > dark_green.r() && dark_green.g() > dark_green.b(), "green must stay dominant: {dark_green:?}");

        assert_eq!(adapt_color_for_dark_paper([255, 255, 0]), Color32::from_rgb(255, 255, 0));
        assert_eq!(adapt_color_for_dark_paper([0, 255, 255]), Color32::from_rgb(0, 255, 255));
    }

    #[test]
    fn dark_theme_uses_dark_paper_and_respects_white_sheet_override() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/drawings/variants/example.drawing.json");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let preview = &drawing.loaded.as_ref().unwrap().as_ref().unwrap().preview;

        let run = |theme: egui::Theme, white_sheet_in_dark_theme: bool| {
            ctx.set_theme(theme);
            let mut view = DrawingView { white_sheet_in_dark_theme, ..Default::default() };
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 600.0))), ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| {
                preview.show(ui, &mut view, &Default::default(), &Default::default(), |_, _| false);
            });
            output.textures_delta.clear();
            let pasteboard = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Rect(rect) if rect.fill == DARK_PASTEBOARD_FILL || rect.fill == LIGHT_PASTEBOARD_FILL => Some(rect.fill),
                    _ => None,
                })
                .expect("pasteboard rect not drawn");
            let paper = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Rect(rect) if is_paper_rect(rect) => Some((rect.fill, rect.stroke.color)),
                    _ => None,
                })
                .expect("paper rect not drawn");
            (pasteboard, paper)
        };

        assert_eq!(run(egui::Theme::Dark, false), (DARK_PASTEBOARD_FILL, (DARK_PAPER_FILL, DARK_PAPER_STROKE)));
        assert_eq!(run(egui::Theme::Dark, true), (DARK_PASTEBOARD_FILL, (Color32::WHITE, Color32::from_gray(128))));
        assert_eq!(run(egui::Theme::Light, false), (LIGHT_PASTEBOARD_FILL, (Color32::WHITE, Color32::from_gray(128))));
    }

    fn make_sheet_flange_drawing(name: &str, with_flat: bool) -> (PathBuf, PathBuf) {
        use mcadr_model::drawing::{DrawingView as ModelDrawingView, FlatView, ViewSource};
        use std::fs;
        let dir = std::env::temp_dir().join(format!("mcadr-ui-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let models = dir.join("models");
        let drawings = dir.join("drawings");
        fs::create_dir_all(&models).unwrap();
        fs::create_dir_all(&drawings).unwrap();
        let model_path = models.join("sheet_flange.json");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/sheet_flange.json");
        fs::copy(fixture, &model_path).unwrap();
        let doc = mcadr_model::parse_doc(&fs::read_to_string(&model_path).unwrap()).unwrap();
        let drawing_path = drawings.join("sheet_flange.drawing.json");

        let choices = ViewSource::choices(&drawing_path, &model_path, &doc, None).unwrap();
        let body_source = choices.outputs.iter().find(|(label, _, _)| label.contains("flanged")).or(choices.outputs.last()).unwrap().1.clone();

        let mut session = DrawingSession::new_empty(&drawing_path).unwrap();
        session.update_sheet_format(0, "A3", Some("landscape")).unwrap();
        session
            .add_view(
                0,
                ModelDrawingView {
                    legacy_key: None,
                    side: None,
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
                    detached: false,
                    id: Some(1),
                    direction: ProjectionDirection::Front,
                    origin: [80.0, 150.0],
                    scale: 1.0,
                    label_note: None,
                    label_offset: None,
                    arrow_offset: None,
                },
                Some(&body_source),
            )
            .unwrap();
        if with_flat {
            let flat_choice = ViewSource::flat_choices(&drawing_path, &model_path, &doc, None).unwrap().remove(0);
            session
                .set_sheet_flat(0, Some(FlatView { source: flat_choice.source, origin: None, scale: None, rotated_90: false, breaks: Vec::new() }))
                .unwrap();
        }
        session.save().unwrap();
        (dir, drawing_path)
    }

    #[test]
    fn auto_dimension_bends_button_adds_dimensions_on_sheet() {
        use egui_kittest::kittest::{NodeT, Queryable};
        let (dir, path) = make_sheet_flange_drawing("auto-dim-bends", false);
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx, OpenModels::default());
        wait_for_preview(&mut drawing);
        let before =
            drawing.doc().unwrap().sheets()[0].get("metadata").and_then(|m| m.get(METADATA_KEY)).and_then(Value::as_array).map_or(0, Vec::len);
        assert_eq!(before, 0, "expected no initial dimensions on the sheet");

        let lang = crate::i18n::I18n::of("ru");
        let mut h = egui_kittest::Harness::builder().with_size([420.0, 900.0]).build_ui_state(
            |ui, drawing: &mut Standalone| {
                let keys = crate::actions::Keys::default();
                drawing.dimensions_section(ui, &lang, &keys, OpenModels::default);
            },
            drawing,
        );
        h.run();
        let button_label = "Образмерить гибы на видах";
        let button = h
            .query_all_by_label(button_label)
            .find(|node| node.accesskit_node().role() == egui::accesskit::Role::Button)
            .unwrap_or_else(|| panic!("expected `{button_label}` button in dimensions section"));
        assert!(!button.accesskit_node().is_disabled(), "`{button_label}` button should be enabled");
        button.click();
        h.run();
        wait_for_preview(h.state_mut());
        h.run();

        let dims = h.state().doc().unwrap().sheets()[0]
            .get("metadata")
            .and_then(|m| m.get(METADATA_KEY))
            .and_then(Value::as_array)
            .expect("expected metadata[\"drawing.dimensions\"] array after clicking auto-dimension bends");
        assert!(!dims.is_empty(), "expected non-empty drawing.dimensions after auto-dimension bends");
        assert!(h.state().is_modified());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_layout_flat_button_visibility_and_action() {
        use egui_kittest::kittest::{NodeT, Queryable};
        let lang = crate::i18n::I18n::of("ru");
        let button_label = "Автооформление развёртки";

        // 1. Without FlatView on the current sheet, the button is hidden.
        let (dir_no_flat, path_no_flat) = make_sheet_flange_drawing("auto-layout-no-flat", false);
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path_no_flat, ctx, OpenModels::default());
        wait_for_preview(&mut drawing);
        let mut h = egui_kittest::Harness::builder().with_size([420.0, 900.0]).build_ui_state(
            |ui, drawing: &mut Standalone| {
                drawing.views_section(ui, &lang, |_| None, OpenModels::default);
            },
            drawing,
        );
        h.run();
        assert!(h.query_by_label(button_label).is_none(), "`{button_label}` must be hidden when the current sheet has no FlatView");
        drop(h);
        let _ = std::fs::remove_dir_all(&dir_no_flat);

        // 2. With FlatView on the current sheet, the button is shown and lays out the flat pattern.
        let (dir_flat, path_flat) = make_sheet_flange_drawing("auto-layout-flat", true);
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path_flat, ctx, OpenModels::default());
        wait_for_preview(&mut drawing);
        assert!(drawing.doc().unwrap().sheet_flat(0).unwrap().is_some());
        let mut h = egui_kittest::Harness::builder().with_size([420.0, 900.0]).build_ui_state(
            |ui, drawing: &mut Standalone| {
                drawing.views_section(ui, &lang, |_| None, OpenModels::default);
            },
            drawing,
        );
        h.run();
        let button = h
            .query_all_by_label(button_label)
            .find(|node| node.accesskit_node().role() == egui::accesskit::Role::Button)
            .unwrap_or_else(|| panic!("expected `{button_label}` button in views section when FlatView is present"));
        assert!(!button.accesskit_node().is_disabled(), "`{button_label}` button should be enabled");
        button.click();
        h.run();
        wait_for_preview(h.state_mut());
        h.run();

        let doc = h.state().doc().unwrap();
        let target = if doc.sheets().len() > 1 { 1 } else { 0 };
        if doc.sheets().len() > 1 {
            assert_eq!(h.state().selected_sheet(), 1, "expected switch to sheet 2 when flat overflows");
            assert!(doc.sheet_flat(0).unwrap().is_none(), "flat should have moved off sheet 1");
        }
        let flat = doc.sheet_flat(target).unwrap().expect("expected FlatView on target sheet after auto-layout");
        assert!(flat.scale.is_some(), "expected FlatView.scale to be set after auto-layout");
        assert!(flat.origin.is_some(), "expected FlatView.origin to be set after auto-layout");
        assert!(h.state().is_modified());
        let _ = std::fs::remove_dir_all(&dir_flat);
    }

    #[test]
    fn flat_view_select_drag_tree_and_delete() {
        use egui_kittest::kittest::{NodeT, Queryable};
        let (dir, path) = make_sheet_flange_drawing("flat-interactive", true);
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx, OpenModels::default());
        wait_for_preview(&mut drawing);

        // Give the flat view explicit scale, rotation, and a break to confirm MoveFlat preserves them.
        let initial_flat = drawing.doc().unwrap().sheet_flat(0).unwrap().expect("flat view present");
        let saved_source = initial_flat.source.clone();
        let saved_breaks = vec![PartBreak { axis: BreakAxis::Horizontal, start: 10.0, end: 20.0, gap_mm: None, style: None, tilt_deg: 0.0 }];
        drawing
            .session_edit(|session| {
                session.set_sheet_flat(
                    0,
                    Some(mcadr_model::drawing::FlatView {
                        source: saved_source.clone(),
                        origin: Some([60.0, 90.0]),
                        scale: Some(0.5),
                        rotated_90: true,
                        breaks: saved_breaks.clone(),
                    }),
                )
            })
            .unwrap();
        drawing.start_render(egui::Context::default(), OpenModels::default());
        wait_for_preview(&mut drawing);

        let page = &drawing.pages()[0];
        let flat_rect = page.flat_rect().expect("flat_rect should be computed");
        let flat_origin = page.flat_origin().expect("flat_origin should be computed");
        let flat_center = [page.sheet.origin_x_mm + flat_rect[0] + flat_rect[2] * 0.5, flat_rect[1] + flat_rect[3] * 0.5];

        // 1. Clicking inside flat_rect selects DimensionView::Flat.
        let canvas_ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100., 750.));
        let colors = BTreeMap::new();
        let lang = crate::i18n::I18n::of("ru");
        let run_canvas = |drawing: &mut Standalone, events: Vec<egui::Event>| {
            let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
            let mut out = canvas_ctx.run_ui(input, |ui| {
                drawing.show(ui, &colors, &lang, OpenModels::default);
            });
            out.textures_delta.clear();
        };
        run_canvas(&mut drawing, Vec::new());
        let click_pos = drawing.view.canvas.screen(screen, flat_center);
        run_canvas(
            &mut drawing,
            vec![
                egui::Event::PointerMoved(click_pos),
                egui::Event::PointerButton { pos: click_pos, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
                egui::Event::PointerButton { pos: click_pos, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() },
            ],
        );
        assert_eq!(drawing.view.selected_view(), Some((0, DimensionView::Flat)), "clicking flat_rect should select DimensionView::Flat");

        // 2. Dragging the flat view updates only origin while preserving source, scale, rotated_90, and breaks.
        let target_pos = drawing.view.canvas.screen(screen, [flat_center[0] + 15.0, flat_center[1] + 10.0]);
        run_canvas(
            &mut drawing,
            vec![
                egui::Event::PointerMoved(click_pos),
                egui::Event::PointerButton { pos: click_pos, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
            ],
        );
        run_canvas(&mut drawing, vec![egui::Event::PointerMoved(target_pos)]);
        run_canvas(
            &mut drawing,
            vec![egui::Event::PointerButton { pos: target_pos, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }],
        );
        wait_for_preview(&mut drawing);
        let moved = drawing.doc().unwrap().sheet_flat(0).unwrap().expect("flat should remain after drag");
        let moved_origin = moved.origin.expect("moved flat should have explicit origin");
        assert!((moved_origin[0] - (flat_origin[0] + 15.0)).abs() < 1.5, "expected X shift ~15 mm, got {moved_origin:?} vs {flat_origin:?}");
        assert!((moved_origin[1] - (flat_origin[1] + 10.0)).abs() < 1.5, "expected Y shift ~10 mm, got {moved_origin:?} vs {flat_origin:?}");
        assert_eq!(moved.source, saved_source);
        assert_eq!(moved.scale, Some(0.5));
        assert!(moved.rotated_90);
        assert_eq!(moved.breaks, saved_breaks);

        // 3. Tree shows the flat row and clicking it selects DimensionView::Flat.
        drawing.clear_selection();
        assert_eq!(drawing.view.selected_view(), None);
        let mut h = egui_kittest::Harness::builder().with_size([360.0, 600.0]).build_ui_state(
            |ui, drawing: &mut Standalone| {
                drawing.show_tree(ui, &lang);
            },
            drawing,
        );
        h.run();
        let flat_row = h
            .query_all_by_label("Развёртка")
            .find(|node| node.accesskit_node().role() == egui::accesskit::Role::Button)
            .expect("expected `Развёртка` row in drawing tree");
        flat_row.click();
        h.run();
        assert_eq!(h.state().view.selected_view(), Some((0, DimensionView::Flat)), "clicking flat row in tree should select DimensionView::Flat");
        let mut drawing = h.into_state();

        // 4. Pressing Delete while DimensionView::Flat is selected removes the flat view and clears selection.
        run_canvas(
            &mut drawing,
            vec![egui::Event::Key { key: egui::Key::Delete, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }],
        );
        wait_for_preview(&mut drawing);
        assert!(drawing.doc().unwrap().sheet_flat(0).unwrap().is_none(), "Delete should remove the flat view");
        assert_eq!(drawing.view.selected_view(), None, "selection should be cleared after deleting flat view");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn part_break_tool_edits_flat_view_breaks() {
        use egui_kittest::kittest::Queryable;
        let (dir, path) = make_sheet_flange_drawing("flat-part-break", true);
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx, OpenModels::default());
        wait_for_preview(&mut drawing);

        let initial_flat = drawing.doc().unwrap().sheet_flat(0).unwrap().expect("flat view present");
        let saved_source = initial_flat.source.clone();
        let initial_breaks = vec![PartBreak { axis: BreakAxis::Horizontal, start: 10.0, end: 25.0, gap_mm: Some(5.0), style: None, tilt_deg: 0.0 }];
        drawing
            .session_edit(|session| {
                session.set_sheet_flat(
                    0,
                    Some(mcadr_model::drawing::FlatView {
                        source: saved_source.clone(),
                        origin: Some([60.0, 90.0]),
                        scale: Some(0.5),
                        rotated_90: true,
                        breaks: initial_breaks.clone(),
                    }),
                )
            })
            .unwrap();
        drawing.start_render(egui::Context::default(), OpenModels::default());
        wait_for_preview(&mut drawing);

        // Select flat view and open PartBreak tool.
        drawing.select_view(0, DimensionView::Flat);
        assert!(drawing.part_break_tool_ready(), "part break tool should be ready with a flat view");
        drawing.toggle_view_tool(ViewToolKind::PartBreak);
        assert!(drawing.view_tool_active(ViewToolKind::PartBreak));

        // Verify panel loads existing FlatView.breaks and exposes them for editing/removal.
        let lang = crate::i18n::I18n::of("en");
        let mut h = egui_kittest::Harness::builder().with_size([400.0, 600.0]).build_ui_state(
            |ui, drawing: &mut Standalone| {
                drawing.views_section(ui, &lang, |_| None, OpenModels::default);
            },
            drawing,
        );
        h.run();
        assert!(h.query_by_label_contains("10.0 .. 25.0").is_some(), "panel should display existing flat break");

        // Replace breaks via ToolCommit::SetPartBreaks (close: false keeps tool open and refreshes).
        let updated_breaks = vec![PartBreak { axis: BreakAxis::Horizontal, start: 12.0, end: 30.0, gap_mm: Some(4.0), style: None, tilt_deg: 0.0 }];
        h.state_mut().apply_view_tool_commit(view_tools::ToolCommit::SetPartBreaks {
            sheet: 0,
            view: DimensionView::Flat,
            breaks: updated_breaks.clone(),
            close: false,
        });
        assert!(h.state().view_tool_active(ViewToolKind::PartBreak), "close: false should keep PartBreakTool open");
        let after_edit = h.state().doc().unwrap().sheet_flat(0).unwrap().expect("flat should remain after SetPartBreaks");
        assert_eq!(after_edit.source, saved_source);
        assert_eq!(after_edit.origin, Some([60.0, 90.0]));
        assert_eq!(after_edit.scale, Some(0.5));
        assert!(after_edit.rotated_90);
        assert_eq!(after_edit.breaks, updated_breaks);
        h.run();
        assert!(h.query_by_label_contains("12.0 .. 30.0").is_some(), "panel should refresh to show updated flat break");

        // Removing all breaks with close: true clears FlatView.breaks and closes the tool.
        h.state_mut().apply_view_tool_commit(view_tools::ToolCommit::SetPartBreaks {
            sheet: 0,
            view: DimensionView::Flat,
            breaks: Vec::new(),
            close: true,
        });
        assert!(!h.state().view_tool_active(ViewToolKind::PartBreak), "close: true should close PartBreakTool");
        let after_clear = h.state().doc().unwrap().sheet_flat(0).unwrap().expect("flat should remain after clearing breaks");
        assert_eq!(after_clear.source, saved_source);
        assert_eq!(after_clear.origin, Some([60.0, 90.0]));
        assert_eq!(after_clear.scale, Some(0.5));
        assert!(after_clear.rotated_90);
        assert!(after_clear.breaks.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn part_break_click_drag_double_click_and_delete() {
        let (dir, path) = make_sheet_flange_drawing("part-break-direct", true);
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx, OpenModels::default());
        wait_for_preview(&mut drawing);

        let initial_flat = drawing.doc().unwrap().sheet_flat(0).unwrap().expect("flat view present");
        let saved_source = initial_flat.source.clone();
        let initial_breaks = vec![PartBreak { axis: BreakAxis::Horizontal, start: 10.0, end: 25.0, gap_mm: Some(5.0), style: None, tilt_deg: 0.0 }];
        drawing
            .session_edit(|session| {
                session.set_sheet_flat(
                    0,
                    Some(mcadr_model::drawing::FlatView {
                        source: saved_source,
                        origin: Some([60.0, 90.0]),
                        scale: Some(1.0),
                        rotated_90: false,
                        breaks: initial_breaks,
                    }),
                )
            })
            .unwrap();
        drawing.start_render(egui::Context::default(), OpenModels::default());
        wait_for_preview(&mut drawing);

        let canvas_ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100., 750.));
        let colors = BTreeMap::new();
        let lang = crate::i18n::I18n::of("en");
        let run_canvas = |drawing: &mut Standalone, time: f64, events: Vec<egui::Event>| {
            let input = egui::RawInput { screen_rect: Some(screen), time: Some(time), events, ..Default::default() };
            let mut out = canvas_ctx.run_ui(input, |ui| {
                drawing.show(ui, &colors, &lang, OpenModels::default);
            });
            out.textures_delta.clear();
        };
        run_canvas(&mut drawing, 0.0, Vec::new());

        let break_info = |drawing: &Standalone| {
            let page = &drawing.pages()[0];
            let rects = page.part_break_rects(DimensionView::Flat);
            let (_, s, e, r) = rects[0];
            (s, e, page.sheet.origin_x_mm, r)
        };
        let break_center = |drawing: &Standalone| {
            let (s, e, ox, r) = break_info(drawing);
            (s, e, [ox + r[0] + r[2] * 0.5, r[1] + r[3] * 0.5])
        };

        // 1. Single click selects both the view and the break.
        let (s0, e0, center0) = break_center(&drawing);
        let p0 = drawing.view.canvas.screen(screen, center0);
        run_canvas(
            &mut drawing,
            0.1,
            vec![
                egui::Event::PointerMoved(p0),
                egui::Event::PointerButton { pos: p0, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
                egui::Event::PointerButton { pos: p0, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() },
            ],
        );
        assert_eq!(drawing.view.selected_view(), Some((0, DimensionView::Flat)));
        assert_eq!(drawing.view.selected_break(), Some((0, DimensionView::Flat, BreakAxis::Horizontal, s0, e0)));

        // Escape clears selected_break.
        run_canvas(
            &mut drawing,
            0.2,
            vec![egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }],
        );
        assert_eq!(drawing.view.selected_break(), None);

        // 2a. Dragging the left half left decreases `start` and widens the break cut.
        let (s_left, e_left, ox_left, r_left) = break_info(&drawing);
        let p_left_start = drawing.view.canvas.screen(screen, [ox_left + r_left[0] + r_left[2] * 0.25, r_left[1] + r_left[3] * 0.5]);
        let p_left_end = drawing.view.canvas.screen(screen, [ox_left + r_left[0] + r_left[2] * 0.25 - 4.0, r_left[1] + r_left[3] * 0.5]);
        run_canvas(
            &mut drawing,
            0.5,
            vec![
                egui::Event::PointerMoved(p_left_start),
                egui::Event::PointerButton { pos: p_left_start, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
            ],
        );
        run_canvas(&mut drawing, 0.6, vec![egui::Event::PointerMoved(p_left_end)]);
        run_canvas(
            &mut drawing,
            0.7,
            vec![egui::Event::PointerButton { pos: p_left_end, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }],
        );
        wait_for_preview(&mut drawing);
        let after_left = drawing.doc().unwrap().sheet_flat(0).unwrap().expect("flat should remain after left-edge break drag");
        assert_eq!(after_left.breaks.len(), 1);
        let bl = &after_left.breaks[0];
        assert!(bl.start < s_left - 1.0, "expected left drag to decrease start from {s_left}, got {}", bl.start);
        assert!((bl.end - e_left).abs() < 1e-6, "left-edge drag must keep end fixed (was {e_left}, got {})", bl.end);
        assert!((bl.end - bl.start) > (e_left - s_left) + 1.0, "left-edge drag left must widen break interval");

        // 2b. Dragging the right half right increases `end` and widens the break cut further.
        let (s_right, e_right, ox_right, r_right) = break_info(&drawing);
        let p_right_start = drawing.view.canvas.screen(screen, [ox_right + r_right[0] + r_right[2] * 0.75, r_right[1] + r_right[3] * 0.5]);
        let p_right_end = drawing.view.canvas.screen(screen, [ox_right + r_right[0] + r_right[2] * 0.75 + 4.0, r_right[1] + r_right[3] * 0.5]);
        run_canvas(
            &mut drawing,
            0.9,
            vec![
                egui::Event::PointerMoved(p_right_start),
                egui::Event::PointerButton { pos: p_right_start, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
            ],
        );
        run_canvas(&mut drawing, 1.0, vec![egui::Event::PointerMoved(p_right_end)]);
        run_canvas(
            &mut drawing,
            1.1,
            vec![egui::Event::PointerButton {
                pos: p_right_end,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            }],
        );
        wait_for_preview(&mut drawing);
        let after_right = drawing.doc().unwrap().sheet_flat(0).unwrap().expect("flat should remain after right-edge break drag");
        assert_eq!(after_right.breaks.len(), 1);
        let br = &after_right.breaks[0];
        assert!((br.start - s_right).abs() < 1e-6, "right-edge drag must keep start fixed (was {s_right}, got {})", br.start);
        assert!(br.end > e_right + 1.0, "expected right drag to increase end from {e_right}, got {}", br.end);
        assert!((br.end - br.start) > (e_right - s_right) + 1.0, "right-edge drag right must widen break interval");

        // 3. Double-clicking the break opens ViewTool::PartBreak.
        let (s1, e1, center1) = break_center(&drawing);
        let p1 = drawing.view.canvas.screen(screen, center1);
        run_canvas(
            &mut drawing,
            1.5,
            vec![
                egui::Event::PointerMoved(p1),
                egui::Event::PointerButton { pos: p1, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
                egui::Event::PointerButton { pos: p1, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() },
            ],
        );
        run_canvas(
            &mut drawing,
            1.6,
            vec![
                egui::Event::PointerButton { pos: p1, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
                egui::Event::PointerButton { pos: p1, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() },
            ],
        );
        assert!(drawing.view_tool_active(ViewToolKind::PartBreak), "double-click on break should open PartBreak tool");
        assert_eq!(drawing.view.selected_break(), Some((0, DimensionView::Flat, BreakAxis::Horizontal, s1, e1)));

        // Close tool with Esc, re-select break by click, then Delete removes only the break (not the flat view).
        run_canvas(
            &mut drawing,
            2.0,
            vec![egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }],
        );
        assert!(!drawing.view_tool_active(ViewToolKind::PartBreak));
        run_canvas(
            &mut drawing,
            2.5,
            vec![
                egui::Event::PointerMoved(p1),
                egui::Event::PointerButton { pos: p1, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
                egui::Event::PointerButton { pos: p1, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() },
            ],
        );
        assert_eq!(drawing.view.selected_break(), Some((0, DimensionView::Flat, BreakAxis::Horizontal, s1, e1)));
        run_canvas(
            &mut drawing,
            2.6,
            vec![egui::Event::Key { key: egui::Key::Delete, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }],
        );
        wait_for_preview(&mut drawing);
        let after_del = drawing.doc().unwrap().sheet_flat(0).unwrap().expect("Delete on selected break must NOT delete the flat view");
        assert!(after_del.breaks.is_empty(), "Delete on selected break should remove only that break");
        assert_eq!(drawing.view.selected_break(), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn leader_test_annotation(page: &DrawingPage, view: DimensionView) -> LeaderAnnotation {
        let frame = page.sheet.frame;
        LeaderAnnotation {
            view,
            tips: vec![mcadr_model::drawing::dimensions::LeaderTipSpec {
                target: mcadr_model::drawing::dimensions::LeaderTarget::Point { point: [frame.x + 25.0, frame.y + frame.h - 45.0] },
                ending: None,
                bend: None,
            }],
            kind: mcadr_drawing::leader::LeaderKind::Note,
            text_above: vec!["Метка".into()],
            text_below: vec!["Низ".into()],
            placement: [frame.x + 55.0, frame.y + frame.h - 40.0],
            shelf_side: mcadr_drawing::leader::LeaderShelfSide::Right,
            thickness_callout: false,
        }
    }

    fn step_drawing(drawing: &mut Standalone, ctx: &egui::Context, screen: Rect, events: Vec<egui::Event>) -> egui::FullOutput {
        use std::cell::Cell;
        thread_local! {
            static TIME: Cell<u64> = const { Cell::new(1) };
        }
        let lang = crate::i18n::I18n::of("ru");
        let time = TIME.with(|clock| {
            let step = clock.get();
            clock.set(step + 1);
            step as f64 * 0.05
        });
        let input = egui::RawInput { screen_rect: Some(screen), time: Some(time), events, ..Default::default() };
        ctx.run_ui(input, |ui| {
            drawing.show(ui, &Default::default(), &lang, OpenModels::default);
        })
    }

    fn run_drawing_events(drawing: &mut Standalone, ctx: &egui::Context, screen: Rect, events: Vec<egui::Event>) {
        let mut out = step_drawing(drawing, ctx, screen, events);
        out.textures_delta.clear();
    }

    fn selected_rect_shapes(shape: &egui::Shape, out: &mut Vec<Rect>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| selected_rect_shapes(shape, out)),
            egui::Shape::Rect(rect) if rect.stroke.color == SELECTED && rect.stroke.width > 0.0 => out.push(rect.rect),
            _ => {}
        }
    }

    fn text_center_mm(text: &mcadr_drawing::sheet::PlacedText) -> [f64; 2] {
        let (sin, cos) = libm::sincos(text.style.angle_deg.to_radians());
        [text.anchor[0] + cos * text.width_mm * 0.5, text.anchor[1] + sin * text.width_mm * 0.5]
    }

    fn click_events(pos: Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
            egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() },
        ]
    }

    fn add_test_horizontal_dimension(drawing: &mut Standalone) {
        use mcadr_drawing::dimension::LinearDirection;
        let (sheet_name, dim) = {
            let page = &drawing.pages()[0];
            let view_key = page.views[0].key();
            let targets: Vec<_> = page.dimension_views[&view_key].targets(LinearDirection::Horizontal).collect();
            let (a_id, a_kind, a_points) = targets.iter().min_by(|a, b| a.2[0][0].total_cmp(&b.2[0][0])).unwrap();
            let (b_id, b_kind, b_points) = targets.iter().max_by(|a, b| a.2[0][0].total_cmp(&b.2[0][0])).unwrap();
            let placement = [f64::midpoint(a_points[0][0], b_points[0][0]), a_points[0][1].min(b_points[0][1]) - 18.0];
            let dim = serde_json::from_value(serde_json::json!({
                "view": view_key,
                "direction": "horizontal",
                "placement": placement,
                "anchors": [
                    { "id": format!("{a_id:?}"), "kind": a_kind },
                    { "id": format!("{b_id:?}"), "kind": b_kind }
                ]
            }))
            .unwrap();
            (page.name.clone(), dim)
        };
        drawing.add_dimension(&sheet_name, dim).unwrap();
    }

    #[test]
    fn dragging_selected_diameter_shelf_extends_leader_outside_part() {
        use mcadr_drawing::dimension::{DiameterStyle, SpherePrefix};
        use mcadr_model::drawing::dimensions::DiameterDimension;
        let dir = std::env::temp_dir().join(format!("mcadr-diameter-drag-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/revolve.json");
        std::fs::copy(source, dir.join("bushing.json")).unwrap();
        let path = dir.join("sheet.drawing.json");
        let drawing = serde_json::json!({
            "format": "mcadr-drawing/1",
            "source": "bushing.json",
            "sheets": [{
                "name": "sheet", "op": "drawing_sheet", "inputs": ["bushing"],
                "standard": "ESKD", "format": "A4"
            }]
        });
        std::fs::write(&path, serde_json::to_string_pretty(&drawing).unwrap()).unwrap();
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let (sheet_name, dim, circle_center) = {
            let page = &drawing.pages()[0];
            let (view_key, id, center, radius) = page
                .dimension_views
                .iter()
                .find_map(|(&view, geometry)| {
                    geometry.curve_targets().find_map(|(id, shape)| match shape {
                        Geometry::Arc { center, radius_mm, sweep_rad, .. } if sweep_rad == std::f64::consts::TAU && radius_mm > 2.0 => {
                            Some((view, id, center, radius_mm))
                        }
                        _ => None,
                    })
                })
                .expect("circle");
            let placement = [center[0] + radius + 12.0, center[1] + 6.0];
            let dim = DrawingAnnotation::Diameter(DiameterDimension {
                view: view_key,
                diameter_target: format!("{id:?}"),
                fraction: 0.0,
                placement,
                diameter_style: DiameterStyle::Inside,
                sphere: SpherePrefix::None,
                hole_group: None,
                label_offset: None,
                note: None,
                note_below: None,
                reference: false,
                role: Default::default(),
                qualifier: Default::default(),
                tolerance: None,
            });
            (page.name.clone(), dim, center)
        };
        drawing.add_dimension(&sheet_name, dim).unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        let (start, before, label_before) = {
            let page = &drawing.pages()[0];
            let mark = page.dimension_label(0).expect("dimension label").clone();
            let pos = drawing.view.canvas.screen(screen, [mark.center[0] + page.sheet.origin_x_mm, mark.center[1]]);
            (pos, page.annotations()[0].placement(), mark.center)
        };
        let target = start + Vec2::new(45.0, 0.0);
        for _ in 0..2 {
            run_drawing_events(
                &mut drawing,
                &ctx,
                screen,
                vec![
                    egui::Event::PointerMoved(start),
                    egui::Event::PointerButton { pos: start, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
                ],
            );
            run_drawing_events(&mut drawing, &ctx, screen, vec![egui::Event::PointerMoved(target)]);
            run_drawing_events(
                &mut drawing,
                &ctx,
                screen,
                vec![egui::Event::PointerButton { pos: target, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }],
            );
            wait_for_preview(&mut drawing);
        }
        let (after, label_after, fraction_before) = {
            let page = &drawing.pages()[0];
            (
                page.annotations()[0].placement(),
                page.dimension_label(0).expect("dimension label after drag").center,
                page.annotations()[0].curve_fraction().expect("diameter fraction"),
            )
        };
        assert!(after[0] > before[0] + 0.5, "shelf must follow the dragged number: {before:?} -> {after:?}");
        assert!(label_after[0] > label_before[0] + 0.5, "label must move with the extended leader: {label_before:?} -> {label_after:?}");

        // Shift+drag rotates the selected diameter around the hole; the leader and number follow.
        let (rotate_start, rotate_target, placement_before_rotate) = {
            let page = &drawing.pages()[0];
            let screen_point = |point: [f64; 2]| drawing.view.canvas.screen(screen, [point[0] + page.sheet.origin_x_mm, point[1]]);
            let dx = label_after[0] - circle_center[0];
            let dy = label_after[1] - circle_center[1];
            let rotated = [circle_center[0] - dy, circle_center[1] + dx];
            (screen_point(label_after), screen_point(rotated), page.annotations()[0].placement())
        };
        let rotated_events = |pressed: bool, pos: Pos2| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::SHIFT,
        };
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![egui::Event::ModifiersChanged(egui::Modifiers::SHIFT), egui::Event::PointerMoved(rotate_start), rotated_events(true, rotate_start)],
        );
        run_drawing_events(&mut drawing, &ctx, screen, vec![egui::Event::PointerMoved(rotate_target)]);
        run_drawing_events(&mut drawing, &ctx, screen, vec![rotated_events(false, rotate_target)]);
        run_drawing_events(&mut drawing, &ctx, screen, vec![egui::Event::ModifiersChanged(egui::Modifiers::NONE)]);
        wait_for_preview(&mut drawing);
        let page = &drawing.pages()[0];
        let fraction_after = page.annotations()[0].curve_fraction().expect("rotated diameter fraction");
        assert!((fraction_after - fraction_before - 0.25).abs() < 0.03, "rotated fraction {fraction_before} -> {fraction_after}");
        let placement_after = page.annotations()[0].placement();
        let angle_before = libm::atan2(placement_before_rotate[1] - circle_center[1], placement_before_rotate[0] - circle_center[0]);
        let angle_after = libm::atan2(placement_after[1] - circle_center[1], placement_after[0] - circle_center[0]);
        let turn = (angle_after - angle_before + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI;
        assert!((turn - std::f64::consts::FRAC_PI_2).abs() < 0.08, "placement must rotate with the arrow: {turn}");
        let _ = dir;
    }

    #[test]
    fn first_drag_selects_unselected_dimension_then_second_drag_moves_it() {
        let (dir, path) = make_sheet_flange_drawing("dimension-drag-select", false);
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        add_test_horizontal_dimension(&mut drawing);
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        let (start, before) = {
            let page = &drawing.pages()[0];
            let mark = page.dimension_label(0).expect("dimension label").clone();
            let pos = drawing.view.canvas.screen(screen, [mark.center[0] + page.sheet.origin_x_mm, mark.center[1]]);
            (pos, page.annotations()[0].placement())
        };
        let target = start + Vec2::new(30.0, 20.0);
        let drag_dimension = |drawing: &mut Standalone| {
            run_drawing_events(
                drawing,
                &ctx,
                screen,
                vec![
                    egui::Event::PointerMoved(start),
                    egui::Event::PointerButton { pos: start, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
                ],
            );
            run_drawing_events(drawing, &ctx, screen, vec![egui::Event::PointerMoved(target)]);
            run_drawing_events(
                drawing,
                &ctx,
                screen,
                vec![egui::Event::PointerButton { pos: target, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }],
            );
        };
        drag_dimension(&mut drawing);
        assert_eq!(drawing.view.selected_dimension(), Some((0, 0)), "the first drag selects the dimension");
        assert_eq!(drawing.pages()[0].annotations()[0].placement(), before, "the first drag must not move the dimension");
        drag_dimension(&mut drawing);
        wait_for_preview(&mut drawing);
        assert_eq!(drawing.view.selected_dimension(), Some((0, 0)), "the selected dimension stays selected after the drag");
        assert_ne!(drawing.pages()[0].annotations()[0].placement(), before, "the second drag moves the selected dimension");
        let _ = dir;
    }

    #[test]
    fn leader_selection_mode_delete_drag_and_editors() {
        use egui_kittest::kittest::Queryable;
        let (dir, path) = make_sheet_flange_drawing("leader-ui", false);
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let sheet = drawing.doc().unwrap().sheets()[0]["name"].as_str().unwrap().to_owned();
        let view = drawing.pages()[0].views[0].key();
        let leader = leader_test_annotation(&drawing.pages()[0], view);
        drawing.add_leader(&sheet, leader, OpenModels::default()).unwrap();
        drawing.set_technical_requirements(&sheet, vec!["* Размеры для справок.".into()]).unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let (label_center, origin_x) = {
            let page = &drawing.pages()[0];
            let label = page.dimension_label(0).expect("leader label").clone();
            (label.center, page.sheet.origin_x_mm)
        };
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        // First frame lays out the canvas and fixes its fit scale.
        drawing.set_drawing_selection_mode(DrawingSelectionMode::Views);
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        let label_centers_screen = {
            let page = &drawing.pages()[0];
            let hit = page.dimension_hits().iter().find(|hit| hit.annotation == 0).expect("leader hit");
            assert_eq!(hit.texts().len(), 2, "leader hit covers both text above and below the shelf");
            let point = |[x, y]: [f64; 2]| drawing.view.canvas.screen(screen, [x + page.sheet.origin_x_mm, y]);
            let centers: Vec<Pos2> = hit
                .texts()
                .filter_map(|index| page.sheet.texts.get(index))
                .map(|text| {
                    let center = text_center_mm(text);
                    point(center)
                })
                .collect();
            assert_eq!(centers.len(), 2);
            let label = page.dimension_label(0).expect("leader label");
            let rect = dimension_label_screen_rect(page, 0, label, &point);
            assert!(centers.iter().all(|&center| rect.contains(center)), "label rect must cover every leader line: {rect:?} {centers:?}");
            centers
        };
        let label_pos = drawing.view.canvas.screen(screen, [label_center[0] + origin_x, label_center[1]]);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(label_pos));
        assert_eq!(drawing.view.selected_leader(), None, "Views mode must not pick a leader");
        // A click far away resets egui's double-click counter before clicking the leader again.
        run_drawing_events(&mut drawing, &ctx, screen, click_events(Pos2::new(1050.0, 700.0)));
        drawing.set_drawing_selection_mode(DrawingSelectionMode::Leaders);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(label_pos));
        assert_eq!(drawing.view.selected_leader(), Some((0, 0)), "Leaders mode must pick the leader label");
        let mut output = step_drawing(&mut drawing, &ctx, screen, vec![]);
        output.textures_delta.clear();
        let mut selected_rects = Vec::new();
        for clipped in &output.shapes {
            selected_rect_shapes(&clipped.shape, &mut selected_rects);
        }
        assert!(
            selected_rects.iter().any(|rect| label_centers_screen.iter().all(|center| rect.contains(*center))),
            "selected leader highlight must cover both text lines: rects={selected_rects:?} lines={label_centers_screen:?}"
        );

        // Delete removes the leader as one undoable step.
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![egui::Event::Key { key: egui::Key::Delete, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }],
        );
        wait_for_preview(&mut drawing);
        assert!(drawing.pages()[0].annotations().is_empty(), "Delete removes selected leader");
        drawing.undo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        assert_eq!(drawing.pages()[0].annotations().len(), 1, "Undo restores the leader");
        drawing.redo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        assert!(drawing.pages()[0].annotations().is_empty(), "Redo removes it again");
        drawing.undo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);

        // Drag the leader shelf/label: the first drag only selects it, the second moves it.
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        let before = drawing.pages()[0].annotations()[0].placement();
        let start = drawing.view.canvas.screen(screen, [label_center[0] + origin_x, label_center[1]]);
        let target = start + Vec2::new(30.0, 20.0);
        let drag_leader = |drawing: &mut Standalone| {
            run_drawing_events(
                drawing,
                &ctx,
                screen,
                vec![
                    egui::Event::PointerMoved(start),
                    egui::Event::PointerButton { pos: start, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
                ],
            );
            run_drawing_events(drawing, &ctx, screen, vec![egui::Event::PointerMoved(target)]);
            run_drawing_events(
                drawing,
                &ctx,
                screen,
                vec![egui::Event::PointerButton { pos: target, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }],
            );
        };
        drag_leader(&mut drawing);
        assert_eq!(drawing.view.selected_leader(), Some((0, 0)), "the first drag selects the leader");
        assert_eq!(drawing.pages()[0].annotations()[0].placement(), before, "the first drag must not move the leader");
        drag_leader(&mut drawing);
        wait_for_preview(&mut drawing);
        assert_eq!(drawing.view.selected_leader(), Some((0, 0)), "the selected leader stays selected after the drag");
        let after = drawing.pages()[0].annotations()[0].placement();
        assert_ne!(after, before, "dragging the selected leader updates its stored placement");

        // Double click opens the leader editor.
        for _ in 0..16 {
            run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        }
        let (label_center, origin_x) = {
            let page = &drawing.pages()[0];
            let label = page.dimension_label(0).expect("leader label").clone();
            (label.center, page.sheet.origin_x_mm)
        };
        let pos = drawing.view.canvas.screen(screen, [label_center[0] + origin_x, label_center[1]]);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        assert!(drawing.view.leader_editor_open(), "double click on leader opens its editor");
        drawing.view.leader_editor = None;
        for _ in 0..16 {
            run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        }

        // Tree shows leader and TT rows, and double click on TT opens the technical requirements editor.
        let lang = crate::i18n::I18n::of("ru");
        let mut tree = egui_kittest::Harness::builder().with_size([420.0, 700.0]).build_ui_state(
            |ui, drawing: &mut Standalone| {
                drawing.show_tree(ui, &lang);
            },
            drawing,
        );
        tree.run();
        assert!(tree.query_by_label("Выноски и надписи: 1").is_some());
        assert!(tree.query_by_label("Технические требования: 1").is_some());
        let mut drawing = tree.into_state();
        let page_index = 0;
        let center = {
            let page = &drawing.pages()[page_index];
            let rect = page.tech_req_rects[0];
            [rect.x + rect.w * 0.5, rect.y + rect.h * 0.5]
        };
        let pos = drawing.view.canvas.screen(screen, [center[0] + drawing.pages()[page_index].sheet.origin_x_mm, center[1]]);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        assert!(drawing.view.requirements_editor_open(), "double click on TT opens its editor");
        let zoomed = drawing.view.canvas.view_state();
        let previous = drawing.view.requirements_editor.as_ref().and_then(|editor| editor.prev_canvas());
        assert!(previous.is_some() && previous != Some(zoomed), "TT editor zooms the camera and remembers the previous view");
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }],
        );
        assert!(!drawing.view.requirements_editor_open(), "Esc cancels the TT editor");
        assert_eq!(previous, Some(drawing.view.canvas.view_state()), "Esc restores the previous camera");

        // Selecting the TT block on the sheet and pressing Delete clears it, with Undo/Redo.
        let pos = drawing.view.canvas.screen(screen, [center[0] + drawing.pages()[page_index].sheet.origin_x_mm, center[1]]);
        drawing.set_drawing_selection_mode(DrawingSelectionMode::All);
        for _ in 0..16 {
            run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        }
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        assert_eq!(drawing.view.selected_requirements(), Some(0), "clicking the TT block selects its tree row");
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![egui::Event::Key { key: egui::Key::Delete, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }],
        );
        wait_for_preview(&mut drawing);
        assert!(drawing.pages()[0].technical_requirements.is_empty(), "Delete clears the selected TT block");
        drawing.undo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        assert_eq!(drawing.pages()[0].technical_requirements, vec!["* Размеры для справок."], "Undo restores TT");
        drawing.redo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        assert!(drawing.pages()[0].technical_requirements.is_empty(), "Redo clears TT again");
        let _ = dir;
    }

    fn harness_wait_ready(h: &mut egui_kittest::Harness<'_, Standalone>) {
        h.state_mut().wait_preview();
        assert!(h.state().preview_ready(), "preview did not finish");
        h.run();
    }

    fn harness_texts(h: &egui_kittest::Harness<'_, Standalone>) -> Vec<String> {
        fn collect(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect(shape, out)),
                egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &h.output().shapes {
            collect(&clipped.shape, &mut out);
        }
        out
    }

    #[test]
    fn requirements_editor_commit_via_section() {
        use egui_kittest::kittest::Queryable;
        let ctx = egui::Context::default();
        // Open the TT editor from the section and verify templates, live norm control and save.
        let (dir, path) = make_sheet_flange_drawing("leader-tr-ui", false);
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let sheet = drawing.doc().unwrap().sheets()[0]["name"].as_str().unwrap().to_owned();
        drawing.set_technical_requirements(&sheet, vec!["* Размеры для справок.".into()]).unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let lang2 = crate::i18n::I18n::of("ru");
        let mut h = egui_kittest::Harness::builder().with_size([1100.0, 750.0]).build_ui_state(
            move |ui, drawing: &mut Standalone| {
                drawing.show(ui, &Default::default(), &lang2, OpenModels::default);
            },
            drawing,
        );
        h.run();
        h.state_mut().open_requirements_editor_at(0);
        h.run();
        let texts = harness_texts(&h);
        for template in leaders::TECHNICAL_REQUIREMENT_TEMPLATES {
            assert!(texts.iter().any(|text| text == template), "missing GOST template button `{template}`: {texts:?}");
        }
        assert!(texts.iter().any(|text| text.contains("нет справочных размеров")), "norm-control Russian explanation missing: {texts:?}");
        h.get_by_label("Острые кромки притупить.").click();
        h.run();
        assert!(h.state().view.requirements_editor.as_ref().is_some_and(|editor| editor.text.contains("Острые кромки притупить.")));
        h.get_by_label("Применить").click();
        h.run();
        harness_wait_ready(&mut h);
        assert!(!h.state().view.requirements_editor_open(), "Apply closes the TT editor");
        assert_eq!(
            h.state().pages()[0].technical_requirements,
            vec!["* Размеры для справок.".to_owned(), "Острые кромки притупить.".to_owned()],
            "TT editor saves through set_technical_requirements"
        );
        h.state_mut().undo().unwrap();
        h.run();
        harness_wait_ready(&mut h);
        assert_eq!(h.state().pages()[0].technical_requirements, vec!["* Размеры для справок."], "Undo restores previous TT");
        let _ = dir;
    }

    #[test]
    fn standalone_mdw_double_click_on_every_technical_requirements_line_opens_editor() {
        let (dir, path) = make_sheet_flange_drawing("mdw-tt-lines", false);
        let mdw = path.with_file_name("sheet_flange.mdw");
        std::fs::copy(&path, &mdw).unwrap();
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(mdw, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let sheet = drawing.doc().unwrap().sheets()[0]["name"].as_str().unwrap().to_owned();
        drawing
            .set_technical_requirements(
                &sheet,
                vec![
                    "* Размеры для справок.".into(),
                    "** Размеры, обеспечиваемые инструментом.".into(),
                    "Неуказанные предельные отклонения размеров: H14, h14, ±IT14/2.".into(),
                ],
            )
            .unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        let line_count = drawing.pages()[0].technical_requirement_texts().len();
        assert!(line_count >= 3, "expected all technical requirement lines to be laid out, got {line_count}");
        let before_canvas = drawing.view.canvas.view_state();
        for line in 0..line_count {
            for _ in 0..16 {
                run_drawing_events(&mut drawing, &ctx, screen, vec![]);
            }
            let (center, origin_x) = {
                let page = &drawing.pages()[0];
                let text = &page.technical_requirement_texts()[line];
                (text_center_mm(text), page.sheet.origin_x_mm)
            };
            let pos = drawing.view.canvas.screen(screen, [center[0] + origin_x, center[1]]);
            run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
            run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
            assert!(drawing.view.requirements_editor_open(), "double click on technical requirements line {line} must open the TT editor");
            assert_ne!(drawing.view.canvas.view_state(), before_canvas, "each open zooms to the TT block");
            run_drawing_events(
                &mut drawing,
                &ctx,
                screen,
                vec![egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }],
            );
            assert!(!drawing.view.requirements_editor_open());
            assert_eq!(drawing.view.canvas.view_state(), before_canvas, "cancelling restores the camera before the next line");
        }
        let _ = dir;
    }

    #[test]
    fn inline_tt_editor_double_click_zoom_template_symbol_apply_and_camera_restore() {
        use egui_kittest::kittest::Queryable;
        let (dir, path) = make_sheet_flange_drawing("inline-tt-double", false);
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let sheet = drawing.doc().unwrap().sheets()[0]["name"].as_str().unwrap().to_owned();
        drawing.set_technical_requirements(&sheet, vec!["* Размеры для справок.".into()]).unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        let before_canvas = drawing.view.canvas.view_state();
        let pos = {
            let page = &drawing.pages()[0];
            let text = &page.technical_requirement_texts()[0];
            let center = text_center_mm(text);
            drawing.view.canvas.screen(screen, [center[0] + page.sheet.origin_x_mm, center[1]])
        };
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        assert!(drawing.view.requirements_editor_open(), "double click on the TT block opens the inline editor");
        let prev = drawing.view.requirements_editor.as_ref().and_then(|editor| editor.prev_canvas());
        assert_eq!(prev, Some(before_canvas), "the inline editor remembers the previous camera");
        assert_ne!(drawing.view.canvas.view_state(), before_canvas, "opening the TT editor zooms onto the TT block");

        let lang = crate::i18n::I18n::of("ru");
        let mut h = egui_kittest::Harness::builder().with_size([1100.0, 750.0]).build_ui_state(
            move |ui, drawing: &mut Standalone| {
                drawing.show(ui, &Default::default(), &lang, OpenModels::default);
            },
            drawing,
        );
        h.run();
        let texts = harness_texts(&h);
        for template in leaders::TECHNICAL_REQUIREMENT_TEMPLATES {
            assert!(texts.iter().any(|text| text == template), "missing GOST template button `{template}`: {texts:?}");
        }
        assert!(texts.iter().any(|text| text.contains("нет справочных размеров")), "live norm control must explain the dangling * note: {texts:?}");
        for symbol in ["⌀", "±", "°", "×", "²"] {
            assert!(texts.iter().any(|text| text == symbol), "missing quick symbol button `{symbol}`: {texts:?}");
        }
        h.get_by_label("Острые кромки притупить.").click();
        h.run();
        assert!(h.state().view.requirements_editor.as_ref().is_some_and(|editor| editor.text.contains("Острые кромки притупить.")));
        h.get_by_label("⌀").click();
        h.run();
        assert!(h.state().view.requirements_editor.as_ref().is_some_and(|editor| editor.text.contains('⌀')));
        h.get_by_label("Применить").click();
        h.run();
        harness_wait_ready(&mut h);
        assert!(!h.state().view.requirements_editor_open(), "Apply closes the inline TT editor");
        assert_eq!(h.state().view.canvas.view_state(), before_canvas, "Apply restores the previous camera");
        let saved = h.state().pages()[0].technical_requirements.clone();
        assert!(saved.iter().any(|line| line.contains("Острые кромки притупить.")), "template saved: {saved:?}");
        assert!(saved.iter().any(|line| line.contains('⌀')), "symbol saved: {saved:?}");
        h.state_mut().undo().unwrap();
        h.run();
        harness_wait_ready(&mut h);
        assert_eq!(h.state().pages()[0].technical_requirements, vec!["* Размеры для справок."], "Undo restores the previous TT");
        h.state_mut().redo().unwrap();
        h.run();
        harness_wait_ready(&mut h);
        assert_eq!(h.state().pages()[0].technical_requirements, saved, "Redo restores the edited TT");
        let _ = dir;
    }

    #[test]
    fn inline_tt_editor_button_opens_and_esc_cancel_or_ctrl_enter_commit_restores_camera() {
        use egui_kittest::kittest::Queryable;
        let (dir, path) = make_sheet_flange_drawing("inline-tt-button", false);
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let sheet = drawing.doc().unwrap().sheets()[0]["name"].as_str().unwrap().to_owned();
        drawing.set_technical_requirements(&sheet, vec!["Исходный пункт.".into()]).unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let lang = crate::i18n::I18n::of("ru");
        let mut h = egui_kittest::Harness::builder().with_size([1200.0, 750.0]).build_ui_state(
            move |ui, drawing: &mut Standalone| {
                let total = ui.available_size();
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(egui::vec2(320.0, total.y.max(1.0)), egui::Layout::top_down(egui::Align::Min), |ui| {
                        drawing.decoration_section(ui, &lang, OpenModels::default);
                    });
                    ui.allocate_ui_with_layout(
                        egui::vec2((total.x - 320.0).max(1.0), total.y.max(1.0)),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            drawing.show(ui, &Default::default(), &lang, OpenModels::default);
                        },
                    );
                });
            },
            drawing,
        );
        h.run();
        let before_canvas = h.state().view.canvas.view_state();
        h.get_by_label("Технические требования").click();
        h.run();
        assert!(h.state().view.requirements_editor_open(), "the section button opens the inline TT editor");
        assert_eq!(h.state().view.requirements_editor.as_ref().and_then(|editor| editor.prev_canvas()), Some(before_canvas));
        assert_ne!(h.state().view.canvas.view_state(), before_canvas, "button opening zooms onto the TT block");
        h.state_mut().view.requirements_editor.as_mut().unwrap().text = "Отменённая правка.".into();
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(!h.state().view.requirements_editor_open(), "Esc closes the inline TT editor");
        assert_eq!(h.state().view.canvas.view_state(), before_canvas, "Esc restores the previous camera");
        assert_eq!(h.state().pages()[0].technical_requirements, vec!["Исходный пункт."], "Esc cancels edits");

        h.get_by_label("Технические требования").click();
        h.run();
        assert!(h.state().view.requirements_editor_open());
        h.state_mut().view.requirements_editor.as_mut().unwrap().text = "Первый пункт.\nВторой пункт.".into();
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
        h.run();
        harness_wait_ready(&mut h);
        assert!(!h.state().view.requirements_editor_open(), "Ctrl+Enter commits and closes the inline TT editor");
        assert_eq!(h.state().view.canvas.view_state(), before_canvas, "Ctrl+Enter restores the previous camera");
        assert_eq!(
            h.state().pages()[0].technical_requirements,
            vec!["Первый пункт.".to_owned(), "Второй пункт.".to_owned()],
            "Ctrl+Enter saves the TT lines"
        );
        let _ = dir;
    }

    fn key_event(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
    }

    #[test]
    fn leader_tool_continuous_inline_creation_enter_mouse_commit_and_escape() {
        let (dir, path) = make_sheet_flange_drawing("leader-continuous", false);
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        drawing.toggle_leader_tool();
        assert!(drawing.view.leader_tool_active(), "hotkey/button helper arms the leader tool");
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        let frame = drawing.pages()[0].sheet.frame;
        let origin_x = drawing.pages()[0].sheet.origin_x_mm;
        let screen_pos = |drawing: &Standalone, point: [f64; 2]| drawing.view.canvas.screen(screen, [point[0] + origin_x, point[1]]);

        // First leader: support click -> shelf click -> inline top text -> Tab -> bottom text -> Enter.
        let support1 = [frame.x + 25.0, frame.y + frame.h - 45.0];
        let shelf1 = [frame.x + 55.0, frame.y + frame.h - 40.0];
        let support1_pos = screen_pos(&drawing, support1);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(support1_pos));
        let shelf1_pos = screen_pos(&drawing, shelf1);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(shelf1_pos));
        assert!(drawing.view.leader_tool.as_ref().is_some_and(leaders::LeaderTool::editor_active), "shelf click opens the inline editor");
        run_drawing_events(&mut drawing, &ctx, screen, vec![egui::Event::Text("Верх1".into())]);
        run_drawing_events(&mut drawing, &ctx, screen, vec![key_event(egui::Key::Enter, egui::Modifiers::SHIFT)]);
        run_drawing_events(&mut drawing, &ctx, screen, vec![egui::Event::Text("Верх2".into())]);
        run_drawing_events(&mut drawing, &ctx, screen, vec![key_event(egui::Key::Tab, egui::Modifiers::NONE)]);
        run_drawing_events(&mut drawing, &ctx, screen, vec![egui::Event::Text("Низ".into())]);
        run_drawing_events(&mut drawing, &ctx, screen, vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)]);
        wait_for_preview(&mut drawing);
        assert!(drawing.view.leader_tool_active(), "Enter commits but keeps the tool active");
        let first = drawing.pages()[0].annotations().first().cloned().expect("first leader");
        let DrawingAnnotation::Leader(first) = first else { panic!("expected leader") };
        assert_eq!(first.text_above, vec!["Верх1", "Верх2"], "Shift+Enter breaks the line inside the top field");
        assert_eq!(first.text_below, vec!["Низ"]);

        // Second leader: mouse click outside the inline editor commits and keeps the tool active.
        let support2 = [frame.x + 25.0, frame.y + frame.h - 70.0];
        let shelf2 = [frame.x + 55.0, frame.y + frame.h - 65.0];
        let support2_pos = screen_pos(&drawing, support2);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(support2_pos));
        let shelf2_pos = screen_pos(&drawing, shelf2);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(shelf2_pos));
        assert!(drawing.view.leader_tool.as_ref().is_some_and(leaders::LeaderTool::editor_active));
        run_drawing_events(&mut drawing, &ctx, screen, vec![egui::Event::Text("Мышь".into())]);
        let anchor = screen_pos(&drawing, shelf2);
        let outside = Pos2::new(if anchor.x < 550.0 { 1080.0 } else { 20.0 }, 730.0);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(outside));
        wait_for_preview(&mut drawing);
        assert!(drawing.view.leader_tool_active(), "outside click commits and keeps the tool active");
        assert_eq!(drawing.pages()[0].annotations().len(), 2, "two leaders created by the continuous tool");
        let DrawingAnnotation::Leader(second) = drawing.pages()[0].annotations()[1].clone() else { panic!("expected leader") };
        assert_eq!(second.text_above, vec!["Мышь"]);

        // Esc in the text cancels the unfinished leader; the second Esc closes the tool.
        let support3 = [frame.x + 25.0, frame.y + frame.h - 95.0];
        let shelf3 = [frame.x + 55.0, frame.y + frame.h - 90.0];
        let support3_pos = screen_pos(&drawing, support3);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(support3_pos));
        let shelf3_pos = screen_pos(&drawing, shelf3);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(shelf3_pos));
        assert!(drawing.view.leader_tool.as_ref().is_some_and(leaders::LeaderTool::editor_active));
        run_drawing_events(&mut drawing, &ctx, screen, vec![key_event(egui::Key::Escape, egui::Modifiers::NONE)]);
        assert!(drawing.view.leader_tool_active(), "first Esc only cancels the unfinished leader");
        assert!(!drawing.view.leader_tool.as_ref().unwrap().editor_active(), "the inline editor closes after cancelling");
        assert_eq!(drawing.pages()[0].annotations().len(), 2, "cancelled leader is not added");
        run_drawing_events(&mut drawing, &ctx, screen, vec![key_event(egui::Key::Escape, egui::Modifiers::NONE)]);
        assert!(!drawing.view.leader_tool_active(), "second Esc closes the tool");
        let _ = dir;
    }

    #[test]
    fn leader_tool_n_key_arms_an_extra_pointer() {
        let (dir, path) = make_sheet_flange_drawing("leader-extra-n", false);
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        drawing.toggle_leader_tool();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        let frame = drawing.pages()[0].sheet.frame;
        let origin_x = drawing.pages()[0].sheet.origin_x_mm;
        let screen_pos = |drawing: &Standalone, point: [f64; 2]| drawing.view.canvas.screen(screen, [point[0] + origin_x, point[1]]);
        let first = [frame.x + 25.0, frame.y + frame.h - 45.0];
        let second = [frame.x + 75.0, frame.y + frame.h - 55.0];
        let first_pos = screen_pos(&drawing, first);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(first_pos));
        assert_eq!(drawing.view.leader_tool.as_ref().map(leaders::LeaderTool::pointer_count), Some(1));
        assert!(!drawing.view.leader_tool.as_ref().unwrap().add_pointer);
        run_drawing_events(&mut drawing, &ctx, screen, vec![key_event(egui::Key::N, egui::Modifiers::NONE)]);
        assert!(drawing.view.leader_tool.as_ref().unwrap().add_pointer, "N arms another pointer while the tool waits for support/shelf clicks");
        let second_pos = screen_pos(&drawing, second);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(second_pos));
        assert_eq!(drawing.view.leader_tool.as_ref().map(leaders::LeaderTool::pointer_count), Some(2), "next click adds the second tip");
        assert!(!drawing.view.leader_tool.as_ref().unwrap().add_pointer, "the armed pointer resets after the click");
        let _ = dir;
    }

    fn collect_selected_line_segments(shape: &egui::Shape, out: &mut Vec<[Pos2; 2]>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect_selected_line_segments(shape, out)),
            egui::Shape::LineSegment { points, stroke } if stroke.color == SELECTED => out.push(*points),
            egui::Shape::Path(path) if matches!(path.stroke.color, egui::epaint::ColorMode::Solid(color) if color == SELECTED) => {
                out.extend(path.points.windows(2).map(|points| [points[0], points[1]]));
            }
            _ => {}
        }
    }

    fn collect_selected_texts(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect_selected_texts(shape, out)),
            egui::Shape::Text(text) if text.fallback_color == SELECTED => out.push(text.galley.text().to_owned()),
            _ => {}
        }
    }

    fn collect_accent_rects(shape: &egui::Shape, out: &mut Vec<egui::epaint::RectShape>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect_accent_rects(shape, out)),
            egui::Shape::Rect(rect) if rect.stroke.color == title_block_editor::ACCENT_COLOR => out.push(rect.clone()),
            _ => {}
        }
    }

    #[test]
    fn leader_tool_previews_rubber_band_line_to_hover_after_first_pointer() {
        let (dir, path) = make_sheet_flange_drawing("leader-rubber-band", false);
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        drawing.toggle_leader_tool();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        let page = &drawing.pages()[0];
        let frame = page.sheet.frame;
        let origin_x = page.sheet.origin_x_mm;
        let support = [frame.x + 25.0, frame.y + frame.h - 45.0];
        let support_pos = drawing.view.canvas.screen(screen, [support[0] + origin_x, support[1]]);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(support_pos));
        let tool = drawing.view.leader_tool.as_ref().unwrap();
        assert_eq!(tool.pointer_count(), 1);
        assert!(!tool.editor_active(), "shelf is not fixed after the support click");
        let hover_paper = [frame.x + frame.w * 0.5, frame.y + frame.h * 0.5];
        let preview = tool.preview_annotation(hover_paper).expect("rubber-band preview after the first pointer");
        assert_eq!(preview.placement, hover_paper, "preview follows the hover cursor");
        assert!(preview.text_above.is_empty() && preview.text_below.is_empty(), "preview uses a short empty shelf");
        let hover_pos = drawing.view.canvas.screen(screen, [hover_paper[0] + origin_x, hover_paper[1]]);
        let mut out = step_drawing(&mut drawing, &ctx, screen, vec![egui::Event::PointerMoved(hover_pos)]);
        out.textures_delta.clear();
        let mut lines = Vec::new();
        for clipped in &out.shapes {
            collect_selected_line_segments(&clipped.shape, &mut lines);
        }
        assert!(lines.len() >= 2, "live preview must draw the leader line and shelf: {lines:?}");
        assert!(
            lines.iter().any(|points| (points[0].y - hover_pos.y).abs() <= 1.5
                && (points[1].y - hover_pos.y).abs() <= 1.5
                && (points[0].x - points[1].x).abs() > 1.0),
            "live preview must draw the horizontal shelf at the cursor: {lines:?} cursor={hover_pos:?}"
        );
        let _ = dir;
    }

    #[test]
    fn single_click_selects_leader_inside_view_in_all_mode_and_deletes_or_drags_it() {
        use mcadr_model::drawing::dimensions::{LeaderTarget, LeaderTipSpec};
        let (dir, path) = make_sheet_flange_drawing("leader-inside-view", false);
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let (sheet, view, origin, size, leader) = {
            let page = &drawing.pages()[0];
            let view = page.views[0].key();
            let origin = page.views[0].origin;
            let [w, h] = page.view_size(&page.views[0]).unwrap();
            let tip = [origin[0] + w * 0.3, origin[1] + h * 0.55];
            let placement = [origin[0] + w * 0.55, origin[1] + h * 0.45];
            let leader = LeaderAnnotation {
                view,
                tips: vec![LeaderTipSpec { target: LeaderTarget::Point { point: tip }, ending: None, bend: None }],
                kind: mcadr_drawing::leader::LeaderKind::Note,
                text_above: vec!["Метка".into()],
                text_below: Vec::new(),
                placement,
                shelf_side: mcadr_drawing::leader::LeaderShelfSide::Right,
                thickness_callout: false,
            };
            (page.name.clone(), view, origin, [w, h], leader)
        };
        drawing.add_leader(&sheet, leader, OpenModels::default()).unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        drawing.set_drawing_selection_mode(DrawingSelectionMode::All);
        for _ in 0..16 {
            run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        }
        let view_screen = {
            let page = &drawing.pages()[0];
            let point = |[x, y]: [f64; 2]| drawing.view.canvas.screen(screen, [x + page.sheet.origin_x_mm, y]);
            Rect::from_two_pos(point(origin), point([origin[0] + size[0], origin[1] + size[1]]))
        };
        let label_pos = {
            let page = &drawing.pages()[0];
            let mark = page.dimension_label(0).expect("leader label").clone();
            let pos = drawing.view.canvas.screen(screen, [mark.center[0] + page.sheet.origin_x_mm, mark.center[1]]);
            assert!(view_screen.contains(pos), "test leader label must lie inside the view rectangle: {pos:?} in {view_screen:?}");
            pos
        };
        run_drawing_events(&mut drawing, &ctx, screen, click_events(label_pos));
        assert_eq!(drawing.view.selected_leader(), Some((0, 0)), "All mode click on a leader inside a view picks the leader");
        assert_eq!(drawing.view.selected_view, None, "the background view must not steal the leader click");
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![egui::Event::Key { key: egui::Key::Delete, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }],
        );
        wait_for_preview(&mut drawing);
        assert!(drawing.pages()[0].annotations().is_empty(), "Delete removes the leader selected by a single click");
        drawing.undo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        assert_eq!(drawing.pages()[0].annotations().len(), 1, "Undo restores the leader");
        for _ in 0..16 {
            run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        }
        let label_pos = {
            let page = &drawing.pages()[0];
            let mark = page.dimension_label(0).expect("leader label").clone();
            drawing.view.canvas.screen(screen, [mark.center[0] + page.sheet.origin_x_mm, mark.center[1]])
        };
        run_drawing_events(&mut drawing, &ctx, screen, click_events(label_pos));
        assert_eq!(drawing.view.selected_leader(), Some((0, 0)));
        let before = drawing.pages()[0].annotations()[0].placement();
        let target = label_pos + Vec2::new(24.0, 14.0);
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![
                egui::Event::PointerMoved(label_pos),
                egui::Event::PointerButton { pos: label_pos, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
            ],
        );
        run_drawing_events(&mut drawing, &ctx, screen, vec![egui::Event::PointerMoved(target)]);
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![egui::Event::PointerButton { pos: target, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }],
        );
        wait_for_preview(&mut drawing);
        assert_ne!(drawing.pages()[0].annotations()[0].placement(), before, "a drag immediately moves the leader selected by a single click");
        // In Views mode the same click inside the view rectangle selects the view, not the leader.
        drawing.set_drawing_selection_mode(DrawingSelectionMode::Views);
        for _ in 0..16 {
            run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        }
        let label_pos = {
            let page = &drawing.pages()[0];
            let mark = page.dimension_label(0).expect("leader label").clone();
            drawing.view.canvas.screen(screen, [mark.center[0] + page.sheet.origin_x_mm, mark.center[1]])
        };
        run_drawing_events(&mut drawing, &ctx, screen, click_events(label_pos));
        assert_eq!(drawing.view.selected_leader(), None, "Views mode must not select the leader");
        assert_eq!(drawing.view.selected_view, Some((0, view)), "Views mode selects the view under the same point");
        let _ = dir;
    }

    #[test]
    fn dark_theme_two_row_inline_editor_is_compact_and_uses_theme_colors() {
        let (dir, path) = make_sheet_flange_drawing("leader-dark-inline", false);
        let ctx = egui::Context::default();
        ctx.set_theme(egui::ThemePreference::Dark);
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let sheet = drawing.doc().unwrap().sheets()[0]["name"].as_str().unwrap().to_owned();
        let view = drawing.pages()[0].views[0].key();
        let mut leader = leader_test_annotation(&drawing.pages()[0], view);
        leader.text_above = vec!["A".into()];
        leader.text_below = vec!["B".into()];
        drawing.add_leader(&sheet, leader, OpenModels::default()).unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        let pos = {
            let page = &drawing.pages()[0];
            let mark = page.dimension_label(0).expect("leader label").clone();
            drawing.view.canvas.screen(screen, [mark.center[0] + page.sheet.origin_x_mm, mark.center[1]])
        };
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        assert!(drawing.view.leader_editor_open(), "double click opens the inline leader editor");
        let mut out = step_drawing(&mut drawing, &ctx, screen, vec![]);
        out.textures_delta.clear();
        let mut rects = Vec::new();
        for clipped in &out.shapes {
            collect_accent_rects(&clipped.shape, &mut rects);
        }
        assert!(!rects.is_empty(), "the inline editor frame must be painted");
        let card = rects.iter().max_by(|a, b| (a.rect.width() * a.rect.height()).total_cmp(&(b.rect.width() * b.rect.height()))).unwrap();
        assert_ne!(card.fill, Color32::WHITE, "dark theme must not paint the inline editor white");
        assert!(card.fill.r() < 128 && card.fill.g() < 128 && card.fill.b() < 128, "inline editor fill must be dark: {:?}", card.fill);
        assert!(card.rect.width() <= 160.0, "empty/short inline editor must stay narrow: {:?}", card.rect);
        assert!(card.rect.height() <= 64.0, "single-line fields must keep the inline editor compact: {:?}", card.rect);
        assert!((card.stroke.width - 1.0).abs() < 0.01, "inline editor must use a thin 1px accent border");
        let _ = dir;
    }

    #[test]
    fn double_click_leader_opens_inline_two_row_editor_with_tab_and_undo_redo() {
        let (dir, path) = make_sheet_flange_drawing("leader-inline-edit", false);
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let sheet = drawing.doc().unwrap().sheets()[0]["name"].as_str().unwrap().to_owned();
        let view = drawing.pages()[0].views[0].key();
        let mut leader = leader_test_annotation(&drawing.pages()[0], view);
        leader.text_above = vec!["Верх".into()];
        leader.text_below = vec!["Низ".into()];
        drawing.add_leader(&sheet, leader, OpenModels::default()).unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        let pos = {
            let page = &drawing.pages()[0];
            let mark = page.dimension_label(0).expect("leader label").clone();
            drawing.view.canvas.screen(screen, [mark.center[0] + page.sheet.origin_x_mm, mark.center[1]])
        };
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        assert!(drawing.view.leader_editor_open(), "double click opens the inline leader editor");
        let select_all = egui::Modifiers::COMMAND | egui::Modifiers::CTRL;
        run_drawing_events(&mut drawing, &ctx, screen, vec![key_event(egui::Key::A, select_all)]);
        run_drawing_events(&mut drawing, &ctx, screen, vec![egui::Event::Text("Новый верх".into())]);
        run_drawing_events(&mut drawing, &ctx, screen, vec![key_event(egui::Key::Tab, egui::Modifiers::NONE)]);
        run_drawing_events(&mut drawing, &ctx, screen, vec![key_event(egui::Key::A, select_all)]);
        run_drawing_events(&mut drawing, &ctx, screen, vec![egui::Event::Text("Новый низ".into())]);
        run_drawing_events(&mut drawing, &ctx, screen, vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)]);
        wait_for_preview(&mut drawing);
        assert!(!drawing.view.leader_editor_open(), "Enter closes the inline leader editor");
        let DrawingAnnotation::Leader(updated) = drawing.pages()[0].annotations()[0].clone() else { panic!("expected leader") };
        assert_eq!(updated.text_above, vec!["Новый верх"]);
        assert_eq!(updated.text_below, vec!["Новый низ"]);
        drawing.undo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let DrawingAnnotation::Leader(undone) = drawing.pages()[0].annotations()[0].clone() else { panic!("expected leader") };
        assert_eq!(undone.text_above, vec!["Верх"]);
        assert_eq!(undone.text_below, vec!["Низ"]);
        drawing.redo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let DrawingAnnotation::Leader(redone) = drawing.pages()[0].annotations()[0].clone() else { panic!("expected leader") };
        assert_eq!(redone.text_above, vec!["Новый верх"]);
        assert_eq!(redone.text_below, vec!["Новый низ"]);
        let _ = dir;
    }

    #[test]
    fn double_click_dimension_opens_inline_two_row_editor_with_tab_note_below_and_undo_redo() {
        let (dir, path) = make_sheet_flange_drawing("dimension-inline-edit", false);
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        add_test_horizontal_dimension(&mut drawing);
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        let pos = {
            let page = &drawing.pages()[0];
            let mark = page.dimension_label(0).expect("dimension label").clone();
            drawing.view.canvas.screen(screen, [mark.center[0] + page.sheet.origin_x_mm, mark.center[1]])
        };
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        assert!(drawing.view.dimension_editor_open(), "double click opens the inline dimension editor");
        run_drawing_events(&mut drawing, &ctx, screen, vec![egui::Event::Text("Примечание".into())]);
        run_drawing_events(&mut drawing, &ctx, screen, vec![key_event(egui::Key::Tab, egui::Modifiers::NONE)]);
        run_drawing_events(&mut drawing, &ctx, screen, vec![egui::Event::Text("Второй ряд".into())]);
        run_drawing_events(&mut drawing, &ctx, screen, vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)]);
        wait_for_preview(&mut drawing);
        assert!(!drawing.view.dimension_editor_open(), "Enter closes the inline dimension editor");
        let updated = drawing.pages()[0].annotations()[0].clone();
        assert_eq!(updated.note(), Some("Примечание"));
        assert_eq!(updated.note_below(), Some("Второй ряд"));
        let hit = drawing.pages()[0].dimension_hits()[0].clone();
        assert_eq!(hit.texts().count(), 2, "dimension hit covers both text rows");
        drawing.undo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let undone = drawing.pages()[0].annotations()[0].clone();
        assert_eq!(undone.note(), None);
        assert_eq!(undone.note_below(), None);
        assert_eq!(drawing.pages()[0].dimension_hits()[0].texts().count(), 1);
        drawing.redo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let redone = drawing.pages()[0].annotations()[0].clone();
        assert_eq!(redone.note(), Some("Примечание"));
        assert_eq!(redone.note_below(), Some("Второй ряд"));
        let _ = dir;
    }

    fn make_sheet_bends_drawing(name: &str) -> (PathBuf, PathBuf) {
        use mcadr_model::drawing::{FlatView, ViewSource};
        let dir = std::env::temp_dir().join(format!("mcadr-ui-bends-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let models = dir.join("models");
        let drawings = dir.join("drawings");
        std::fs::create_dir_all(&models).unwrap();
        std::fs::create_dir_all(&drawings).unwrap();
        let model_path = models.join("sheet_v_tabs.json");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/sheet_v_tabs.json");
        std::fs::copy(fixture, &model_path).unwrap();
        let doc = mcadr_model::parse_doc(&std::fs::read_to_string(&model_path).unwrap()).unwrap();
        let drawing_path = drawings.join("sheet_v_tabs.drawing.json");
        let choice = ViewSource::flat_choices(&drawing_path, &model_path, &doc, None).unwrap().remove(0);
        let mut session = DrawingSession::new_empty(&drawing_path).unwrap();
        session.update_sheet_format(0, "A4", Some("landscape")).unwrap();
        session
            .set_sheet_flat(0, Some(FlatView { source: choice.source, origin: None, scale: None, rotated_90: false, breaks: Vec::new() }))
            .unwrap();
        session.save().unwrap();
        (dir, drawing_path)
    }

    fn bend_test_callout_key(drawing: &Standalone) -> String {
        drawing.pages()[0]
            .bend_callouts
            .iter()
            .find(|callout| callout.order == 1 && callout.key != BEND_LS_CALLOUT_KEY)
            .expect("bend callout of order 1")
            .key
            .clone()
    }

    fn bend_callout_screen_center(drawing: &Standalone, screen: Rect, key: &str) -> Pos2 {
        let page = &drawing.pages()[0];
        let callout = page.bend_callouts.iter().find(|callout| callout.key == key).expect("bend callout");
        let point = |[x, y]: [f64; 2]| drawing.view.canvas.screen(screen, [x + page.sheet.origin_x_mm, y]);
        point([callout.rect[0] + callout.rect[2] * 0.5, callout.rect[1] + callout.rect[3] * 0.5])
    }

    fn bend_table_screen_center(drawing: &Standalone, screen: Rect) -> Pos2 {
        let page = &drawing.pages()[0];
        let [x, y, w, h] = page.bend_table_rect.expect("bend table rect");
        let point = |[x, y]: [f64; 2]| drawing.view.canvas.screen(screen, [x + page.sheet.origin_x_mm, y]);
        point([x + w * 0.5, y + h * 0.5])
    }

    fn idle_frames(drawing: &mut Standalone, ctx: &egui::Context, screen: Rect) {
        for _ in 0..16 {
            run_drawing_events(drawing, ctx, screen, vec![]);
        }
    }

    fn drag_primary(drawing: &mut Standalone, ctx: &egui::Context, screen: Rect, from: Pos2, to: Pos2) {
        run_drawing_events(
            drawing,
            ctx,
            screen,
            vec![
                egui::Event::PointerMoved(from),
                egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
            ],
        );
        run_drawing_events(drawing, ctx, screen, vec![egui::Event::PointerMoved(to)]);
        run_drawing_events(
            drawing,
            ctx,
            screen,
            vec![egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }],
        );
    }

    fn harness_double_click(h: &mut egui_kittest::Harness<'_, Standalone>, pos: Pos2) {
        h.hover_at(pos);
        h.input_mut().events.push(egui::Event::PointerMoved(pos));
        for _ in 0..2 {
            h.input_mut().events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            });
            h.input_mut().events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            });
        }
        h.run();
    }

    fn bend_tree_canvas_harness(drawing: Standalone, lang: crate::i18n::I18n) -> egui_kittest::Harness<'static, Standalone> {
        egui_kittest::Harness::builder().with_size([1360.0, 960.0]).build_ui_state(
            move |ui, drawing: &mut Standalone| {
                let total = ui.available_size();
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(egui::vec2(340.0, total.y.max(1.0)), egui::Layout::top_down(egui::Align::Min), |ui| {
                        drawing.show_tree(ui, &lang);
                    });
                    ui.allocate_ui_with_layout(
                        egui::vec2((total.x - 340.0).max(1.0), total.y.max(1.0)),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            drawing.show(ui, &BTreeMap::new(), &lang, OpenModels::default);
                        },
                    );
                });
            },
            drawing,
        )
    }

    #[test]
    fn bend_callout_selection_modes_tree_and_highlight() {
        use egui_kittest::kittest::Queryable;
        let (dir, path) = make_sheet_bends_drawing("selection");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        assert_eq!(drawing.pages()[0].bend_callouts.len(), 4, "3 bends + ЛС (3)");
        let key = bend_test_callout_key(&drawing);
        let pos = bend_callout_screen_center(&drawing, screen, &key);

        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        assert_eq!(drawing.view.selected_bend_callout(), Some((0, key.clone())), "All mode selects a bend callout");
        assert_eq!(drawing.view.selected_view(), None);
        let expected = {
            let page = &drawing.pages()[0];
            let callout = page.bend_callouts.iter().find(|callout| callout.key == key).unwrap();
            let point = |[x, y]: [f64; 2]| drawing.view.canvas.screen(screen, [x + page.sheet.origin_x_mm, y]);
            paper_rect_screen(callout.rect, point).expand(2.5)
        };
        let mut output = step_drawing(&mut drawing, &ctx, screen, vec![]);
        output.textures_delta.clear();
        let mut selected_rects = Vec::new();
        for clipped in &output.shapes {
            selected_rect_shapes(&clipped.shape, &mut selected_rects);
        }
        assert!(
            selected_rects.iter().any(|rect| (rect.center() - expected.center()).length() < 2.0 && (rect.width() - expected.width()).abs() < 2.0),
            "selected callout highlight must frame its rect: {selected_rects:?} expected {expected:?}"
        );

        // Other selection modes do not pick a bend callout.
        for mode in [DrawingSelectionMode::Views, DrawingSelectionMode::Dimensions, DrawingSelectionMode::Tables] {
            drawing.clear_selection();
            drawing.set_drawing_selection_mode(mode);
            idle_frames(&mut drawing, &ctx, screen);
            run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
            assert_eq!(drawing.view.selected_bend_callout(), None, "{mode:?} must not pick a bend callout");
        }
        drawing.clear_selection();
        drawing.set_drawing_selection_mode(DrawingSelectionMode::Leaders);
        idle_frames(&mut drawing, &ctx, screen);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        assert_eq!(drawing.view.selected_bend_callout(), Some((0, key.clone())), "Leaders mode picks a bend callout");

        // Selecting another entity clears the bend callout.
        drawing.set_drawing_selection_mode(DrawingSelectionMode::All);
        idle_frames(&mut drawing, &ctx, screen);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        assert_eq!(drawing.view.selected_bend_callout(), Some((0, key.clone())));
        let table_center = drawing.pages()[0]
            .bend_table_rect
            .map(|[x, y, w, h]| drawing.view.canvas.screen(screen, [x + w * 0.5 + drawing.pages()[0].sheet.origin_x_mm, y + h * 0.5]));
        if let Some(table_center) = table_center {
            idle_frames(&mut drawing, &ctx, screen);
            run_drawing_events(&mut drawing, &ctx, screen, click_events(table_center));
            assert_eq!(drawing.view.selected_bend_callout(), None, "picking the bend table clears the bend callout");
        }

        // Tree group and rows show bend callouts; clicking a row selects it.
        let lang = crate::i18n::I18n::of("ru");
        let mut h = egui_kittest::Harness::builder()
            .with_size([420.0, 900.0])
            .build_ui_state(|ui, drawing: &mut Standalone| drawing.show_tree(ui, &lang), drawing);
        h.run();
        let heading = format!("{}: 4", lang.t("drawing-bend-callouts", "Bend callouts"));
        assert!(h.query_by_label(&heading).is_some(), "tree heading `{heading}` missing");
        let row = lang.f("drawing-bend-callout-row", "{ $text } — bend callout", &[("text", "1")]);
        let row_node = h.query_by_label(&row).expect("bend callout row in tree");
        row_node.click();
        h.run();
        assert_eq!(h.state().view.selected_bend_callout(), Some((0, key.clone())), "tree row selects the bend callout");
        assert_eq!(h.state().selected_sheet(), 0);
        let row_rect = h.query_by_label(&row).unwrap().rect();
        harness_double_click(&mut h, row_rect.center());
        assert!(
            matches!(
                &h.state().view.inline_note_edit,
                Some(InlineNoteEdit::BendCallout { key: edited_key, .. }) if edited_key == &key
            ),
            "double click on a tree row opens the callout note editor"
        );
        let _ = dir;
    }

    #[test]
    fn bend_callout_drag_select_move_undo_redo_and_escape() {
        let (dir, path) = make_sheet_bends_drawing("drag");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        let key = bend_test_callout_key(&drawing);
        let before = drawing.pages()[0].bend_callouts.iter().find(|callout| callout.key == key).unwrap().placement;
        let from = bend_callout_screen_center(&drawing, screen, &key);
        let to = from + Vec2::new(36.0, 24.0);
        drawing.clear_selection();
        idle_frames(&mut drawing, &ctx, screen);

        // The first drag on an unselected callout only selects it.
        drag_primary(&mut drawing, &ctx, screen, from, to);
        assert_eq!(drawing.view.selected_bend_callout(), Some((0, key.clone())), "first drag selects the bend callout");
        let unchanged = drawing.pages()[0].bend_callouts.iter().find(|callout| callout.key == key).unwrap();
        assert_eq!(unchanged.placement, before, "first drag must not move the callout");
        assert!(!unchanged.is_manual);

        // The second drag moves it; a live preview is drawn while dragging.
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![
                egui::Event::PointerMoved(from),
                egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
            ],
        );
        run_drawing_events(&mut drawing, &ctx, screen, vec![egui::Event::PointerMoved(to)]);
        assert!(drawing.view.bend_callout_drag.is_some(), "selected callout starts dragging");
        assert!(
            drawing.view.bend_callout_drag.as_ref().is_some_and(|drag| drag.delta[0].abs() > 1.0 && drag.delta[1].abs() > 1.0),
            "drag delta follows the pointer in paper millimetres"
        );
        let mut output = step_drawing(&mut drawing, &ctx, screen, vec![]);
        output.textures_delta.clear();
        let mut lines = Vec::new();
        for clipped in &output.shapes {
            collect_selected_line_segments(&clipped.shape, &mut lines);
        }
        assert!(!lines.is_empty(), "live drag preview draws callout strokes");
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }],
        );
        wait_for_preview(&mut drawing);
        let moved = drawing.pages()[0].bend_callouts.iter().find(|callout| callout.key == key).unwrap();
        let after = moved.placement;
        assert!(moved.is_manual, "dragging stores a manual placement");
        assert!((after[0] - before[0]).abs() > 1.0 && (after[1] - before[1]).abs() > 1.0, "callout placement moved: {before:?} -> {after:?}");
        let meta = &drawing.doc().unwrap().sheets()[0]["metadata"]["drawing.bend_callouts"][key.as_str()]["placement"];
        assert_eq!(meta.as_array().map(|arr| arr.len()), Some(2), "manual placement persisted in document: {meta}");
        assert!((meta[0].as_f64().unwrap() - after[0]).abs() < 1e-6 && (meta[1].as_f64().unwrap() - after[1]).abs() < 1e-6);

        // Undo resets to the automatic position; redo restores the manual one.
        drawing.undo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let undone = drawing.pages()[0].bend_callouts.iter().find(|callout| callout.key == key).unwrap();
        assert!(!undone.is_manual);
        assert_eq!(undone.placement, before, "undo restores automatic placement");
        drawing.redo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let redone = drawing.pages()[0].bend_callouts.iter().find(|callout| callout.key == key).unwrap();
        assert!(redone.is_manual);
        assert_eq!(redone.placement, after, "redo restores manual placement");

        // Escape cancels an active drag without changing the placement.
        idle_frames(&mut drawing, &ctx, screen);
        let manual_pos = bend_callout_screen_center(&drawing, screen, &key);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(manual_pos));
        assert_eq!(drawing.view.selected_bend_callout(), Some((0, key.clone())));
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![
                egui::Event::PointerMoved(manual_pos),
                egui::Event::PointerButton { pos: manual_pos, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
            ],
        );
        run_drawing_events(&mut drawing, &ctx, screen, vec![egui::Event::PointerMoved(manual_pos + Vec2::new(40.0, 0.0))]);
        assert!(drawing.view.bend_callout_drag.is_some());
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }],
        );
        assert!(drawing.view.bend_callout_drag.is_none(), "Escape cancels the drag");
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![egui::Event::PointerButton {
                pos: manual_pos + Vec2::new(40.0, 0.0),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            }],
        );
        let cancelled = drawing.pages()[0].bend_callouts.iter().find(|callout| callout.key == key).unwrap();
        assert_eq!(cancelled.placement, after, "cancelled drag keeps the previous placement");
        let _ = dir;
    }

    #[test]
    fn bend_callout_delete_undo_redo_show_all_and_tree_menu() {
        use egui_kittest::kittest::{NodeT, Queryable};
        let (dir, path) = make_sheet_bends_drawing("delete-show");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        let key = bend_test_callout_key(&drawing);
        let pos = bend_callout_screen_center(&drawing, screen, &key);
        let lang = crate::i18n::I18n::of("ru");
        let show_all_label = lang.t("drawing-bend-callout-show-all", "Show hidden bend callouts");
        {
            let mut h = egui_kittest::Harness::builder()
                .with_size([420.0, 900.0])
                .build_ui_state(|ui, drawing: &mut Standalone| drawing.decoration_section(ui, &lang, OpenModels::default), drawing);
            h.run();
            let button = h.query_by_label(show_all_label).expect("show hidden callouts button");
            assert!(button.accesskit_node().is_disabled(), "show-all is disabled when nothing is hidden");
            drawing = h.into_state();
        }

        idle_frames(&mut drawing, &ctx, screen);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        assert_eq!(drawing.view.selected_bend_callout(), Some((0, key.clone())));
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![egui::Event::Key { key: egui::Key::Delete, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }],
        );
        wait_for_preview(&mut drawing);
        let hidden = drawing.pages()[0].bend_callouts.iter().find(|callout| callout.key == key).unwrap();
        assert!(hidden.hidden, "Delete hides the selected bend callout");
        assert_eq!(drawing.view.selected_bend_callout(), None, "Delete clears the selection");
        assert_eq!(drawing.doc().unwrap().sheets()[0]["metadata"]["drawing.bend_callouts"][key.as_str()]["hidden"], serde_json::json!(true));
        drawing.undo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        assert!(!drawing.pages()[0].bend_callouts.iter().find(|callout| callout.key == key).unwrap().hidden, "Undo restores the callout");
        drawing.redo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        assert!(drawing.pages()[0].bend_callouts.iter().find(|callout| callout.key == key).unwrap().hidden, "Redo hides it again");

        // The decoration section button restores hidden callouts and is enabled while any are hidden.
        {
            let mut h = egui_kittest::Harness::builder()
                .with_size([420.0, 900.0])
                .build_ui_state(|ui, drawing: &mut Standalone| drawing.decoration_section(ui, &lang, OpenModels::default), drawing);
            h.run();
            let button = h.query_by_label(show_all_label).expect("show hidden callouts button");
            assert!(!button.accesskit_node().is_disabled(), "show-all is enabled while a callout is hidden");
            button.click();
            h.run();
            harness_wait_ready(&mut h);
            h.run();
            assert!(!h.state().pages()[0].bend_callouts.iter().find(|callout| callout.key == key).unwrap().hidden);
            h.state_mut().undo().unwrap();
            h.run();
            let ctx = h.ctx.clone();
            h.state_mut().start_render(ctx, OpenModels::default());
            harness_wait_ready(&mut h);
            h.run();
            assert!(h.state().pages()[0].bend_callouts.iter().find(|callout| callout.key == key).unwrap().hidden);
            drawing = h.into_state();
        }

        // Tree keeps hidden rows selectable and its context menu shows, resets and restores callouts.
        let mut h = bend_tree_canvas_harness(drawing, crate::i18n::I18n::of("ru"));
        h.run();
        let base_row = lang.f("drawing-bend-callout-row", "{ $text } — bend callout", &[("text", "1")]);
        let hidden_row = format!("{} {}", base_row, lang.t("drawing-bend-callout-hidden-suffix", "(hidden)"));
        h.get_by_label(&hidden_row).click();
        h.run();
        assert_eq!(h.state().view.selected_bend_callout(), Some((0, key.clone())), "hidden tree row stays selectable");

        let context_menu_click = |h: &mut egui_kittest::Harness<'_, Standalone>, row_label: &str, item_label: &str| {
            let pos = h.get_by_label(row_label).rect().center();
            h.hover_at(pos);
            h.input_mut().events.push(egui::Event::PointerMoved(pos));
            for pressed in [true, false] {
                h.input_mut().events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Secondary,
                    pressed,
                    modifiers: Default::default(),
                });
            }
            h.run();
            h.get_by_label(item_label).click();
            h.run();
        };
        context_menu_click(&mut h, &hidden_row, lang.t("drawing-bend-callout-show", "Show"));
        harness_wait_ready(&mut h);
        h.run();
        assert!(!h.state().pages()[0].bend_callouts.iter().find(|callout| callout.key == key).unwrap().hidden, "tree `Show` restores the callout");

        // Reset auto position from the tree menu.
        let page_name = h.state().pages()[0].name.clone();
        let sheet = h.state().sheet_index(&page_name).unwrap();
        let ctx = h.ctx.clone();
        h.state_mut().set_sheet_bend_callout_placement(sheet, &key, Some([120.0, 80.0]), ctx, OpenModels::default());
        harness_wait_ready(&mut h);
        h.run();
        let row_pos = h.get_by_label(&base_row).rect().center();
        h.hover_at(row_pos);
        h.input_mut().events.push(egui::Event::PointerMoved(row_pos));
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerButton {
                pos: row_pos,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: Default::default(),
            });
        }
        h.run();
        h.get_by_label(lang.t("drawing-bend-callout-reset-position", "Reset to auto position")).click();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert!(
            !h.state().pages()[0].bend_callouts.iter().find(|callout| callout.key == key).unwrap().is_manual,
            "tree reset clears manual placement"
        );

        // Hide from the tree, then restore all hidden callouts from the hidden row menu.
        context_menu_click(&mut h, &base_row, lang.t("drawing-bend-callout-hide", "Hide"));
        harness_wait_ready(&mut h);
        h.run();
        assert!(h.state().pages()[0].bend_callouts.iter().find(|callout| callout.key == key).unwrap().hidden, "tree `Hide` hides the callout");
        context_menu_click(&mut h, &hidden_row, show_all_label);
        harness_wait_ready(&mut h);
        h.run();
        assert!(
            !h.state().pages()[0].bend_callouts.iter().find(|callout| callout.key == key).unwrap().hidden,
            "tree show-all restores hidden callouts"
        );
        let _ = dir;
    }

    #[test]
    fn bend_callout_note_popup_reset_escape_and_empty_note() {
        use egui_kittest::kittest::Queryable;
        let (dir, path) = make_sheet_bends_drawing("note-popup");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        let lang = crate::i18n::I18n::of("ru");
        let mut h = egui_kittest::Harness::builder().with_size([1100.0, 750.0]).build_ui_state(
            |ui, drawing: &mut Standalone| {
                drawing.show(ui, &BTreeMap::new(), &lang, OpenModels::default);
            },
            drawing,
        );
        h.run();
        assert!(h.state().pending.is_none());
        let key = bend_test_callout_key(h.state());
        let pos = bend_callout_screen_center(h.state(), screen, &key);

        harness_double_click(&mut h, pos);
        assert!(
            matches!(&h.state().view.inline_note_edit, Some(InlineNoteEdit::BendCallout { key: edited, .. }) if edited == &key),
            "double click on a callout opens the note popup"
        );
        h.input_mut().events.push(egui::Event::Text("Прим.".into()));
        h.run();
        h.input_mut().events.push(key_event(egui::Key::Enter, egui::Modifiers::NONE));
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert!(h.state().view.inline_note_edit.is_none(), "Enter closes the note popup");
        let noted = h.state().pages()[0].bend_callouts.iter().find(|callout| callout.key == key).unwrap();
        assert_eq!(noted.note.as_deref(), Some("Прим."));
        assert!(h.state().pages()[0].sheet.texts.iter().any(|text| text.text == "Прим."), "note renders as a second callout line");
        assert_eq!(h.state().doc().unwrap().sheets()[0]["metadata"]["drawing.bend_callouts"][key.as_str()]["note"], serde_json::json!("Прим."));

        // Esc cancels edits without changing the saved note.
        let pos = bend_callout_screen_center(h.state(), screen, &key);
        h.run_steps(4);
        harness_double_click(&mut h, pos);
        assert!(matches!(h.state().view.inline_note_edit, Some(InlineNoteEdit::BendCallout { .. })));
        h.input_mut().events.push(egui::Event::Text("Лишнее".into()));
        h.run();
        h.input_mut().events.push(key_event(egui::Key::Escape, egui::Modifiers::NONE));
        h.run();
        assert!(h.state().view.inline_note_edit.is_none(), "Esc closes the note popup");
        let noted = h.state().pages()[0].bend_callouts.iter().find(|callout| callout.key == key).unwrap();
        assert_eq!(noted.note.as_deref(), Some("Прим."), "Esc keeps the previous note");

        // A manual placement shows the reset button; clicking it returns to automatic placement.
        let ctx = h.ctx.clone();
        h.state_mut().set_sheet_bend_callout_placement(0, &key, Some([120.0, 80.0]), ctx, OpenModels::default());
        harness_wait_ready(&mut h);
        h.run();
        let manual_pos = bend_callout_screen_center(h.state(), screen, &key);
        assert!(h.state().pages()[0].bend_callouts.iter().find(|callout| callout.key == key).unwrap().is_manual);
        h.run_steps(4);
        harness_double_click(&mut h, manual_pos);
        let reset_label = lang.t("drawing-bend-callout-reset-position", "Reset to auto position");
        assert!(h.query_by_label(reset_label).is_some(), "manual callout popup offers reset");
        h.get_by_label(reset_label).click();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        let reset = h.state().pages()[0].bend_callouts.iter().find(|callout| callout.key == key).unwrap();
        assert!(!reset.is_manual, "reset button clears manual placement");
        assert_ne!(reset.placement, [120.0, 80.0]);
        assert!(h.state().doc().unwrap().sheets()[0]["metadata"]["drawing.bend_callouts"][key.as_str()].get("placement").is_none());
        h.input_mut().events.push(key_event(egui::Key::Escape, egui::Modifiers::NONE));
        h.run();
        assert!(h.state().view.inline_note_edit.is_none(), "Esc closes the popup after reset");

        // An empty note removes the second line.
        let auto_pos = bend_callout_screen_center(h.state(), screen, &key);
        h.run_steps(4);
        harness_double_click(&mut h, auto_pos);
        assert!(matches!(h.state().view.inline_note_edit, Some(InlineNoteEdit::BendCallout { .. })));
        if let Some(InlineNoteEdit::BendCallout { note, .. }) = &mut h.state_mut().view.inline_note_edit {
            note.clear();
        }
        h.input_mut().events.push(key_event(egui::Key::Enter, egui::Modifiers::NONE));
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        let cleared = h.state().pages()[0].bend_callouts.iter().find(|callout| callout.key == key).unwrap();
        assert_eq!(cleared.note, None, "empty note clears the stored note");
        assert!(!h.state().pages()[0].sheet.texts.iter().any(|text| text.text == "Прим."), "removed note disappears from the sheet");
        let _ = dir;
    }

    #[test]
    fn bend_callout_sheet_context_menu_hides_and_shows_hidden() {
        use egui_kittest::kittest::Queryable;
        let (dir, path) = make_sheet_bends_drawing("context-menu");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        let lang = crate::i18n::I18n::of("ru");
        let mut h = egui_kittest::Harness::builder().with_size([1100.0, 750.0]).build_ui_state(
            |ui, drawing: &mut Standalone| {
                drawing.show(ui, &BTreeMap::new(), &lang, OpenModels::default);
            },
            drawing,
        );
        h.run();
        let key = bend_test_callout_key(h.state());
        let pos = bend_callout_screen_center(h.state(), screen, &key);
        h.hover_at(pos);
        h.step();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() });
            h.step();
        }
        h.run();
        assert!(
            matches!(h.state().view.label_context_menu, Some((LabelHit::BendCallout { .. }, _))),
            "right click on a callout opens its context menu"
        );
        h.get_by_label(lang.t("drawing-bend-callout-hide", "Hide")).click();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert!(h.state().pages()[0].bend_callouts.iter().find(|callout| callout.key == key).unwrap().hidden, "context menu hides the callout");

        // The bend table menu also offers showing hidden callouts.
        let table_center = h.state().pages()[0].bend_table_rect.expect("bend table rect");
        let table_pos = {
            let page = &h.state().pages()[0];
            let point = |[x, y]: [f64; 2]| h.state().view.canvas.screen(screen, [x + page.sheet.origin_x_mm, y]);
            point([table_center[0] + table_center[2] * 0.5, table_center[1] + table_center[3] * 0.5])
        };
        h.hover_at(table_pos);
        h.step();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: table_pos, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() });
            h.step();
        }
        h.run();
        assert!(matches!(h.state().view.label_context_menu, Some((LabelHit::BendTable { .. }, _))));
        h.get_by_label(lang.t("drawing-bend-callout-show-all", "Show hidden bend callouts")).click();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert!(
            !h.state().pages()[0].bend_callouts.iter().find(|callout| callout.key == key).unwrap().hidden,
            "show-all from the table menu restores callouts"
        );
        let _ = dir;
    }

    #[test]
    fn bend_table_selection_modes_tree_and_highlight() {
        use egui_kittest::kittest::{NodeT, Queryable};
        let (dir, path) = make_sheet_bends_drawing("table-selection");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        assert!(drawing.pages()[0].bend_table_shown, "fixture shows the bend table");
        assert!(drawing.pages()[0].bend_table_rect.is_some());
        let center = bend_table_screen_center(&drawing, screen);
        let key = bend_test_callout_key(&drawing);
        let callout_center = bend_callout_screen_center(&drawing, screen, &key);

        // All: clicking the sheet picks the bend table and highlights it.
        run_drawing_events(&mut drawing, &ctx, screen, click_events(center));
        assert_eq!(drawing.view.selected_table, Some((0, 0)), "All mode selects the bend table");
        assert_eq!(drawing.view.selected_bend_callout(), None);
        assert_eq!(drawing.view.selected_view(), None);
        let expected = {
            let page = &drawing.pages()[0];
            let bt = page.bend_table_rect.unwrap();
            let point = |[x, y]: [f64; 2]| drawing.view.canvas.screen(screen, [x + page.sheet.origin_x_mm, y]);
            paper_rect_screen(bt, point).expand(2.0)
        };
        let mut output = step_drawing(&mut drawing, &ctx, screen, vec![]);
        output.textures_delta.clear();
        let mut selected_rects = Vec::new();
        for clipped in &output.shapes {
            selected_rect_shapes(&clipped.shape, &mut selected_rects);
        }
        assert!(
            selected_rects.iter().any(|rect| (rect.center() - expected.center()).length() < 2.0 && (rect.width() - expected.width()).abs() < 2.0),
            "selected table highlight frames its rect: {selected_rects:?} expected {expected:?}"
        );

        // Picking a bend callout clears the table selection, and the reverse too.
        idle_frames(&mut drawing, &ctx, screen);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(callout_center));
        assert_eq!(drawing.view.selected_bend_callout(), Some((0, key.clone())));
        assert_eq!(drawing.view.selected_table, None, "picking a bend callout clears the table selection");
        idle_frames(&mut drawing, &ctx, screen);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(center));
        assert_eq!(drawing.view.selected_table, Some((0, 0)));
        assert_eq!(drawing.view.selected_bend_callout(), None, "picking the table clears the callout selection");

        // Selection modes other than All/Tables do not pick the table; Tables does.
        for mode in [DrawingSelectionMode::Views, DrawingSelectionMode::Dimensions, DrawingSelectionMode::Leaders] {
            drawing.clear_selection();
            drawing.set_drawing_selection_mode(mode);
            idle_frames(&mut drawing, &ctx, screen);
            run_drawing_events(&mut drawing, &ctx, screen, click_events(center));
            assert_eq!(drawing.view.selected_table, None, "{mode:?} must not pick the bend table");
        }
        drawing.clear_selection();
        drawing.set_drawing_selection_mode(DrawingSelectionMode::Tables);
        idle_frames(&mut drawing, &ctx, screen);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(center));
        assert_eq!(drawing.view.selected_table, Some((0, 0)), "Tables mode picks the bend table");
        drawing.set_drawing_selection_mode(DrawingSelectionMode::All);

        // The tree row reflects the sheet selection; clicking the row selects the table.
        let lang = crate::i18n::I18n::of("ru");
        let table_label = lang.t("drawing-bend-table", "Bend table");
        let mut h = egui_kittest::Harness::builder()
            .with_size([420.0, 900.0])
            .build_ui_state(|ui, drawing: &mut Standalone| drawing.show_tree(ui, &lang), drawing);
        h.run();
        assert_eq!(
            h.get_by_label(table_label).accesskit_node().toggled(),
            Some(egui::accesskit::Toggled::True),
            "sheet selection highlights the table row in the tree"
        );
        h.state_mut().clear_selection();
        h.run();
        assert_eq!(h.get_by_label(table_label).accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
        let row = h.get_by_label(table_label);
        row.click();
        h.run();
        assert_eq!(h.state().view.selected_table, Some((0, 0)), "tree row click selects the table");
        assert_eq!(h.state().selected_sheet(), 0);
        assert_eq!(h.state().view.selected_bend_callout(), None);
        assert_eq!(h.state().view.selected_view(), None);
        let _ = dir;
    }

    #[test]
    fn table_drag_origin_undo_redo_and_escape() {
        let (dir, path) = make_sheet_bends_drawing("table-drag");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        let before = drawing.pages()[0].bend_table_rect.expect("bend table rect");
        let from = bend_table_screen_center(&drawing, screen);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(from));
        assert_eq!(drawing.view.selected_table, Some((0, 0)));

        // A selected table drags with a live preview; the origin is stored in the document.
        idle_frames(&mut drawing, &ctx, screen);
        let to = from + Vec2::new(-60.0, -40.0);
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![
                egui::Event::PointerMoved(from),
                egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
            ],
        );
        run_drawing_events(&mut drawing, &ctx, screen, vec![egui::Event::PointerMoved(to)]);
        assert!(drawing.view.table_drag.is_some(), "selected table starts dragging");
        assert!(
            drawing.view.table_drag.as_ref().is_some_and(|drag| drag.delta[0].abs() > 1.0 && drag.delta[1].abs() > 1.0),
            "drag delta follows the pointer in paper millimetres"
        );
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }],
        );
        wait_for_preview(&mut drawing);
        let after = drawing.pages()[0].bend_table_rect.expect("moved bend table rect");
        assert!((after[0] - before[0]).abs() > 1.0 || (after[1] - before[1]).abs() > 1.0, "table moved: {before:?} -> {after:?}");
        let origin = &drawing.doc().unwrap().sheets()[0]["metadata"]["drawing.bend_table_origin"];
        assert_eq!(origin.as_array().map(|arr| arr.len()), Some(2), "origin stored in document: {origin}");
        assert!((origin[0].as_f64().unwrap() - after[0]).abs() < 1e-6 && (origin[1].as_f64().unwrap() - after[1]).abs() < 1e-6);

        // Undo restores the automatic position; redo brings the manual one back.
        drawing.undo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let undone = drawing.pages()[0].bend_table_rect.expect("undone bend table rect");
        assert!((undone[0] - before[0]).abs() < 1e-6 && (undone[1] - before[1]).abs() < 1e-6, "undo restores the table position");
        assert!(drawing.doc().unwrap().sheets()[0]["metadata"].get("drawing.bend_table_origin").is_none());
        drawing.redo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let redone = drawing.pages()[0].bend_table_rect.expect("redone bend table rect");
        assert!((redone[0] - after[0]).abs() < 1e-6 && (redone[1] - after[1]).abs() < 1e-6, "redo restores the manual position");

        // Escape cancels an active drag without moving the table.
        idle_frames(&mut drawing, &ctx, screen);
        let from = bend_table_screen_center(&drawing, screen);
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![
                egui::Event::PointerMoved(from),
                egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
            ],
        );
        run_drawing_events(&mut drawing, &ctx, screen, vec![egui::Event::PointerMoved(from + Vec2::new(30.0, 20.0))]);
        assert!(drawing.view.table_drag.is_some());
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }],
        );
        assert!(drawing.view.table_drag.is_none(), "Escape cancels the table drag");
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![egui::Event::PointerButton {
                pos: from + Vec2::new(30.0, 20.0),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            }],
        );
        let cancelled = drawing.pages()[0].bend_table_rect.expect("cancelled bend table rect");
        assert!((cancelled[0] - after[0]).abs() < 1e-6 && (cancelled[1] - after[1]).abs() < 1e-6, "cancelled drag keeps the table");
        let _ = dir;
    }

    #[test]
    fn bend_table_delete_hides_and_undo_restores() {
        let (dir, path) = make_sheet_bends_drawing("table-delete");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        let center = bend_table_screen_center(&drawing, screen);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(center));
        assert_eq!(drawing.view.selected_table, Some((0, 0)));
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![egui::Event::Key { key: egui::Key::Delete, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }],
        );
        wait_for_preview(&mut drawing);
        assert!(!drawing.pages()[0].bend_table_shown, "Delete hides the bend table");
        assert!(drawing.pages()[0].bend_table_rect.is_none());
        assert_eq!(drawing.view.selected_table, None, "Delete clears the table selection");
        assert_eq!(drawing.doc().unwrap().sheets()[0]["metadata"]["drawing.bend_table"], serde_json::json!(false));

        drawing.undo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        assert!(drawing.pages()[0].bend_table_shown, "Undo restores the bend table");
        assert!(drawing.pages()[0].bend_table_rect.is_some(), "Undo restores the bend table rect");
        assert!(drawing.doc().unwrap().sheets()[0]["metadata"].get("drawing.bend_table").is_none());
        let center = bend_table_screen_center(&drawing, screen);
        idle_frames(&mut drawing, &ctx, screen);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(center));
        assert_eq!(drawing.view.selected_table, Some((0, 0)), "selection works after Undo");

        drawing.redo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        assert!(!drawing.pages()[0].bend_table_shown, "Redo hides the bend table again");
        let _ = dir;
    }

    #[test]
    fn bend_table_editor_template_settings_reset_close_and_tree_open() {
        use egui_kittest::kittest::Queryable;
        let (dir, path) = make_sheet_bends_drawing("table-editor");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        let lang = crate::i18n::I18n::of("ru");
        let mut h = egui_kittest::Harness::builder().with_size([1100.0, 750.0]).build_ui_state(
            |ui, drawing: &mut Standalone| {
                drawing.show(ui, &BTreeMap::new(), &lang, OpenModels::default);
            },
            drawing,
        );
        h.run();
        assert!(h.state().pending.is_none());
        let before = h.state().pages()[0].bend_table_rect.expect("bend table rect");
        let center = bend_table_screen_center(h.state(), screen);
        harness_double_click(&mut h, center);
        assert!(h.state().view.bend_table_editor_open(), "double click on the sheet opens the bend table editor");
        assert_eq!(h.state().view.selected_table, Some((0, 0)));
        assert!(h.query_by_label(lang.t("drawing-bend-table-editor-title", "Bend table")).is_some());
        assert!(h.query_by_label(lang.t("drawing-bend-table-editor-template-hint", "The template defines the bend table columns")).is_some());

        // Choosing another template updates the active template, the sheet and reports the change once.
        let simple = "Простой";
        let macros = "Производство (Macros)";
        assert_eq!(h.state().bending_config.active_table_template_resolved().name, simple);
        assert!(
            !h.state().pages()[0].sheet.texts.iter().any(|text| text.text.contains("Код оборудования")),
            "simple template texts: {:?}",
            h.state().pages()[0].sheet.texts.iter().map(|text| text.text.as_str()).collect::<Vec<_>>()
        );
        h.get_by_role(egui::accesskit::Role::ComboBox).click();
        h.run();
        h.get_by_label(macros).click();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert_eq!(h.state().bending_config.active_table_template, macros);
        assert!(
            h.state().pages()[0].sheet.texts.iter().any(|text| text.text.contains("Код оборудования")),
            "Macros template renders its equipment column"
        );
        let change = h.state_mut().take_bending_config_change().expect("template change reported once");
        assert_eq!(change.active_table_template, macros);
        assert!(h.state_mut().take_bending_config_change().is_none(), "template change is reported only once");

        // Reset position clears a manual origin and re-renders the sheet.
        let ctx = h.ctx.clone();
        h.state_mut().set_sheet_bend_table_origin(0, Some([40.0, 80.0]), ctx, OpenModels::default());
        harness_wait_ready(&mut h);
        h.run();
        assert_eq!(h.state().pages()[0].bend_table_rect.expect("manual table rect")[0], 40.0);
        assert!(h.state().doc().unwrap().sheets()[0]["metadata"]["drawing.bend_table_origin"].is_array());
        let reset_label = lang.t("drawing-bend-table-reset-position", "Reset bend table position");
        h.get_by_label(reset_label).click();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert!(h.state().doc().unwrap().sheets()[0]["metadata"].get("drawing.bend_table_origin").is_none());
        let reset = h.state().pages()[0].bend_table_rect.expect("reset table rect");
        assert!((reset[0] - before[0]).abs() < 1e-6 && (reset[1] - before[1]).abs() < 1e-6, "reset restores the automatic position");

        // The settings request is taken once and closes the editor popup.
        h.get_by_label(lang.t("drawing-bend-table-editor-open-settings", "Bending settings…")).click();
        h.run();
        assert!(h.state_mut().take_open_bend_settings(), "settings request is reported");
        assert!(!h.state_mut().take_open_bend_settings(), "settings request is reported once");
        assert!(!h.state().view.bend_table_editor_open(), "opening settings closes the bend table editor");

        // Esc closes the popup.
        let center = bend_table_screen_center(h.state(), screen);
        h.run_steps(4);
        harness_double_click(&mut h, center);
        assert!(h.state().view.bend_table_editor_open());
        h.input_mut().events.push(key_event(egui::Key::Escape, egui::Modifiers::NONE));
        h.run();
        assert!(!h.state().view.bend_table_editor_open(), "Esc closes the bend table editor");

        // A click outside closes the popup without changing the template.
        h.run_steps(4);
        harness_double_click(&mut h, center);
        assert!(h.state().view.bend_table_editor_open());
        let outside = Pos2::new(screen.left() + 30.0, screen.top() + 30.0);
        h.hover_at(outside);
        h.input_mut().events.push(egui::Event::PointerMoved(outside));
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerButton {
                pos: outside,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
        }
        h.run();
        assert!(!h.state().view.bend_table_editor_open(), "clicking outside closes the bend table editor");
        assert_eq!(h.state().bending_config.active_table_template, macros);

        // Double click on the tree row opens the editor too.
        let drawing = h.into_state();
        let mut tree = egui_kittest::Harness::builder()
            .with_size([420.0, 900.0])
            .build_ui_state(|ui, drawing: &mut Standalone| drawing.show_tree(ui, &lang), drawing);
        tree.run();
        let row = tree.get_by_label(lang.t("drawing-bend-table", "Bend table")).rect();
        harness_double_click(&mut tree, row.center());
        assert!(tree.state().view.bend_table_editor_open(), "double click on the tree row opens the bend table editor");
        assert_eq!(tree.state().view.selected_table, Some((0, 0)));
        let _ = dir;
    }

    #[test]
    fn bend_table_embedded_preview_clears_pending_callout_action() {
        let (dir, path) = make_sheet_bends_drawing("embedded-pending-callout");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let preview = drawing.loaded.as_ref().and_then(|loaded| loaded.as_ref().ok()).expect("loaded preview");
        let mut view = DrawingView { pending_bend_callout_action: Some(BendCalloutAction::ShowAll { page_index: 0 }), ..Default::default() };
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
        let lang = crate::i18n::I18n::of("ru");
        let mut output = ctx.run_ui(input, |ui| {
            preview.preview.show(ui, &mut view, &BTreeMap::new(), &lang, |_, _| false);
        });
        output.textures_delta.clear();
        assert!(view.pending_bend_callout_action.is_none(), "embedded preview must not keep a bend callout action for a host that never applies it");
        let _ = dir;
    }

    #[test]
    fn bend_table_context_menu_resets_manual_origin() {
        use egui_kittest::kittest::Queryable;
        let (dir, path) = make_sheet_bends_drawing("table-context-reset");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let before = drawing.pages()[0].bend_table_rect.expect("bend table rect");
        let ctx = ctx.clone();
        drawing.set_sheet_bend_table_origin(0, Some([40.0, 80.0]), ctx, OpenModels::default());
        wait_for_preview(&mut drawing);
        assert_eq!(drawing.pages()[0].bend_table_rect.expect("manual table rect")[0], 40.0);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        let lang = crate::i18n::I18n::of("ru");
        let mut h = egui_kittest::Harness::builder().with_size([1100.0, 750.0]).build_ui_state(
            |ui, drawing: &mut Standalone| {
                drawing.show(ui, &BTreeMap::new(), &lang, OpenModels::default);
            },
            drawing,
        );
        h.run();
        let table_pos = bend_table_screen_center(h.state(), screen);
        h.hover_at(table_pos);
        h.step();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: table_pos, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() });
            h.step();
        }
        h.run();
        assert!(matches!(h.state().view.label_context_menu, Some((LabelHit::BendTable { .. }, _))));
        h.get_by_label(lang.t("drawing-bend-table-reset-position", "Reset bend table position")).click();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert!(h.state().doc().unwrap().sheets()[0]["metadata"].get("drawing.bend_table_origin").is_none());
        let reset = h.state().pages()[0].bend_table_rect.expect("reset table rect");
        assert!((reset[0] - before[0]).abs() < 1e-6 && (reset[1] - before[1]).abs() < 1e-6, "context reset restores the automatic position");
        let _ = dir;
    }

    fn make_sheet_holes_drawing(name: &str) -> (PathBuf, PathBuf) {
        use mcadr_model::drawing::{FlatView, ViewSource};
        let dir = std::env::temp_dir().join(format!("mcadr-ui-holes-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let models = dir.join("models");
        let drawings = dir.join("drawings");
        std::fs::create_dir_all(&models).unwrap();
        std::fs::create_dir_all(&drawings).unwrap();
        let model_path = models.join("sheet_pattern_cuts.json");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/sheet_pattern_cuts.json");
        std::fs::copy(fixture, &model_path).unwrap();
        let doc = mcadr_model::parse_doc(&std::fs::read_to_string(&model_path).unwrap()).unwrap();
        let drawing_path = drawings.join("pattern.drawing.json");
        let choice = ViewSource::flat_choices(&drawing_path, &model_path, &doc, None).unwrap().remove(0);
        let mut session = DrawingSession::new_empty(&drawing_path).unwrap();
        session.update_sheet_format(0, "A4", Some("landscape")).unwrap();
        session
            .set_sheet_flat(0, Some(FlatView { source: choice.source, origin: None, scale: None, rotated_90: false, breaks: Vec::new() }))
            .unwrap();
        session.save().unwrap();
        (dir, drawing_path)
    }

    fn make_sheet_top_holes_drawing(name: &str) -> (PathBuf, PathBuf) {
        use mcadr_model::drawing::{DrawingView as ModelDrawingView, ViewSource};
        let dir = std::env::temp_dir().join(format!("mcadr-ui-top-holes-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let models = dir.join("models");
        let drawings = dir.join("drawings");
        std::fs::create_dir_all(&models).unwrap();
        std::fs::create_dir_all(&drawings).unwrap();
        let model_path = models.join("projected_hole.json");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/projected_hole.json");
        let mut model: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(fixture).unwrap()).unwrap();
        if let Some(feature) = model["features"].as_array_mut().unwrap().iter_mut().find(|feature| feature["name"] == "hole_sketch") {
            feature["sketch"]["points"] = serde_json::json!({
                "h": [-16.0, 10.0],
                "h2": [-8.0, 12.0],
                "h3": [-4.0, 6.0]
            });
            feature["sketch"]["circles"] = serde_json::json!({
                "hole": {"center": "h", "diameter": 5.0},
                "hole2": {"center": "h2", "diameter": 8.0},
                "hole3": {"center": "h3", "diameter": 3.0}
            });
        }
        std::fs::write(&model_path, serde_json::to_string_pretty(&model).unwrap()).unwrap();
        let doc = mcadr_model::parse_doc(&std::fs::read_to_string(&model_path).unwrap()).unwrap();
        let drawing_path = drawings.join("projected_hole.drawing.json");
        let choices = ViewSource::choices(&drawing_path, &model_path, &doc, None).unwrap();
        let source =
            choices.outputs.iter().find(|(label, ..)| label == "drilled").or_else(|| choices.outputs.first()).expect("body output").1.clone();
        let mut session = DrawingSession::new_empty(&drawing_path).unwrap();
        session.update_sheet_format(0, "A4", Some("landscape")).unwrap();
        session
            .add_view(
                0,
                ModelDrawingView {
                    legacy_key: None,
                    side: None,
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
                    detached: false,
                    id: None,
                    direction: ProjectionDirection::Top,
                    origin: [120.0, 90.0],
                    scale: 1.0,
                    label_note: None,
                    label_offset: None,
                    arrow_offset: None,
                },
                Some(&source),
            )
            .unwrap();
        session.save().unwrap();
        (dir, drawing_path)
    }

    fn top_hole_table_setup(drawing: &mut Standalone, ctx: &egui::Context) {
        drawing.set_sheet_hole_table(0, Some(HoleTableConfig { view: DimensionView::Top, ..Default::default() }), ctx.clone(), OpenModels::default());
        wait_for_preview(drawing);
    }

    fn hole_table_screen_center(drawing: &Standalone, screen: Rect) -> Pos2 {
        let page = &drawing.pages()[0];
        let [x, y, w, h] = page.hole_table_rect.expect("hole table rect");
        let point = |[x, y]: [f64; 2]| drawing.view.canvas.screen(screen, [x + page.sheet.origin_x_mm, y]);
        point([x + w * 0.5, y + h * 0.5])
    }

    fn harness_click(h: &mut egui_kittest::Harness<'_, Standalone>, pos: Pos2) {
        h.hover_at(pos);
        h.input_mut().events.push(egui::Event::PointerMoved(pos));
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
        }
        h.run();
    }

    fn hole_callout_screen_center(drawing: &Standalone, screen: Rect, key: &str) -> Pos2 {
        let page = &drawing.pages()[0];
        let callout = page.hole_callouts.iter().find(|callout| callout.key == key).expect("hole callout");
        let point = |[x, y]: [f64; 2]| drawing.view.canvas.screen(screen, [x + page.sheet.origin_x_mm, y]);
        point([callout.rect[0] + callout.rect[2] * 0.5, callout.rect[1] + callout.rect[3] * 0.5])
    }

    fn first_visible_hole_callout_key(drawing: &Standalone) -> String {
        drawing.pages()[0].hole_callouts.iter().find(|callout| !callout.hidden).expect("visible hole callout").key.clone()
    }

    fn hole_callout_row_label(lang: &crate::i18n::I18n, drawing: &Standalone, key: &str) -> String {
        let callout = drawing.pages()[0].hole_callouts.iter().find(|callout| callout.key == key).expect("hole callout");
        if let Some(symbol) = callout.symbol {
            let symbol_label = match symbol {
                HoleSummarySymbol::Quadrant => lang.t("drawing-hole-symbol-quadrant", "quadrant (top-right)"),
                HoleSummarySymbol::Half => lang.t("drawing-hole-symbol-half", "right half"),
                HoleSummarySymbol::ThreeQuarters => lang.t("drawing-hole-symbol-three-quarters", "three quarters (except top-left)"),
                HoleSummarySymbol::Diagonals => lang.t("drawing-hole-symbol-diagonals", "diagonals (top-left & bottom-right)"),
            };
            return lang.f("drawing-hole-callout-row-symbol", "Hole designation: { $symbol }", &[("symbol", symbol_label)]);
        }
        let text = if callout.text.trim().is_empty() { callout.number.to_string() } else { callout.text.clone() };
        lang.f("drawing-hole-callout-row", "{ $text } — hole designation", &[("text", text.as_str())])
    }

    #[test]
    fn hole_table_created_from_panel_and_view_menu() {
        use egui_kittest::kittest::{NodeT, Queryable};
        let lang = crate::i18n::I18n::of("ru");
        let (dir, path) = make_sheet_holes_drawing("panel");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        assert!(drawing.doc().unwrap().sheets()[0]["metadata"].get("drawing.hole_table").is_none());
        let mut h = egui_kittest::Harness::builder()
            .with_size([420.0, 900.0])
            .build_ui_state(|ui, drawing: &mut Standalone| drawing.decoration_section(ui, &lang, OpenModels::default), drawing);
        h.run();
        let button = h.get_by_label(lang.t("drawing-hole-table", "Hole table"));
        assert!(!button.accesskit_node().is_disabled(), "hole table button is enabled on a sheet with a flat view");
        button.click();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert_eq!(h.state().doc().unwrap().sheets()[0]["metadata"]["drawing.hole_table"]["view"], serde_json::json!("flat"));
        assert!(h.state().pages()[0].hole_table_shown);
        assert_eq!(h.state().view.selected_table, Some((0, 2)), "creating the hole table selects it");
        drawing = h.into_state();
        let mut tree = egui_kittest::Harness::builder()
            .with_size([420.0, 900.0])
            .build_ui_state(|ui, drawing: &mut Standalone| drawing.show_tree(ui, &lang), drawing);
        tree.run();
        assert!(tree.query_by_label(lang.t("drawing-hole-table", "Hole table")).is_some(), "tree lists the hole table row");
        drawing = tree.into_state();
        drawing.set_sheet_hole_table(0, None, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let _ = dir;

        // Right-click on a view label creates the hole table for that view.
        let (dir, path) = make_sheet_top_holes_drawing("menu");
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let mut h = egui_kittest::Harness::builder().with_size([1100.0, 750.0]).build_ui_state(
            |ui, drawing: &mut Standalone| {
                drawing.show(ui, &BTreeMap::new(), &lang, OpenModels::default);
            },
            drawing,
        );
        h.run();
        // Ordinary orthographic views carry no label mark; drive the view context menu hit directly.
        h.state_mut().view.label_context_menu = Some((LabelHit::View { page_index: 0, view_key: DimensionView::Top }, Pos2::new(120.0, 120.0)));
        h.run();
        h.get_by_label(lang.t("drawing-hole-table", "Hole table")).click();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert_eq!(h.state().doc().unwrap().sheets()[0]["metadata"]["drawing.hole_table"]["view"], serde_json::json!("top"));
        assert!(h.state().pages()[0].hole_table_shown);
        assert_eq!(h.state().view.selected_table, Some((0, 2)));
        let _ = dir;
    }

    #[test]
    fn hole_table_selection_modes_tree_and_highlight() {
        use egui_kittest::kittest::{NodeT, Queryable};
        let (dir, path) = make_sheet_top_holes_drawing("selection");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        top_hole_table_setup(&mut drawing, &ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        assert!(drawing.pages()[0].hole_table_shown);
        let center = hole_table_screen_center(&drawing, screen);

        run_drawing_events(&mut drawing, &ctx, screen, click_events(center));
        assert_eq!(drawing.view.selected_table, Some((0, 2)), "All mode selects the hole table");
        assert_eq!(drawing.view.selected_view(), None);
        let expected = {
            let page = &drawing.pages()[0];
            let ht = page.hole_table_rect.unwrap();
            let point = |[x, y]: [f64; 2]| drawing.view.canvas.screen(screen, [x + page.sheet.origin_x_mm, y]);
            paper_rect_screen(ht, point).expand(2.0)
        };
        let mut output = step_drawing(&mut drawing, &ctx, screen, vec![]);
        output.textures_delta.clear();
        let mut selected_rects = Vec::new();
        for clipped in &output.shapes {
            selected_rect_shapes(&clipped.shape, &mut selected_rects);
        }
        assert!(
            selected_rects.iter().any(|rect| (rect.center() - expected.center()).length() < 2.0 && (rect.width() - expected.width()).abs() < 2.0),
            "selected hole table highlight frames its rect: {selected_rects:?} expected {expected:?}"
        );

        for mode in [DrawingSelectionMode::Views, DrawingSelectionMode::Dimensions, DrawingSelectionMode::Leaders] {
            drawing.clear_selection();
            drawing.set_drawing_selection_mode(mode);
            idle_frames(&mut drawing, &ctx, screen);
            run_drawing_events(&mut drawing, &ctx, screen, click_events(center));
            assert_eq!(drawing.view.selected_table, None, "{mode:?} must not pick the hole table");
        }
        drawing.clear_selection();
        drawing.set_drawing_selection_mode(DrawingSelectionMode::Tables);
        idle_frames(&mut drawing, &ctx, screen);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(center));
        assert_eq!(drawing.view.selected_table, Some((0, 2)), "Tables mode picks the hole table");
        drawing.set_drawing_selection_mode(DrawingSelectionMode::All);

        // Tree row reflects the sheet selection and clicking the sheet synchronizes the tree.
        let lang = crate::i18n::I18n::of("ru");
        let mut h = bend_tree_canvas_harness(drawing, crate::i18n::I18n::of("ru"));
        h.run();
        let row_label = lang.t("drawing-hole-table", "Hole table");
        assert_eq!(
            h.get_by_label(row_label).accesskit_node().toggled(),
            Some(egui::accesskit::Toggled::True),
            "sheet selection highlights the hole table row in the tree"
        );
        h.state_mut().clear_selection();
        h.run();
        assert_eq!(h.get_by_label(row_label).accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
        h.state_mut().set_drawing_selection_mode(DrawingSelectionMode::All);
        h.run();
        let rect = h.state().view.last_viewport.expect("canvas viewport");
        let center = hole_table_screen_center(h.state(), rect);
        harness_click(&mut h, center);
        assert_eq!(h.state().view.selected_table, Some((0, 2)), "clicking the sheet selects the hole table");
        assert_eq!(
            h.get_by_label(row_label).accesskit_node().toggled(),
            Some(egui::accesskit::Toggled::True),
            "clicking the sheet highlights the tree row"
        );
        // Clicking another entity clears the table selection. Pick a view point not covered by a
        // hole callout: callouts have higher click priority in All mode.
        let view_point = {
            let page = &h.state().pages()[0];
            let view = &page.views[0];
            let [w, height] = page.view_size(view).expect("view size");
            let point = [[0.5, 0.5], [0.2, 0.2], [0.8, 0.2], [0.2, 0.8], [0.8, 0.8]]
                .into_iter()
                .map(|[fx, fy]| [view.origin[0] + w * fx, view.origin[1] + height * fy])
                .find(|point| {
                    !page.hole_callouts.iter().any(|callout| {
                        let [x, y, cw, ch] = callout.rect;
                        !callout.hidden && point[0] >= x - 1.0 && point[0] <= x + cw + 1.0 && point[1] >= y - 1.0 && point[1] <= y + ch + 1.0
                    })
                })
                .expect("view point outside hole callouts");
            h.state().view.canvas.screen(rect, [point[0] + page.sheet.origin_x_mm, point[1]])
        };
        harness_click(&mut h, view_point);
        assert_eq!(h.state().view.selected_table, None, "selecting a view clears the hole table");
        assert_eq!(h.state().view.selected_view(), Some((0, DimensionView::Top)));

        // Tree row click selects the table again.
        h.get_by_label(row_label).click();
        h.run();
        assert_eq!(h.state().view.selected_table, Some((0, 2)), "tree row click selects the hole table");
        assert_eq!(h.state().selected_sheet(), 0);
        let _ = dir;
    }

    #[test]
    fn hole_table_drag_origin_undo_redo_and_escape() {
        let (dir, path) = make_sheet_top_holes_drawing("table-drag");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        top_hole_table_setup(&mut drawing, &ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        let before = drawing.pages()[0].hole_table_rect.expect("hole table rect");
        let from = hole_table_screen_center(&drawing, screen);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(from));
        assert_eq!(drawing.view.selected_table, Some((0, 2)));

        idle_frames(&mut drawing, &ctx, screen);
        let to = from + Vec2::new(-60.0, -40.0);
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![
                egui::Event::PointerMoved(from),
                egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
            ],
        );
        run_drawing_events(&mut drawing, &ctx, screen, vec![egui::Event::PointerMoved(to)]);
        assert!(drawing.view.table_drag.as_ref().is_some_and(|drag| drag.kind == TableDragKind::Hole), "selected hole table starts dragging");
        assert!(
            drawing.view.table_drag.as_ref().is_some_and(|drag| drag.delta[0].abs() > 1.0 && drag.delta[1].abs() > 1.0),
            "drag delta follows the pointer in paper millimetres"
        );
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }],
        );
        wait_for_preview(&mut drawing);
        let after = drawing.pages()[0].hole_table_rect.expect("moved hole table rect");
        assert!((after[0] - before[0]).abs() > 1.0 || (after[1] - before[1]).abs() > 1.0, "table moved: {before:?} -> {after:?}");
        let origin = &drawing.doc().unwrap().sheets()[0]["metadata"]["drawing.hole_table_origin"];
        assert_eq!(origin.as_array().map(|arr| arr.len()), Some(2), "origin stored in document: {origin}");
        assert!((origin[0].as_f64().unwrap() - after[0]).abs() < 1e-6 && (origin[1].as_f64().unwrap() - after[1]).abs() < 1e-6);

        drawing.undo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let undone = drawing.pages()[0].hole_table_rect.expect("undone hole table rect");
        assert!((undone[0] - before[0]).abs() < 1e-6 && (undone[1] - before[1]).abs() < 1e-6, "undo restores the table position");
        assert!(drawing.doc().unwrap().sheets()[0]["metadata"].get("drawing.hole_table_origin").is_none());
        drawing.redo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let redone = drawing.pages()[0].hole_table_rect.expect("redone hole table rect");
        assert!((redone[0] - after[0]).abs() < 1e-6 && (redone[1] - after[1]).abs() < 1e-6, "redo restores the manual position");

        // Escape cancels an active drag without moving the table.
        idle_frames(&mut drawing, &ctx, screen);
        let from = hole_table_screen_center(&drawing, screen);
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![
                egui::Event::PointerMoved(from),
                egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
            ],
        );
        run_drawing_events(&mut drawing, &ctx, screen, vec![egui::Event::PointerMoved(from + Vec2::new(30.0, 20.0))]);
        assert!(drawing.view.table_drag.is_some());
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }],
        );
        assert!(drawing.view.table_drag.is_none(), "Escape cancels the table drag");
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![egui::Event::PointerButton {
                pos: from + Vec2::new(30.0, 20.0),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            }],
        );
        let cancelled = drawing.pages()[0].hole_table_rect.expect("cancelled hole table rect");
        assert!((cancelled[0] - after[0]).abs() < 1e-6 && (cancelled[1] - after[1]).abs() < 1e-6, "cancelled drag keeps the table");
        let _ = dir;
    }

    #[test]
    fn hole_table_delete_removes_and_undo_restores() {
        let (dir, path) = make_sheet_top_holes_drawing("table-delete");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        top_hole_table_setup(&mut drawing, &ctx);
        drawing.set_sheet_hole_table_origin(0, Some([180.0, 60.0]), ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        let lang = crate::i18n::I18n::of("ru");
        let mut h = egui_kittest::Harness::builder().with_size([1100.0, 750.0]).build_ui_state(
            |ui, drawing: &mut Standalone| {
                drawing.show(ui, &BTreeMap::new(), &lang, OpenModels::default);
            },
            drawing,
        );
        h.run();
        let center = hole_table_screen_center(h.state(), screen);
        harness_double_click(&mut h, center);
        assert!(h.state().view.hole_table_editor_open(), "double click opens the hole table editor");
        h.input_mut().events.push(key_event(egui::Key::Delete, egui::Modifiers::NONE));
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert!(h.state().pages()[0].hole_table_shown, "Delete does not remove a table while its editor is open");
        h.input_mut().events.push(key_event(egui::Key::Escape, egui::Modifiers::NONE));
        h.run();
        assert!(!h.state().view.hole_table_editor_open());

        h.state_mut().clear_selection();
        h.run();
        let center = hole_table_screen_center(h.state(), screen);
        harness_click(&mut h, center);
        assert_eq!(h.state().view.selected_table, Some((0, 2)));
        h.input_mut().events.push(key_event(egui::Key::Delete, egui::Modifiers::NONE));
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert!(!h.state().pages()[0].hole_table_shown, "Delete removes the hole table");
        assert!(h.state().pages()[0].hole_table_rect.is_none());
        assert_eq!(h.state().view.selected_table, None, "Delete clears the table selection");
        let metadata = &h.state().doc().unwrap().sheets()[0]["metadata"];
        assert!(metadata.get("drawing.hole_table").is_none());
        assert!(metadata.get("drawing.hole_table_origin").is_none());

        h.state_mut().undo().unwrap();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert!(h.state().pages()[0].hole_table_shown, "Undo restores the hole table");
        assert!(h.state().pages()[0].hole_table_rect.is_some(), "Undo restores the hole table rect");
        assert!(h.state().pages()[0].sheet.texts.iter().any(|text| text.text == "Номер отв."));
        assert!(h.state().doc().unwrap().sheets()[0]["metadata"].get("drawing.hole_table").is_some());
        assert!(h.state().doc().unwrap().sheets()[0]["metadata"]["drawing.hole_table_origin"].is_array());

        h.state_mut().redo().unwrap();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert!(!h.state().pages()[0].hole_table_shown, "Redo removes the hole table again");
        let _ = dir;
    }

    #[test]
    fn hole_table_editor_mode_marker_sort_datum_and_reset() {
        use egui_kittest::kittest::Queryable;
        let (dir, path) = make_sheet_top_holes_drawing("table-editor");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        top_hole_table_setup(&mut drawing, &ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        let lang = crate::i18n::I18n::of("ru");
        let mut h = egui_kittest::Harness::builder().with_size([1100.0, 750.0]).build_ui_state(
            |ui, drawing: &mut Standalone| {
                drawing.show(ui, &BTreeMap::new(), &lang, OpenModels::default);
            },
            drawing,
        );
        h.run();
        assert!(h.state().pending.is_none());
        let center = hole_table_screen_center(h.state(), screen);
        harness_double_click(&mut h, center);
        assert!(h.state().view.hole_table_editor_open(), "double click on the sheet opens the hole table editor");
        assert_eq!(h.state().view.selected_table, Some((0, 2)));
        assert!(h.query_by_label(lang.t("drawing-hole-table-editor-title", "Hole table")).is_some());

        // Mode: Coordinate -> Summary changes the table texts.
        assert!(h.state().pages()[0].sheet.texts.iter().any(|text| text.text == "Номер отв."));
        assert!(!h.state().pages()[0].sheet.texts.iter().any(|text| text.text == "Обозначение отверстий"));
        h.get_all_by_role(egui::accesskit::Role::ComboBox).next().expect("mode combo").click();
        h.run();
        h.get_by_label(lang.t("drawing-hole-table-mode-summary", "Summary")).click();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert_eq!(h.state().pages()[0].hole_table_mode, Some(HoleTableMode::Summary));
        assert!(h.state().pages()[0].sheet.texts.iter().any(|text| text.text == "Обозначение отверстий"));
        assert!(h.state().pages()[0].sheet.texts.iter().any(|text| text.text == "Кол."));
        assert!(!h.state().pages()[0].sheet.texts.iter().any(|text| text.text == "Номер отв."));
        assert!(h.state().view.hole_table_editor_open(), "mode change keeps the editor open");

        // Marker: letters -> symbols adds vector sign strokes.
        let lines_before = h.state().pages()[0].sheet.lines.len();
        h.get_all_by_role(egui::accesskit::Role::ComboBox).nth(1).expect("marker combo").click();
        h.run();
        h.get_by_label(lang.t("drawing-hole-table-marker-symbol", "Symbols")).click();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert_eq!(h.state().pages()[0].hole_table_config.as_ref().unwrap().marker, Some(HoleSummaryMarker::Symbol));
        assert!(h.state().pages()[0].sheet.lines.len() > lines_before, "symbol markers add vector strokes to the table");
        assert!(h.state().pages()[0].hole_callouts.iter().all(|callout| callout.symbol.is_some()));
        assert!(h.state().view.hole_table_editor_open());

        // Sort order changes row order; Undo restores the previous order as one step.
        let rows_before: Vec<String> = h.state().pages()[0].hole_table_rows.iter().map(|row| row.key.clone()).collect();
        h.get_all_by_role(egui::accesskit::Role::ComboBox).nth(2).expect("sort combo").click();
        h.run();
        h.get_by_label(lang.t("drawing-hole-table-sort-diameter", "By diameter, then X, Y")).click();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert_eq!(h.state().pages()[0].hole_table_config.as_ref().unwrap().sort_order, Some(HoleTableSortOrder::ByDiameterThenXY));
        let rows_sorted: Vec<String> = h.state().pages()[0].hole_table_rows.iter().map(|row| row.key.clone()).collect();
        assert_ne!(rows_sorted, rows_before, "sorting by diameter changes the row order");
        h.state_mut().undo().unwrap();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert!(!h.state().view.hole_table_editor_open(), "Undo clears the editor selection");
        assert_eq!(h.state().pages()[0].hole_table_config.as_ref().unwrap().sort_order, None);
        let rows_undone: Vec<String> = h.state().pages()[0].hole_table_rows.iter().map(|row| row.key.clone()).collect();
        assert_eq!(rows_undone, rows_before, "Undo restores the row order");
        let center = hole_table_screen_center(h.state(), screen);
        h.run_steps(4);
        harness_double_click(&mut h, center);
        assert!(h.state().view.hole_table_editor_open(), "editor reopens after Undo");

        // Switch back to coordinate mode so the datum shift is visible in the X/Y columns.
        h.get_all_by_role(egui::accesskit::Role::ComboBox).next().expect("mode combo").click();
        h.run();
        h.get_by_label(lang.t("drawing-hole-table-mode-coordinate", "Coordinate")).click();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert_eq!(h.state().pages()[0].hole_table_mode, Some(HoleTableMode::Coordinate));
        assert!(h.state().view.hole_table_editor_open());

        // Datum pick: choose an anchor on the view and the X/Y coordinates change.
        let rows_before_datum: Vec<(Option<f64>, Option<f64>)> =
            h.state().pages()[0].hole_table_rows.iter().map(|row| (row.x_mm, row.y_mm)).collect();
        let (chosen_anchor, anchor_pos) = {
            let page = &h.state().pages()[0];
            let key = page.hole_table_view.expect("hole table view");
            let geometry = &page.dimension_views[&key];
            let default_paper = geometry.paper_point(geometry.datum_point(None).expect("default datum"));
            let (_, model_point) = geometry
                .anchor_candidates()
                .into_iter()
                .max_by(|a, b| {
                    let pa = geometry.paper_point(a.1);
                    let pb = geometry.paper_point(b.1);
                    let da = libm::hypot(pa[0] - default_paper[0], pa[1] - default_paper[1]);
                    let db = libm::hypot(pb[0] - default_paper[0], pb[1] - default_paper[1]);
                    da.total_cmp(&db)
                })
                .expect("view anchor");
            let paper = geometry.paper_point(model_point);
            let anchor = geometry.nearest_anchor(paper, 12.0).expect("nearest anchor at picked point");
            let pos = h.state().view.canvas.screen(screen, [paper[0] + page.sheet.origin_x_mm, paper[1]]);
            (anchor, pos)
        };
        h.get_by_label(lang.t("drawing-hole-table-pick-datum", "Pick datum on view")).click();
        h.run();
        assert_eq!(h.state().view.hole_datum_pick, Some(0));
        assert!(h.state().view.hole_table_editor_open());
        assert!(h.query_by_label(lang.t("drawing-hole-table-datum-pick-hint", "Pick a datum on the view (Esc to cancel)")).is_some());
        // A click far from any anchor keeps the pick mode and the popup open.
        let empty = Pos2::new(screen.left() + 16.0, screen.bottom() - 16.0);
        harness_click(&mut h, empty);
        assert_eq!(h.state().view.hole_datum_pick, Some(0), "a missed datum click keeps the pick mode active");
        assert!(h.state().view.hole_table_editor_open(), "a missed datum click keeps the editor open");
        // A right click cancels the datum pick without closing the editor.
        h.hover_at(empty);
        h.input_mut().events.push(egui::Event::PointerMoved(empty));
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerButton {
                pos: empty,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: Default::default(),
            });
        }
        h.run();
        assert_eq!(h.state().view.hole_datum_pick, None, "right click cancels the datum pick");
        assert!(h.state().view.hole_table_editor_open(), "right click keeps the editor open");
        h.get_by_label(lang.t("drawing-hole-table-pick-datum", "Pick datum on view")).click();
        h.run();
        harness_click(&mut h, anchor_pos);
        harness_wait_ready(&mut h);
        h.run();
        assert_eq!(h.state().pages()[0].hole_table_config.as_ref().unwrap().datum, Some(chosen_anchor));
        assert_eq!(h.state().view.hole_datum_pick, None, "picking an anchor exits the datum mode");
        assert!(h.state().view.hole_table_editor_open(), "datum pick keeps the editor open");
        let rows_after_datum: Vec<(Option<f64>, Option<f64>)> = h.state().pages()[0].hole_table_rows.iter().map(|row| (row.x_mm, row.y_mm)).collect();
        assert_ne!(rows_after_datum, rows_before_datum, "changing the datum changes the hole coordinates");

        h.get_by_label(lang.t("drawing-hole-table-reset-datum", "Reset datum")).click();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert_eq!(h.state().pages()[0].hole_table_config.as_ref().unwrap().datum, None);
        assert!(h.state().view.hole_table_editor_open());

        // A lost datum shows a warning and can be reset.
        let ctx = h.ctx.clone();
        let mut broken = h.state().pages()[0].hole_table_config.clone().expect("hole table config");
        broken.datum = Some(mcadr_model::drawing::dimensions::Anchor {
            id: format!("{:?}", mcadr_brep::TopoId::derive("missing").finish()),
            kind: mcadr_model::drawing::dimensions::AnchorKind::Center,
        });
        h.state_mut().set_sheet_hole_table(0, Some(broken), ctx, OpenModels::default());
        harness_wait_ready(&mut h);
        h.run();
        assert!(h.state().pages()[0].hole_table_datum_lost, "unknown anchors mark the datum as lost");
        assert!(h.query_by_label(lang.t("drawing-hole-table-datum-lost", "Datum is lost — pick a new one")).is_some());
        h.get_by_label(lang.t("drawing-hole-table-reset-datum", "Reset datum")).click();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert_eq!(h.state().pages()[0].hole_table_config.as_ref().unwrap().datum, None);
        assert!(!h.state().pages()[0].hole_table_datum_lost);
        assert!(h.state().view.hole_table_editor_open());

        // Reset position clears a manual origin.
        let ctx = h.ctx.clone();
        h.state_mut().set_sheet_hole_table_origin(0, Some([40.0, 80.0]), ctx, OpenModels::default());
        harness_wait_ready(&mut h);
        h.run();
        assert!(h.state().doc().unwrap().sheets()[0]["metadata"]["drawing.hole_table_origin"].is_array());
        h.get_by_label(lang.t("drawing-hole-table-reset-position", "Reset hole table position")).click();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert!(h.state().doc().unwrap().sheets()[0]["metadata"].get("drawing.hole_table_origin").is_none());
        assert!(h.state().pages()[0].hole_table_rect.expect("reset table rect")[0] > 40.0);
        assert!(h.state().view.hole_table_editor_open());

        // A click outside closes the editor.
        let outside = Pos2::new(screen.left() + 30.0, screen.top() + 30.0);
        h.hover_at(outside);
        h.input_mut().events.push(egui::Event::PointerMoved(outside));
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerButton {
                pos: outside,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
        }
        h.run();
        assert!(!h.state().view.hole_table_editor_open(), "clicking outside closes the hole table editor");

        // The sheet context menu resets a manual hole table position.
        let ctx = h.ctx.clone();
        h.state_mut().set_sheet_hole_table_origin(0, Some([50.0, 70.0]), ctx, OpenModels::default());
        harness_wait_ready(&mut h);
        h.run();
        assert!(h.state().doc().unwrap().sheets()[0]["metadata"]["drawing.hole_table_origin"].is_array());
        let table_pos = hole_table_screen_center(h.state(), screen);
        h.hover_at(table_pos);
        h.step();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: table_pos, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() });
            h.step();
        }
        h.run();
        assert!(matches!(h.state().view.label_context_menu, Some((LabelHit::HoleTable { page_index: 0 }, _))));
        h.get_by_label(lang.t("drawing-hole-table-reset-position", "Reset hole table position")).click();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert!(h.state().doc().unwrap().sheets()[0]["metadata"].get("drawing.hole_table_origin").is_none());
        assert!(h.state().pages()[0].hole_table_rect.expect("context reset rect")[0] > 50.0);

        // Esc closes the editor too.
        let center = hole_table_screen_center(h.state(), screen);
        h.run_steps(4);
        harness_double_click(&mut h, center);
        assert!(h.state().view.hole_table_editor_open());
        h.input_mut().events.push(key_event(egui::Key::Escape, egui::Modifiers::NONE));
        h.run();
        assert!(!h.state().view.hole_table_editor_open(), "Esc closes the hole table editor");

        // Double click on the tree row opens the editor.
        let drawing = h.into_state();
        let mut tree = egui_kittest::Harness::builder()
            .with_size([420.0, 900.0])
            .build_ui_state(|ui, drawing: &mut Standalone| drawing.show_tree(ui, &lang), drawing);
        tree.run();
        let row = tree.get_by_label(lang.t("drawing-hole-table", "Hole table")).rect();
        harness_double_click(&mut tree, row.center());
        assert!(tree.state().view.hole_table_editor_open(), "double click on the tree row opens the hole table editor");
        assert_eq!(tree.state().view.selected_table, Some((0, 2)));
        let _ = dir;
    }

    #[test]
    fn hole_callout_selection_modes_tree_and_highlight() {
        use egui_kittest::kittest::{NodeT, Queryable};
        let (dir, path) = make_sheet_top_holes_drawing("callout-selection");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        top_hole_table_setup(&mut drawing, &ctx);
        assert_eq!(drawing.pages()[0].hole_callouts.len(), 3, "3 coordinate hole callouts");
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        let key = first_visible_hole_callout_key(&drawing);
        let pos = hole_callout_screen_center(&drawing, screen, &key);

        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        assert_eq!(drawing.view.selected_hole_callout(), Some((0, key.clone())), "All mode selects a hole callout");
        assert_eq!(drawing.view.selected_view(), None);
        // Designations have no leader: the hole centre itself must not hit the designation frame.
        let tip_pos = {
            let page = &drawing.pages()[0];
            let callout = page.hole_callouts.iter().find(|callout| callout.key == key).unwrap();
            let point = |[x, y]: [f64; 2]| drawing.view.canvas.screen(screen, [x + page.sheet.origin_x_mm, y]);
            point(callout.tip)
        };
        drawing.clear_selection();
        idle_frames(&mut drawing, &ctx, screen);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(tip_pos));
        assert_eq!(
            drawing.view.selected_hole_callout(),
            None,
            "clicking the hole centre between the hole and its designation must not select the designation"
        );
        idle_frames(&mut drawing, &ctx, screen);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        assert_eq!(drawing.view.selected_hole_callout(), Some((0, key.clone())));
        let expected = {
            let page = &drawing.pages()[0];
            let callout = page.hole_callouts.iter().find(|callout| callout.key == key).unwrap();
            let point = |[x, y]: [f64; 2]| drawing.view.canvas.screen(screen, [x + page.sheet.origin_x_mm, y]);
            paper_rect_screen(callout.rect, point).expand(2.5)
        };
        let mut output = step_drawing(&mut drawing, &ctx, screen, vec![]);
        output.textures_delta.clear();
        let mut selected_rects = Vec::new();
        for clipped in &output.shapes {
            selected_rect_shapes(&clipped.shape, &mut selected_rects);
        }
        assert!(
            selected_rects.iter().any(|rect| (rect.center() - expected.center()).length() < 2.0 && (rect.width() - expected.width()).abs() < 2.0),
            "selected hole callout highlight must frame its rect: {selected_rects:?} expected {expected:?}"
        );

        for mode in [DrawingSelectionMode::Views, DrawingSelectionMode::Dimensions, DrawingSelectionMode::Tables] {
            drawing.clear_selection();
            drawing.set_drawing_selection_mode(mode);
            idle_frames(&mut drawing, &ctx, screen);
            run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
            assert_eq!(drawing.view.selected_hole_callout(), None, "{mode:?} must not pick a hole callout");
        }
        drawing.clear_selection();
        drawing.set_drawing_selection_mode(DrawingSelectionMode::Leaders);
        idle_frames(&mut drawing, &ctx, screen);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        assert_eq!(drawing.view.selected_hole_callout(), Some((0, key.clone())), "Leaders mode picks a hole callout");

        drawing.set_drawing_selection_mode(DrawingSelectionMode::All);
        idle_frames(&mut drawing, &ctx, screen);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        assert_eq!(drawing.view.selected_hole_callout(), Some((0, key.clone())));
        let table_center = hole_table_screen_center(&drawing, screen);
        idle_frames(&mut drawing, &ctx, screen);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(table_center));
        assert_eq!(drawing.view.selected_hole_callout(), None, "picking the hole table clears the hole callout");
        assert_eq!(drawing.view.selected_table, Some((0, 2)));
        idle_frames(&mut drawing, &ctx, screen);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        assert_eq!(drawing.view.selected_hole_callout(), Some((0, key.clone())));

        let lang = crate::i18n::I18n::of("ru");
        let mut h = egui_kittest::Harness::builder()
            .with_size([420.0, 900.0])
            .build_ui_state(|ui, drawing: &mut Standalone| drawing.show_tree(ui, &lang), drawing);
        h.run();
        let heading = format!("{}: 3", lang.t("drawing-hole-callouts", "Hole designations"));
        assert!(h.query_by_label(&heading).is_some(), "tree heading `{heading}` missing");
        let row = hole_callout_row_label(&lang, h.state(), &key);
        assert_eq!(
            h.get_by_label(&row).accesskit_node().toggled(),
            Some(egui::accesskit::Toggled::True),
            "canvas selection highlights the hole callout row"
        );
        h.state_mut().clear_selection();
        h.run();
        assert_eq!(h.get_by_label(&row).accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
        h.get_by_label(&row).click();
        h.run();
        assert_eq!(h.state().view.selected_hole_callout(), Some((0, key.clone())), "tree row selects the hole callout");
        assert_eq!(h.state().selected_sheet(), 0);
        let row_rect = h.get_by_label(&row).rect();
        harness_double_click(&mut h, row_rect.center());
        assert!(
            matches!(
                &h.state().view.inline_note_edit,
                Some(InlineNoteEdit::HoleCallout { key: edited_key, .. }) if edited_key == &key
            ),
            "double click on a tree row opens the hole callout note editor"
        );
        let _ = dir;
    }

    #[test]
    fn hole_callout_drag_saves_manual_placement_undo_redo_and_escape() {
        let (dir, path) = make_sheet_top_holes_drawing("callout-drag");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        top_hole_table_setup(&mut drawing, &ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        let key = first_visible_hole_callout_key(&drawing);
        let before = drawing.pages()[0].hole_callouts.iter().find(|callout| callout.key == key).unwrap().placement;
        let callout_text = drawing.pages()[0].hole_callouts.iter().find(|callout| callout.key == key).unwrap().text.clone();
        let from = hole_callout_screen_center(&drawing, screen, &key);
        let to = from + Vec2::new(36.0, 24.0);
        drawing.clear_selection();
        idle_frames(&mut drawing, &ctx, screen);

        drag_primary(&mut drawing, &ctx, screen, from, to);
        assert_eq!(drawing.view.selected_hole_callout(), Some((0, key.clone())), "first drag selects the hole callout");
        let unchanged = drawing.pages()[0].hole_callouts.iter().find(|callout| callout.key == key).unwrap();
        assert_eq!(unchanged.placement, before, "first drag must not move the hole callout");
        assert!(!unchanged.is_manual);

        idle_frames(&mut drawing, &ctx, screen);
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![
                egui::Event::PointerMoved(from),
                egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
            ],
        );
        run_drawing_events(&mut drawing, &ctx, screen, vec![egui::Event::PointerMoved(to)]);
        assert!(drawing.view.hole_callout_drag.is_some(), "selected hole callout starts dragging");
        assert!(
            drawing.view.hole_callout_drag.as_ref().is_some_and(|drag| drag.delta[0].abs() > 1.0 && drag.delta[1].abs() > 1.0),
            "drag delta follows the pointer in paper millimetres"
        );
        let mut output = step_drawing(&mut drawing, &ctx, screen, vec![]);
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_selected_texts(&clipped.shape, &mut texts);
        }
        assert!(texts.iter().any(|text| text == &callout_text), "live drag preview draws hole designation text: {texts:?}");
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }],
        );
        wait_for_preview(&mut drawing);
        let moved = drawing.pages()[0].hole_callouts.iter().find(|callout| callout.key == key).unwrap();
        let after = moved.placement;
        assert!(moved.is_manual, "dragging stores a manual hole callout placement");
        assert!((after[0] - before[0]).abs() > 1.0 && (after[1] - before[1]).abs() > 1.0, "callout placement moved: {before:?} -> {after:?}");
        let meta = &drawing.doc().unwrap().sheets()[0]["metadata"]["drawing.hole_callouts"][key.as_str()]["placement"];
        assert_eq!(meta.as_array().map(|arr| arr.len()), Some(2), "manual placement persisted in document: {meta}");
        assert!((meta[0].as_f64().unwrap() - after[0]).abs() < 1e-6 && (meta[1].as_f64().unwrap() - after[1]).abs() < 1e-6);

        drawing.undo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let undone = drawing.pages()[0].hole_callouts.iter().find(|callout| callout.key == key).unwrap();
        assert!(!undone.is_manual);
        assert_eq!(undone.placement, before, "undo restores automatic hole callout placement");
        drawing.redo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let redone = drawing.pages()[0].hole_callouts.iter().find(|callout| callout.key == key).unwrap();
        assert!(redone.is_manual);
        assert_eq!(redone.placement, after, "redo restores manual hole callout placement");

        idle_frames(&mut drawing, &ctx, screen);
        let manual_pos = hole_callout_screen_center(&drawing, screen, &key);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(manual_pos));
        assert_eq!(drawing.view.selected_hole_callout(), Some((0, key.clone())));
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![
                egui::Event::PointerMoved(manual_pos),
                egui::Event::PointerButton { pos: manual_pos, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
            ],
        );
        run_drawing_events(&mut drawing, &ctx, screen, vec![egui::Event::PointerMoved(manual_pos + Vec2::new(40.0, 0.0))]);
        assert!(drawing.view.hole_callout_drag.is_some());
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }],
        );
        assert!(drawing.view.hole_callout_drag.is_none(), "Escape cancels the hole callout drag");
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![egui::Event::PointerButton {
                pos: manual_pos + Vec2::new(40.0, 0.0),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            }],
        );
        let cancelled = drawing.pages()[0].hole_callouts.iter().find(|callout| callout.key == key).unwrap();
        assert_eq!(cancelled.placement, after, "cancelled drag keeps the previous hole callout placement");

        // Summary + symbol callouts drag and keep a manual placement too.
        let (dir2, path2) = make_sheet_top_holes_drawing("callout-drag-symbol");
        let mut symbol = Standalone::open(path2, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut symbol);
        symbol.set_sheet_hole_table(
            0,
            Some(HoleTableConfig {
                view: DimensionView::Top,
                mode: Some(HoleTableMode::Summary),
                marker: Some(HoleSummaryMarker::Symbol),
                ..Default::default()
            }),
            ctx.clone(),
            OpenModels::default(),
        );
        wait_for_preview(&mut symbol);
        assert!(
            !symbol.pages()[0].hole_callouts.is_empty() && symbol.pages()[0].hole_callouts.iter().all(|callout| callout.symbol.is_some()),
            "summary symbol callouts are placed"
        );
        run_drawing_events(&mut symbol, &ctx, screen, vec![]);
        let key = first_visible_hole_callout_key(&symbol);
        let before = symbol.pages()[0].hole_callouts.iter().find(|callout| callout.key == key).unwrap().placement;
        let from = hole_callout_screen_center(&symbol, screen, &key);
        let to = from + Vec2::new(30.0, -20.0);
        run_drawing_events(&mut symbol, &ctx, screen, click_events(from));
        assert_eq!(symbol.view.selected_hole_callout(), Some((0, key.clone())));
        idle_frames(&mut symbol, &ctx, screen);
        run_drawing_events(
            &mut symbol,
            &ctx,
            screen,
            vec![
                egui::Event::PointerMoved(from),
                egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
            ],
        );
        run_drawing_events(&mut symbol, &ctx, screen, vec![egui::Event::PointerMoved(to)]);
        assert!(symbol.view.hole_callout_drag.is_some(), "selected symbol callout drags");
        let mut output = step_drawing(&mut symbol, &ctx, screen, vec![]);
        output.textures_delta.clear();
        let mut lines = Vec::new();
        for clipped in &output.shapes {
            collect_selected_line_segments(&clipped.shape, &mut lines);
        }
        assert!(!lines.is_empty(), "symbol hole callout drag preview draws vector strokes");
        run_drawing_events(
            &mut symbol,
            &ctx,
            screen,
            vec![egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }],
        );
        wait_for_preview(&mut symbol);
        let moved = symbol.pages()[0].hole_callouts.iter().find(|callout| callout.key == key).unwrap();
        assert!(moved.is_manual && moved.symbol.is_some());
        assert!(moved.placement != before);
        assert!(symbol.doc().unwrap().sheets()[0]["metadata"]["drawing.hole_callouts"][key.as_str()]["placement"].is_array());
        symbol.undo().unwrap();
        symbol.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut symbol);
        let undone = symbol.pages()[0].hole_callouts.iter().find(|callout| callout.key == key).unwrap();
        assert!(!undone.is_manual);
        assert_eq!(undone.placement, before, "undo restores automatic symbol placement");
        let _ = (dir, dir2);
    }

    #[test]
    fn hole_callout_delete_hides_undo_redo_and_show_all() {
        use egui_kittest::kittest::{NodeT, Queryable};
        let (dir, path) = make_sheet_top_holes_drawing("callout-delete");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        top_hole_table_setup(&mut drawing, &ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        let key = first_visible_hole_callout_key(&drawing);
        let pos = hole_callout_screen_center(&drawing, screen, &key);
        let lang = crate::i18n::I18n::of("ru");
        let show_all_label = lang.t("drawing-hole-callout-show-all", "Show hidden hole designations");
        {
            let mut h = egui_kittest::Harness::builder()
                .with_size([420.0, 900.0])
                .build_ui_state(|ui, drawing: &mut Standalone| drawing.decoration_section(ui, &lang, OpenModels::default), drawing);
            h.run();
            let button = h.query_by_label(show_all_label).expect("show hidden hole callouts button");
            assert!(button.accesskit_node().is_disabled(), "hole show-all is disabled when nothing is hidden");
            drawing = h.into_state();
        }
        let callout_text = drawing.pages()[0].hole_callouts.iter().find(|callout| callout.key == key).unwrap().text.clone();
        let before_texts = drawing.pages()[0].sheet.texts.iter().filter(|text| text.text == callout_text).count();
        let before_strokes = drawing.pages()[0].strokes.len();

        idle_frames(&mut drawing, &ctx, screen);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        assert_eq!(drawing.view.selected_hole_callout(), Some((0, key.clone())));
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![egui::Event::Key { key: egui::Key::Delete, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }],
        );
        wait_for_preview(&mut drawing);
        let hidden = drawing.pages()[0].hole_callouts.iter().find(|callout| callout.key == key).unwrap();
        assert!(hidden.hidden, "Delete hides the selected hole callout");
        assert_eq!(drawing.view.selected_hole_callout(), None, "Delete clears the hole callout selection");
        assert_eq!(drawing.doc().unwrap().sheets()[0]["metadata"]["drawing.hole_callouts"][key.as_str()]["hidden"], serde_json::json!(true));
        let after_page = &drawing.pages()[0];
        assert!(
            after_page.sheet.texts.iter().filter(|text| text.text == callout_text).count() < before_texts,
            "hidden hole callout text is no longer drawn"
        );
        assert_eq!(after_page.strokes.len(), before_strokes, "hole centre marks stay drawn when the designation is hidden");
        drawing.undo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        assert!(!drawing.pages()[0].hole_callouts.iter().find(|callout| callout.key == key).unwrap().hidden, "Undo restores the hole callout");
        drawing.redo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        assert!(drawing.pages()[0].hole_callouts.iter().find(|callout| callout.key == key).unwrap().hidden, "Redo hides it again");

        {
            let mut h = egui_kittest::Harness::builder()
                .with_size([420.0, 900.0])
                .build_ui_state(|ui, drawing: &mut Standalone| drawing.decoration_section(ui, &lang, OpenModels::default), drawing);
            h.run();
            let button = h.query_by_label(show_all_label).expect("show hidden hole callouts button");
            assert!(!button.accesskit_node().is_disabled(), "hole show-all is enabled while a callout is hidden");
            button.click();
            h.run();
            harness_wait_ready(&mut h);
            h.run();
            assert!(!h.state().pages()[0].hole_callouts.iter().find(|callout| callout.key == key).unwrap().hidden);
            h.state_mut().undo().unwrap();
            h.run();
            let ctx = h.ctx.clone();
            h.state_mut().start_render(ctx, OpenModels::default());
            harness_wait_ready(&mut h);
            h.run();
            assert!(h.state().pages()[0].hole_callouts.iter().find(|callout| callout.key == key).unwrap().hidden);
            drawing = h.into_state();
        }
        let _ = (dir, drawing);
    }

    #[test]
    fn hole_callout_note_editor_commit_reset_and_cancel() {
        use egui_kittest::kittest::Queryable;
        let (dir, path) = make_sheet_top_holes_drawing("callout-note");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        top_hole_table_setup(&mut drawing, &ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        let lang = crate::i18n::I18n::of("ru");
        let mut h = egui_kittest::Harness::builder().with_size([1100.0, 750.0]).build_ui_state(
            |ui, drawing: &mut Standalone| {
                drawing.show(ui, &BTreeMap::new(), &lang, OpenModels::default);
            },
            drawing,
        );
        h.run();
        assert!(h.state().pending.is_none());
        let key = first_visible_hole_callout_key(h.state());
        let pos = hole_callout_screen_center(h.state(), screen, &key);
        harness_double_click(&mut h, pos);
        assert!(
            matches!(&h.state().view.inline_note_edit, Some(InlineNoteEdit::HoleCallout { key: edited, .. }) if edited == &key),
            "double click on a hole callout opens the note popup"
        );
        h.input_mut().events.push(egui::Event::Text("Прим.".into()));
        h.run();
        h.input_mut().events.push(key_event(egui::Key::Enter, egui::Modifiers::NONE));
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert!(h.state().view.inline_note_edit.is_none(), "Enter closes the hole callout note popup");
        let noted = h.state().pages()[0].hole_callouts.iter().find(|callout| callout.key == key).unwrap();
        assert_eq!(noted.note.as_deref(), Some("Прим."));
        assert!(h.state().pages()[0].sheet.texts.iter().any(|text| text.text == "Прим."), "note renders as a second callout line");
        assert_eq!(h.state().doc().unwrap().sheets()[0]["metadata"]["drawing.hole_callouts"][key.as_str()]["note"], serde_json::json!("Прим."));

        let pos = hole_callout_screen_center(h.state(), screen, &key);
        h.run_steps(4);
        harness_double_click(&mut h, pos);
        assert!(matches!(h.state().view.inline_note_edit, Some(InlineNoteEdit::HoleCallout { .. })));
        h.input_mut().events.push(egui::Event::Text("Лишнее".into()));
        h.run();
        h.input_mut().events.push(key_event(egui::Key::Escape, egui::Modifiers::NONE));
        h.run();
        assert!(h.state().view.inline_note_edit.is_none(), "Esc closes the hole callout note popup");
        let noted = h.state().pages()[0].hole_callouts.iter().find(|callout| callout.key == key).unwrap();
        assert_eq!(noted.note.as_deref(), Some("Прим."), "Esc keeps the previous note");

        let ctx = h.ctx.clone();
        h.state_mut().set_sheet_hole_callout_placement(0, &key, Some([120.0, 80.0]), ctx.clone(), OpenModels::default());
        harness_wait_ready(&mut h);
        h.run();
        let manual_pos = hole_callout_screen_center(h.state(), screen, &key);
        assert!(h.state().pages()[0].hole_callouts.iter().find(|callout| callout.key == key).unwrap().is_manual);
        h.run_steps(4);
        harness_double_click(&mut h, manual_pos);
        let reset_label = lang.t("drawing-hole-callout-reset-position", "Reset to auto position");
        assert!(h.query_by_label(reset_label).is_some(), "manual hole callout popup offers reset");
        h.get_by_label(reset_label).click();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        let reset = h.state().pages()[0].hole_callouts.iter().find(|callout| callout.key == key).unwrap();
        assert!(!reset.is_manual, "reset button clears manual hole callout placement");
        assert_ne!(reset.placement, [120.0, 80.0]);
        assert!(h.state().doc().unwrap().sheets()[0]["metadata"]["drawing.hole_callouts"][key.as_str()].get("placement").is_none());
        h.input_mut().events.push(key_event(egui::Key::Escape, egui::Modifiers::NONE));
        h.run();
        assert!(h.state().view.inline_note_edit.is_none(), "Esc closes the popup after reset");

        let auto_pos = hole_callout_screen_center(h.state(), screen, &key);
        h.run_steps(4);
        harness_double_click(&mut h, auto_pos);
        assert!(matches!(h.state().view.inline_note_edit, Some(InlineNoteEdit::HoleCallout { .. })));
        if let Some(InlineNoteEdit::HoleCallout { note, .. }) = &mut h.state_mut().view.inline_note_edit {
            note.clear();
        }
        h.input_mut().events.push(key_event(egui::Key::Enter, egui::Modifiers::NONE));
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        let cleared = h.state().pages()[0].hole_callouts.iter().find(|callout| callout.key == key).unwrap();
        assert_eq!(cleared.note, None, "empty note clears the stored hole callout note");
        assert!(!h.state().pages()[0].sheet.texts.iter().any(|text| text.text == "Прим."), "removed note disappears from the sheet");

        // Summary symbol callouts show the note as a second line under the sign.
        let (dir2, path2) = make_sheet_top_holes_drawing("callout-note-symbol");
        let mut symbol = Standalone::open(path2, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut symbol);
        symbol.set_sheet_hole_table(
            0,
            Some(HoleTableConfig {
                view: DimensionView::Top,
                mode: Some(HoleTableMode::Summary),
                marker: Some(HoleSummaryMarker::Symbol),
                ..Default::default()
            }),
            ctx.clone(),
            OpenModels::default(),
        );
        wait_for_preview(&mut symbol);
        let mut sh = egui_kittest::Harness::builder().with_size([1100.0, 750.0]).build_ui_state(
            |ui, drawing: &mut Standalone| {
                drawing.show(ui, &BTreeMap::new(), &lang, OpenModels::default);
            },
            symbol,
        );
        sh.run();
        let key = first_visible_hole_callout_key(sh.state());
        let pos = hole_callout_screen_center(sh.state(), screen, &key);
        harness_double_click(&mut sh, pos);
        assert!(
            matches!(&sh.state().view.inline_note_edit, Some(InlineNoteEdit::HoleCallout { key: edited, .. }) if edited == &key),
            "double click on a symbol callout opens the note popup"
        );
        sh.input_mut().events.push(egui::Event::Text("Знак".into()));
        sh.run();
        sh.input_mut().events.push(key_event(egui::Key::Enter, egui::Modifiers::NONE));
        sh.run();
        harness_wait_ready(&mut sh);
        sh.run();
        let noted = sh.state().pages()[0].hole_callouts.iter().find(|callout| callout.key == key).unwrap();
        assert!(noted.symbol.is_some());
        assert_eq!(noted.note.as_deref(), Some("Знак"));
        assert!(sh.state().pages()[0].sheet.texts.iter().any(|text| text.text == "Знак"), "symbol note renders under the sign");
        let _ = (dir, dir2);
    }

    #[test]
    fn hole_callout_context_menu_reset_hide_show_all_and_tree_menu() {
        use egui_kittest::kittest::Queryable;
        let (dir, path) = make_sheet_top_holes_drawing("callout-context");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        top_hole_table_setup(&mut drawing, &ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        let lang = crate::i18n::I18n::of("ru");
        let mut h = egui_kittest::Harness::builder().with_size([1100.0, 750.0]).build_ui_state(
            |ui, drawing: &mut Standalone| {
                drawing.show(ui, &BTreeMap::new(), &lang, OpenModels::default);
            },
            drawing,
        );
        h.run();
        let key = first_visible_hole_callout_key(h.state());
        let pos = hole_callout_screen_center(h.state(), screen, &key);
        let right_click = |h: &mut egui_kittest::Harness<'_, Standalone>, pos: Pos2| {
            h.hover_at(pos);
            h.step();
            for pressed in [true, false] {
                h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() });
                h.step();
            }
            h.run();
        };
        right_click(&mut h, pos);
        assert!(
            matches!(h.state().view.label_context_menu, Some((LabelHit::HoleCallout { .. }, _))),
            "right click on a hole callout opens its context menu"
        );
        h.get_by_label(lang.t("drawing-hole-callout-hide", "Hide")).click();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert!(h.state().pages()[0].hole_callouts.iter().find(|callout| callout.key == key).unwrap().hidden, "context menu hides the hole callout");

        // The hole table menu offers showing hidden hole callouts.
        let show_all_label = lang.t("drawing-hole-callout-show-all", "Show hidden hole designations");
        h.state_mut().view.label_context_menu = Some((LabelHit::HoleTable { page_index: 0 }, Pos2::new(120.0, 120.0)));
        h.run();
        h.get_by_label(show_all_label).click();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert!(
            !h.state().pages()[0].hole_callouts.iter().find(|callout| callout.key == key).unwrap().hidden,
            "hole table menu restores hidden callouts"
        );

        // Reset manual placement from the sheet callout menu.
        let ctx = h.ctx.clone();
        h.state_mut().set_sheet_hole_callout_placement(0, &key, Some([120.0, 80.0]), ctx, OpenModels::default());
        harness_wait_ready(&mut h);
        h.run();
        let pos = hole_callout_screen_center(h.state(), screen, &key);
        right_click(&mut h, pos);
        assert!(matches!(h.state().view.label_context_menu, Some((LabelHit::HoleCallout { .. }, _))));
        h.get_by_label(lang.t("drawing-hole-callout-reset-position", "Reset to auto position")).click();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert!(!h.state().pages()[0].hole_callouts.iter().find(|callout| callout.key == key).unwrap().is_manual);
        assert!(h.state().doc().unwrap().sheets()[0]["metadata"]["drawing.hole_callouts"][key.as_str()].get("placement").is_none());

        // Show hidden callouts of another callout from the visible callout menu.
        let keys: Vec<String> =
            h.state().pages()[0].hole_callouts.iter().filter(|callout| !callout.hidden).map(|callout| callout.key.clone()).take(2).collect();
        assert_eq!(keys.len(), 2, "two visible hole callouts");
        let ctx = h.ctx.clone();
        h.state_mut().set_sheet_hole_callout_hidden(0, &keys[1], true, ctx, OpenModels::default());
        harness_wait_ready(&mut h);
        h.run();
        let pos = hole_callout_screen_center(h.state(), screen, &keys[0]);
        right_click(&mut h, pos);
        h.get_by_label(show_all_label).click();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert!(!h.state().pages()[0].hole_callouts.iter().find(|callout| callout.key == keys[1]).unwrap().hidden);

        // Tree rows expose the same callout actions.
        let drawing = h.into_state();
        let mut t = bend_tree_canvas_harness(drawing, crate::i18n::I18n::of("ru"));
        t.run();
        let tree_click = |t: &mut egui_kittest::Harness<'_, Standalone>, row_label: &str, item_label: &str| {
            let pos = t.get_by_label(row_label).rect().center();
            t.hover_at(pos);
            t.input_mut().events.push(egui::Event::PointerMoved(pos));
            for pressed in [true, false] {
                t.input_mut().events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Secondary,
                    pressed,
                    modifiers: Default::default(),
                });
            }
            t.run();
            t.get_by_label(item_label).click();
            t.run();
        };
        let row = hole_callout_row_label(&lang, t.state(), &keys[0]);
        tree_click(&mut t, &row, lang.t("drawing-hole-callout-hide", "Hide"));
        harness_wait_ready(&mut t);
        t.run();
        assert!(t.state().pages()[0].hole_callouts.iter().find(|callout| callout.key == keys[0]).unwrap().hidden, "tree Hide hides the hole callout");
        let hidden_row = format!("{} {}", row, lang.t("drawing-hole-callout-hidden-suffix", "(hidden)"));
        tree_click(&mut t, &hidden_row, lang.t("drawing-hole-callout-show", "Show"));
        harness_wait_ready(&mut t);
        t.run();
        assert!(
            !t.state().pages()[0].hole_callouts.iter().find(|callout| callout.key == keys[0]).unwrap().hidden,
            "tree Show restores the hole callout"
        );
        let ctx = t.ctx.clone();
        t.state_mut().set_sheet_hole_callout_placement(0, &keys[0], Some([120.0, 80.0]), ctx, OpenModels::default());
        harness_wait_ready(&mut t);
        t.run();
        tree_click(&mut t, &row, lang.t("drawing-hole-callout-reset-position", "Reset to auto position"));
        harness_wait_ready(&mut t);
        t.run();
        assert!(
            !t.state().pages()[0].hole_callouts.iter().find(|callout| callout.key == keys[0]).unwrap().is_manual,
            "tree Reset clears manual placement"
        );
        let _ = dir;
    }

    #[test]
    fn dimension_tree_labels_show_reference_role_and_qualifier_marks() {
        let lang = crate::i18n::I18n::of("ru");
        let metadata = serde_json::json!({"drawing.dimensions": [
            {
                "anchors": [{"id": "a", "kind": "start"}, {"id": "b", "kind": "end"}],
                "direction": "horizontal",
                "placement": [10.0, 20.0],
                "reference": true,
                "role": "overall",
                "qualifier": "approximate",
                "surface_link": "machined_to_unmachined"
            }
        ]});
        let (rows, leaders, _) = annotation_rows(Some(&metadata), None, &lang);
        assert!(leaders.is_empty());
        assert_eq!(rows.len(), 1);
        assert!(rows[0].label.contains("*"), "{}", rows[0].label);
        assert!(rows[0].label.contains("Габ."), "{}", rows[0].label);
        assert!(rows[0].label.contains("≈"), "{}", rows[0].label);
        assert!(rows[0].label.contains("п.4.15"), "{}", rows[0].label);
    }

    #[test]
    fn standalone_all_reference_mode_and_sync_are_undoable() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/drawings/variants/example.drawing.json");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        assert!(!drawing.pages()[1].all_dimensions_reference);
        drawing.set_all_dimensions_reference("compare", true).unwrap();
        run_show(&mut drawing, &ctx);
        wait_for_preview(&mut drawing);
        assert!(drawing.pages()[1].all_dimensions_reference);
        drawing.sync_reference_technical_requirements("compare").unwrap();
        run_show(&mut drawing, &ctx);
        wait_for_preview(&mut drawing);
        assert!(drawing.pages()[1].technical_requirements.iter().any(|line| line == "Размеры для справок"));
        assert!(!drawing.pages()[1].technical_requirements.iter().any(|line| line.trim_start().starts_with('*')));
        drawing.undo().unwrap();
        run_show(&mut drawing, &ctx);
        wait_for_preview(&mut drawing);
        assert!(!drawing.pages()[1].technical_requirements.iter().any(|line| line == "Размеры для справок"));
        drawing.undo().unwrap();
        run_show(&mut drawing, &ctx);
        wait_for_preview(&mut drawing);
        assert!(!drawing.pages()[1].all_dimensions_reference);
        drawing.redo().unwrap();
        drawing.redo().unwrap();
        run_show(&mut drawing, &ctx);
        wait_for_preview(&mut drawing);
        assert!(drawing.pages()[1].all_dimensions_reference);
        assert!(drawing.pages()[1].technical_requirements.iter().any(|line| line == "Размеры для справок"));
    }

    #[test]
    fn normcontrol_panel_lists_selects_and_mutes_issues() {
        use egui_kittest::kittest::Queryable;
        use mcadr_model::Session;

        let mut session = Session::default();
        session
            .execute(
                "add",
                &serde_json::json!({
                    "name": "plate", "op": "prism",
                    "polygon": [[0, 0], [100, 0], [100, 50], [0, 50]], "z0": 0, "z1": 5
                }),
            )
            .unwrap();
        session
            .execute(
                "add",
                &serde_json::json!({
                    "name": "drawing", "op": "drawing_sheet", "inputs": ["plate"],
                    "standard": "ESKD", "format": "A3", "orientation": "landscape"
                }),
            )
            .unwrap();
        // Provide a general tolerance record so the only normcontrol issue under test is the duplicate.
        session
            .execute(
                "edit_metadata",
                &serde_json::json!({
                    "name": "drawing", "target": "feature",
                    "set": {"drawing.general_tolerance": {"kind": "by_class", "class": "m"}}
                }),
            )
            .unwrap();
        let (dimension, view) = {
            let pages = session.drawing_pages().unwrap().0;
            let page = &pages[0];
            let view = page.views[0].key();
            let targets: Vec<_> = page.dimension_views[&view].targets(mcadr_drawing::dimension::LinearDirection::Horizontal).collect();
            let (id_a, kind_a, points_a) = targets.iter().min_by(|a, b| a.2[0][0].total_cmp(&b.2[0][0])).unwrap();
            let (id_b, kind_b, points_b) = targets.iter().max_by(|a, b| a.2[0][0].total_cmp(&b.2[0][0])).unwrap();
            let placement = [f64::midpoint(points_a[0][0], points_b[0][0]), points_a[0][1].min(points_b[0][1]) - 18.0];
            (
                serde_json::json!({
                    "view": view,
                    "direction": "horizontal",
                    "placement": placement,
                    "anchors": [
                        {"id": format!("{id_a:?}"), "kind": kind_a},
                        {"id": format!("{id_b:?}"), "kind": kind_b}
                    ]
                }),
                view,
            )
        };
        let _ = view;
        for _ in 0..2 {
            session.execute("add_drawing_dimension", &serde_json::json!({"sheet": "drawing", "dimension": dimension})).unwrap();
        }
        // Provide sheet thickness so the only normcontrol issue under test is the duplicate dimension.
        {
            let p = session.drawing_pages().unwrap().0.remove(0);
            let face_id = p.dimension_views[&view].any_visible_face().unwrap();
            let rect = p.view_contour_rect(view).unwrap();
            session
                .execute(
                    "add_drawing_dimension",
                    &serde_json::json!({
                        "sheet": "drawing",
                        "dimension": {
                            "view": view,
                            "tips": [{"target": {"kind": "surface", "face_id": face_id, "point": [rect[0] + 20.0, rect[1] + 20.0]}}],
                            "placement": [rect[0] + rect[2] + 8.0, rect[1] + rect[3] + 8.0],
                            "thickness_callout": true
                        }
                    }),
                )
                .unwrap();
        }
        let page = session.drawing_pages().unwrap().0.remove(0);
        let report = mcadr_model::drawing::automation::analyze_leaders_and_tt_normcontrol(&page, &page.automation_settings());
        assert_eq!(report.issues.len(), 1, "{report:?}");
        let key = report.issues[0].stable_key();
        let lang = crate::i18n::I18n::of("ru");
        struct PanelState {
            page: DrawingPage,
            selected: Option<usize>,
            action: Option<NormcontrolUiAction>,
            last_action: Option<NormcontrolUiAction>,
        }
        let state = PanelState { page, selected: None, action: None, last_action: None };
        let mut h = egui_kittest::Harness::builder().with_size([520.0, 600.0]).build_ui_state(
            move |ui, state: &mut PanelState| {
                let action = normcontrol_panel(ui, &lang, &state.page, state.selected);
                if action.is_some() {
                    state.last_action = action.clone();
                }
                state.action = action;
            },
            state,
        );
        h.run();
        assert!(h.query_by_label_contains("Нормоконтроль: 1").is_some(), "summary indicator missing");
        h.state_mut().last_action = None;
        h.get_by_label_contains("дублируют").click();
        h.run();
        assert_eq!(h.state().last_action, Some(NormcontrolUiAction::SelectAnnotation(0)));
        h.state_mut().last_action = None;
        h.get_by_label("Скрыть").click();
        h.run();
        assert_eq!(h.state().last_action, Some(NormcontrolUiAction::Mute { key: key.clone() }));
        h.state_mut().page.muted_normcontrol_issues.insert(key);
        h.run();
        assert!(h.query_by_label("Нормоконтроль: ОК").is_some(), "all issues muted should show OK");
        assert!(h.query_by_label("Показать скрытые (1)").is_some(), "hidden issue count missing");
        h.state_mut().last_action = None;
        h.get_by_label("Показать скрытые (1)").click();
        h.run();
        assert_eq!(h.state().last_action, Some(NormcontrolUiAction::ClearMuted));
    }

    fn roughness_test_annotation(page: &DrawingPage) -> (String, RoughnessAnnotation) {
        use mcadr_drawing::dimension::LinearDirection;
        use mcadr_drawing::roughness::{RoughnessDesignation, RoughnessEntry, RoughnessParameter, RoughnessShape};
        use mcadr_model::drawing::dimensions::{RoughnessAnnotation, RoughnessAttachment};
        let view = page.views[0].key();
        let geometry = &page.dimension_views[&view];
        let (id, kind, points) =
            geometry.targets(LinearDirection::Horizontal).find(|(_, _, points)| points[0].iter().all(|v| v.is_finite())).expect("contour anchor");
        let anchor = mcadr_model::drawing::dimensions::Anchor { id: format!("{id:?}"), kind };
        let designation = RoughnessDesignation {
            shape: RoughnessShape::MaterialRemoval,
            entries: vec![RoughnessEntry { parameter: RoughnessParameter::Ra, show_prefix: None, value: "6,3".into(), upper: None }],
            processing: Some("Точить".into()),
            ..Default::default()
        };
        let annotation = RoughnessAnnotation {
            view,
            attachment: RoughnessAttachment::Contour { anchor, all_around: false, point: None },
            designation,
            placement: points[0],
            leader: false,
            extra_leaders: Vec::new(),
            shelf_side: mcadr_drawing::leader::LeaderShelfSide::Auto,
        };
        (page.name.clone(), annotation)
    }

    #[test]
    fn roughness_tool_places_on_top_edge_in_canvas() {
        use mcadr_model::drawing::dimensions::AnchorKind;
        let (dir, path) = make_sheet_flange_drawing("roughness-tool-canvas", false);
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let sheet = drawing.pages()[0].name.clone();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        let (top_point, dim, dim_y) = {
            let page = &drawing.pages()[0];
            let view = page.views[0].key();
            let geometry = &page.dimension_views[&view];
            let mut edges: Vec<_> = geometry.straight_targets().filter(|(_, [a, b])| (a[1] - b[1]).abs() < 1e-9).map(|(_, [a, b])| [a, b]).collect();
            edges.sort_by(|a, b| a[0][1].total_cmp(&b[0][1]));
            let top = *edges.last().expect("top horizontal edge");
            let point = [f64::midpoint(top[0][0], top[1][0]), top[0][1]];
            let targets: Vec<_> = geometry.targets(mcadr_drawing::dimension::LinearDirection::Horizontal).collect();
            let (first, second) = targets
                .iter()
                .enumerate()
                .find_map(|(i, (id_a, kind_a, points_a))| {
                    targets.iter().skip(i + 1).find_map(|(id_b, kind_b, points_b)| {
                        ((points_a[0][0] - points_b[0][0]).abs() > 10.0).then_some(((*id_a, *kind_a), (*id_b, *kind_b)))
                    })
                })
                .expect("two distinct anchors");
            let anchor = |(id, kind): (mcadr_brep::TopoId, AnchorKind)| serde_json::json!({"id": format!("{id:?}"), "kind": kind});
            let y = point[1] + 4.0;
            let dim: DrawingAnnotation = serde_json::from_value(serde_json::json!({
                "view": view,
                "anchors": [anchor(first), anchor(second)],
                "direction": "horizontal",
                "placement": [point[0], y]
            }))
            .unwrap();
            (point, dim, y)
        };
        drawing.add_dimension(&sheet, dim).unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let screen_pos = drawing.view.canvas.screen(screen, [top_point[0] + drawing.pages()[0].sheet.origin_x_mm, top_point[1]]);
        drawing.view.roughness_tool = Some(roughness::RoughnessTool::new(sheet));
        run_drawing_events(&mut drawing, &ctx, screen, click_events(screen_pos));
        wait_for_preview(&mut drawing);
        let page = &drawing.pages()[0];
        assert_eq!(page.annotations().len(), 2, "a click on the top edge places a roughness sign");
        assert!(matches!(page.annotations()[1], DrawingAnnotation::Roughness(_)));
        assert_eq!(page.roughness_marks.len(), 1, "the placed sign is laid out on the sheet");
        let mark = &page.roughness_marks[0];
        assert!((mark.apex[1] - top_point[1]).abs() < 1.0, "apex touches the top contour: {:?} vs {top_point:?}", mark.apex);
        let moved = page.annotations()[0].placement();
        assert!(moved[1] > dim_y + 0.5, "dimension in the way is shifted away: {:?} -> {moved:?}", [top_point[0], dim_y]);
        let _ = dir;
    }

    #[test]
    fn roughness_d520_select_drag_double_click_delete_undo_and_tree() {
        let (dir, path) = make_sheet_flange_drawing("roughness-ui", false);
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let (sheet, annotation) = roughness_test_annotation(&drawing.pages()[0]);
        drawing.add_roughness(&sheet, annotation, OpenModels::default()).unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        assert_eq!(drawing.pages()[0].roughness_marks.len(), 1);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        let mark_center_screen = |drawing: &Standalone| {
            let page = &drawing.pages()[0];
            let mark = &page.roughness_marks[0];
            let center = [mark.rect[0] + mark.rect[2] * 0.5, mark.rect[1] + mark.rect[3] * 0.5];
            drawing.view.canvas.screen(screen, [center[0] + page.sheet.origin_x_mm, center[1]])
        };
        // Selection mode filters roughness separately.
        drawing.set_drawing_selection_mode(DrawingSelectionMode::Dimensions);
        let pos_dimensions = mark_center_screen(&drawing);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos_dimensions));
        assert_eq!(drawing.view.selected_dimension(), None, "Dimensions mode must not pick a roughness sign");
        for _ in 0..16 {
            run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        }
        drawing.set_drawing_selection_mode(DrawingSelectionMode::Roughness);
        let pos_roughness = mark_center_screen(&drawing);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos_roughness));
        assert_eq!(drawing.view.selected_dimension(), Some((0, 0)), "Roughness mode picks the local sign");
        drawing.set_drawing_selection_mode(DrawingSelectionMode::All);
        for _ in 0..16 {
            run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        }
        assert_eq!(drawing.view.selected_dimension(), Some((0, 0)), "roughness selection persists");
        let before = drawing.pages()[0].annotations()[0].placement();
        let start = mark_center_screen(&drawing);
        let target = start + Vec2::new(18.0, 12.0);
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![
                egui::Event::PointerMoved(start),
                egui::Event::PointerButton { pos: start, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
            ],
        );
        run_drawing_events(&mut drawing, &ctx, screen, vec![egui::Event::PointerMoved(target)]);
        assert!(drawing.view.dimension_drag.is_some(), "dragging selected roughness starts a drag");
        assert!(drawing.view.dimension_drag.as_ref().is_some_and(|drag| drag.delta != [0.0, 0.0]), "drag moves");
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![egui::Event::PointerButton { pos: target, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }],
        );
        wait_for_preview(&mut drawing);
        let DrawingAnnotation::Roughness(moved) = drawing.pages()[0].annotations()[0].clone() else { panic!("expected roughness") };
        assert_ne!(moved.placement, before, "dragging saves the manual placement");
        assert!(moved.leader, "dragging a direct sign moves it onto a leader shelf");

        // Double click opens the editor; Ctrl+Enter commits an edit.
        for _ in 0..16 {
            run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        }
        let pos = mark_center_screen(&drawing);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        assert!(drawing.view.roughness_editor_open(), "double click on a roughness sign opens its editor");
        if let Some(editor) = drawing.view.roughness_editor.as_mut() {
            editor.draft.designation.entries[0].value = "3,2".into();
        }
        run_drawing_events(&mut drawing, &ctx, screen, vec![egui::Event::ModifiersChanged(egui::Modifiers::CTRL)]);
        run_drawing_events(&mut drawing, &ctx, screen, vec![key_event(egui::Key::Enter, egui::Modifiers::CTRL)]);
        run_drawing_events(&mut drawing, &ctx, screen, vec![egui::Event::ModifiersChanged(egui::Modifiers::NONE)]);
        wait_for_preview(&mut drawing);
        assert!(!drawing.view.roughness_editor_open(), "Ctrl+Enter closes the roughness editor");
        let DrawingAnnotation::Roughness(edited) = drawing.pages()[0].annotations()[0].clone() else { panic!("expected roughness") };
        assert_eq!(edited.designation.entries[0].value, "3,2");
        assert!(drawing.pages()[0].sheet.texts.iter().any(|text| text.text == "Ra3,2"));

        // Delete removes the selected sign; Undo/Redo restore and remove it again.
        for _ in 0..16 {
            run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        }
        let pos = mark_center_screen(&drawing);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        assert_eq!(drawing.view.selected_dimension(), Some((0, 0)));
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![egui::Event::Key { key: egui::Key::Delete, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }],
        );
        wait_for_preview(&mut drawing);
        assert!(drawing.pages()[0].annotations().is_empty(), "Delete removes the roughness sign");
        drawing.undo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        assert_eq!(drawing.pages()[0].annotations().len(), 1, "Undo restores the roughness sign");
        drawing.redo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        assert!(drawing.pages()[0].annotations().is_empty(), "Redo removes it again");
        drawing.undo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);

        // Tree shows the roughness node and selects the sign.
        use egui_kittest::kittest::Queryable;
        let lang = crate::i18n::I18n::of("ru");
        let mut tree = egui_kittest::Harness::builder()
            .with_size([420.0, 700.0])
            .build_ui_state(|ui, drawing: &mut Standalone| drawing.show_tree(ui, &lang), drawing);
        tree.run();
        assert!(tree.query_by_label("Шероховатость: 1").is_some());
        let _ = dir;
    }

    #[test]
    fn overall_roughness_d520_select_drag_double_click_and_delete() {
        use mcadr_drawing::roughness::{RoughnessDesignation, RoughnessEntry, RoughnessParameter};
        use mcadr_model::drawing::dimensions::{OverallRoughness, OverallRoughnessScope};
        let (dir, path) = make_sheet_flange_drawing("roughness-overall-ui", false);
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let sheet = drawing.pages()[0].name.clone();
        let overall = OverallRoughness {
            designation: RoughnessDesignation {
                entries: vec![RoughnessEntry { parameter: RoughnessParameter::Ra, show_prefix: None, value: "6,3".into(), upper: None }],
                ..Default::default()
            },
            scope: OverallRoughnessScope::AllSurfaces,
            exception: None,
            auto_exception: false,
            placement: None,
        };
        drawing.set_overall_roughness(&sheet, Some(overall)).unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let rect = drawing.pages()[0].overall_roughness_rect.expect("overall roughness placed in the corner");
        let frame = drawing.pages()[0].sheet.frame;
        assert!(rect[0] > frame.x + frame.w * 0.6 && rect[1] > frame.y + frame.h * 0.6, "top-right corner: {rect:?}");
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        let center_screen = |drawing: &Standalone| {
            let page = &drawing.pages()[0];
            let rect = page.overall_roughness_rect.unwrap();
            let center = [rect[0] + rect[2] * 0.5, rect[1] + rect[3] * 0.5];
            drawing.view.canvas.screen(screen, [center[0] + page.sheet.origin_x_mm, center[1]])
        };
        let pos = center_screen(&drawing);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        assert_eq!(drawing.view.selected_overall_roughness(), Some(0), "clicking the corner sign selects the overall roughness");
        let before = drawing.pages()[0].overall_roughness_placement;
        let target = pos + Vec2::new(-24.0, 18.0);
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
            ],
        );
        run_drawing_events(&mut drawing, &ctx, screen, vec![egui::Event::PointerMoved(target)]);
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![egui::Event::PointerButton { pos: target, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }],
        );
        wait_for_preview(&mut drawing);
        let page = &drawing.pages()[0];
        assert!(page.overall_roughness.as_ref().and_then(|o| o.placement).is_some(), "drag saves manual placement");
        assert_ne!(page.overall_roughness_placement, before, "overall roughness moves on drag");
        // Double click opens the overall editor.
        for _ in 0..16 {
            run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        }
        let pos = center_screen(&drawing);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        assert!(drawing.view.overall_roughness_editor_open(), "double click opens overall roughness editor");
        run_drawing_events(&mut drawing, &ctx, screen, vec![key_event(egui::Key::Escape, egui::Modifiers::NONE)]);
        assert!(!drawing.view.overall_roughness_editor_open());
        // Delete clears the overall sign with Undo/Redo.
        for _ in 0..16 {
            run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        }
        let pos = center_screen(&drawing);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(pos));
        assert_eq!(drawing.view.selected_overall_roughness(), Some(0));
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![egui::Event::Key { key: egui::Key::Delete, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }],
        );
        wait_for_preview(&mut drawing);
        assert!(drawing.pages()[0].overall_roughness.is_none(), "Delete clears the overall roughness");
        drawing.undo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        assert!(drawing.pages()[0].overall_roughness.is_some(), "Undo restores the overall roughness");
        drawing.redo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        assert!(drawing.pages()[0].overall_roughness.is_none(), "Redo clears it again");
        let _ = dir;
    }
    fn tolerance_editor_harness(drawing: Standalone) -> egui_kittest::Harness<'static, Standalone> {
        let lang = crate::i18n::I18n::of("en");
        egui_kittest::Harness::builder().with_size([1100.0, 900.0]).build_ui_state(
            move |ui, drawing: &mut Standalone| {
                drawing.show(ui, &BTreeMap::new(), &lang, OpenModels::default);
            },
            drawing,
        )
    }

    fn open_tolerance_dimension_editor(drawing: &mut Standalone) {
        let page = &drawing.pages()[0];
        let original = page.annotations()[0].clone();
        let nominal = page.dimension_label(0).map(|mark| mark.text.clone()).unwrap_or_else(|| "50".into());
        drawing.view.dimension_editor = Some(leaders::DimensionEditor::open(page, 0, 0, original, nominal));
    }

    fn send_keys(h: &mut egui_kittest::Harness<'_, Standalone>, events: Vec<egui::Event>) {
        h.input_mut().events.extend(events);
        h.run();
    }

    #[test]
    fn dimension_tolerance_editor_fields_fits_preview_and_undo_redo() {
        use egui_kittest::kittest::Queryable;
        use mcadr_drawing::tolerance::DimensionTolerance;
        let (dir, path) = make_sheet_flange_drawing("dimension-tolerance-editor", false);
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        add_test_horizontal_dimension(&mut drawing);
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        open_tolerance_dimension_editor(&mut drawing);
        let mut h = tolerance_editor_harness(drawing);
        h.run();
        assert!(h.state().view.dimension_editor_open());
        assert!(h.query_by_label("Tolerance & fit").is_some(), "tolerance section heading missing: {:?}", harness_texts(&h));
        // Switch to a tolerance field and enable numbers in brackets.
        h.get_all_by_role(egui::accesskit::Role::ComboBox).nth(3).expect("tolerance mode combo").click();
        h.run();
        h.get_by_label("Tolerance field").click();
        h.run();
        assert!(h.query_by_label("Field").is_some());
        h.get_by_label("Numbers in brackets").click();
        h.run();
        send_keys(&mut h, vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)]);
        harness_wait_ready(&mut h);
        h.run();
        let stored = h.state().pages()[0].annotations()[0].tolerance().cloned().expect("field tolerance stored");
        assert!(matches!(stored, DimensionTolerance::Field { ref field, show_numeric_in_parens: true, .. } if field == "H7"), "{stored:?}");
        assert!(harness_texts(&h).iter().any(|text| text.contains("H7")), "{:?}", harness_texts(&h));
        h.state_mut().undo().unwrap();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert!(h.state().pages()[0].annotations()[0].tolerance().is_none(), "Undo removes the tolerance");
        h.state_mut().redo().unwrap();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert_eq!(h.state().pages()[0].annotations()[0].tolerance(), Some(&stored), "Redo restores the tolerance");

        // Reopen and pick an assembly fit; the fit character and clearance/interference are shown live.
        let mut drawing = h.into_state();
        drawing.view.dimension_editor = None;
        open_tolerance_dimension_editor(&mut drawing);
        let mut h = tolerance_editor_harness(drawing);
        h.run();
        h.get_all_by_role(egui::accesskit::Role::ComboBox).nth(3).expect("tolerance mode combo").click();
        h.run();
        h.get_by_label("Fit in assembly").click();
        h.run();
        let texts = harness_texts(&h);
        assert!(texts.iter().any(|text| text.contains("Fit character") || text.contains("Enter hole and shaft fields")), "{texts:?}");
        // Type a clearance-fit shaft field d11.
        let shaft = h
            .get_all_by_role(egui::accesskit::Role::TextInput)
            .find(|node| node.value().as_deref() == Some("h6"))
            .expect("shaft field h6 text input");
        shaft.click();
        h.run();
        send_keys(&mut h, vec![key_event(egui::Key::A, egui::Modifiers::COMMAND | egui::Modifiers::CTRL), egui::Event::Text("d11".into())]);
        let texts = harness_texts(&h);
        assert!(texts.iter().any(|text| text.contains("Clearance fit")), "clearance fit preview missing: {texts:?}");
        assert!(texts.iter().any(|text| text.contains("S min") && text.contains("S max")), "clearance limits missing: {texts:?}");
        // Type an interference-fit shaft field s6.
        let shaft = h
            .get_all_by_role(egui::accesskit::Role::TextInput)
            .find(|node| node.value().as_deref() == Some("d11"))
            .expect("shaft field d11 text input");
        shaft.click();
        h.run();
        send_keys(&mut h, vec![key_event(egui::Key::A, egui::Modifiers::COMMAND | egui::Modifiers::CTRL), egui::Event::Text("s6".into())]);
        let texts = harness_texts(&h);
        assert!(texts.iter().any(|text| text.contains("Interference fit")), "interference fit preview missing: {texts:?}");
        send_keys(&mut h, vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)]);
        harness_wait_ready(&mut h);
        h.run();
        let stored = h.state().pages()[0].annotations()[0].tolerance().cloned().expect("fit tolerance stored");
        assert!(
            matches!(stored, DimensionTolerance::Fit { ref hole, ref shaft, .. } if hole.field.as_deref() == Some("H7") && shaft.field.as_deref() == Some("s6")),
            "{stored:?}"
        );
        h.state_mut().undo().unwrap();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        let restored = h.state().pages()[0].annotations()[0].tolerance().cloned().expect("Undo restores the previous field tolerance");
        assert!(matches!(restored, DimensionTolerance::Field { ref field, .. } if field == "H7"), "{restored:?}");
        let _ = dir;
    }

    #[test]
    fn general_tolerance_editor_syncs_tt_and_undo_redo() {
        use egui_kittest::kittest::Queryable;
        use mcadr_drawing::tolerance::{GeneralTolerance, GeneralToleranceClass};
        let (dir, path) = make_sheet_flange_drawing("general-tolerance-editor", false);
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        add_test_horizontal_dimension(&mut drawing);
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let lang = crate::i18n::I18n::of("en");
        let mut h = egui_kittest::Harness::builder().with_size([1360.0, 900.0]).build_ui_state(
            move |ui, drawing: &mut Standalone| {
                let total = ui.available_size();
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(egui::vec2(340.0, total.y.max(1.0)), egui::Layout::top_down(egui::Align::Min), |ui| {
                        drawing.decoration_section(ui, &lang, OpenModels::default);
                    });
                    ui.allocate_ui_with_layout(
                        egui::vec2((total.x - 340.0).max(1.0), total.y.max(1.0)),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            drawing.show(ui, &BTreeMap::new(), &lang, OpenModels::default);
                        },
                    );
                });
            },
            drawing,
        );
        h.run();
        h.get_by_label("General tolerance").click();
        h.run();
        assert!(h.state().view.general_tolerance_editor_open(), "general tolerance editor opens");
        assert!(h.query_by_label_contains("General tolerance record").is_some());
        // Select GOST 30893.1 class mode and apply.
        h.get_all_by_role(egui::accesskit::Role::ComboBox).next().expect("general tolerance mode combo").click();
        h.run();
        h.get_by_label("Accuracy class GOST 30893.1 (f/m/c/v)").click();
        h.run();
        h.get_by_label("Apply").click();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert!(!h.state().view.general_tolerance_editor_open());
        let stored = h.state().pages()[0].general_tolerance.clone().expect("general tolerance saved");
        assert!(matches!(stored, GeneralTolerance::ByClass { class: GeneralToleranceClass::Medium, .. }), "{stored:?}");
        let metadata = &h.state().doc().unwrap().sheets()[0]["metadata"];
        let tt = metadata["drawing.technical_requirements"].to_string();
        assert!(tt.contains("Общие допуски по ГОСТ 30893.1 — m"), "TT record missing: {tt}");
        h.state_mut().undo().unwrap();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert!(h.state().pages()[0].general_tolerance.is_none(), "Undo clears general tolerance");
        let metadata = &h.state().doc().unwrap().sheets()[0]["metadata"];
        assert!(!metadata.get("drawing.technical_requirements").is_some_and(|v| v.to_string().contains("Общие допуски")), "Undo removes TT record");
        h.state_mut().redo().unwrap();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert!(h.state().pages()[0].general_tolerance.is_some(), "Redo restores general tolerance");
        // The tree row selects the general record and double click opens its editor.
        let drawing = h.into_state();
        let tree_lang = crate::i18n::I18n::of("en");
        let row_label = format!(
            "{}: {}",
            tree_lang.t("drawing-general-tolerance-row", "General tolerance"),
            drawing.pages()[0].general_tolerance.as_ref().unwrap().record_text()
        );
        let mut tree = egui_kittest::Harness::builder()
            .with_size([420.0, 700.0])
            .build_ui_state(move |ui, drawing: &mut Standalone| drawing.show_tree(ui, &tree_lang), drawing);
        tree.run();
        tree.get_by_label(&row_label).click();
        tree.run();
        assert_eq!(tree.state().view.selected_tolerance_item(), Some(ToleranceSelection::General { page: 0 }));
        let row_rect = tree.get_by_label(&row_label).rect();
        harness_double_click(&mut tree, row_rect.center());
        tree.run();
        assert!(tree.state().view.general_tolerance_editor_open(), "double click on the tree row opens the general tolerance editor");
        let drawing = tree.into_state();
        let mut h = tolerance_editor_harness(drawing);
        h.run();
        h.get_by_label("Clear").click();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert!(h.state().pages()[0].general_tolerance.is_none(), "Clear removes general tolerance");
        let _ = dir;
    }

    fn tolerance_table_fixture(name: &str) -> (PathBuf, PathBuf) {
        let (dir, path) = make_sheet_flange_drawing(name, false);
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path.clone(), ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        add_test_horizontal_dimension(&mut drawing);
        drawing
            .session_edit(|session| {
                session.set_dimension_tolerance(
                    0,
                    0,
                    Some(mcadr_drawing::tolerance::DimensionTolerance::Field {
                        field: "H7".into(),
                        show_numeric_in_parens: false,
                        letter_nominal: false,
                        upper_mm: None,
                        lower_mm: None,
                        ledge: false,
                        dependent_mmc: false,
                    }),
                )
            })
            .unwrap();
        drawing.set_sheet_tolerance_table(0, Some(mcadr_model::drawing::ToleranceTableConfig::default()), ctx, OpenModels::default());
        wait_for_preview(&mut drawing);
        drawing.session.as_mut().expect("session").save().expect("save tolerance table fixture");
        (dir, path)
    }

    fn tolerance_table_screen_center(drawing: &Standalone, screen: Rect) -> Pos2 {
        let page = &drawing.pages()[0];
        let [x, y, w, h] = page.tolerance_table_rect.expect("tolerance table rect");
        let point = |[x, y]: [f64; 2]| drawing.view.canvas.screen(screen, [x + page.sheet.origin_x_mm, y]);
        point([x + w * 0.5, y + h * 0.5])
    }

    #[test]
    fn tolerance_table_tree_selection_drag_and_delete_with_undo_redo() {
        use egui_kittest::kittest::{NodeT, Queryable};
        let (dir, path) = tolerance_table_fixture("tolerance-table-d520");
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        assert!(drawing.pages()[0].tolerance_table_shown, "table 2 is shown");
        let before = drawing.pages()[0].tolerance_table_rect.expect("tolerance table rect");
        let center = tolerance_table_screen_center(&drawing, screen);

        // Sheet click selects table 2 and the tree row; highlight frames the table.
        run_drawing_events(&mut drawing, &ctx, screen, click_events(center));
        assert_eq!(drawing.view.selected_table, Some((0, TABLE_INDEX_TOLERANCE)));
        let lang = crate::i18n::I18n::of("en");
        let table_label = lang.t("drawing-tolerance-table", "Limit deviations table (table 2)");
        let mut h = bend_tree_canvas_harness(drawing, crate::i18n::I18n::of("en"));
        h.run();
        assert_eq!(
            h.get_by_label(table_label).accesskit_node().toggled(),
            Some(egui::accesskit::Toggled::True),
            "sheet selection highlights the table 2 tree row"
        );
        h.state_mut().clear_selection();
        h.run();
        assert_eq!(h.get_by_label(table_label).accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
        h.get_by_label(table_label).click();
        h.run();
        assert_eq!(h.state().view.selected_table, Some((0, TABLE_INDEX_TOLERANCE)), "tree click selects table 2");
        let row_rect = h.get_by_label(table_label).rect();
        harness_double_click(&mut h, row_rect.center());
        h.run();
        assert!(h.state().view.tolerance_table_editor_open(), "double click on the tree row opens the table editor");
        assert!(h.query_by_label("Limit deviations table (GOST 2.307, table 2)").is_some());
        h.get_by_label("Close").click();
        h.run();
        assert!(!h.state().view.tolerance_table_editor_open());

        // Drag the selected table and check origin + Undo/Redo.
        let mut drawing = h.into_state();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        idle_frames(&mut drawing, &ctx, screen);
        let from = tolerance_table_screen_center(&drawing, screen);
        let to = from + Vec2::new(-70.0, -45.0);
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![
                egui::Event::PointerMoved(from),
                egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
            ],
        );
        run_drawing_events(&mut drawing, &ctx, screen, vec![egui::Event::PointerMoved(to)]);
        assert!(drawing.view.table_drag.as_ref().is_some_and(|drag| drag.kind == TableDragKind::Tolerance), "selected table 2 drags");
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }],
        );
        wait_for_preview(&mut drawing);
        let after = drawing.pages()[0].tolerance_table_rect.expect("moved table 2 rect");
        assert!((after[0] - before[0]).abs() > 1.0 || (after[1] - before[1]).abs() > 1.0, "table 2 moved: {before:?} -> {after:?}");
        let origin = &drawing.doc().unwrap().sheets()[0]["metadata"]["drawing.tolerance_table_origin"];
        assert_eq!(origin.as_array().map(Vec::len), Some(2), "tolerance table origin stored: {origin}");
        drawing.undo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let undone = drawing.pages()[0].tolerance_table_rect.expect("undone table 2 rect");
        assert!((undone[0] - before[0]).abs() < 1e-6 && (undone[1] - before[1]).abs() < 1e-6, "Undo restores table 2 position");
        drawing.redo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let redone = drawing.pages()[0].tolerance_table_rect.expect("redone table 2 rect");
        assert!((redone[0] - after[0]).abs() < 1e-6 && (redone[1] - after[1]).abs() < 1e-6, "Redo restores table 2 position");

        // Delete table 2 with Del and restore with Undo/Redo.
        idle_frames(&mut drawing, &ctx, screen);
        let center = tolerance_table_screen_center(&drawing, screen);
        run_drawing_events(&mut drawing, &ctx, screen, click_events(center));
        assert_eq!(drawing.view.selected_table, Some((0, TABLE_INDEX_TOLERANCE)));
        run_drawing_events(
            &mut drawing,
            &ctx,
            screen,
            vec![egui::Event::Key { key: egui::Key::Delete, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }],
        );
        wait_for_preview(&mut drawing);
        assert!(!drawing.pages()[0].tolerance_table_shown, "Del removes table 2");
        assert!(drawing.doc().unwrap().sheets()[0]["metadata"].get("drawing.tolerance_table").is_none());
        assert_eq!(drawing.view.selected_table, None);
        drawing.undo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        assert!(drawing.pages()[0].tolerance_table_shown, "Undo restores table 2");
        drawing.redo().unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        assert!(!drawing.pages()[0].tolerance_table_shown, "Redo removes table 2 again");

        // The decoration panel action adds and removes table 2.
        let table_label = "Limit deviations table (table 2)";
        let mut panel = egui_kittest::Harness::builder().with_size([520.0, 900.0]).build_ui_state(
            move |ui, drawing: &mut Standalone| drawing.decoration_section(ui, &crate::i18n::I18n::of("en"), OpenModels::default),
            drawing,
        );
        panel.run();
        panel.get_by_label(table_label).click();
        panel.run();
        harness_wait_ready(&mut panel);
        panel.run();
        assert!(panel.state().pages()[0].tolerance_table_shown, "panel action adds table 2");
        panel.get_by_label(table_label).click();
        panel.run();
        harness_wait_ready(&mut panel);
        panel.run();
        assert!(!panel.state().pages()[0].tolerance_table_shown, "panel action removes table 2");
        let _ = dir;
    }

    #[test]
    fn tolerance_zone_and_note_tree_selection_and_delete_undo_redo() {
        use egui_kittest::kittest::{NodeT, Queryable};
        use mcadr_model::drawing::{ToleranceNote, ToleranceZoneBoundary};
        let (dir, path) = make_sheet_flange_drawing("tolerance-zone-note", false);
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        let sheet = drawing.doc().unwrap().sheets()[0]["name"].as_str().unwrap().to_owned();
        let view = drawing.pages()[0].views[0].key();
        drawing
            .set_tolerance_zone_boundaries(
                &sheet,
                vec![ToleranceZoneBoundary { view, points: vec![[100.0, 140.0], [100.0, 170.0]], tolerance: None, note: None }],
            )
            .unwrap();
        drawing.set_tolerance_notes(&sheet, vec![ToleranceNote::scatter("Разность размеров 0,1 мм.")]).unwrap();
        drawing.start_render(ctx.clone(), OpenModels::default());
        wait_for_preview(&mut drawing);
        assert_eq!(drawing.pages()[0].tolerance_zone_boundaries.len(), 1);
        assert_eq!(drawing.pages()[0].tolerance_notes.len(), 1);
        assert!(drawing.pages()[0].general_tolerance_rect.is_none());
        assert!(drawing.pages()[0].tolerance_note_rects.contains_key(&0), "note rect computed for D520 highlight");

        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0));
        run_drawing_events(&mut drawing, &ctx, screen, vec![]);
        let note_pos = {
            let page = &drawing.pages()[0];
            let rect = page.tolerance_note_rects[&0];
            drawing.view.canvas.screen(screen, [rect[0] + rect[2] * 0.5 + page.sheet.origin_x_mm, rect[1] + rect[3] * 0.5])
        };
        run_drawing_events(&mut drawing, &ctx, screen, click_events(note_pos));
        assert_eq!(
            drawing.view.selected_tolerance_item(),
            Some(ToleranceSelection::Note { page: 0, index: 0 }),
            "clicking the tolerance note on the sheet selects it"
        );
        let lang = crate::i18n::I18n::of("en");
        let zone_row = lang.f("drawing-tolerance-zone-row", "Zone boundary { $n }", &[("n", "1")]);
        let note_row = lang.f("drawing-tolerance-note-row", "Tolerance note: { $text }", &[("text", "Разность размеров 0,1 мм.")]);
        let mut h = bend_tree_canvas_harness(drawing, crate::i18n::I18n::of("en"));
        h.run();
        h.get_by_label(&zone_row).click();
        h.run();
        assert_eq!(h.state().view.selected_tolerance_item(), Some(ToleranceSelection::Zone { page: 0, index: 0 }));
        assert_eq!(h.get_by_label(&zone_row).accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
        // Selecting the note replaces the zone selection and highlights it in the tree.
        h.get_by_label(&note_row).click();
        h.run();
        assert_eq!(h.state().view.selected_tolerance_item(), Some(ToleranceSelection::Note { page: 0, index: 0 }));
        assert_eq!(h.get_by_label(&note_row).accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
        assert_eq!(h.get_by_label(&zone_row).accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
        let note_rect = h.state().pages()[0].tolerance_note_rects[&0];
        assert!(note_rect[2] > 1.0 && note_rect[3] > 1.0);
        // Del removes the selected note, Undo restores it.
        h.input_mut().events.push(egui::Event::Key {
            key: egui::Key::Delete,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert!(h.state().pages()[0].tolerance_notes.is_empty(), "Del removes the tolerance note");
        assert_eq!(h.state().view.selected_tolerance_item(), None);
        h.state_mut().undo().unwrap();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert_eq!(h.state().pages()[0].tolerance_notes.len(), 1, "Undo restores the tolerance note");
        // Select the zone again and remove it with Del/Undo/Redo.
        h.get_by_label(&zone_row).click();
        h.run();
        assert_eq!(h.state().view.selected_tolerance_item(), Some(ToleranceSelection::Zone { page: 0, index: 0 }));
        h.input_mut().events.push(egui::Event::Key {
            key: egui::Key::Delete,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert!(h.state().pages()[0].tolerance_zone_boundaries.is_empty(), "Del removes the zone boundary");
        h.state_mut().undo().unwrap();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert_eq!(h.state().pages()[0].tolerance_zone_boundaries.len(), 1, "Undo restores the zone boundary");
        h.state_mut().redo().unwrap();
        h.run();
        harness_wait_ready(&mut h);
        h.run();
        assert!(h.state().pages()[0].tolerance_zone_boundaries.is_empty(), "Redo removes the zone boundary again");
        let _ = dir;
    }
}
