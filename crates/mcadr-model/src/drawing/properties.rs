//! Document/project/drawing property inheritance, provenance tracking and write-back routing
//! for the inline title-block editor and linked-properties editor.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use mcadr_graph::{Evaluation, Graph};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{levels, library, parse_doc, to_json_doc, workspace};

/// Metadata key on `Op::DrawingSheet` storing per-cell title-block overrides (`BTreeMap<String, TitleCellOverride>`).
pub const TITLE_BLOCK_OVERRIDES_KEY: &str = "title_block_overrides";

/// Layer from which a resolved title-block property value originated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PropertyOrigin {
    /// From `<project>/mcadr-project.json` `"properties"`.
    Project,
    /// Computed automatically from the linked model (e.g. `mass`, `material`, `sheet.thickness`).
    ComputedModel,
    /// Stored in the linked model's root `properties`.
    Model,
    /// Overridden in the linked model's active variant (`Level.properties`).
    ModelLevel,
    /// Computed automatically for the drawing/sheet (`scale`, `sheet`, `sheets`).
    AutoSheet,
    /// Overridden at the drawing document level (`DrawingFile.properties`).
    Drawing,
    /// Overridden on this specific sheet (`Op::DrawingSheet.properties`).
    Sheet,
}

impl PropertyOrigin {
    /// Returns `true` when the value comes from a manual drawing- or sheet-level override
    /// rather than project/model/auto inheritance.
    pub fn is_local_override(self) -> bool {
        matches!(self, Self::Drawing | Self::Sheet)
    }

    /// Returns `true` when the value is computed automatically (from geometry or sheet layout).
    pub fn is_computed(self) -> bool {
        matches!(self, Self::ComputedModel | Self::AutoSheet)
    }
}

/// Destination layer where a user edit in the title block is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PropertyTarget {
    /// `<project>/mcadr-project.json` `"properties"`.
    Project,
    /// Linked model's `properties` (root or active `Level`).
    Model,
    /// Drawing document's `properties` (shared across all sheets).
    Drawing,
    /// Current sheet's `Op::DrawingSheet.properties`.
    Sheet,
}

/// One resolved property with its effective value, provenance, inherited fallback and default write target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedProperty {
    pub value: String,
    pub origin: PropertyOrigin,
    /// Value and origin that would take effect if the top-most manual layer were cleared.
    pub inherited: Option<(String, PropertyOrigin)>,
    /// Default layer where edits to this key are written (write-back to source).
    pub default_target: PropertyTarget,
}

/// Information about the primary model linked to a drawing's title block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TitleBlockModelSource {
    /// Absolute path to the linked model file on disk (if standalone drawing with a linked model).
    pub path: Option<PathBuf>,
    /// Active level/variant name in the linked model (`None` = root).
    pub level: Option<String>,
    /// Display name (file stem or level label).
    pub display_name: String,
}

/// Pre-collected document and primary-model property layers for layout of a drawing.
#[derive(Clone, Debug, Default)]
pub struct DrawingPropertyContext {
    pub computed_model: BTreeMap<String, String>,
    pub model_root: BTreeMap<String, String>,
    pub model_level: BTreeMap<String, Option<String>>,
    pub drawing: BTreeMap<String, String>,
    pub model_source: Option<TitleBlockModelSource>,
}

/// Batch edit produced by the inline title-block editor on commit.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TitleBlockEdit {
    /// Sheet name whose title block was edited.
    pub sheet: String,
    /// Properties to write into `<project>/mcadr-project.json`.
    pub project_set: BTreeMap<String, String>,
    pub project_remove: Vec<String>,
    /// Properties to write into the linked model's metadata (root or active `Level`).
    pub model_set: BTreeMap<String, String>,
    pub model_remove: Vec<String>,
    /// Properties to write into `DrawingFile.properties` (shared across sheets).
    pub drawing_set: BTreeMap<String, String>,
    pub drawing_remove: Vec<String>,
    /// Properties to write into `Op::DrawingSheet.properties` (current sheet only).
    pub sheet_set: BTreeMap<String, String>,
    pub sheet_remove: Vec<String>,
    /// Full replacement map of per-cell style/text overrides for this sheet.
    pub cell_overrides: BTreeMap<String, mcadr_drawing::sheet::TitleCellOverride>,
}

impl TitleBlockEdit {
    pub fn has_project_changes(&self) -> bool {
        !self.project_set.is_empty() || !self.project_remove.is_empty()
    }

    pub fn has_model_changes(&self) -> bool {
        !self.model_set.is_empty() || !self.model_remove.is_empty()
    }
}

/// Input layers for [`resolve_properties`], ordered from lowest to highest precedence.
#[derive(Clone, Debug, Default)]
pub struct PropertyLayers<'a> {
    pub project: Option<&'a BTreeMap<String, String>>,
    pub computed_model: Option<&'a BTreeMap<String, String>>,
    pub model_root: Option<&'a BTreeMap<String, String>>,
    pub model_level: Option<&'a BTreeMap<String, Option<String>>>,
    pub auto_sheet: Option<&'a BTreeMap<String, String>>,
    pub drawing: Option<&'a BTreeMap<String, String>>,
    pub sheet: Option<&'a BTreeMap<String, String>>,
    pub has_model: bool,
    pub has_project: bool,
}

/// Default write-back target for property `key`.
///
/// - `org` and role names (`roles.developer`, `roles.checker`, etc., excluding `*_date` / `*_sign`)
///   belong to the project (`mcadr-project.json`) when a project is active, otherwise to the drawing.
/// - `scale`, `sheet`, `sheets` belong to the sheet.
/// - `roles.*_date` and `roles.*_sign` belong to the drawing (document-specific approval dates/signatures).
/// - Part/product properties (`designation`, `title`, `material`, `mass`, `litera*`, custom keys)
///   belong to the linked model when one is present, otherwise to the drawing.
pub fn default_property_target(key: &str, has_model: bool, has_project: bool) -> PropertyTarget {
    if matches!(key, "scale" | "sheet" | "sheets") {
        return PropertyTarget::Sheet;
    }
    if key.starts_with("roles.") && (key.ends_with("_date") || key.ends_with("_sign")) {
        return PropertyTarget::Drawing;
    }
    if key == "org" || key.starts_with("roles.") {
        return if has_project { PropertyTarget::Project } else { PropertyTarget::Drawing };
    }
    if has_model { PropertyTarget::Model } else { PropertyTarget::Drawing }
}

/// Resolves all property layers into a deterministic map with full provenance and inherited fallback.
pub fn resolve_properties(layers: &PropertyLayers<'_>) -> BTreeMap<String, ResolvedProperty> {
    let mut keys: Vec<String> = Vec::new();
    for map in [layers.project, layers.computed_model, layers.model_root, layers.auto_sheet, layers.drawing, layers.sheet].into_iter().flatten() {
        keys.extend(map.keys().cloned());
    }
    if let Some(lvl) = layers.model_level {
        keys.extend(lvl.keys().cloned());
    }
    keys.sort();
    keys.dedup();

    let mut out = BTreeMap::new();
    for key in keys {
        let mut stack: Vec<(String, PropertyOrigin)> = Vec::new();
        for (map, origin) in [
            (layers.project, PropertyOrigin::Project),
            (layers.computed_model, PropertyOrigin::ComputedModel),
            (layers.model_root, PropertyOrigin::Model),
        ] {
            if let Some(val) = map.and_then(|m| m.get(&key)) {
                stack.push((val.clone(), origin));
            }
        }
        if let Some(lvl) = layers.model_level
            && let Some(entry) = lvl.get(&key)
        {
            match entry {
                Some(val) => stack.push((val.clone(), PropertyOrigin::ModelLevel)),
                None => {
                    // Explicit clear on a level drops inherited root model value (keeps lower layers if any).
                    stack.retain(|(_, o)| *o != PropertyOrigin::Model);
                }
            }
        }
        for (map, origin) in
            [(layers.auto_sheet, PropertyOrigin::AutoSheet), (layers.drawing, PropertyOrigin::Drawing), (layers.sheet, PropertyOrigin::Sheet)]
        {
            if let Some(val) = map.and_then(|m| m.get(&key)) {
                stack.push((val.clone(), origin));
            }
        }

        if let Some((value, origin)) = stack.pop() {
            let inherited = stack.pop();
            let default_target = default_property_target(&key, layers.has_model, layers.has_project);
            out.insert(key, ResolvedProperty { value, origin, inherited, default_target });
        }
    }
    out
}

/// Flattens resolved properties into the `BTreeMap<String, String>` expected by `mcadr-drawing`.
pub fn effective_property_map(resolved: &BTreeMap<String, ResolvedProperty>) -> BTreeMap<String, String> {
    resolved.iter().map(|(k, v)| (k.clone(), v.value.clone())).collect()
}

/// If `template` consists of a single placeholder `{key}` (ignoring surrounding whitespace),
/// returns `Some(key)`. Otherwise returns `None`.
pub fn single_placeholder_key(template: &str) -> Option<&str> {
    let trimmed = template.trim();
    let inner = trimmed.strip_prefix('{')?.strip_suffix('}')?;
    if !inner.is_empty() && !inner.contains('{') && !inner.contains('}') { Some(inner) } else { None }
}

/// Extracts all `{key}` placeholder names appearing in `template`, in order.
pub fn extract_placeholders(template: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        if let Some(close) = after.find('}') {
            let key = &after[..close];
            if !key.is_empty() && !key.contains('{') {
                out.push(key);
            }
            rest = &after[close + 1..];
        } else {
            break;
        }
    }
    out
}

/// Computes automatic model properties (`material`, `mass`, `sheet.thickness`) from a model's
/// evaluated bodies and its project library rules/materials.
pub fn compute_model_properties(
    doc: &levels::Doc,
    level: Option<&str>,
    graph: &Graph,
    evaluation: &Evaluation,
    project: Option<&Path>,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let rules = library::load("rule", project);
    let materials = library::load("material", project);

    // Collect final bodies (skipping turned copies) to determine primary material, thickness and total mass.
    let finals: Vec<u32> = evaluation.finals(graph).into_iter().filter(|&ix| !graph.nodes()[ix as usize].op.is_turned_copy()).collect();

    let mut total_mass_kg = 0.0_f64;
    let mut has_mass = false;
    let mut primary_material: Option<String> = None;
    let mut primary_thickness: Option<f64> = None;

    for ix in finals {
        let Some(body) = evaluation.results[ix as usize].as_ref().ok().and_then(|v| v.body()) else {
            continue;
        };
        let rule_name = find_part_rule(doc, level, graph, ix);
        let rule_entry = rule_name.as_deref().and_then(|name| rules.get(name));
        let mat_name = rule_entry.and_then(|r| r.element["material"].as_str()).map(str::trim).filter(|s| !s.is_empty());
        let thickness = rule_entry.and_then(|r| r.element["thickness"].as_f64()).filter(|&t| t > 0.0);
        if primary_thickness.is_none() {
            primary_thickness = thickness;
        }
        if let Some(m_name) = mat_name {
            let mat_entry = materials.get(m_name);
            if primary_material.is_none() {
                let display = mat_entry
                    .and_then(|m| m.element["designation"].as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|desig| if let Some(t) = thickness { desig.replace("{t}", &format_eskd_number(t)) } else { desig.to_string() })
                    .unwrap_or_else(|| m_name.to_string());
                primary_material = Some(display);
            }
            if let Some(density) = mat_entry.and_then(|m| m.element["density"].as_f64()).filter(|&d| d > 0.0) {
                let volume = body.volume();
                if volume.is_finite() && volume > 0.0 {
                    total_mass_kg += volume * density * 1e-9;
                    has_mass = true;
                }
            }
        }
    }

    if let Some(mat) = primary_material {
        out.insert("material".into(), mat);
    }
    if let Some(t) = primary_thickness {
        out.insert("sheet.thickness".into(), format_eskd_number(t));
    }
    if has_mass && total_mass_kg > 0.0 {
        out.insert("mass".into(), format_eskd_mass(total_mass_kg));
    }
    out
}

fn find_part_rule(doc: &levels::Doc, level: Option<&str>, graph: &Graph, ix: u32) -> Option<String> {
    // Walk upstream to find the root feature that started this body (keyed in `doc.parts`).
    let mut cur = ix;
    let mut visited = 0usize;
    let limit = graph.nodes().len();
    loop {
        let name = &graph.nodes()[cur as usize].name;
        if let Some(Some(info)) = doc.parts.get(name) {
            if let Some(lvl_name) = level
                && let Some(lvl) = doc.levels.get(lvl_name)
                && lvl.part.as_deref() == Some(name.as_str())
                && lvl.rule.is_some()
            {
                return lvl.rule.clone();
            }
            if info.rule.is_some() {
                return info.rule.clone();
            }
        }
        let Some(&first_input) = graph.nodes()[cur as usize].inputs.first() else {
            break;
        };
        cur = first_input;
        visited += 1;
        if visited > limit {
            break;
        }
    }
    // Fallback: if the document has a single part with a rule, use it.
    let rules: Vec<&str> = doc.parts.values().flatten().filter_map(|p| p.rule.as_deref()).collect();
    if rules.len() == 1 { Some(rules[0].to_string()) } else { None }
}

fn format_eskd_number(v: f64) -> String {
    let s = if (v - v.round()).abs() < 1e-6 {
        format!("{:.0}", v.round())
    } else {
        let raw = format!("{v:.2}");
        raw.trim_end_matches('0').trim_end_matches('.').to_string()
    };
    s.replace('.', ",")
}

fn format_eskd_mass(kg: f64) -> String {
    let rounded = if kg < 0.1 {
        format!("{kg:.3}")
    } else if kg < 10.0 {
        format!("{kg:.2}")
    } else {
        format!("{kg:.1}")
    };
    rounded.replace('.', ",")
}

/// Atomically updates `"properties"` inside `<project>/mcadr-project.json`, preserving all other fields.
pub fn write_project_properties(project: &Path, set: &BTreeMap<String, String>, remove: &[String]) -> Result<(), String> {
    if set.is_empty() && remove.is_empty() {
        return Ok(());
    }
    let path = project.join(workspace::PROJECT_FILE);
    let mut root: Map<String, Value> = if path.is_file() {
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?
    } else {
        Map::new()
    };

    // Flatten existing properties to avoid duplicate nested vs dotted keys, then apply edits.
    let mut props = BTreeMap::new();
    if let Some(existing) = root.get("properties").and_then(Value::as_object) {
        flatten_json_props("", existing, &mut props);
    }
    for key in remove {
        props.remove(key);
    }
    for (k, v) in set {
        props.insert(k.clone(), v.clone());
    }

    if props.is_empty() {
        root.remove("properties");
    } else {
        let mut prop_map = Map::new();
        for (k, v) in props {
            prop_map.insert(k, Value::String(v));
        }
        root.insert("properties".into(), Value::Object(prop_map));
    }

    let mut bytes = serde_json::to_vec_pretty(&Value::Object(root)).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    super::document::write_file_atomic(&path, &bytes)
}

fn flatten_json_props(prefix: &str, obj: &Map<String, Value>, out: &mut BTreeMap<String, String>) {
    for (k, v) in obj {
        let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
        match v {
            Value::String(s) => {
                out.insert(key, s.clone());
            }
            Value::Number(n) => {
                out.insert(key, n.to_string());
            }
            Value::Bool(b) => {
                out.insert(key, b.to_string());
            }
            Value::Object(map) => flatten_json_props(&key, map, out),
            Value::Null | Value::Array(_) => {}
        }
    }
}

/// Atomically updates document/level metadata `properties` in a model file on disk.
pub fn write_model_properties(model_path: &Path, level: Option<&str>, set: &BTreeMap<String, String>, remove: &[String]) -> Result<(), String> {
    if set.is_empty() && remove.is_empty() {
        return Ok(());
    }
    let text = std::fs::read_to_string(model_path).map_err(|e| format!("{}: {e}", model_path.display()))?;
    let mut doc = parse_doc(&text).map_err(|e| format!("{}: {e}", model_path.display()))?;
    apply_doc_property_edits(&mut doc, level, set, remove)?;
    let out = to_json_doc(&doc);
    super::document::write_file_atomic(model_path, out.as_bytes())
}

/// Applies `set` and `remove` property edits to an in-memory [`levels::Doc`] (root or `level`).
pub fn apply_doc_property_edits(doc: &mut levels::Doc, level: Option<&str>, set: &BTreeMap<String, String>, remove: &[String]) -> Result<(), String> {
    match level {
        None => {
            for key in remove {
                doc.properties.remove(key);
            }
            for (k, v) in set {
                doc.properties.insert(k.clone(), v.clone());
            }
        }
        Some(lvl_name) => {
            let lvl = doc.levels.get_mut(lvl_name).ok_or_else(|| format!("no level `{lvl_name}`"))?;
            for key in remove {
                lvl.properties.remove(key);
            }
            for (k, v) in set {
                lvl.properties.insert(k.clone(), Some(v.clone()));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_properties_follows_precedence_and_tracks_inherited() {
        let project =
            BTreeMap::from([("org".into(), "ООО «Проект»".into()), ("roles.developer".into(), "Иванов".into()), ("title".into(), "Шаблон".into())]);
        let computed = BTreeMap::from([("mass".into(), "1,25".into()), ("material".into(), "Сталь 3".into())]);
        let model_root = BTreeMap::from([("designation".into(), "АБВГ.001".into()), ("title".into(), "Кронштейн".into())]);
        let model_level = BTreeMap::from([("designation".into(), Some("АБВГ.001-01".into()))]);
        let auto_sheet = BTreeMap::from([("scale".into(), "1:2".into()), ("sheet".into(), "1".into())]);
        let drawing = BTreeMap::from([("title".into(), "Кронштейн усиленный".into())]);
        let sheet = BTreeMap::from([("scale".into(), "1:1".into())]);

        let resolved = resolve_properties(&PropertyLayers {
            project: Some(&project),
            computed_model: Some(&computed),
            model_root: Some(&model_root),
            model_level: Some(&model_level),
            auto_sheet: Some(&auto_sheet),
            drawing: Some(&drawing),
            sheet: Some(&sheet),
            has_model: true,
            has_project: true,
        });

        assert_eq!(resolved["org"].origin, PropertyOrigin::Project);
        assert_eq!(resolved["org"].default_target, PropertyTarget::Project);

        assert_eq!(resolved["mass"].value, "1,25");
        assert_eq!(resolved["mass"].origin, PropertyOrigin::ComputedModel);
        assert_eq!(resolved["mass"].default_target, PropertyTarget::Model);

        assert_eq!(resolved["designation"].value, "АБВГ.001-01");
        assert_eq!(resolved["designation"].origin, PropertyOrigin::ModelLevel);
        assert_eq!(resolved["designation"].inherited, Some(("АБВГ.001".into(), PropertyOrigin::Model)));

        assert_eq!(resolved["title"].value, "Кронштейн усиленный");
        assert_eq!(resolved["title"].origin, PropertyOrigin::Drawing);
        assert_eq!(resolved["title"].inherited, Some(("Кронштейн".into(), PropertyOrigin::Model)));

        assert_eq!(resolved["scale"].value, "1:1");
        assert_eq!(resolved["scale"].origin, PropertyOrigin::Sheet);
        assert_eq!(resolved["scale"].inherited, Some(("1:2".into(), PropertyOrigin::AutoSheet)));
        assert_eq!(resolved["scale"].default_target, PropertyTarget::Sheet);
    }

    #[test]
    fn placeholder_helpers_distinguish_single_and_compound_cells() {
        assert_eq!(single_placeholder_key("{title}"), Some("title"));
        assert_eq!(single_placeholder_key(" {roles.developer} "), Some("roles.developer"));
        assert_eq!(single_placeholder_key("Лист {sheet}"), None);
        assert_eq!(single_placeholder_key("Разраб."), None);
        assert_eq!(extract_placeholders("Лист {sheet} из {sheets}"), vec!["sheet", "sheets"]);
    }
}
