//! Mandatory safety validation barrier (`validate_toolpath`) before any postprocessor runs.

use std::fmt;

use mcadr_math::{Sign, Vec2, orient2d};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::CamError;
use crate::ir::{BBox2, CamProgram, CamSheet, ContourClass, CutGeometry, CutOp, CutSegment};
use crate::plan::include_segment_bbox;
use crate::profile::{ClampZone, MachineProfile};

const BOUNDS_TOL: f64 = 1e-4;
const ARC_RADIUS_TOL: f64 = 1e-2;
const ENDPOINT_TOUCH_TOL: f64 = 1e-4;

/// Severity of a validation finding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ValidationSeverity {
    Error,
    Warning,
}

/// A single validation error or warning with exact location in sheet coordinates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ValidationIssue {
    pub severity: ValidationSeverity,
    pub sheet_index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq_no: Option<u32>,
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<Vec2>,
}

/// Structured output of `validate_toolpath`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ValidationReport {
    pub issues: Vec<ValidationIssue>,
}

impl ValidationReport {
    pub fn has_errors(&self) -> bool {
        self.issues.iter().any(|i| i.severity == ValidationSeverity::Error)
    }

    pub fn error_count(&self) -> usize {
        self.issues.iter().filter(|i| i.severity == ValidationSeverity::Error).count()
    }

    pub fn warning_count(&self) -> usize {
        self.issues.iter().filter(|i| i.severity == ValidationSeverity::Warning).count()
    }
}

impl fmt::Display for ValidationReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} error(s), {} warning(s)", self.error_count(), self.warning_count())?;
        for issue in &self.issues {
            write!(f, "\n  [{:?}] sheet {} {}: {}", issue.severity, issue.sheet_index, issue.code, issue.message)?;
        }
        Ok(())
    }
}

/// Typestate wrapper proving a `CamProgram` has passed `validate_toolpath` with zero errors.
///
/// Postprocessors accept only `&ValidatedProgram`, making it impossible to emit unvalidated code.
#[derive(Clone, Debug, PartialEq)]
pub struct ValidatedProgram {
    program: CamProgram,
    report: ValidationReport,
}

impl ValidatedProgram {
    pub fn program(&self) -> &CamProgram {
        &self.program
    }

    pub fn report(&self) -> &ValidationReport {
        &self.report
    }

    pub fn into_program(self) -> CamProgram {
        self.program
    }
}

/// Validates a `CamProgram` against a `MachineProfile` and returns a `ValidatedProgram` on success.
pub fn validate_toolpath(program: CamProgram, profile: &MachineProfile) -> Result<ValidatedProgram, CamError> {
    profile.validate()?;
    let mut report = ValidationReport::default();

    if program.sheets.is_empty() {
        report.issues.push(ValidationIssue {
            severity: ValidationSeverity::Error,
            sheet_index: 0,
            seq_no: None,
            code: "EMPTY_PROGRAM".into(),
            message: "CAM program contains no sheets".into(),
            location: None,
        });
    }

    for sheet in &program.sheets {
        validate_sheet(sheet, profile, &mut report);
    }

    if report.has_errors() { Err(CamError::ValidationFailed(report)) } else { Ok(ValidatedProgram { program, report }) }
}

fn validate_sheet(sheet: &CamSheet, profile: &MachineProfile, report: &mut ValidationReport) {
    let min_x = profile.edge_margins.left;
    let max_x = sheet.width.min(profile.work_area.max_x) - profile.edge_margins.right;
    let min_y = profile.edge_margins.bottom;
    let max_y = sheet.height.min(profile.work_area.max_y) - profile.edge_margins.top;

    if min_x >= max_x || min_y >= max_y {
        report.issues.push(ValidationIssue {
            severity: ValidationSeverity::Error,
            sheet_index: sheet.sheet_index,
            seq_no: None,
            code: "WORK_AREA_EMPTY".into(),
            message: format!("effective work area [{min_x}..{max_x}] x [{min_y}..{max_y}] is empty"),
            location: None,
        });
        return;
    }

    // Pre-collect outer straight segments per block for cross-part lead-in gouge checks.
    let mut outer_segments: Vec<(u32, Vec<(Vec2, Vec2)>)> = Vec::with_capacity(sheet.blocks.len());
    for block in &sheet.blocks {
        let mut lines = Vec::new();
        for op in &block.ops {
            if op.class == ContourClass::Outer
                && let CutGeometry::Path { segments, .. } = &op.geometry
            {
                for seg in segments {
                    if let CutSegment::Line { from, to } = *seg {
                        lines.push((from, to));
                    }
                }
            }
        }
        outer_segments.push((block.seq_no, lines));
    }

    for block in &sheet.blocks {
        let mut seen_outer = false;
        let mut part_bbox = BBox2::empty();
        let mut has_micro_joint = false;
        for op in &block.ops {
            // 1. Topology order: inner contours must precede outer / common-line cuts.
            if matches!(op.class, ContourClass::Outer | ContourClass::CommonLine) {
                seen_outer = true;
            } else if seen_outer && op.class.is_inner() {
                report.issues.push(ValidationIssue {
                    severity: ValidationSeverity::Error,
                    sheet_index: sheet.sheet_index,
                    seq_no: Some(block.seq_no),
                    code: "TOPOLOGY_ORDER".into(),
                    message: format!("part `{}` (N{:04}): inner contour {:?} scheduled after outer contour", block.part_id, block.seq_no, op.class),
                    location: None,
                });
            }

            if !op.micro_joints.is_empty() {
                has_micro_joint = true;
            }
            crate::plan::include_op_bbox(&mut part_bbox, op);

            // 2. Geometry validity and bounding box / clamp zone checks.
            validate_op_geometry_and_bounds(
                sheet.sheet_index,
                block.seq_no,
                &block.part_id,
                op,
                (min_x, max_x, min_y, max_y),
                &profile.clamp_zones,
                report,
            );

            // 3. Lead-in gouge check against own contour and neighboring parts.
            validate_lead_gouge(sheet.sheet_index, block.seq_no, &block.part_id, op, &outer_segments, report);
        }

        // 4. Tip-up warning for small parts in the danger range without micro-joints.
        if part_bbox.is_valid() && !has_micro_joint {
            let minor = part_bbox.width().min(part_bbox.height());
            if minor >= profile.tip_up.min_part_size_mm && minor <= profile.tip_up.max_part_size_mm {
                report.issues.push(ValidationIssue {
                    severity: ValidationSeverity::Warning,
                    sheet_index: sheet.sheet_index,
                    seq_no: Some(block.seq_no),
                    code: "TIP_UP_RISK".into(),
                    message: format!(
                        "part `{}` (N{:04}): minor dimension {minor:.1} mm is in tip-up danger range [{:.1}..{:.1}] mm without micro-joint",
                        block.part_id, block.seq_no, profile.tip_up.min_part_size_mm, profile.tip_up.max_part_size_mm
                    ),
                    location: Some(Vec2::new(0.5 * (part_bbox.min.x + part_bbox.max.x), 0.5 * (part_bbox.min.y + part_bbox.max.y))),
                });
            }
        }
    }

    // 5. Informative warning for frog-leap rapids crossing already-cut contours.
    for rapid in &sheet.rapids {
        if rapid.crosses_cut_contour {
            report.issues.push(ValidationIssue {
                severity: ValidationSeverity::Warning,
                sheet_index: sheet.sheet_index,
                seq_no: Some(rapid.to_seq_no),
                code: "RAPID_FROG_LEAP".into(),
                message: format!("rapid to N{:04} crosses an already-cut contour; high head lift (frog-leap) required", rapid.to_seq_no),
                location: Some(rapid.to),
            });
        }
    }
}

fn validate_op_geometry_and_bounds(
    sheet_index: usize,
    seq_no: u32,
    part_id: &str,
    op: &CutOp,
    bounds: (f64, f64, f64, f64),
    clamps: &[ClampZone],
    report: &mut ValidationReport,
) {
    let (min_x, max_x, min_y, max_y) = bounds;
    let mut op_bbox = BBox2::empty();

    match &op.geometry {
        CutGeometry::Circle { center, radius, .. } => {
            if !center.x.is_finite() || !center.y.is_finite() || !radius.is_finite() || *radius <= 0.0 {
                report.issues.push(ValidationIssue {
                    severity: ValidationSeverity::Error,
                    sheet_index,
                    seq_no: Some(seq_no),
                    code: "GEOMETRY_INVALID".into(),
                    message: format!("part `{part_id}` (N{seq_no:04}): invalid circle geometry"),
                    location: Some(*center),
                });
                return;
            }
            op_bbox.include_point(Vec2::new(center.x - radius, center.y - radius));
            op_bbox.include_point(Vec2::new(center.x + radius, center.y + radius));
        }
        CutGeometry::Path { segments, .. } => {
            if segments.is_empty() {
                report.issues.push(ValidationIssue {
                    severity: ValidationSeverity::Error,
                    sheet_index,
                    seq_no: Some(seq_no),
                    code: "GEOMETRY_EMPTY".into(),
                    message: format!("part `{part_id}` (N{seq_no:04}): empty path"),
                    location: None,
                });
                return;
            }
            for seg in segments {
                match *seg {
                    CutSegment::Line { from, to } => {
                        if !from.x.is_finite() || !from.y.is_finite() || !to.x.is_finite() || !to.y.is_finite() {
                            report.issues.push(ValidationIssue {
                                severity: ValidationSeverity::Error,
                                sheet_index,
                                seq_no: Some(seq_no),
                                code: "GEOMETRY_INVALID".into(),
                                message: format!("part `{part_id}` (N{seq_no:04}): non-finite line coordinates"),
                                location: None,
                            });
                            return;
                        }
                    }
                    CutSegment::Arc { from, to, center, radius, .. } => {
                        let r0 = libm::hypot(from.x - center.x, from.y - center.y);
                        let r1 = libm::hypot(to.x - center.x, to.y - center.y);
                        if !radius.is_finite() || radius <= 0.0 || (r0 - radius).abs() > ARC_RADIUS_TOL || (r1 - radius).abs() > ARC_RADIUS_TOL {
                            report.issues.push(ValidationIssue {
                                severity: ValidationSeverity::Error,
                                sheet_index,
                                seq_no: Some(seq_no),
                                code: "ARC_INVALID".into(),
                                message: format!("part `{part_id}` (N{seq_no:04}): inconsistent arc radius {radius:.3} (r0={r0:.3}, r1={r1:.3})"),
                                location: Some(center),
                            });
                            return;
                        }
                    }
                }
                include_segment_bbox(&mut op_bbox, seg);
            }
        }
    }

    if let Some(lead) = &op.lead_in {
        op_bbox.include_point(lead.point);
    }
    if let Some(lead) = &op.lead_out {
        op_bbox.include_point(lead.point);
    }

    if op_bbox.min.x < min_x - BOUNDS_TOL
        || op_bbox.max.x > max_x + BOUNDS_TOL
        || op_bbox.min.y < min_y - BOUNDS_TOL
        || op_bbox.max.y > max_y + BOUNDS_TOL
    {
        report.issues.push(ValidationIssue {
            severity: ValidationSeverity::Error,
            sheet_index,
            seq_no: Some(seq_no),
            code: "WORK_AREA_BOUNDS".into(),
            message: format!(
                "part `{part_id}` (N{seq_no:04}): toolpath bbox [{:.2}..{:.2}] x [{:.2}..{:.2}] exceeds safe area [{min_x:.2}..{max_x:.2}] x [{min_y:.2}..{max_y:.2}]",
                op_bbox.min.x, op_bbox.max.x, op_bbox.min.y, op_bbox.max.y
            ),
            location: Some(op_bbox.min),
        });
    }

    for clamp in clamps {
        if op_bbox.max.x >= clamp.x_min - BOUNDS_TOL
            && op_bbox.min.x <= clamp.x_max + BOUNDS_TOL
            && op_bbox.max.y >= clamp.y_min - BOUNDS_TOL
            && op_bbox.min.y <= clamp.y_max + BOUNDS_TOL
        {
            report.issues.push(ValidationIssue {
                severity: ValidationSeverity::Error,
                sheet_index,
                seq_no: Some(seq_no),
                code: "CLAMP_ZONE_COLLISION".into(),
                message: format!("part `{part_id}` (N{seq_no:04}): toolpath intersects clamp zone `{}`", clamp.name),
                location: Some(Vec2::new(0.5 * (clamp.x_min + clamp.x_max), 0.5 * (clamp.y_min + clamp.y_max))),
            });
        }
    }
}

fn validate_lead_gouge(
    sheet_index: usize,
    seq_no: u32,
    part_id: &str,
    op: &CutOp,
    outer_segments: &[(u32, Vec<(Vec2, Vec2)>)],
    report: &mut ValidationReport,
) {
    let Some(lead) = &op.lead_in else {
        return;
    };
    let CutGeometry::Path { segments, .. } = &op.geometry else {
        return;
    };
    let Some(first) = segments.first() else {
        return;
    };
    let p0 = lead.point;
    let p1 = first.from();

    // Check against own contour segments (excluding the two segments meeting at p1).
    for (idx, seg) in segments.iter().enumerate() {
        let CutSegment::Line { from, to } = *seg else {
            continue;
        };
        if idx == 0 || idx + 1 == segments.len() {
            continue;
        }
        if segments_properly_intersect(p0, p1, from, to) {
            report.issues.push(ValidationIssue {
                severity: ValidationSeverity::Error,
                sheet_index,
                seq_no: Some(seq_no),
                code: "LEAD_GOUGE_SELF".into(),
                message: format!("part `{part_id}` (N{seq_no:04}): lead-in intersects own contour"),
                location: Some(p0),
            });
            return;
        }
    }

    // Check against other parts' outer contours.
    for (other_seq, lines) in outer_segments {
        if *other_seq == seq_no {
            continue;
        }
        for &(a, b) in lines {
            if segments_properly_intersect(p0, p1, a, b) {
                report.issues.push(ValidationIssue {
                    severity: ValidationSeverity::Error,
                    sheet_index,
                    seq_no: Some(seq_no),
                    code: "LEAD_GOUGE_NEIGHBOR".into(),
                    message: format!("part `{part_id}` (N{seq_no:04}): lead-in gouges neighboring part N{other_seq:04}"),
                    location: Some(p0),
                });
                return;
            }
        }
    }
}

/// Exact segment-segment intersection test using `mcadr_math::orient2d`.
fn segments_properly_intersect(a: Vec2, b: Vec2, c: Vec2, d: Vec2) -> bool {
    // Skip if endpoints coincide within tolerance.
    if dist_sq(a, c) <= ENDPOINT_TOUCH_TOL * ENDPOINT_TOUCH_TOL
        || dist_sq(a, d) <= ENDPOINT_TOUCH_TOL * ENDPOINT_TOUCH_TOL
        || dist_sq(b, c) <= ENDPOINT_TOUCH_TOL * ENDPOINT_TOUCH_TOL
        || dist_sq(b, d) <= ENDPOINT_TOUCH_TOL * ENDPOINT_TOUCH_TOL
    {
        return false;
    }
    let o1 = orient2d(a, b, c);
    let o2 = orient2d(a, b, d);
    let o3 = orient2d(c, d, a);
    let o4 = orient2d(c, d, b);
    (o1 != Sign::Zero && o2 != Sign::Zero && o1 != o2) && (o3 != Sign::Zero && o4 != Sign::Zero && o3 != o4)
}

fn dist_sq(a: Vec2, b: Vec2) -> f64 {
    let dx = a.x - b.x;
    let dy = a.y - b.y;
    dx * dx + dy * dy
}
