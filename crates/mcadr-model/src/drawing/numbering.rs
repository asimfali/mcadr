//! Drawing and assembly numbering rules (decimal per-product and through-factory)
//! with designation classification and editor row colors.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::workspace;

/// Numbering scheme used by an enterprise or project.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NumberingMode {
    /// Per-product decimal numbering: `<product_type><separator><decimal_template>[-<variant>]`
    /// (e.g. `КЭВ-П3112W.00.006`, `КЭВ-П3112W.00.000`).
    #[default]
    DecimalByProduct,
    /// Enterprise-wide sequential numbering (e.g. `АБВГ.000123`, `АБВГ.000120СБ`).
    ThroughFactory,
}

/// Classification of a designation according to the active [`NumberingConfig`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesignationKind {
    MainAssembly,
    Assembly,
    Part,
    #[default]
    Unrecognized,
}

/// Per-kind row highlight RGB colors in the linked-properties editor (`None` = theme default).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NumberingColors {
    #[serde(default = "default_main_assembly_color", skip_serializing_if = "Option::is_none")]
    pub main_assembly: Option<[u8; 3]>,
    #[serde(default = "default_assembly_color", skip_serializing_if = "Option::is_none")]
    pub assembly: Option<[u8; 3]>,
    #[serde(default = "default_part_color", skip_serializing_if = "Option::is_none")]
    pub part: Option<[u8; 3]>,
}

fn default_main_assembly_color() -> Option<[u8; 3]> {
    Some([220, 145, 45])
}

fn default_assembly_color() -> Option<[u8; 3]> {
    Some([65, 145, 225])
}

fn default_part_color() -> Option<[u8; 3]> {
    Some([75, 175, 110])
}

impl Default for NumberingColors {
    fn default() -> Self {
        Self { main_assembly: default_main_assembly_color(), assembly: default_assembly_color(), part: default_part_color() }
    }
}

impl NumberingColors {
    pub fn color_for(&self, kind: DesignationKind) -> Option<[u8; 3]> {
        match kind {
            DesignationKind::MainAssembly => self.main_assembly,
            DesignationKind::Assembly => self.assembly,
            DesignationKind::Part => self.part,
            DesignationKind::Unrecognized => None,
        }
    }
}

/// Project/enterprise configuration for drawing and assembly numbering.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NumberingConfig {
    #[serde(default)]
    pub mode: NumberingMode,
    /// Optional default product type prefix (e.g. `"КЭВ-П3112W"`). When non-empty it is used as a
    /// hint/default; parsing accepts any product type prefix matching the separator + decimal template.
    #[serde(default)]
    pub product_type: String,
    /// Separator between product type and decimal code (default `"."`).
    #[serde(default = "default_separator")]
    pub separator: String,
    /// Digit-group template for the decimal part (default `"00.000"`, e.g. `"00.00.000"`).
    #[serde(default = "default_decimal_template")]
    pub decimal_template: String,
    /// Separator before a variant suffix (default `"-"`, e.g. `"-01"`).
    #[serde(default = "default_variant_separator")]
    pub variant_separator: String,
    /// Decimal code representing the root/main assembly (default `"00.000"`).
    #[serde(default = "default_main_assembly_code")]
    pub main_assembly_code: String,
    /// When `true`, codes ending with `'0'` (other than `main_assembly_code`) classify as `Assembly`,
    /// and `'1'..='9'` classify as `Part`.
    #[serde(default = "default_true")]
    pub assembly_ends_with_zero: bool,
    /// Optional enterprise prefix for `ThroughFactory` mode.
    #[serde(default)]
    pub factory_prefix: String,
    /// Minimum digit count for `ThroughFactory` sequential numbers (default `6`).
    #[serde(default = "default_factory_digits")]
    pub factory_digits: usize,
    /// Suffix marking an assembly in `ThroughFactory` mode (default `"СБ"`).
    #[serde(default = "default_assembly_suffix")]
    pub assembly_suffix: String,
    /// Row colors for each classified designation kind in the linked-properties editor.
    #[serde(default)]
    pub colors: NumberingColors,
}

fn default_separator() -> String {
    ".".into()
}

fn default_decimal_template() -> String {
    "00.000".into()
}

fn default_variant_separator() -> String {
    "-".into()
}

fn default_main_assembly_code() -> String {
    "00.000".into()
}

fn default_true() -> bool {
    true
}

fn default_factory_digits() -> usize {
    6
}

fn default_assembly_suffix() -> String {
    "СБ".into()
}

impl Default for NumberingConfig {
    fn default() -> Self {
        Self {
            mode: NumberingMode::DecimalByProduct,
            product_type: String::new(),
            separator: default_separator(),
            decimal_template: default_decimal_template(),
            variant_separator: default_variant_separator(),
            main_assembly_code: default_main_assembly_code(),
            assembly_ends_with_zero: true,
            factory_prefix: String::new(),
            factory_digits: default_factory_digits(),
            assembly_suffix: default_assembly_suffix(),
            colors: NumberingColors::default(),
        }
    }
}

/// Result of parsing and classifying a designation string.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedDesignation {
    pub kind: DesignationKind,
    pub product_type: Option<String>,
    pub decimal_body: Option<String>,
    pub variant: Option<String>,
    pub matches_template: bool,
}

/// Parses and classifies `designation` according to `cfg`.
pub fn classify_designation(designation: &str, cfg: &NumberingConfig) -> ParsedDesignation {
    let raw = designation.trim();
    if raw.is_empty() {
        return ParsedDesignation::default();
    }
    match cfg.mode {
        NumberingMode::DecimalByProduct => classify_decimal(raw, cfg),
        NumberingMode::ThroughFactory => classify_through_factory(raw, cfg),
    }
}

fn classify_decimal(raw: &str, cfg: &NumberingConfig) -> ParsedDesignation {
    // Strip optional assembly document code suffix like " СБ" / "СБ" while remembering it.
    let (without_doc_suffix, has_sb_suffix) = strip_sb_suffix(raw, &cfg.assembly_suffix);
    let (base, variant) = strip_variant_suffix(without_doc_suffix, &cfg.variant_separator);

    let tpl = cfg.decimal_template.trim();
    let tpl_len = tpl.len();
    if !tpl.is_empty() && base.len() >= tpl_len {
        let split_at = base.len() - tpl_len;
        if base.is_char_boundary(split_at) {
            let tail = &base[split_at..];
            if matches_digit_template(tail, tpl) {
                let prefix_part = &base[..split_at];
                let product_type = if prefix_part.is_empty() {
                    None
                } else if !cfg.separator.is_empty() && prefix_part.ends_with(&cfg.separator) {
                    let pt = &prefix_part[..prefix_part.len() - cfg.separator.len()];
                    (!pt.is_empty()).then(|| pt.to_string())
                } else if cfg.separator.is_empty() {
                    Some(prefix_part.to_string())
                } else {
                    None
                };

                // Accept either bare decimal (`00.006`) or `<product_type><sep><decimal>` (`КЭВ-П3112W.00.006`).
                if prefix_part.is_empty() || product_type.is_some() {
                    let kind = classify_decimal_body(tail, has_sb_suffix, cfg);
                    return ParsedDesignation { kind, product_type, decimal_body: Some(tail.to_string()), variant, matches_template: true };
                }
            }
        }
    }

    // Fallback: if the designation ends with digits (e.g. shorter decimal), still classify by last digit
    // when `assembly_ends_with_zero` is active, but mark `matches_template = false`.
    if let Some(last_digit) = base.chars().rev().find(|c| c.is_ascii_digit()) {
        let kind =
            if has_sb_suffix || (cfg.assembly_ends_with_zero && last_digit == '0') { DesignationKind::Assembly } else { DesignationKind::Part };
        return ParsedDesignation { kind, product_type: None, decimal_body: Some(base.to_string()), variant, matches_template: false };
    }

    ParsedDesignation::default()
}

fn classify_decimal_body(body: &str, has_sb_suffix: bool, cfg: &NumberingConfig) -> DesignationKind {
    let main_code = cfg.main_assembly_code.trim();
    if !main_code.is_empty() && body == main_code {
        return DesignationKind::MainAssembly;
    }
    if has_sb_suffix {
        return DesignationKind::Assembly;
    }
    if let Some(last_digit) = body.chars().rev().find(|c| c.is_ascii_digit()) {
        if cfg.assembly_ends_with_zero && last_digit == '0' {
            return DesignationKind::Assembly;
        }
        return DesignationKind::Part;
    }
    DesignationKind::Unrecognized
}

fn classify_through_factory(raw: &str, cfg: &NumberingConfig) -> ParsedDesignation {
    let (without_sb, has_sb) = strip_sb_suffix(raw, &cfg.assembly_suffix);
    let (base, variant) = strip_variant_suffix(without_sb, &cfg.variant_separator);

    let prefix = cfg.factory_prefix.trim();
    let (product_type, rest) = if !prefix.is_empty()
        && let Some(stripped) = base.strip_prefix(prefix)
    {
        (Some(prefix.to_string()), stripped)
    } else {
        (None, base)
    };

    let digits_count = rest.chars().filter(|c| c.is_ascii_digit()).count();
    let matches_template = digits_count >= cfg.factory_digits.max(1) && (prefix.is_empty() || product_type.is_some());

    let kind = if has_sb {
        DesignationKind::Assembly
    } else if let Some(last_digit) = rest.chars().rev().find(|c| c.is_ascii_digit()) {
        if cfg.assembly_ends_with_zero && last_digit == '0' { DesignationKind::Assembly } else { DesignationKind::Part }
    } else {
        DesignationKind::Unrecognized
    };

    ParsedDesignation { kind, product_type, decimal_body: Some(rest.to_string()), variant, matches_template }
}

fn strip_sb_suffix<'a>(s: &'a str, suffix: &str) -> (&'a str, bool) {
    let suf = suffix.trim();
    if suf.is_empty() {
        return (s, false);
    }
    if let Some(before) = s.strip_suffix(suf) { (before.trim_end(), true) } else { (s, false) }
}

fn strip_variant_suffix<'a>(s: &'a str, var_sep: &str) -> (&'a str, Option<String>) {
    if var_sep.is_empty() {
        return (s, None);
    }
    if let Some(pos) = s.rfind(var_sep) {
        let after = &s[pos + var_sep.len()..];
        if !after.is_empty() && after.len() <= 3 && after.chars().all(|c| c.is_ascii_digit()) {
            return (&s[..pos], Some(after.to_string()));
        }
    }
    (s, None)
}

fn matches_digit_template(candidate: &str, template: &str) -> bool {
    if candidate.len() != template.len() {
        return false;
    }
    candidate.chars().zip(template.chars()).all(
        |(c, t)| {
            if t.is_ascii_digit() || t == '#' || t == 'X' || t == 'x' { c.is_ascii_digit() } else { c == t }
        },
    )
}

/// Loads [`NumberingConfig`] from `<project>/mcadr-project.json` under `"numbering"`,
/// falling back to [`NumberingConfig::default()`].
pub fn load_numbering_config(project: Option<&Path>) -> NumberingConfig {
    let Some(project) = project else { return NumberingConfig::default() };
    let path = project.join(workspace::PROJECT_FILE);
    let Ok(text) = fs::read_to_string(&path) else { return NumberingConfig::default() };
    let Ok(Value::Object(root)) = serde_json::from_str::<Value>(&text) else { return NumberingConfig::default() };
    root.get("numbering").and_then(|v| serde_json::from_value::<NumberingConfig>(v.clone()).ok()).unwrap_or_default()
}

/// Atomically saves [`NumberingConfig`] into `<project>/mcadr-project.json` under `"numbering"`,
/// preserving all other project fields.
pub fn save_numbering_config(project: &Path, cfg: &NumberingConfig) -> Result<(), String> {
    let path = project.join(workspace::PROJECT_FILE);
    let mut root: Map<String, Value> = if path.is_file() {
        let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?
    } else {
        Map::new()
    };
    root.insert("numbering".into(), serde_json::to_value(cfg).map_err(|e| e.to_string())?);
    let mut bytes = serde_json::to_vec_pretty(&Value::Object(root)).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    super::document::write_file_atomic(&path, &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_by_product_classifies_main_assembly_subassembly_part_and_variant() {
        let cfg = NumberingConfig { product_type: "КЭВ-П3112W".into(), ..Default::default() };

        let main = classify_designation("КЭВ-П3112W.00.000", &cfg);
        assert_eq!(main.kind, DesignationKind::MainAssembly);
        assert_eq!(main.product_type.as_deref(), Some("КЭВ-П3112W"));
        assert_eq!(main.decimal_body.as_deref(), Some("00.000"));
        assert!(main.matches_template);

        let sub = classify_designation("КЭВ-П3112W.01.010", &cfg);
        assert_eq!(sub.kind, DesignationKind::Assembly);
        assert_eq!(sub.decimal_body.as_deref(), Some("01.010"));
        assert!(sub.matches_template);

        let part = classify_designation("КЭВ-П3112W.00.006", &cfg);
        assert_eq!(part.kind, DesignationKind::Part);
        assert_eq!(part.product_type.as_deref(), Some("КЭВ-П3112W"));
        assert_eq!(part.decimal_body.as_deref(), Some("00.006"));
        assert_eq!(part.variant, None);
        assert!(part.matches_template);

        let variant = classify_designation("КЭВ-П3112W.00.006-01", &cfg);
        assert_eq!(variant.kind, DesignationKind::Part);
        assert_eq!(variant.decimal_body.as_deref(), Some("00.006"));
        assert_eq!(variant.variant.as_deref(), Some("01"));
        assert!(variant.matches_template);
    }

    #[test]
    fn through_factory_classifies_sb_and_sequential_parts() {
        let cfg = NumberingConfig {
            mode: NumberingMode::ThroughFactory,
            factory_prefix: "АБВГ.".into(),
            factory_digits: 6,
            assembly_suffix: "СБ".into(),
            assembly_ends_with_zero: false,
            ..Default::default()
        };

        let asm = classify_designation("АБВГ.000120СБ", &cfg);
        assert_eq!(asm.kind, DesignationKind::Assembly);
        assert!(asm.matches_template);

        let part = classify_designation("АБВГ.000120", &cfg);
        assert_eq!(part.kind, DesignationKind::Part);
        assert!(part.matches_template);
    }

    #[test]
    fn numbering_config_round_trips_in_project_file() {
        let dir = std::env::temp_dir().join(format!("mcadr_numbering_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("mcadr-project.json"), r#"{"properties":{"org":"ООО"}}"#).unwrap();

        let cfg = NumberingConfig {
            mode: NumberingMode::DecimalByProduct,
            product_type: "КЭВ-П3112W".into(),
            decimal_template: "00.000".into(),
            ..Default::default()
        };
        save_numbering_config(&dir, &cfg).unwrap();
        let loaded = load_numbering_config(Some(&dir));
        assert_eq!(loaded, cfg);

        // Other project fields preserved.
        let props = super::super::project_properties(Some(&dir)).unwrap();
        assert_eq!(props.get("org").map(String::as_str), Some("ООО"));
        let _ = fs::remove_dir_all(&dir);
    }
}
