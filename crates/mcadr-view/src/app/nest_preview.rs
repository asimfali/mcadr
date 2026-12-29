//! Interactive 2D DXF nesting preview and manual layout editor embedded inside the Flat pattern pane.

use std::collections::BTreeMap;
use std::f64::consts::TAU;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};

use mcadr_math::Vec2;
use mcadr_nest::{
    CutLayout, FillMode, MultiSheet, NEST_LAYOUT_VERSION, NestProfile, NestReport, NestResult, PartBlank, PlacedBlank, PlacedPart, Pose,
    RotationMode, SavedNestGroup, SavedNestLayout, SheetNest, clear_part_bridges, find_bridge_at, find_free_position, hit_test_part,
    load_nest_layout, mirror_part_in_place, nest_report, recompute_sheet_edit, remove_bridge_from_sheet, remove_part_from_sheet,
    rotate_part_in_place, save_nest_layout, sheet_cut_layout, sheet_overlaps, snap_drag_offset, try_add_manual_bridge, write_nest_dxf,
};
use mcadr_ops::FlatPiece;
use serde::Serialize;

use crate::canvas::Canvas;
use crate::i18n::I18n;
use crate::settings::NestSettings;

struct NestPalette {
    canvas_bg: egui::Color32,
    sheet_fill: egui::Color32,
    sheet_border: egui::Color32,
    margin: egui::Color32,
    cut: egui::Color32,
    common_cut: egui::Color32,
    inner: egui::Color32,
    bend: egui::Color32,
    bridge: egui::Color32,
    hover_fill: egui::Color32,
    select_fill: egui::Color32,
    select_stroke: egui::Color32,
    overlap_fill: egui::Color32,
    overlap_stroke: egui::Color32,
    overlay_bg: egui::Color32,
    label: egui::Color32,
}

impl NestPalette {
    fn for_dark(dark: bool) -> Self {
        if dark {
            Self {
                canvas_bg: egui::Color32::from_rgb(16, 18, 22),
                sheet_fill: egui::Color32::from_rgb(30, 34, 42),
                sheet_border: egui::Color32::from_rgb(102, 110, 124),
                margin: egui::Color32::from_rgb(92, 98, 112),
                cut: egui::Color32::from_rgb(222, 228, 236),
                common_cut: egui::Color32::from_rgb(248, 96, 86),
                inner: egui::Color32::from_rgb(66, 205, 160),
                bend: egui::Color32::from_rgb(112, 166, 252),
                bridge: egui::Color32::from_rgb(250, 180, 50),
                hover_fill: egui::Color32::from_rgba_premultiplied(80, 150, 245, 36),
                select_fill: egui::Color32::from_rgba_premultiplied(70, 140, 255, 54),
                select_stroke: egui::Color32::from_rgb(110, 175, 255),
                overlap_fill: egui::Color32::from_rgba_premultiplied(240, 75, 65, 68),
                overlap_stroke: egui::Color32::from_rgb(255, 100, 92),
                overlay_bg: egui::Color32::from_rgba_premultiplied(32, 36, 44, 235),
                label: egui::Color32::from_rgb(206, 212, 224),
            }
        } else {
            Self {
                canvas_bg: crate::flat::PAPER,
                sheet_fill: egui::Color32::WHITE,
                sheet_border: egui::Color32::from_rgb(120, 125, 132),
                margin: egui::Color32::from_rgb(165, 170, 178),
                cut: egui::Color32::from_rgb(24, 26, 30),
                common_cut: egui::Color32::from_rgb(215, 45, 35),
                inner: egui::Color32::from_rgb(20, 130, 95),
                bend: egui::Color32::from_rgb(50, 105, 200),
                bridge: egui::Color32::from_rgb(225, 145, 0),
                hover_fill: egui::Color32::from_rgba_premultiplied(40, 120, 220, 28),
                select_fill: egui::Color32::from_rgba_premultiplied(35, 110, 235, 45),
                select_stroke: egui::Color32::from_rgb(25, 95, 225),
                overlap_fill: egui::Color32::from_rgba_premultiplied(220, 40, 35, 55),
                overlap_stroke: egui::Color32::from_rgb(210, 30, 25),
                overlay_bg: egui::Color32::from_rgba_premultiplied(250, 250, 252, 230),
                label: egui::Color32::from_rgb(55, 60, 70),
            }
        }
    }
}
const MAX_UNDO: usize = 64;

#[derive(Clone, Debug)]
pub(crate) struct NestPreviewGroup {
    pub material: String,
    pub thickness: f64,
    pub parts: Vec<PartBlank>,
    pub result: NestResult,
    pub report: NestReport,
    pub layouts: Vec<CutLayout>,
}

pub(crate) type NestPreviewReply = Sender<Result<Vec<NestPreviewGroup>, String>>;

#[derive(Debug)]
pub(crate) struct NestPreviewJob {
    pub profile: Box<NestProfile>,
    pub counts: BTreeMap<String, u32>,
    pub external_parts: Option<Vec<PartBlank>>,
    pub reply: NestPreviewReply,
}

#[derive(Default)]
pub(super) struct NestPreviewActions {
    pub compute: Option<NestPreviewJob>,
    pub open_settings: bool,
}

#[derive(Serialize)]
struct ExportGroupReport<'a> {
    material: &'a str,
    thickness: f64,
    #[serde(flatten)]
    report: &'a NestReport,
}

struct CachedPartBox {
    index: usize,
    id: String,
    angle_deg: f64,
    mirror: bool,
    lo: Vec2,
    hi: Vec2,
}

struct SheetRenderCache {
    key: (u64, usize, usize),
    parts: Vec<CachedPartBox>,
    part_outlines: Vec<Vec<Vec<[f64; 2]>>>,
    part_outer_cuts: Vec<Vec<Vec<[f64; 2]>>>,
    part_inner_cuts: Vec<Vec<Vec<[f64; 2]>>>,
    part_bends: Vec<Vec<Vec<[f64; 2]>>>,
}

impl SheetRenderCache {
    fn build(key: (u64, usize, usize), group: &NestPreviewGroup, sheet_index: usize) -> Option<Self> {
        let sheet = group.result.sheets.get(sheet_index)?;
        let layout = group.layouts.get(sheet_index)?;

        let n = sheet.parts.len();
        let mut parts = Vec::with_capacity(n);
        let mut part_outlines = Vec::with_capacity(n);
        let mut part_bends = Vec::with_capacity(n);
        for (index, placed) in sheet.parts.iter().enumerate() {
            let Some(blank) = group.parts.get(placed.part) else {
                part_outlines.push(Vec::new());
                part_bends.push(Vec::new());
                continue;
            };
            let placed_blank = PlacedBlank { blank, pose: placed.pose };
            if let Ok([lo, hi]) = placed_blank.bounds() {
                parts.push(CachedPartBox { index, id: blank.id.clone(), angle_deg: placed.pose.angle_deg, mirror: placed.pose.mirror, lo, hi });
            }
            let mut outline = Vec::new();
            for curve in placed_blank.outer() {
                let pts = piece_points_world(&curve);
                if pts.len() >= 2 {
                    outline.push(pts);
                }
            }
            part_outlines.push(outline);
            let mut bends = Vec::new();
            for bend in placed_blank.bends() {
                let pts = piece_points_world(&bend.curve);
                if pts.len() >= 2 {
                    bends.push(pts);
                }
            }
            part_bends.push(bends);
        }

        let mut part_inner_cuts = Vec::with_capacity(layout.parts.len());
        let mut part_outer_cuts = Vec::with_capacity(layout.parts.len());
        for part_cuts in &layout.parts {
            let mut inner = Vec::new();
            for curve in &part_cuts.inner {
                let pts = piece_points_world(curve);
                if pts.len() >= 2 {
                    inner.push(pts);
                }
            }
            part_inner_cuts.push(inner);

            let mut outer = Vec::new();
            for curve in &part_cuts.outer {
                let pts = piece_points_world(curve);
                if pts.len() >= 2 {
                    outer.push(pts);
                }
            }
            part_outer_cuts.push(outer);
        }

        Some(Self { key, parts, part_outlines, part_outer_cuts, part_inner_cuts, part_bends })
    }
}

#[derive(Clone)]
struct EditSnapshot {
    group_index: usize,
    sheet_index: usize,
    result: NestResult,
}

struct DragState {
    part_index: usize,
    start_world: Vec2,
    last_world: Vec2,
    initial_offset: Vec2,
    snapshot_before: EditSnapshot,
    moved: bool,
}

type CamDryRunCache = ((usize, usize, u64), Result<mcadr_cam::DryRunTrace, String>);

#[derive(Default)]
pub(super) struct NestPreview {
    canvas: Canvas,
    fitted_key: Option<(usize, usize, u64)>,
    profile_name: String,
    counts: BTreeMap<String, u32>,
    group_index: usize,
    sheet_index: usize,
    pending: Option<Receiver<Result<Vec<NestPreviewGroup>, String>>>,
    in_flight_profile: Option<NestProfile>,
    computed: Option<Result<Vec<NestPreviewGroup>, String>>,
    auto_results: Vec<NestResult>,
    computed_profile: Option<NestProfile>,
    computed_profile_hash: u64,
    compute_gen: u64,
    render_cache: Option<SheetRenderCache>,
    scratch_pts: Vec<egui::Pos2>,
    want_compute: bool,
    auto_triggered: bool,
    dxf_folder: Option<(PathBuf, Vec<PartBlank>, Vec<String>)>,
    saved_layout_path: Option<PathBuf>,
    load_error: Option<String>,
    export_status: Option<Result<PathBuf, String>>,
    open_error: Option<String>,
    #[cfg(test)]
    last_canvas_rect: Option<egui::Rect>,
    // Stage 2: interactive editing state.
    selected_part: Option<usize>,
    drag: Option<DragState>,
    bridge_mode: bool,
    overlaps: Vec<usize>,
    edit_notice: Option<String>,
    undo_stack: Vec<EditSnapshot>,
    redo_stack: Vec<EditSnapshot>,
    // CAM Stage 2: visual Dry Run overlay.
    cam_dry_run: bool,
    cam_dry_run_cache: Option<CamDryRunCache>,
}

impl NestPreview {
    /// Marks that nesting should be recomputed on the next frame if no run is currently pending.
    pub(super) fn trigger_compute(&mut self) {
        if self.pending.is_none() && self.saved_layout_path.is_none() {
            self.want_compute = true;
        }
    }

    /// Whether a part is selected or a layout is loaded for interactive editing.
    pub(super) fn has_selection(&self) -> bool {
        self.selected_part.is_some() || self.bridge_mode
    }

    #[cfg(test)]
    pub(super) fn debug_part_screen_center(&self, part_idx: usize) -> Option<egui::Pos2> {
        let rect = self.last_canvas_rect?;
        let cache = self.render_cache.as_ref()?;
        let part = cache.parts.iter().find(|p| p.index == part_idx)?;
        let c = [0.5 * (part.lo.x + part.hi.x), 0.5 * (part.lo.y + part.hi.y)];
        Some(self.canvas.screen(rect, c))
    }

    #[cfg(test)]
    pub(super) fn debug_part_pose(&self, part_idx: usize) -> Option<Pose> {
        let Ok(groups) = self.computed.as_ref()? else { return None };
        Some(groups.get(self.group_index)?.result.sheets.get(self.sheet_index)?.parts.get(part_idx)?.pose)
    }

    #[cfg(test)]
    pub(super) fn debug_selected(&self) -> Option<usize> {
        self.selected_part
    }

    #[cfg(test)]
    pub(super) fn debug_dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        i18n: &I18n,
        nesting: &NestSettings,
        flat_names: &[String],
        doc_path: Option<&Path>,
    ) -> NestPreviewActions {
        let mut actions = NestPreviewActions::default();

        // Sync selected profile with available settings.
        if self.profile_name.is_empty() || !nesting.profiles.contains_key(&self.profile_name) {
            self.profile_name = nesting.active.clone();
        }
        let selected_profile = nesting.profiles.get(&self.profile_name).cloned().unwrap_or_else(|| nesting.active_profile());

        // Active part names come from an imported DXF folder, a loaded layout, or the open 3D model.
        let active_names: Vec<String> = if let Some((_, parts, _)) = &self.dxf_folder {
            parts.iter().map(|p| p.id.clone()).collect()
        } else if self.saved_layout_path.is_some()
            && let Some(Ok(groups)) = &self.computed
        {
            groups.get(self.group_index).map(|g| g.parts.iter().map(|p| p.id.clone()).collect()).unwrap_or_default()
        } else {
            flat_names.to_vec()
        };

        // Sync part counts with the active parts list (only when not viewing a loaded saved layout).
        if self.saved_layout_path.is_none() {
            let mut counts_changed = false;
            let before_len = self.counts.len();
            self.counts.retain(|name, _| active_names.iter().any(|n| n == name));
            if self.counts.len() != before_len {
                counts_changed = true;
            }
            for name in &active_names {
                if let std::collections::btree_map::Entry::Vacant(entry) = self.counts.entry(name.clone()) {
                    entry.insert(1);
                    counts_changed = true;
                }
            }
            if counts_changed && self.auto_triggered && !active_names.is_empty() {
                self.want_compute = true;
            }
        }

        // Poll background nesting computation.
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(res) => {
                    let profile = self.in_flight_profile.take();
                    if let Ok(groups) = &res {
                        self.auto_results = groups.iter().map(|g| g.result.clone()).collect();
                        self.compute_gen = self.compute_gen.wrapping_add(1);
                        self.computed_profile_hash = profile.as_ref().map_or(0, profile_hash);
                        self.computed_profile = profile;
                        self.saved_layout_path = None;
                        self.group_index = 0;
                        self.sheet_index = 0;
                        self.fitted_key = None;
                        self.render_cache = None;
                        self.export_status = None;
                        self.selected_part = None;
                        self.drag = None;
                        self.overlaps.clear();
                        self.edit_notice = None;
                        self.undo_stack.clear();
                        self.redo_stack.clear();
                    }
                    self.computed = Some(res);
                    self.pending = None;
                    if let Some(Ok(groups)) = &self.computed
                        && let Some(group) = groups.get(self.group_index)
                        && let Some(sheet) = group.result.sheets.get(self.sheet_index)
                    {
                        let prof = self.computed_profile.as_ref().unwrap_or(&selected_profile);
                        self.overlaps = sheet_overlaps(sheet, &group.parts, prof);
                    }
                }
                Err(TryRecvError::Disconnected) => {
                    self.in_flight_profile = None;
                    self.computed = Some(Err("nesting worker disconnected".into()));
                    self.pending = None;
                }
                Err(TryRecvError::Empty) => {}
            }
        }

        let mut pick_dxf_folder = false;
        let mut open_layout_file = false;
        let mut save_layout_file = false;
        let mut switch_to_model = false;

        if active_names.is_empty() && !matches!(&self.computed, Some(Ok(groups)) if !groups.is_empty()) {
            ui.vertical_centered(|ui| {
                ui.add_space(24.0);
                ui.label(i18n.t("nest-preview-no-parts", "No sheet-metal flat patterns to nest."));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button(i18n.t("nest-preview-load-folder", "DXF folder…")).clicked() {
                        pick_dxf_folder = true;
                    }
                    if ui.button(i18n.t("nest-preview-open-layout", "Open…")).clicked() {
                        open_layout_file = true;
                    }
                });
                if let Some(err) = &self.load_error {
                    ui.add_space(6.0);
                    ui.colored_label(ui.visuals().error_fg_color, err);
                }
            });
            if pick_dxf_folder {
                self.pick_and_load_dxf_folder(&selected_profile, doc_path);
            }
            if open_layout_file {
                self.pick_and_open_layout(doc_path);
            }
            return actions;
        }

        // Auto-trigger once when first shown with available parts.
        if !self.auto_triggered && self.computed.is_none() && self.pending.is_none() && self.saved_layout_path.is_none() {
            self.auto_triggered = true;
            self.want_compute = true;
        }

        // Deferred edit actions triggered from toolbar, inspector, or keyboard.
        let mut do_undo = false;
        let mut do_redo = false;
        let mut do_reset = false;
        let mut do_add_part: Option<usize> = None;
        let mut do_rotate_delta: Option<f64> = None;
        let mut do_mirror = false;
        let mut do_duplicate = false;
        let mut do_delete = false;
        let mut do_move_sheet: Option<usize> = None;
        let mut do_set_pose: Option<(Vec2, f64)> = None;

        let active_profile = self.computed_profile.clone().unwrap_or_else(|| selected_profile.clone());

        // Top toolbar.
        let mut run_now = false;
        ui.horizontal_wrapped(|ui| {
            if ui.button(i18n.t("nest-preview-load-folder", "DXF folder…")).clicked() {
                pick_dxf_folder = true;
            }
            if ui.button(i18n.t("nest-preview-open-layout", "Open…")).clicked() {
                open_layout_file = true;
            }
            if let Some(path) = &self.saved_layout_path {
                if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                    ui.weak(name);
                }
                if !flat_names.is_empty() && ui.button(i18n.t("nest-preview-from-model", "From model")).clicked() {
                    switch_to_model = true;
                }
            } else if let Some((dir, _, _)) = &self.dxf_folder {
                if let Some(name) = dir.file_name().and_then(|n| n.to_str()) {
                    ui.weak(name);
                }
                if !flat_names.is_empty() && ui.button(i18n.t("nest-preview-from-model", "From model")).clicked() {
                    switch_to_model = true;
                }
            }

            egui::ComboBox::from_id_salt("nest_preview_profile").selected_text(&self.profile_name).show_ui(ui, |ui| {
                for name in nesting.profiles.keys() {
                    if ui.selectable_label(&self.profile_name == name, name).clicked() && &self.profile_name != name {
                        self.profile_name = name.clone();
                        if self.saved_layout_path.is_none() {
                            self.want_compute = true;
                        }
                    }
                }
            });

            if ui.button(i18n.t("nest-preview-settings", "Configure…")).clicked() {
                actions.open_settings = true;
            }

            let parts_btn = ui.button(i18n.t("nest-preview-parts", "Parts…"));
            egui::Popup::menu(&parts_btn).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
                if matches!(selected_profile.fill, FillMode::Fill) {
                    ui.label(i18n.t("nest-preview-fill-hint", "In Fill sheet mode quantities are chosen automatically."));
                } else {
                    egui::Grid::new("nest_preview_counts").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
                        for name in &active_names {
                            let count = self.counts.entry(name.clone()).or_insert(1);
                            ui.label(name);
                            if ui.add(egui::DragValue::new(count).range(0..=100_000)).changed() && self.saved_layout_path.is_none() {
                                self.want_compute = true;
                            }
                            ui.end_row();
                        }
                    });
                }
            });

            if ui
                .add_enabled(
                    !active_names.is_empty() && self.pending.is_none() && self.saved_layout_path.is_none(),
                    egui::Button::new(i18n.t("nest-preview-run", "Recalculate")),
                )
                .clicked()
            {
                run_now = true;
            }

            if self.pending.is_some() {
                ui.spinner();
            }

            if let Some(Ok(groups)) = &self.computed
                && !groups.is_empty()
            {
                if self.group_index >= groups.len() {
                    self.group_index = 0;
                    self.sheet_index = 0;
                }

                if groups.len() > 1 {
                    let current = &groups[self.group_index];
                    let current_label = format!("{}, {} mm", current.material, crate::settings::point(current.thickness));
                    egui::ComboBox::from_id_salt("nest_preview_group").selected_text(current_label).show_ui(ui, |ui| {
                        for (idx, g) in groups.iter().enumerate() {
                            let label = format!("{}, {} mm", g.material, crate::settings::point(g.thickness));
                            if ui.selectable_label(self.group_index == idx, label).clicked() && self.group_index != idx {
                                self.group_index = idx;
                                self.sheet_index = 0;
                                self.selected_part = None;
                                self.drag = None;
                                self.fitted_key = None;
                                if let Some(sheet) = g.result.sheets.first() {
                                    self.overlaps = sheet_overlaps(sheet, &g.parts, &active_profile);
                                }
                            }
                        }
                    });
                }

                let sheet_count = groups[self.group_index].result.sheets.len();
                if sheet_count > 0 {
                    if self.sheet_index >= sheet_count {
                        self.sheet_index = 0;
                    }
                    if ui.add_enabled(self.sheet_index > 0, egui::Button::new("<")).clicked() {
                        self.sheet_index -= 1;
                        self.selected_part = None;
                        self.drag = None;
                        self.fitted_key = None;
                        if let Some(sheet) = groups[self.group_index].result.sheets.get(self.sheet_index) {
                            self.overlaps = sheet_overlaps(sheet, &groups[self.group_index].parts, &active_profile);
                        }
                    }
                    ui.label(format!("{} {} / {sheet_count}", i18n.t("nest-preview-sheet", "Sheet"), self.sheet_index + 1));
                    if ui.add_enabled(self.sheet_index + 1 < sheet_count, egui::Button::new(">")).clicked() {
                        self.sheet_index += 1;
                        self.selected_part = None;
                        self.drag = None;
                        self.fitted_key = None;
                        if let Some(sheet) = groups[self.group_index].result.sheets.get(self.sheet_index) {
                            self.overlaps = sheet_overlaps(sheet, &groups[self.group_index].parts, &active_profile);
                        }
                    }
                }

                if ui.button(i18n.t("nest-preview-fit", "Fit")).clicked() {
                    self.fitted_key = None;
                }

                ui.separator();

                // Stage 2 editing toolbar controls.
                let add_btn = ui.button(i18n.t("nest-preview-add-part", "+ Part…"));
                egui::Popup::menu(&add_btn).close_behavior(egui::PopupCloseBehavior::CloseOnClick).show(|ui| {
                    for (idx, part) in groups[self.group_index].parts.iter().enumerate() {
                        if ui.button(&part.id).clicked() {
                            do_add_part = Some(idx);
                        }
                    }
                });

                if ui.selectable_label(self.bridge_mode, i18n.t("nest-preview-edit-bridges", "Bridges")).clicked() {
                    self.bridge_mode = !self.bridge_mode;
                    self.edit_notice = None;
                    if self.bridge_mode {
                        self.drag = None;
                    }
                }

                if ui.add_enabled(!self.undo_stack.is_empty(), egui::Button::new(i18n.t("nest-preview-undo", "Undo"))).clicked() {
                    do_undo = true;
                }
                if ui.add_enabled(!self.redo_stack.is_empty(), egui::Button::new(i18n.t("nest-preview-redo", "Redo"))).clicked() {
                    do_redo = true;
                }
                let is_modified = self.auto_results.get(self.group_index).is_some_and(|orig| orig != &groups[self.group_index].result);
                if ui.add_enabled(is_modified, egui::Button::new(i18n.t("nest-preview-reset", "Reset"))).clicked() {
                    do_reset = true;
                }

                ui.separator();

                if ui.button(i18n.t("nest-preview-save-layout", "Save…")).clicked() {
                    save_layout_file = true;
                }

                if ui.button(i18n.t("nest-preview-export", "Export DXF…")).clicked() {
                    let mut dialog = rfd::FileDialog::new();
                    if let Some(parent) = doc_path.and_then(Path::parent) {
                        dialog = dialog.set_directory(parent);
                    }
                    if let Some(folder) = dialog.pick_folder() {
                        let export_profile = self.computed_profile.as_ref().unwrap_or(&selected_profile);
                        self.open_error = None;
                        self.export_status = Some(export_groups(groups, export_profile, &folder).map(|()| folder));
                    }
                }

                if let Some(Ok(dir)) = &self.export_status
                    && ui.button(i18n.t("nest-preview-open-folder", "Open folder")).clicked()
                {
                    if let Err(err) = crate::settings::open(dir) {
                        self.open_error = Some(err);
                    } else {
                        self.open_error = None;
                    }
                }
            }
        });

        if pick_dxf_folder {
            self.pick_and_load_dxf_folder(&selected_profile, doc_path);
        }
        if open_layout_file {
            self.pick_and_open_layout(doc_path);
        }
        if save_layout_file {
            self.pick_and_save_layout(&active_profile, doc_path);
        }
        if switch_to_model {
            self.dxf_folder = None;
            self.saved_layout_path = None;
            self.load_error = None;
            self.counts.clear();
            for name in flat_names {
                self.counts.insert(name.clone(), 1);
            }
            self.want_compute = true;
        }
        if let Some(err) = &self.load_error {
            ui.colored_label(ui.visuals().error_fg_color, err);
        }
        if let Some((_, _, warnings)) = &self.dxf_folder
            && !warnings.is_empty()
        {
            ui.colored_label(ui.visuals().warn_fg_color, warnings.join(" | "));
        }

        // Dispatch pending computation if requested.
        if (run_now || self.want_compute) && self.pending.is_none() {
            let (tx, rx) = channel();
            self.pending = Some(rx);
            self.in_flight_profile = Some(selected_profile.clone());
            self.want_compute = false;
            let external_parts = self.dxf_folder.as_ref().map(|(_, parts, _)| parts.clone());
            actions.compute =
                Some(NestPreviewJob { profile: Box::new(selected_profile.clone()), counts: self.counts.clone(), external_parts, reply: tx });
        }

        // Errors.
        let error_color = ui.visuals().error_fg_color;
        if let Some(Err(err)) = &self.computed {
            ui.colored_label(error_color, err);
        }
        if let Some(Err(err)) = &self.export_status {
            ui.colored_label(error_color, err);
        }
        if let Some(err) = &self.open_error {
            ui.colored_label(error_color, err);
        }

        // Keyboard shortcuts when no text field is focused (supports both EN and RU layouts).
        if matches!(&self.computed, Some(Ok(groups)) if !groups.is_empty()) && !ui.ctx().text_edit_focused() {
            let step = rotation_step_deg(&active_profile);
            ui.input(|i| {
                if key_pressed_any_layout(i, egui::Key::Z, true, true) || key_pressed_any_layout(i, egui::Key::Y, true, false) {
                    do_redo = true;
                } else if key_pressed_any_layout(i, egui::Key::Z, true, false) {
                    do_undo = true;
                } else if i.key_pressed(egui::Key::Escape) {
                    if self.bridge_mode {
                        self.bridge_mode = false;
                    } else {
                        self.selected_part = None;
                    }
                    self.edit_notice = None;
                } else if self.selected_part.is_some() {
                    if key_pressed_any_layout(i, egui::Key::R, false, false) {
                        do_rotate_delta = Some(step);
                    } else if key_pressed_any_layout(i, egui::Key::M, false, false) {
                        do_mirror = true;
                    } else if i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace) {
                        do_delete = true;
                    }
                }
            });
        }

        // Apply toolbar / keyboard edits before rendering metrics & inspector (consume flags so
        // they cannot fire a second time after the inspector strip).
        if do_undo {
            self.apply_undo(&active_profile);
        } else if do_redo {
            self.apply_redo(&active_profile);
        } else if do_reset {
            self.apply_reset(&active_profile);
        } else if let Some(part_idx) = do_add_part.take() {
            self.add_part_copy(part_idx, &active_profile);
        } else if let Some(delta) = do_rotate_delta.take() {
            self.rotate_selected(delta, &active_profile);
        } else if std::mem::take(&mut do_mirror) {
            self.mirror_selected(&active_profile);
        } else if std::mem::take(&mut do_delete) {
            self.delete_selected(&active_profile);
        }

        // Metrics & color legend strip.
        let Some(Ok(groups)) = &self.computed else {
            return actions;
        };
        let Some(group) = groups.get(self.group_index) else {
            return actions;
        };
        let profile = self.computed_profile.as_ref().unwrap_or(&selected_profile);

        let sheet_report = group.report.sheet_reports.get(self.sheet_index);
        let util = sheet_report.map_or(group.report.utilization_percent, |r| r.utilization_percent);
        let insertions = sheet_report.map_or(group.report.insertions, |r| r.insertions);
        let bridges = sheet_report.map_or(group.report.bridges, |r| r.bridges);
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("{}: {util:.1}%", i18n.t("nest-preview-utilization", "Utilization")));
            ui.separator();
            ui.label(format!(
                "{}: {:.2} m / {:.1}%",
                i18n.t("nest-preview-cut-saved", "Cut saved"),
                group.report.cut_saved_m,
                group.report.cut_saved_percent
            ));
            ui.separator();
            ui.label(format!("{}: {insertions}", i18n.t("nest-preview-insertions", "Insertions")));
            ui.separator();
            ui.label(format!("{}: {bridges}", i18n.t("nest-preview-bridges", "Bridges")));
            ui.separator();
            let palette = NestPalette::for_dark(ui.visuals().dark_mode);
            legend_dot(ui, palette.cut, i18n.t("nest-preview-legend-cut", "Cut"));
            legend_dot(ui, palette.common_cut, i18n.t("nest-preview-legend-common", "Common cut"));
            legend_dot(ui, palette.inner, i18n.t("nest-preview-legend-inner", "Inner"));
            legend_dot(ui, palette.bend, i18n.t("nest-preview-legend-bend", "Bend"));
            legend_dot(ui, palette.bridge, i18n.t("nest-preview-legend-bridge", "Bridge"));
            ui.separator();
            ui.toggle_value(&mut self.cam_dry_run, "CAM Dry Run");
        });

        // Fixed-height selected part properties bar (always present so canvas rect never jumps).
        ui.horizontal_wrapped(|ui| {
            if let Some(sel_idx) = self.selected_part
                && let Some(sheet) = group.result.sheets.get(self.sheet_index)
                && let Some(placed) = sheet.parts.get(sel_idx)
                && let Some(blank) = group.parts.get(placed.part)
            {
                let sheet_count = group.result.sheets.len();
                let mut x = placed.pose.offset.x;
                let mut y = placed.pose.offset.y;
                let mut angle = placed.pose.angle_deg;
                let mirror = placed.pose.mirror;
                let step = rotation_step_deg(profile);

                ui.strong(&blank.id);
                ui.separator();
                ui.label("X:");
                let rx = ui.add(egui::DragValue::new(&mut x).speed(0.5).fixed_decimals(1).suffix(" mm"));
                ui.label("Y:");
                let ry = ui.add(egui::DragValue::new(&mut y).speed(0.5).fixed_decimals(1).suffix(" mm"));
                ui.label(format!("{}:", i18n.t("nest-preview-angle", "Angle")));
                let ra = ui.add(egui::DragValue::new(&mut angle).speed(1.0).fixed_decimals(1).suffix("°"));
                if rx.changed() || ry.changed() || ra.changed() {
                    do_set_pose = Some((Vec2::new(x, y), angle.rem_euclid(360.0)));
                }

                ui.separator();
                if ui.button(i18n.t("nest-preview-rotate", "Rotate (R)")).clicked() {
                    do_rotate_delta = Some(step);
                }
                if ui.selectable_label(mirror, i18n.t("nest-preview-mirror", "Mirror (M)")).clicked() {
                    do_mirror = true;
                }
                if ui.button(i18n.t("nest-preview-duplicate", "Duplicate")).clicked() {
                    do_duplicate = true;
                }
                if ui.button(i18n.t("nest-preview-delete", "Delete (Del)")).clicked() {
                    do_delete = true;
                }

                ui.separator();
                let sheet_label = format!("{} {}", i18n.t("nest-preview-sheet", "Sheet"), self.sheet_index + 1);
                egui::ComboBox::from_id_salt("nest_preview_move_sheet").selected_text(sheet_label).show_ui(ui, |ui| {
                    for idx in 0..sheet_count {
                        let lbl = format!("{} {}", i18n.t("nest-preview-sheet", "Sheet"), idx + 1);
                        if ui.selectable_label(idx == self.sheet_index, lbl).clicked() && idx != self.sheet_index {
                            do_move_sheet = Some(idx);
                        }
                    }
                    if ui.button(i18n.t("nest-preview-new-sheet", "+ New sheet")).clicked() {
                        do_move_sheet = Some(sheet_count);
                    }
                });
            } else {
                ui.weak(i18n.t("nest-preview-select-hint", "Click a part to select; drag to move (hold Alt to disable snap)."));
            }
        });

        // Apply inspector edits immediately so canvas reflects them on the same frame.
        if let Some((offset, angle)) = do_set_pose {
            self.set_selected_pose(offset, angle, &active_profile);
        } else if let Some(delta) = do_rotate_delta {
            self.rotate_selected(delta, &active_profile);
        } else if do_mirror {
            self.mirror_selected(&active_profile);
        } else if do_duplicate {
            self.duplicate_selected(&active_profile);
        } else if do_delete {
            self.delete_selected(&active_profile);
        } else if let Some(target_sheet) = do_move_sheet {
            self.move_selected_to_sheet(target_sheet, &active_profile);
        }

        let Some(Ok(groups)) = &self.computed else {
            return actions;
        };
        let Some(group) = groups.get(self.group_index) else {
            return actions;
        };
        let profile = self.computed_profile.as_ref().unwrap_or(&selected_profile);
        if group.layouts.get(self.sheet_index).is_none() || group.result.sheets.get(self.sheet_index).is_none() {
            return actions;
        }

        let cache_key = (self.compute_gen, self.group_index, self.sheet_index);
        if self.render_cache.as_ref().is_none_or(|c| c.key != cache_key) {
            self.render_cache = SheetRenderCache::build(cache_key, group, self.sheet_index);
        }

        let sheet_w = profile.sheet.width;
        let sheet_h = profile.sheet.height;
        let margin = profile.sheet.margin;
        let fit_hash = if self.computed_profile.is_some() { self.computed_profile_hash } else { profile_hash(profile) };
        let fit_key = (self.group_index, self.sheet_index, fit_hash);

        // Allocate canvas with a stable persistent ID so widget changes above never drop drags.
        let rect = ui.available_rect_before_wrap();
        ui.advance_cursor_after_rect(rect);
        #[cfg(test)]
        {
            self.last_canvas_rect = Some(rect);
        }
        let r = ui.interact(rect, ui.make_persistent_id("nest_preview_canvas"), egui::Sense::click_and_drag());
        if self.fitted_key != Some(fit_key) || r.double_clicked() {
            self.canvas.fit([sheet_w, sheet_h], rect);
            self.fitted_key = Some(fit_key);
        }
        self.canvas.navigate(ui, &r, f64::MIN_POSITIVE..=f64::MAX);

        // Handle interactive canvas clicks & drags.
        let (alt_held, primary_down, latest_pos, press_origin) =
            ui.input(|i| (i.modifiers.alt, i.pointer.primary_down(), i.pointer.latest_pos(), i.pointer.press_origin()));
        let interact_world = r.interact_pointer_pos().map(|pos| {
            let q = self.canvas.local(rect, pos, [0.0, 0.0]);
            Vec2::new(q[0], q[1])
        });
        let latest_world = latest_pos.map(|pos| {
            let q = self.canvas.local(rect, pos, [0.0, 0.0]);
            Vec2::new(q[0], q[1])
        });
        let press_world = press_origin.map(|pos| {
            let q = self.canvas.local(rect, pos, [0.0, 0.0]);
            Vec2::new(q[0], q[1])
        });
        let snap_radius = (10.0 / self.canvas.scale.max(1e-6)).clamp(2.0, 25.0);
        let bridge_hit_dist = (8.0 / self.canvas.scale.max(1e-6)).clamp(1.5, 15.0);

        if self.bridge_mode {
            self.drag = None;
            if r.clicked_by(egui::PointerButton::Primary)
                && let Some(world) = interact_world
            {
                self.handle_bridge_click(world, bridge_hit_dist, &active_profile);
            }
        } else {
            if r.drag_started_by(egui::PointerButton::Primary)
                && let Some(world) = press_world.or(interact_world).or(latest_world)
                && let Some(Ok(groups)) = &self.computed
                && let Some(group) = groups.get(self.group_index)
                && let Some(sheet) = group.result.sheets.get(self.sheet_index)
                && let Some(hit) = hit_test_part(sheet, &group.parts, world)
            {
                self.selected_part = Some(hit);
                self.edit_notice = None;
                let initial_offset = sheet.parts[hit].pose.offset;
                self.drag = Some(DragState {
                    part_index: hit,
                    start_world: world,
                    last_world: world,
                    initial_offset,
                    snapshot_before: EditSnapshot { group_index: self.group_index, sheet_index: self.sheet_index, result: group.result.clone() },
                    moved: false,
                });
            }

            if primary_down
                && let Some(world) = latest_world.or(interact_world)
                && let Some(drag) = self.drag.as_mut()
                && libm::hypot(world.x - drag.last_world.x, world.y - drag.last_world.y) > 1e-4
            {
                drag.last_world = world;
                let delta = Vec2::new(world.x - drag.start_world.x, world.y - drag.start_world.y);
                if libm::hypot(delta.x, delta.y) > 0.05 {
                    drag.moved = true;
                }
                let desired = Vec2::new(drag.initial_offset.x + delta.x, drag.initial_offset.y + delta.y);
                let part_index = drag.part_index;
                if let Some(Ok(groups)) = &mut self.computed
                    && let Some(group) = groups.get_mut(self.group_index)
                    && let Some(sheet) = group.result.sheets.get_mut(self.sheet_index)
                    && part_index < sheet.parts.len()
                {
                    let snapped =
                        if alt_held { desired } else { snap_drag_offset(sheet, &group.parts, &active_profile, part_index, desired, snap_radius) };
                    if snapped != sheet.parts[part_index].pose.offset {
                        sheet.parts[part_index].pose.offset = snapped;
                        self.overlaps = sheet_overlaps(sheet, &group.parts, &active_profile);
                    }
                }
            }

            // Always finalize drag when released (even if pointer left canvas rect).
            if (r.drag_stopped_by(egui::PointerButton::Primary) || (self.drag.is_some() && !primary_down))
                && let Some(drag) = self.drag.take()
                && drag.moved
            {
                self.push_undo(drag.snapshot_before);
                if let Some(Ok(groups)) = &mut self.computed
                    && let Some(group) = groups.get_mut(self.group_index)
                    && let Some(sheet) = group.result.sheets.get_mut(self.sheet_index)
                {
                    clear_part_bridges(sheet, drag.part_index);
                }
                self.finish_sheet_recompute(&active_profile);
            }

            if r.clicked_by(egui::PointerButton::Primary)
                && let Some(world) = interact_world
                && let Some(Ok(groups)) = &self.computed
                && let Some(group) = groups.get(self.group_index)
                && let Some(sheet) = group.result.sheets.get(self.sheet_index)
            {
                self.selected_part = hit_test_part(sheet, &group.parts, world);
                self.edit_notice = None;
            }
        }

        // Rebuild cache if an interaction mutated `compute_gen`.
        let Some(Ok(groups)) = &self.computed else {
            return actions;
        };
        let Some(group) = groups.get(self.group_index) else {
            return actions;
        };
        let Some(layout) = group.layouts.get(self.sheet_index) else {
            return actions;
        };
        let Some(sheet) = group.result.sheets.get(self.sheet_index) else {
            return actions;
        };
        let cache_key = (self.compute_gen, self.group_index, self.sheet_index);
        if self.render_cache.as_ref().is_none_or(|c| c.key != cache_key) {
            self.render_cache = SheetRenderCache::build(cache_key, group, self.sheet_index);
        }
        let Some(cache) = self.render_cache.as_ref() else {
            return actions;
        };

        let drag_shift: Option<(usize, Vec2)> = self.drag.as_ref().and_then(|d| {
            let cur = sheet.parts.get(d.part_index)?.pose.offset;
            Some((d.part_index, Vec2::new(cur.x - d.initial_offset.x, cur.y - d.initial_offset.y)))
        });
        let shift_for = |idx: usize| -> Vec2 { drag_shift.filter(|(di, _)| *di == idx).map_or(Vec2::new(0.0, 0.0), |(_, d)| d) };

        let palette = NestPalette::for_dark(ui.visuals().dark_mode);
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, palette.canvas_bg);
        let screen = |q: [f64; 2]| self.canvas.screen(rect, q);
        let pt = |p: Vec2| screen([p.x, p.y]);

        // Sheet outline.
        let sheet_rect = egui::Rect::from_two_pos(screen([0.0, 0.0]), screen([sheet_w, sheet_h]));
        painter.rect_filled(sheet_rect, 0.0, palette.sheet_fill);
        painter.rect_stroke(sheet_rect, 0.0, egui::Stroke::new(1.5, palette.sheet_border), egui::StrokeKind::Inside);

        // Dashed inner margin rectangle.
        if margin > 0.0 && sheet_w > 2.0 * margin && sheet_h > 2.0 * margin {
            let m = [
                screen([margin, margin]),
                screen([sheet_w - margin, margin]),
                screen([sheet_w - margin, sheet_h - margin]),
                screen([margin, sheet_h - margin]),
                screen([margin, margin]),
            ];
            crate::draw::dashed(&painter, &m, egui::Stroke::new(1.0, palette.margin), 6.0, 4.0);
        }

        // Find hovered part from cached bounding boxes (smallest area wins).
        let pointer = r.hover_pos();
        let mut hovered: Option<(&CachedPartBox, egui::Rect, f32)> = None;
        for part in &cache.parts {
            let shift = shift_for(part.index);
            let srect = egui::Rect::from_two_pos(
                pt(Vec2::new(part.lo.x + shift.x, part.lo.y + shift.y)),
                pt(Vec2::new(part.hi.x + shift.x, part.hi.y + shift.y)),
            );
            if let Some(pos) = pointer
                && srect.contains(pos)
            {
                let area = srect.width().max(0.0) * srect.height().max(0.0);
                if hovered.is_none_or(|(_, _, best)| area < best) {
                    hovered = Some((part, srect, area));
                }
            }
        }

        // Subtle fill under curves for hovered, selected, and overlapping parts.
        if self.drag.is_none()
            && let Some((_, srect, _)) = hovered
        {
            painter.rect_filled(srect, 0.0, palette.hover_fill);
        }
        if let Some(sel) = self.selected_part
            && let Some(part) = cache.parts.iter().find(|p| p.index == sel)
        {
            let shift = shift_for(sel);
            let srect = egui::Rect::from_two_pos(
                pt(Vec2::new(part.lo.x + shift.x, part.lo.y + shift.y)),
                pt(Vec2::new(part.hi.x + shift.x, part.hi.y + shift.y)),
            );
            painter.rect_filled(srect, 0.0, palette.select_fill);
        }
        for &ov in &self.overlaps {
            if let Some(part) = cache.parts.iter().find(|p| p.index == ov) {
                let shift = shift_for(ov);
                let srect = egui::Rect::from_two_pos(
                    pt(Vec2::new(part.lo.x + shift.x, part.lo.y + shift.y)),
                    pt(Vec2::new(part.hi.x + shift.x, part.hi.y + shift.y)),
                );
                painter.rect_filled(srect, 0.0, palette.overlap_fill);
            }
        }

        // Inner curves (shifted cleanly for the dragged part).
        for (idx, polys) in cache.part_inner_cuts.iter().enumerate() {
            let shift = shift_for(idx);
            for poly in polys {
                let pts: Vec<egui::Pos2> = poly.iter().map(|&p| screen([p[0] + shift.x, p[1] + shift.y])).collect();
                painter.add(egui::Shape::line(pts, egui::Stroke::new(1.2, palette.inner)));
            }
        }

        // Bend lines (shifted cleanly for the dragged part).
        for (idx, polys) in cache.part_bends.iter().enumerate() {
            let shift = shift_for(idx);
            for poly in polys {
                self.scratch_pts.clear();
                self.scratch_pts.extend(poly.iter().map(|&p| screen([p[0] + shift.x, p[1] + shift.y])));
                crate::draw::dashed(&painter, &self.scratch_pts, egui::Stroke::new(1.1, palette.bend), 7.0, 4.0);
            }
        }

        // Outer cut curves (shifted cleanly for the dragged part; full outline while dragging so no gap/ghost).
        for (idx, polys) in cache.part_outer_cuts.iter().enumerate() {
            if drag_shift.is_some_and(|(di, _)| di == idx) {
                continue;
            }
            for poly in polys {
                let pts: Vec<egui::Pos2> = poly.iter().map(|&p| screen(p)).collect();
                painter.add(egui::Shape::line(pts, egui::Stroke::new(1.5, palette.cut)));
            }
        }

        // Shared / common cuts (skip stale cuts attached to the part currently being dragged).
        for shared in &layout.shared {
            if drag_shift.is_some_and(|(di, _)| shared.parts.contains(&di)) {
                continue;
            }
            painter.line_segment([pt(shared.from), pt(shared.to)], egui::Stroke::new(2.3, palette.common_cut));
        }

        // Bridges with midpoint marker for visibility when zoomed out.
        for bridge in &layout.bridges {
            if drag_shift.is_some_and(|(di, _)| bridge.parts.contains(&di)) {
                continue;
            }
            let a = pt(bridge.from);
            let b = pt(bridge.to);
            painter.line_segment([a, b], egui::Stroke::new(3.2, palette.bridge));
            let mid = egui::pos2((a.x + b.x) * 0.5, (a.y + b.y) * 0.5);
            painter.circle_filled(mid, 3.0, palette.bridge);
        }

        // Highlight selected part contour (shifted live during drag).
        if let Some(sel) = self.selected_part
            && let Some(outlines) = cache.part_outlines.get(sel)
        {
            let shift = shift_for(sel);
            let color = if self.overlaps.contains(&sel) { palette.overlap_stroke } else { palette.select_stroke };
            for poly in outlines {
                let pts: Vec<egui::Pos2> = poly.iter().map(|&p| screen([p[0] + shift.x, p[1] + shift.y])).collect();
                painter.add(egui::Shape::line(pts, egui::Stroke::new(2.4, color)));
            }
        }

        // Highlight any other overlapping parts in red.
        for &ov in &self.overlaps {
            if Some(ov) == self.selected_part {
                continue;
            }
            if let Some(outlines) = cache.part_outlines.get(ov) {
                for poly in outlines {
                    let pts: Vec<egui::Pos2> = poly.iter().map(|&p| screen(p)).collect();
                    painter.add(egui::Shape::line(pts, egui::Stroke::new(2.2, palette.overlap_stroke)));
                }
            }
        }

        // Part labels inside sufficiently large screen boxes.
        for part in &cache.parts {
            let shift = shift_for(part.index);
            let srect = egui::Rect::from_two_pos(
                pt(Vec2::new(part.lo.x + shift.x, part.lo.y + shift.y)),
                pt(Vec2::new(part.hi.x + shift.x, part.hi.y + shift.y)),
            );
            if srect.width() >= 24.0 && srect.height() >= 12.0 {
                painter.text(srect.center(), egui::Align2::CENTER_CENTER, &part.id, egui::FontId::proportional(11.0), palette.label);
            }
        }

        // CAM Stage 2: visual Dry Run overlay (rapids, frog-leaps, lead-ins, micro-joints, issues).
        let mut dry_run_badge: Option<(String, egui::Color32)> = None;
        if self.cam_dry_run {
            let key = (self.group_index, self.sheet_index, self.compute_gen);
            let needs_recompute = self.cam_dry_run_cache.as_ref().is_none_or(|(k, _)| *k != key);
            if needs_recompute {
                let res = compute_cam_dry_run(group, sheet, &active_profile);
                self.cam_dry_run_cache = Some((key, res));
            }
            if let Some((_, res)) = &self.cam_dry_run_cache {
                match res {
                    Ok(trace) => {
                        let rapid_color = egui::Color32::from_rgb(130, 145, 165);
                        let frog_color = egui::Color32::from_rgb(255, 115, 40);
                        let lead_color = egui::Color32::from_rgb(40, 210, 130);
                        let mj_color = egui::Color32::from_rgb(255, 210, 40);
                        for step in &trace.steps {
                            let a = pt(step.from);
                            let b = pt(step.to);
                            match step.kind {
                                mcadr_cam::DryRunStepKind::Rapid => {
                                    crate::draw::dashed(&painter, &[a, b], egui::Stroke::new(1.0, rapid_color), 5.0, 5.0);
                                }
                                mcadr_cam::DryRunStepKind::FrogLeap => {
                                    crate::draw::dashed(&painter, &[a, b], egui::Stroke::new(1.8, frog_color), 6.0, 3.0);
                                    let mid = egui::pos2(0.5 * (a.x + b.x), 0.5 * (a.y + b.y));
                                    painter.circle_filled(mid, 3.2, frog_color);
                                }
                                mcadr_cam::DryRunStepKind::LeadIn => {
                                    painter.line_segment([a, b], egui::Stroke::new(1.8, lead_color));
                                    painter.circle_filled(a, 2.8, lead_color);
                                }
                                mcadr_cam::DryRunStepKind::MicroJointGap => {
                                    painter.line_segment([a, b], egui::Stroke::new(3.0, mj_color));
                                    let mid = egui::pos2(0.5 * (a.x + b.x), 0.5 * (a.y + b.y));
                                    painter.circle_stroke(mid, 4.0, egui::Stroke::new(1.4, mj_color));
                                }
                                _ => {}
                            }
                        }
                        for issue in &trace.issues {
                            if let Some(loc) = issue.location {
                                let c = match issue.severity {
                                    mcadr_cam::ValidationSeverity::Error => palette.overlap_stroke,
                                    mcadr_cam::ValidationSeverity::Warning => frog_color,
                                };
                                painter.circle_stroke(pt(loc), 6.0, egui::Stroke::new(1.8, c));
                            }
                        }
                        let st = &trace.stats;
                        let msg = format!(
                            "CAM Dry Run: cut {:.0} mm | rapid {:.0} mm | pierces {} | frog-leap {} | common {} | micro-joints {}",
                            st.cut_length_mm, st.rapid_length_mm, st.pierce_count, st.frog_leap_count, st.common_cut_count, st.micro_joint_count
                        );
                        let badge_col = if st.frog_leap_count > 0 { frog_color } else { lead_color };
                        dry_run_badge = Some((msg, badge_col));
                    }
                    Err(err) => {
                        dry_run_badge = Some((format!("CAM Dry Run: {err}"), palette.overlap_stroke));
                    }
                }
            }
        }

        // Non-layout-shifting top-left status badges (overlap warning, bridge mode hint, edit notice).
        let mut badge_y = rect.top() + 8.0;
        let draw_badge = |y: &mut f32, text: &str, color: egui::Color32| {
            let galley = painter.layout_no_wrap(text.to_string(), egui::FontId::proportional(12.0), color);
            let pos = egui::pos2(rect.left() + 10.0, *y);
            let bg = egui::Rect::from_min_size(pos - egui::vec2(4.0, 2.0), galley.size() + egui::vec2(8.0, 4.0));
            painter.rect_filled(bg, 3.0, palette.overlay_bg);
            painter.galley(pos, galley, color);
            *y += bg.height() + 4.0;
        };
        if let Some((msg, col)) = &dry_run_badge {
            draw_badge(&mut badge_y, msg, *col);
        }
        if !self.overlaps.is_empty() {
            draw_badge(&mut badge_y, i18n.t("nest-preview-overlap-warn", "Parts overlap or extend outside sheet margins."), palette.overlap_stroke);
        }
        if self.bridge_mode {
            draw_badge(
                &mut badge_y,
                i18n.t("nest-preview-edit-bridges-hint", "Click a cut line to add a bridge; click a bridge to remove it."),
                palette.label,
            );
        }
        if let Some(notice) = &self.edit_notice {
            draw_badge(&mut badge_y, notice, ui.visuals().warn_fg_color);
        }

        // Bottom-left sheet dimensions overlay.
        painter.text(
            rect.left_bottom() + egui::vec2(8.0, -8.0),
            egui::Align2::LEFT_BOTTOM,
            format!("{sheet_w:.0} × {sheet_h:.0} mm"),
            egui::FontId::proportional(13.0),
            palette.cut,
        );

        // Tooltip for hovered part (suppressed during drag).
        if self.drag.is_none()
            && let Some((part, _, _)) = hovered
        {
            let w = part.hi.x - part.lo.x;
            let h = part.hi.y - part.lo.y;
            let mirror = if part.mirror { ", mirror" } else { "" };
            r.on_hover_text(format!("{}\n{w:.1} × {h:.1} mm\n{:.1}°{mirror}", part.id, part.angle_deg));
        }

        actions
    }

    fn current_snapshot(&self) -> Option<EditSnapshot> {
        let Ok(groups) = self.computed.as_ref()? else {
            return None;
        };
        let group = groups.get(self.group_index)?;
        Some(EditSnapshot { group_index: self.group_index, sheet_index: self.sheet_index, result: group.result.clone() })
    }

    fn push_undo(&mut self, snapshot: EditSnapshot) {
        if self.undo_stack.len() >= MAX_UNDO {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(snapshot);
        self.redo_stack.clear();
    }

    fn finish_sheet_recompute(&mut self, profile: &NestProfile) {
        let Some(Ok(groups)) = &mut self.computed else {
            return;
        };
        let Some(group) = groups.get_mut(self.group_index) else {
            return;
        };
        if self.sheet_index >= group.result.sheets.len() {
            self.sheet_index = group.result.sheets.len().saturating_sub(1);
        }
        if let Ok((layout, report)) = recompute_sheet_edit(&group.result, &group.parts, profile, self.sheet_index) {
            if self.sheet_index < group.layouts.len() {
                group.layouts[self.sheet_index] = layout;
            }
            group.report = report;
        }
        if let Some(sheet) = group.result.sheets.get(self.sheet_index) {
            self.overlaps = sheet_overlaps(sheet, &group.parts, profile);
        } else {
            self.overlaps.clear();
        }
        self.compute_gen = self.compute_gen.wrapping_add(1);
        self.render_cache = None;
    }

    fn recompute_all_sheets(&mut self, profile: &NestProfile) {
        let Some(Ok(groups)) = &mut self.computed else {
            return;
        };
        let Some(group) = groups.get_mut(self.group_index) else {
            return;
        };
        let mut layouts = Vec::with_capacity(group.result.sheets.len());
        for sheet in &group.result.sheets {
            match sheet_cut_layout(sheet, &group.parts, profile) {
                Ok(l) => layouts.push(l),
                Err(_) => layouts.push(CutLayout::default()),
            }
        }
        group.layouts = layouts;
        if let Ok(report) = nest_report(&group.result, &group.parts, profile) {
            group.report = report;
        }
        if self.sheet_index >= group.result.sheets.len() {
            self.sheet_index = group.result.sheets.len().saturating_sub(1);
        }
        if let Some(sheet) = group.result.sheets.get(self.sheet_index) {
            self.overlaps = sheet_overlaps(sheet, &group.parts, profile);
        } else {
            self.overlaps.clear();
        }
        self.compute_gen = self.compute_gen.wrapping_add(1);
        self.render_cache = None;
    }

    fn apply_undo(&mut self, profile: &NestProfile) {
        let Some(prev) = self.undo_stack.pop() else {
            return;
        };
        if let Some(cur) = self.current_snapshot() {
            self.redo_stack.push(cur);
        }
        self.restore_snapshot(prev, profile);
    }

    fn apply_redo(&mut self, profile: &NestProfile) {
        let Some(next) = self.redo_stack.pop() else {
            return;
        };
        if let Some(cur) = self.current_snapshot() {
            self.undo_stack.push(cur);
        }
        self.restore_snapshot(next, profile);
    }

    fn restore_snapshot(&mut self, snap: EditSnapshot, profile: &NestProfile) {
        if let Some(Ok(groups)) = &mut self.computed
            && let Some(group) = groups.get_mut(snap.group_index)
        {
            group.result = snap.result;
            self.group_index = snap.group_index;
            self.sheet_index = snap.sheet_index.min(group.result.sheets.len().saturating_sub(1));
            self.selected_part = None;
            self.drag = None;
            self.edit_notice = None;
            self.recompute_all_sheets(profile);
        }
    }

    fn apply_reset(&mut self, profile: &NestProfile) {
        let Some(orig) = self.auto_results.get(self.group_index).cloned() else {
            return;
        };
        if let Some(snap) = self.current_snapshot() {
            self.push_undo(snap);
        }
        if let Some(Ok(groups)) = &mut self.computed
            && let Some(group) = groups.get_mut(self.group_index)
        {
            group.result = orig;
            self.sheet_index = 0;
            self.selected_part = None;
            self.drag = None;
            self.edit_notice = None;
            self.recompute_all_sheets(profile);
        }
    }

    fn rotate_selected(&mut self, delta_deg: f64, profile: &NestProfile) {
        let Some(sel) = self.selected_part else {
            return;
        };
        let Some(snap) = self.current_snapshot() else {
            return;
        };
        let mut changed = false;
        if let Some(Ok(groups)) = &mut self.computed
            && let Some(group) = groups.get_mut(self.group_index)
            && let Some(sheet) = group.result.sheets.get_mut(self.sheet_index)
            && let Some(placed) = sheet.parts.get_mut(sel)
            && let Some(blank) = group.parts.get(placed.part)
            && let Ok(new_pose) = rotate_part_in_place(blank, placed.pose, delta_deg)
        {
            placed.pose = new_pose;
            clear_part_bridges(sheet, sel);
            changed = true;
        }
        if changed {
            self.push_undo(snap);
            self.edit_notice = None;
            self.finish_sheet_recompute(profile);
        }
    }

    fn mirror_selected(&mut self, profile: &NestProfile) {
        let Some(sel) = self.selected_part else {
            return;
        };
        let Some(snap) = self.current_snapshot() else {
            return;
        };
        let mut changed = false;
        if let Some(Ok(groups)) = &mut self.computed
            && let Some(group) = groups.get_mut(self.group_index)
            && let Some(sheet) = group.result.sheets.get_mut(self.sheet_index)
            && let Some(placed) = sheet.parts.get_mut(sel)
            && let Some(blank) = group.parts.get(placed.part)
            && let Ok(new_pose) = mirror_part_in_place(blank, placed.pose)
        {
            placed.pose = new_pose;
            clear_part_bridges(sheet, sel);
            changed = true;
        }
        if changed {
            self.push_undo(snap);
            self.edit_notice = None;
            self.finish_sheet_recompute(profile);
        }
    }

    fn set_selected_pose(&mut self, offset: Vec2, angle_deg: f64, profile: &NestProfile) {
        let Some(sel) = self.selected_part else {
            return;
        };
        let Some(snap) = self.current_snapshot() else {
            return;
        };
        let mut changed = false;
        if let Some(Ok(groups)) = &mut self.computed
            && let Some(group) = groups.get_mut(self.group_index)
            && let Some(sheet) = group.result.sheets.get_mut(self.sheet_index)
            && let Some(placed) = sheet.parts.get_mut(sel)
        {
            placed.pose.offset = offset;
            placed.pose.angle_deg = angle_deg;
            clear_part_bridges(sheet, sel);
            changed = true;
        }
        if changed {
            self.push_undo(snap);
            self.edit_notice = None;
            self.finish_sheet_recompute(profile);
        }
    }

    fn duplicate_selected(&mut self, profile: &NestProfile) {
        let Some(sel) = self.selected_part else {
            return;
        };
        let Some(snap) = self.current_snapshot() else {
            return;
        };
        let mut new_sel = None;
        if let Some(Ok(groups)) = &mut self.computed
            && let Some(group) = groups.get_mut(self.group_index)
            && let Some(sheet) = group.result.sheets.get_mut(self.sheet_index)
            && let Some(placed) = sheet.parts.get(sel).cloned()
            && let Some(blank) = group.parts.get(placed.part)
        {
            let near = (PlacedBlank { blank, pose: placed.pose }).bounds().ok();
            let free_pose = find_free_position(sheet, &group.parts, profile, placed.part, placed.pose, near);
            sheet.parts.push(PlacedPart { part: placed.part, pose: free_pose });
            new_sel = Some(sheet.parts.len() - 1);
        }
        if let Some(idx) = new_sel {
            self.push_undo(snap);
            self.selected_part = Some(idx);
            self.edit_notice = None;
            self.finish_sheet_recompute(profile);
        }
    }

    fn delete_selected(&mut self, profile: &NestProfile) {
        let Some(sel) = self.selected_part else {
            return;
        };
        let Some(snap) = self.current_snapshot() else {
            return;
        };
        let mut removed = false;
        if let Some(Ok(groups)) = &mut self.computed
            && let Some(group) = groups.get_mut(self.group_index)
            && let Some(sheet) = group.result.sheets.get_mut(self.sheet_index)
        {
            removed = remove_part_from_sheet(sheet, sel).is_some();
        }
        if removed {
            self.push_undo(snap);
            self.selected_part = None;
            self.edit_notice = None;
            self.finish_sheet_recompute(profile);
        }
    }

    fn add_part_copy(&mut self, part_idx: usize, profile: &NestProfile) {
        let Some(snap) = self.current_snapshot() else {
            return;
        };
        let mut new_sel = None;
        if let Some(Ok(groups)) = &mut self.computed
            && let Some(group) = groups.get_mut(self.group_index)
            && part_idx < group.parts.len()
        {
            if group.result.sheets.is_empty() {
                group.result.sheets.push(SheetNest::default());
                group.layouts.push(CutLayout::default());
                self.sheet_index = 0;
            }
            if let Some(sheet) = group.result.sheets.get_mut(self.sheet_index) {
                let free_pose = find_free_position(sheet, &group.parts, profile, part_idx, Pose::identity(), None);
                sheet.parts.push(PlacedPart { part: part_idx, pose: free_pose });
                new_sel = Some(sheet.parts.len() - 1);
            }
        }
        if let Some(idx) = new_sel {
            self.push_undo(snap);
            self.selected_part = Some(idx);
            self.edit_notice = None;
            self.finish_sheet_recompute(profile);
        }
    }

    fn move_selected_to_sheet(&mut self, target_sheet: usize, profile: &NestProfile) {
        let Some(sel) = self.selected_part else {
            return;
        };
        if target_sheet == self.sheet_index {
            return;
        }
        let Some(snap) = self.current_snapshot() else {
            return;
        };
        let mut moved_idx = None;
        if let Some(Ok(groups)) = &mut self.computed
            && let Some(group) = groups.get_mut(self.group_index)
            && let Some(src_sheet) = group.result.sheets.get_mut(self.sheet_index)
            && let Some(placed) = remove_part_from_sheet(src_sheet, sel)
        {
            while group.result.sheets.len() <= target_sheet {
                group.result.sheets.push(SheetNest::default());
                group.layouts.push(CutLayout::default());
            }
            group.result.sheets[target_sheet].parts.push(placed);
            moved_idx = Some(group.result.sheets[target_sheet].parts.len() - 1);
        }
        if let Some(new_sel) = moved_idx {
            self.push_undo(snap);
            self.sheet_index = target_sheet;
            self.selected_part = Some(new_sel);
            self.edit_notice = None;
            self.recompute_all_sheets(profile);
        }
    }

    fn handle_bridge_click(&mut self, world: Vec2, max_dist: f64, profile: &NestProfile) {
        let Some(snap) = self.current_snapshot() else {
            return;
        };
        let outcome = {
            let Some(Ok(groups)) = &mut self.computed else {
                return;
            };
            let Some(group) = groups.get_mut(self.group_index) else {
                return;
            };
            let (Some(sheet), Some(layout)) = (group.result.sheets.get_mut(self.sheet_index), group.layouts.get(self.sheet_index)) else {
                return;
            };
            if let Some(b_idx) = find_bridge_at(layout, world, max_dist) {
                let bridge = layout.bridges[b_idx].clone();
                remove_bridge_from_sheet(sheet, &bridge);
                Ok(true)
            } else {
                match try_add_manual_bridge(sheet, &group.parts, profile, layout, world, max_dist) {
                    Ok(bridge) => {
                        sheet.bridges.push(bridge);
                        Ok(true)
                    }
                    Err(reason) => Err(reason),
                }
            }
        };
        match outcome {
            Ok(true) => {
                self.push_undo(snap);
                self.edit_notice = None;
                self.finish_sheet_recompute(profile);
            }
            Ok(false) => {}
            Err(reason) => {
                self.edit_notice = Some(reason);
            }
        }
    }

    fn pick_and_save_layout(&mut self, profile: &NestProfile, doc_path: Option<&Path>) {
        let Some(Ok(groups)) = &self.computed else {
            return;
        };
        let mut dialog = rfd::FileDialog::new().add_filter("MCADR Nesting Layout", &["mcnest.json", "json"]).set_file_name("layout.mcnest.json");
        if let Some(parent) = self.saved_layout_path.as_deref().and_then(Path::parent).or_else(|| doc_path.and_then(Path::parent)) {
            dialog = dialog.set_directory(parent);
        }
        let Some(path) = dialog.save_file() else {
            return;
        };
        let saved = SavedNestLayout {
            version: NEST_LAYOUT_VERSION,
            profile: profile.clone(),
            groups: groups
                .iter()
                .map(|g| SavedNestGroup { material: g.material.clone(), thickness: g.thickness, parts: g.parts.clone(), result: g.result.clone() })
                .collect(),
        };
        match save_nest_layout(&saved, &path) {
            Ok(()) => {
                self.saved_layout_path = Some(path);
                self.load_error = None;
                self.edit_notice = None;
            }
            Err(err) => {
                self.load_error = Some(err);
            }
        }
    }

    fn pick_and_open_layout(&mut self, doc_path: Option<&Path>) {
        let mut dialog = rfd::FileDialog::new().add_filter("MCADR Nesting Layout", &["mcnest.json", "json"]);
        if let Some(parent) = self.saved_layout_path.as_deref().and_then(Path::parent).or_else(|| doc_path.and_then(Path::parent)) {
            dialog = dialog.set_directory(parent);
        }
        let Some(path) = dialog.pick_file() else {
            return;
        };
        match load_nest_layout(&path).and_then(|saved| {
            let mut groups = Vec::with_capacity(saved.groups.len());
            for g in saved.groups {
                let mut layouts = Vec::with_capacity(g.result.sheets.len());
                for sheet in &g.result.sheets {
                    layouts.push(sheet_cut_layout(sheet, &g.parts, &saved.profile)?);
                }
                let report = nest_report(&g.result, &g.parts, &saved.profile)?;
                groups.push(NestPreviewGroup { material: g.material, thickness: g.thickness, parts: g.parts, result: g.result, report, layouts });
            }
            Ok((saved.profile, groups))
        }) {
            Ok((profile, groups)) => {
                self.auto_results = groups.iter().map(|g| g.result.clone()).collect();
                self.computed_profile_hash = profile_hash(&profile);
                self.overlaps =
                    groups.first().and_then(|g| g.result.sheets.first().map(|s| sheet_overlaps(s, &g.parts, &profile))).unwrap_or_default();
                self.computed_profile = Some(profile);
                self.computed = Some(Ok(groups));
                self.saved_layout_path = Some(path);
                self.dxf_folder = None;
                self.group_index = 0;
                self.sheet_index = 0;
                self.selected_part = None;
                self.drag = None;
                self.fitted_key = None;
                self.render_cache = None;
                self.compute_gen = self.compute_gen.wrapping_add(1);
                self.undo_stack.clear();
                self.redo_stack.clear();
                self.load_error = None;
                self.edit_notice = None;
                self.export_status = None;
                self.auto_triggered = true;
                self.want_compute = false;
            }
            Err(err) => {
                self.load_error = Some(err);
            }
        }
    }

    fn pick_and_load_dxf_folder(&mut self, profile: &NestProfile, doc_path: Option<&Path>) {
        let mut dialog = rfd::FileDialog::new();
        if let Some((dir, _, _)) = &self.dxf_folder {
            dialog = dialog.set_directory(dir);
        } else if let Some(parent) = doc_path.and_then(Path::parent) {
            dialog = dialog.set_directory(parent);
        }
        let Some(folder) = dialog.pick_folder() else {
            return;
        };
        match mcadr_nest::load_dxf_folder(&folder, "DXF", 1.0, &profile.dxf.layers.bend) {
            Ok(loaded) => {
                self.counts.clear();
                for part in &loaded.parts {
                    self.counts.insert(part.id.clone(), 1);
                }
                self.dxf_folder = Some((folder, loaded.parts, loaded.warnings));
                self.saved_layout_path = None;
                self.load_error = None;
                self.auto_triggered = true;
                self.want_compute = true;
            }
            Err(err) => {
                self.load_error = Some(err);
            }
        }
    }
}

fn key_pressed_any_layout(i: &egui::InputState, target: egui::Key, cmd: bool, shift: bool) -> bool {
    i.events.iter().any(|e| {
        matches!(
            e,
            egui::Event::Key { key, physical_key, pressed: true, modifiers, .. }
                if physical_key.unwrap_or(*key) == target
                    && modifiers.command == cmd
                    && modifiers.shift == shift
                    && !modifiers.alt
        )
    })
}

fn rotation_step_deg(profile: &NestProfile) -> f64 {
    match profile.rotation.mode {
        RotationMode::Step if profile.rotation.step_deg > 0.0 => profile.rotation.step_deg,
        RotationMode::HalfTurn => 180.0,
        RotationMode::Fixed | RotationMode::QuarterTurn | RotationMode::Step => 90.0,
    }
}

fn legend_dot(ui: &mut egui::Ui, color: egui::Color32, label: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let (rect, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
        ui.painter().circle_filled(rect.center(), 4.0, color);
        ui.label(label);
    });
}

fn sample_arc_world(center: Vec2, radius: f64, start: f64, sweep: f64) -> Vec<[f64; 2]> {
    let sweep_mag = sweep.abs();
    if !radius.is_finite() || radius <= 0.0 || !sweep_mag.is_finite() || sweep_mag == 0.0 {
        return Vec::new();
    }
    let per_turn = (16.0 + radius * 0.5).clamp(16.0, 48.0);
    let requested = (sweep_mag / TAU * per_turn).ceil();
    let count = if requested.is_finite() { requested.clamp(2.0, 48.0) as u32 } else { 2 };
    let closed = sweep_mag == TAU;
    let mut pts = Vec::with_capacity(count as usize + 1);
    for i in 0..=count {
        if closed && i == count {
            pts.push(pts[0]);
            continue;
        }
        let (sin, cos) = libm::sincos(start + sweep * f64::from(i) / f64::from(count));
        pts.push([center.x + radius * cos, center.y + radius * sin]);
    }
    pts
}

fn piece_points_world(piece: &FlatPiece) -> Vec<[f64; 2]> {
    match *piece {
        FlatPiece::Line(a, b) => vec![[a.x, a.y], [b.x, b.y]],
        FlatPiece::Arc { center, radius, start, end } => {
            let sweep = (end - start).rem_euclid(TAU);
            sample_arc_world(center, radius, start, if sweep == 0.0 { TAU } else { sweep })
        }
        FlatPiece::Circle { center, radius } => sample_arc_world(center, radius, 0.0, TAU),
        FlatPiece::Polyline(ref pts) => pts.iter().map(|p| [p.x, p.y]).collect(),
        FlatPiece::Spline { degree, ref control_points, .. } => {
            FlatPiece::sample_spline(degree, control_points, 12).into_iter().map(|p| [p.x, p.y]).collect()
        }
    }
}

/// Deterministic FNV-1a 64-bit digest of the profile for canvas refit detection.
fn profile_hash(profile: &NestProfile) -> u64 {
    let bytes = serde_json::to_vec(profile).unwrap_or_default();
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn export_groups(groups: &[NestPreviewGroup], profile: &NestProfile, folder: &Path) -> Result<(), String> {
    std::fs::create_dir_all(folder).map_err(|err| format!("cannot create `{}`: {err}", folder.display()))?;
    let mut reports = Vec::with_capacity(groups.len());
    for (idx, group) in groups.iter().enumerate() {
        let group_dir = folder.join(format!("group-{}", idx + 1));
        let target = match profile.dxf.multi_sheet {
            MultiSheet::Separate => group_dir,
            MultiSheet::Single { .. } => group_dir.join("layout.dxf"),
        };
        write_nest_dxf(&group.result, &group.parts, profile, &target)?;
        reports.push(ExportGroupReport { material: &group.material, thickness: group.thickness, report: &group.report });
    }
    let json = serde_json::to_string_pretty(&reports).map_err(|err| format!("cannot serialize report: {err}"))?;
    let report_path = folder.join("nest-report.json");
    std::fs::write(&report_path, json).map_err(|err| format!("cannot write `{}`: {err}", report_path.display()))?;
    Ok(())
}

/// Builds a preview `MachineProfile` for the active sheet and runs `mcadr-cam` Dry Run simulation.
fn compute_cam_dry_run(group: &NestPreviewGroup, sheet: &SheetNest, profile: &NestProfile) -> Result<mcadr_cam::DryRunTrace, String> {
    let mut conditions = BTreeMap::new();
    conditions.insert(mcadr_cam::ContourClass::InnerSmall, "E002".into());
    conditions.insert(mcadr_cam::ContourClass::InnerLarge, "E002".into());
    conditions.insert(mcadr_cam::ContourClass::Outer, "E003".into());
    let margin = profile.sheet.margin.min(5.0);
    let machine = mcadr_cam::MachineProfile {
        id: "preview-laser".into(),
        name: "Preview Laser".into(),
        machine_code: "PREVIEW".into(),
        dialect: mcadr_cam::MachineDialect::AmadaNc,
        work_area: mcadr_cam::WorkArea { max_x: profile.sheet.width.max(3070.0), max_y: profile.sheet.height.max(1550.0), g92_x: None, g92_y: None },
        edge_margins: mcadr_cam::EdgeMargins { left: margin, right: margin, bottom: margin, top: margin },
        clamp_zones: Vec::new(),
        capabilities: mcadr_cam::MachineCapabilities {
            use_circle_macro_g112: true,
            arc_format: mcadr_cam::ArcFormat::Radius,
            kerf_mode: mcadr_cam::KerfMode::Hardware,
            micro_joint_mode: mcadr_cam::MicroJointMode::ContourSplit,
            supports_engraving: false,
        },
        common_cut: mcadr_cam::CommonCutRules::default(),
        tip_up: mcadr_cam::TipUpRules::default(),
        materials: vec![mcadr_cam::MaterialTech {
            material: group.material.clone(),
            thickness: group.thickness.max(0.1),
            controller_table: "PREVIEW".into(),
            material_code: None,
            kerf_width: profile.kerf.max(0.2),
            small_hole_max_diameter: 15.0,
            conditions,
            inner_lead_in: mcadr_cam::LeadRule {
                kind: mcadr_cam::LeadKind::Line,
                length: 1.0,
                min_length: Some(0.5),
                angle_deg: 90.0,
                arc_radius: None,
            },
            outer_lead_in: mcadr_cam::LeadRule {
                kind: mcadr_cam::LeadKind::Line,
                length: 2.0,
                min_length: Some(0.8),
                angle_deg: 90.0,
                arc_radius: None,
            },
            lead_out: None,
            default_micro_joint_width: profile.bridges.width.max(0.4),
        }],
    };
    let input = mcadr_cam::PlanInput {
        program_name: "PREVIEW",
        parts: &group.parts,
        sheets: std::slice::from_ref(sheet),
        sheet_width: profile.sheet.width,
        sheet_height: profile.sheet.height,
        material: &group.material,
        thickness: group.thickness.max(0.1),
        source_hashes: BTreeMap::new(),
    };
    let program = mcadr_cam::plan_program(&input, &machine).map_err(|e| e.to_string())?;
    let validated = mcadr_cam::validate_toolpath(program, &machine).map_err(|e| e.to_string())?;
    mcadr_cam::simulate_sheet(&validated, 0).map_err(|e| e.to_string())
}
