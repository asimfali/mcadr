#![forbid(unsafe_code)]
//! Drawings of the MCADR kernel (D378): fonts, deterministic text metrics in millimetres,
//! sheets, title blocks and vector PDF export.

pub mod dimension;
pub mod font;
pub mod hatch;
pub mod pdf;
pub mod rich_text;
pub mod sheet;
pub mod standard_files;

pub use hatch::{HatchRegion, hatch_regions, nominal_text_masks, text_masks};
pub use mcadr_math::symmetry;
pub use sheet::{FormatViewAnchors, PartBreakSettings, PartBreakStyle, SmartViewInsideMode, SmartViewSettings};
