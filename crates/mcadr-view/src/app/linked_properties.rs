//! Tabular linked-properties editor window (`Alt+C`, `status/linked-properties-editor.md`).
//!
//! Collects properties across a standalone drawing's referenced models, the active model with
//! its variants, or all models in a project folder, lets the engineer filter, sort, bulk-fill,
//! copy/paste TSV blocks (Excel-friendly), reset cells to inherited/computed values, and apply
//! all changes atomically in one batch.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use egui::{Color32, Key, RichText, Sense, Stroke, StrokeKind, Vec2};
use mcadr_model::drawing::{
    COL_DRAWING, COL_FILE, COL_LEVEL, COL_OVERRIDES, PropertyColumn, PropertyOrigin, PropertyRowPatch, PropertyTableBatchUpdate,
    PropertyTableProfile, PropertyTableRow, PropertyTableSnapshot, PropertyTarget, PropertyValidationIssue, default_property_target,
    export_property_table_delimited, is_inherited_origin,
};

use crate::i18n::I18n;

/// Source scope selectable in the linked-properties editor toolbar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ScopeKind {
    Drawing,
    #[default]
    ActiveModel,
    ProjectFolder,
}

/// Actions emitted by [`LinkedPropertiesState::show`] for [`super::Viewer`] to execute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum LinkedPropertiesAction {
    Reload,
    Apply(PropertyTableBatchUpdate),
    OpenModel(PathBuf),
    OpenDrawing(PathBuf),
}

/// State of the non-blocking linked-properties table window.
pub(super) struct LinkedPropertiesState {
    pub open: bool,
    pub scope_kind: ScopeKind,
    pub profiles: Vec<PropertyTableProfile>,
    pub selected_profile: usize,
    pub snapshot: PropertyTableSnapshot,
    /// Unsaved cell edits keyed by `(row_id, col_key)`.
    pub draft_edits: BTreeMap<(String, String), String>,
    /// Cells marked for reset back to inherited/computed values, keyed by `(row_id, col_key)`.
    pub draft_resets: BTreeSet<(String, String)>,
    pub filter: String,
    pub only_issues: bool,
    pub sort_col: Option<String>,
    pub sort_asc: bool,
    /// Selected cell coordinates `(visible_row_idx, col_idx)`.
    pub selected_cells: BTreeSet<(usize, usize)>,
    pub anchor: Option<(usize, usize)>,
    pub active_cell: Option<(usize, usize)>,
    pub bulk_fill_text: String,
    pub status_message: Option<String>,
    pub error: Option<String>,
    /// Active cell currently showing an inline `TextEdit`.
    editing_cell: Option<(usize, usize)>,
    focus_edit: bool,
}

impl Default for LinkedPropertiesState {
    fn default() -> Self {
        Self {
            open: false,
            scope_kind: ScopeKind::ActiveModel,
            profiles: Vec::new(),
            selected_profile: 0,
            snapshot: PropertyTableSnapshot::default(),
            draft_edits: BTreeMap::new(),
            draft_resets: BTreeSet::new(),
            filter: String::new(),
            only_issues: false,
            sort_col: None,
            sort_asc: true,
            selected_cells: BTreeSet::new(),
            anchor: None,
            active_cell: None,
            bulk_fill_text: String::new(),
            status_message: None,
            error: None,
            editing_cell: None,
            focus_edit: false,
        }
    }
}

/// Precomputed lookup maps of validation issues for fast cell styling and tooltips.
struct IssueMaps {
    duplicate_rows: BTreeMap<usize, String>,
    missing_required: BTreeSet<(usize, String)>,
    missing_drawing: BTreeSet<usize>,
    issue_rows: BTreeSet<usize>,
}

impl IssueMaps {
    fn from_snapshot(snapshot: &PropertyTableSnapshot) -> Self {
        let mut out = Self {
            duplicate_rows: BTreeMap::new(),
            missing_required: BTreeSet::new(),
            missing_drawing: BTreeSet::new(),
            issue_rows: BTreeSet::new(),
        };
        for issue in &snapshot.issues {
            match issue {
                PropertyValidationIssue::DuplicateDesignation { designation, row_indices } => {
                    for &ri in row_indices {
                        out.duplicate_rows.insert(ri, designation.clone());
                        out.issue_rows.insert(ri);
                    }
                }
                PropertyValidationIssue::MissingRequired { row_index, key } => {
                    out.missing_required.insert((*row_index, key.clone()));
                    out.issue_rows.insert(*row_index);
                }
                PropertyValidationIssue::MissingDrawing { row_index } => {
                    out.missing_drawing.insert(*row_index);
                    out.issue_rows.insert(*row_index);
                }
            }
        }
        out
    }
}

impl LinkedPropertiesState {
    /// Replaces the current snapshot and profile list, clearing stale drafts and selection.
    pub fn set_snapshot(&mut self, snapshot: PropertyTableSnapshot, profiles: Vec<PropertyTableProfile>) {
        self.snapshot = snapshot;
        if !profiles.is_empty() {
            self.profiles = profiles;
            if self.selected_profile >= self.profiles.len() {
                self.selected_profile = 0;
            }
            if self.sort_col.is_none() {
                self.sort_col = self.profiles[self.selected_profile].sort_by.clone();
            }
        }
        self.clear_drafts();
        self.selected_cells.clear();
        self.anchor = None;
        self.active_cell = None;
        self.editing_cell = None;
        self.focus_edit = false;
    }

    pub fn has_changes(&self) -> bool {
        !self.draft_edits.is_empty() || !self.draft_resets.is_empty()
    }

    pub fn change_count(&self) -> usize {
        let mut keys: BTreeSet<&(String, String)> = BTreeSet::new();
        keys.extend(self.draft_edits.keys());
        keys.extend(self.draft_resets.iter());
        keys.len()
    }

    pub fn clear_drafts(&mut self) {
        self.draft_edits.clear();
        self.draft_resets.clear();
        self.editing_cell = None;
        self.focus_edit = false;
    }

    pub fn visible_columns(&self) -> &[PropertyColumn] {
        self.profiles.get(self.selected_profile).map_or(&[], |p| p.columns.as_slice())
    }

    fn is_col_editable(col: &PropertyColumn) -> bool {
        !col.read_only && !col.is_service()
    }

    /// Returns the effective display value of a cell, taking unsaved edits/resets into account.
    pub fn cell_value(&self, row: &PropertyTableRow, col_key: &str) -> String {
        let id = (row.row_id.clone(), col_key.to_string());
        if let Some(edited) = self.draft_edits.get(&id) {
            return edited.clone();
        }
        if self.draft_resets.contains(&id) {
            return String::new();
        }
        row.column_display_value(col_key)
    }

    /// Returns row indices in `self.snapshot.rows` matching filter, issue toggle, and sort order.
    pub fn visible_row_indices(&self) -> Vec<usize> {
        let issues = IssueMaps::from_snapshot(&self.snapshot);
        let needle = self.filter.trim().to_lowercase();
        let cols = self.visible_columns();

        let mut indices: Vec<usize> = self
            .snapshot
            .rows
            .iter()
            .enumerate()
            .filter(|(idx, row)| {
                if self.only_issues && !issues.issue_rows.contains(idx) {
                    return false;
                }
                if needle.is_empty() {
                    return true;
                }
                if row.display_file.to_lowercase().contains(&needle) {
                    return true;
                }
                if row.level.as_deref().is_some_and(|l| l.to_lowercase().contains(&needle)) {
                    return true;
                }
                cols.iter().any(|col| self.cell_value(row, &col.key).to_lowercase().contains(&needle))
                    || row.cells.values().any(|c| c.value.to_lowercase().contains(&needle))
            })
            .map(|(idx, _)| idx)
            .collect();

        if let Some(sort_key) = self.sort_col.as_deref() {
            indices.sort_by(|&ai, &bi| {
                let a = &self.snapshot.rows[ai];
                let b = &self.snapshot.rows[bi];
                let va = self.cell_value(a, sort_key).to_lowercase();
                let vb = self.cell_value(b, sort_key).to_lowercase();
                let ord = va.cmp(&vb).then_with(|| a.row_id.cmp(&b.row_id));
                if self.sort_asc { ord } else { ord.reverse() }
            });
        }
        indices
    }

    /// Records a draft edit for `(row_idx, col_key)`, clearing it if it matches the original value.
    pub fn set_cell_edit(&mut self, row_idx: usize, col_key: &str, value: String) {
        let Some(row) = self.snapshot.rows.get(row_idx) else { return };
        let key = (row.row_id.clone(), col_key.to_string());
        let original = row.column_display_value(col_key);
        self.draft_resets.remove(&key);
        if value == original {
            self.draft_edits.remove(&key);
        } else {
            self.draft_edits.insert(key, value);
        }
    }

    /// Marks `(row_idx, col_key)` for reset to its inherited/computed value.
    pub fn reset_cell(&mut self, row_idx: usize, col_key: &str) {
        let Some(row) = self.snapshot.rows.get(row_idx) else { return };
        let key = (row.row_id.clone(), col_key.to_string());
        self.draft_edits.remove(&key);
        self.draft_resets.insert(key);
    }

    /// Fills all currently selected editable cells with `value`.
    pub fn bulk_fill_selected(&mut self, visible_rows: &[usize], value: &str) -> usize {
        let cols: Vec<(usize, String, bool)> =
            self.visible_columns().iter().enumerate().map(|(i, c)| (i, c.key.clone(), Self::is_col_editable(c))).collect();
        let selected: Vec<(usize, usize)> = self.selected_cells.iter().copied().collect();
        let mut count = 0;
        for (vr, vc) in selected {
            let Some(&row_idx) = visible_rows.get(vr) else { continue };
            let Some((_, col_key, editable)) = cols.get(vc) else { continue };
            if !*editable {
                continue;
            }
            self.set_cell_edit(row_idx, col_key, value.to_string());
            count += 1;
        }
        count
    }

    /// Marks all currently selected editable cells for reset back to inherited/computed values.
    pub fn reset_selected(&mut self, visible_rows: &[usize]) -> usize {
        let cols: Vec<(usize, String, bool)> =
            self.visible_columns().iter().enumerate().map(|(i, c)| (i, c.key.clone(), Self::is_col_editable(c))).collect();
        let selected: Vec<(usize, usize)> = self.selected_cells.iter().copied().collect();
        let mut count = 0;
        for (vr, vc) in selected {
            let Some(&row_idx) = visible_rows.get(vr) else { continue };
            let Some((_, col_key, editable)) = cols.get(vc) else { continue };
            if !*editable {
                continue;
            }
            self.reset_cell(row_idx, col_key);
            count += 1;
        }
        count
    }

    /// Serializes the selected rectangular block (or active cell) as TSV for clipboard copy.
    pub fn selected_block_as_tsv(&self, visible_rows: &[usize]) -> String {
        let cols = self.visible_columns();
        let coords: Vec<(usize, usize)> = if !self.selected_cells.is_empty() {
            self.selected_cells.iter().copied().collect()
        } else if let Some(active) = self.active_cell {
            vec![active]
        } else {
            return String::new();
        };
        let (mut r_min, mut r_max) = (usize::MAX, 0);
        let (mut c_min, mut c_max) = (usize::MAX, 0);
        for &(r, c) in &coords {
            r_min = r_min.min(r);
            r_max = r_max.max(r);
            c_min = c_min.min(c);
            c_max = c_max.max(c);
        }
        if r_min > r_max || c_min > c_max {
            return String::new();
        }
        let mut out = String::new();
        for vr in r_min..=r_max {
            if vr > r_min {
                out.push('\n');
            }
            let Some(&row_idx) = visible_rows.get(vr) else { continue };
            let Some(row) = self.snapshot.rows.get(row_idx) else { continue };
            for vc in c_min..=c_max {
                if vc > c_min {
                    out.push('\t');
                }
                if let Some(col) = cols.get(vc) {
                    let val = self.cell_value(row, &col.key);
                    out.push_str(&val.replace(['\t', '\r', '\n'], " "));
                }
            }
        }
        out
    }

    /// Pastes TSV text starting at `active_cell`, or fills all `selected_cells` when `text` is a
    /// single value without tabs or newlines. Returns the number of cells modified.
    pub fn paste_tsv(&mut self, visible_rows: &[usize], text: &str) -> usize {
        let trimmed = text.trim_end_matches(['\r', '\n']);
        if !trimmed.contains('\t') && !trimmed.contains('\n') && !trimmed.contains('\r') && self.selected_cells.len() > 1 {
            return self.bulk_fill_selected(visible_rows, trimmed);
        }
        let Some((start_r, start_c)) = self.active_cell.or_else(|| self.selected_cells.iter().next().copied()) else {
            return 0;
        };
        let cols: Vec<(String, bool)> = self.visible_columns().iter().map(|c| (c.key.clone(), Self::is_col_editable(c))).collect();
        let mut count = 0;
        for (dr, line) in trimmed.split('\n').enumerate() {
            let vr = start_r + dr;
            let Some(&row_idx) = visible_rows.get(vr) else { break };
            let line = line.strip_suffix('\r').unwrap_or(line);
            for (dc, cell) in line.split('\t').enumerate() {
                let vc = start_c + dc;
                let Some((col_key, editable)) = cols.get(vc) else { break };
                if !*editable {
                    continue;
                }
                self.set_cell_edit(row_idx, col_key, cell.to_string());
                count += 1;
            }
        }
        count
    }

    /// Builds a deterministic [`PropertyTableBatchUpdate`] from all pending draft edits/resets.
    pub fn build_batch_update(&self) -> PropertyTableBatchUpdate {
        let row_by_id: BTreeMap<&str, &PropertyTableRow> = self.snapshot.rows.iter().map(|r| (r.row_id.as_str(), r)).collect();
        let has_project = self.snapshot.has_project;

        let mut project_set: BTreeMap<String, String> = BTreeMap::new();
        let mut project_remove: BTreeSet<String> = BTreeSet::new();
        let mut patches: BTreeMap<(PathBuf, Option<String>), PropertyRowPatch> = BTreeMap::new();

        for ((row_id, key), value) in &self.draft_edits {
            if default_property_target(key, true, has_project) == PropertyTarget::Project {
                project_remove.remove(key);
                project_set.insert(key.clone(), value.clone());
            } else if let Some(row) = row_by_id.get(row_id.as_str()) {
                let entry = patches.entry((row.model_path.clone(), row.level.clone())).or_insert_with(|| PropertyRowPatch {
                    model_path: row.model_path.clone(),
                    level: row.level.clone(),
                    ..Default::default()
                });
                entry.remove.retain(|k| k != key);
                entry.set.insert(key.clone(), value.clone());
            }
        }

        for (row_id, key) in &self.draft_resets {
            if default_property_target(key, true, has_project) == PropertyTarget::Project {
                project_set.remove(key);
                project_remove.insert(key.clone());
            } else if let Some(row) = row_by_id.get(row_id.as_str()) {
                let entry = patches.entry((row.model_path.clone(), row.level.clone())).or_insert_with(|| PropertyRowPatch {
                    model_path: row.model_path.clone(),
                    level: row.level.clone(),
                    ..Default::default()
                });
                entry.set.remove(key);
                if !entry.remove.contains(key) {
                    entry.remove.push(key.clone());
                }
            }
        }

        for patch in patches.values_mut() {
            patch.remove.sort();
            patch.remove.dedup();
        }

        PropertyTableBatchUpdate { project_set, project_remove: project_remove.into_iter().collect(), rows: patches.into_values().collect() }
    }

    /// Exports currently visible rows and columns using `delimiter` (`'\t'` or `';'`).
    pub fn export_visible_delimited(&self, visible_rows: &[usize], delimiter: char) -> String {
        let rows: Vec<PropertyTableRow> = visible_rows
            .iter()
            .filter_map(|&idx| self.snapshot.rows.get(idx))
            .map(|row| {
                let mut cloned = row.clone();
                for col in self.visible_columns() {
                    if Self::is_col_editable(col) {
                        let key = (row.row_id.clone(), col.key.clone());
                        if let Some(edited) = self.draft_edits.get(&key) {
                            cloned.cells.entry(col.key.clone()).and_modify(|c| c.value = edited.clone()).or_insert_with(|| {
                                mcadr_model::drawing::ResolvedProperty {
                                    value: edited.clone(),
                                    origin: PropertyOrigin::Model,
                                    inherited: None,
                                    default_target: default_property_target(&col.key, true, self.snapshot.has_project),
                                }
                            });
                        } else if self.draft_resets.contains(&key) {
                            cloned.cells.remove(&col.key);
                        }
                    }
                }
                cloned
            })
            .collect();
        export_property_table_delimited(&rows, self.visible_columns(), delimiter)
    }

    fn select_range(&mut self, from: (usize, usize), to: (usize, usize)) {
        self.selected_cells.clear();
        let (r0, r1) = (from.0.min(to.0), from.0.max(to.0));
        let (c0, c1) = (from.1.min(to.1), from.1.max(to.1));
        for r in r0..=r1 {
            for c in c0..=c1 {
                self.selected_cells.insert((r, c));
            }
        }
    }

    fn step_editable_cell(&self, from: (usize, usize), forward: bool, row_count: usize) -> Option<(usize, usize)> {
        let cols = self.visible_columns();
        if row_count == 0 || cols.is_empty() {
            return None;
        }
        let col_count = cols.len();
        let total = row_count * col_count;
        let mut linear = from.0.min(row_count - 1) * col_count + from.1.min(col_count - 1);
        for _ in 0..total {
            linear = if forward { (linear + 1) % total } else { (linear + total - 1) % total };
            let r = linear / col_count;
            let c = linear % col_count;
            if Self::is_col_editable(&cols[c]) {
                return Some((r, c));
            }
        }
        None
    }

    /// Draws the linked-properties table window and returns an optional action for the host app.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        i18n: &I18n,
        has_drawing: bool,
        has_model: bool,
        has_project: bool,
        tab_colors: &BTreeMap<String, [u8; 3]>,
    ) -> Option<LinkedPropertiesAction> {
        if !self.open {
            return None;
        }

        let mut action: Option<LinkedPropertiesAction> = None;
        let mut open = self.open;
        let title = i18n.t("lp-window-title", "Linked properties").to_string();
        let screen = ctx.content_rect().shrink(6.0);

        egui::Window::new(title)
            .id(egui::Id::new("linked_properties_window"))
            .open(&mut open)
            .fixed_pos(screen.min)
            .fixed_size(screen.size())
            .resizable(false)
            .collapsible(false)
            .show(ctx, |ui| {
                let can_folder = has_project || has_model || has_drawing;
                let mut text_input_focused = false;

                // Top toolbar: scope, refresh, profile, filter, issues toggle, exports.
                ui.horizontal_wrapped(|ui| {
                    let prev_scope = self.scope_kind;
                    ui.label(i18n.t("lp-scope", "Scope:"));
                    ui.add_enabled_ui(has_drawing, |ui| {
                        ui.selectable_value(&mut self.scope_kind, ScopeKind::Drawing, i18n.t("lp-scope-drawing", "Drawing"));
                    });
                    ui.add_enabled_ui(has_model, |ui| {
                        ui.selectable_value(&mut self.scope_kind, ScopeKind::ActiveModel, i18n.t("lp-scope-model", "Model"));
                    });
                    ui.add_enabled_ui(can_folder, |ui| {
                        ui.selectable_value(&mut self.scope_kind, ScopeKind::ProjectFolder, i18n.t("lp-scope-folder", "Project folder"));
                    });
                    if self.scope_kind != prev_scope {
                        action = Some(LinkedPropertiesAction::Reload);
                    }

                    if ui.button(i18n.t("lp-refresh", "Refresh")).clicked() {
                        action = Some(LinkedPropertiesAction::Reload);
                    }

                    ui.separator();

                    if !self.profiles.is_empty() {
                        ui.label(i18n.t("lp-profile", "Profile:"));
                        let current_name = self.profiles.get(self.selected_profile).map_or("", |p| p.name.as_str()).to_string();
                        egui::ComboBox::from_id_salt("lp_profile_combo").selected_text(current_name).show_ui(ui, |ui| {
                            for (i, profile) in self.profiles.iter().enumerate() {
                                if ui.selectable_value(&mut self.selected_profile, i, &profile.name).changed() {
                                    self.sort_col = profile.sort_by.clone();
                                    self.sort_asc = true;
                                    self.editing_cell = None;
                                }
                            }
                        });
                    }

                    ui.separator();

                    let filter_resp =
                        ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text(i18n.t("lp-filter-hint", "Filter...")).desired_width(150.0));
                    if filter_resp.has_focus() {
                        text_input_focused = true;
                    }
                    ui.checkbox(&mut self.only_issues, i18n.t("lp-only-issues", "Only issues"));
                });

                let visible_rows = self.visible_row_indices();

                // Second compact bar: bulk actions, copy/export, discard, apply.
                ui.horizontal_wrapped(|ui| {
                    let bulk_resp = ui.add(
                        egui::TextEdit::singleline(&mut self.bulk_fill_text)
                            .hint_text(i18n.t("lp-bulk-hint", "Value for selected"))
                            .desired_width(150.0),
                    );
                    if bulk_resp.has_focus() {
                        text_input_focused = true;
                    }

                    let has_selection = !self.selected_cells.is_empty();
                    if ui.add_enabled(has_selection, egui::Button::new(i18n.t("lp-fill-selected", "Fill selected"))).clicked() {
                        let n = self.bulk_fill_selected(&visible_rows, &self.bulk_fill_text.clone());
                        self.status_message = Some(i18n.f("lp-status-filled", "Filled { $n } cells", &[("n", &n.to_string())]));
                    }

                    if ui
                        .add_enabled(has_selection, egui::Button::new(i18n.t("lp-reset-inherit", "Reset to inherit")))
                        .on_hover_text(i18n.t("lp-reset-inherit-hint", "Reset selected cells to inherited or computed values"))
                        .clicked()
                    {
                        let n = self.reset_selected(&visible_rows);
                        self.status_message = Some(i18n.f("lp-status-reset", "Marked { $n } cells for reset", &[("n", &n.to_string())]));
                    }

                    ui.separator();

                    if ui
                        .button(i18n.t("lp-copy-tsv", "Copy TSV"))
                        .on_hover_text(i18n.t("lp-copy-tsv-hint", "Copy table as tab-separated values for Excel"))
                        .clicked()
                    {
                        let tsv = self.export_visible_delimited(&visible_rows, '\t');
                        ctx.copy_text(tsv);
                        self.status_message = Some(i18n.t("lp-status-copied-tsv", "Copied table as TSV").to_string());
                    }
                    if ui
                        .button(i18n.t("lp-copy-csv", "Copy CSV"))
                        .on_hover_text(i18n.t("lp-copy-csv-hint", "Copy table as semicolon-separated CSV"))
                        .clicked()
                    {
                        let csv = self.export_visible_delimited(&visible_rows, ';');
                        ctx.copy_text(csv);
                        self.status_message = Some(i18n.t("lp-status-copied-csv", "Copied table as CSV").to_string());
                    }

                    ui.separator();

                    let changed = self.change_count();
                    let has_changes = self.has_changes();
                    if ui.add_enabled(has_changes, egui::Button::new(i18n.t("lp-discard", "Discard"))).clicked() {
                        self.clear_drafts();
                        self.status_message = Some(i18n.t("lp-status-discarded", "Discarded unsaved edits").to_string());
                    }

                    let apply_label = i18n.f("lp-apply", "Apply ({ $n })", &[("n", &changed.to_string())]);
                    let accent = ui.visuals().selection.bg_fill;
                    let apply_btn = egui::Button::new(RichText::new(apply_label).strong().color(if has_changes {
                        Color32::WHITE
                    } else {
                        ui.visuals().weak_text_color()
                    }))
                    .fill(if has_changes { accent } else { ui.visuals().widgets.inactive.bg_fill });
                    if ui.add_enabled(has_changes, apply_btn).clicked() {
                        let batch = self.build_batch_update();
                        if !batch.is_empty() {
                            action = Some(LinkedPropertiesAction::Apply(batch));
                        }
                    }
                });

                ui.separator();

                // Keyboard & clipboard handling for cell navigation and TSV copy/paste.
                if self.editing_cell.is_none() && !text_input_focused {
                    let mut copy_req = false;
                    let mut paste_text: Option<String> = None;
                    let mut move_dir: Option<(isize, isize, bool)> = None;
                    let mut start_edit = false;
                    let mut tab_dir: Option<bool> = None;

                    ctx.input(|i| {
                        let shift = i.modifiers.shift;
                        let cmd = i.modifiers.command || i.modifiers.ctrl;
                        for ev in &i.events {
                            match ev {
                                egui::Event::Copy => copy_req = true,
                                egui::Event::Paste(text) => paste_text = Some(text.clone()),
                                egui::Event::Key { key: Key::C, pressed: true, .. } if cmd => copy_req = true,
                                egui::Event::Key { key: Key::ArrowUp, pressed: true, .. } => move_dir = Some((-1, 0, shift)),
                                egui::Event::Key { key: Key::ArrowDown, pressed: true, .. } => move_dir = Some((1, 0, shift)),
                                egui::Event::Key { key: Key::ArrowLeft, pressed: true, .. } => move_dir = Some((0, -1, shift)),
                                egui::Event::Key { key: Key::ArrowRight, pressed: true, .. } => move_dir = Some((0, 1, shift)),
                                egui::Event::Key { key: Key::Enter, pressed: true, .. } | egui::Event::Key { key: Key::F2, pressed: true, .. } => {
                                    start_edit = true;
                                }
                                egui::Event::Key { key: Key::Tab, pressed: true, .. } => tab_dir = Some(!shift),
                                _ => {}
                            }
                        }
                    });

                    if copy_req && (!self.selected_cells.is_empty() || self.active_cell.is_some()) {
                        let tsv = self.selected_block_as_tsv(&visible_rows);
                        if !tsv.is_empty() {
                            ctx.copy_text(tsv);
                            self.status_message = Some(i18n.t("lp-status-copied-selection", "Copied selection as TSV").to_string());
                        }
                    }
                    if let Some(text) = paste_text {
                        let n = self.paste_tsv(&visible_rows, &text);
                        if n > 0 {
                            self.status_message = Some(i18n.f("lp-status-pasted", "Pasted into { $n } cells", &[("n", &n.to_string())]));
                        }
                    }
                    if let Some((dr, dc, shift)) = move_dir
                        && !visible_rows.is_empty()
                        && !self.visible_columns().is_empty()
                    {
                        let (cur_r, cur_c) = self.active_cell.unwrap_or((0, 0));
                        let nr = (cur_r as isize + dr).clamp(0, visible_rows.len() as isize - 1) as usize;
                        let nc = (cur_c as isize + dc).clamp(0, self.visible_columns().len() as isize - 1) as usize;
                        self.active_cell = Some((nr, nc));
                        if shift {
                            let anchor = self.anchor.unwrap_or((cur_r, cur_c));
                            self.anchor = Some(anchor);
                            self.select_range(anchor, (nr, nc));
                        } else {
                            self.anchor = Some((nr, nc));
                            self.selected_cells.clear();
                            self.selected_cells.insert((nr, nc));
                        }
                    }
                    if let Some(forward) = tab_dir
                        && let Some(cur) = self.active_cell
                        && let Some(next) = self.step_editable_cell(cur, forward, visible_rows.len())
                    {
                        self.active_cell = Some(next);
                        self.anchor = Some(next);
                        self.selected_cells.clear();
                        self.selected_cells.insert(next);
                    }
                    if start_edit
                        && let Some((vr, vc)) = self.active_cell
                        && self.visible_columns().get(vc).is_some_and(Self::is_col_editable)
                    {
                        self.editing_cell = Some((vr, vc));
                        self.focus_edit = true;
                    }
                }

                // Table body with pinned horizontal+vertical ScrollArea.
                let issue_maps = IssueMaps::from_snapshot(&self.snapshot);
                let dark = ui.visuals().dark_mode;
                let dirty_bg = Color32::from_rgba_unmultiplied(245, 198, 66, if dark { 52 } else { 64 });
                let error_bg = Color32::from_rgba_unmultiplied(220, 68, 55, if dark { 64 } else { 48 });
                let selected_bg = ui.visuals().selection.bg_fill.linear_multiply(0.32);
                let header_bg = ui.visuals().faint_bg_color;
                let active_stroke = Stroke::new(1.5, ui.visuals().selection.bg_fill);
                let grid_stroke = Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color);
                let weak_color = ui.visuals().weak_text_color();

                let cols: Vec<PropertyColumn> = self.visible_columns().to_vec();
                let row_h = 24.0;
                let footer_h = 28.0;
                let table_h = (ui.available_height() - footer_h).max(120.0);

                let mut pending_nav: Option<CellNav> = None;

                egui::ScrollArea::both().id_salt("lp_table_scroll").max_height(table_h).auto_shrink([false, false]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;

                    // Header row.
                    ui.horizontal(|ui| {
                        for col in &cols {
                            let is_sorted = self.sort_col.as_deref() == Some(col.key.as_str());
                            let arrow = if is_sorted { if self.sort_asc { " ^" } else { " v" } } else { "" };
                            let (rect, resp) = ui.allocate_exact_size(Vec2::new(col.width_px, row_h + 2.0), Sense::click());
                            ui.painter().rect_filled(rect, 0.0, header_bg);
                            ui.painter().rect_stroke(rect, 0.0, grid_stroke, StrokeKind::Inside);
                            let text_pos = rect.left_center() + Vec2::new(6.0, 0.0);
                            let text = format!("{}{arrow}", col.header);
                            let font = egui::FontId::proportional(13.0);
                            ui.painter().text(text_pos, egui::Align2::LEFT_CENTER, text, font, ui.visuals().strong_text_color());
                            if resp.clicked() {
                                if is_sorted {
                                    self.sort_asc = !self.sort_asc;
                                } else {
                                    self.sort_col = Some(col.key.clone());
                                    self.sort_asc = true;
                                }
                            }
                        }
                    });

                    if visible_rows.is_empty() {
                        ui.add_space(12.0);
                        ui.label(RichText::new(i18n.t("lp-empty", "No rows match the current scope or filter.")).color(weak_color));
                    }

                    // Data rows.
                    for (vr, &row_idx) in visible_rows.iter().enumerate() {
                        let Some(row) = self.snapshot.rows.get(row_idx).cloned() else { continue };
                        let kind_rgb = tab_colors.get(row.doc_kind.tab_color_key()).copied();
                        let row_bg = if let Some([r, g, b]) = kind_rgb {
                            let alpha = if row.level.is_some() { 34 } else { 58 };
                            Color32::from_rgba_unmultiplied(r, g, b, alpha)
                        } else if vr % 2 == 1 {
                            ui.visuals().faint_bg_color
                        } else {
                            Color32::TRANSPARENT
                        };

                        ui.horizontal(|ui| {
                            for (vc, col) in cols.iter().enumerate() {
                                let size = Vec2::new(col.width_px, row_h);
                                let cell_key = (row.row_id.clone(), col.key.clone());
                                let is_edited = self.draft_edits.contains_key(&cell_key);
                                let is_reset = self.draft_resets.contains(&cell_key);
                                let is_dirty = is_edited || is_reset;
                                let is_dup = col.key == "designation" && issue_maps.duplicate_rows.contains_key(&row_idx);
                                let is_missing_req = issue_maps.missing_required.contains(&(row_idx, col.key.clone()));
                                let is_selected = self.selected_cells.contains(&(vr, vc));
                                let is_active = self.active_cell == Some((vr, vc));
                                let is_editing = self.editing_cell == Some((vr, vc));

                                // Service columns: clickable file / drawing links.
                                if col.key == COL_FILE {
                                    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
                                    ui.painter().rect_filled(rect, 0.0, row_bg);
                                    if let Some([r, g, b]) = kind_rgb {
                                        let stripe = egui::Rect::from_min_max(rect.min, egui::pos2(rect.min.x + 4.0, rect.max.y));
                                        ui.painter().rect_filled(stripe, 0.0, Color32::from_rgb(r, g, b));
                                    }
                                    ui.painter().rect_stroke(rect, 0.0, grid_stroke, StrokeKind::Inside);
                                    let can_open = !row.model_path.as_os_str().is_empty();
                                    let color = if can_open { ui.visuals().hyperlink_color } else { ui.visuals().text_color() };
                                    ui.painter().with_clip_rect(rect.shrink(3.0)).text(
                                        rect.left_center() + Vec2::new(8.0, 0.0),
                                        egui::Align2::LEFT_CENTER,
                                        &row.display_file,
                                        egui::FontId::proportional(12.5),
                                        color,
                                    );
                                    let resp = if can_open {
                                        resp.on_hover_text(i18n.f(
                                            "lp-open-model-hint",
                                            "Open model: { $path }",
                                            &[("path", &row.model_path.display().to_string())],
                                        ))
                                    } else {
                                        resp
                                    };
                                    if can_open && resp.clicked() {
                                        action = Some(LinkedPropertiesAction::OpenModel(row.model_path.clone()));
                                    }
                                    continue;
                                }

                                if col.key == COL_DRAWING {
                                    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
                                    let drw_rgb = row.drawing_path.as_ref().and_then(|_| tab_colors.get("drawing").copied());
                                    let drw_bg = drw_rgb.map_or(row_bg, |[r, g, b]| Color32::from_rgba_unmultiplied(r, g, b, 58));
                                    ui.painter().rect_filled(rect, 0.0, drw_bg);
                                    if let Some([r, g, b]) = drw_rgb {
                                        let stripe = egui::Rect::from_min_max(rect.min, egui::pos2(rect.min.x + 3.0, rect.max.y));
                                        ui.painter().rect_filled(stripe, 0.0, Color32::from_rgb(r, g, b));
                                    }
                                    ui.painter().rect_stroke(rect, 0.0, grid_stroke, StrokeKind::Inside);
                                    if let Some(dpath) = row.drawing_path.as_ref() {
                                        let label =
                                            dpath.file_name().map_or_else(|| dpath.display().to_string(), |n| n.to_string_lossy().into_owned());
                                        ui.painter().with_clip_rect(rect.shrink(3.0)).text(
                                            rect.left_center() + Vec2::new(5.0, 0.0),
                                            egui::Align2::LEFT_CENTER,
                                            label,
                                            egui::FontId::proportional(12.5),
                                            ui.visuals().hyperlink_color,
                                        );
                                        if resp
                                            .on_hover_text(i18n.f(
                                                "lp-open-drawing-hint",
                                                "Open drawing: { $path }",
                                                &[("path", &dpath.display().to_string())],
                                            ))
                                            .clicked()
                                        {
                                            action = Some(LinkedPropertiesAction::OpenDrawing(dpath.clone()));
                                        }
                                    } else {
                                        ui.painter().text(
                                            rect.center(),
                                            egui::Align2::CENTER_CENTER,
                                            "—",
                                            egui::FontId::proportional(12.5),
                                            weak_color,
                                        );
                                        resp.on_hover_text(i18n.t("lp-missing-drawing-hint", "No linked drawing found for this model"));
                                    }
                                    continue;
                                }

                                if col.key == COL_LEVEL || col.key == COL_OVERRIDES || !Self::is_col_editable(col) {
                                    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                                    ui.painter().rect_filled(rect, 0.0, row_bg);
                                    ui.painter().rect_stroke(rect, 0.0, grid_stroke, StrokeKind::Inside);
                                    let text = self.cell_value(&row, &col.key);
                                    ui.painter().with_clip_rect(rect.shrink(3.0)).text(
                                        rect.left_center() + Vec2::new(5.0, 0.0),
                                        egui::Align2::LEFT_CENTER,
                                        text,
                                        egui::FontId::proportional(12.5),
                                        weak_color,
                                    );
                                    continue;
                                }

                                // Editable property cell.
                                let cell_bg = if is_dup {
                                    error_bg
                                } else if is_dirty {
                                    dirty_bg
                                } else if is_selected {
                                    selected_bg
                                } else {
                                    row_bg
                                };

                                if is_editing {
                                    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                                    ui.painter().rect_filled(rect, 0.0, cell_bg);
                                    let mut buf = self.cell_value(&row, &col.key);
                                    let te_id = egui::Id::new(("lp_cell_edit", vr, vc));
                                    let resp = ui.put(
                                        rect.shrink(1.0),
                                        egui::TextEdit::singleline(&mut buf).id(te_id).desired_width(col.width_px - 4.0).margin(Vec2::new(4.0, 2.0)),
                                    );
                                    if self.focus_edit {
                                        resp.request_focus();
                                        self.focus_edit = false;
                                    }
                                    if resp.changed() {
                                        self.set_cell_edit(row_idx, &col.key, buf);
                                    }
                                    let (enter, esc, tab, shift) = ui.input(|i| {
                                        (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape), i.key_pressed(Key::Tab), i.modifiers.shift)
                                    });
                                    if esc {
                                        pending_nav = Some(CellNav::StopEdit);
                                    } else if enter {
                                        pending_nav = Some(CellNav::Down(vr, vc));
                                    } else if tab {
                                        pending_nav = Some(CellNav::Tab(vr, vc, !shift));
                                    } else if resp.lost_focus() {
                                        pending_nav = Some(CellNav::StopEdit);
                                    }
                                } else {
                                    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
                                    ui.painter().rect_filled(rect, 0.0, cell_bg);
                                    if is_active {
                                        ui.painter().rect_stroke(rect, 0.0, active_stroke, StrokeKind::Inside);
                                    } else {
                                        ui.painter().rect_stroke(rect, 0.0, grid_stroke, StrokeKind::Inside);
                                    }

                                    let origin = row.cells.get(&col.key).map(|c| c.origin);
                                    let inherited = !is_edited && is_inherited_origin(origin);
                                    let text_color = if is_reset {
                                        weak_color
                                    } else if is_dup {
                                        Color32::from_rgb(200, 50, 45)
                                    } else if inherited {
                                        weak_color
                                    } else {
                                        ui.visuals().text_color()
                                    };
                                    let display = if is_reset {
                                        i18n.t("lp-cell-reset-mark", "(inherit)").to_string()
                                    } else {
                                        self.cell_value(&row, &col.key)
                                    };
                                    ui.painter().with_clip_rect(rect.shrink(3.0)).text(
                                        rect.left_center() + Vec2::new(5.0, 0.0),
                                        egui::Align2::LEFT_CENTER,
                                        display,
                                        egui::FontId::proportional(12.5),
                                        text_color,
                                    );

                                    let resp = if is_dup {
                                        let dup = &issue_maps.duplicate_rows[&row_idx];
                                        resp.on_hover_text(i18n.f("lp-dup-designation", "Duplicate designation: { $value }", &[("value", dup)]))
                                    } else if is_missing_req {
                                        resp.on_hover_text(i18n.t("lp-missing-required", "Required property is empty"))
                                    } else if let Some(orig) = origin {
                                        if is_edited {
                                            resp.on_hover_text(i18n.t("lp-edited-hint", "Unsaved change"))
                                        } else if is_reset {
                                            resp.on_hover_text(i18n.t("lp-reset-hint", "Will reset to inherited/computed value"))
                                        } else {
                                            let label = origin_label(orig, i18n);
                                            resp.on_hover_text(i18n.f("lp-origin-hint", "Source: { $source }", &[("source", label)]))
                                        }
                                    } else {
                                        resp
                                    };

                                    if resp.double_clicked() {
                                        self.active_cell = Some((vr, vc));
                                        self.anchor = Some((vr, vc));
                                        self.selected_cells.clear();
                                        self.selected_cells.insert((vr, vc));
                                        self.editing_cell = Some((vr, vc));
                                        self.focus_edit = true;
                                    } else if resp.clicked() {
                                        let (shift, ctrl) = ui.input(|i| (i.modifiers.shift, i.modifiers.command || i.modifiers.ctrl));
                                        if shift {
                                            let anchor = self.anchor.unwrap_or((vr, vc));
                                            self.anchor = Some(anchor);
                                            self.select_range(anchor, (vr, vc));
                                            self.active_cell = Some((vr, vc));
                                        } else if ctrl {
                                            if !self.selected_cells.remove(&(vr, vc)) {
                                                self.selected_cells.insert((vr, vc));
                                            }
                                            self.anchor = Some((vr, vc));
                                            self.active_cell = Some((vr, vc));
                                        } else if is_active && self.selected_cells.len() == 1 {
                                            self.editing_cell = Some((vr, vc));
                                            self.focus_edit = true;
                                        } else {
                                            self.selected_cells.clear();
                                            self.selected_cells.insert((vr, vc));
                                            self.anchor = Some((vr, vc));
                                            self.active_cell = Some((vr, vc));
                                        }
                                    }
                                }
                            }
                        });
                    }
                });

                if let Some(nav) = pending_nav {
                    match nav {
                        CellNav::StopEdit => {
                            self.editing_cell = None;
                            self.focus_edit = false;
                        }
                        CellNav::Down(vr, vc) => {
                            let next_r = (vr + 1).min(visible_rows.len().saturating_sub(1));
                            self.active_cell = Some((next_r, vc));
                            self.anchor = Some((next_r, vc));
                            self.selected_cells.clear();
                            self.selected_cells.insert((next_r, vc));
                            self.editing_cell = None;
                            self.focus_edit = false;
                        }
                        CellNav::Tab(vr, vc, forward) => {
                            if let Some(next) = self.step_editable_cell((vr, vc), forward, visible_rows.len()) {
                                self.active_cell = Some(next);
                                self.anchor = Some(next);
                                self.selected_cells.clear();
                                self.selected_cells.insert(next);
                                self.editing_cell = Some(next);
                                self.focus_edit = true;
                            } else {
                                self.editing_cell = None;
                                self.focus_edit = false;
                            }
                        }
                    }
                }

                ui.separator();

                // Bottom status bar.
                ui.horizontal(|ui| {
                    let total = self.snapshot.rows.len();
                    let shown = visible_rows.len();
                    let issues_count = self.snapshot.issues.len();
                    let unsaved = self.change_count();
                    ui.label(i18n.f(
                        "lp-status-summary",
                        "Rows: { $shown } / { $total } | Issues: { $issues } | Unsaved: { $unsaved }",
                        &[
                            ("shown", &shown.to_string()),
                            ("total", &total.to_string()),
                            ("issues", &issues_count.to_string()),
                            ("unsaved", &unsaved.to_string()),
                        ],
                    ));
                    if let Some(err) = self.error.as_deref() {
                        ui.separator();
                        ui.label(RichText::new(err).color(Color32::from_rgb(205, 60, 50)));
                    } else if let Some(msg) = self.status_message.as_deref() {
                        ui.separator();
                        ui.label(RichText::new(msg).color(weak_color));
                    }
                });
            });

        self.open = open;
        action
    }
}

enum CellNav {
    StopEdit,
    Down(usize, usize),
    Tab(usize, usize, bool),
}

fn origin_label(origin: PropertyOrigin, i18n: &I18n) -> &str {
    match origin {
        PropertyOrigin::Project => i18n.t("tb-edit-source-project", "Project"),
        PropertyOrigin::ComputedModel => i18n.t("tb-edit-source-auto", "Auto"),
        PropertyOrigin::Model => i18n.t("tb-edit-source-model", "Model"),
        PropertyOrigin::ModelLevel => i18n.t("tb-edit-source-variant", "Variant"),
        PropertyOrigin::AutoSheet => i18n.t("tb-edit-source-auto", "Auto"),
        PropertyOrigin::Drawing => i18n.t("tb-edit-source-drawing", "Drawing"),
        PropertyOrigin::Sheet => i18n.t("tb-edit-source-sheet", "Sheet"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;
    use mcadr_model::drawing::{ResolvedProperty, eskd_default_profile, validate_property_table};

    fn prop(value: &str, origin: PropertyOrigin) -> ResolvedProperty {
        ResolvedProperty { value: value.into(), origin, inherited: None, default_target: PropertyTarget::Model }
    }

    fn sample_snapshot() -> PropertyTableSnapshot {
        let rows = vec![
            PropertyTableRow {
                row_id: "/p/alpha.json#".into(),
                doc_kind: mcadr_model::drawing::LinkedDocKind::Part,
                model_path: PathBuf::from("/p/alpha.json"),
                display_file: "alpha.json".into(),
                level: None,
                drawing_path: Some(PathBuf::from("/p/alpha.drawing.json")),
                has_drawing_overrides: false,
                cells: BTreeMap::from([
                    ("designation".into(), prop("AB.001", PropertyOrigin::Model)),
                    ("title".into(), prop("Bracket", PropertyOrigin::Model)),
                    ("material".into(), prop("Steel 20", PropertyOrigin::ComputedModel)),
                    ("org".into(), prop("ACME", PropertyOrigin::Project)),
                    ("roles.developer".into(), prop("Ivanov", PropertyOrigin::Project)),
                ]),
            },
            PropertyTableRow {
                row_id: "/p/beta.json#".into(),
                doc_kind: mcadr_model::drawing::LinkedDocKind::Assembly,
                model_path: PathBuf::from("/p/beta.json"),
                display_file: "beta.json".into(),
                level: None,
                drawing_path: None,
                has_drawing_overrides: false,
                cells: BTreeMap::from([
                    ("designation".into(), prop("AB.001", PropertyOrigin::Model)),
                    ("title".into(), prop("Plate", PropertyOrigin::Model)),
                    ("org".into(), prop("ACME", PropertyOrigin::Project)),
                ]),
            },
            PropertyTableRow {
                row_id: "/p/beta.json#v2".into(),
                doc_kind: mcadr_model::drawing::LinkedDocKind::Part,
                model_path: PathBuf::from("/p/beta.json"),
                display_file: "beta.json".into(),
                level: Some("v2".into()),
                drawing_path: None,
                has_drawing_overrides: false,
                cells: BTreeMap::from([
                    ("designation".into(), prop("AB.002", PropertyOrigin::ModelLevel)),
                    ("title".into(), prop("Plate v2", PropertyOrigin::ModelLevel)),
                    ("org".into(), prop("ACME", PropertyOrigin::Project)),
                ]),
            },
        ];
        let issues = validate_property_table(&rows);
        PropertyTableSnapshot { rows, issues, has_project: true, project_root: Some(PathBuf::from("/p")) }
    }

    #[test]
    fn filter_sort_and_issues_work_deterministically() {
        let mut state = LinkedPropertiesState::default();
        state.set_snapshot(sample_snapshot(), vec![eskd_default_profile()]);

        // Default profile sorts by designation ascending.
        let vis = state.visible_row_indices();
        assert_eq!(vis, vec![0, 1, 2]);

        // Sort descending by title.
        state.sort_col = Some("title".into());
        state.sort_asc = false;
        assert_eq!(state.visible_row_indices(), vec![2, 1, 0]);

        // Filter narrows to beta rows.
        state.filter = "beta".into();
        state.sort_asc = true;
        assert_eq!(state.visible_row_indices(), vec![1, 2]);

        // Only issues filters to rows with issues (all three here: dup + missing drawing).
        state.filter.clear();
        state.only_issues = true;
        assert_eq!(state.visible_row_indices().len(), 3);
    }

    #[test]
    fn edit_bulk_fill_paste_reset_and_batch_routing() {
        let mut state = LinkedPropertiesState::default();
        state.set_snapshot(sample_snapshot(), vec![eskd_default_profile()]);
        let vis = state.visible_row_indices();
        // Column indices in eskd_default_profile():
        // 0=@file, 1=@level, 2=designation, 3=title, 4=material, 5=mass, 6=litera, 7=roles.developer, 10=org, 11=@drawing
        state.set_cell_edit(vis[0], "title", "Bracket A".into());
        // Setting back to original clears the draft.
        state.set_cell_edit(vis[0], "title", "Bracket".into());
        assert!(!state.has_changes());

        // Bulk fill across two rows in column 6 (litera).
        state.selected_cells.insert((0, 6));
        state.selected_cells.insert((1, 6));
        assert_eq!(state.bulk_fill_selected(&vis, "O"), 2);

        // Paste TSV starting at (0, 2) (designation, title).
        state.active_cell = Some((0, 2));
        state.selected_cells = BTreeSet::from([(0, 2)]);
        assert_eq!(state.paste_tsv(&vis, "AB.100\tMain\nAB.101\tSub"), 4);

        // Edit a project-level property and reset another.
        state.set_cell_edit(vis[0], "org", "NEW ORG".into());
        state.reset_cell(vis[0], "roles.developer");
        // Reset a model-level cell.
        state.selected_cells = BTreeSet::from([(0, 4)]);
        assert_eq!(state.reset_selected(&vis), 1);

        // Copy TSV reflects draft edits.
        state.selected_cells = BTreeSet::from([(0, 2), (0, 3)]);
        assert_eq!(state.selected_block_as_tsv(&vis), "AB.100\tMain");

        let batch = state.build_batch_update();
        assert_eq!(batch.project_set.get("org").map(String::as_str), Some("NEW ORG"));
        assert_eq!(batch.project_remove, vec!["roles.developer".to_string()]);
        assert_eq!(batch.rows.len(), 2);

        let alpha = batch.rows.iter().find(|r| r.model_path.as_path() == std::path::Path::new("/p/alpha.json")).unwrap();
        assert_eq!(alpha.level, None);
        assert_eq!(alpha.set.get("designation").map(String::as_str), Some("AB.100"));
        assert_eq!(alpha.set.get("title").map(String::as_str), Some("Main"));
        assert_eq!(alpha.set.get("litera").map(String::as_str), Some("O"));
        assert_eq!(alpha.remove, vec!["material".to_string()]);

        let beta = batch.rows.iter().find(|r| r.model_path.as_path() == std::path::Path::new("/p/beta.json")).unwrap();
        assert_eq!(beta.set.get("designation").map(String::as_str), Some("AB.101"));
        assert_eq!(beta.set.get("title").map(String::as_str), Some("Sub"));
        assert_eq!(beta.set.get("litera").map(String::as_str), Some("O"));
    }

    #[test]
    fn kittest_opens_window_and_emits_apply_on_click() {
        struct HarnessState {
            state: LinkedPropertiesState,
            i18n: I18n,
            last_action: Option<LinkedPropertiesAction>,
        }
        let mut st = LinkedPropertiesState { open: true, ..Default::default() };
        st.set_snapshot(sample_snapshot(), vec![eskd_default_profile()]);
        let vis = st.visible_row_indices();
        st.set_cell_edit(vis[0], "title", "Updated Bracket".into());

        let mut h = egui_kittest::Harness::builder().with_size([1160.0, 700.0]).build_ui_state(
            |ui, s: &mut HarnessState| {
                let colors =
                    BTreeMap::from([("part".into(), [40, 120, 200]), ("assembly".into(), [200, 140, 40]), ("drawing".into(), [60, 170, 90])]);
                if let Some(act) = s.state.show(ui.ctx(), &s.i18n, true, true, true, &colors) {
                    s.last_action = Some(act);
                }
            },
            HarnessState { state: st, i18n: I18n::default(), last_action: None },
        );
        h.run();
        h.get_by_label("Apply (1)").click();
        h.run();

        match h.state().last_action.as_ref() {
            Some(LinkedPropertiesAction::Apply(batch)) => {
                assert_eq!(batch.rows.len(), 1);
                assert_eq!(batch.rows[0].set.get("title").map(String::as_str), Some("Updated Bracket"));
            }
            other => panic!("expected Apply action, got {other:?}"),
        }
    }
}
