//! Declarative machine profiles (`library/cam/machines/*.json`).

use std::collections::BTreeMap;
use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::CamError;
use crate::ir::{ContourClass, LeadKind};

/// Output dialect produced for a machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MachineDialect {
    /// Amada AMNC / Fanuc-like ISO G-code (`.NC`).
    AmadaNc,
    /// Friendess CypCut / HypCut XML document (`.lxd`).
    CypCutLxd,
    /// Friendess CypCut / FSCUT direct G-code (`.nc`).
    CypCutNc,
    /// Layered technological DXF fallback.
    TechDxf,
}

/// Arc encoding format in G-code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ArcFormat {
    /// `G02/G03 X.. Y.. R..` (Amada LCG3015AJ).
    Radius,
    /// `G02/G03 X.. Y.. I.. J..`.
    Ij,
}

/// How kerf width compensation is applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum KerfMode {
    /// Controller hardware compensation (`G41`/`G42`/`G40`).
    Hardware,
    /// Pre-offset contour in software.
    Software,
}

/// How micro-joints are represented in output.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MicroJointMode {
    /// Split contour with beam off/on and re-lead-in (Amada `.NC`).
    ContourSplit,
    /// Native tag attached to contour (CypCut `<MicroConnect>`).
    NativeTag,
}

/// Physical working area and sheet origin setup.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WorkArea {
    /// Maximum X travel in millimetres (e.g. 3070.0 on Amada LCG3015AJ).
    pub max_x: f64,
    /// Maximum Y travel in millimetres (e.g. 1550.0 on Amada LCG3015AJ).
    pub max_y: f64,
    /// Optional `G92 X.. Y..` sheet coordinate reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub g92_x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub g92_y: Option<f64>,
}

/// Minimum margins from the sheet edges in millimetres.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EdgeMargins {
    pub left: f64,
    pub right: f64,
    pub bottom: f64,
    pub top: f64,
}

/// A forbidden zone on the machine bed (clamps, workholders, dead zones).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ClampZone {
    #[serde(default)]
    pub name: String,
    pub x_min: f64,
    pub x_max: f64,
    pub y_min: f64,
    pub y_max: f64,
    /// Optional nominal clamp X position emitted in Amada `(CL/ ...)` header.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_x: Option<f64>,
}

/// Machine controller capabilities.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MachineCapabilities {
    /// Emit Amada `G112 X.. Y.. I.. Q.. K..` for circular internal holes.
    #[serde(default)]
    pub use_circle_macro_g112: bool,
    pub arc_format: ArcFormat,
    pub kerf_mode: KerfMode,
    pub micro_joint_mode: MicroJointMode,
    /// Whether engraving/marking is enabled on this machine.
    #[serde(default)]
    pub supports_engraving: bool,
}

/// Rules for incremental safe common-line cutting ("in 1 cut").
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct CommonCutRules {
    /// Enable incremental per-part common cutting when parts share edges at `kerf` spacing.
    pub enabled: bool,
    /// Maximum number of parts in one thermal common-cut cluster.
    pub max_cluster_size: usize,
}

impl Default for CommonCutRules {
    fn default() -> Self {
        Self { enabled: true, max_cluster_size: 12 }
    }
}

/// Rules for tip-up protection (small parts tipping on cutting table slats).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct TipUpRules {
    /// Automatically add micro-joints to parts in the tip-up danger range.
    pub enabled: bool,
    /// Lower bound of dangerous part minor dimension (mm).
    pub min_part_size_mm: f64,
    /// Upper bound of dangerous part minor dimension (mm).
    pub max_part_size_mm: f64,
    /// Optional override for auto micro-joint width (uses material default when `None`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_micro_joint_width: Option<f64>,
}

impl Default for TipUpRules {
    fn default() -> Self {
        Self { enabled: true, min_part_size_mm: 15.0, max_part_size_mm: 120.0, auto_micro_joint_width: None }
    }
}

/// Default lead-in / lead-out rule for a contour class.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LeadRule {
    pub kind: LeadKind,
    pub length: f64,
    /// Minimum allowed lead length when shortening in tight spaces (defaults to `max(0.5, 0.4 * length)`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_length: Option<f64>,
    pub angle_deg: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arc_radius: Option<f64>,
}

impl LeadRule {
    pub fn effective_min_length(&self) -> f64 {
        self.min_length.unwrap_or_else(|| (self.length * 0.4).max(0.5).min(self.length))
    }
}

/// Cutting technology parameters for one `(material, thickness)` pair.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MaterialTech {
    /// Material name matching MCADR sheet rules (case-insensitive match supported).
    pub material: String,
    /// Sheet thickness in millimetres.
    pub thickness: f64,
    /// Controller cutting condition table name (e.g. `ST37G-A1S-0.8` for `M102(...)`).
    pub controller_table: String,
    /// Optional material header code (e.g. `1.00226-0.8` for Amada `(MA/...)`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material_code: Option<String>,
    /// Nominal kerf width in millimetres.
    pub kerf_width: f64,
    /// Internal circles with diameter <= this threshold are classified as `InnerSmall`.
    pub small_hole_max_diameter: f64,
    /// Mapping from contour class to controller condition identifier (`E002`, `E003`, `1`, ...).
    pub conditions: BTreeMap<ContourClass, String>,
    pub inner_lead_in: LeadRule,
    pub outer_lead_in: LeadRule,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead_out: Option<LeadRule>,
    /// Default micro-joint gap width in millimetres.
    pub default_micro_joint_width: f64,
}

impl MaterialTech {
    /// Resolves the controller condition ID for a contour class.
    pub fn condition_for(&self, class: ContourClass) -> Result<&str, CamError> {
        if let Some(cond) = self.conditions.get(&class) {
            return Ok(cond.as_str());
        }
        // Fallback: InnerLarge -> InnerSmall if only one inner condition is defined.
        if class == ContourClass::InnerLarge
            && let Some(cond) = self.conditions.get(&ContourClass::InnerSmall)
        {
            return Ok(cond.as_str());
        }
        // Fallback: CommonLine -> Outer condition (cut on centre line with G40).
        if class == ContourClass::CommonLine
            && let Some(cond) = self.conditions.get(&ContourClass::Outer)
        {
            return Ok(cond.as_str());
        }
        Err(CamError::Profile(format!("material `{}` ({} mm): missing condition mapping for `{class:?}`", self.material, self.thickness)))
    }
}

/// Complete declarative machine profile loaded from JSON.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MachineProfile {
    pub id: String,
    pub name: String,
    /// Short machine model string emitted in headers (e.g. `LCG3015AJ-2KWT`).
    pub machine_code: String,
    pub dialect: MachineDialect,
    pub work_area: WorkArea,
    #[serde(default)]
    pub edge_margins: EdgeMargins,
    #[serde(default)]
    pub clamp_zones: Vec<ClampZone>,
    pub capabilities: MachineCapabilities,
    #[serde(default)]
    pub common_cut: CommonCutRules,
    #[serde(default)]
    pub tip_up: TipUpRules,
    pub materials: Vec<MaterialTech>,
}

impl MachineProfile {
    /// Loads and validates a `MachineProfile` from a JSON file.
    pub fn load_from_file(path: &Path) -> Result<Self, CamError> {
        let text = std::fs::read_to_string(path).map_err(|e| CamError::Io(format!("{}: {e}", path.display())))?;
        let profile: Self = serde_json::from_str(&text).map_err(|e| CamError::Profile(format!("{}: {e}", path.display())))?;
        profile.validate()?;
        Ok(profile)
    }

    /// Validates profile consistency and physical bounds.
    pub fn validate(&self) -> Result<(), CamError> {
        if self.id.trim().is_empty() {
            return Err(CamError::Profile("machine `id` must not be empty".into()));
        }
        if !self.work_area.max_x.is_finite() || self.work_area.max_x <= 0.0 || !self.work_area.max_y.is_finite() || self.work_area.max_y <= 0.0 {
            return Err(CamError::Profile(format!("machine `{}`: work_area dimensions must be finite and > 0", self.id)));
        }
        for (i, z) in self.clamp_zones.iter().enumerate() {
            if !z.x_min.is_finite() || !z.x_max.is_finite() || !z.y_min.is_finite() || !z.y_max.is_finite() || z.x_min > z.x_max || z.y_min > z.y_max
            {
                return Err(CamError::Profile(format!("machine `{}`: invalid clamp_zones[{i}] bounds", self.id)));
            }
        }
        if self.materials.is_empty() {
            return Err(CamError::Profile(format!("machine `{}`: materials table must not be empty", self.id)));
        }
        for m in &self.materials {
            if m.material.trim().is_empty() {
                return Err(CamError::Profile(format!("machine `{}`: material name must not be empty", self.id)));
            }
            if !m.thickness.is_finite() || m.thickness <= 0.0 {
                return Err(CamError::Profile(format!("machine `{}`: invalid thickness for `{}`", self.id, m.material)));
            }
            if !m.kerf_width.is_finite() || m.kerf_width < 0.0 {
                return Err(CamError::Profile(format!("machine `{}`: invalid kerf_width for `{}`", self.id, m.material)));
            }
        }
        Ok(())
    }

    /// Finds the technology entry matching `(material, thickness)`.
    pub fn find_material(&self, material: &str, thickness: f64) -> Result<&MaterialTech, CamError> {
        let needle = material.trim();
        self.materials
            .iter()
            .find(|m| m.material.eq_ignore_ascii_case(needle) && (m.thickness - thickness).abs() <= 1e-4)
            .ok_or_else(|| CamError::Profile(format!("machine `{}`: no technology entry for material `{needle}` thickness {thickness} mm", self.id)))
    }
}
