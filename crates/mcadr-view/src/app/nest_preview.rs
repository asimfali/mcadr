//! Interactive 2D DXF nesting preview embedded inside the Flat pattern pane.

use std::collections::BTreeMap;
use std::f64::consts::TAU;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};

use mcadr_math::Vec2;
use mcadr_nest::{CutLayout, FillMode, MultiSheet, NestProfile, NestReport, NestResult, PartBlank, PlacedBlank, write_nest_dxf};
use mcadr_ops::FlatPiece;
use serde::Serialize;

use crate::canvas::Canvas;
use crate::i18n::I18n;
use crate::settings::NestSettings;

const SHEET_FILL: egui::Color32 = egui::Color32::WHITE;
const SHEET_BORDER: egui::Color32 = egui::Color32::from_rgb(120, 125, 132);
const MARGIN_COLOR: egui::Color32 = egui::Color32::from_rgb(165, 170, 178);
const CUT_COLOR: egui::Color32 = egui::Color32::from_rgb(24, 26, 30);
const COMMON_CUT_COLOR: egui::Color32 = egui::Color32::from_rgb(215, 45, 35);
const INNER_COLOR: egui::Color32 = egui::Color32::from_rgb(20, 130, 95);
const BEND_COLOR: egui::Color32 = egui::Color32::from_rgb(50, 105, 200);
const BRIDGE_COLOR: egui::Color32 = egui::Color32::from_rgb(225, 145, 0);
const HOVER_FILL: egui::Color32 = egui::Color32::from_rgba_premultiplied(40, 120, 220, 35);
const LABEL_COLOR: egui::Color32 = egui::Color32::from_rgb(55, 60, 70);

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
    computed_profile: Option<NestProfile>,
    want_compute: bool,
    auto_triggered: bool,
    dxf_folder: Option<(PathBuf, Vec<PartBlank>, Vec<String>)>,
    load_error: Option<String>,
    export_status: Option<Result<PathBuf, String>>,
    open_error: Option<String>,
}

impl NestPreview {
    /// Marks that nesting should be recomputed on the next frame if no run is currently pending.
    pub(super) fn trigger_compute(&mut self) {
        if self.pending.is_none() {
            self.want_compute = true;
        }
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

        // Active part names come either from an imported DXF folder or from the open 3D model.
        let active_names: Vec<String> = match &self.dxf_folder {
            Some((_, parts, _)) => parts.iter().map(|p| p.id.clone()).collect(),
            None => flat_names.to_vec(),
        };

        // Sync part counts with the active parts list.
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

        // Poll background nesting computation.
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(res) => {
                    let profile = self.in_flight_profile.take();
                    if res.is_ok() {
                        self.computed_profile = profile;
                        self.group_index = 0;
                        self.sheet_index = 0;
                        self.fitted_key = None;
                        self.export_status = None;
                    }
                    self.computed = Some(res);
                    self.pending = None;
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
        let mut switch_to_model = false;

        if active_names.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(24.0);
                ui.label(i18n.t("nest-preview-no-parts", "No sheet-metal flat patterns to nest."));
                ui.add_space(8.0);
                if ui.button(i18n.t("nest-preview-load-folder", "DXF folder…")).clicked() {
                    pick_dxf_folder = true;
                }
                if let Some(err) = &self.load_error {
                    ui.add_space(6.0);
                    ui.colored_label(ui.visuals().error_fg_color, err);
                }
            });
            if pick_dxf_folder {
                self.pick_and_load_dxf_folder(&selected_profile, doc_path);
            }
            return actions;
        }

        // Auto-trigger once when first shown with available parts.
        if !self.auto_triggered && self.computed.is_none() && self.pending.is_none() {
            self.auto_triggered = true;
            self.want_compute = true;
        }

        // Top toolbar.
        let mut run_now = false;
        ui.horizontal_wrapped(|ui| {
            if ui.button(i18n.t("nest-preview-load-folder", "DXF folder…")).clicked() {
                pick_dxf_folder = true;
            }
            if let Some((dir, _, _)) = &self.dxf_folder {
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
                        self.want_compute = true;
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
                            if ui.add(egui::DragValue::new(count).range(0..=100_000)).changed() {
                                self.want_compute = true;
                            }
                            ui.end_row();
                        }
                    });
                }
            });

            if ui
                .add_enabled(!flat_names.is_empty() && self.pending.is_none(), egui::Button::new(i18n.t("nest-preview-run", "Recalculate")))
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
                                self.fitted_key = None;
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
                        self.fitted_key = None;
                    }
                    ui.label(format!("{} {} / {sheet_count}", i18n.t("nest-preview-sheet", "Sheet"), self.sheet_index + 1));
                    if ui.add_enabled(self.sheet_index + 1 < sheet_count, egui::Button::new(">")).clicked() {
                        self.sheet_index += 1;
                        self.fitted_key = None;
                    }
                }

                if ui.button(i18n.t("nest-preview-fit", "Fit")).clicked() {
                    self.fitted_key = None;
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
        if switch_to_model {
            self.dxf_folder = None;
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

        // Metrics, legend, and interactive canvas.
        let Some(Ok(groups)) = &self.computed else {
            return actions;
        };
        let Some(group) = groups.get(self.group_index) else {
            return actions;
        };
        let profile = self.computed_profile.as_ref().unwrap_or(&selected_profile);

        // Metrics & color legend strip.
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
            legend_dot(ui, CUT_COLOR, i18n.t("nest-preview-legend-cut", "Cut"));
            legend_dot(ui, COMMON_CUT_COLOR, i18n.t("nest-preview-legend-common", "Common cut"));
            legend_dot(ui, INNER_COLOR, i18n.t("nest-preview-legend-inner", "Inner"));
            legend_dot(ui, BEND_COLOR, i18n.t("nest-preview-legend-bend", "Bend"));
            legend_dot(ui, BRIDGE_COLOR, i18n.t("nest-preview-legend-bridge", "Bridge"));
        });

        let Some(sheet) = group.result.sheets.get(self.sheet_index) else {
            return actions;
        };
        let Some(layout) = group.layouts.get(self.sheet_index) else {
            return actions;
        };

        let sheet_w = profile.sheet.width;
        let sheet_h = profile.sheet.height;
        let margin = profile.sheet.margin;
        let fit_key = (self.group_index, self.sheet_index, profile_hash(profile));

        let (rect, r) = ui.allocate_exact_size(ui.available_size(), egui::Sense::click_and_drag());
        if self.fitted_key != Some(fit_key) || r.double_clicked() {
            self.canvas.fit([sheet_w, sheet_h], rect);
            self.fitted_key = Some(fit_key);
        }
        self.canvas.navigate(ui, &r, f64::MIN_POSITIVE..=f64::MAX);

        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, crate::flat::PAPER);
        let screen = |q: [f64; 2]| self.canvas.screen(rect, q);
        let pt = |p: Vec2| screen([p.x, p.y]);

        // Sheet outline.
        let sheet_rect = egui::Rect::from_two_pos(screen([0.0, 0.0]), screen([sheet_w, sheet_h]));
        painter.rect_filled(sheet_rect, 0.0, SHEET_FILL);
        painter.rect_stroke(sheet_rect, 0.0, egui::Stroke::new(1.5, SHEET_BORDER), egui::StrokeKind::Inside);

        // Dashed inner margin rectangle.
        if margin > 0.0 && sheet_w > 2.0 * margin && sheet_h > 2.0 * margin {
            let m = [
                screen([margin, margin]),
                screen([sheet_w - margin, margin]),
                screen([sheet_w - margin, sheet_h - margin]),
                screen([margin, sheet_h - margin]),
                screen([margin, margin]),
            ];
            crate::draw::dashed(&painter, &m, egui::Stroke::new(1.0, MARGIN_COLOR), 6.0, 4.0);
        }

        // Compute placed part bounding boxes and find hovered part (smallest area wins).
        let pointer = r.hover_pos();
        let mut part_boxes = Vec::with_capacity(sheet.parts.len());
        let mut hovered: Option<(usize, f32)> = None;
        for (idx, placed) in sheet.parts.iter().enumerate() {
            let Some(blank) = group.parts.get(placed.part) else {
                continue;
            };
            let Ok([lo, hi]) = (PlacedBlank { blank, pose: placed.pose }).bounds() else {
                continue;
            };
            let srect = egui::Rect::from_two_pos(pt(lo), pt(hi));
            if let Some(pos) = pointer
                && srect.contains(pos)
            {
                let area = srect.width().max(0.0) * srect.height().max(0.0);
                if hovered.is_none_or(|(_, best)| area < best) {
                    hovered = Some((idx, area));
                }
            }
            part_boxes.push((idx, blank, placed, lo, hi, srect));
        }

        // Subtle highlight under curves for hovered part.
        if let Some((hover_idx, _)) = hovered
            && let Some((_, _, _, _, _, srect)) = part_boxes.iter().find(|(idx, ..)| *idx == hover_idx)
        {
            painter.rect_filled(*srect, 0.0, HOVER_FILL);
        }

        // Inner curves.
        for part_cuts in &layout.parts {
            for curve in &part_cuts.inner {
                let pts = piece_points(curve, &screen);
                if pts.len() >= 2 {
                    painter.add(egui::Shape::line(pts, egui::Stroke::new(1.2, INNER_COLOR)));
                }
            }
        }

        // Bend lines.
        for placed in &sheet.parts {
            let Some(blank) = group.parts.get(placed.part) else {
                continue;
            };
            for bend in (PlacedBlank { blank, pose: placed.pose }).bends() {
                let pts = piece_points(&bend.curve, &screen);
                if pts.len() >= 2 {
                    crate::draw::dashed(&painter, &pts, egui::Stroke::new(1.1, BEND_COLOR), 7.0, 4.0);
                }
            }
        }

        // Outer cut curves.
        for part_cuts in &layout.parts {
            for curve in &part_cuts.outer {
                let pts = piece_points(curve, &screen);
                if pts.len() >= 2 {
                    painter.add(egui::Shape::line(pts, egui::Stroke::new(1.5, CUT_COLOR)));
                }
            }
        }

        // Shared / common cuts.
        for shared in &layout.shared {
            painter.line_segment([pt(shared.from), pt(shared.to)], egui::Stroke::new(2.3, COMMON_CUT_COLOR));
        }

        // Bridges with midpoint marker for visibility when zoomed out.
        for bridge in &layout.bridges {
            let a = pt(bridge.from);
            let b = pt(bridge.to);
            painter.line_segment([a, b], egui::Stroke::new(3.2, BRIDGE_COLOR));
            let mid = egui::pos2((a.x + b.x) * 0.5, (a.y + b.y) * 0.5);
            painter.circle_filled(mid, 3.0, BRIDGE_COLOR);
        }

        // Part labels inside sufficiently large screen boxes.
        for (_, blank, _, _, _, srect) in &part_boxes {
            if srect.width() >= 24.0 && srect.height() >= 12.0 {
                painter.text(srect.center(), egui::Align2::CENTER_CENTER, &blank.id, egui::FontId::proportional(11.0), LABEL_COLOR);
            }
        }

        // Bottom-left sheet dimensions overlay.
        painter.text(
            rect.left_bottom() + egui::vec2(8.0, -8.0),
            egui::Align2::LEFT_BOTTOM,
            format!("{sheet_w:.0} × {sheet_h:.0} mm"),
            egui::FontId::proportional(13.0),
            CUT_COLOR,
        );

        // Tooltip for hovered part.
        if let Some((hover_idx, _)) = hovered
            && let Some((_, blank, placed, lo, hi, _)) = part_boxes.iter().find(|(idx, ..)| *idx == hover_idx)
        {
            let w = hi.x - lo.x;
            let h = hi.y - lo.y;
            let mirror = if placed.pose.mirror { ", mirror" } else { "" };
            r.on_hover_text(format!("{}\n{w:.1} × {h:.1} mm\n{:.1}°{mirror}", blank.id, placed.pose.angle_deg));
        }

        actions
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

fn legend_dot(ui: &mut egui::Ui, color: egui::Color32, label: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let (rect, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
        ui.painter().circle_filled(rect.center(), 4.0, color);
        ui.label(label);
    });
}

fn piece_points(piece: &FlatPiece, screen: &impl Fn([f64; 2]) -> egui::Pos2) -> Vec<egui::Pos2> {
    let point = |p: Vec2| screen([p.x, p.y]);
    match *piece {
        FlatPiece::Line(a, b) => vec![point(a), point(b)],
        FlatPiece::Arc { center, radius, start, end } => {
            let sweep = (end - start).rem_euclid(TAU);
            crate::drawing::arc_points([center.x, center.y], radius, start, if sweep == 0.0 { TAU } else { sweep }, screen)
        }
        FlatPiece::Circle { center, radius } => crate::drawing::arc_points([center.x, center.y], radius, 0.0, TAU, screen),
        FlatPiece::Polyline(ref pts) => pts.iter().copied().map(point).collect(),
        FlatPiece::Spline { degree, ref control_points, .. } => FlatPiece::sample_spline(degree, control_points, 12).into_iter().map(point).collect(),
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
