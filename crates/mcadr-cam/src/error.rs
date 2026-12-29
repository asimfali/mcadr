//! Error types for the CAM kernel.

use std::fmt;

use crate::validate::ValidationReport;

/// Errors returned by CAM planning, validation, profile loading and postprocessing.
#[derive(Clone, Debug, PartialEq)]
pub enum CamError {
    /// Invalid input parameters or empty job.
    InvalidInput(String),
    /// Degenerate or unsupported geometry (honest refusal, ARCHITECTURE principle 5).
    Degenerate(String),
    /// Unsupported feature or dialect.
    Unsupported(String),
    /// Machine profile error (missing material/thickness, invalid bounds, parse error).
    Profile(String),
    /// Toolpath failed safety validation (`validate_toolpath`).
    ValidationFailed(ValidationReport),
    /// I/O error while reading or writing files.
    Io(String),
}

impl fmt::Display for CamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(msg) => write!(f, "invalid CAM input: {msg}"),
            Self::Degenerate(msg) => write!(f, "degenerate CAM geometry: {msg}"),
            Self::Unsupported(msg) => write!(f, "unsupported CAM feature: {msg}"),
            Self::Profile(msg) => write!(f, "machine profile error: {msg}"),
            Self::ValidationFailed(report) => write!(f, "toolpath validation failed: {report}"),
            Self::Io(msg) => write!(f, "CAM I/O error: {msg}"),
        }
    }
}

impl std::error::Error for CamError {}
