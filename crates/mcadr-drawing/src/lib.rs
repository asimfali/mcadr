#![forbid(unsafe_code)]
//! Drawings of the MCADR kernel (D378): fonts, deterministic text metrics in millimetres,
//! sheets, title blocks and vector PDF export.

pub mod dimension;
pub mod font;
pub mod hatch;
pub mod leader;
pub mod pdf;
pub mod rich_text;
pub mod roughness;
pub mod sheet;
pub mod standard_files;
pub mod tolerance;

pub use hatch::{HatchRegion, hatch_regions, nominal_text_masks, text_masks};
pub use leader::{LeaderCallout, LeaderKind, LeaderLayout, LeaderShelfSide, LeaderTip};
pub use mcadr_math::symmetry;
pub use sheet::{
    FormatViewAnchors, PartBreakSettings, PartBreakStyle, RoughnessStyle, SmartViewInsideMode, SmartViewSettings, TitleCellOverride, ToleranceStyle,
    apply_title_block_overrides, layout_sheet_with_overrides, parse_title_cell_override_key, title_cell_override_key,
};
pub use tolerance::{
    AngularDeviation, AngularUnit, DimensionTolerance, FitDisplayMode, FitKind, FitPart, FitSide, FitSummary, GeneralTolerance,
    GeneralToleranceClass, GeneralToleranceForm, LimitBound, ResolvedDeviations, ToleranceBlockLayout, ToleranceTableRow, compute_fit,
    gost_6636_series, is_gost_6636_normal, layout_tolerance_block, lookup_tolerance_field, tolerance_table_template,
};
