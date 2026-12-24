//! GUI dialog for running DXF nesting on the model's sheet-metal bodies.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};

use mcadr_nest::{FillMode, NestProfile};
use serde_json::{Map, Value as Json, json};

use crate::i18n::I18n;
use crate::settings::{NestSettings, open as open_path, point};

/// Actions requested by [`NestDialog::show`] for the caller to execute.
#[derive(Default)]
pub(super) struct NestDialogActions {
    pub run: Option<(Json, Sender<Result<Json, String>>)>,
    pub open_settings: bool,
    pub close: bool,
}

/// Modal-free window for selecting a nesting profile, part quantities and output paths,
/// running the `nest` command on the worker thread and inspecting its report.
pub(super) struct NestDialog {
    profile_name: String,
    counts: BTreeMap<String, u32>,
    out_dir: String,
    report_path: String,
    pending: Option<Receiver<Result<Json, String>>>,
    result: Option<Result<Json, String>>,
    open_error: Option<String>,
}

impl NestDialog {
    pub(super) fn new(nesting: &NestSettings, flat_names: &[String], default_out: Option<&Path>) -> Self {
        let mut counts = BTreeMap::new();
        for name in flat_names {
            counts.insert(name.clone(), 1);
        }
        Self {
            profile_name: nesting.active.clone(),
            counts,
            out_dir: default_out.map(|p| p.display().to_string()).unwrap_or_default(),
            report_path: String::new(),
            pending: None,
            result: None,
            open_error: None,
        }
    }

    pub(super) fn show(&mut self, ctx: &egui::Context, i18n: &I18n, nesting: &NestSettings, flat_names: &[String]) -> NestDialogActions {
        let mut actions = NestDialogActions::default();

        // Keep `counts` synchronized with the current sheet-metal bodies.
        self.counts.retain(|name, _| flat_names.iter().any(|n| n == name));
        for name in flat_names {
            self.counts.entry(name.clone()).or_insert(1);
        }

        // Fall back to the active profile if the selected one was removed.
        if !nesting.profiles.contains_key(&self.profile_name) {
            self.profile_name = nesting.active.clone();
        }

        // Poll the background nesting result, if a run is in flight.
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(res) => {
                    self.result = Some(res);
                    self.pending = None;
                }
                Err(TryRecvError::Disconnected) => {
                    self.result = Some(Err("nesting worker disconnected".into()));
                    self.pending = None;
                }
                Err(TryRecvError::Empty) => {}
            }
        }

        let selected_profile = nesting.profiles.get(&self.profile_name).cloned().unwrap_or_else(|| nesting.active_profile());

        let mut open = true;
        egui::Window::new(i18n.t("nest-dialog-title", "DXF nesting")).open(&mut open).resizable(true).default_size([540.0, 520.0]).show(ctx, |ui| {
            self.show_profile_row(ui, i18n, nesting, &selected_profile, &mut actions);
            ui.separator();
            self.show_parts(ui, i18n, flat_names, &selected_profile);
            ui.separator();
            self.show_paths(ui, i18n);
            ui.separator();
            self.show_run_row(ui, i18n, flat_names, &selected_profile, &mut actions);
            ui.separator();
            self.show_result(ui, i18n);
        });

        if !open {
            actions.close = true;
        }
        actions
    }

    fn show_profile_row(
        &mut self,
        ui: &mut egui::Ui,
        i18n: &I18n,
        nesting: &NestSettings,
        selected_profile: &NestProfile,
        actions: &mut NestDialogActions,
    ) {
        ui.horizontal(|ui| {
            ui.label(i18n.t("nest-dialog-profile", "Profile"));
            egui::ComboBox::from_id_salt("nest-dialog-profile").selected_text(&self.profile_name).show_ui(ui, |ui| {
                for name in nesting.profiles.keys() {
                    ui.selectable_value(&mut self.profile_name, name.clone(), name);
                }
            });
            if ui.button(i18n.t("nest-dialog-settings", "Configure profiles…")).clicked() {
                actions.open_settings = true;
            }
        });
        let cassette = if selected_profile.cassette.enabled { "on" } else { "off" };
        ui.weak(format!(
            "{}×{} mm · gap {} · kerf {} · cassettes: {cassette}",
            point(selected_profile.sheet.width),
            point(selected_profile.sheet.height),
            point(selected_profile.gap),
            point(selected_profile.kerf),
        ));
    }

    fn show_parts(&mut self, ui: &mut egui::Ui, i18n: &I18n, flat_names: &[String], selected_profile: &NestProfile) {
        ui.strong(i18n.t("nest-dialog-parts", "Parts & quantities"));
        if flat_names.is_empty() {
            ui.weak(i18n.t("nest-dialog-no-parts", "No sheet-metal bodies in the model."));
        } else if matches!(selected_profile.fill, FillMode::Fill) {
            ui.weak(i18n.t("nest-dialog-fill-hint", "In Fill sheet mode quantities are chosen automatically."));
        } else {
            egui::Grid::new("nest-dialog-counts").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
                for name in flat_names {
                    ui.label(name);
                    let count = self.counts.entry(name.clone()).or_insert(1);
                    ui.add(egui::DragValue::new(count).range(0..=100_000));
                    ui.end_row();
                }
            });
        }
    }

    fn show_paths(&mut self, ui: &mut egui::Ui, i18n: &I18n) {
        egui::Grid::new("nest-dialog-paths").num_columns(3).spacing([8.0, 6.0]).show(ui, |ui| {
            ui.label(i18n.t("nest-dialog-out-dir", "DXF folder"));
            ui.add(egui::TextEdit::singleline(&mut self.out_dir).desired_width(280.0));
            if ui.button(i18n.t("nest-dialog-browse", "Browse…")).clicked()
                && let Some(dir) = rfd::FileDialog::new().pick_folder()
            {
                self.out_dir = dir.display().to_string();
            }
            ui.end_row();

            ui.label(i18n.t("nest-dialog-report", "Report file (optional)"));
            ui.add(egui::TextEdit::singleline(&mut self.report_path).desired_width(280.0));
            if ui.button(i18n.t("nest-dialog-browse", "Browse…")).clicked()
                && let Some(file) = rfd::FileDialog::new().set_file_name("nest-report.json").save_file()
            {
                self.report_path = file.display().to_string();
            }
            ui.end_row();
        });
    }

    fn show_run_row(
        &mut self,
        ui: &mut egui::Ui,
        i18n: &I18n,
        flat_names: &[String],
        selected_profile: &NestProfile,
        actions: &mut NestDialogActions,
    ) {
        ui.horizontal(|ui| {
            let enabled = !flat_names.is_empty() && self.pending.is_none();
            if ui.add_enabled(enabled, egui::Button::new(i18n.t("nest-dialog-run", "Run nesting"))).clicked() {
                match serde_json::to_value(selected_profile) {
                    Ok(profile_json) => {
                        let mut params = Map::new();
                        params.insert("profile".into(), profile_json);
                        params.insert("counts".into(), json!(&self.counts));
                        let out = self.out_dir.trim();
                        if !out.is_empty() {
                            params.insert("out".into(), Json::String(out.to_string()));
                        }
                        let report = self.report_path.trim();
                        if !report.is_empty() {
                            params.insert("report".into(), Json::String(report.to_string()));
                        }
                        let (tx, rx) = channel();
                        self.pending = Some(rx);
                        self.result = None;
                        self.open_error = None;
                        actions.run = Some((Json::Object(params), tx));
                    }
                    Err(e) => {
                        self.result = Some(Err(e.to_string()));
                    }
                }
            }
            if self.pending.is_some() {
                ui.spinner();
                ui.label(i18n.t("nest-dialog-running", "Nesting…"));
            }
        });
    }

    fn show_result(&mut self, ui: &mut egui::Ui, i18n: &I18n) {
        let is_ok = matches!(self.result, Some(Ok(_)));
        egui::ScrollArea::vertical().id_salt("nest-dialog-result").show(ui, |ui| match &self.result {
            None => {}
            Some(Err(err)) => {
                ui.colored_label(ui.visuals().error_fg_color, err);
            }
            Some(Ok(val)) => {
                if let Some(groups) = val["groups"].as_array() {
                    for (idx, group) in groups.iter().enumerate() {
                        if idx > 0 {
                            ui.separator();
                        }
                        let material = group["material"].as_str().unwrap_or("");
                        let thickness = group["thickness"].as_f64().unwrap_or(0.0);
                        ui.strong(format!("{material}, {} mm", point(thickness)));

                        let report = &group["report"];
                        let sheets = report["sheets"].as_u64().unwrap_or(0);
                        let util = report["utilization_percent"].as_f64().unwrap_or(0.0);
                        let before = report["cut_length_before_m"].as_f64().unwrap_or(0.0);
                        let after = report["cut_length_after_m"].as_f64().unwrap_or(0.0);
                        let saved_m = report["cut_saved_m"].as_f64().unwrap_or(0.0);
                        let saved_pct = report["cut_saved_percent"].as_f64().unwrap_or(0.0);
                        let insertions = report["insertions"].as_u64().unwrap_or(0);
                        let bridges = report["bridges"].as_u64().unwrap_or(0);

                        egui::Grid::new(("nest-dialog-group", idx)).num_columns(2).spacing([12.0, 2.0]).show(ui, |ui| {
                            ui.label(i18n.t("nest-dialog-sheets", "Sheets"));
                            ui.label(sheets.to_string());
                            ui.end_row();

                            ui.label(i18n.t("nest-dialog-utilization", "Utilization"));
                            ui.label(format!("{util:.1}%"));
                            ui.end_row();

                            ui.label(i18n.t("nest-dialog-cut-length", "Cut length"));
                            ui.label(format!("{before:.2} -> {after:.2} m"));
                            ui.end_row();

                            ui.label(i18n.t("nest-dialog-saved", "Cut saved"));
                            ui.label(format!("{saved_m:.2} m ({saved_pct:.1}%)"));
                            ui.end_row();

                            ui.label(i18n.t("nest-dialog-insertions", "Insertions"));
                            ui.label(insertions.to_string());
                            ui.end_row();

                            ui.label(i18n.t("nest-dialog-bridges", "Bridges"));
                            ui.label(bridges.to_string());
                            ui.end_row();
                        });

                        if let Some(files) = group["dxf"].as_array()
                            && !files.is_empty()
                        {
                            ui.label(i18n.t("nest-dialog-files", "DXF files"));
                            for file in files {
                                if let Some(path) = file.as_str() {
                                    ui.weak(path);
                                }
                            }
                        }
                    }
                }
            }
        });

        let out = self.out_dir.trim();
        if is_ok && !out.is_empty() && ui.button(i18n.t("nest-dialog-open-folder", "Open folder")).clicked() {
            self.open_error = open_path(Path::new(out)).err();
        }
        if let Some(err) = &self.open_error {
            ui.colored_label(ui.visuals().error_fg_color, err);
        }
    }
}
