//! The JSON nesting profile (status/dxf-nesting.md): sheet size, gap, kerf, bridges, rotations,
//! cassette rules, fill mode, weights, multi-sheet DXF and DXF layers.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The nesting profile: a sheet to nest on and the rules of the layout.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NestProfile {
    pub sheet: SheetProfile,
    /// The gap between unrelated parts in millimetres.
    #[serde(default)]
    pub gap: f64,
    /// The cut width in millimetres.
    #[serde(default)]
    pub kerf: f64,
    #[serde(default)]
    pub bridges: BridgesProfile,
    #[serde(default)]
    pub rotation: RotationProfile,
    #[serde(default)]
    pub cassette: CassetteProfile,
    #[serde(default)]
    pub fill: FillMode,
    #[serde(default)]
    pub weights: Weights,
    #[serde(default)]
    pub dxf: DxfProfile,
}

/// The sheet to nest on, in millimetres.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SheetProfile {
    pub width: f64,
    pub height: f64,
    /// The clearance from every edge of the sheet.
    #[serde(default)]
    pub margin: f64,
}

/// Bridges joining parts across cuts, in millimetres.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct BridgesProfile {
    pub width: f64,
    pub spacing: f64,
    /// An exact number of bridges on a cut line; overrides `spacing`. `Some(0)` is an error.
    pub count: Option<u32>,
    pub corner_clearance: f64,
    pub bend_clearance: f64,
    /// Whether bridges are also placed on straight individual outer contour pieces.
    pub outer_contour: bool,
    /// Optional maximum part bounding-box side (mm) for outer-contour bridges (protects small
    /// parts from falling into the cutting table grate). `None` applies to all parts.
    pub max_outer_part_size: Option<f64>,
}

/// The rotations allowed for a part.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct RotationProfile {
    pub mode: RotationMode,
    /// The rotation step in degrees when `mode` is `step`.
    pub step_deg: f64,
    pub mirror: bool,
}

impl Default for RotationProfile {
    fn default() -> Self {
        Self { mode: RotationMode::QuarterTurn, step_deg: 90.0, mirror: false }
    }
}

/// Which rotations of a part the nesting may use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RotationMode {
    /// Only the part's own orientation.
    Fixed,
    /// 0° and 180°.
    HalfTurn,
    /// Multiples of 90°.
    #[default]
    QuarterTurn,
    /// Multiples of `step_deg`.
    Step,
}

/// Rules for cassettes of identical parts bent together.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct CassetteProfile {
    pub enabled: bool,
    pub max_count: Option<u32>,
    pub max_bend_length: Option<f64>,
    pub break_panel: Option<usize>,
    /// Break every panel between bend lines instead of a single panel.
    pub break_all_panels: bool,
}

/// What the nesting fills: an exact set, kits of the product, or the sheet area.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum FillMode {
    #[default]
    Exact,
    Kits {
        count: u32,
    },
    Fill,
}

/// The weights of the nesting objective.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Weights {
    pub cut_length: f64,
    pub sheet_area: f64,
    pub insertions: f64,
}

impl Default for Weights {
    fn default() -> Self {
        Self { cut_length: 1.0, sheet_area: 1.0, insertions: 0.0 }
    }
}

/// How the DXF output lays out several sheets.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct DxfProfile {
    pub multi_sheet: MultiSheet,
    pub layers: DxfLayers,
    /// The marker text height in millimetres.
    pub marker_height: f64,
}

impl Default for DxfProfile {
    fn default() -> Self {
        Self { multi_sheet: MultiSheet::Separate, layers: DxfLayers::default(), marker_height: 3.0 }
    }
}

/// Whether each sheet goes to its own DXF or all of them to one file in a grid.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum MultiSheet {
    #[default]
    Separate,
    Single {
        step_x: f64,
        step_y: f64,
        #[serde(default)]
        columns: Option<u32>,
    },
}

/// The DXF layer names of each kind of geometry.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct DxfLayers {
    pub cut: String,
    pub common_cut: String,
    pub inner: String,
    pub bend: String,
    pub sheet: String,
    pub marker: String,
}

impl Default for DxfLayers {
    fn default() -> Self {
        Self {
            cut: "0".into(),
            common_cut: "COMMON".into(),
            inner: "INNER".into(),
            bend: "BEND".into(),
            sheet: "SHEET".into(),
            marker: "TEXT".into(),
        }
    }
}

impl NestProfile {
    /// Checks every number and layer name of the profile.
    pub fn validate(&self) -> Result<(), String> {
        check_positive(self.sheet.width, "sheet.width")?;
        check_positive(self.sheet.height, "sheet.height")?;
        check_non_negative(self.sheet.margin, "sheet.margin")?;
        if self.sheet.margin * 2.0 >= self.sheet.width {
            return Err("`sheet.margin` must leave a positive width (2 * margin < sheet.width)".into());
        }
        if self.sheet.margin * 2.0 >= self.sheet.height {
            return Err("`sheet.margin` must leave a positive height (2 * margin < sheet.height)".into());
        }
        check_non_negative(self.gap, "gap")?;
        check_non_negative(self.kerf, "kerf")?;
        self.bridges.validate()?;
        self.rotation.validate()?;
        self.cassette.validate()?;
        self.fill.validate()?;
        self.weights.validate()?;
        self.dxf.validate()
    }
}

impl BridgesProfile {
    pub(crate) fn validate(&self) -> Result<(), String> {
        check_non_negative(self.width, "bridges.width")?;
        check_non_negative(self.spacing, "bridges.spacing")?;
        check_non_negative(self.corner_clearance, "bridges.corner_clearance")?;
        check_non_negative(self.bend_clearance, "bridges.bend_clearance")?;
        if self.count == Some(0) {
            return Err("`bridges.count` must be greater than 0".into());
        }
        if self.width > 0.0 && self.count.is_none() && self.spacing <= 0.0 {
            return Err("`bridges.spacing` must be greater than 0 when `bridges.width` is positive".into());
        }
        if let Some(limit) = self.max_outer_part_size {
            check_positive(limit, "bridges.max_outer_part_size")?;
        }
        Ok(())
    }
}

impl RotationProfile {
    fn validate(&self) -> Result<(), String> {
        check_positive(self.step_deg, "rotation.step_deg")?;
        if self.step_deg > 360.0 {
            return Err("`rotation.step_deg` must be at most 360".into());
        }
        Ok(())
    }
}

impl CassetteProfile {
    fn validate(&self) -> Result<(), String> {
        if self.max_count == Some(0) {
            return Err("`cassette.max_count` must be greater than 0".into());
        }
        if let Some(length) = self.max_bend_length {
            check_positive(length, "cassette.max_bend_length")?;
        }
        if self.break_all_panels && self.break_panel.is_some() {
            return Err("`cassette.break_panel` cannot be set when `cassette.break_all_panels` is true".into());
        }
        Ok(())
    }
}

impl FillMode {
    fn validate(&self) -> Result<(), String> {
        if let Self::Kits { count: 0 } = self {
            return Err("`fill.count` must be greater than 0".into());
        }
        Ok(())
    }
}

impl Weights {
    fn validate(&self) -> Result<(), String> {
        check_non_negative(self.cut_length, "weights.cut_length")?;
        check_non_negative(self.sheet_area, "weights.sheet_area")?;
        check_non_negative(self.insertions, "weights.insertions")?;
        let sum = self.cut_length + self.sheet_area + self.insertions;
        if !sum.is_finite() || sum <= 0.0 {
            return Err("`weights` must have a positive finite sum".into());
        }
        Ok(())
    }
}

impl DxfProfile {
    fn validate(&self) -> Result<(), String> {
        check_positive(self.marker_height, "dxf.marker_height")?;
        if let MultiSheet::Single { step_x, step_y, columns } = self.multi_sheet {
            check_positive(step_x, "dxf.multi_sheet.step_x")?;
            check_positive(step_y, "dxf.multi_sheet.step_y")?;
            if columns == Some(0) {
                return Err("`dxf.multi_sheet.columns` must be greater than 0".into());
            }
        }
        for (name, layer) in [
            ("cut", &self.layers.cut),
            ("common_cut", &self.layers.common_cut),
            ("inner", &self.layers.inner),
            ("bend", &self.layers.bend),
            ("sheet", &self.layers.sheet),
            ("marker", &self.layers.marker),
        ] {
            if layer.trim().is_empty() {
                return Err(format!("`dxf.layers.{name}` must not be empty"));
            }
        }
        Ok(())
    }
}

fn check_positive(value: f64, field: &str) -> Result<(), String> {
    if value.is_finite() && value > 0.0 { Ok(()) } else { Err(format!("`{field}` must be a finite number greater than 0")) }
}

fn check_non_negative(value: f64, field: &str) -> Result<(), String> {
    if value.is_finite() && value >= 0.0 { Ok(()) } else { Err(format!("`{field}` must be a finite number at least 0")) }
}
