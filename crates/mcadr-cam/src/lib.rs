//! Deterministic CAM kernel for MCADR: CAM IR, declarative machine profiles, nesting-to-CAM
//! planner, incremental safe common cutting, rapid routing, safety validation barrier
//! (`validate_toolpath`), Dry Run simulator and machine postprocessors.

mod common_cut;
pub mod dry_run;
pub mod error;
pub mod ir;
pub mod plan;
pub mod post;
pub mod profile;
mod rapids;
pub mod validate;

pub use dry_run::{DryRunArc, DryRunStats, DryRunStep, DryRunStepKind, DryRunTrace, simulate_sheet};
pub use error::CamError;
pub use ir::{
    BBox2, CamProgram, CamSheet, ContourClass, CutGeometry, CutOp, CutSegment, KerfSide, Lead, LeadKind, MicroJoint, PartBlock, RapidKind, RapidMove,
    compute_program_hash,
};
pub use plan::{PlanInput, plan_program};
pub use post::emit_sheet;
pub use profile::{
    ArcFormat, ClampZone, CommonCutRules, EdgeMargins, KerfMode, LeadRule, MachineCapabilities, MachineDialect, MachineProfile, MaterialTech,
    MicroJointMode, TipUpRules, WorkArea,
};
pub use validate::{ValidatedProgram, ValidationIssue, ValidationReport, ValidationSeverity, validate_toolpath};
