//! Deterministic Dry Run simulator for visual verification (UI / CLI / MCP).

use std::f64::consts::TAU;

use mcadr_math::Vec2;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::CamError;
use crate::ir::{ContourClass, CutGeometry, CutSegment, RapidKind};
use crate::validate::{ValidatedProgram, ValidationIssue};

/// Kind of simulated toolpath move for Dry Run rendering and inspection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DryRunStepKind {
    Rapid,
    FrogLeap,
    LeadIn,
    CutInner,
    CutOuter,
    CutCommonLine,
    MicroJointGap,
    LeadOut,
}

/// Optional arc geometry attached to a `DryRunStep`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DryRunArc {
    pub center: Vec2,
    pub radius: f64,
    pub ccw: bool,
    pub full_circle: bool,
}

/// One visualizable step in a Dry Run simulation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DryRunStep {
    pub seq_no: u32,
    pub part_id: String,
    pub kind: DryRunStepKind,
    pub from: Vec2,
    pub to: Vec2,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arc: Option<DryRunArc>,
}

/// Summary statistics produced by Dry Run simulation.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DryRunStats {
    pub cut_length_mm: f64,
    pub rapid_length_mm: f64,
    pub pierce_count: usize,
    pub frog_leap_count: usize,
    pub common_cut_count: usize,
    pub micro_joint_count: usize,
    pub part_count: usize,
}

/// Complete Dry Run simulation trace for one sheet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DryRunTrace {
    pub sheet_index: usize,
    pub width: f64,
    pub height: f64,
    pub steps: Vec<DryRunStep>,
    pub stats: DryRunStats,
    pub issues: Vec<ValidationIssue>,
}

/// Simulates one sheet of a `ValidatedProgram` and produces a deterministic `DryRunTrace`.
pub fn simulate_sheet(validated: &ValidatedProgram, sheet_index: usize) -> Result<DryRunTrace, CamError> {
    let sheet =
        validated.program().sheets.get(sheet_index).ok_or_else(|| CamError::InvalidInput(format!("sheet index {sheet_index} out of range")))?;

    let mut steps = Vec::new();
    let mut stats = DryRunStats { part_count: sheet.blocks.len(), ..DryRunStats::default() };
    let mut rapid_iter = sheet.rapids.iter().peekable();
    let mut cursor = Vec2::new(0.0, 0.0);

    for block in &sheet.blocks {
        for op in &block.ops {
            // Consume matching rapid move if present.
            if let Some(rapid) = rapid_iter.peek()
                && rapid.to_seq_no == block.seq_no
                && libm::hypot(rapid.from.x - cursor.x, rapid.from.y - cursor.y) <= 1e-2
            {
                let kind = if rapid.kind == RapidKind::FrogLeap {
                    stats.frog_leap_count += 1;
                    DryRunStepKind::FrogLeap
                } else {
                    DryRunStepKind::Rapid
                };
                stats.rapid_length_mm += libm::hypot(rapid.to.x - rapid.from.x, rapid.to.y - rapid.from.y);
                steps.push(DryRunStep { seq_no: block.seq_no, part_id: block.part_id.clone(), kind, from: rapid.from, to: rapid.to, arc: None });
                cursor = rapid.to;
                rapid_iter.next();
            }

            let cut_kind = match op.class {
                ContourClass::CommonLine => {
                    stats.common_cut_count += 1;
                    DryRunStepKind::CutCommonLine
                }
                ContourClass::Outer => DryRunStepKind::CutOuter,
                _ => DryRunStepKind::CutInner,
            };

            stats.pierce_count += 1;
            stats.micro_joint_count += op.micro_joints.len();

            match &op.geometry {
                CutGeometry::Circle { center, radius, ccw } => {
                    let start = Vec2::new(center.x - radius, center.y);
                    if let Some(lead) = &op.lead_in {
                        steps.push(DryRunStep {
                            seq_no: block.seq_no,
                            part_id: block.part_id.clone(),
                            kind: DryRunStepKind::LeadIn,
                            from: lead.point,
                            to: start,
                            arc: None,
                        });
                    }
                    stats.cut_length_mm += TAU * radius;
                    steps.push(DryRunStep {
                        seq_no: block.seq_no,
                        part_id: block.part_id.clone(),
                        kind: cut_kind,
                        from: start,
                        to: start,
                        arc: Some(DryRunArc { center: *center, radius: *radius, ccw: *ccw, full_circle: true }),
                    });
                    cursor = *center;
                }
                CutGeometry::Path { segments, .. } => {
                    if let Some(first) = segments.first() {
                        let start = first.from();
                        if let Some(lead) = &op.lead_in {
                            let len = libm::hypot(start.x - lead.point.x, start.y - lead.point.y);
                            if len > 1e-4 {
                                stats.cut_length_mm += len;
                                steps.push(DryRunStep {
                                    seq_no: block.seq_no,
                                    part_id: block.part_id.clone(),
                                    kind: DryRunStepKind::LeadIn,
                                    from: lead.point,
                                    to: start,
                                    arc: None,
                                });
                            }
                        }
                    }
                    for seg in segments {
                        stats.cut_length_mm += seg.length();
                        let (from, to, arc) = match *seg {
                            CutSegment::Line { from, to } => (from, to, None),
                            CutSegment::Arc { from, to, center, radius, ccw } => {
                                (from, to, Some(DryRunArc { center, radius, ccw, full_circle: false }))
                            }
                        };
                        steps.push(DryRunStep { seq_no: block.seq_no, part_id: block.part_id.clone(), kind: cut_kind, from, to, arc });
                        cursor = to;
                    }
                    for mj in &op.micro_joints {
                        steps.push(DryRunStep {
                            seq_no: block.seq_no,
                            part_id: block.part_id.clone(),
                            kind: DryRunStepKind::MicroJointGap,
                            from: mj.gap_start,
                            to: mj.gap_end,
                            arc: None,
                        });
                    }
                    if let Some(lead) = &op.lead_out {
                        let len = libm::hypot(lead.point.x - cursor.x, lead.point.y - cursor.y);
                        if len > 1e-4 {
                            stats.cut_length_mm += len;
                            steps.push(DryRunStep {
                                seq_no: block.seq_no,
                                part_id: block.part_id.clone(),
                                kind: DryRunStepKind::LeadOut,
                                from: cursor,
                                to: lead.point,
                                arc: None,
                            });
                            cursor = lead.point;
                        }
                    }
                }
            }
        }
    }

    let issues = validated.report().issues.iter().filter(|i| i.sheet_index == sheet_index).cloned().collect();
    Ok(DryRunTrace { sheet_index, width: sheet.width, height: sheet.height, steps, stats, issues })
}
