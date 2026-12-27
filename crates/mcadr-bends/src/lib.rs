//! Bending catalog, validation, metadata overrides, and deterministic rule resolution.

use std::collections::{BTreeMap, BTreeSet};

use mcadr_brep::TopoId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use mcadr_ops::{BendDirection, BendGroup, BendKind};

/// Deterministic tolerance for numeric bound comparisons (angles, thicknesses, radii, lengths).
pub const BOUND_TOL: f64 = 1e-6;

/// Canonical semantic field keys supported in configurable bend table columns.
pub const BEND_TABLE_FIELDS: &[&str] =
    &["order", "direction", "angle", "radius", "equipment", "die_angle", "die_radius", "die_b", "punch_angle", "punch_radius", "length", "note"];

fn default_true() -> bool {
    true
}

fn is_true(v: &bool) -> bool {
    *v
}

/// Column definition inside a configurable [`BendTableTemplate`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BendTableColumn {
    /// Semantic bend field key (one of [`BEND_TABLE_FIELDS`]).
    pub field: String,
    /// 1..=3 header lines, top-to-bottom. Repeated adjacent labels merge automatically when rendered.
    pub headers: Vec<String>,
    /// Nominal column width in millimeters (must be finite and > 0).
    pub width_mm: f64,
}

/// Configurable bend table template for drawings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BendTableTemplate {
    pub name: String,
    #[serde(default = "default_true")]
    pub auto_merge: bool,
    #[serde(default = "default_true")]
    pub fit_stamp_width: bool,
    pub columns: Vec<BendTableColumn>,
}

impl BendTableTemplate {
    /// Built-in compact 3-column template (185 mm total width).
    pub fn simple_default() -> Self {
        let col = |field: &str, header: &str, width_mm: f64| BendTableColumn { field: field.into(), headers: vec![header.into()], width_mm };
        Self {
            name: "Простой".into(),
            auto_merge: true,
            fit_stamp_width: true,
            columns: vec![col("order", "№ сгиба", 55.0), col("direction", "Направление", 65.0), col("angle", "Угол сгиба, °", 65.0)],
        }
    }

    /// Built-in 12-column production template matching Macros layout (185 mm total width).
    pub fn macros_default() -> Self {
        let col = |field: &str, headers: [&str; 3], width_mm: f64| BendTableColumn {
            field: field.into(),
            headers: headers.into_iter().map(String::from).collect(),
            width_mm,
        };
        Self {
            name: "Производство (Macros)".into(),
            auto_merge: true,
            fit_stamp_width: true,
            columns: vec![
                col("order", ["№ сгиба", "№ сгиба", "№ сгиба"], 14.0),
                col("direction", ["Направление", "Направление", "Направление"], 15.0),
                col("angle", ["Угол сгиба, °", "Угол сгиба, °", "Угол сгиба, °"], 14.0),
                col("radius", ["R сгиба, мм", "R сгиба, мм", "R сгиба, мм"], 15.0),
                col("equipment", ["Код оборудования", "Код оборудования", "Код оборудования"], 14.0),
                col("die_angle", ["Инструмент", "Матрица", "Угол, °"], 15.0),
                col("die_radius", ["Инструмент", "Матрица", "R, мм"], 14.0),
                col("die_b", ["Инструмент", "Матрица", "B, мм"], 15.0),
                col("punch_angle", ["Инструмент", "Пуансон", "Угол, °"], 14.0),
                col("punch_radius", ["Инструмент", "Пуансон", "R, мм"], 15.0),
                col("length", ["Инструмент", "L, мм", "L, мм"], 15.0),
                col("note", ["Примеч.", "Примеч.", "Примеч."], 25.0),
            ],
        }
    }

    /// Returns the built-in default bend table templates.
    pub fn default_templates() -> Vec<Self> {
        vec![Self::simple_default(), Self::macros_default()]
    }

    /// Returns the number of header rows needed to render this template (at least 1).
    pub fn header_row_count(&self) -> usize {
        self.columns.iter().map(|c| c.headers.len()).max().unwrap_or(1).max(1)
    }

    /// Returns column widths in mm, optionally scaled proportionally to `target_width_mm`.
    ///
    /// When `fit_stamp_width` is enabled and inputs are valid, widths are scaled sequentially
    /// and any tiny floating-point remainder is placed on the last column so the sum matches
    /// `target_width_mm` deterministically.
    pub fn scaled_widths_mm(&self, target_width_mm: f64) -> Vec<f64> {
        let raw: Vec<f64> = self.columns.iter().map(|c| c.width_mm).collect();
        if !self.fit_stamp_width || !target_width_mm.is_finite() || target_width_mm <= 0.0 || raw.is_empty() {
            return raw;
        }
        if !raw.iter().all(|&w| w.is_finite() && w > 0.0) {
            return raw;
        }
        let total = raw.iter().fold(0.0_f64, |acc, &w| acc + w);
        if !total.is_finite() || total <= 0.0 {
            return raw;
        }
        let scale = target_width_mm / total;
        let last_idx = raw.len() - 1;
        let mut out = Vec::with_capacity(raw.len());
        let mut running_sum = 0.0_f64;
        for (i, &w) in raw.iter().enumerate() {
            if i == last_idx {
                out.push((target_width_mm - running_sum).max(0.0));
            } else {
                let scaled = w * scale;
                running_sum += scaled;
                out.push(scaled);
            }
        }
        out
    }
}

/// Press-brake or bending machine entry in the catalog.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Equipment {
    pub code: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_length_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_thickness_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_thickness_mm: Option<f64>,
    /// Allowed bend kinds for this machine. Empty means all bend kinds are allowed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_kinds: Vec<BendKind>,
    /// Allowed sheet materials (trimmed, case-insensitive). Empty means all materials are allowed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_materials: Vec<String>,
}

/// Press-brake die entry in the catalog.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DieTool {
    pub code: String,
    pub angle_deg: f64,
    pub radius_mm: f64,
    pub b_mm: f64,
}

/// Press-brake punch entry in the catalog.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PunchTool {
    pub code: String,
    pub angle_deg: f64,
    pub radius_mm: f64,
    pub length_mm: f64,
}

/// Optional predicates matched against a bend and its sheet context.
///
/// Angle bounds match against the bend's [`BendGroup::inner_angle_deg`] (`180° - angle_deg`).
/// Numeric bounds use [`BOUND_TOL`] tolerance. Material matching is case-insensitive and trimmed.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BendRuleCondition {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<BendKind>,
    /// Allowed sheet materials (trimmed, case-insensitive). Empty means any material.
    #[serde(default, skip_serializing_if = "Vec::is_empty", alias = "material", deserialize_with = "deserialize_materials")]
    pub materials: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_thickness_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_thickness_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_angle_deg: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_angle_deg: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_radius_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_radius_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_length_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_length_mm: Option<f64>,
}

fn deserialize_materials<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
    }
    match Option::<OneOrMany>::deserialize(deserializer)? {
        None => Ok(Vec::new()),
        Some(OneOrMany::One(s)) => {
            let trimmed = s.trim();
            Ok(if trimmed.is_empty() { Vec::new() } else { vec![trimmed.to_string()] })
        }
        Some(OneOrMany::Many(v)) => Ok(v),
    }
}

impl BendRuleCondition {
    /// Returns `true` when this condition matches the given bend parameters and sheet context.
    pub fn matches(&self, kind: BendKind, inner_angle_deg: f64, inner_radius: f64, bend_length: f64, sheet: &SheetContext) -> bool {
        if let Some(expected_kind) = self.kind
            && kind != expected_kind
        {
            return false;
        }
        if !self.materials.is_empty() {
            let Some(actual) = sheet.material.as_deref().filter(|m| !m.trim().is_empty()) else {
                return false;
            };
            if !material_matches(&self.materials, actual) {
                return false;
            }
        }
        if !matches_range(sheet.thickness_mm, self.min_thickness_mm, self.max_thickness_mm) {
            return false;
        }
        if !matches_range(Some(inner_angle_deg), self.min_angle_deg, self.max_angle_deg) {
            return false;
        }
        if !matches_range(Some(inner_radius), self.min_radius_mm, self.max_radius_mm) {
            return false;
        }
        if !matches_range(Some(bend_length), self.min_length_mm, self.max_length_mm) {
            return false;
        }
        true
    }
}

fn matches_range(value: Option<f64>, min: Option<f64>, max: Option<f64>) -> bool {
    if min.is_none() && max.is_none() {
        return true;
    }
    let Some(v) = value else {
        return false;
    };
    if !v.is_finite() {
        return false;
    }
    if let Some(lo) = min
        && v + BOUND_TOL < lo
    {
        return false;
    }
    if let Some(hi) = max
        && v > hi + BOUND_TOL
    {
        return false;
    }
    true
}

/// Rule mapping a bend condition to equipment and optional tooling.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BendRule {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub condition: BendRuleCondition,
    pub equipment: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub die: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub punch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Bending equipment, tooling catalog, and default rules for a part or project.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PartBendingConfig {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub equipment: Vec<Equipment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dies: Vec<DieTool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub punches: Vec<PunchTool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<BendRule>,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub auto_insert_bend_table: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub active_table_template: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub table_templates: Vec<BendTableTemplate>,
}

impl Default for PartBendingConfig {
    fn default() -> Self {
        Self {
            equipment: Vec::new(),
            dies: Vec::new(),
            punches: Vec::new(),
            rules: Vec::new(),
            auto_insert_bend_table: true,
            active_table_template: String::new(),
            table_templates: Vec::new(),
        }
    }
}

impl PartBendingConfig {
    /// Returns `true` when all user-configured fields are at their defaults.
    pub fn is_empty(&self) -> bool {
        self.equipment.is_empty()
            && self.dies.is_empty()
            && self.punches.is_empty()
            && self.rules.is_empty()
            && self.auto_insert_bend_table
            && self.active_table_template.is_empty()
            && self.table_templates.is_empty()
    }

    /// Returns configured table templates, or [`BendTableTemplate::default_templates`] when empty.
    pub fn effective_table_templates(&self) -> Vec<BendTableTemplate> {
        if self.table_templates.is_empty() { BendTableTemplate::default_templates() } else { self.table_templates.clone() }
    }

    /// Resolves `active_table_template` against [`Self::effective_table_templates`], falling back
    /// to the first available template.
    pub fn active_table_template_resolved(&self) -> BendTableTemplate {
        let templates = self.effective_table_templates();
        let wanted = self.active_table_template.trim();
        if !wanted.is_empty()
            && let Some(found) = templates.iter().find(|t| t.name.trim() == wanted)
        {
            return found.clone();
        }
        templates.into_iter().next().unwrap_or_else(BendTableTemplate::simple_default)
    }

    /// Validates catalog entries and rules, returning a deterministic list of error messages.
    pub fn validate(&self) -> Vec<String> {
        let mut errors = Vec::new();
        let mut eq_codes = BTreeSet::new();
        let mut die_codes = BTreeSet::new();
        let mut punch_codes = BTreeSet::new();

        for (i, eq) in self.equipment.iter().enumerate() {
            let code = eq.code.trim();
            if code.is_empty() {
                errors.push(format!("equipment[{i}]: code must not be empty"));
            } else if !eq_codes.insert(code.to_string()) {
                errors.push(format!("equipment[{i}]: duplicate code `{code}`"));
            }
            check_opt_positive(&mut errors, &format!("equipment[{i}].max_length_mm"), eq.max_length_mm);
            check_opt_positive(&mut errors, &format!("equipment[{i}].min_thickness_mm"), eq.min_thickness_mm);
            check_opt_positive(&mut errors, &format!("equipment[{i}].max_thickness_mm"), eq.max_thickness_mm);
            check_min_le_max(&mut errors, &format!("equipment[{i}]"), "thickness_mm", eq.min_thickness_mm, eq.max_thickness_mm);
            check_non_empty_list(&mut errors, &format!("equipment[{i}].allowed_materials"), &eq.allowed_materials);
        }

        for (i, die) in self.dies.iter().enumerate() {
            let code = die.code.trim();
            if code.is_empty() {
                errors.push(format!("dies[{i}]: code must not be empty"));
            } else if !die_codes.insert(code.to_string()) {
                errors.push(format!("dies[{i}]: duplicate code `{code}`"));
            }
            check_angle_positive(&mut errors, &format!("dies[{i}].angle_deg"), die.angle_deg);
            check_non_negative(&mut errors, &format!("dies[{i}].radius_mm"), die.radius_mm);
            check_positive(&mut errors, &format!("dies[{i}].b_mm"), die.b_mm);
        }

        for (i, punch) in self.punches.iter().enumerate() {
            let code = punch.code.trim();
            if code.is_empty() {
                errors.push(format!("punches[{i}]: code must not be empty"));
            } else if !punch_codes.insert(code.to_string()) {
                errors.push(format!("punches[{i}]: duplicate code `{code}`"));
            }
            check_angle_positive(&mut errors, &format!("punches[{i}].angle_deg"), punch.angle_deg);
            check_non_negative(&mut errors, &format!("punches[{i}].radius_mm"), punch.radius_mm);
            check_positive(&mut errors, &format!("punches[{i}].length_mm"), punch.length_mm);
        }

        for (i, rule) in self.rules.iter().enumerate() {
            let label = rule_label("rules", i, &rule.name);
            let eq_code = rule.equipment.trim();
            if eq_code.is_empty() {
                errors.push(format!("{label}: equipment must not be empty"));
            } else if !eq_codes.contains(eq_code) {
                errors.push(format!("{label}: unknown equipment `{eq_code}`"));
            }
            if let Some(die) = rule.die.as_deref() {
                let code = die.trim();
                if code.is_empty() {
                    errors.push(format!("{label}: die code must not be empty"));
                } else if !die_codes.contains(code) {
                    errors.push(format!("{label}: unknown die `{code}`"));
                }
            }
            if let Some(punch) = rule.punch.as_deref() {
                let code = punch.trim();
                if code.is_empty() {
                    errors.push(format!("{label}: punch code must not be empty"));
                } else if !punch_codes.contains(code) {
                    errors.push(format!("{label}: unknown punch `{code}`"));
                }
            }
            check_opt_positive(&mut errors, &format!("{label}.length_mm"), rule.length_mm);

            let c = &rule.condition;
            check_non_empty_list(&mut errors, &format!("{label}.condition.materials"), &c.materials);
            check_opt_positive(&mut errors, &format!("{label}.condition.min_thickness_mm"), c.min_thickness_mm);
            check_opt_positive(&mut errors, &format!("{label}.condition.max_thickness_mm"), c.max_thickness_mm);
            check_min_le_max(&mut errors, &format!("{label}.condition"), "thickness_mm", c.min_thickness_mm, c.max_thickness_mm);

            check_opt_angle_inclusive(&mut errors, &format!("{label}.condition.min_angle_deg"), c.min_angle_deg);
            check_opt_angle_inclusive(&mut errors, &format!("{label}.condition.max_angle_deg"), c.max_angle_deg);
            check_min_le_max(&mut errors, &format!("{label}.condition"), "angle_deg", c.min_angle_deg, c.max_angle_deg);

            check_opt_non_negative(&mut errors, &format!("{label}.condition.min_radius_mm"), c.min_radius_mm);
            check_opt_non_negative(&mut errors, &format!("{label}.condition.max_radius_mm"), c.max_radius_mm);
            check_min_le_max(&mut errors, &format!("{label}.condition"), "radius_mm", c.min_radius_mm, c.max_radius_mm);

            check_opt_positive(&mut errors, &format!("{label}.condition.min_length_mm"), c.min_length_mm);
            check_opt_positive(&mut errors, &format!("{label}.condition.max_length_mm"), c.max_length_mm);
            check_min_le_max(&mut errors, &format!("{label}.condition"), "length_mm", c.min_length_mm, c.max_length_mm);
        }

        let mut template_names = BTreeSet::new();
        for (i, tpl) in self.table_templates.iter().enumerate() {
            let name = tpl.name.trim();
            if name.is_empty() {
                errors.push(format!("table_templates[{i}]: name must not be empty"));
            } else if !template_names.insert(name.to_string()) {
                errors.push(format!("table_templates[{i}]: duplicate name `{name}`"));
            }
            if tpl.columns.is_empty() {
                errors.push(format!("table_templates[{i}]: columns must not be empty"));
            }
            for (j, col) in tpl.columns.iter().enumerate() {
                let field = col.field.trim();
                if !BEND_TABLE_FIELDS.contains(&field) {
                    errors.push(format!("table_templates[{i}].columns[{j}]: unknown field `{}`", col.field));
                }
                check_positive(&mut errors, &format!("table_templates[{i}].columns[{j}].width_mm"), col.width_mm);
                if col.headers.is_empty() {
                    errors.push(format!("table_templates[{i}].columns[{j}].headers: must not be empty"));
                } else if col.headers.len() > 3 {
                    errors.push(format!("table_templates[{i}].columns[{j}].headers: must have at most 3 rows, got {}", col.headers.len()));
                }
            }
        }

        let active = self.active_table_template.trim();
        if !active.is_empty() {
            let effective = self.effective_table_templates();
            if !effective.iter().any(|t| t.name.trim() == active) {
                errors.push(format!("active_table_template: unknown template `{active}`"));
            }
        }

        errors
    }
}

fn rule_label(scope: &str, idx: usize, name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() { format!("{scope}[{idx}]") } else { format!("{scope}[{idx}] ({trimmed})") }
}

fn check_positive(errors: &mut Vec<String>, field: &str, value: f64) {
    if !value.is_finite() || value <= 0.0 {
        errors.push(format!("{field}: must be finite and > 0, got {value}"));
    }
}

fn check_opt_positive(errors: &mut Vec<String>, field: &str, value: Option<f64>) {
    if let Some(v) = value {
        check_positive(errors, field, v);
    }
}

fn check_non_negative(errors: &mut Vec<String>, field: &str, value: f64) {
    if !value.is_finite() || value < 0.0 {
        errors.push(format!("{field}: must be finite and >= 0, got {value}"));
    }
}

fn check_opt_non_negative(errors: &mut Vec<String>, field: &str, value: Option<f64>) {
    if let Some(v) = value {
        check_non_negative(errors, field, v);
    }
}

fn check_angle_positive(errors: &mut Vec<String>, field: &str, value: f64) {
    if !value.is_finite() || value <= 0.0 || value > 180.0 {
        errors.push(format!("{field}: must be in (0, 180], got {value}"));
    }
}

fn check_opt_angle_inclusive(errors: &mut Vec<String>, field: &str, value: Option<f64>) {
    if let Some(v) = value
        && (!v.is_finite() || !(0.0..=180.0).contains(&v))
    {
        errors.push(format!("{field}: must be in [0, 180], got {v}"));
    }
}

fn check_min_le_max(errors: &mut Vec<String>, prefix: &str, name: &str, min: Option<f64>, max: Option<f64>) {
    if let (Some(lo), Some(hi)) = (min, max)
        && lo.is_finite()
        && hi.is_finite()
        && lo > hi
    {
        errors.push(format!("{prefix}: min_{name} ({lo}) must be <= max_{name} ({hi})"));
    }
}

fn check_non_empty_list(errors: &mut Vec<String>, field: &str, items: &[String]) {
    for (idx, item) in items.iter().enumerate() {
        if item.trim().is_empty() {
            errors.push(format!("{field}[{idx}]: must not be empty"));
        }
    }
}

fn material_matches(allowed: &[String], actual: &str) -> bool {
    let target = actual.trim().to_lowercase();
    allowed.iter().any(|entry| {
        let norm = entry.trim().to_lowercase();
        !norm.is_empty() && norm == target
    })
}

/// Manual metadata overrides for a single bend or node.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BendMetadataOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<BendKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equipment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub die: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub punch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl BendMetadataOverride {
    /// Returns `true` when no override field is set.
    pub fn is_empty(&self) -> bool {
        self.kind.is_none()
            && self.equipment.is_none()
            && self.die.is_none()
            && self.punch.is_none()
            && self.length_mm.is_none()
            && self.order.is_none()
            && self.note.is_none()
    }

    /// Combines two overrides, preferring `self` wherever a field is `Some`.
    pub fn merge_over(&self, base: &Self) -> Self {
        Self {
            kind: self.kind.or(base.kind),
            equipment: self.equipment.clone().or_else(|| base.equipment.clone()),
            die: self.die.clone().or_else(|| base.die.clone()),
            punch: self.punch.clone().or_else(|| base.punch.clone()),
            length_mm: self.length_mm.or(base.length_mm),
            order: self.order.or(base.order),
            note: self.note.clone().or_else(|| base.note.clone()),
        }
    }

    /// Parses bending overrides from a node metadata map.
    ///
    /// Recognized keys: `bend.kind`, `bend.equipment`, `bend.tooling` (object with
    /// `die`/`punch`/`length_mm` or string `"die/punch"` / `"die"`), `bend.order`, `bend.note`.
    /// Invalid values are ignored and reported in the returned diagnostics list.
    pub fn from_node_metadata(meta: &BTreeMap<String, serde_json::Value>) -> (Self, Vec<String>) {
        let mut out = Self::default();
        let mut diagnostics = Vec::new();

        if let Some(val) = meta.get("bend.kind") {
            match serde_json::from_value::<BendKind>(val.clone()) {
                Ok(kind) => out.kind = Some(kind),
                Err(err) => diagnostics.push(format!("bend.kind: invalid value: {err}")),
            }
        }

        if let Some(val) = meta.get("bend.equipment") {
            match parse_non_empty_string(val) {
                Ok(s) => out.equipment = Some(s),
                Err(msg) => diagnostics.push(format!("bend.equipment: {msg}")),
            }
        }

        if let Some(val) = meta.get("bend.tooling") {
            match val {
                serde_json::Value::String(s) => {
                    let trimmed = s.trim();
                    if trimmed.is_empty() {
                        diagnostics.push("bend.tooling: string must not be empty".into());
                    } else if let Some((die, rest)) = trimmed.split_once('/') {
                        if rest.contains('/') {
                            diagnostics.push(format!("bend.tooling: expected `die/punch` or `die`, got `{trimmed}`"));
                        } else {
                            let die = die.trim();
                            let punch = rest.trim();
                            if !die.is_empty() {
                                out.die = Some(die.to_string());
                            }
                            if !punch.is_empty() {
                                out.punch = Some(punch.to_string());
                            }
                            if out.die.is_none() && out.punch.is_none() {
                                diagnostics.push("bend.tooling: `die/punch` must contain at least one tool code".into());
                            }
                        }
                    } else {
                        out.die = Some(trimmed.to_string());
                    }
                }
                serde_json::Value::Object(obj) => {
                    for (k, v) in obj {
                        match k.as_str() {
                            "die" => match parse_non_empty_string(v) {
                                Ok(s) => out.die = Some(s),
                                Err(msg) => diagnostics.push(format!("bend.tooling.die: {msg}")),
                            },
                            "punch" => match parse_non_empty_string(v) {
                                Ok(s) => out.punch = Some(s),
                                Err(msg) => diagnostics.push(format!("bend.tooling.punch: {msg}")),
                            },
                            "length_mm" => match v.as_f64() {
                                Some(len) if len.is_finite() && len > 0.0 => out.length_mm = Some(len),
                                Some(len) => diagnostics.push(format!("bend.tooling.length_mm: must be finite and > 0, got {len}")),
                                None => diagnostics.push("bend.tooling.length_mm: expected a positive number".into()),
                            },
                            other => diagnostics.push(format!("bend.tooling: unknown field `{other}`")),
                        }
                    }
                }
                _ => diagnostics.push("bend.tooling: expected object or `die/punch` string".into()),
            }
        }

        if let Some(val) = meta.get("bend.order") {
            match val.as_u64() {
                Some(n) if n >= 1 => match u32::try_from(n) {
                    Ok(order) => out.order = Some(order),
                    Err(_) => diagnostics.push(format!("bend.order: value {n} exceeds u32::MAX")),
                },
                _ => diagnostics.push("bend.order: expected a positive integer >= 1".into()),
            }
        }

        if let Some(val) = meta.get("bend.note") {
            match val.as_str() {
                Some(s) => {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        out.note = Some(trimmed.to_string());
                    }
                }
                None => diagnostics.push("bend.note: expected a string".into()),
            }
        }

        (out, diagnostics)
    }
}

fn parse_non_empty_string(val: &serde_json::Value) -> Result<String, String> {
    match val.as_str() {
        Some(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() { Err("must not be empty".into()) } else { Ok(trimmed.to_string()) }
        }
        None => Err("expected a string".into()),
    }
}

/// Sheet-level context used when evaluating bending rules and equipment constraints.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SheetContext {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thickness_mm: Option<f64>,
}

/// Resolved bending plan entry for a single [`BendGroup`].
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedBend {
    pub order: u32,
    pub faces: Vec<TopoId>,
    pub kind: BendKind,
    pub direction: BendDirection,
    pub angle_deg: f64,
    pub inner_angle_deg: f64,
    pub inner_radius: f64,
    pub bend_length: f64,
    pub equipment: Option<String>,
    pub die: Option<DieTool>,
    pub punch: Option<PunchTool>,
    pub tool_length_mm: Option<f64>,
    pub note: Option<String>,
    pub matched_rule: Option<String>,
    pub diagnostics: Vec<String>,
}

/// Resolves equipment, tooling, notes, and sequence numbers for all `groups` deterministically.
///
/// Selection priority per group:
/// 1. First matching rule in `part_rules` (with diagnostic if multiple match).
/// 2. Otherwise first matching rule in `config.rules` (with diagnostic if multiple match).
/// 3. Per-bend metadata overrides (keyed by `TopoId` debug hex, matching
///    [`crate::Flat::apply_bend_orders`]) overlay the matched rule field by field.
///
/// The returned list is sorted by `(order, original_index)`.
pub fn resolve_bend_groups(
    groups: &[BendGroup],
    config: &PartBendingConfig,
    sheet: &SheetContext,
    per_bend_overrides: &BTreeMap<String, BendMetadataOverride>,
    part_rules: &[BendRule],
) -> Vec<ResolvedBend> {
    let equipment_map: BTreeMap<&str, &Equipment> = config.equipment.iter().map(|e| (e.code.trim(), e)).collect();
    let die_map: BTreeMap<&str, &DieTool> = config.dies.iter().map(|d| (d.code.trim(), d)).collect();
    let punch_map: BTreeMap<&str, &PunchTool> = config.punches.iter().map(|p| (p.code.trim(), p)).collect();

    let has_any_rules = !part_rules.is_empty() || !config.rules.is_empty();

    let mut indexed: Vec<(usize, ResolvedBend)> = Vec::with_capacity(groups.len());

    for (orig_idx, group) in groups.iter().enumerate() {
        let mut diagnostics = Vec::new();

        // Merge overrides across all faces in deterministic TopoId order.
        let mut sorted_faces = group.faces.clone();
        sorted_faces.sort();
        sorted_faces.dedup();
        let mut ov = BendMetadataOverride::default();
        for face in &sorted_faces {
            let key = format!("{face:?}");
            if let Some(face_ov) = per_bend_overrides.get(&key) {
                warn_override_conflicts(&mut diagnostics, &ov, face_ov, &key);
                ov = ov.merge_over(face_ov);
            }
        }

        let kind = ov.kind.unwrap_or(group.kind);
        let order = ov.order.unwrap_or(group.order);
        let inner_angle_deg = group.inner_angle_deg();
        let inner_radius = group.inner_radius;
        let bend_length = group.total_length;

        let (matched_rule_ref, matched_rule_name) = if let Some((rule, name, dup_diag)) =
            first_matching_rule(part_rules, "part_rules", kind, inner_angle_deg, inner_radius, bend_length, sheet)
        {
            if let Some(d) = dup_diag {
                diagnostics.push(d);
            }
            (Some(rule), Some(name))
        } else if let Some((rule, name, dup_diag)) =
            first_matching_rule(&config.rules, "rules", kind, inner_angle_deg, inner_radius, bend_length, sheet)
        {
            if let Some(d) = dup_diag {
                diagnostics.push(d);
            }
            (Some(rule), Some(name))
        } else {
            (None, None)
        };

        let equipment_code = clean_opt(ov.equipment.as_deref()).or_else(|| matched_rule_ref.and_then(|r| clean_opt(Some(r.equipment.as_str()))));
        let die_code = clean_opt(ov.die.as_deref()).or_else(|| matched_rule_ref.and_then(|r| clean_opt(r.die.as_deref())));
        let punch_code = clean_opt(ov.punch.as_deref()).or_else(|| matched_rule_ref.and_then(|r| clean_opt(r.punch.as_deref())));
        let explicit_length = ov.length_mm.or_else(|| matched_rule_ref.and_then(|r| r.length_mm));
        let note = clean_opt(ov.note.as_deref()).or_else(|| matched_rule_ref.and_then(|r| clean_opt(r.note.as_deref())));

        if matched_rule_ref.is_none() && equipment_code.is_none() && has_any_rules {
            diagnostics.push("no bending rule matched".into());
        }

        let equipment = match equipment_code {
            Some(code) => {
                if let Some(eq) = equipment_map.get(code.as_str()) {
                    check_equipment_constraints(&mut diagnostics, eq, kind, bend_length, sheet);
                    Some(eq.code.trim().to_string())
                } else {
                    diagnostics.push(format!("unknown equipment `{code}`"));
                    Some(code)
                }
            }
            None => None,
        };

        let die = match die_code {
            Some(code) => {
                if let Some(d) = die_map.get(code.as_str()) {
                    Some((*d).clone())
                } else {
                    diagnostics.push(format!("unknown die `{code}`"));
                    None
                }
            }
            None => None,
        };

        let punch = match punch_code {
            Some(code) => {
                if let Some(p) = punch_map.get(code.as_str()) {
                    Some((*p).clone())
                } else {
                    diagnostics.push(format!("unknown punch `{code}`"));
                    None
                }
            }
            None => None,
        };

        let tool_length_mm = match explicit_length {
            Some(len) if len.is_finite() && len > 0.0 => Some(len),
            Some(len) => {
                diagnostics.push(format!("invalid tool length_mm {len}: must be finite and > 0"));
                None
            }
            None => punch.as_ref().map(|p| p.length_mm),
        };

        indexed.push((
            orig_idx,
            ResolvedBend {
                order,
                faces: group.faces.clone(),
                kind,
                direction: group.direction,
                angle_deg: group.angle_deg,
                inner_angle_deg,
                inner_radius,
                bend_length,
                equipment,
                die,
                punch,
                tool_length_mm,
                note,
                matched_rule: matched_rule_name,
                diagnostics,
            },
        ));
    }

    indexed.sort_by_key(|(orig_idx, b)| (b.order, *orig_idx));
    indexed.into_iter().map(|(_, b)| b).collect()
}

/// Formats a finite numeric value using GOST/Macros conventions: up to 2 decimal digits,
/// trimmed trailing zeros, and a comma decimal separator (`90`, `1,2`, `13,25`).
pub fn format_gost_number(value: f64) -> String {
    if !value.is_finite() {
        return "-".into();
    }
    let rounded = (value * 100.0).round() / 100.0;
    let normalized = if rounded.abs() < 1e-9 { 0.0 } else { rounded };
    let raw = format!("{normalized:.2}");
    let trimmed = raw.trim_end_matches('0').trim_end_matches('.');
    trimmed.replace('.', ",")
}

impl ResolvedBend {
    /// Returns semantic field values for configurable bend tables (Macros default and custom templates).
    ///
    /// Missing tooling, equipment, or notes are formatted as `"-"`.
    pub fn table_fields(&self) -> BTreeMap<String, String> {
        let mut fields = BTreeMap::new();
        let dash = || "-".to_string();
        let direction = match self.direction {
            BendDirection::Up => "Вверх",
            BendDirection::Down => "Вниз",
        };
        fields.insert("order".into(), self.order.to_string());
        fields.insert("direction".into(), direction.into());
        fields.insert("angle".into(), format_gost_number(self.inner_angle_deg));
        fields.insert("radius".into(), format_gost_number(self.inner_radius));
        fields.insert("equipment".into(), self.equipment.clone().unwrap_or_else(dash));
        fields.insert("die_angle".into(), self.die.as_ref().map(|d| format_gost_number(d.angle_deg)).unwrap_or_else(dash));
        fields.insert("die_radius".into(), self.die.as_ref().map(|d| format_gost_number(d.radius_mm)).unwrap_or_else(dash));
        fields.insert("die_b".into(), self.die.as_ref().map(|d| format_gost_number(d.b_mm)).unwrap_or_else(dash));
        fields.insert("punch_angle".into(), self.punch.as_ref().map(|p| format_gost_number(p.angle_deg)).unwrap_or_else(dash));
        fields.insert("punch_radius".into(), self.punch.as_ref().map(|p| format_gost_number(p.radius_mm)).unwrap_or_else(dash));
        fields.insert("length".into(), self.tool_length_mm.map(format_gost_number).unwrap_or_else(dash));
        fields.insert("note".into(), self.note.clone().unwrap_or_else(dash));
        fields
    }

    /// Returns the 12 default Macros columns in canonical order.
    pub fn macros_row_values(&self) -> Vec<String> {
        let fields = self.table_fields();
        BEND_TABLE_FIELDS.iter().map(|k| fields.get(*k).cloned().unwrap_or_else(|| "-".into())).collect()
    }
}

fn first_matching_rule<'a>(
    rules: &'a [BendRule],
    scope: &str,
    kind: BendKind,
    inner_angle_deg: f64,
    inner_radius: f64,
    bend_length: f64,
    sheet: &SheetContext,
) -> Option<(&'a BendRule, String, Option<String>)> {
    let mut matches: Vec<(usize, &'a BendRule)> = Vec::new();
    for (idx, rule) in rules.iter().enumerate() {
        if rule.condition.matches(kind, inner_angle_deg, inner_radius, bend_length, sheet) {
            matches.push((idx, rule));
        }
    }
    let &(first_idx, first_rule) = matches.first()?;
    let first_name = rule_label(scope, first_idx, &first_rule.name);
    let dup_diag = if matches.len() > 1 {
        let others: Vec<String> = matches[1..].iter().map(|(i, r)| rule_label(scope, *i, &r.name)).collect();
        Some(format!("multiple rules matched in {scope}: selected {first_name}, also matched {}", others.join(", ")))
    } else {
        None
    };
    let display_name = if first_rule.name.trim().is_empty() { first_name } else { first_rule.name.trim().to_string() };
    Some((first_rule, display_name, dup_diag))
}

fn check_equipment_constraints(diagnostics: &mut Vec<String>, eq: &Equipment, kind: BendKind, bend_length: f64, sheet: &SheetContext) {
    let code = eq.code.trim();
    if let Some(max_len) = eq.max_length_mm
        && bend_length > max_len + BOUND_TOL
    {
        diagnostics.push(format!("equipment `{code}`: bend length {bend_length:.3} mm exceeds max_length_mm {max_len:.3} mm"));
    }
    if let Some(t) = sheet.thickness_mm {
        if let Some(min_t) = eq.min_thickness_mm
            && t + BOUND_TOL < min_t
        {
            diagnostics.push(format!("equipment `{code}`: thickness {t:.3} mm is below min_thickness_mm {min_t:.3} mm"));
        }
        if let Some(max_t) = eq.max_thickness_mm
            && t > max_t + BOUND_TOL
        {
            diagnostics.push(format!("equipment `{code}`: thickness {t:.3} mm exceeds max_thickness_mm {max_t:.3} mm"));
        }
    }
    if !eq.allowed_kinds.is_empty() && !eq.allowed_kinds.contains(&kind) {
        diagnostics.push(format!("equipment `{code}`: bend kind `{kind:?}` is not allowed"));
    }
    if !eq.allowed_materials.is_empty() {
        match sheet.material.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
            None => {
                let allowed: Vec<&str> = eq.allowed_materials.iter().map(|m| m.trim()).collect();
                diagnostics.push(format!("equipment `{code}`: sheet material is unknown (allowed: {})", allowed.join(", ")));
            }
            Some(actual) => {
                if !material_matches(&eq.allowed_materials, actual) {
                    diagnostics.push(format!("equipment `{code}`: material `{actual}` is not allowed"));
                }
            }
        }
    }
}

fn clean_opt(s: Option<&str>) -> Option<String> {
    s.map(str::trim).filter(|t| !t.is_empty()).map(str::to_string)
}

fn warn_override_conflicts(diagnostics: &mut Vec<String>, acc: &BendMetadataOverride, other: &BendMetadataOverride, key: &str) {
    if acc.kind.is_some() && other.kind.is_some() && acc.kind != other.kind {
        diagnostics.push(format!("conflicting override for `kind` on face `{key}`, keeping first"));
    }
    if acc.equipment.is_some() && other.equipment.is_some() && acc.equipment != other.equipment {
        diagnostics.push(format!("conflicting override for `equipment` on face `{key}`, keeping first"));
    }
    if acc.die.is_some() && other.die.is_some() && acc.die != other.die {
        diagnostics.push(format!("conflicting override for `die` on face `{key}`, keeping first"));
    }
    if acc.punch.is_some() && other.punch.is_some() && acc.punch != other.punch {
        diagnostics.push(format!("conflicting override for `punch` on face `{key}`, keeping first"));
    }
    if acc.length_mm.is_some() && other.length_mm.is_some() && acc.length_mm != other.length_mm {
        diagnostics.push(format!("conflicting override for `length_mm` on face `{key}`, keeping first"));
    }
    if acc.order.is_some() && other.order.is_some() && acc.order != other.order {
        diagnostics.push(format!("conflicting override for `order` on face `{key}`, keeping first"));
    }
    if acc.note.is_some() && other.note.is_some() && acc.note != other.note {
        diagnostics.push(format!("conflicting override for `note` on face `{key}`, keeping first"));
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use mcadr_math::Vec2;

    fn sample_group(order: u32, face_seed: u64, kind: BendKind, angle_deg: f64, radius: f64, length: f64) -> BendGroup {
        let face = TopoId::derive("test.bend").index(face_seed).finish();
        BendGroup {
            order,
            indices: vec![0],
            faces: vec![face],
            direction: BendDirection::Up,
            angle_deg,
            inner_radius: radius,
            total_length: length,
            kind,
            representative_ends: [Vec2::new(0.0, 0.0), Vec2::new(length, 0.0)],
            midpoint: Vec2::new(length * 0.5, 0.0),
        }
    }

    fn sample_config() -> PartBendingConfig {
        PartBendingConfig {
            equipment: vec![
                Equipment {
                    code: "PB1".into(),
                    name: "Amada 100T".into(),
                    max_length_mm: Some(2500.0),
                    min_thickness_mm: Some(0.5),
                    max_thickness_mm: Some(3.0),
                    allowed_kinds: vec![BendKind::Bend, BendKind::Flange],
                    allowed_materials: vec!["Ст3".into(), "08пс".into()],
                },
                Equipment {
                    code: "PB2".into(),
                    name: "Heavy 200T".into(),
                    max_length_mm: Some(4000.0),
                    min_thickness_mm: Some(2.0),
                    max_thickness_mm: Some(12.0),
                    allowed_kinds: Vec::new(),
                    allowed_materials: Vec::new(),
                },
            ],
            dies: vec![
                DieTool { code: "V12".into(), angle_deg: 88.0, radius_mm: 1.5, b_mm: 12.0 },
                DieTool { code: "V25".into(), angle_deg: 86.0, radius_mm: 3.0, b_mm: 25.0 },
            ],
            punches: vec![
                PunchTool { code: "P88".into(), angle_deg: 88.0, radius_mm: 1.0, length_mm: 835.0 },
                PunchTool { code: "P30".into(), angle_deg: 30.0, radius_mm: 0.8, length_mm: 415.0 },
            ],
            rules: vec![
                BendRule {
                    name: "thin_steel".into(),
                    condition: BendRuleCondition {
                        kind: Some(BendKind::Flange),
                        materials: vec!["Ст3".into(), "08пс".into()],
                        min_thickness_mm: Some(0.5),
                        max_thickness_mm: Some(2.0),
                        min_angle_deg: Some(85.0),
                        max_angle_deg: Some(95.0),
                        ..Default::default()
                    },
                    equipment: "PB1".into(),
                    die: Some("V12".into()),
                    punch: Some("P88".into()),
                    length_mm: None,
                    note: Some("global note".into()),
                },
                BendRule {
                    name: "fallback_heavy".into(),
                    condition: BendRuleCondition { min_thickness_mm: Some(2.0), ..Default::default() },
                    equipment: "PB2".into(),
                    die: Some("V25".into()),
                    punch: Some("P30".into()),
                    length_mm: Some(1000.0),
                    note: None,
                },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn config_is_empty_and_valid() {
        assert!(PartBendingConfig::default().is_empty());
        let cfg = sample_config();
        assert!(!cfg.is_empty());
        assert_eq!(cfg.validate(), Vec::<String>::new());
    }

    #[test]
    fn validate_catches_duplicates_empty_invalid_ranges_and_missing_refs() {
        let cfg = PartBendingConfig {
            equipment: vec![
                Equipment {
                    code: " ".into(),
                    name: "Empty".into(),
                    max_length_mm: Some(-10.0),
                    min_thickness_mm: Some(4.0),
                    max_thickness_mm: Some(2.0),
                    allowed_kinds: Vec::new(),
                    allowed_materials: vec!["  ".into()],
                },
                Equipment {
                    code: "E1".into(),
                    name: "One".into(),
                    max_length_mm: None,
                    min_thickness_mm: None,
                    max_thickness_mm: None,
                    allowed_kinds: Vec::new(),
                    allowed_materials: Vec::new(),
                },
                Equipment {
                    code: "E1".into(),
                    name: "Dup".into(),
                    max_length_mm: None,
                    min_thickness_mm: None,
                    max_thickness_mm: None,
                    allowed_kinds: Vec::new(),
                    allowed_materials: Vec::new(),
                },
            ],
            dies: vec![
                DieTool { code: "D1".into(), angle_deg: 0.0, radius_mm: -1.0, b_mm: 0.0 },
                DieTool { code: "D1".into(), angle_deg: 181.0, radius_mm: 1.0, b_mm: 8.0 },
            ],
            punches: vec![PunchTool { code: "P1".into(), angle_deg: f64::NAN, radius_mm: 1.0, length_mm: -5.0 }],
            rules: vec![BendRule {
                name: "bad_rule".into(),
                condition: BendRuleCondition {
                    materials: vec!["Ст3".into(), "".into()],
                    min_angle_deg: Some(120.0),
                    max_angle_deg: Some(60.0),
                    min_length_mm: Some(0.0),
                    ..Default::default()
                },
                equipment: "MISSING_EQ".into(),
                die: Some("MISSING_DIE".into()),
                punch: Some("MISSING_PUNCH".into()),
                length_mm: Some(0.0),
                note: None,
            }],
            ..Default::default()
        };

        let errs = cfg.validate();
        assert!(errs.iter().any(|e| e.contains("equipment[0]: code must not be empty")));
        assert!(errs.iter().any(|e| e.contains("equipment[0].max_length_mm")));
        assert!(errs.iter().any(|e| e.contains("min_thickness_mm (4) must be <= max_thickness_mm (2)")));
        assert!(errs.iter().any(|e| e.contains("equipment[0].allowed_materials[0]: must not be empty")));
        assert!(errs.iter().any(|e| e.contains("equipment[2]: duplicate code `E1`")));
        assert!(errs.iter().any(|e| e.contains("dies[0].angle_deg")));
        assert!(errs.iter().any(|e| e.contains("dies[0].radius_mm")));
        assert!(errs.iter().any(|e| e.contains("dies[0].b_mm")));
        assert!(errs.iter().any(|e| e.contains("dies[1]: duplicate code `D1`")));
        assert!(errs.iter().any(|e| e.contains("dies[1].angle_deg")));
        assert!(errs.iter().any(|e| e.contains("punches[0].angle_deg")));
        assert!(errs.iter().any(|e| e.contains("punches[0].length_mm")));
        assert!(errs.iter().any(|e| e.contains("unknown equipment `MISSING_EQ`")));
        assert!(errs.iter().any(|e| e.contains("unknown die `MISSING_DIE`")));
        assert!(errs.iter().any(|e| e.contains("unknown punch `MISSING_PUNCH`")));
        assert!(errs.iter().any(|e| e.contains("bad_rule).length_mm")));
        assert!(errs.iter().any(|e| e.contains("min_angle_deg (120) must be <= max_angle_deg (60)")));
        assert!(errs.iter().any(|e| e.contains("min_length_mm")));
        assert!(errs.iter().any(|e| e.contains("bad_rule).condition.materials[1]: must not be empty")));
    }

    #[test]
    fn resolution_priority_override_over_part_rule_over_global_rule() {
        let cfg = sample_config();
        let sheet = SheetContext { material: Some(" ст3 ".into()), thickness_mm: Some(2.0) };

        let g_global = sample_group(1, 1, BendKind::Flange, 90.0, 1.5, 500.0);
        let g_part = sample_group(2, 2, BendKind::Flange, 90.0, 1.5, 500.0);
        let g_override = sample_group(3, 3, BendKind::Flange, 90.0, 1.5, 500.0);

        let part_rules = vec![BendRule {
            name: "part_special".into(),
            condition: BendRuleCondition { min_length_mm: Some(400.0), max_length_mm: Some(600.0), ..Default::default() },
            equipment: "PB2".into(),
            die: Some("V25".into()),
            punch: Some("P30".into()),
            length_mm: None,
            note: Some("part note".into()),
        }];

        let mut overrides = BTreeMap::new();
        overrides.insert(
            format!("{:?}", g_override.faces[0]),
            BendMetadataOverride {
                equipment: Some("PB1".into()),
                die: Some("V12".into()),
                length_mm: Some(777.0),
                note: Some("manual note".into()),
                ..Default::default()
            },
        );

        // First test global rule alone (no part rules, no override).
        let global_res = resolve_bend_groups(std::slice::from_ref(&g_global), &cfg, &sheet, &BTreeMap::new(), &[]);
        assert_eq!(global_res.len(), 1);
        assert_eq!(global_res[0].matched_rule.as_deref(), Some("thin_steel"));
        assert_eq!(global_res[0].equipment.as_deref(), Some("PB1"));
        assert_eq!(global_res[0].die.as_ref().map(|d| d.code.as_str()), Some("V12"));
        assert_eq!(global_res[0].punch.as_ref().map(|p| p.code.as_str()), Some("P88"));
        assert_eq!(global_res[0].tool_length_mm, Some(835.0)); // fallback to punch.length_mm
        assert_eq!(global_res[0].note.as_deref(), Some("global note"));
        // Two global rules match at thickness 2.0: thin_steel and fallback_heavy.
        assert_eq!(global_res[0].diagnostics.len(), 1);
        assert!(global_res[0].diagnostics[0].contains("multiple rules matched in rules"));

        // Now test part rule beats global rule, and override overlays part rule.
        let res = resolve_bend_groups(&[g_part, g_override], &cfg, &sheet, &overrides, &part_rules);
        assert_eq!(res.len(), 2);

        assert_eq!(res[0].matched_rule.as_deref(), Some("part_special"));
        assert_eq!(res[0].equipment.as_deref(), Some("PB2"));
        assert_eq!(res[0].die.as_ref().map(|d| d.code.as_str()), Some("V25"));
        assert_eq!(res[0].punch.as_ref().map(|p| p.code.as_str()), Some("P30"));
        assert_eq!(res[0].tool_length_mm, Some(415.0));
        assert_eq!(res[0].note.as_deref(), Some("part note"));
        assert!(res[0].diagnostics.is_empty());

        assert_eq!(res[1].matched_rule.as_deref(), Some("part_special"));
        assert_eq!(res[1].equipment.as_deref(), Some("PB1"));
        assert_eq!(res[1].die.as_ref().map(|d| d.code.as_str()), Some("V12"));
        assert_eq!(res[1].punch.as_ref().map(|p| p.code.as_str()), Some("P30")); // inherited from part_special
        assert_eq!(res[1].tool_length_mm, Some(777.0)); // override length_mm wins over punch.length_mm
        assert_eq!(res[1].note.as_deref(), Some("manual note"));
        assert!(res[1].diagnostics.is_empty());
    }

    #[test]
    fn angle_condition_uses_inner_angle_with_tolerance() {
        let cond = BendRuleCondition { min_angle_deg: Some(120.0), max_angle_deg: Some(120.0), ..Default::default() };
        let sheet = SheetContext::default();
        // Turn angle 60° => inner angle 120°
        assert!(cond.matches(BendKind::Bend, 120.0 + 5e-7, 1.0, 100.0, &sheet));
        assert!(cond.matches(BendKind::Bend, 120.0 - 5e-7, 1.0, 100.0, &sheet));
        assert!(!cond.matches(BendKind::Bend, 60.0, 1.0, 100.0, &sheet));
        assert!(!cond.matches(BendKind::Bend, 120.01, 1.0, 100.0, &sheet));
    }

    #[test]
    fn equipment_constraints_and_missing_refs_emit_diagnostics() {
        let cfg = sample_config();
        let sheet = SheetContext { material: Some("AISI 304".into()), thickness_mm: Some(5.0) };
        let g = sample_group(1, 10, BendKind::Rolled, 90.0, 2.0, 3000.0);

        let mut overrides = BTreeMap::new();
        overrides.insert(
            format!("{:?}", g.faces[0]),
            BendMetadataOverride { equipment: Some("PB1".into()), die: Some("NO_DIE".into()), punch: Some("NO_PUNCH".into()), ..Default::default() },
        );

        let res = resolve_bend_groups(&[g], &cfg, &sheet, &overrides, &[]);
        let diags = &res[0].diagnostics;
        assert!(diags.iter().any(|d| d.contains("exceeds max_length_mm")));
        assert!(diags.iter().any(|d| d.contains("exceeds max_thickness_mm")));
        assert!(diags.iter().any(|d| d.contains("is not allowed")));
        assert!(diags.iter().any(|d| d.contains("equipment `PB1`: material `AISI 304` is not allowed")));
        assert!(diags.iter().any(|d| d.contains("unknown die `NO_DIE`")));
        assert!(diags.iter().any(|d| d.contains("unknown punch `NO_PUNCH`")));

        // Unknown / empty sheet material on equipment with allowed_materials restriction.
        let g_unknown = sample_group(1, 11, BendKind::Bend, 90.0, 1.5, 500.0);
        let mut ov_unknown = BTreeMap::new();
        ov_unknown.insert(format!("{:?}", g_unknown.faces[0]), BendMetadataOverride { equipment: Some("PB1".into()), ..Default::default() });
        let res_none = resolve_bend_groups(std::slice::from_ref(&g_unknown), &cfg, &SheetContext::default(), &ov_unknown, &[]);
        assert!(res_none[0].diagnostics.iter().any(|d| d.contains("equipment `PB1`: sheet material is unknown (allowed: Ст3, 08пс)")));
        let res_blank =
            resolve_bend_groups(&[g_unknown], &cfg, &SheetContext { material: Some("   ".into()), thickness_mm: Some(1.5) }, &ov_unknown, &[]);
        assert!(res_blank[0].diagnostics.iter().any(|d| d.contains("equipment `PB1`: sheet material is unknown (allowed: Ст3, 08пс)")));
    }

    #[test]
    fn multiple_materials_match_trimmed_case_insensitive_on_rules_and_equipment() {
        let cond = BendRuleCondition { materials: vec![" Ст3 ".into(), "08пс".into()], ..Default::default() };
        assert!(cond.matches(BendKind::Bend, 90.0, 1.0, 100.0, &SheetContext { material: Some("ст3".into()), thickness_mm: None }));
        assert!(cond.matches(BendKind::Bend, 90.0, 1.0, 100.0, &SheetContext { material: Some(" 08ПС ".into()), thickness_mm: None }));
        assert!(!cond.matches(BendKind::Bend, 90.0, 1.0, 100.0, &SheetContext { material: Some("AISI 304".into()), thickness_mm: None }));
        assert!(!cond.matches(BendKind::Bend, 90.0, 1.0, 100.0, &SheetContext::default()));
        assert!(!cond.matches(BendKind::Bend, 90.0, 1.0, 100.0, &SheetContext { material: Some("  ".into()), thickness_mm: None }));

        // Empty list matches any material, including unknown.
        let any_cond = BendRuleCondition::default();
        assert!(any_cond.matches(BendKind::Bend, 90.0, 1.0, 100.0, &SheetContext::default()));
        assert!(any_cond.matches(BendKind::Bend, 90.0, 1.0, 100.0, &SheetContext { material: Some("Copper".into()), thickness_mm: None }));

        // Equipment allows any listed material (trimmed, case-insensitive).
        let cfg = sample_config();
        let g = sample_group(1, 20, BendKind::Flange, 90.0, 1.5, 500.0);
        let sheet_second = SheetContext { material: Some(" 08ПС ".into()), thickness_mm: Some(1.5) };
        let res = resolve_bend_groups(&[g], &cfg, &sheet_second, &BTreeMap::new(), &[]);
        assert_eq!(res[0].matched_rule.as_deref(), Some("thin_steel"));
        assert_eq!(res[0].equipment.as_deref(), Some("PB1"));
        assert!(res[0].diagnostics.is_empty(), "{:?}", res[0].diagnostics);
    }

    #[test]
    fn from_node_metadata_parses_object_and_shorthand_strings() {
        let mut meta = BTreeMap::new();
        meta.insert("bend.kind".into(), serde_json::json!("path_flange"));
        meta.insert("bend.equipment".into(), serde_json::json!(" PB1 "));
        meta.insert("bend.tooling".into(), serde_json::json!("V12 / P88"));
        meta.insert("bend.order".into(), serde_json::json!(3));
        meta.insert("bend.note".into(), serde_json::json!("  flip sheet  "));

        let (ov, diags) = BendMetadataOverride::from_node_metadata(&meta);
        assert!(diags.is_empty(), "{diags:?}");
        assert_eq!(ov.kind, Some(BendKind::PathFlange));
        assert_eq!(ov.equipment.as_deref(), Some("PB1"));
        assert_eq!(ov.die.as_deref(), Some("V12"));
        assert_eq!(ov.punch.as_deref(), Some("P88"));
        assert_eq!(ov.length_mm, None);
        assert_eq!(ov.order, Some(3));
        assert_eq!(ov.note.as_deref(), Some("flip sheet"));

        let mut meta_obj = BTreeMap::new();
        meta_obj.insert("bend.tooling".into(), serde_json::json!({"die": "V25", "punch": "P30", "length_mm": 500.5}));
        let (ov_obj, diags_obj) = BendMetadataOverride::from_node_metadata(&meta_obj);
        assert!(diags_obj.is_empty(), "{diags_obj:?}");
        assert_eq!(ov_obj.die.as_deref(), Some("V25"));
        assert_eq!(ov_obj.punch.as_deref(), Some("P30"));
        assert_eq!(ov_obj.length_mm, Some(500.5));

        let mut meta_die_only = BTreeMap::new();
        meta_die_only.insert("bend.tooling".into(), serde_json::json!("V12"));
        let (ov_die, diags_die) = BendMetadataOverride::from_node_metadata(&meta_die_only);
        assert!(diags_die.is_empty(), "{diags_die:?}");
        assert_eq!(ov_die.die.as_deref(), Some("V12"));
        assert_eq!(ov_die.punch, None);

        let mut bad = BTreeMap::new();
        bad.insert("bend.kind".into(), serde_json::json!("unknown"));
        bad.insert("bend.equipment".into(), serde_json::json!(""));
        bad.insert("bend.tooling".into(), serde_json::json!({"die": "", "length_mm": -1, "extra": true}));
        bad.insert("bend.order".into(), serde_json::json!(0));
        bad.insert("bend.note".into(), serde_json::json!(123));
        let (ov_bad, diags_bad) = BendMetadataOverride::from_node_metadata(&bad);
        assert!(ov_bad.is_empty());
        assert_eq!(diags_bad.len(), 7, "{diags_bad:?}");
    }

    #[test]
    fn deterministic_ordering_and_override_order_and_serde_roundtrip() {
        let cfg = sample_config();
        let json = serde_json::to_string(&cfg).unwrap();
        let roundtrip: PartBendingConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(cfg, roundtrip);

        let g1 = sample_group(2, 100, BendKind::Bend, 90.0, 1.0, 200.0);
        let g2 = sample_group(2, 101, BendKind::Bend, 90.0, 1.0, 250.0);
        let g3 = sample_group(5, 102, BendKind::Bend, 90.0, 1.0, 300.0);

        let mut overrides = BTreeMap::new();
        overrides.insert(format!("{:?}", g3.faces[0]), BendMetadataOverride { order: Some(1), ..Default::default() });

        let res =
            resolve_bend_groups(&[g1.clone(), g2.clone(), g3.clone()], &PartBendingConfig::default(), &SheetContext::default(), &overrides, &[]);
        assert_eq!(res.iter().map(|b| (b.order, b.faces[0])).collect::<Vec<_>>(), vec![(1, g3.faces[0]), (2, g1.faces[0]), (2, g2.faces[0])]);
    }

    #[test]
    fn legacy_single_material_field_deserializes_into_materials() {
        let single: BendRuleCondition = serde_json::from_str(r#"{"material":"Сталь"}"#).unwrap();
        assert_eq!(single.materials, vec!["Сталь".to_string()]);

        let null_mat: BendRuleCondition = serde_json::from_str(r#"{"material":null}"#).unwrap();
        assert!(null_mat.materials.is_empty());

        let blank: BendRuleCondition = serde_json::from_str(r#"{"material":"  "}"#).unwrap();
        assert!(blank.materials.is_empty());

        let many: BendRuleCondition = serde_json::from_str(r#"{"materials":["Сталь","Алюминий"]}"#).unwrap();
        assert_eq!(many.materials, vec!["Сталь".to_string(), "Алюминий".to_string()]);
    }

    #[test]
    fn default_bend_table_templates_have_expected_layout_and_widths() {
        let simple = BendTableTemplate::simple_default();
        assert_eq!(simple.name, "Простой");
        assert!(simple.auto_merge);
        assert!(simple.fit_stamp_width);
        assert_eq!(simple.header_row_count(), 1);
        assert_eq!(simple.columns.len(), 3);
        let simple_sum: f64 = simple.columns.iter().map(|c| c.width_mm).sum();
        assert!((simple_sum - 185.0).abs() < 1e-9);
        assert!(simple.columns.iter().all(|c| BEND_TABLE_FIELDS.contains(&c.field.as_str())));

        let macros = BendTableTemplate::macros_default();
        assert_eq!(macros.name, "Производство (Macros)");
        assert!(macros.auto_merge);
        assert!(macros.fit_stamp_width);
        assert_eq!(macros.header_row_count(), 3);
        assert_eq!(macros.columns.len(), 12);
        let expected_fields: Vec<&str> = BEND_TABLE_FIELDS.to_vec();
        let actual_fields: Vec<&str> = macros.columns.iter().map(|c| c.field.as_str()).collect();
        assert_eq!(actual_fields, expected_fields);
        let expected_widths = vec![14.0, 15.0, 14.0, 15.0, 14.0, 15.0, 14.0, 15.0, 14.0, 15.0, 15.0, 25.0];
        let actual_widths: Vec<f64> = macros.columns.iter().map(|c| c.width_mm).collect();
        assert_eq!(actual_widths, expected_widths);
        let macros_sum: f64 = actual_widths.iter().sum();
        assert!((macros_sum - 185.0).abs() < 1e-9);
        assert_eq!(macros.columns[5].headers, vec!["Инструмент", "Матрица", "Угол, °"]);
        assert_eq!(macros.columns[10].headers, vec!["Инструмент", "L, мм", "L, мм"]);
        assert_eq!(macros.columns[11].headers, vec!["Примеч.", "Примеч.", "Примеч."]);

        let defaults = BendTableTemplate::default_templates();
        assert_eq!(defaults, vec![simple, macros]);
    }

    #[test]
    fn scaled_widths_respects_fit_stamp_width_and_preserves_sum() {
        let simple = BendTableTemplate::simple_default();
        let scaled = simple.scaled_widths_mm(370.0);
        assert_eq!(scaled, vec![110.0, 130.0, 130.0]);

        let odd = simple.scaled_widths_mm(100.0);
        let sum: f64 = odd.iter().fold(0.0, |acc, &w| acc + w);
        assert_eq!(sum, 100.0);
        assert!((odd[0] - 55.0 * 100.0 / 185.0).abs() < 1e-12);
        assert!((odd[1] - 65.0 * 100.0 / 185.0).abs() < 1e-12);
        assert!((odd[2] - 65.0 * 100.0 / 185.0).abs() < 1e-12);

        // Disabled fit_stamp_width or non-positive target returns raw widths.
        let mut fixed = simple.clone();
        fixed.fit_stamp_width = false;
        assert_eq!(fixed.scaled_widths_mm(100.0), vec![55.0, 65.0, 65.0]);
        assert_eq!(simple.scaled_widths_mm(0.0), vec![55.0, 65.0, 65.0]);
        assert_eq!(simple.scaled_widths_mm(-5.0), vec![55.0, 65.0, 65.0]);
        assert_eq!(simple.scaled_widths_mm(f64::NAN), vec![55.0, 65.0, 65.0]);

        // Empty columns return empty vec.
        let empty = BendTableTemplate { name: "Empty".into(), auto_merge: true, fit_stamp_width: true, columns: Vec::new() };
        assert_eq!(empty.header_row_count(), 1);
        assert!(empty.scaled_widths_mm(185.0).is_empty());
    }

    #[test]
    fn active_table_template_resolution_and_defaults() {
        let mut cfg = PartBendingConfig::default();
        assert!(cfg.auto_insert_bend_table);
        assert!(cfg.is_empty());
        assert_eq!(cfg.effective_table_templates().len(), 2);
        assert_eq!(cfg.active_table_template_resolved().name, "Простой");

        cfg.active_table_template = " Производство (Macros) ".into();
        assert!(!cfg.is_empty());
        assert_eq!(cfg.validate(), Vec::<String>::new());
        assert_eq!(cfg.active_table_template_resolved().name, "Производство (Macros)");

        // Unknown name falls back to first template during resolution (and is flagged by validate).
        cfg.active_table_template = "Неизвестный".into();
        assert_eq!(cfg.active_table_template_resolved().name, "Простой");
        assert!(cfg.validate().iter().any(|e| e.contains("active_table_template: unknown template `Неизвестный`")));

        // auto_insert_bend_table = false marks config as non-empty.
        let cfg_no_auto = PartBendingConfig { auto_insert_bend_table: false, ..Default::default() };
        assert!(!cfg_no_auto.is_empty());

        // Custom templates override defaults.
        let custom = BendTableTemplate {
            name: "Custom".into(),
            auto_merge: false,
            fit_stamp_width: false,
            columns: vec![BendTableColumn { field: "order".into(), headers: vec!["№".into()], width_mm: 20.0 }],
        };
        let cfg_custom = PartBendingConfig { active_table_template: "Custom".into(), table_templates: vec![custom.clone()], ..Default::default() };
        assert!(!cfg_custom.is_empty());
        assert_eq!(cfg_custom.validate(), Vec::<String>::new());
        assert_eq!(cfg_custom.effective_table_templates(), vec![custom.clone()]);
        assert_eq!(cfg_custom.active_table_template_resolved(), custom);
    }

    #[test]
    fn validate_catches_invalid_bend_table_templates() {
        let cfg = PartBendingConfig {
            active_table_template: "Missing".into(),
            table_templates: vec![
                BendTableTemplate { name: "  ".into(), auto_merge: true, fit_stamp_width: true, columns: Vec::new() },
                BendTableTemplate {
                    name: "Dup".into(),
                    auto_merge: true,
                    fit_stamp_width: true,
                    columns: vec![
                        BendTableColumn { field: "bogus".into(), headers: Vec::new(), width_mm: 0.0 },
                        BendTableColumn { field: "order".into(), headers: vec!["1".into(), "2".into(), "3".into(), "4".into()], width_mm: f64::NAN },
                    ],
                },
                BendTableTemplate {
                    name: "Dup".into(),
                    auto_merge: true,
                    fit_stamp_width: true,
                    columns: vec![BendTableColumn { field: "angle".into(), headers: vec!["Angle".into()], width_mm: -5.0 }],
                },
            ],
            ..Default::default()
        };

        let errs = cfg.validate();
        assert!(errs.iter().any(|e| e.contains("table_templates[0]: name must not be empty")));
        assert!(errs.iter().any(|e| e.contains("table_templates[0]: columns must not be empty")));
        assert!(errs.iter().any(|e| e.contains("table_templates[1].columns[0]: unknown field `bogus`")));
        assert!(errs.iter().any(|e| e.contains("table_templates[1].columns[0].width_mm")));
        assert!(errs.iter().any(|e| e.contains("table_templates[1].columns[0].headers: must not be empty")));
        assert!(errs.iter().any(|e| e.contains("table_templates[1].columns[1].headers: must have at most 3 rows, got 4")));
        assert!(errs.iter().any(|e| e.contains("table_templates[1].columns[1].width_mm")));
        assert!(errs.iter().any(|e| e.contains("table_templates[2]: duplicate name `Dup`")));
        assert!(errs.iter().any(|e| e.contains("table_templates[2].columns[0].width_mm")));
        assert!(errs.iter().any(|e| e.contains("active_table_template: unknown template `Missing`")));
    }

    #[test]
    fn bend_table_config_serde_roundtrip_and_legacy_compat() {
        // Legacy JSON without new fields deserializes with defaults.
        let legacy: PartBendingConfig = serde_json::from_str(r#"{"equipment":[],"dies":[],"punches":[],"rules":[]}"#).unwrap();
        assert!(legacy.auto_insert_bend_table);
        assert!(legacy.active_table_template.is_empty());
        assert!(legacy.table_templates.is_empty());
        assert!(legacy.is_empty());

        // Default config omits new fields when serialized.
        let default_json = serde_json::to_string(&PartBendingConfig::default()).unwrap();
        assert_eq!(default_json, "{}");

        // Full config round-trips cleanly.
        let mut cfg = sample_config();
        cfg.auto_insert_bend_table = false;
        cfg.active_table_template = "Производство (Macros)".into();
        cfg.table_templates = BendTableTemplate::default_templates();
        assert_eq!(cfg.validate(), Vec::<String>::new());

        let json = serde_json::to_string(&cfg).unwrap();
        let back: PartBendingConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(cfg, back);

        // Template optional booleans default to true when omitted.
        let tpl: BendTableTemplate = serde_json::from_str(r#"{"name":"T","columns":[{"field":"order","headers":["№"],"width_mm":20}]}"#).unwrap();
        assert!(tpl.auto_merge);
        assert!(tpl.fit_stamp_width);

        // Unknown fields are rejected.
        assert!(serde_json::from_str::<BendTableColumn>(r#"{"field":"order","headers":["№"],"width_mm":20,"extra":1}"#).is_err());
        assert!(serde_json::from_str::<BendTableTemplate>(r#"{"name":"T","columns":[],"extra":1}"#).is_err());
    }
}
