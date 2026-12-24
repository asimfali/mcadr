//! Automatic collection of sheet metal blanks of a multi-part model for nesting
//! (status/dxf-nesting.md, stage 1), and the `nest` command (stage 5).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use mcadr_graph::Op;
use mcadr_nest::{MultiSheet, NestProfile, PartBlank};
use serde_json::{Map, Value, json};

use super::Session;

impl Session {
    /// The blanks of the sheet metal bodies of what the level worked in makes, in model order:
    /// ordinary bodies are skipped; each sheet body takes the material and thickness of its
    /// part's sheet rule and its blank from `flat_of`.
    pub fn nest_parts(&mut self) -> Result<Vec<PartBlank>, String> {
        let names = self.output_of(self.active.as_deref(), &self.graph);
        let rules = crate::library::load("rule", self.project().as_deref());
        let mut parts = Vec::new();
        for name in names {
            let ix = self.find(&name).map_err(|e| format!("body `{name}`: {e}"))?;
            let begun = *crate::levels::body_history(&self.graph, ix).last().ok_or_else(|| format!("body `{name}`: no body features"))?;
            let begun_name = self.graph.nodes()[begun as usize].name.clone();
            let op = &self.graph.nodes()[begun as usize].op;
            if !matches!(op, Op::Sheet { .. } | Op::Plate { .. } | Op::Loft { .. } | Op::Rolled { .. }) {
                continue;
            }
            let rule_name = self
                .doc
                .rule(&begun_name, self.active.as_deref())
                .ok_or_else(|| format!("body `{name}`: no sheet rule with material for nesting"))?;
            let rule = rules.get(&rule_name).ok_or_else(|| format!("body `{name}`: sheet rule `{rule_name}` is not in the library"))?;
            let element = &rule.element;
            if element["kind"].as_str() != Some("sheet") {
                return Err(format!("body `{name}`: rule `{rule_name}` is not a sheet rule"));
            }
            let material = element["material"]
                .as_str()
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .ok_or_else(|| format!("body `{name}`: rule `{rule_name}` has no material for nesting"))?
                .to_string();
            let thickness = element["thickness"].as_f64().ok_or_else(|| format!("body `{name}`: rule `{rule_name}` has no thickness for nesting"))?;
            let flat = self.flat_of(&name).map_err(|e| format!("body `{name}`: {e}"))?;
            let part = PartBlank::from_flat(name.clone(), material, thickness, &flat);
            part.validate().map_err(|e| format!("body `{name}`: {e}"))?;
            parts.push(part);
        }
        Ok(parts)
    }

    /// The `nest` command (status/dxf-nesting.md, stage 5): nests the sheet-metal bodies of the
    /// level worked in by the profile, writes DXF files under `out` and a JSON report to `report`.
    pub(super) fn nest_command(&mut self, p: &Map<String, Value>) -> Result<Value, String> {
        let sources = [p.contains_key("profile"), p.contains_key("profile_path"), p.contains_key("profile_name")].into_iter().filter(|&b| b).count();
        if sources == 0 {
            return Err("one of `profile`, `profile_path` or `profile_name` is required".into());
        }
        if sources > 1 {
            return Err("give either `profile`, `profile_path` or `profile_name`, not both".into());
        }
        let profile = if let Some(profile) = p.get("profile") {
            serde_json::from_value::<NestProfile>(profile.clone()).map_err(|e| format!("`profile`: {e}"))?
        } else if let Some(path) = p.get("profile_path") {
            let path = path.as_str().ok_or("`profile_path` must be a string")?;
            let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
            serde_json::from_str::<NestProfile>(&text).map_err(|e| format!("{path}: {e}"))?
        } else {
            let name = p.get("profile_name").and_then(Value::as_str).ok_or("`profile_name` must be a string")?;
            let settings_path = match p.get("settings_path") {
                Some(v) => Path::new(v.as_str().ok_or("`settings_path` must be a string")?).to_path_buf(),
                None => crate::workspace::settings_path().ok_or("settings file is not found")?,
            };
            load_profile_from_settings(&settings_path, name)?
        };
        let out = match p.get("out") {
            None => None,
            Some(value) => Some(value.as_str().ok_or("`out` must be a string")?),
        };
        let report_path = match p.get("report") {
            None => None,
            Some(value) => Some(value.as_str().ok_or("`report` must be a string")?),
        };

        let (parts, warnings) = match p.get("dxf_dir") {
            None => (self.nest_parts()?, Vec::new()),
            Some(value) => {
                let dir = value.as_str().ok_or("`dxf_dir` must be a string")?;
                let loaded = mcadr_nest::load_dxf_folder(Path::new(dir), "DXF", 1.0, &profile.dxf.layers.bend)?;
                (loaded.parts, loaded.warnings)
            }
        };
        if parts.is_empty() {
            return Err("no sheet-metal bodies to nest".into());
        }
        let counts = parse_counts(p.get("counts"), &parts)?;
        let groups = mcadr_nest::group_parts(&parts)?;

        let mut group_reports = Vec::with_capacity(groups.len());
        for (index, group) in groups.iter().enumerate() {
            let group_counts: Vec<u32> = group.parts.iter().map(|part| counts.get(&part.id).copied().unwrap_or(1)).collect();
            let nested = mcadr_nest::nest(&group.parts, &group_counts, &profile)?;
            let report = mcadr_nest::nest_report(&nested, &group.parts, &profile)?;
            let mut dxf_paths = Vec::new();
            if let Some(out) = out {
                let group_dir = Path::new(out).join(format!("group-{}", index + 1));
                std::fs::create_dir_all(&group_dir).map_err(|e| format!("{}: {e}", group_dir.display()))?;
                let written = match profile.dxf.multi_sheet {
                    MultiSheet::Separate => mcadr_nest::write_nest_dxf(&nested, &group.parts, &profile, &group_dir)?,
                    MultiSheet::Single { .. } => mcadr_nest::write_nest_dxf(&nested, &group.parts, &profile, &group_dir.join("layout.dxf"))?,
                };
                // The result and report are OS-independent; DXF files still use the real path.
                dxf_paths = written.into_iter().map(|path| path.display().to_string().replace('\\', "/")).collect();
            }
            group_reports.push(json!({
                "material": group.material,
                "thickness": group.thickness,
                "report": report,
                "dxf": dxf_paths,
            }));
        }
        let result = if warnings.is_empty() { json!({"groups": group_reports}) } else { json!({"groups": group_reports, "warnings": warnings}) };
        if let Some(report_path) = report_path {
            let path = Path::new(report_path);
            let text = serde_json::to_string_pretty(&result).map_err(|e| e.to_string())? + "\n";
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        Ok(result)
    }
}

fn load_profile_from_settings(path: &Path, name: &str) -> Result<NestProfile, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let json: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let nesting = json.get("nesting").and_then(Value::as_object).ok_or_else(|| format!("{}: no `nesting` section", path.display()))?;
    let profiles = nesting.get("profiles").and_then(Value::as_object).ok_or_else(|| format!("{}: no `nesting.profiles` object", path.display()))?;
    let key = if name.trim().is_empty() {
        nesting.get("active").and_then(Value::as_str).ok_or_else(|| format!("{}: no active nesting profile", path.display()))?
    } else {
        name.trim()
    };
    let raw = profiles.get(key).ok_or_else(|| format!("unknown nesting profile `{key}` in `{}`", path.display()))?;
    serde_json::from_value::<NestProfile>(raw.clone()).map_err(|e| format!("`nesting.profiles.{key}`: {e}"))
}

fn parse_counts(value: Option<&Value>, parts: &[PartBlank]) -> Result<BTreeMap<String, u32>, String> {
    let Some(value) = value else {
        return Ok(BTreeMap::new());
    };
    let map = value.as_object().ok_or("`counts` must be an object")?;
    let known: BTreeSet<&str> = parts.iter().map(|part| part.id.as_str()).collect();
    let mut counts = BTreeMap::new();
    for (id, value) in map {
        if !known.contains(id.as_str()) {
            return Err(format!("unknown part id `{id}` in `counts`"));
        }
        let number = match value {
            Value::Number(number) => {
                if let Some(unsigned) = number.as_u64() {
                    u32::try_from(unsigned).map_err(|_| format!("`counts.{id}` is too large"))
                } else if let Some(float) = number.as_f64()
                    && float.is_finite()
                    && float >= 0.0
                    && float.fract() == 0.0
                    && float <= f64::from(u32::MAX)
                {
                    Ok(float as u32)
                } else {
                    Err(format!("`counts.{id}` must be a non-negative integer"))
                }
            }
            _ => Err(format!("`counts.{id}` must be a non-negative integer")),
        }?;
        counts.insert(id.clone(), number);
    }
    Ok(counts)
}
