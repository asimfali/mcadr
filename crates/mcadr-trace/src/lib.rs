//! PDF vector path import and deterministic centerline raster tracing for sketch underlays.

mod pdf_import;
mod trace;

pub use pdf_import::{PdfCurve, PdfImportOptions, PdfPlacement, PdfVectorItem, PdfVectors, extract_pdf_vectors};
pub use trace::{
    DEFAULT_COLOR_TOL, DEFAULT_FIT_TOL_MM, DEFAULT_LUMA_THRESHOLD, DEFAULT_WIDTH_PX, DEFAULT_WIDTH_TOL_PCT, RasterRgba, StrokeField, StrokeSample,
    TracePlacement, TraceRegion, TraceResult, TraceSettings, TracedCurve, layer_trace_metadata_key, trace_raster, trace_stroke_field,
};
