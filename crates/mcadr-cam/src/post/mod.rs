//! Machine postprocessors translating a `ValidatedProgram` into dialect-specific output.

pub mod amada;

use crate::error::CamError;
use crate::profile::{MachineDialect, MachineProfile};
use crate::validate::ValidatedProgram;

/// Emits machine code for `sheet_index` of a validated program using `profile.dialect`.
pub fn emit_sheet(validated: &ValidatedProgram, sheet_index: usize, profile: &MachineProfile) -> Result<String, CamError> {
    match profile.dialect {
        MachineDialect::AmadaNc => amada::emit_sheet(validated, sheet_index, profile),
        MachineDialect::CypCutLxd | MachineDialect::CypCutNc | MachineDialect::TechDxf => Err(CamError::Unsupported(format!(
            "dialect `{:?}` postprocessor is planned for Stage 3 (pending shop-floor format confirmation)",
            profile.dialect
        ))),
    }
}
