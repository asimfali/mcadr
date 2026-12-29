//! Machine-independent CAM intermediate representation (CAM IR).
//!
//! All collections affecting output order use `Vec` (sorted deterministically) or `BTreeMap`.
//! Every `CamProgram` carries a canonical `blake3` content hash.

use std::collections::BTreeMap;

use mcadr_math::Vec2;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Semantic class of a cutting contour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ContourClass {
    /// Small internal hole or cutout (typically slower speed / dedicated condition such as `E002`).
    InnerSmall,
    /// Large internal cutout.
    InnerLarge,
    /// Outer perimeter of a part (typically `E003`).
    Outer,
    /// Shared straight cut between two parts (Stage 2 incremental common cut).
    CommonLine,
    /// Very small contour or micro-feature.
    Micro,
    /// Engraving / bend-line marking (reserved for future use; not active in Stage 1 cutting-only MVP).
    Mark,
    /// Pierce-only point (reserved for future use).
    PierceOnly,
}

impl ContourClass {
    /// Returns `true` if this class represents an internal cutout that must be cut before `Outer`.
    pub fn is_inner(self) -> bool {
        matches!(self, Self::InnerSmall | Self::InnerLarge | Self::Micro | Self::Mark | Self::PierceOnly)
    }

    fn discriminant(self) -> u8 {
        match self {
            Self::InnerSmall => 1,
            Self::InnerLarge => 2,
            Self::Outer => 3,
            Self::CommonLine => 4,
            Self::Micro => 5,
            Self::Mark => 6,
            Self::PierceOnly => 7,
        }
    }
}

/// Kerf compensation side relative to travel direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum KerfSide {
    /// Compensation to the left of travel (`G41`).
    Left,
    /// Compensation to the right of travel (`G42`).
    Right,
    /// No lateral compensation (`G40`, cut on centre line).
    Center,
}

impl KerfSide {
    fn discriminant(self) -> u8 {
        match self {
            Self::Left => 1,
            Self::Right => 2,
            Self::Center => 3,
        }
    }
}

/// A single geometric segment of a cutting path in sheet coordinates (millimetres).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CutSegment {
    Line { from: Vec2, to: Vec2 },
    Arc { from: Vec2, to: Vec2, center: Vec2, radius: f64, ccw: bool },
}

impl CutSegment {
    /// Start point of the segment.
    pub fn from(&self) -> Vec2 {
        match *self {
            Self::Line { from, .. } | Self::Arc { from, .. } => from,
        }
    }

    /// End point of the segment.
    pub fn to(&self) -> Vec2 {
        match *self {
            Self::Line { to, .. } | Self::Arc { to, .. } => to,
        }
    }

    /// Length of the segment in millimetres.
    pub fn length(&self) -> f64 {
        match *self {
            Self::Line { from, to } => libm::hypot(to.x - from.x, to.y - from.y),
            Self::Arc { from, to, center, radius, ccw } => {
                let a0 = libm::atan2(from.y - center.y, from.x - center.x);
                let a1 = libm::atan2(to.y - center.y, to.x - center.x);
                let sweep = arc_sweep(a0, a1, ccw);
                radius * sweep
            }
        }
    }
}

/// Exact contour geometry: full circle (for native cycles like `G112` / `<Circle>`) or path.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CutGeometry {
    Circle { center: Vec2, radius: f64, ccw: bool },
    Path { segments: Vec<CutSegment>, closed: bool },
}

/// Kind of lead-in or lead-out move.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LeadKind {
    Line,
    Arc,
}

impl LeadKind {
    fn discriminant(self) -> u8 {
        match self {
            Self::Line => 1,
            Self::Arc => 2,
        }
    }
}

/// Lead-in or lead-out move attached to a cutting operation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Lead {
    pub kind: LeadKind,
    /// Length of the lead move in millimetres.
    pub length: f64,
    /// Angle in degrees relative to the contour tangent (90° = perpendicular).
    pub angle_deg: f64,
    /// Optional arc radius for arc leads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arc_radius: Option<f64>,
    /// Pierce point (for `lead_in`) or exit end point (for `lead_out`) in sheet coordinates.
    pub point: Vec2,
}

/// A micro-joint (bridge) holding a cut part in the sheet skeleton.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MicroJoint {
    /// Index of the segment in `CutGeometry::Path` where the joint lies.
    pub segment_index: usize,
    /// Distance along the segment to the centre of the gap (millimetres).
    pub offset_along_segment: f64,
    /// Uncut gap width in millimetres (e.g. 0.4 mm on Amada, 0.6 mm on HSG).
    pub width: f64,
    /// Point where the beam turns off before the gap.
    pub gap_start: Vec2,
    /// Point where the beam resumes after the gap.
    pub gap_end: Vec2,
}

/// A single cutting operation in the CAM IR.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CutOp {
    pub class: ContourClass,
    /// Machine-side condition identifier (e.g. `"E002"`, `"E003"`, `"1"`).
    pub condition_id: String,
    pub kerf_side: KerfSide,
    pub geometry: CutGeometry,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead_in: Option<Lead>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead_out: Option<Lead>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub micro_joints: Vec<MicroJoint>,
    /// Start angle in degrees for `CutGeometry::Circle` (used by `G112 K...`).
    #[serde(default)]
    pub start_angle_deg: f64,
}

/// Kind of rapid traverse move between cuts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RapidKind {
    /// Direct rapid over uncut sheet metal.
    Direct,
    /// High head lift (`frog-leap`) because the direct path crosses an already-cut contour.
    FrogLeap,
    /// Multi-waypoint detour routed around already-cut contours.
    Detour,
}

impl RapidKind {
    fn discriminant(self) -> u8 {
        match self {
            Self::Direct => 1,
            Self::FrogLeap => 2,
            Self::Detour => 3,
        }
    }
}

/// A rapid traverse move between two operations or blocks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RapidMove {
    pub from: Vec2,
    pub to: Vec2,
    pub kind: RapidKind,
    /// Intermediate waypoints (non-empty for `RapidKind::Detour`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waypoints: Vec<Vec2>,
    /// True if the straight segment `from -> to` crosses an already-cut contour.
    pub crosses_cut_contour: bool,
    /// Target `PartBlock::seq_no`.
    pub to_seq_no: u32,
}

/// A self-contained per-part block (restart checkpoint, `N0001`, `N0002`, ...).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PartBlock {
    /// 1-based sequence number (`N0001`..).
    pub seq_no: u32,
    /// Part identifier from the CAD model or DXF file.
    pub part_id: String,
    /// 0-based placement index of this copy on the sheet.
    pub instance_index: usize,
    /// Optional incremental common-cut cluster ID (when part participates in common cutting).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub common_cut_cluster_id: Option<u32>,
    /// Ordered cutting operations: inner contours strictly before outer/common-line cuts.
    pub ops: Vec<CutOp>,
}

/// Axis-aligned 2D bounding box in sheet coordinates (millimetres).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BBox2 {
    pub min: Vec2,
    pub max: Vec2,
}

impl BBox2 {
    pub fn empty() -> Self {
        Self { min: Vec2::new(f64::INFINITY, f64::INFINITY), max: Vec2::new(f64::NEG_INFINITY, f64::NEG_INFINITY) }
    }

    pub fn include_point(&mut self, p: Vec2) {
        self.min.x = self.min.x.min(p.x);
        self.min.y = self.min.y.min(p.y);
        self.max.x = self.max.x.max(p.x);
        self.max.y = self.max.y.max(p.y);
    }

    pub fn is_valid(&self) -> bool {
        self.min.x.is_finite()
            && self.min.y.is_finite()
            && self.max.x.is_finite()
            && self.max.y.is_finite()
            && self.min.x <= self.max.x
            && self.min.y <= self.max.y
    }

    pub fn width(&self) -> f64 {
        if self.is_valid() { self.max.x - self.min.x } else { 0.0 }
    }

    pub fn height(&self) -> f64 {
        if self.is_valid() { self.max.y - self.min.y } else { 0.0 }
    }
}

/// One sheet of a CAM program.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CamSheet {
    pub sheet_index: usize,
    pub width: f64,
    pub height: f64,
    pub thickness: f64,
    pub used_bbox: BBox2,
    pub plan_count: u32,
    pub blocks: Vec<PartBlock>,
    /// Planned rapid traverses between cuts, with tip-up crossing classification (`Direct` / `FrogLeap` / `Detour`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rapids: Vec<RapidMove>,
}

/// Complete machine-independent CAM program.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CamProgram {
    pub program_name: String,
    pub machine_id: String,
    pub material: String,
    pub thickness: f64,
    /// Map of `part_id -> source content_hash` for staleness detection (Q11).
    #[serde(default)]
    pub source_hashes: BTreeMap<String, String>,
    pub sheets: Vec<CamSheet>,
    /// Canonical `blake3` hex digest of the program.
    pub content_hash: String,
}

impl CamProgram {
    /// Recomputes and stores the canonical `blake3` content hash.
    pub fn seal_hash(&mut self) {
        self.content_hash = compute_program_hash(self);
    }
}

/// Positive angular sweep in `(0, TAU]` from `start` to `end` in the given direction.
pub(crate) fn arc_sweep(start: f64, end: f64, ccw: bool) -> f64 {
    let tau = std::f64::consts::TAU;
    let raw = if ccw { (end - start).rem_euclid(tau) } else { (start - end).rem_euclid(tau) };
    if raw <= 1e-12 { tau } else { raw }
}

/// Canonical `blake3` hash of a `CamProgram` (excluding `content_hash` itself).
pub fn compute_program_hash(program: &CamProgram) -> String {
    let mut h = blake3::Hasher::new();
    h.update(b"mcadr-cam-ir-v1\0");
    hash_str(&mut h, &program.program_name);
    hash_str(&mut h, &program.machine_id);
    hash_str(&mut h, &program.material);
    hash_f64(&mut h, program.thickness);
    hash_usize(&mut h, program.source_hashes.len());
    for (k, v) in &program.source_hashes {
        hash_str(&mut h, k);
        hash_str(&mut h, v);
    }
    hash_usize(&mut h, program.sheets.len());
    for sheet in &program.sheets {
        hash_usize(&mut h, sheet.sheet_index);
        hash_f64(&mut h, sheet.width);
        hash_f64(&mut h, sheet.height);
        hash_f64(&mut h, sheet.thickness);
        hash_vec2(&mut h, sheet.used_bbox.min);
        hash_vec2(&mut h, sheet.used_bbox.max);
        h.update(&sheet.plan_count.to_le_bytes());
        hash_usize(&mut h, sheet.blocks.len());
        for block in &sheet.blocks {
            h.update(&block.seq_no.to_le_bytes());
            hash_str(&mut h, &block.part_id);
            hash_usize(&mut h, block.instance_index);
            match block.common_cut_cluster_id {
                None => {
                    h.update(&[0]);
                }
                Some(cid) => {
                    h.update(&[1]);
                    h.update(&cid.to_le_bytes());
                }
            }
            hash_usize(&mut h, block.ops.len());
            for op in &block.ops {
                h.update(&[op.class.discriminant(), op.kerf_side.discriminant()]);
                hash_str(&mut h, &op.condition_id);
                hash_f64(&mut h, op.start_angle_deg);
                match &op.geometry {
                    CutGeometry::Circle { center, radius, ccw } => {
                        h.update(&[1, u8::from(*ccw)]);
                        hash_vec2(&mut h, *center);
                        hash_f64(&mut h, *radius);
                    }
                    CutGeometry::Path { segments, closed } => {
                        h.update(&[2, u8::from(*closed)]);
                        hash_usize(&mut h, segments.len());
                        for seg in segments {
                            match *seg {
                                CutSegment::Line { from, to } => {
                                    h.update(&[1]);
                                    hash_vec2(&mut h, from);
                                    hash_vec2(&mut h, to);
                                }
                                CutSegment::Arc { from, to, center, radius, ccw } => {
                                    h.update(&[2, u8::from(ccw)]);
                                    hash_vec2(&mut h, from);
                                    hash_vec2(&mut h, to);
                                    hash_vec2(&mut h, center);
                                    hash_f64(&mut h, radius);
                                }
                            }
                        }
                    }
                }
                hash_lead(&mut h, op.lead_in.as_ref());
                hash_lead(&mut h, op.lead_out.as_ref());
                hash_usize(&mut h, op.micro_joints.len());
                for mj in &op.micro_joints {
                    hash_usize(&mut h, mj.segment_index);
                    hash_f64(&mut h, mj.offset_along_segment);
                    hash_f64(&mut h, mj.width);
                    hash_vec2(&mut h, mj.gap_start);
                    hash_vec2(&mut h, mj.gap_end);
                }
            }
        }
        hash_usize(&mut h, sheet.rapids.len());
        for r in &sheet.rapids {
            hash_vec2(&mut h, r.from);
            hash_vec2(&mut h, r.to);
            h.update(&[r.kind.discriminant(), u8::from(r.crosses_cut_contour)]);
            h.update(&r.to_seq_no.to_le_bytes());
            hash_usize(&mut h, r.waypoints.len());
            for wp in &r.waypoints {
                hash_vec2(&mut h, *wp);
            }
        }
    }
    h.finalize().to_hex().to_string()
}

fn hash_str(h: &mut blake3::Hasher, s: &str) {
    hash_usize(h, s.len());
    h.update(s.as_bytes());
}

fn hash_usize(h: &mut blake3::Hasher, n: usize) {
    h.update(&(n as u64).to_le_bytes());
}

fn hash_f64(h: &mut blake3::Hasher, v: f64) {
    let canonical = if v == 0.0 { 0.0_f64 } else { v };
    h.update(&canonical.to_le_bytes());
}

fn hash_vec2(h: &mut blake3::Hasher, v: Vec2) {
    hash_f64(h, v.x);
    hash_f64(h, v.y);
}

fn hash_lead(h: &mut blake3::Hasher, lead: Option<&Lead>) {
    match lead {
        None => {
            h.update(&[0]);
        }
        Some(l) => {
            h.update(&[1, l.kind.discriminant()]);
            hash_f64(h, l.length);
            hash_f64(h, l.angle_deg);
            match l.arc_radius {
                None => {
                    h.update(&[0]);
                }
                Some(r) => {
                    h.update(&[1]);
                    hash_f64(h, r);
                }
            }
            hash_vec2(h, l.point);
        }
    }
}
