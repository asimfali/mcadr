//! Part tab of the Settings window: sketch grid, fillet/chamfer presets and DXF nesting profiles.

use std::path::Path;

use mcadr_bends::{
    BEND_TABLE_FIELDS, BendKind, BendRule, BendRuleCondition, BendTableColumn, BendTableTemplate, DieTool, Equipment, PartBendingConfig, PunchTool,
};
use mcadr_nest::{FillMode, MultiSheet, NestProfile, RotationMode};
use serde_json::{Value as Json, json};

use crate::app::Request;
use crate::i18n::I18n;
use crate::presets::ChamferPreset;
use crate::settings::{self, FlatBendLineStyle, FlatDisplaySettings, NestSettings, PartGrid, RoundingSettings};
use crate::table::{MATERIALS, RULES};

#[derive(Debug, Default)]
pub(super) struct PartSettingsResult {
    pub grid_changed: bool,
    pub presets_changed: bool,
    pub nesting_changed: bool,
    pub rounding_changed: bool,
    pub flat_display_changed: bool,
    pub part_bending_changed: bool,
    pub library_requests: Vec<Request>,
}

pub(super) struct LibraryContext<'a> {
    pub materials: &'a [Json],
    pub rules: &'a [Json],
    pub rule_material: &'a mut Option<String>,
    pub new_material: &'a mut crate::table::Pending,
    pub new_rule: &'a mut crate::table::Pending,
    pub table_zoom: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PartSettingsSection {
    Grid,
    Rounding,
    FilletsChamfers,
    FlatPattern,
    Materials,
    SheetRules,
    BendingEquipment,
    BendingTooling,
    BendingRules,
    BendingTable,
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
            Self::Materials => i18n.t("part-settings-materials", "Materials"),
            Self::SheetRules => i18n.t("part-settings-sheet-rules", "Sheet rules"),
            Self::BendingEquipment => i18n.t("part-settings-sec-bending-equipment", "Equipment"),
            Self::BendingTooling => i18n.t("part-settings-sec-bending-tooling", "Tooling"),
            Self::BendingRules => i18n.t("part-settings-sec-bending-rules", "Rules"),
            Self::BendingTable => i18n.t("part-settings-bending-table", "Bend table"),
            Self::NestSheet => i18n.t("part-settings-sec-nest-sheet", "Sheet & clearances"),
            Self::NestBridges => i18n.t("part-settings-sec-nest-bridges", "Bridges"),
            Self::NestRotationFill => i18n.t("part-settings-sec-nest-rotation", "Rotation & fill"),
            Self::NestCassette => i18n.t("part-settings-sec-nest-cassette", "Cassettes"),
            Self::NestDxf => i18n.t("part-settings-sec-nest-dxf", "DXF output & layers"),
        }
    }

    fn is_bending(self) -> bool {
        matches!(self, Self::BendingEquipment | Self::BendingTooling | Self::BendingRules | Self::BendingTable)
    }

    fn is_nesting(self) -> bool {
        matches!(self, Self::NestSheet | Self::NestBridges | Self::NestRotationFill | Self::NestCassette | Self::NestDxf)
    }
}

const BENDING_SECTIONS: &[PartSettingsSection] = &[
    PartSettingsSection::BendingEquipment,
    PartSettingsSection::BendingTooling,
    PartSettingsSection::BendingRules,
    PartSettingsSection::BendingTable,
];

const NESTING_SECTIONS: &[PartSettingsSection] = &[
    PartSettingsSection::NestSheet,
    PartSettingsSection::NestBridges,
    PartSettingsSection::NestRotationFill,
    PartSettingsSection::NestCassette,
    PartSettingsSection::NestDxf,
];

const ALL_BEND_KINDS: [BendKind; 4] = [BendKind::Bend, BendKind::Flange, BendKind::PathFlange, BendKind::Rolled];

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
    bending_draft: PartBendingConfig,
    selected_table_template: Option<usize>,
    table_header_drafts: Option<(usize, Vec<String>)>,
    materials_editor: crate::table::Editor,
    rules_editor: crate::table::Editor,
    status: Option<Result<(), String>>,
}

impl PartSettings {
    pub(super) fn new(
        grid: &PartGrid,
        fillet_presets: &[f64],
        chamfer_presets: &[ChamferPreset],
        nesting: &NestSettings,
        rounding: &RoundingSettings,
        part_bending: &PartBendingConfig,
    ) -> Self {
        Self {
            section: PartSettingsSection::Grid,
            grid_step: settings::point(grid.step_mm),
            fillet_text: settings::format_fillet_presets(fillet_presets),
            chamfer_text: settings::format_chamfer_presets(chamfer_presets),
            rounding_name: rounding.active.clone(),
            rounding_step: settings::point(rounding.active_step_mm()),
            profile_name: nesting.active.clone(),
            draft: nesting.active_profile(),
            bending_draft: part_bending.clone(),
            selected_table_template: None,
            table_header_drafts: None,
            materials_editor: Default::default(),
            rules_editor: Default::default(),
            status: None,
        }
    }

    pub(super) fn section(&self) -> PartSettingsSection {
        self.section
    }

    pub(super) fn select_section(&mut self, section: PartSettingsSection) {
        if self.section != section {
            self.section = section;
            self.status = None;
        }
    }

    pub(super) fn set_library_error(&mut self, error: String) {
        match self.section {
            PartSettingsSection::Materials => self.materials_editor.error = Some(error),
            PartSettingsSection::SheetRules => self.rules_editor.error = Some(error),
            _ => {}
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
        part_bending: &mut PartBendingConfig,
        mut library: LibraryContext<'_>,
        settings_path: Option<&Path>,
    ) -> PartSettingsResult {
        let state = slot.get_or_insert_with(|| Self::new(grid, fillet_presets, chamfer_presets, nesting, rounding, part_bending));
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
                for sec in [PartSettingsSection::Materials, PartSettingsSection::SheetRules] {
                    if ui.selectable_value(&mut state.section, sec, sec.label(i18n)).clicked() {
                        state.status = None;
                    }
                }
                ui.separator();
                let bending_header = i18n.t("part-settings-tree-bending", "Bending");
                egui::CollapsingHeader::new(bending_header).id_salt("part-settings-tree-bending").default_open(true).show(ui, |ui| {
                    for &sec in BENDING_SECTIONS {
                        if ui.selectable_value(&mut state.section, sec, sec.label(i18n)).clicked() {
                            state.status = None;
                        }
                    }
                });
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
            match state.section {
                PartSettingsSection::Materials => {
                    result.library_requests = state.show_materials(ui, i18n, &mut library);
                    return;
                }
                PartSettingsSection::SheetRules => {
                    result.library_requests = state.show_sheet_rules(ui, i18n, &mut library);
                    return;
                }
                _ => {}
            }
            egui::ScrollArea::both().id_salt("part-settings-content").auto_shrink([false, false]).show(ui, |ui| {
                if state.section.is_bending() {
                    if state.show_bending_bar(ui, i18n, part_bending, settings_path) {
                        result.part_bending_changed = true;
                    }
                    ui.separator();
                }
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
                        let (display_changed, bending_changed) = state.show_flat_display(ui, i18n, flat_display, part_bending, settings_path);
                        if display_changed {
                            result.flat_display_changed = true;
                        }
                        if bending_changed {
                            result.part_bending_changed = true;
                        }
                    }
                    PartSettingsSection::Materials | PartSettingsSection::SheetRules => unreachable!(),
                    PartSettingsSection::BendingEquipment => {
                        let available = available_materials(library.materials);
                        state.show_bending_equipment(ui, i18n, &available);
                    }
                    PartSettingsSection::BendingTooling => state.show_bending_tooling(ui, i18n),
                    PartSettingsSection::BendingRules => {
                        let available = available_materials(library.materials);
                        state.show_bending_rules(ui, i18n, &available);
                    }
                    PartSettingsSection::BendingTable => state.show_bending_table(ui, i18n),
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

    fn persist_part_bending(&mut self, part_bending: &mut PartBendingConfig, settings_path: Option<&Path>, i18n: &I18n) -> bool {
        let errors = self.bending_draft.validate();
        if !errors.is_empty() {
            self.status = Some(Err(errors.join("\n")));
            return false;
        }
        let Some(path) = settings_path else {
            self.status = Some(Err(i18n.t("presets-no-file", "The settings file is not found").to_owned()));
            return false;
        };
        match settings::save_part_bending(path, &self.bending_draft) {
            Ok(()) => {
                *part_bending = self.bending_draft.clone();
                self.status = Some(Ok(()));
                true
            }
            Err(err) => {
                self.status = Some(Err(err));
                false
            }
        }
    }

    fn show_materials(&mut self, ui: &mut egui::Ui, i18n: &I18n, library: &mut LibraryContext<'_>) -> Vec<Request> {
        ui.heading(PartSettingsSection::Materials.label(i18n));
        ui.add_space(4.0);
        let table = crate::table::records(&MATERIALS, library.materials, library.new_material, i18n);
        let out = self.materials_editor.show(ui, &table, &crate::table::editable_records, library.table_zoom, i18n, &crate::table::Extra::default());
        let (mut sent, error) = crate::table::record_requests(&MATERIALS, library.materials, &json!({}), library.new_material, &out.edits, i18n);
        sent.extend(crate::table::remove_record_requests(&MATERIALS, library.materials, &out.delete));
        if !out.edits.is_empty() {
            self.materials_editor.error = error;
        }
        sent
    }

    fn show_sheet_rules(&mut self, ui: &mut egui::Ui, i18n: &I18n, library: &mut LibraryContext<'_>) -> Vec<Request> {
        ui.heading(PartSettingsSection::SheetRules.label(i18n));
        ui.add_space(4.0);
        let materials: Vec<String> = library.materials.iter().filter_map(|e| e["name"].as_str().map(String::from)).collect();
        if !library.rule_material.as_ref().is_some_and(|s| materials.contains(s)) {
            *library.rule_material = materials.first().cloned();
        }
        if materials.is_empty() {
            ui.label(i18n.t("table-rules-no-material", "No materials yet: add one in Settings / Part / Materials"));
            return Vec::new();
        }
        let selected = library.rule_material.clone();
        let rules: Vec<Json> = library.rules.iter().filter(|r| selected.as_ref().is_some_and(|s| r["material"] == *s)).cloned().collect();
        let mut picked = None;
        ui.horizontal_wrapped(|ui| {
            for name in &materials {
                if ui.selectable_label(selected.as_ref() == Some(name), name).clicked() {
                    picked = Some(name.clone());
                }
            }
        });
        ui.separator();
        let table = crate::table::records(&RULES, &rules, library.new_rule, i18n);
        let out = self.rules_editor.show(ui, &table, &crate::table::editable_records, library.table_zoom, i18n, &crate::table::Extra::default());
        if let Some(name) = picked.filter(|n| selected.as_ref() != Some(n)) {
            *library.rule_material = Some(name);
            library.new_rule.clear();
        }
        let (mut sent, error) = match &selected {
            Some(material) => crate::table::record_requests(&RULES, &rules, &json!({"material": material}), library.new_rule, &out.edits, i18n),
            None => Default::default(),
        };
        sent.extend(crate::table::remove_record_requests(&RULES, &rules, &out.delete));
        if !out.edits.is_empty() {
            self.rules_editor.error = error;
        }
        sent
    }

    fn show_bending_bar(&mut self, ui: &mut egui::Ui, i18n: &I18n, part_bending: &mut PartBendingConfig, settings_path: Option<&Path>) -> bool {
        let mut changed = false;
        ui.horizontal_wrapped(|ui| {
            if ui.button(i18n.t("part-settings-save", "Save")).clicked() {
                changed = self.persist_part_bending(part_bending, settings_path, i18n);
            }
            if ui.button(i18n.t("part-settings-bending-revert", "Revert")).clicked() {
                self.bending_draft = part_bending.clone();
                self.selected_table_template = None;
                self.table_header_drafts = None;
                self.status = None;
            }
        });
        changed
    }

    fn show_bending_equipment(&mut self, ui: &mut egui::Ui, i18n: &I18n, available_materials: &[String]) {
        ui.heading(PartSettingsSection::BendingEquipment.label(i18n));
        ui.add_space(4.0);

        let mut remove_idx = None;
        for (i, eq) in self.bending_draft.equipment.iter_mut().enumerate() {
            ui.group(|ui| {
                ui.horizontal(|ui| {
                    ui.strong(format!("#{}", i + 1));
                    if ui.button(i18n.t("part-settings-bending-delete", "Delete")).clicked() {
                        remove_idx = Some(i);
                    }
                });
                egui::Grid::new(("part-settings-bending-eq", i)).num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
                    ui.label(i18n.t("part-settings-bending-code", "Code"));
                    ui.add(egui::TextEdit::singleline(&mut eq.code).desired_width(140.0));
                    ui.end_row();

                    ui.label(i18n.t("part-settings-bending-name", "Name"));
                    ui.add(egui::TextEdit::singleline(&mut eq.name).desired_width(220.0));
                    ui.end_row();

                    ui.label(i18n.t("part-settings-bending-max-length", "Max length, mm"));
                    edit_opt_f64(ui, &mut eq.max_length_mm, 2500.0, 10.0, 0.1..=100_000.0);
                    ui.end_row();

                    ui.label(i18n.t("part-settings-bending-min-thickness", "Min thickness, mm"));
                    edit_opt_f64(ui, &mut eq.min_thickness_mm, 0.5, 0.1, 0.01..=1000.0);
                    ui.end_row();

                    ui.label(i18n.t("part-settings-bending-max-thickness", "Max thickness, mm"));
                    edit_opt_f64(ui, &mut eq.max_thickness_mm, 6.0, 0.1, 0.01..=1000.0);
                    ui.end_row();

                    ui.label(i18n.t("part-settings-bending-allowed-kinds", "Allowed bend kinds"));
                    ui.horizontal_wrapped(|ui| {
                        for kind in ALL_BEND_KINDS {
                            let mut enabled = eq.allowed_kinds.contains(&kind);
                            if ui.checkbox(&mut enabled, bend_kind_label(i18n, kind)).changed() {
                                if enabled {
                                    eq.allowed_kinds.push(kind);
                                    eq.allowed_kinds.sort_by_key(|k| bend_kind_order(*k));
                                    eq.allowed_kinds.dedup();
                                } else {
                                    eq.allowed_kinds.retain(|k| *k != kind);
                                }
                            }
                        }
                    });
                    ui.end_row();

                    ui.label(i18n.t("part-settings-bending-allowed-materials", "Allowed materials"));
                    show_materials_picker(ui, ("part-settings-bending-eq-materials", i), &mut eq.allowed_materials, available_materials, i18n);
                    ui.end_row();
                });
                ui.weak(i18n.t("part-settings-bending-kinds-hint", "Leave unchecked to allow all bend kinds"));
            });
            ui.add_space(4.0);
        }

        if let Some(idx) = remove_idx {
            self.bending_draft.equipment.remove(idx);
        }

        if ui.button(i18n.t("part-settings-bending-add-equipment", "Add equipment")).clicked() {
            let code = unique_code(self.bending_draft.equipment.iter().map(|e| e.code.as_str()), "PB");
            self.bending_draft.equipment.push(Equipment {
                code,
                name: String::new(),
                max_length_mm: None,
                min_thickness_mm: None,
                max_thickness_mm: None,
                allowed_kinds: Vec::new(),
                allowed_materials: Vec::new(),
            });
        }
    }

    fn show_bending_tooling(&mut self, ui: &mut egui::Ui, i18n: &I18n) {
        ui.heading(PartSettingsSection::BendingTooling.label(i18n));
        ui.add_space(4.0);

        ui.label(egui::RichText::new(i18n.t("part-settings-bending-dies", "Dies")).strong());
        let mut remove_die = None;
        egui::Grid::new("part-settings-bending-dies").num_columns(5).spacing([10.0, 4.0]).show(ui, |ui| {
            ui.strong(i18n.t("part-settings-bending-code", "Code"));
            ui.strong(i18n.t("part-settings-bending-angle", "Angle, deg"));
            ui.strong(i18n.t("part-settings-bending-radius", "R, mm"));
            ui.strong(i18n.t("part-settings-bending-die-b", "B, mm"));
            ui.label("");
            ui.end_row();

            for (i, die) in self.bending_draft.dies.iter_mut().enumerate() {
                ui.add(egui::TextEdit::singleline(&mut die.code).desired_width(110.0));
                ui.add(crate::number::drag(&mut die.angle_deg).speed(0.5).range(0.1..=180.0));
                ui.add(crate::number::drag(&mut die.radius_mm).speed(0.1).range(0.0..=1000.0));
                ui.add(crate::number::drag(&mut die.b_mm).speed(0.5).range(0.1..=1000.0));
                if ui.button(i18n.t("part-settings-bending-delete", "Delete")).clicked() {
                    remove_die = Some(i);
                }
                ui.end_row();
            }
        });
        if let Some(idx) = remove_die {
            self.bending_draft.dies.remove(idx);
        }
        if ui.button(i18n.t("part-settings-bending-add-die", "Add die")).clicked() {
            let code = unique_code(self.bending_draft.dies.iter().map(|d| d.code.as_str()), "V");
            self.bending_draft.dies.push(DieTool { code, angle_deg: 88.0, radius_mm: 1.0, b_mm: 12.0 });
        }

        ui.add_space(10.0);
        ui.separator();
        ui.add_space(4.0);

        ui.label(egui::RichText::new(i18n.t("part-settings-bending-punches", "Punches")).strong());
        let mut remove_punch = None;
        egui::Grid::new("part-settings-bending-punches").num_columns(5).spacing([10.0, 4.0]).show(ui, |ui| {
            ui.strong(i18n.t("part-settings-bending-code", "Code"));
            ui.strong(i18n.t("part-settings-bending-angle", "Angle, deg"));
            ui.strong(i18n.t("part-settings-bending-radius", "R, mm"));
            ui.strong(i18n.t("part-settings-bending-length", "L, mm"));
            ui.label("");
            ui.end_row();

            for (i, punch) in self.bending_draft.punches.iter_mut().enumerate() {
                ui.add(egui::TextEdit::singleline(&mut punch.code).desired_width(110.0));
                ui.add(crate::number::drag(&mut punch.angle_deg).speed(0.5).range(0.1..=180.0));
                ui.add(crate::number::drag(&mut punch.radius_mm).speed(0.1).range(0.0..=1000.0));
                ui.add(crate::number::drag(&mut punch.length_mm).speed(5.0).range(0.1..=100_000.0));
                if ui.button(i18n.t("part-settings-bending-delete", "Delete")).clicked() {
                    remove_punch = Some(i);
                }
                ui.end_row();
            }
        });
        if let Some(idx) = remove_punch {
            self.bending_draft.punches.remove(idx);
        }
        if ui.button(i18n.t("part-settings-bending-add-punch", "Add punch")).clicked() {
            let code = unique_code(self.bending_draft.punches.iter().map(|p| p.code.as_str()), "P");
            self.bending_draft.punches.push(PunchTool { code, angle_deg: 88.0, radius_mm: 1.0, length_mm: 835.0 });
        }
    }

    fn show_bending_rules(&mut self, ui: &mut egui::Ui, i18n: &I18n, available_materials: &[String]) {
        ui.heading(PartSettingsSection::BendingRules.label(i18n));
        ui.add_space(4.0);

        let eq_codes: Vec<String> = self.bending_draft.equipment.iter().map(|e| e.code.clone()).collect();
        let die_codes: Vec<String> = self.bending_draft.dies.iter().map(|d| d.code.clone()).collect();
        let punch_codes: Vec<String> = self.bending_draft.punches.iter().map(|p| p.code.clone()).collect();
        let rules_len = self.bending_draft.rules.len();

        enum RuleAction {
            MoveUp(usize),
            MoveDown(usize),
            Delete(usize),
        }
        let mut action = None;

        for (i, rule) in self.bending_draft.rules.iter_mut().enumerate() {
            ui.group(|ui| {
                ui.horizontal(|ui| {
                    ui.strong(format!("#{}", i + 1));
                    ui.label(i18n.t("part-settings-bending-name", "Name"));
                    ui.add(egui::TextEdit::singleline(&mut rule.name).desired_width(180.0));
                    if ui.add_enabled(i > 0, egui::Button::new(i18n.t("part-settings-bending-move-up", "Up"))).clicked() {
                        action = Some(RuleAction::MoveUp(i));
                    }
                    if ui.add_enabled(i + 1 < rules_len, egui::Button::new(i18n.t("part-settings-bending-move-down", "Down"))).clicked() {
                        action = Some(RuleAction::MoveDown(i));
                    }
                    if ui.button(i18n.t("part-settings-bending-delete", "Delete")).clicked() {
                        action = Some(RuleAction::Delete(i));
                    }
                });

                ui.add_space(2.0);
                egui::Grid::new(("part-settings-bending-rule-cond", i)).num_columns(4).spacing([10.0, 4.0]).show(ui, |ui| {
                    ui.label(i18n.t("part-settings-bending-rule-kind", "Bend kind"));
                    let selected_kind =
                        rule.condition.kind.map_or_else(|| i18n.t("part-settings-bending-kind-any", "Any"), |k| bend_kind_label(i18n, k));
                    egui::ComboBox::from_id_salt(("part-settings-bending-rule-kind", i)).selected_text(selected_kind).show_ui(ui, |ui| {
                        ui.selectable_value(&mut rule.condition.kind, None, i18n.t("part-settings-bending-kind-any", "Any"));
                        for kind in ALL_BEND_KINDS {
                            ui.selectable_value(&mut rule.condition.kind, Some(kind), bend_kind_label(i18n, kind));
                        }
                    });
                    ui.label(i18n.t("part-settings-bending-materials", "Materials"));
                    show_materials_picker(ui, ("part-settings-bending-rule-materials", i), &mut rule.condition.materials, available_materials, i18n);
                    ui.end_row();

                    ui.label(i18n.t("part-settings-bending-min-thickness", "Min thickness, mm"));
                    edit_opt_f64(ui, &mut rule.condition.min_thickness_mm, 0.5, 0.1, 0.01..=1000.0);
                    ui.label(i18n.t("part-settings-bending-max-thickness", "Max thickness, mm"));
                    edit_opt_f64(ui, &mut rule.condition.max_thickness_mm, 3.0, 0.1, 0.01..=1000.0);
                    ui.end_row();

                    ui.label(i18n.t("part-settings-bending-min-angle", "Min angle, deg"));
                    edit_opt_f64(ui, &mut rule.condition.min_angle_deg, 60.0, 1.0, 0.0..=180.0);
                    ui.label(i18n.t("part-settings-bending-max-angle", "Max angle, deg"));
                    edit_opt_f64(ui, &mut rule.condition.max_angle_deg, 120.0, 1.0, 0.0..=180.0);
                    ui.end_row();

                    ui.label(i18n.t("part-settings-bending-min-radius", "Min R, mm"));
                    edit_opt_f64(ui, &mut rule.condition.min_radius_mm, 0.5, 0.1, 0.0..=1000.0);
                    ui.label(i18n.t("part-settings-bending-max-radius", "Max R, mm"));
                    edit_opt_f64(ui, &mut rule.condition.max_radius_mm, 5.0, 0.1, 0.0..=1000.0);
                    ui.end_row();

                    ui.label(i18n.t("part-settings-bending-min-length", "Min length, mm"));
                    edit_opt_f64(ui, &mut rule.condition.min_length_mm, 10.0, 5.0, 0.1..=100_000.0);
                    ui.label(i18n.t("part-settings-bending-max-length", "Max length, mm"));
                    edit_opt_f64(ui, &mut rule.condition.max_length_mm, 2000.0, 5.0, 0.1..=100_000.0);
                    ui.end_row();
                });

                ui.add_space(2.0);
                egui::Grid::new(("part-settings-bending-rule-target", i)).num_columns(4).spacing([10.0, 4.0]).show(ui, |ui| {
                    ui.label(i18n.t("part-settings-bending-rule-equipment", "Equipment"));
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut rule.equipment).desired_width(90.0));
                        egui::ComboBox::from_id_salt(("part-settings-bending-rule-eq", i))
                            .selected_text(if rule.equipment.is_empty() { "-" } else { rule.equipment.as_str() })
                            .width(90.0)
                            .show_ui(ui, |ui| {
                                for code in &eq_codes {
                                    ui.selectable_value(&mut rule.equipment, code.clone(), code);
                                }
                            });
                    });

                    ui.label(i18n.t("part-settings-bending-length", "L, mm"));
                    edit_opt_f64(ui, &mut rule.length_mm, 100.0, 5.0, 0.1..=100_000.0);
                    ui.end_row();

                    ui.label(i18n.t("part-settings-bending-rule-die", "Die"));
                    edit_opt_combo(
                        ui,
                        ("part-settings-bending-rule-die", i),
                        &mut rule.die,
                        &die_codes,
                        i18n.t("part-settings-bending-none", "None"),
                    );

                    ui.label(i18n.t("part-settings-bending-rule-punch", "Punch"));
                    edit_opt_combo(
                        ui,
                        ("part-settings-bending-rule-punch", i),
                        &mut rule.punch,
                        &punch_codes,
                        i18n.t("part-settings-bending-none", "None"),
                    );
                    ui.end_row();

                    ui.label(i18n.t("part-settings-bending-rule-note", "Note"));
                    edit_opt_text(ui, &mut rule.note, 220.0);
                    ui.label("");
                    ui.label("");
                    ui.end_row();
                });
            });
            ui.add_space(4.0);
        }

        if let Some(act) = action {
            match act {
                RuleAction::MoveUp(idx) if idx > 0 => self.bending_draft.rules.swap(idx - 1, idx),
                RuleAction::MoveDown(idx) if idx + 1 < self.bending_draft.rules.len() => self.bending_draft.rules.swap(idx, idx + 1),
                RuleAction::Delete(idx) => {
                    self.bending_draft.rules.remove(idx);
                }
                _ => {}
            }
        }

        if ui.button(i18n.t("part-settings-bending-add-rule", "Add rule")).clicked() {
            let equipment = self.bending_draft.equipment.first().map(|e| e.code.clone()).unwrap_or_default();
            self.bending_draft.rules.push(BendRule {
                name: String::new(),
                condition: BendRuleCondition::default(),
                equipment,
                die: None,
                punch: None,
                length_mm: None,
                note: None,
            });
        }

        self.show_bending_validation_errors(ui, i18n);
    }

    fn show_bending_validation_errors(&self, ui: &mut egui::Ui, i18n: &I18n) {
        let errors = self.bending_draft.validate();
        if !errors.is_empty() {
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new(i18n.t("part-settings-bending-validation-errors", "Validation errors"))
                    .color(ui.visuals().error_fg_color)
                    .strong(),
            );
            for err in errors {
                ui.colored_label(ui.visuals().error_fg_color, err);
            }
        }
    }

    fn show_bending_table(&mut self, ui: &mut egui::Ui, i18n: &I18n) {
        ui.heading(PartSettingsSection::BendingTable.label(i18n));
        ui.add_space(4.0);

        ui.checkbox(
            &mut self.bending_draft.auto_insert_bend_table,
            i18n.t("part-settings-bending-table-auto-insert", "Automatically insert bend table on flat pattern sheet"),
        );
        ui.add_space(6.0);

        let effective = self.bending_draft.effective_table_templates();
        let active_idx = self.selected_table_template.filter(|&i| i < effective.len()).unwrap_or_else(|| {
            let resolved = self.bending_draft.active_table_template_resolved();
            effective.iter().position(|t| t.name == resolved.name).unwrap_or(0)
        });
        self.selected_table_template = Some(active_idx);

        enum TemplateAction {
            Select(usize, String),
            Add,
            Duplicate,
            Delete,
            Reset,
        }
        let mut tpl_action = None;

        ui.horizontal_wrapped(|ui| {
            ui.label(i18n.t("part-settings-bending-table-template", "Template"));
            let selected_name = effective[active_idx].name.clone();
            egui::ComboBox::from_id_salt("part-settings-bending-table-combo").selected_text(&selected_name).show_ui(ui, |ui| {
                for (i, tpl) in effective.iter().enumerate() {
                    if ui.selectable_label(i == active_idx, &tpl.name).clicked() && i != active_idx {
                        tpl_action = Some(TemplateAction::Select(i, tpl.name.clone()));
                    }
                }
            });
            if ui.button(i18n.t("part-settings-bending-table-add", "Add")).clicked() {
                tpl_action = Some(TemplateAction::Add);
            }
            if ui.button(i18n.t("part-settings-bending-table-duplicate", "Duplicate")).clicked() {
                tpl_action = Some(TemplateAction::Duplicate);
            }
            if ui.add_enabled(effective.len() > 1, egui::Button::new(i18n.t("part-settings-bending-delete", "Delete"))).clicked() {
                tpl_action = Some(TemplateAction::Delete);
            }
            if ui.button(i18n.t("part-settings-bending-table-reset", "Reset to defaults")).clicked() {
                tpl_action = Some(TemplateAction::Reset);
            }
        });

        if let Some(action) = tpl_action {
            match action {
                TemplateAction::Select(idx, name) => {
                    self.bending_draft.active_table_template = name;
                    self.selected_table_template = Some(idx);
                    self.table_header_drafts = None;
                }
                TemplateAction::Add => {
                    ensure_table_templates_materialized(&mut self.bending_draft);
                    let prefix = i18n.t("part-settings-bending-table-new-prefix", "Template");
                    let name = unique_template_name(self.bending_draft.table_templates.iter().map(|t| t.name.as_str()), prefix);
                    let mut tpl = BendTableTemplate::simple_default();
                    tpl.name = name.clone();
                    self.bending_draft.table_templates.push(tpl);
                    self.bending_draft.active_table_template = name;
                    self.selected_table_template = Some(self.bending_draft.table_templates.len() - 1);
                    self.table_header_drafts = None;
                }
                TemplateAction::Duplicate => {
                    ensure_table_templates_materialized(&mut self.bending_draft);
                    let mut copy = self.bending_draft.table_templates[active_idx].clone();
                    let base =
                        if copy.name.trim().is_empty() { i18n.t("part-settings-bending-table-new-prefix", "Template") } else { copy.name.trim() };
                    let name = unique_template_name(self.bending_draft.table_templates.iter().map(|t| t.name.as_str()), base);
                    copy.name = name.clone();
                    self.bending_draft.table_templates.push(copy);
                    self.bending_draft.active_table_template = name;
                    self.selected_table_template = Some(self.bending_draft.table_templates.len() - 1);
                    self.table_header_drafts = None;
                }
                TemplateAction::Delete => {
                    ensure_table_templates_materialized(&mut self.bending_draft);
                    if self.bending_draft.table_templates.len() > 1 {
                        self.bending_draft.table_templates.remove(active_idx);
                        self.bending_draft.active_table_template = self.bending_draft.table_templates[0].name.clone();
                        self.selected_table_template = Some(0);
                        self.table_header_drafts = None;
                    }
                }
                TemplateAction::Reset => {
                    self.bending_draft.table_templates = BendTableTemplate::default_templates();
                    self.bending_draft.active_table_template = BendTableTemplate::simple_default().name;
                    self.selected_table_template = Some(0);
                    self.table_header_drafts = None;
                }
            }
            self.show_bending_validation_errors(ui, i18n);
            return;
        }

        let mut tpl = effective[active_idx].clone();
        let mut tpl_changed = false;
        let mut name_changed = false;

        ui.add_space(6.0);
        ui.group(|ui| {
            ui.horizontal(|ui| {
                ui.label(i18n.t("part-settings-bending-name", "Name"));
                if ui.add(egui::TextEdit::singleline(&mut tpl.name).desired_width(240.0)).changed() {
                    tpl_changed = true;
                    name_changed = true;
                }
            });
            ui.horizontal_wrapped(|ui| {
                if ui.checkbox(&mut tpl.auto_merge, i18n.t("part-settings-bending-table-auto-merge", "Merge identical header cells")).changed() {
                    tpl_changed = true;
                }
                if ui.checkbox(&mut tpl.fit_stamp_width, i18n.t("part-settings-bending-table-fit-stamp", "Fit title block width")).changed() {
                    tpl_changed = true;
                }
            });
        });

        ui.add_space(6.0);
        ui.label(egui::RichText::new(i18n.t("part-settings-bending-table-columns", "Columns")).strong());
        ui.weak(i18n.t("part-settings-bending-table-headers-hint", "Use | to split multi-row header (up to 3 rows)"));

        if self.table_header_drafts.as_ref().is_none_or(|(idx, drafts)| *idx != active_idx || drafts.len() != tpl.columns.len()) {
            self.table_header_drafts = Some((active_idx, tpl.columns.iter().map(|c| c.headers.join(" | ")).collect()));
        }
        let header_drafts = &mut self.table_header_drafts.get_or_insert_with(|| (active_idx, Vec::new())).1;

        enum ColAction {
            MoveUp(usize),
            MoveDown(usize),
            Delete(usize),
        }
        let mut col_action = None;
        let cols_len = tpl.columns.len();
        let width_suffix = format!(" {}", i18n.t("part-settings-bending-table-width-unit", "mm"));

        egui::Grid::new("part-settings-bending-table-cols").num_columns(4).spacing([8.0, 4.0]).show(ui, |ui| {
            ui.strong(i18n.t("part-settings-bending-table-col-order", "Order"));
            ui.strong(i18n.t("part-settings-bending-table-col-field", "Field"));
            ui.strong(i18n.t("part-settings-bending-table-col-header", "Header"));
            ui.strong(i18n.t("part-settings-bending-table-col-width", "Width"));
            ui.end_row();

            for (i, col) in tpl.columns.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    if ui.add_enabled(i > 0, egui::Button::new(i18n.t("part-settings-bending-move-up", "Up"))).clicked() {
                        col_action = Some(ColAction::MoveUp(i));
                    }
                    if ui.add_enabled(i + 1 < cols_len, egui::Button::new(i18n.t("part-settings-bending-move-down", "Down"))).clicked() {
                        col_action = Some(ColAction::MoveDown(i));
                    }
                    if ui.add_enabled(cols_len > 1, egui::Button::new(i18n.t("part-settings-bending-delete", "Delete"))).clicked() {
                        col_action = Some(ColAction::Delete(i));
                    }
                });

                let current_label = bend_field_label(i18n, &col.field);
                egui::ComboBox::from_id_salt(("part-settings-bending-table-field", i)).selected_text(current_label).width(150.0).show_ui(ui, |ui| {
                    for &field in BEND_TABLE_FIELDS {
                        if ui.selectable_label(col.field == field, bend_field_label(i18n, field)).clicked() && col.field != field {
                            col.field = field.to_owned();
                            tpl_changed = true;
                        }
                    }
                });

                if ui.add(egui::TextEdit::singleline(&mut header_drafts[i]).desired_width(240.0)).changed() {
                    col.headers = parse_table_headers(&header_drafts[i]);
                    tpl_changed = true;
                }

                if ui.add(crate::number::drag(&mut col.width_mm).speed(0.5).range(1.0..=200.0).suffix(&width_suffix)).changed() {
                    tpl_changed = true;
                }
                ui.end_row();
            }
        });

        if let Some(act) = col_action {
            match act {
                ColAction::MoveUp(idx) if idx > 0 => tpl.columns.swap(idx - 1, idx),
                ColAction::MoveDown(idx) if idx + 1 < tpl.columns.len() => tpl.columns.swap(idx, idx + 1),
                ColAction::Delete(idx) if tpl.columns.len() > 1 => {
                    tpl.columns.remove(idx);
                }
                _ => {}
            }
            self.table_header_drafts = None;
            tpl_changed = true;
        }

        ui.add_space(4.0);
        if ui.button(i18n.t("part-settings-bending-table-add-column", "Add column")).clicked() {
            let field = BEND_TABLE_FIELDS.iter().copied().find(|f| !tpl.columns.iter().any(|c| c.field == *f)).unwrap_or("note");
            tpl.columns.push(BendTableColumn { field: field.to_owned(), headers: vec![bend_field_label(i18n, field).to_owned()], width_mm: 20.0 });
            self.table_header_drafts = None;
            tpl_changed = true;
        }

        if tpl_changed {
            ensure_table_templates_materialized(&mut self.bending_draft);
            let new_name = tpl.name.clone();
            self.bending_draft.table_templates[active_idx] = tpl;
            if name_changed {
                self.bending_draft.active_table_template = new_name;
            }
        }

        self.show_bending_validation_errors(ui, i18n);
    }

    fn show_flat_display(
        &mut self,
        ui: &mut egui::Ui,
        i18n: &I18n,
        flat_display: &mut FlatDisplaySettings,
        part_bending: &mut PartBendingConfig,
        settings_path: Option<&Path>,
    ) -> (bool, bool) {
        let mut changed = false;
        let mut bending_changed = false;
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

        ui.add_space(8.0);
        let mut auto_dim = part_bending.auto_dimension_bends;
        if ui.checkbox(&mut auto_dim, i18n.t("part-settings-flat-auto-dimension-bends", "Automatically dimension bends on flat pattern")).changed() {
            self.bending_draft.auto_dimension_bends = auto_dim;
            part_bending.auto_dimension_bends = auto_dim;
            bending_changed = true;
        }

        if changed {
            self.status = Some(Self::persist_flat_display(flat_display, settings_path, i18n));
        }
        if bending_changed {
            self.persist_part_bending(part_bending, settings_path, i18n);
        }
        (changed, bending_changed)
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

fn available_materials(materials: &[Json]) -> Vec<String> {
    let mut list: Vec<String> =
        materials.iter().filter_map(|e| e["name"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)).collect();
    list.sort_by_key(|m| (m.to_lowercase(), m.clone()));
    list.dedup_by(|a, b| a.to_lowercase() == b.to_lowercase());
    list
}

fn bend_kind_order(kind: BendKind) -> u8 {
    match kind {
        BendKind::Bend => 0,
        BendKind::Flange => 1,
        BendKind::PathFlange => 2,
        BendKind::Rolled => 3,
    }
}

fn bend_kind_label(i18n: &I18n, kind: BendKind) -> &str {
    match kind {
        BendKind::Bend => i18n.t("part-settings-bending-kind-bend", "Bend"),
        BendKind::Flange => i18n.t("part-settings-bending-kind-flange", "Flange"),
        BendKind::PathFlange => i18n.t("part-settings-bending-kind-path-flange", "Path flange"),
        BendKind::Rolled => i18n.t("part-settings-bending-kind-rolled", "Rolled"),
    }
}

fn bend_field_label<'a>(i18n: &'a I18n, field: &'a str) -> &'a str {
    match field {
        "order" => i18n.t("part-settings-bending-field-order", "Bend no."),
        "direction" => i18n.t("part-settings-bending-field-direction", "Direction"),
        "angle" => i18n.t("part-settings-bending-field-angle", "Bend angle"),
        "radius" => i18n.t("part-settings-bending-field-radius", "Bend radius"),
        "equipment" => i18n.t("part-settings-bending-field-equipment", "Equipment code"),
        "die_angle" => i18n.t("part-settings-bending-field-die-angle", "Die: angle"),
        "die_radius" => i18n.t("part-settings-bending-field-die-radius", "Die: R"),
        "die_b" => i18n.t("part-settings-bending-field-die-b", "Die: B"),
        "punch_angle" => i18n.t("part-settings-bending-field-punch-angle", "Punch: angle"),
        "punch_radius" => i18n.t("part-settings-bending-field-punch-radius", "Punch: R"),
        "length" => i18n.t("part-settings-bending-field-length", "L, mm"),
        "backgauge" => i18n.t("part-settings-bending-field-backgauge", "Backgauge, mm"),
        "note" => i18n.t("part-settings-bending-field-note", "Note"),
        other => other,
    }
}

fn ensure_table_templates_materialized(config: &mut PartBendingConfig) {
    if config.table_templates.is_empty() {
        config.table_templates = config.effective_table_templates();
    }
}

fn parse_table_headers(text: &str) -> Vec<String> {
    text.split('|').map(str::trim).filter(|s| !s.is_empty()).take(3).map(String::from).collect()
}

fn unique_template_name<'a>(existing: impl Iterator<Item = &'a str>, base: &str) -> String {
    let used: std::collections::BTreeSet<&str> = existing.map(str::trim).collect();
    let mut index = 1usize;
    loop {
        let candidate = format!("{base} {index}");
        if !used.contains(candidate.as_str()) {
            return candidate;
        }
        index += 1;
    }
}

fn edit_opt_f64(ui: &mut egui::Ui, value: &mut Option<f64>, default: f64, speed: f64, range: std::ops::RangeInclusive<f64>) {
    ui.horizontal(|ui| {
        let mut enabled = value.is_some();
        if ui.checkbox(&mut enabled, "").changed() {
            *value = enabled.then_some(default);
        }
        if let Some(v) = value {
            ui.add(crate::number::drag(v).speed(speed).range(range));
        }
    });
}

fn edit_opt_text(ui: &mut egui::Ui, value: &mut Option<String>, width: f32) {
    let mut text = value.clone().unwrap_or_default();
    if ui.add(egui::TextEdit::singleline(&mut text).desired_width(width)).changed() {
        *value = if text.trim().is_empty() { None } else { Some(text) };
    }
}

fn show_materials_picker(ui: &mut egui::Ui, id_salt: impl egui::AsIdSalt, selected: &mut Vec<String>, available: &[String], i18n: &I18n) {
    ui.horizontal_wrapped(|ui| {
        if selected.is_empty() {
            ui.weak(i18n.t("part-settings-bending-materials-any", "Any"));
        }
        let mut remove_idx = None;
        for (idx, mat) in selected.iter().enumerate() {
            if ui.small_button(format!("{mat} ×")).clicked() {
                remove_idx = Some(idx);
            }
        }
        if let Some(idx) = remove_idx {
            selected.remove(idx);
        }

        if available.is_empty() {
            ui.weak(i18n.t("part-settings-bending-materials-empty", "No materials in library"));
            return;
        }

        let remaining: Vec<&String> =
            available.iter().filter(|cand| !selected.iter().any(|sel| sel.trim().to_lowercase() == cand.trim().to_lowercase())).collect();
        ui.add_enabled_ui(!remaining.is_empty(), |ui| {
            egui::ComboBox::from_id_salt(id_salt).selected_text(i18n.t("part-settings-bending-materials-add", "+ Material")).show_ui(ui, |ui| {
                for mat in remaining {
                    if ui.selectable_label(false, mat).clicked() {
                        selected.push(mat.clone());
                        selected.sort_by_key(|m| (m.trim().to_lowercase(), m.clone()));
                        selected.dedup_by(|a, b| a.trim().to_lowercase() == b.trim().to_lowercase());
                    }
                }
            });
        });
    });
}

fn edit_opt_combo(ui: &mut egui::Ui, id_salt: impl egui::AsIdSalt, value: &mut Option<String>, options: &[String], none_label: &str) {
    let selected = value.as_deref().unwrap_or(none_label);
    egui::ComboBox::from_id_salt(id_salt).selected_text(selected).show_ui(ui, |ui| {
        ui.selectable_value(value, None, none_label);
        for code in options {
            ui.selectable_value(value, Some(code.clone()), code);
        }
    });
}

fn unique_code<'a>(existing: impl Iterator<Item = &'a str>, prefix: &str) -> String {
    let used: std::collections::BTreeSet<&str> = existing.map(str::trim).collect();
    let mut index = 1usize;
    loop {
        let candidate = format!("{prefix}{index}");
        if !used.contains(candidate.as_str()) {
            return candidate;
        }
        index += 1;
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
