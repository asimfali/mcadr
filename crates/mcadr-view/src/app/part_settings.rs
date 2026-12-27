//! Part tab of the Settings window: sketch grid, fillet/chamfer presets and DXF nesting profiles.

use std::path::Path;

use mcadr_nest::{FillMode, MultiSheet, NestProfile, RotationMode};

use crate::i18n::I18n;
use crate::presets::ChamferPreset;
use crate::settings::{self, FlatBendLineStyle, FlatDisplaySettings, NestSettings, PartGrid, RoundingSettings};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct PartSettingsResult {
    pub grid_changed: bool,
    pub presets_changed: bool,
    pub nesting_changed: bool,
    pub rounding_changed: bool,
    pub flat_display_changed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PartSettingsSection {
    Grid,
    Rounding,
    FilletsChamfers,
    FlatPattern,
    NestSheet,
    NestBridges,
    NestRotationFill,
    NestCassette,
    NestDxf,
}

impl PartSettingsSection {
    fn label(self, i18n: &I18n) -> &str {
        match self {
            Self::Grid => i18n.t("part-settings-sec-grid", "Sketch grid"),
            Self::Rounding => i18n.t("part-settings-sec-rounding", "Rounding"),
            Self::FilletsChamfers => i18n.t("part-settings-sec-presets", "Fillets & chamfers"),
            Self::FlatPattern => i18n.t("part-settings-sec-flat", "Flat pattern"),
            Self::NestSheet => i18n.t("part-settings-sec-nest-sheet", "Sheet & clearances"),
            Self::NestBridges => i18n.t("part-settings-sec-nest-bridges", "Bridges"),
            Self::NestRotationFill => i18n.t("part-settings-sec-nest-rotation", "Rotation & fill"),
            Self::NestCassette => i18n.t("part-settings-sec-nest-cassette", "Cassettes"),
            Self::NestDxf => i18n.t("part-settings-sec-nest-dxf", "DXF output & layers"),
        }
    }

    fn is_nesting(self) -> bool {
        matches!(self, Self::NestSheet | Self::NestBridges | Self::NestRotationFill | Self::NestCassette | Self::NestDxf)
    }
}

const NESTING_SECTIONS: &[PartSettingsSection] = &[
    PartSettingsSection::NestSheet,
    PartSettingsSection::NestBridges,
    PartSettingsSection::NestRotationFill,
    PartSettingsSection::NestCassette,
    PartSettingsSection::NestDxf,
];

const SHEET_PRESETS: &[(f64, f64, &str)] = &[(1000.0, 2000.0, "1000×2000"), (1250.0, 2500.0, "1250×2500"), (1500.0, 3000.0, "1500×3000")];

pub(super) struct PartSettings {
    section: PartSettingsSection,
    grid_step: String,
    fillet_text: String,
    chamfer_text: String,
    rounding_name: String,
    rounding_step: String,
    profile_name: String,
    draft: NestProfile,
    status: Option<Result<(), String>>,
}

impl PartSettings {
    fn new(grid: &PartGrid, fillet_presets: &[f64], chamfer_presets: &[ChamferPreset], nesting: &NestSettings, rounding: &RoundingSettings) -> Self {
        Self {
            section: PartSettingsSection::Grid,
            grid_step: settings::point(grid.step_mm),
            fillet_text: settings::format_fillet_presets(fillet_presets),
            chamfer_text: settings::format_chamfer_presets(chamfer_presets),
            rounding_name: rounding.active.clone(),
            rounding_step: settings::point(rounding.active_step_mm()),
            profile_name: nesting.active.clone(),
            draft: nesting.active_profile(),
            status: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn show(
        slot: &mut Option<Self>,
        ui: &mut egui::Ui,
        i18n: &I18n,
        grid: &mut PartGrid,
        fillet_presets: &mut Vec<f64>,
        chamfer_presets: &mut Vec<ChamferPreset>,
        nesting: &mut NestSettings,
        rounding: &mut RoundingSettings,
        flat_display: &mut FlatDisplaySettings,
        settings_path: Option<&Path>,
    ) -> PartSettingsResult {
        let state = slot.get_or_insert_with(|| Self::new(grid, fillet_presets, chamfer_presets, nesting, rounding));
        let mut result = PartSettingsResult::default();

        egui::Panel::left("part-settings-tree").resizable(true).default_size(195.0).min_size(150.0).show(ui, |ui| {
            egui::ScrollArea::vertical().id_salt("part-settings-tree-scroll").show(ui, |ui| {
                for sec in
                    [PartSettingsSection::Grid, PartSettingsSection::Rounding, PartSettingsSection::FilletsChamfers, PartSettingsSection::FlatPattern]
                {
                    if ui.selectable_value(&mut state.section, sec, sec.label(i18n)).clicked() {
                        state.status = None;
                    }
                }
                ui.separator();
                let header = i18n.t("part-settings-tree-nesting", "DXF nesting");
                egui::CollapsingHeader::new(header).id_salt("part-settings-tree-nesting").default_open(true).show(ui, |ui| {
                    for &sec in NESTING_SECTIONS {
                        if ui.selectable_value(&mut state.section, sec, sec.label(i18n)).clicked() {
                            state.status = None;
                        }
                    }
                });
            });
        });

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().id_salt("part-settings-content").auto_shrink([false, false]).show(ui, |ui| {
                if state.section.is_nesting() {
                    if state.show_nesting_bar(ui, i18n, nesting, settings_path) {
                        result.nesting_changed = true;
                    }
                    ui.separator();
                }

                match state.section {
                    PartSettingsSection::Grid => {
                        if state.show_grid(ui, i18n, grid, settings_path) {
                            result.grid_changed = true;
                        }
                    }
                    PartSettingsSection::Rounding => {
                        if state.show_rounding(ui, i18n, rounding, settings_path) {
                            result.rounding_changed = true;
                        }
                    }
                    PartSettingsSection::FilletsChamfers => {
                        if state.show_presets(ui, i18n, fillet_presets, chamfer_presets, settings_path) {
                            result.presets_changed = true;
                        }
                    }
                    PartSettingsSection::FlatPattern => {
                        if state.show_flat_display(ui, i18n, flat_display, settings_path) {
                            result.flat_display_changed = true;
                        }
                    }
                    PartSettingsSection::NestSheet => state.show_nest_sheet(ui, i18n),
                    PartSettingsSection::NestBridges => state.show_nest_bridges(ui, i18n),
                    PartSettingsSection::NestRotationFill => state.show_nest_rotation_fill(ui, i18n),
                    PartSettingsSection::NestCassette => state.show_nest_cassette(ui, i18n),
                    PartSettingsSection::NestDxf => state.show_nest_dxf(ui, i18n),
                }

                if let Some(status) = &state.status {
                    ui.add_space(6.0);
                    match status {
                        Ok(()) => {
                            ui.weak(i18n.t("part-settings-saved", "Saved"));
                        }
                        Err(error) => {
                            ui.colored_label(ui.visuals().error_fg_color, error);
                        }
                    }
                }
            });
        });

        result
    }

    fn persist_grid(grid: &PartGrid, settings_path: Option<&Path>, i18n: &I18n) -> Result<(), String> {
        let Some(path) = settings_path else {
            return Err(i18n.t("presets-no-file", "The settings file is not found").to_owned());
        };
        settings::save(path, &[("part_grid".into(), settings::part_grid_json(grid))])
    }

    fn persist_nesting(nesting: &NestSettings, settings_path: Option<&Path>, i18n: &I18n) -> Result<(), String> {
        let Some(path) = settings_path else {
            return Err(i18n.t("presets-no-file", "The settings file is not found").to_owned());
        };
        settings::save_nesting(path, nesting)
    }

    fn persist_rounding(rounding: &RoundingSettings, settings_path: Option<&Path>, i18n: &I18n) -> Result<(), String> {
        let Some(path) = settings_path else {
            return Err(i18n.t("presets-no-file", "The settings file is not found").to_owned());
        };
        settings::save_rounding(path, rounding)
    }

    fn persist_flat_display(flat_display: &FlatDisplaySettings, settings_path: Option<&Path>, i18n: &I18n) -> Result<(), String> {
        let Some(path) = settings_path else {
            return Err(i18n.t("presets-no-file", "The settings file is not found").to_owned());
        };
        settings::save(path, &[(settings::FLAT_DISPLAY.into(), settings::flat_display_json(flat_display))])
    }

    fn show_flat_display(&mut self, ui: &mut egui::Ui, i18n: &I18n, flat_display: &mut FlatDisplaySettings, settings_path: Option<&Path>) -> bool {
        let mut changed = false;
        ui.heading(PartSettingsSection::FlatPattern.label(i18n));
        ui.add_space(4.0);

        let style_label = |style: FlatBendLineStyle| match style {
            FlatBendLineStyle::DashDoubleDot => i18n.t("part-settings-line-dash-double-dot", "Dash double-dot"),
            FlatBendLineStyle::Dashed => i18n.t("part-settings-line-dashed", "Dashed"),
            FlatBendLineStyle::DashDot => i18n.t("part-settings-line-dash-dot", "Dash-dot"),
            FlatBendLineStyle::Solid => i18n.t("part-settings-line-solid", "Solid"),
        };
        let styles = [FlatBendLineStyle::DashDoubleDot, FlatBendLineStyle::Dashed, FlatBendLineStyle::DashDot, FlatBendLineStyle::Solid];

        egui::Grid::new("part-settings-flat-display").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label(i18n.t("part-settings-flat-bend-up", "Bend up line"));
            egui::ComboBox::from_id_salt("part-settings-flat-bend-up-combo").selected_text(style_label(flat_display.bend_up)).show_ui(ui, |ui| {
                for style in styles {
                    if ui.selectable_value(&mut flat_display.bend_up, style, style_label(style)).changed() {
                        changed = true;
                    }
                }
            });
            ui.end_row();

            ui.label(i18n.t("part-settings-flat-bend-down", "Bend down line"));
            egui::ComboBox::from_id_salt("part-settings-flat-bend-down-combo").selected_text(style_label(flat_display.bend_down)).show_ui(ui, |ui| {
                for style in styles {
                    if ui.selectable_value(&mut flat_display.bend_down, style, style_label(style)).changed() {
                        changed = true;
                    }
                }
            });
            ui.end_row();
        });

        if changed {
            self.status = Some(Self::persist_flat_display(flat_display, settings_path, i18n));
        }
        changed
    }

    fn show_rounding(&mut self, ui: &mut egui::Ui, i18n: &I18n, rounding: &mut RoundingSettings, settings_path: Option<&Path>) -> bool {
        let mut changed = false;
        ui.heading(PartSettingsSection::Rounding.label(i18n));
        ui.weak(i18n.t("part-settings-rounding-hint", "Named rounding profiles for imported and traced dimensions (0 disables rounding)"));
        ui.add_space(6.0);

        let names = rounding.profile_names();
        ui.horizontal(|ui| {
            ui.label(i18n.t("part-settings-rounding-profile", "Profile"));
            let mut selected = rounding.active.clone();
            egui::ComboBox::from_id_salt("part-settings-rounding-combo").selected_text(&selected).show_ui(ui, |ui| {
                for n in &names {
                    let step = rounding.profiles.get(n).copied().unwrap_or(0.0);
                    ui.selectable_value(&mut selected, n.clone(), format!("{n} ({step} mm)"));
                }
            });
            if selected != rounding.active {
                rounding.active = selected.clone();
                self.rounding_name = selected;
                self.rounding_step = settings::point(rounding.active_step_mm());
                self.status = Some(Self::persist_rounding(rounding, settings_path, i18n));
                changed = true;
            }
        });

        ui.add_space(4.0);
        egui::Grid::new("part-settings-rounding-grid").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label(i18n.t("part-settings-rounding-name", "Profile name"));
            ui.add(egui::TextEdit::singleline(&mut self.rounding_name).desired_width(180.0));
            ui.end_row();
            ui.label(i18n.t("part-settings-rounding-step", "Rounding step, mm"));
            ui.add(egui::TextEdit::singleline(&mut self.rounding_step).desired_width(120.0));
            ui.end_row();
        });

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button(i18n.t("part-settings-save", "Save")).clicked() {
                let name = self.rounding_name.trim().to_string();
                let step = crate::number::parse(self.rounding_step.trim()).filter(|v| v.is_finite() && (0.0..=1000.0).contains(v));
                match (name.is_empty(), step) {
                    (true, _) => {
                        self.status = Some(Err(i18n.t("part-settings-rounding-bad-name", "Enter a profile name").to_owned()));
                    }
                    (false, None) => {
                        self.status = Some(Err(i18n.t("part-settings-rounding-bad-step", "Enter a step from 0 to 1000 mm").to_owned()));
                    }
                    (false, Some(v)) => {
                        rounding.profiles.insert(name.clone(), v);
                        rounding.active = name;
                        self.rounding_step = settings::point(v);
                        self.status = Some(Self::persist_rounding(rounding, settings_path, i18n));
                        changed = true;
                    }
                }
            }
            if ui.add_enabled(rounding.profiles.len() > 1, egui::Button::new(i18n.t("part-settings-rounding-delete", "Delete"))).clicked() {
                rounding.profiles.remove(&rounding.active);
                if let Some(first) = rounding.profiles.keys().next().cloned() {
                    rounding.active = first.clone();
                    self.rounding_name = first;
                    self.rounding_step = settings::point(rounding.active_step_mm());
                }
                self.status = Some(Self::persist_rounding(rounding, settings_path, i18n));
                changed = true;
            }
        });
        changed
    }

    fn show_grid(&mut self, ui: &mut egui::Ui, i18n: &I18n, grid: &mut PartGrid, settings_path: Option<&Path>) -> bool {
        let mut changed = false;
        let mut apply_step = false;

        ui.heading(PartSettingsSection::Grid.label(i18n));
        ui.add_space(4.0);

        egui::Grid::new("part-settings-grid").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label(i18n.t("settings-grid-step", "Grid step, mm"));
            let response = ui.add(egui::TextEdit::singleline(&mut self.grid_step).desired_width(120.0));
            let enter = response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            let blur_changed = response.lost_focus() && self.grid_step.trim() != settings::point(grid.step_mm);
            if enter || blur_changed {
                apply_step = true;
            }
            ui.end_row();
        });

        ui.add_space(4.0);
        if ui.checkbox(&mut grid.snap, i18n.t("settings-grid-snap", "Snap to grid")).changed() {
            self.status = Some(Self::persist_grid(grid, settings_path, i18n));
            changed = true;
        }
        if ui.checkbox(&mut grid.enabled, i18n.t("part-settings-grid-enabled", "Enable grid by default")).changed() {
            self.status = Some(Self::persist_grid(grid, settings_path, i18n));
            changed = true;
        }

        ui.add_space(6.0);
        if ui.button(i18n.t("part-settings-save", "Save")).clicked() {
            apply_step = true;
        }

        if apply_step {
            match crate::number::parse(&self.grid_step).filter(|v| (settings::MIN_GRID_STEP_MM..=settings::MAX_GRID_STEP_MM).contains(v)) {
                Some(step) => {
                    grid.step_mm = step;
                    self.grid_step = settings::point(step);
                    self.status = Some(Self::persist_grid(grid, settings_path, i18n));
                    changed = true;
                }
                None => {
                    self.status = Some(Err(settings::GRID_STEP_PROBLEM.to_owned()));
                }
            }
        }

        changed
    }

    fn show_presets(
        &mut self,
        ui: &mut egui::Ui,
        i18n: &I18n,
        fillet_presets: &mut Vec<f64>,
        chamfer_presets: &mut Vec<ChamferPreset>,
        settings_path: Option<&Path>,
    ) -> bool {
        let mut save_requested = false;

        ui.heading(PartSettingsSection::FilletsChamfers.label(i18n));
        ui.add_space(4.0);

        egui::Grid::new("part-settings-presets").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label(i18n.t("settings-fillet-presets", "Fillet presets"));
            let r = ui.add(egui::TextEdit::singleline(&mut self.fillet_text).desired_width(260.0));
            if r.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                save_requested = true;
            }
            ui.end_row();

            ui.label("");
            ui.weak(i18n.t("part-settings-fillet-hint", "Radii separated by ';', e.g.: 2; 5"));
            ui.end_row();

            ui.label(i18n.t("settings-chamfer-presets", "Chamfer presets"));
            let r = ui.add(egui::TextEdit::singleline(&mut self.chamfer_text).desired_width(260.0));
            if r.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                save_requested = true;
            }
            ui.end_row();

            ui.label("");
            ui.weak(i18n.t("part-settings-chamfer-hint", "Sizes separated by ';', e.g.: 2; 1.5x2.5; 2x30°"));
            ui.end_row();
        });

        ui.add_space(6.0);
        if ui.button(i18n.t("part-settings-save", "Save")).clicked() {
            save_requested = true;
        }

        if !save_requested {
            return false;
        }

        let parsed_fillets = match settings::parse_fillet_presets_text(&self.fillet_text) {
            Ok(v) => v,
            Err(err) => {
                self.status = Some(Err(err));
                return false;
            }
        };
        let parsed_chamfers = match settings::parse_chamfer_presets_text(&self.chamfer_text, i18n) {
            Ok(v) => v,
            Err(err) => {
                self.status = Some(Err(err));
                return false;
            }
        };

        *fillet_presets = parsed_fillets;
        *chamfer_presets = parsed_chamfers;
        self.fillet_text = settings::format_fillet_presets(fillet_presets);
        self.chamfer_text = settings::format_chamfer_presets(chamfer_presets);

        self.status = Some(match settings_path {
            Some(path) => settings::save(
                path,
                &[
                    ("fillet_presets".into(), settings::fillet_json(fillet_presets)),
                    ("chamfer_presets".into(), settings::chamfer_json(chamfer_presets)),
                ],
            ),
            None => Err(i18n.t("presets-no-file", "The settings file is not found").to_owned()),
        });
        true
    }

    fn show_nesting_bar(&mut self, ui: &mut egui::Ui, i18n: &I18n, nesting: &mut NestSettings, settings_path: Option<&Path>) -> bool {
        let mut changed = false;
        let mut switch_to = None;

        ui.horizontal_wrapped(|ui| {
            ui.label(i18n.t("part-settings-nest-profile", "Profile"));
            egui::ComboBox::from_id_salt("part-settings-nest-profile-combo").selected_text(&nesting.active).show_ui(ui, |ui| {
                for name in nesting.profiles.keys() {
                    if ui.selectable_label(*name == nesting.active, name).clicked() && *name != nesting.active {
                        switch_to = Some(name.clone());
                    }
                }
            });

            ui.label(i18n.t("part-settings-nest-name", "Name"));
            ui.add(egui::TextEdit::singleline(&mut self.profile_name).desired_width(150.0));

            if ui.button(i18n.t("part-settings-nest-save", "Save profile")).clicked() {
                let name = self.profile_name.trim().to_owned();
                if name.is_empty() {
                    self.status = Some(Err(i18n.t("part-settings-nest-name-empty", "Profile name cannot be empty").to_owned()));
                } else if let Err(err) = self.draft.validate() {
                    self.status = Some(Err(err));
                } else {
                    nesting.profiles.insert(name.clone(), self.draft.clone());
                    nesting.active = name.clone();
                    self.profile_name = name;
                    self.status = Some(Self::persist_nesting(nesting, settings_path, i18n));
                    changed = true;
                }
            }

            if ui.button(i18n.t("part-settings-nest-new", "New")).clicked() {
                let name = unique_profile_name(nesting);
                let profile = self.draft.clone();
                if let Err(err) = profile.validate() {
                    self.status = Some(Err(err));
                } else {
                    nesting.profiles.insert(name.clone(), profile);
                    nesting.active = name.clone();
                    self.profile_name = name;
                    self.status = Some(Self::persist_nesting(nesting, settings_path, i18n));
                    changed = true;
                }
            }

            let can_delete = nesting.profiles.len() > 1;
            if ui.add_enabled(can_delete, egui::Button::new(i18n.t("part-settings-nest-delete", "Delete"))).clicked() {
                nesting.profiles.remove(&nesting.active);
                if let Some((next_name, next_profile)) = nesting.profiles.iter().next() {
                    nesting.active = next_name.clone();
                    self.profile_name = next_name.clone();
                    self.draft = next_profile.clone();
                }
                self.status = Some(Self::persist_nesting(nesting, settings_path, i18n));
                changed = true;
            }
        });

        if let Some(selected) = switch_to
            && let Some(profile) = nesting.profiles.get(&selected).cloned()
        {
            nesting.active = selected.clone();
            self.profile_name = selected;
            self.draft = profile;
            self.status = Some(Self::persist_nesting(nesting, settings_path, i18n));
            changed = true;
        }

        changed
    }

    fn show_nest_sheet(&mut self, ui: &mut egui::Ui, i18n: &I18n) {
        ui.heading(PartSettingsSection::NestSheet.label(i18n));
        ui.add_space(4.0);

        ui.horizontal_wrapped(|ui| {
            ui.label(i18n.t("part-settings-nest-sheet-presets", "Standard sheets"));
            for &(w, h, label) in SHEET_PRESETS {
                if ui.button(label).clicked() {
                    self.draft.sheet.width = w;
                    self.draft.sheet.height = h;
                }
            }
        });
        ui.add_space(4.0);

        egui::Grid::new("part-settings-nest-sheet").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label(i18n.t("part-settings-nest-width", "Sheet width, mm"));
            ui.add(crate::number::drag(&mut self.draft.sheet.width).speed(1.0).range(1.0..=100_000.0));
            ui.end_row();

            ui.label(i18n.t("part-settings-nest-height", "Sheet height, mm"));
            ui.add(crate::number::drag(&mut self.draft.sheet.height).speed(1.0).range(1.0..=100_000.0));
            ui.end_row();

            ui.label(i18n.t("part-settings-nest-margin", "Sheet margin, mm"));
            ui.add(crate::number::drag(&mut self.draft.sheet.margin).speed(0.5).range(0.0..=10_000.0));
            ui.end_row();

            ui.label(i18n.t("part-settings-nest-gap", "Part gap, mm"));
            ui.add(crate::number::drag(&mut self.draft.gap).speed(0.5).range(0.0..=10_000.0));
            ui.end_row();

            ui.label(i18n.t("part-settings-nest-kerf", "Kerf width, mm"));
            ui.add(crate::number::drag(&mut self.draft.kerf).speed(0.05).range(0.0..=100.0));
            ui.end_row();
        });
    }

    fn show_nest_bridges(&mut self, ui: &mut egui::Ui, i18n: &I18n) {
        ui.heading(PartSettingsSection::NestBridges.label(i18n));
        ui.add_space(4.0);

        let bridges = &mut self.draft.bridges;
        let mut by_count = bridges.count.is_some();

        egui::Grid::new("part-settings-nest-bridges").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label(i18n.t("part-settings-nest-bridge-width", "Bridge width, mm"));
            ui.add(crate::number::drag(&mut bridges.width).speed(0.1).range(0.0..=100.0));
            ui.end_row();

            ui.label("");
            if ui.checkbox(&mut by_count, i18n.t("part-settings-nest-bridge-by-count", "Place by count")).changed() {
                bridges.count = if by_count { Some(1) } else { None };
            }
            ui.end_row();

            if let Some(count) = &mut bridges.count {
                ui.label(i18n.t("part-settings-nest-bridge-count", "Bridges per cut"));
                ui.add(egui::DragValue::new(count).range(1..=1000));
                ui.end_row();
            } else {
                ui.label(i18n.t("part-settings-nest-bridge-spacing", "Bridge spacing, mm"));
                ui.add(crate::number::drag(&mut bridges.spacing).speed(1.0).range(0.0..=100_000.0));
                ui.end_row();
            }

            ui.label(i18n.t("part-settings-nest-corner-clearance", "Corner clearance, mm"));
            ui.add(crate::number::drag(&mut bridges.corner_clearance).speed(0.5).range(0.0..=10_000.0));
            ui.end_row();

            ui.label(i18n.t("part-settings-nest-bend-clearance", "Bend clearance, mm"));
            ui.add(crate::number::drag(&mut bridges.bend_clearance).speed(0.5).range(0.0..=10_000.0));
            ui.end_row();

            ui.label("");
            ui.checkbox(&mut bridges.outer_contour, i18n.t("part-settings-nest-outer-contour", "Bridges on outer contour"));
            ui.end_row();

            if bridges.outer_contour {
                let mut has_limit = bridges.max_outer_part_size.is_some();
                if ui.checkbox(&mut has_limit, i18n.t("part-settings-nest-outer-max-size", "Small parts only, up to (mm)")).changed() {
                    bridges.max_outer_part_size = if has_limit { Some(100.0) } else { None };
                }
                if let Some(limit) = &mut bridges.max_outer_part_size {
                    ui.add(crate::number::drag(limit).speed(5.0).range(1.0..=100_000.0));
                } else {
                    ui.label("");
                }
                ui.end_row();
            }
        });
    }

    fn show_nest_rotation_fill(&mut self, ui: &mut egui::Ui, i18n: &I18n) {
        ui.heading(PartSettingsSection::NestRotationFill.label(i18n));
        ui.add_space(4.0);

        let rot_label = |mode: RotationMode| match mode {
            RotationMode::Fixed => i18n.t("part-settings-nest-rot-fixed", "Fixed (0°)"),
            RotationMode::HalfTurn => i18n.t("part-settings-nest-rot-half", "Half turn (0° / 180°)"),
            RotationMode::QuarterTurn => i18n.t("part-settings-nest-rot-quarter", "Quarter turn (90°)"),
            RotationMode::Step => i18n.t("part-settings-nest-rot-step", "Custom step"),
        };

        let fill_label = |fill: FillMode| match fill {
            FillMode::Exact => i18n.t("part-settings-nest-fill-exact", "Exact quantities"),
            FillMode::Kits { .. } => i18n.t("part-settings-nest-fill-kits", "Kits"),
            FillMode::Fill => i18n.t("part-settings-nest-fill-sheet", "Fill sheet"),
        };

        egui::Grid::new("part-settings-nest-rotation").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label(i18n.t("part-settings-nest-rot-mode", "Rotation mode"));
            egui::ComboBox::from_id_salt("part-settings-nest-rot-combo").selected_text(rot_label(self.draft.rotation.mode)).show_ui(ui, |ui| {
                for mode in [RotationMode::Fixed, RotationMode::HalfTurn, RotationMode::QuarterTurn, RotationMode::Step] {
                    ui.selectable_value(&mut self.draft.rotation.mode, mode, rot_label(mode));
                }
            });
            ui.end_row();

            if self.draft.rotation.mode == RotationMode::Step {
                ui.label(i18n.t("part-settings-nest-rot-step-deg", "Rotation step, deg"));
                ui.add(crate::number::drag(&mut self.draft.rotation.step_deg).speed(1.0).range(0.1..=360.0));
                ui.end_row();
            }

            ui.label("");
            ui.checkbox(&mut self.draft.rotation.mirror, i18n.t("part-settings-nest-mirror", "Allow mirroring"));
            ui.end_row();

            ui.label(i18n.t("part-settings-nest-fill-mode", "Fill mode"));
            egui::ComboBox::from_id_salt("part-settings-nest-fill-combo").selected_text(fill_label(self.draft.fill)).show_ui(ui, |ui| {
                if ui.selectable_label(matches!(self.draft.fill, FillMode::Exact), fill_label(FillMode::Exact)).clicked() {
                    self.draft.fill = FillMode::Exact;
                }
                if ui.selectable_label(matches!(self.draft.fill, FillMode::Kits { .. }), fill_label(FillMode::Kits { count: 1 })).clicked()
                    && !matches!(self.draft.fill, FillMode::Kits { .. })
                {
                    self.draft.fill = FillMode::Kits { count: 1 };
                }
                if ui.selectable_label(matches!(self.draft.fill, FillMode::Fill), fill_label(FillMode::Fill)).clicked() {
                    self.draft.fill = FillMode::Fill;
                }
            });
            ui.end_row();

            if let FillMode::Kits { count } = &mut self.draft.fill {
                ui.label(i18n.t("part-settings-nest-kits-count", "Kit count"));
                ui.add(egui::DragValue::new(count).range(1..=100_000));
                ui.end_row();
            }

            ui.label(i18n.t("part-settings-nest-weight-cut", "Weight: cut length"));
            ui.add(crate::number::drag(&mut self.draft.weights.cut_length).speed(0.1).range(0.0..=1000.0));
            ui.end_row();

            ui.label(i18n.t("part-settings-nest-weight-area", "Weight: sheet area"));
            ui.add(crate::number::drag(&mut self.draft.weights.sheet_area).speed(0.1).range(0.0..=1000.0));
            ui.end_row();

            ui.label(i18n.t("part-settings-nest-weight-ins", "Weight: insertions"));
            ui.add(crate::number::drag(&mut self.draft.weights.insertions).speed(0.1).range(0.0..=1000.0));
            ui.end_row();
        });
    }

    fn show_nest_cassette(&mut self, ui: &mut egui::Ui, i18n: &I18n) {
        ui.heading(PartSettingsSection::NestCassette.label(i18n));
        ui.add_space(4.0);

        let cassette = &mut self.draft.cassette;
        ui.checkbox(&mut cassette.enabled, i18n.t("part-settings-nest-cassette-enabled", "Enable cassettes"));
        ui.add_space(4.0);

        egui::Grid::new("part-settings-nest-cassette").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            let mut has_max_count = cassette.max_count.is_some();
            if ui.checkbox(&mut has_max_count, i18n.t("part-settings-nest-cassette-max-count", "Max parts per cassette")).changed() {
                cassette.max_count = if has_max_count { Some(10) } else { None };
            }
            if let Some(max_count) = &mut cassette.max_count {
                ui.add(egui::DragValue::new(max_count).range(1..=10_000));
            } else {
                ui.label("");
            }
            ui.end_row();

            let mut has_max_bend = cassette.max_bend_length.is_some();
            if ui.checkbox(&mut has_max_bend, i18n.t("part-settings-nest-cassette-max-bend", "Max bend length, mm")).changed() {
                cassette.max_bend_length = if has_max_bend { Some(1000.0) } else { None };
            }
            if let Some(max_bend) = &mut cassette.max_bend_length {
                ui.add(crate::number::drag(max_bend).speed(10.0).range(1.0..=100_000.0));
            } else {
                ui.label("");
            }
            ui.end_row();

            if ui.checkbox(&mut cassette.break_all_panels, i18n.t("part-settings-nest-cassette-all-panels", "Break all panels")).changed()
                && cassette.break_all_panels
            {
                cassette.break_panel = None;
            }
            ui.label("");
            ui.end_row();

            if !cassette.break_all_panels {
                let mut has_panel = cassette.break_panel.is_some();
                if ui.checkbox(&mut has_panel, i18n.t("part-settings-nest-cassette-panel", "Break panel index")).changed() {
                    cassette.break_panel = if has_panel { Some(0) } else { None };
                }
                if let Some(panel) = &mut cassette.break_panel {
                    ui.add(egui::DragValue::new(panel).range(0..=1000));
                } else {
                    ui.label("");
                }
                ui.end_row();
            }
        });
    }

    fn show_nest_dxf(&mut self, ui: &mut egui::Ui, i18n: &I18n) {
        ui.heading(PartSettingsSection::NestDxf.label(i18n));
        ui.add_space(4.0);

        let default_single = MultiSheet::Single { step_x: self.draft.sheet.width + 100.0, step_y: self.draft.sheet.height + 100.0, columns: None };
        let dxf = &mut self.draft.dxf;
        let multi_label = |mode: MultiSheet| match mode {
            MultiSheet::Separate => i18n.t("part-settings-nest-multi-separate", "Separate files"),
            MultiSheet::Single { .. } => i18n.t("part-settings-nest-multi-single", "Single file (grid)"),
        };

        egui::Grid::new("part-settings-nest-dxf").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label(i18n.t("part-settings-nest-multi-sheet", "Multi-sheet layout"));
            egui::ComboBox::from_id_salt("part-settings-nest-multi-combo").selected_text(multi_label(dxf.multi_sheet)).show_ui(ui, |ui| {
                if ui.selectable_label(matches!(dxf.multi_sheet, MultiSheet::Separate), multi_label(MultiSheet::Separate)).clicked() {
                    dxf.multi_sheet = MultiSheet::Separate;
                }
                if ui.selectable_label(matches!(dxf.multi_sheet, MultiSheet::Single { .. }), multi_label(default_single)).clicked()
                    && !matches!(dxf.multi_sheet, MultiSheet::Single { .. })
                {
                    dxf.multi_sheet = default_single;
                }
            });
            ui.end_row();

            if let MultiSheet::Single { step_x, step_y, columns } = &mut dxf.multi_sheet {
                ui.label(i18n.t("part-settings-nest-step-x", "Grid step X, mm"));
                ui.add(crate::number::drag(step_x).speed(10.0).range(1.0..=1_000_000.0));
                ui.end_row();

                ui.label(i18n.t("part-settings-nest-step-y", "Grid step Y, mm"));
                ui.add(crate::number::drag(step_y).speed(10.0).range(1.0..=1_000_000.0));
                ui.end_row();

                let mut has_columns = columns.is_some();
                if ui.checkbox(&mut has_columns, i18n.t("part-settings-nest-columns", "Columns")).changed() {
                    *columns = if has_columns { Some(2) } else { None };
                }
                if let Some(cols) = columns {
                    ui.add(egui::DragValue::new(cols).range(1..=1000));
                } else {
                    ui.label("");
                }
                ui.end_row();
            }

            ui.label(i18n.t("part-settings-nest-marker-height", "Marker height, mm"));
            ui.add(crate::number::drag(&mut dxf.marker_height).speed(0.1).range(0.1..=1000.0));
            ui.end_row();

            ui.label(i18n.t("part-settings-nest-layer-cut", "Cut layer"));
            ui.add(egui::TextEdit::singleline(&mut dxf.layers.cut).desired_width(160.0));
            ui.end_row();

            ui.label(i18n.t("part-settings-nest-layer-common", "Common cut layer"));
            ui.add(egui::TextEdit::singleline(&mut dxf.layers.common_cut).desired_width(160.0));
            ui.end_row();

            ui.label(i18n.t("part-settings-nest-layer-inner", "Inner contours layer"));
            ui.add(egui::TextEdit::singleline(&mut dxf.layers.inner).desired_width(160.0));
            ui.end_row();

            ui.label(i18n.t("part-settings-nest-layer-bend", "Bend lines layer"));
            ui.add(egui::TextEdit::singleline(&mut dxf.layers.bend).desired_width(160.0));
            ui.end_row();

            ui.label(i18n.t("part-settings-nest-layer-sheet", "Sheet outline layer"));
            ui.add(egui::TextEdit::singleline(&mut dxf.layers.sheet).desired_width(160.0));
            ui.end_row();

            ui.label(i18n.t("part-settings-nest-layer-marker", "Marker layer"));
            ui.add(egui::TextEdit::singleline(&mut dxf.layers.marker).desired_width(160.0));
            ui.end_row();
        });
    }
}

fn unique_profile_name(nesting: &NestSettings) -> String {
    let mut index = 2usize;
    loop {
        let candidate = format!("Profile {index}");
        if !nesting.profiles.contains_key(&candidate) {
            return candidate;
        }
        index += 1;
    }
}
