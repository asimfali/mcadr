//! Tabular linked-properties collector, column profiles, validation, batch write-back
//! and CSV/TSV export (`Alt+C`, `status/linked-properties-editor.md`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use mcadr_graph::Evaluator;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::document::{DrawingDocument, Lookup};
use super::project_properties;
use super::properties::{
    PropertyLayers, PropertyOrigin, ResolvedProperty, apply_doc_property_edits, compute_model_properties, resolve_properties,
    write_project_properties,
};
use crate::{levels, parse_doc, to_json_doc, workspace};

/// Special read-only service column keys (prefixed with `@`).
pub const COL_FILE: &str = "@file";
pub const COL_LEVEL: &str = "@level";
pub const COL_DRAWING: &str = "@drawing";
pub const COL_OVERRIDES: &str = "@overrides";

/// One column in a linked-properties table profile.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PropertyColumn {
    /// Property key (e.g. `"designation"`, `"title"`, `"roles.developer"`) or service key (`"@file"`, `"@level"`, `"@drawing"`, `"@overrides"`).
    pub key: String,
    /// Display header shown in the table.
    pub header: String,
    /// Initial column width in logical pixels.
    #[serde(default = "default_col_width")]
    pub width_px: f32,
    /// Whether the column is read-only (service columns are always read-only).
    #[serde(default)]
    pub read_only: bool,
}

fn default_col_width() -> f32 {
    140.0
}

impl PropertyColumn {
    pub fn service(key: &str, header: &str, width_px: f32) -> Self {
        Self { key: key.into(), header: header.into(), width_px, read_only: true }
    }

    pub fn editable(key: &str, header: &str, width_px: f32) -> Self {
        Self { key: key.into(), header: header.into(), width_px, read_only: false }
    }

    pub fn is_service(&self) -> bool {
        self.key.starts_with('@')
    }
}

/// Named column configuration for the linked-properties table (analogous to `Properties.xml` / `Sequence.xml`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PropertyTableProfile {
    pub name: String,
    pub columns: Vec<PropertyColumn>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort_by: Option<String>,
}

/// Built-in default ESKD full column profile.
pub fn eskd_default_profile() -> PropertyTableProfile {
    PropertyTableProfile {
        name: "ЕСКД (основной)".into(),
        columns: vec![
            PropertyColumn::service(COL_FILE, "Файл", 180.0),
            PropertyColumn::service(COL_LEVEL, "Исполнение", 95.0),
            PropertyColumn::editable("designation", "Обозначение", 155.0),
            PropertyColumn::editable("title", "Наименование", 190.0),
            PropertyColumn::editable("material", "Материал", 180.0),
            PropertyColumn::editable("mass", "Масса", 75.0),
            PropertyColumn::editable("litera", "Лит.", 55.0),
            PropertyColumn::editable("roles.developer", "Разраб.", 110.0),
            PropertyColumn::editable("roles.checker", "Пров.", 110.0),
            PropertyColumn::editable("roles.approver", "Утв.", 110.0),
            PropertyColumn::editable("org", "Организация", 140.0),
            PropertyColumn::service(COL_DRAWING, "Чертёж", 90.0),
        ],
        sort_by: Some("designation".into()),
    }
}

/// Built-in compact ESKD profile for quick designation/title/material entry.
pub fn eskd_compact_profile() -> PropertyTableProfile {
    PropertyTableProfile {
        name: "ЕСКД (краткий)".into(),
        columns: vec![
            PropertyColumn::service(COL_FILE, "Файл", 180.0),
            PropertyColumn::service(COL_LEVEL, "Исполнение", 95.0),
            PropertyColumn::editable("designation", "Обозначение", 160.0),
            PropertyColumn::editable("title", "Наименование", 210.0),
            PropertyColumn::editable("material", "Материал", 190.0),
            PropertyColumn::editable("mass", "Масса", 80.0),
            PropertyColumn::editable("litera", "Лит.", 55.0),
            PropertyColumn::service(COL_DRAWING, "Чертёж", 90.0),
        ],
        sort_by: Some("designation".into()),
    }
}

/// Loads built-in profiles plus any custom `"property_profiles"` defined in `<project>/mcadr-project.json`.
pub fn load_property_profiles(project: Option<&Path>) -> Vec<PropertyTableProfile> {
    let mut out = vec![eskd_default_profile(), eskd_compact_profile()];
    let Some(project) = project else { return out };
    let path = project.join(workspace::PROJECT_FILE);
    let Ok(text) = fs::read_to_string(&path) else { return out };
    let Ok(Value::Object(root)) = serde_json::from_str::<Value>(&text) else { return out };
    let Some(Value::Array(items)) = root.get("property_profiles") else { return out };
    for item in items {
        if let Ok(profile) = serde_json::from_value::<PropertyTableProfile>(item.clone())
            && !profile.name.trim().is_empty()
            && !profile.columns.is_empty()
        {
            if let Some(existing) = out.iter_mut().find(|p| p.name == profile.name) {
                *existing = profile;
            } else {
                out.push(profile);
            }
        }
    }
    out
}

/// Reads optional folder exclusion names (`"property_exclude_dirs"`) from `<project>/mcadr-project.json`.
pub fn project_exclude_dirs(project: Option<&Path>) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = [".git", "target", "node_modules", ".vs", "bin", "obj"].into_iter().map(String::from).collect();
    let Some(project) = project else { return out };
    let path = project.join(workspace::PROJECT_FILE);
    let Ok(text) = fs::read_to_string(&path) else { return out };
    let Ok(Value::Object(root)) = serde_json::from_str::<Value>(&text) else { return out };
    if let Some(Value::Array(arr)) = root.get("property_exclude_dirs") {
        for v in arr {
            if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                out.insert(s.to_string());
            }
        }
    }
    out
}

/// Source scope for collecting linked property rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PropertyTableScope {
    /// All models (and active variants) referenced by a standalone drawing document.
    Drawing(PathBuf),
    /// The active model file (root + all its `Level` variants).
    ActiveModel(PathBuf),
    /// Recursive scan of a project or directory for MCADR model files (and their variants).
    Folder(PathBuf),
}

/// Document kind of a linked-properties row (matches UI tab color keys: `part`, `assembly`, `drawing`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkedDocKind {
    #[default]
    Part,
    Assembly,
    Drawing,
}

impl LinkedDocKind {
    /// Key matching `ui_tab_colors` in viewer settings (`part`, `assembly`, `drawing`).
    pub fn tab_color_key(self) -> &'static str {
        match self {
            Self::Part => "part",
            Self::Assembly => "assembly",
            Self::Drawing => "drawing",
        }
    }
}

/// One row in the linked-properties table (a model root or a specific variant `Level`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PropertyTableRow {
    /// Stable deterministic identifier `"<path>#<level_or_root>"`.
    pub row_id: String,
    /// Document kind (`part`, `assembly`, `drawing`) for UI color coding.
    #[serde(default)]
    pub doc_kind: LinkedDocKind,
    /// Path to the model file on disk (empty if unsaved in-memory model).
    pub model_path: PathBuf,
    /// Relative display path (from project root or file name).
    pub display_file: String,
    /// Variant name (`None` = root).
    pub level: Option<String>,
    /// Linked drawing path if found beside the model or in the project's drawing folder.
    pub drawing_path: Option<PathBuf>,
    /// `true` when the linked drawing has local drawing/sheet property overrides.
    pub has_drawing_overrides: bool,
    /// Resolved property values with full provenance (`Project -> ComputedModel -> Model -> ModelLevel`).
    pub cells: BTreeMap<String, ResolvedProperty>,
}

impl PropertyTableRow {
    /// Returns the display string for any column key (service `@*` or property key).
    pub fn column_display_value(&self, key: &str) -> String {
        match key {
            COL_FILE => self.display_file.clone(),
            COL_LEVEL => self.level.clone().unwrap_or_else(|| "—".into()),
            COL_DRAWING => {
                self.drawing_path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "—".into())
            }
            COL_OVERRIDES => {
                if self.has_drawing_overrides {
                    "Да".into()
                } else {
                    "—".into()
                }
            }
            _ => self.cells.get(key).map(|c| c.value.clone()).unwrap_or_default(),
        }
    }
}

/// Validation warning/error detected across rows of a linked-properties table.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PropertyValidationIssue {
    /// Multiple rows share the same non-empty `designation`.
    DuplicateDesignation { designation: String, row_indices: Vec<usize> },
    /// A required ESKD field (`designation` or `title`) is missing or blank.
    MissingRequired { row_index: usize, key: String },
    /// No linked drawing file was found for this model row.
    MissingDrawing { row_index: usize },
}

/// Complete snapshot returned by [`collect_property_table`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PropertyTableSnapshot {
    pub rows: Vec<PropertyTableRow>,
    pub issues: Vec<PropertyValidationIssue>,
    pub has_project: bool,
    pub project_root: Option<PathBuf>,
    #[serde(default)]
    pub numbering: super::numbering::NumberingConfig,
}

/// Edits to apply to a single `(model_path, level)` target.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PropertyRowPatch {
    pub model_path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub set: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove: Vec<String>,
}

/// Batch update produced by the linked-properties table editor (or MCP command).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PropertyTableBatchUpdate {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub project_set: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub project_remove: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rows: Vec<PropertyRowPatch>,
}

impl PropertyTableBatchUpdate {
    pub fn is_empty(&self) -> bool {
        self.project_set.is_empty() && self.project_remove.is_empty() && self.rows.iter().all(|r| r.set.is_empty() && r.remove.is_empty())
    }
}

/// Summary of files updated by [`apply_property_table_batch`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchApplyReport {
    pub updated_models: Vec<PathBuf>,
    pub updated_project: bool,
    pub updated_cells: usize,
}

/// Collects a deterministic [`PropertyTableSnapshot`] for the requested `scope`.
///
/// `lookup` allows reading unsaved open model documents from memory before falling back to disk.
pub fn collect_property_table(scope: &PropertyTableScope, project: Option<&Path>, lookup: &Lookup<'_>) -> Result<PropertyTableSnapshot, String> {
    let project_root = project.map(Path::to_path_buf).or_else(|| match scope {
        PropertyTableScope::Drawing(p) | PropertyTableScope::ActiveModel(p) | PropertyTableScope::Folder(p) => workspace::project_root(p),
    });
    let proj_ref = project_root.as_deref();
    let proj_props = project_properties(proj_ref)?;
    let has_project = proj_ref.is_some();

    // Collect deterministic ordered list of `(model_path, level, optional_known_drawing_path)`.
    let mut entries: Vec<(PathBuf, Option<String>, Option<PathBuf>)> = Vec::new();
    let mut seen: BTreeSet<(PathBuf, Option<String>)> = BTreeSet::new();

    let mut push_entry = |path: PathBuf, level: Option<String>, drawing: Option<PathBuf>| {
        let norm = normalize_path(&path);
        if seen.insert((norm.clone(), level.clone())) {
            entries.push((norm, level, drawing.map(|p| normalize_path(&p))));
        }
    };

    match scope {
        PropertyTableScope::Drawing(drawing_path) => {
            let doc = DrawingDocument::open(drawing_path)?;
            if let Some((primary, lvl)) = doc.primary_title_block_model() {
                push_entry(primary, lvl, Some(drawing_path.clone()));
            }
            if let Ok(roots) = doc.root_sources() {
                let base_dir = drawing_path.parent().unwrap_or_else(|| Path::new(""));
                for root in roots {
                    let abs = normalize_path(&base_dir.join(&root.source.document));
                    push_entry(abs, root.source.level, Some(drawing_path.clone()));
                }
            }
            if let Ok(paths) = doc.source_paths() {
                for p in paths {
                    push_entry(p, None, Some(drawing_path.clone()));
                }
            }
        }
        PropertyTableScope::ActiveModel(model_path) => {
            let norm = normalize_path(model_path);
            let loaded = load_model_doc(&norm, lookup)?;
            push_entry(norm.clone(), None, None);
            for lvl_name in loaded.levels.keys() {
                push_entry(norm.clone(), Some(lvl_name.clone()), None);
            }
        }
        PropertyTableScope::Folder(folder) => {
            let excludes = project_exclude_dirs(proj_ref);
            let mut files = Vec::new();
            scan_model_files(folder, &excludes, &mut files);
            files.sort();
            for model_path in files {
                let norm = normalize_path(&model_path);
                let Ok(loaded) = load_model_doc(&norm, lookup) else {
                    continue;
                };
                push_entry(norm.clone(), None, None);
                for lvl_name in loaded.levels.keys() {
                    push_entry(norm.clone(), Some(lvl_name.clone()), None);
                }
            }
        }
    }

    // Build rows deterministically.
    let mut evaluator = Evaluator::default();
    let mut rows = Vec::with_capacity(entries.len());
    for (model_path, level, known_drawing) in entries {
        let Ok(doc) = load_model_doc(&model_path, lookup) else {
            continue;
        };
        let display_file = display_relative(&model_path, proj_ref);
        let drawing_path = known_drawing.or_else(|| find_linked_drawing(&model_path, proj_ref));
        let has_drawing_overrides = drawing_path.as_deref().is_some_and(drawing_has_local_overrides);

        let computed_model = compute_for_doc(&doc, level.as_deref(), proj_ref, &mut evaluator);
        let model_level = level.as_deref().and_then(|lvl| doc.level_property_overrides(lvl).ok()).unwrap_or_default();

        let cells = resolve_properties(&PropertyLayers {
            project: Some(&proj_props),
            computed_model: Some(&computed_model),
            model_root: Some(&doc.properties),
            model_level: if level.is_some() { Some(&model_level) } else { None },
            auto_sheet: None,
            drawing: None,
            sheet: None,
            has_model: true,
            has_project,
        });

        let row_id = format!("{}#{}", model_path.display(), level.as_deref().unwrap_or(""));
        let doc_kind = detect_doc_kind(&model_path);
        rows.push(PropertyTableRow { row_id, doc_kind, model_path, display_file, level, drawing_path, has_drawing_overrides, cells });
    }

    // Sort deterministically by display_file then level (`None` before `Some`).
    rows.sort_by(|a, b| a.display_file.cmp(&b.display_file).then_with(|| a.level.cmp(&b.level)));
    let issues = validate_property_table(&rows);
    let numbering = super::numbering::load_numbering_config(proj_ref);

    Ok(PropertyTableSnapshot { rows, issues, has_project, project_root, numbering })
}

/// Collects a [`PropertyTableSnapshot`] directly from an in-memory [`levels::Doc`] (root + all levels),
/// useful for unsaved models or `Session` commands.
pub fn collect_in_memory_model_table(doc: &levels::Doc, model_path: Option<&Path>, project: Option<&Path>) -> Result<PropertyTableSnapshot, String> {
    let project_root = project.map(Path::to_path_buf).or_else(|| model_path.and_then(workspace::project_root));
    let proj_ref = project_root.as_deref();
    let proj_props = project_properties(proj_ref)?;
    let has_project = proj_ref.is_some();

    let display_file = model_path.map(|p| display_relative(p, proj_ref)).unwrap_or_else(|| "(unsaved)".into());
    let drawing_path = model_path.and_then(|p| find_linked_drawing(p, proj_ref));
    let has_drawing_overrides = drawing_path.as_deref().is_some_and(drawing_has_local_overrides);

    let mut evaluator = Evaluator::default();
    let mut level_list: Vec<Option<String>> = vec![None];
    level_list.extend(doc.levels.keys().cloned().map(Some));

    let mut rows = Vec::with_capacity(level_list.len());
    for level in level_list {
        let computed_model = compute_for_doc(doc, level.as_deref(), proj_ref, &mut evaluator);
        let model_level = level.as_deref().and_then(|lvl| doc.level_property_overrides(lvl).ok()).unwrap_or_default();
        let cells = resolve_properties(&PropertyLayers {
            project: Some(&proj_props),
            computed_model: Some(&computed_model),
            model_root: Some(&doc.properties),
            model_level: if level.is_some() { Some(&model_level) } else { None },
            auto_sheet: None,
            drawing: None,
            sheet: None,
            has_model: true,
            has_project,
        });
        let path_buf = model_path.map(normalize_path).unwrap_or_default();
        let doc_kind = detect_doc_kind(&path_buf);
        let row_id = format!("{}#{}", path_buf.display(), level.as_deref().unwrap_or(""));
        rows.push(PropertyTableRow {
            row_id,
            doc_kind,
            model_path: path_buf,
            display_file: display_file.clone(),
            level,
            drawing_path: drawing_path.clone(),
            has_drawing_overrides,
            cells,
        });
    }

    let issues = validate_property_table(&rows);
    let numbering = super::numbering::load_numbering_config(proj_ref);
    Ok(PropertyTableSnapshot { rows, issues, has_project, project_root, numbering })
}

/// Validates a collected table for duplicate designations, missing required ESKD fields, and missing drawings.
pub fn validate_property_table(rows: &[PropertyTableRow]) -> Vec<PropertyValidationIssue> {
    let mut issues = Vec::new();
    let mut by_designation: BTreeMap<String, Vec<usize>> = BTreeMap::new();

    for (idx, row) in rows.iter().enumerate() {
        let desig = row.cells.get("designation").map(|c| c.value.trim()).unwrap_or("");
        if desig.is_empty() {
            issues.push(PropertyValidationIssue::MissingRequired { row_index: idx, key: "designation".into() });
        } else {
            by_designation.entry(desig.to_string()).or_default().push(idx);
        }
        let title = row.cells.get("title").map(|c| c.value.trim()).unwrap_or("");
        if title.is_empty() {
            issues.push(PropertyValidationIssue::MissingRequired { row_index: idx, key: "title".into() });
        }
        if row.drawing_path.is_none() {
            issues.push(PropertyValidationIssue::MissingDrawing { row_index: idx });
        }
    }

    for (designation, row_indices) in by_designation {
        if row_indices.len() > 1 {
            issues.push(PropertyValidationIssue::DuplicateDesignation { designation, row_indices });
        }
    }
    issues
}

/// Applies a [`PropertyTableBatchUpdate`] atomically to `mcadr-project.json` and each affected model file.
pub fn apply_property_table_batch(batch: &PropertyTableBatchUpdate, project: Option<&Path>) -> Result<BatchApplyReport, String> {
    let mut report = BatchApplyReport::default();
    if !batch.project_set.is_empty() || !batch.project_remove.is_empty() {
        let proj = project.ok_or("no active project directory for project property write-back")?;
        write_project_properties(proj, &batch.project_set, &batch.project_remove)?;
        report.updated_project = true;
        report.updated_cells += batch.project_set.len() + batch.project_remove.len();
    }

    // Group patches by model path in deterministic BTreeMap order so each file is read & written once.
    let mut by_file: BTreeMap<PathBuf, Vec<&PropertyRowPatch>> = BTreeMap::new();
    for patch in &batch.rows {
        if patch.set.is_empty() && patch.remove.is_empty() {
            continue;
        }
        if patch.model_path.as_os_str().is_empty() {
            continue;
        }
        by_file.entry(normalize_path(&patch.model_path)).or_default().push(patch);
    }

    for (model_path, patches) in by_file {
        let text = fs::read_to_string(&model_path).map_err(|e| format!("{}: {e}", model_path.display()))?;
        let mut doc = parse_doc(&text).map_err(|e| format!("{}: {e}", model_path.display()))?;
        for patch in patches {
            apply_doc_property_edits(&mut doc, patch.level.as_deref(), &patch.set, &patch.remove)?;
            report.updated_cells += patch.set.len() + patch.remove.len();
        }
        let out = to_json_doc(&doc);
        super::document::write_file_atomic(&model_path, out.as_bytes())?;
        report.updated_models.push(model_path);
    }
    Ok(report)
}

/// Exports the table rows and visible `columns` to CSV (`','` / `';'`) or TSV (`'\t'`).
pub fn export_property_table_delimited(rows: &[PropertyTableRow], columns: &[PropertyColumn], delimiter: char) -> String {
    let mut out = String::new();
    let escape = |s: &str, delim: char| -> String {
        if s.contains(delim) || s.contains('"') || s.contains('\n') || s.contains('\r') {
            format!("\"{}\"", s.replace('"', "\"\""))
        } else {
            s.to_string()
        }
    };

    for (ci, col) in columns.iter().enumerate() {
        if ci > 0 {
            out.push(delimiter);
        }
        out.push_str(&escape(&col.header, delimiter));
    }
    out.push('\n');

    for row in rows {
        for (ci, col) in columns.iter().enumerate() {
            if ci > 0 {
                out.push(delimiter);
            }
            let val = row.column_display_value(&col.key);
            out.push_str(&escape(&val, delimiter));
        }
        out.push('\n');
    }
    out
}

/// Checks whether a cell's origin represents a manual model/variant value (vs. project/computed).
pub fn is_inherited_origin(origin: Option<PropertyOrigin>) -> bool {
    matches!(origin, Some(PropertyOrigin::Project | PropertyOrigin::ComputedModel | PropertyOrigin::AutoSheet))
}

fn detect_doc_kind(path: &Path) -> LinkedDocKind {
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        if ext.eq_ignore_ascii_case("masm") {
            return LinkedDocKind::Assembly;
        }
        if ext.eq_ignore_ascii_case("mdw") {
            return LinkedDocKind::Drawing;
        }
    }
    if path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(".drawing.json")) {
        return LinkedDocKind::Drawing;
    }
    LinkedDocKind::Part
}

fn load_model_doc(path: &Path, lookup: &Lookup<'_>) -> Result<levels::Doc, String> {
    if let Some(doc) = lookup(path) {
        return Ok(doc.clone());
    }
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse_doc(&text).map_err(|e| format!("{}: {e}", path.display()))
}

fn compute_for_doc(doc: &levels::Doc, level: Option<&str>, project: Option<&Path>, evaluator: &mut Evaluator) -> BTreeMap<String, String> {
    let Ok(raw_graph) = doc.graph(level) else {
        return BTreeMap::new();
    };
    let built = doc.built(&raw_graph, level, project);
    let eval = evaluator.evaluate(built.as_ref());
    compute_model_properties(doc, level, built.as_ref(), &eval, project)
}

fn normalize_path(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn display_relative(path: &Path, project: Option<&Path>) -> String {
    if let Some(proj) = project {
        let proj_norm = normalize_path(proj);
        if let Ok(rel) = path.strip_prefix(&proj_norm) {
            return rel.to_string_lossy().replace('\\', "/");
        }
    }
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string())
}

fn scan_model_files(dir: &Path, excludes: &BTreeSet<String>, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut children: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
    children.sort();
    for path in children {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
        if path.is_dir() {
            if !excludes.contains(name) && !name.starts_with('.') {
                scan_model_files(&path, excludes, out);
            }
            continue;
        }
        if is_candidate_model_file(name) && is_mcadr_model_file(&path) {
            out.push(path);
        }
    }
}

fn is_candidate_model_file(file_name: &str) -> bool {
    if file_name == workspace::PROJECT_FILE || file_name.ends_with(".drawing.json") || file_name.ends_with(".mdw") {
        return false;
    }
    file_name.ends_with(".json") || file_name.ends_with(".mpt")
}

fn is_mcadr_model_file(path: &Path) -> bool {
    let Ok(text) = fs::read_to_string(path) else { return false };
    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&text) else { return false };
    obj.get("format").and_then(Value::as_str).is_some_and(crate::is_supported_format)
}

fn find_linked_drawing(model_path: &Path, project: Option<&Path>) -> Option<PathBuf> {
    let stem = model_path.file_stem()?.to_str()?;
    let parent = model_path.parent()?;
    for ext in ["drawing.json", "mdw"] {
        let beside = parent.join(format!("{stem}.{ext}"));
        if beside.is_file() {
            return Some(normalize_path(&beside));
        }
    }
    if let Some(proj) = project {
        for sub in ["drawing", "drawings", "Чертежи"] {
            let dir = proj.join(sub);
            if dir.is_dir() {
                for ext in ["drawing.json", "mdw"] {
                    let cand = dir.join(format!("{stem}.{ext}"));
                    if cand.is_file() {
                        return Some(normalize_path(&cand));
                    }
                }
            }
        }
    }
    None
}

fn drawing_has_local_overrides(drawing_path: &Path) -> bool {
    let Ok(doc) = DrawingDocument::open(drawing_path) else { return false };
    if !doc.properties().is_empty() {
        return true;
    }
    doc.sheets().iter().any(|sheet| {
        sheet.get("properties").and_then(Value::as_object).is_some_and(|m| !m.is_empty())
            || sheet.get("metadata").and_then(|m| m.get(super::TITLE_BLOCK_OVERRIDES_KEY)).is_some()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tmp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mcadr_linked_props_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_model(path: &Path, desig: &str, title: &str, extra_level: Option<(&str, &str)>) {
        let mut levels = serde_json::Map::new();
        if let Some((lvl, lvl_desig)) = extra_level {
            levels.insert(lvl.into(), json!({"part": "plate", "properties": {"designation": lvl_desig}}));
        }
        let mut root = json!({
            "format": "mcadr/1",
            "properties": {"designation": desig, "title": title},
            "features": [{
                "name": "plate",
                "op": "prism",
                "polygon": [[0.0, 0.0], [50.0, 0.0], [50.0, 30.0], [0.0, 30.0]],
                "z0": 0.0,
                "z1": 2.0
            }]
        });
        if !levels.is_empty() {
            root["levels"] = Value::Object(levels);
        }
        fs::write(path, serde_json::to_string_pretty(&root).unwrap()).unwrap();
    }

    #[test]
    fn folder_scope_collects_models_levels_validates_duplicates_and_batches_writeback() {
        let dir = tmp("folder");
        fs::write(
            dir.join("mcadr-project.json"),
            serde_json::to_string_pretty(&json!({
                "properties": {"org": "ООО «Завод»", "roles": {"developer": "Симанов"}},
                "property_exclude_dirs": ["ignored_sub"]
            }))
            .unwrap(),
        )
        .unwrap();

        let p1 = dir.join("a_bracket.json");
        let p2 = dir.join("b_cover.json");
        write_model(&p1, "КД.001", "Кронштейн", Some(("v01", "КД.001-01")));
        write_model(&p2, "КД.001", "Крышка", None); // Intentional duplicate designation.

        let ignored = dir.join("ignored_sub");
        fs::create_dir_all(&ignored).unwrap();
        write_model(&ignored.join("skip.json"), "SKIP", "Skip", None);

        // Create a linked drawing for p1 only.
        let drw1 = dir.join("a_bracket.drawing.json");
        let ddoc = DrawingDocument::new_from_model(&drw1, &p1).unwrap();
        ddoc.save().unwrap();

        let snap = collect_property_table(&PropertyTableScope::Folder(dir.clone()), Some(&dir), &|_| None).unwrap();
        assert_eq!(snap.rows.len(), 3, "a_bracket root + v01 + b_cover root");
        assert!(snap.rows[0].drawing_path.is_some());
        assert!(snap.rows[2].drawing_path.is_none());
        assert_eq!(snap.rows[0].cells["org"].origin, PropertyOrigin::Project);
        assert_eq!(snap.rows[1].cells["designation"].value, "КД.001-01");
        assert_eq!(snap.rows[1].cells["designation"].origin, PropertyOrigin::ModelLevel);

        // Duplicate designation detected between a_bracket (row 0) and b_cover (row 2).
        assert!(snap.issues.iter().any(|i| matches!(i, PropertyValidationIssue::DuplicateDesignation { designation, row_indices } if designation == "КД.001" && row_indices == &[0, 2])));

        // Batch fix b_cover designation and update project developer.
        let batch = PropertyTableBatchUpdate {
            project_set: BTreeMap::from([("roles.developer".into(), "Петров".into())]),
            project_remove: Vec::new(),
            rows: vec![PropertyRowPatch {
                model_path: p2.clone(),
                level: None,
                set: BTreeMap::from([("designation".into(), "КД.002".into())]),
                remove: Vec::new(),
            }],
        };
        let report = apply_property_table_batch(&batch, Some(&dir)).unwrap();
        assert!(report.updated_project);
        assert_eq!(report.updated_models.len(), 1);
        assert_eq!(report.updated_cells, 2);

        let snap2 = collect_property_table(&PropertyTableScope::Folder(dir.clone()), Some(&dir), &|_| None).unwrap();
        assert!(!snap2.issues.iter().any(|i| matches!(i, PropertyValidationIssue::DuplicateDesignation { .. })));
        assert_eq!(snap2.rows[2].cells["designation"].value, "КД.002");
        assert_eq!(snap2.rows[0].cells["roles.developer"].value, "Петров");

        // TSV export produces deterministic header + 3 rows.
        let tsv = export_property_table_delimited(&snap2.rows, &eskd_compact_profile().columns, '\t');
        assert_eq!(tsv.lines().count(), 4);
        assert!(tsv.contains("КД.002\tКрышка"));

        let _ = fs::remove_dir_all(&dir);
    }
}
