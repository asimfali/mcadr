//! Associative dimensions on drawing views.

use super::coordinate_key;
use std::collections::{BTreeMap, BTreeSet};

use mcadr_brep::{OrthographicProjection, ProjectedArc, ProjectedCircle, ProjectedCylinder, ProjectedStraightEdge, TopoId};
use mcadr_drawing::dimension::{
    AngularLine, ArcLengthLine, ChamferCallout, DiameterLine, DiameterStyle, DimensionEnd, DimensionLabelStyle, DimensionLayout, DimensionLine,
    DimensionQualifier, DimensionRole, LinearDimension, LinearDirection, LinearMark, NumberPlacement, RadiusLine, RadiusStyle, RectSectionLine,
    SharedRadiusLine, SlopeFormat, SlopeLine, SpherePrefix, SurfaceLink, angle_text,
};
use mcadr_drawing::font::{FontFace, TextStyle};
use mcadr_drawing::leader::{LeaderCallout, LeaderKind, LeaderShelfSide, LeaderTip};
use mcadr_drawing::pdf::{Geometry, Stroke};
use mcadr_drawing::roughness::{RoughnessDesignation, RoughnessMount};
use mcadr_drawing::sheet::{
    DimensionStyle, DrawingAutomationSettings, DrawingElement, LeaderEnding, LeaderStyle, ReferenceDimStyle, ResolvedLayer, SmartDimensionRules,
    StandardTemplate,
};
use mcadr_math::{Vec2, orient2d_det, parallel2d};
use mcadr_ops::{Flat, FlatPiece};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const METADATA_KEY: &str = "drawing.dimensions";
pub const TECHNICAL_REQUIREMENTS_KEY: &str = "drawing.technical_requirements";
pub const ALL_DIMENSIONS_REFERENCE_KEY: &str = "drawing.all_dimensions_reference";
pub const MUTED_NORMCONTROL_ISSUES_KEY: &str = "drawing.muted_normcontrol_issues";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DimensionView {
    #[default]
    Flat,
    Front,
    Top,
    Left,
    Instance(u32),
}

impl DimensionView {
    fn is_flat(&self) -> bool {
        *self == Self::Flat
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AnchorKind {
    Start,
    End,
    Center,
    Bend,
    Vertex,
    Edge,
    Middle,
    TangentLeft,
    TangentRight,
    TangentBottom,
    TangentTop,
    RoundedCorner,
}

const TANGENCIES: [AnchorKind; 4] = [AnchorKind::TangentLeft, AnchorKind::TangentRight, AnchorKind::TangentBottom, AnchorKind::TangentTop];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Anchor {
    pub id: String,
    pub kind: AnchorKind,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DrawingDimension {
    #[serde(default, skip_serializing_if = "DimensionView::is_flat")]
    pub view: DimensionView,
    pub anchors: [Anchor; 2],
    pub direction: LinearDirection,
    pub placement: [f64; 2],
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub square: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_zero: bool,
    /// Reference size of a closed chain (GOST 2.307-2011, 4.13); marked automatically.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reference: bool,
    #[serde(default, skip_serializing_if = "DimensionRole::is_working")]
    pub role: DimensionRole,
    #[serde(default, skip_serializing_if = "DimensionQualifier::is_none")]
    pub qualifier: DimensionQualifier,
    /// Sheet-thickness dimension with GOST 2.309 "no material removal" symbols on both extension lines.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_removal: bool,
    /// Signed shift of the number centre from the span midpoint along the dimension line, mm.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label_offset: Option<f64>,
    /// Preferred stage of the number placement chain; auto keeps the GOST priority.
    #[serde(default, skip_serializing_if = "NumberPlacement::is_auto")]
    pub number_placement: NumberPlacement,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_below: Option<String>,
    #[serde(default, skip_serializing_if = "SurfaceLink::is_unspecified")]
    pub surface_link: SurfaceLink,
    /// Limit deviations, tolerance field or fit (GOST 2.307-2011, cl. 6).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tolerance: Option<mcadr_drawing::tolerance::DimensionTolerance>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AngularDimension {
    #[serde(default, skip_serializing_if = "DimensionView::is_flat")]
    pub view: DimensionView,
    /// The first edge is the zero ray of an angular ordinate series (figure 68).
    pub edges: [String; 2],
    pub placement: [f64; 2],
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_zero: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reference: bool,
    #[serde(default, skip_serializing_if = "DimensionRole::is_working")]
    pub role: DimensionRole,
    #[serde(default, skip_serializing_if = "DimensionQualifier::is_none")]
    pub qualifier: DimensionQualifier,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_below: Option<String>,
    /// Limit deviations, tolerance field or fit (GOST 2.307-2011, cl. 6).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tolerance: Option<mcadr_drawing::tolerance::DimensionTolerance>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ArcLengthDimension {
    #[serde(default, skip_serializing_if = "DimensionView::is_flat")]
    pub view: DimensionView,
    pub arc: String,
    pub placement: [f64; 2],
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reference: bool,
    #[serde(default, skip_serializing_if = "DimensionRole::is_working")]
    pub role: DimensionRole,
    #[serde(default, skip_serializing_if = "DimensionQualifier::is_none")]
    pub qualifier: DimensionQualifier,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_below: Option<String>,
    /// Limit deviations, tolerance field or fit (GOST 2.307-2011, cl. 6).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tolerance: Option<mcadr_drawing::tolerance::DimensionTolerance>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RadiusAnchor {
    pub arc: String,
    pub fraction: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RadiusDimension {
    #[serde(default, skip_serializing_if = "DimensionView::is_flat")]
    pub view: DimensionView,
    pub arc: String,
    /// Relative position along the circular edge, from 0 to 1.
    pub fraction: f64,
    pub placement: [f64; 2],
    #[serde(default, skip_serializing_if = "RadiusStyle::is_short")]
    pub line_style: RadiusStyle,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_arcs: Vec<RadiusAnchor>,
    #[serde(default, skip_serializing_if = "SpherePrefix::is_none")]
    pub sphere: SpherePrefix,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reference: bool,
    #[serde(default, skip_serializing_if = "DimensionRole::is_working")]
    pub role: DimensionRole,
    #[serde(default, skip_serializing_if = "DimensionQualifier::is_none")]
    pub qualifier: DimensionQualifier,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_below: Option<String>,
    /// Limit deviations, tolerance field or fit (GOST 2.307-2011, cl. 6).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tolerance: Option<mcadr_drawing::tolerance::DimensionTolerance>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiameterDimension {
    #[serde(default, skip_serializing_if = "DimensionView::is_flat")]
    pub view: DimensionView,
    pub diameter_target: String,
    pub fraction: f64,
    pub placement: [f64; 2],
    #[serde(default, skip_serializing_if = "DiameterStyle::is_inside")]
    pub diameter_style: DiameterStyle,
    #[serde(default, skip_serializing_if = "SpherePrefix::is_none")]
    pub sphere: SpherePrefix,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hole_group: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reference: bool,
    #[serde(default, skip_serializing_if = "DimensionRole::is_working")]
    pub role: DimensionRole,
    #[serde(default, skip_serializing_if = "DimensionQualifier::is_none")]
    pub qualifier: DimensionQualifier,
    /// Signed shift of the number centre from the span midpoint along the dimension line, mm.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label_offset: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_below: Option<String>,
    /// Limit deviations, tolerance field or fit (GOST 2.307-2011, cl. 6).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tolerance: Option<mcadr_drawing::tolerance::DimensionTolerance>,
}

/// Circular track used to rotate a radius/diameter dimension about its arc or circle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CurveRotation {
    pub center: [f64; 2],
    /// Positive angular sweep of the arc; `TAU` for a full circle.
    pub sweep: f64,
    pub full_circle: bool,
}

impl CurveRotation {
    /// Rotate the arrow and its number together about `center`; arcs clamp the arrow at their ends.
    pub fn rotate(&self, dimension: &DrawingAnnotation, angle: f64) -> Option<DrawingAnnotation> {
        if !angle.is_finite() || !self.sweep.is_finite() || self.sweep <= 0.0 {
            return None;
        }
        let fraction = dimension.curve_fraction()?;
        if !matches!(dimension, DrawingAnnotation::Radius(_) | DrawingAnnotation::Diameter(_)) {
            return None;
        }
        let (new_fraction, applied) = if self.full_circle {
            let new_fraction = if angle == 0.0 { fraction } else { (fraction + angle / self.sweep).rem_euclid(1.0) };
            (new_fraction, angle)
        } else {
            let new_fraction = (fraction + angle / self.sweep).clamp(0.0, 1.0);
            (new_fraction, (new_fraction - fraction) * self.sweep)
        };
        let mut rotated = dimension.clone();
        let [x, y] = rotated.placement();
        let (sin, cos) = libm::sincos(applied);
        let dx = x - self.center[0];
        let dy = y - self.center[1];
        rotated.set_placement([self.center[0] + dx * cos - dy * sin, self.center[1] + dx * sin + dy * cos]);
        match &mut rotated {
            DrawingAnnotation::Radius(dimension) => dimension.fraction = new_fraction,
            DrawingAnnotation::Diameter(dimension) => dimension.fraction = new_fraction,
            _ => return None,
        }
        Some(rotated)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RectSectionDimension {
    #[serde(default, skip_serializing_if = "DimensionView::is_flat")]
    pub view: DimensionView,
    pub rect_edges: [String; 2],
    pub fraction: f64,
    pub placement: [f64; 2],
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reference: bool,
    #[serde(default, skip_serializing_if = "DimensionRole::is_working")]
    pub role: DimensionRole,
    #[serde(default, skip_serializing_if = "DimensionQualifier::is_none")]
    pub qualifier: DimensionQualifier,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_below: Option<String>,
    /// Limit deviations, tolerance field or fit (GOST 2.307-2011, cl. 6).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tolerance: Option<mcadr_drawing::tolerance::DimensionTolerance>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChamferDimension {
    #[serde(default, skip_serializing_if = "DimensionView::is_flat")]
    pub view: DimensionView,
    pub chamfer_edge: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub omitted: bool,
    pub placement: [f64; 2],
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reference: bool,
    #[serde(default, skip_serializing_if = "DimensionRole::is_working")]
    pub role: DimensionRole,
    #[serde(default, skip_serializing_if = "DimensionQualifier::is_none")]
    pub qualifier: DimensionQualifier,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_below: Option<String>,
    /// Limit deviations, tolerance field or fit (GOST 2.307-2011, cl. 6).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tolerance: Option<mcadr_drawing::tolerance::DimensionTolerance>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SlopeDimension {
    #[serde(default, skip_serializing_if = "DimensionView::is_flat")]
    pub view: DimensionView,
    pub slope_edge: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opposite: Option<String>,
    pub format: SlopeFormat,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub direct: bool,
    pub fraction: f64,
    pub placement: [f64; 2],
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reference: bool,
    #[serde(default, skip_serializing_if = "DimensionRole::is_working")]
    pub role: DimensionRole,
    #[serde(default, skip_serializing_if = "DimensionQualifier::is_none")]
    pub qualifier: DimensionQualifier,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_below: Option<String>,
}

/// Support a leader pointer attaches to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LeaderTarget {
    /// A named topology anchor of the view.
    Contour { anchor: Anchor },
    /// A body face visible on the view, with its sheet-local attachment point.
    Surface { face_id: String, point: [f64; 2] },
    /// A free sheet-local point on the view or sheet.
    Point { point: [f64; 2] },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LeaderTipSpec {
    pub target: LeaderTarget,
    /// Explicit ending override; otherwise the support type and `LeaderStyle` choose it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ending: Option<LeaderEnding>,
    /// Optional intermediate bend point in sheet millimetres.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bend: Option<[f64; 2]>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LeaderAnnotation {
    #[serde(default, skip_serializing_if = "DimensionView::is_flat")]
    pub view: DimensionView,
    pub tips: Vec<LeaderTipSpec>,
    #[serde(default)]
    pub kind: LeaderKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub text_above: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub text_below: Vec<String>,
    pub placement: [f64; 2],
    #[serde(default)]
    pub shelf_side: LeaderShelfSide,
    /// Sheet-thickness callout (`s<t>`, GOST 2.307 cl. 5.38) with GOST 2.309 "no material removal"
    /// signs on both sides at 1/3 of the inclined leader from the shelf.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub thickness_callout: bool,
}

/// Format a sheet-thickness callout label per GOST 2.307 cl. 5.38 (`s0,4`, `s2`, `s1,5`).
pub fn format_sheet_thickness_label(thickness_mm: f64) -> String {
    let rounded = (thickness_mm * 100.0).round() / 100.0;
    let formatted = format!("{rounded:.2}");
    let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
    format!("s{}", trimmed.replace('.', ","))
}

/// Support a roughness sign attaches to (GOST 2.309).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RoughnessAttachment {
    /// A topology anchor (contour vertex, edge, arc, face) of the view.
    Contour {
        anchor: Anchor,
        /// The sign carries the `all_around` circle (closed contour).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        all_around: bool,
        /// Fixed support point on the contour (paper mm), e.g. where the engineer clicked
        /// an edge; `None` projects `placement` onto the anchor.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        point: Option<[f64; 2]>,
    },
    /// A visible body face, with its sheet-local attachment point.
    Surface {
        face_id: String,
        point: [f64; 2],
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        all_around: bool,
    },
    /// The dimension line of another annotation on the same sheet (by annotation index).
    DimensionLine { annotation: usize },
    /// A hole circle; the sign is drawn on a leader shelf pointing at the hole edge
    /// (GOST 2.309: roughness of a hole surface goes on the leader shelf).
    Hole { id: String },
    /// A delimited area of a face; the sign refers to the area between its boundaries.
    Area {
        face_id: String,
        boundary: Vec<[f64; 2]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        point: Option<[f64; 2]>,
    },
    /// Independent horizontal shelf without a support.
    Standalone,
}

/// A local surface roughness designation on a view (GOST 2.309, D502).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoughnessAnnotation {
    #[serde(default, skip_serializing_if = "DimensionView::is_flat")]
    pub view: DimensionView,
    pub attachment: RoughnessAttachment,
    #[serde(default)]
    pub designation: RoughnessDesignation,
    /// Sheet millimetres: shelf anchor when `leader` is true, apex fallback otherwise.
    pub placement: [f64; 2],
    /// Draw the sign on a horizontal shelf at `placement` joined to the support by a leader.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub leader: bool,
    /// Additional supports sharing the same leader shelf (multi-leader).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_leaders: Vec<RoughnessAttachment>,
    #[serde(default)]
    pub shelf_side: LeaderShelfSide,
}

/// Strictness of an overall roughness designation in the sheet corner.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OverallRoughnessScope {
    /// All surfaces of the part share the roughness unless marked locally.
    #[default]
    AllSurfaces,
    /// The roughness applies only to the surfaces marked locally; the corner sign is bracketed.
    PartOfSurfaces,
}

/// Overall roughness in the top-right corner of the sheet (GOST 2.309, cl. 2.3-2.4).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OverallRoughness {
    pub designation: RoughnessDesignation,
    #[serde(default)]
    pub scope: OverallRoughnessScope,
    /// Bracketed exception sign beside the main sign (local exceptions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exception: Option<RoughnessDesignation>,
    /// Derive the bracketed exception sign automatically from the local roughness signs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_exception: bool,
    /// Manual shelf anchor of the overall sign; `None` keeps the top-right frame corner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<[f64; 2]>,
}

impl OverallRoughness {
    /// Effective bracketed exception designation: explicit, or automatic from local signs.
    pub fn effective_exception(&self, local_designations: &[RoughnessDesignation]) -> Option<RoughnessDesignation> {
        if let Some(exception) = &self.exception {
            return Some(RoughnessDesignation { parenthesized: true, ..exception.clone() });
        }
        if !self.auto_exception {
            return None;
        }
        let main_key = self.designation.semantic_key();
        let mut distinct: Vec<&RoughnessDesignation> =
            local_designations.iter().filter(|designation| designation.semantic_key() != main_key).collect();
        distinct.sort_by_key(|a| a.semantic_key());
        distinct.first().map(|designation| RoughnessDesignation { parenthesized: true, ..(*designation).clone() })
    }
}

/// Optional limit-deviation table on a sheet (GOST 2.307-2011, table 2).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ToleranceTableConfig {
    /// Manual top-left origin on the sheet; `None` places the table above the title block.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<[f64; 2]>,
}

impl ToleranceTableConfig {
    pub fn is_valid(&self) -> bool {
        self.origin.is_none_or(|origin| origin.iter().all(|value| value.is_finite()))
    }
}

/// Boundary between surface zones with different limit deviations at one nominal size
/// (GOST 2.307-2011, cl. 6.9, figures 86-87). Drawn as a thin solid polyline; the part
/// inside hatched material is omitted.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ToleranceZoneBoundary {
    #[serde(default, skip_serializing_if = "DimensionView::is_flat")]
    pub view: DimensionView,
    /// Sheet-local paper coordinates of the boundary polyline.
    pub points: Vec<[f64; 2]>,
    /// Optional tolerance designation of the zone (kept for the zone annotation/norm control).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tolerance: Option<mcadr_drawing::tolerance::DimensionTolerance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl ToleranceZoneBoundary {
    pub fn is_valid(&self) -> bool {
        self.points.len() >= 2
            && self.points.iter().flatten().all(|value| value.is_finite())
            && self.tolerance.as_ref().is_none_or(mcadr_drawing::tolerance::DimensionTolerance::is_valid)
    }
}

/// Purpose of a tolerance note in technical requirements (GOST 2.307-2011, cl. 6.10 and 6.12).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ToleranceNoteKind {
    /// Unspecified technical-requirement note, e.g. an accumulated-error wording.
    #[default]
    General,
    /// Limit on the scatter of equal features within one part tolerance field (cl. 6.10, fig. 88a).
    Scatter,
    /// Limit on accumulated error between repeated features (cl. 6.10, fig. 88b).
    AccumulatedError,
    /// Coordinate deviation of hole axes (cl. 6.12, figures 90-92); Stage 8 positional frames
    /// can reference the same note through its stable text and `dependent_mmc` flag.
    CoordinateAxis,
}

/// Technical-requirement note for scatter, accumulated error or coordinate hole-axis deviations.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ToleranceNote {
    #[serde(default)]
    pub kind: ToleranceNoteKind,
    pub text: String,
    /// Independent (dependent) tolerance sign Ⓜ for coordinate hole-axis deviations (cl. 6.12).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dependent_mmc: bool,
}

impl ToleranceNote {
    pub fn new(kind: ToleranceNoteKind, text: impl Into<String>) -> Self {
        Self { kind, text: text.into(), dependent_mmc: false }
    }

    pub fn scatter(text: impl Into<String>) -> Self {
        Self::new(ToleranceNoteKind::Scatter, text)
    }

    pub fn accumulated_error(text: impl Into<String>) -> Self {
        Self::new(ToleranceNoteKind::AccumulatedError, text)
    }

    pub fn coordinate_axis(text: impl Into<String>, dependent_mmc: bool) -> Self {
        Self { kind: ToleranceNoteKind::CoordinateAxis, text: text.into(), dependent_mmc }
    }

    pub fn is_valid(&self) -> bool {
        !self.text.trim().is_empty()
    }

    /// Technical-requirement line; a dependent hole-axis note carries the Ⓜ sign.
    pub fn record_text(&self) -> String {
        let text = self.text.trim();
        if self.dependent_mmc { if text.ends_with('Ⓜ') { text.to_owned() } else { format!("{text} Ⓜ") } } else { text.to_owned() }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum DrawingAnnotation {
    Linear(DrawingDimension),
    Angular(AngularDimension),
    ArcLength(ArcLengthDimension),
    Radius(RadiusDimension),
    Diameter(DiameterDimension),
    RectSection(RectSectionDimension),
    Chamfer(ChamferDimension),
    Slope(SlopeDimension),
    Leader(LeaderAnnotation),
    Roughness(RoughnessAnnotation),
}

impl DrawingAnnotation {
    pub fn view(&self) -> DimensionView {
        match self {
            Self::Linear(dimension) => dimension.view,
            Self::Angular(dimension) => dimension.view,
            Self::ArcLength(dimension) => dimension.view,
            Self::Radius(dimension) => dimension.view,
            Self::Diameter(dimension) => dimension.view,
            Self::RectSection(dimension) => dimension.view,
            Self::Chamfer(dimension) => dimension.view,
            Self::Slope(dimension) => dimension.view,
            Self::Leader(dimension) => dimension.view,
            Self::Roughness(dimension) => dimension.view,
        }
    }

    pub fn placement(&self) -> [f64; 2] {
        match self {
            Self::Linear(dimension) => dimension.placement,
            Self::Angular(dimension) => dimension.placement,
            Self::ArcLength(dimension) => dimension.placement,
            Self::Radius(dimension) => dimension.placement,
            Self::Diameter(dimension) => dimension.placement,
            Self::RectSection(dimension) => dimension.placement,
            Self::Chamfer(dimension) => dimension.placement,
            Self::Slope(dimension) => dimension.placement,
            Self::Leader(dimension) => dimension.placement,
            Self::Roughness(dimension) => dimension.placement,
        }
    }

    pub fn set_placement(&mut self, placement: [f64; 2]) {
        match self {
            Self::Linear(dimension) => dimension.placement = placement,
            Self::Angular(dimension) => dimension.placement = placement,
            Self::ArcLength(dimension) => dimension.placement = placement,
            Self::Radius(dimension) => dimension.placement = placement,
            Self::Diameter(dimension) => dimension.placement = placement,
            Self::RectSection(dimension) => dimension.placement = placement,
            Self::Chamfer(dimension) => dimension.placement = placement,
            Self::Slope(dimension) => dimension.placement = placement,
            Self::Leader(dimension) => dimension.placement = placement,
            Self::Roughness(dimension) => dimension.placement = placement,
        }
    }

    /// A reference size carries a `*` (GOST 2.307-2011, 4.13, 4.4а).
    pub fn set_reference(&mut self, reference: bool) {
        match self {
            Self::Linear(dimension) => dimension.reference = reference,
            Self::Angular(dimension) => dimension.reference = reference,
            Self::ArcLength(dimension) => dimension.reference = reference,
            Self::Radius(dimension) => dimension.reference = reference,
            Self::Diameter(dimension) => dimension.reference = reference,
            Self::RectSection(dimension) => dimension.reference = reference,
            Self::Chamfer(dimension) => dimension.reference = reference,
            Self::Slope(dimension) => dimension.reference = reference,
            Self::Leader(_) | Self::Roughness(_) => {}
        }
    }

    /// Structured limit deviations / tolerance field / fit of dimension annotations.
    pub fn tolerance(&self) -> Option<&mcadr_drawing::tolerance::DimensionTolerance> {
        match self {
            Self::Linear(dimension) => dimension.tolerance.as_ref(),
            Self::Angular(dimension) => dimension.tolerance.as_ref(),
            Self::ArcLength(dimension) => dimension.tolerance.as_ref(),
            Self::Radius(dimension) => dimension.tolerance.as_ref(),
            Self::Diameter(dimension) => dimension.tolerance.as_ref(),
            Self::RectSection(dimension) => dimension.tolerance.as_ref(),
            Self::Chamfer(dimension) => dimension.tolerance.as_ref(),
            Self::Slope(_) | Self::Leader(_) | Self::Roughness(_) => None,
        }
    }

    pub fn supports_tolerance(&self) -> bool {
        matches!(
            self,
            Self::Linear(_) | Self::Angular(_) | Self::ArcLength(_) | Self::Radius(_) | Self::Diameter(_) | Self::RectSection(_) | Self::Chamfer(_)
        )
    }

    pub fn set_tolerance(&mut self, tolerance: Option<mcadr_drawing::tolerance::DimensionTolerance>) -> bool {
        match self {
            Self::Linear(dimension) => dimension.tolerance = tolerance,
            Self::Angular(dimension) => dimension.tolerance = tolerance,
            Self::ArcLength(dimension) => dimension.tolerance = tolerance,
            Self::Radius(dimension) => dimension.tolerance = tolerance,
            Self::Diameter(dimension) => dimension.tolerance = tolerance,
            Self::RectSection(dimension) => dimension.tolerance = tolerance,
            Self::Chamfer(dimension) => dimension.tolerance = tolerance,
            Self::Slope(_) | Self::Leader(_) | Self::Roughness(_) => return false,
        }
        true
    }

    pub fn role(&self) -> Option<DimensionRole> {
        match self {
            Self::Linear(dimension) => Some(dimension.role),
            Self::Angular(dimension) => Some(dimension.role),
            Self::ArcLength(dimension) => Some(dimension.role),
            Self::Radius(dimension) => Some(dimension.role),
            Self::Diameter(dimension) => Some(dimension.role),
            Self::RectSection(dimension) => Some(dimension.role),
            Self::Chamfer(dimension) => Some(dimension.role),
            Self::Slope(dimension) => Some(dimension.role),
            Self::Leader(_) | Self::Roughness(_) => None,
        }
    }

    pub fn set_role(&mut self, role: DimensionRole) {
        match self {
            Self::Linear(dimension) => dimension.role = role,
            Self::Angular(dimension) => dimension.role = role,
            Self::ArcLength(dimension) => dimension.role = role,
            Self::Radius(dimension) => dimension.role = role,
            Self::Diameter(dimension) => dimension.role = role,
            Self::RectSection(dimension) => dimension.role = role,
            Self::Chamfer(dimension) => dimension.role = role,
            Self::Slope(dimension) => dimension.role = role,
            Self::Leader(_) | Self::Roughness(_) => {}
        }
    }

    pub fn qualifier(&self) -> Option<DimensionQualifier> {
        match self {
            Self::Linear(dimension) => Some(dimension.qualifier),
            Self::Angular(dimension) => Some(dimension.qualifier),
            Self::ArcLength(dimension) => Some(dimension.qualifier),
            Self::Radius(dimension) => Some(dimension.qualifier),
            Self::Diameter(dimension) => Some(dimension.qualifier),
            Self::RectSection(dimension) => Some(dimension.qualifier),
            Self::Chamfer(dimension) => Some(dimension.qualifier),
            Self::Slope(dimension) => Some(dimension.qualifier),
            Self::Leader(_) | Self::Roughness(_) => None,
        }
    }

    pub fn set_qualifier(&mut self, qualifier: DimensionQualifier) {
        match self {
            Self::Linear(dimension) => dimension.qualifier = qualifier,
            Self::Angular(dimension) => dimension.qualifier = qualifier,
            Self::ArcLength(dimension) => dimension.qualifier = qualifier,
            Self::Radius(dimension) => dimension.qualifier = qualifier,
            Self::Diameter(dimension) => dimension.qualifier = qualifier,
            Self::RectSection(dimension) => dimension.qualifier = qualifier,
            Self::Chamfer(dimension) => dimension.qualifier = qualifier,
            Self::Slope(dimension) => dimension.qualifier = qualifier,
            Self::Leader(_) | Self::Roughness(_) => {}
        }
    }

    pub fn surface_link(&self) -> Option<SurfaceLink> {
        match self {
            Self::Linear(dimension) => Some(dimension.surface_link),
            _ => None,
        }
    }

    pub fn set_surface_link(&mut self, link: SurfaceLink) {
        if let Self::Linear(dimension) = self {
            dimension.surface_link = link;
        }
    }

    pub fn label_offset(&self) -> Option<f64> {
        match self {
            Self::Linear(dimension) => dimension.label_offset,
            Self::Diameter(dimension) => dimension.label_offset,
            _ => None,
        }
    }

    pub fn set_label_offset(&mut self, offset: Option<f64>) {
        match self {
            Self::Linear(dimension) => dimension.label_offset = offset,
            Self::Diameter(dimension) => dimension.label_offset = offset,
            _ => {}
        }
    }

    pub fn number_placement(&self) -> Option<NumberPlacement> {
        match self {
            Self::Linear(dimension) => Some(dimension.number_placement),
            _ => None,
        }
    }

    pub fn set_number_placement(&mut self, placement: NumberPlacement) {
        if let Self::Linear(dimension) = self {
            dimension.number_placement = placement;
        }
    }

    pub fn curve_fraction(&self) -> Option<f64> {
        match self {
            Self::Radius(dimension) => Some(dimension.fraction),
            Self::Diameter(dimension) => Some(dimension.fraction),
            _ => None,
        }
    }

    pub fn note(&self) -> Option<&str> {
        let raw = match self {
            Self::Linear(dimension) => dimension.note.as_deref(),
            Self::Angular(dimension) => dimension.note.as_deref(),
            Self::ArcLength(dimension) => dimension.note.as_deref(),
            Self::Radius(dimension) => dimension.note.as_deref(),
            Self::Diameter(dimension) => dimension.note.as_deref(),
            Self::RectSection(dimension) => dimension.note.as_deref(),
            Self::Chamfer(dimension) => dimension.note.as_deref(),
            Self::Slope(dimension) => dimension.note.as_deref(),
            Self::Leader(_) | Self::Roughness(_) => None,
        };
        raw.map(str::trim).filter(|s| !s.is_empty())
    }

    pub fn with_note(&self, note: Option<String>) -> Self {
        let normalized = note.and_then(|s| {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        });
        let mut updated = self.clone();
        match &mut updated {
            Self::Linear(dimension) => dimension.note = normalized,
            Self::Angular(dimension) => dimension.note = normalized,
            Self::ArcLength(dimension) => dimension.note = normalized,
            Self::Radius(dimension) => dimension.note = normalized,
            Self::Diameter(dimension) => dimension.note = normalized,
            Self::RectSection(dimension) => dimension.note = normalized,
            Self::Chamfer(dimension) => dimension.note = normalized,
            Self::Slope(dimension) => dimension.note = normalized,
            Self::Leader(_) | Self::Roughness(_) => {}
        }
        updated
    }

    /// Optional second text row below the dimension line/shelf.
    pub fn note_below(&self) -> Option<&str> {
        let raw = match self {
            Self::Linear(dimension) => dimension.note_below.as_deref(),
            Self::Angular(dimension) => dimension.note_below.as_deref(),
            Self::ArcLength(dimension) => dimension.note_below.as_deref(),
            Self::Radius(dimension) => dimension.note_below.as_deref(),
            Self::Diameter(dimension) => dimension.note_below.as_deref(),
            Self::RectSection(dimension) => dimension.note_below.as_deref(),
            Self::Chamfer(dimension) => dimension.note_below.as_deref(),
            Self::Slope(dimension) => dimension.note_below.as_deref(),
            Self::Leader(_) | Self::Roughness(_) => None,
        };
        raw.map(str::trim).filter(|s| !s.is_empty())
    }

    pub fn set_note_below(&mut self, note_below: Option<String>) {
        let normalized = note_below.and_then(|s| {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        });
        match self {
            Self::Linear(dimension) => dimension.note_below = normalized,
            Self::Angular(dimension) => dimension.note_below = normalized,
            Self::ArcLength(dimension) => dimension.note_below = normalized,
            Self::Radius(dimension) => dimension.note_below = normalized,
            Self::Diameter(dimension) => dimension.note_below = normalized,
            Self::RectSection(dimension) => dimension.note_below = normalized,
            Self::Chamfer(dimension) => dimension.note_below = normalized,
            Self::Slope(dimension) => dimension.note_below = normalized,
            Self::Leader(_) | Self::Roughness(_) => {}
        }
    }

    pub fn with_note_below(&self, note_below: Option<String>) -> Self {
        let mut updated = self.clone();
        updated.set_note_below(note_below);
        updated
    }

    /// Whether this annotation has a reference-weight flag editable in the UI.
    pub fn reference(&self) -> Option<bool> {
        match self {
            Self::Linear(dimension) => Some(dimension.reference),
            Self::Angular(dimension) => Some(dimension.reference),
            Self::ArcLength(dimension) => Some(dimension.reference),
            Self::Radius(dimension) => Some(dimension.reference),
            Self::Diameter(dimension) => Some(dimension.reference),
            Self::RectSection(dimension) => Some(dimension.reference),
            Self::Chamfer(dimension) => Some(dimension.reference),
            Self::Slope(dimension) => Some(dimension.reference),
            Self::Leader(_) | Self::Roughness(_) => None,
        }
    }
}

#[derive(Clone, Copy)]
struct Hole {
    id: TopoId,
    point: [f64; 2],
    face: Option<TopoId>,
    radius: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoleGroupKind {
    CircularRow,
    Grid,
    LinearRow,
}

#[derive(Clone, Debug)]
pub struct HoleGroup {
    pub id: TopoId,
    pub members: Vec<TopoId>,
    pub count: u32,
    pub radius: f64,
    pub pitch_radius: Option<f64>,
    pub face: Option<TopoId>,
    pub kind: HoleGroupKind,
}

#[derive(Clone, Debug)]
pub struct HoleGroupCandidate {
    pub group_id: TopoId,
    pub count: u32,
    pub diameter_mm: f64,
    pub pitch_diameter_mm: Option<f64>,
    pub kind: HoleGroupKind,
    pub members: Vec<TopoId>,
}

#[derive(Clone, Debug)]
pub struct SectionHoleLink {
    pub cylinder_id: TopoId,
    pub parent_view: DimensionView,
    pub parent_circle_id: TopoId,
    pub candidates: Vec<HoleGroupCandidate>,
}

/// Oriented projection of a traceable section cylinder into a section view's local 2D frame.
#[derive(Clone, Debug)]
pub(super) struct SectionCylinderView {
    pub id: TopoId,
    pub face_ids: Vec<TopoId>,
    pub rim_circle_ids: Vec<TopoId>,
    pub internal: bool,
    pub through_axis: bool,
    pub axis_origin: Vec2,
    pub axis_dir: Vec2,
    pub radius: f64,
    pub y_span: [f64; 2],
}

#[derive(Clone)]
pub(super) struct PitchCircle {
    pub circle: ProjectedCircle,
    /// Hole angles in cyclic order along the occupied arc. A partial row starts
    /// after its closing gap and may run past a full turn.
    pub angles: Vec<f64>,
    pub step: f64,
    pub partial: bool,
    pub axis_ids: Vec<TopoId>,
}

#[derive(Clone, Default)]
struct HolePatterns {
    rings: BTreeMap<TopoId, PitchCircle>,
    axes: BTreeMap<TopoId, ProjectedStraightEdge>,
    axis_rings: BTreeMap<TopoId, (TopoId, usize)>,
    radial: BTreeMap<[u64; 2], f64>,
    counts: BTreeMap<TopoId, u32>,
    groups: BTreeMap<TopoId, HoleGroup>,
    member_groups: BTreeMap<TopoId, Vec<TopoId>>,
    centers: BTreeMap<[u64; 2], Option<usize>>,
    grids: Vec<[Vec<f64>; 2]>,
}

fn hole_group_id(face: Option<TopoId>, kind: HoleGroupKind, members: &[TopoId]) -> TopoId {
    let mut derived = TopoId::derive(match kind {
        HoleGroupKind::CircularRow => "drawing.hole_group.circular",
        HoleGroupKind::Grid => "drawing.hole_group.grid",
        HoleGroupKind::LinearRow => "drawing.hole_group.linear",
    });
    if let Some(face_id) = face {
        derived = derived.id(face_id);
    }
    for &member in members {
        derived = derived.id(member);
    }
    derived.finish()
}

fn candidate_rank(kind: HoleGroupKind) -> u8 {
    match kind {
        HoleGroupKind::CircularRow => 0,
        HoleGroupKind::Grid => 1,
        HoleGroupKind::LinearRow => 2,
    }
}

fn same_point(a: Vec2, b: Vec2, scale: f64) -> bool {
    mcadr_ops::within_rounding(a.x - b.x, scale) && mcadr_ops::within_rounding(a.y - b.y, scale)
}

fn normalized_angle(angle: f64) -> f64 {
    let a = angle.rem_euclid(std::f64::consts::TAU);
    if a == 0.0 || mcadr_ops::within_rounding(a - std::f64::consts::TAU, std::f64::consts::TAU) { 0.0 } else { a }
}

fn radius_groups(holes: &[Hole]) -> Vec<(f64, Vec<Hole>)> {
    let mut sorted = holes.to_vec();
    sorted.sort_unstable_by(|a, b| a.radius.total_cmp(&b.radius).then(a.id.cmp(&b.id)));
    let mut out = Vec::new();
    let mut i = 0;
    while i < sorted.len() {
        let base = sorted[i].radius;
        let mut j = i + 1;
        while j < sorted.len() && mcadr_ops::within_rounding(sorted[j].radius - base, base) {
            j += 1;
        }
        out.push((base, sorted[i..j].to_vec()));
        i = j;
    }
    out
}

enum CandidateData {
    Circular {
        center: Vec2,
        radius: f64,
        ordered: Vec<(f64, Hole)>,
        step: f64,
        partial: bool,
        concentric: Option<(Vec2, f64)>,
        equal: bool,
        min_radius: f64,
    },
    Grid {
        axes: [Vec<f64>; 2],
        bbox: [f64; 4],
    },
    Linear {
        axes: [Vec<f64>; 2],
    },
}

struct Candidate {
    kind: HoleGroupKind,
    radius: f64,
    members: Vec<Hole>,
    member_ids: Vec<TopoId>,
    data: CandidateData,
}

fn circular_candidates(face_holes: &[Hole], contours: &[(Vec2, f64)], face_scale: f64, dominated: &BTreeSet<TopoId>) -> Vec<Candidate> {
    use mcadr_ops::within_rounding;
    use std::f64::consts::TAU;
    if face_holes.len() < 3 {
        return Vec::new();
    }
    let mut centers: Vec<Vec2> = Vec::new();
    let mut add_center = |c: Vec2| {
        let c = Vec2::new(if c.x == 0.0 { 0.0 } else { c.x }, if c.y == 0.0 { 0.0 } else { c.y });
        if !(c.x.is_finite() && c.y.is_finite()) {
            return;
        }
        if centers.iter().any(|&p| same_point(p, c, face_scale)) {
            return;
        }
        centers.push(c);
    };
    for &(center, _) in contours {
        add_center(center);
    }
    let mut ordered_holes: Vec<&Hole> = face_holes.iter().filter(|h| !dominated.contains(&h.id)).collect();
    ordered_holes.sort_unstable_by(|a, b| a.point[0].total_cmp(&b.point[0]).then(a.point[1].total_cmp(&b.point[1])).then(a.id.cmp(&b.id)));
    let count = ordered_holes.len();
    for i in 0..count {
        for j in (i + 1)..count {
            for k in (j + 1)..count {
                let (a, b, c) = (ordered_holes[i], ordered_holes[j], ordered_holes[k]);
                if orient2d_det(Vec2::from(a.point), Vec2::from(b.point), Vec2::from(c.point)) == 0.0 {
                    continue;
                }
                let (ax, ay) = (a.point[0], a.point[1]);
                let (bx, by) = (b.point[0], b.point[1]);
                let (cx, cy) = (c.point[0], c.point[1]);
                let d = 2.0 * (ax * (by - cy) + bx * (cy - ay) + cx * (ay - by));
                if d == 0.0 || !d.is_finite() {
                    continue;
                }
                let a2 = ax * ax + ay * ay;
                let b2 = bx * bx + by * by;
                let c2 = cx * cx + cy * cy;
                let ux = (a2 * (by - cy) + b2 * (cy - ay) + c2 * (ay - by)) / d;
                let uy = (a2 * (cx - bx) + b2 * (ax - cx) + c2 * (bx - ax)) / d;
                add_center(Vec2::new(ux, uy));
            }
        }
    }
    let mut out = Vec::new();
    for center in centers {
        let mut points: Vec<(f64, f64, Hole)> = face_holes
            .iter()
            .filter_map(|&h| {
                let dx = h.point[0] - center.x;
                let dy = h.point[1] - center.y;
                let r = libm::hypot(dx, dy);
                if r == 0.0 || !r.is_finite() {
                    return None;
                }
                Some((r, normalized_angle(libm::atan2(dy, dx)), h))
            })
            .collect();
        points.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.2.id.cmp(&b.2.id)));
        let mut start = 0;
        while start < points.len() {
            let base_r = points[start].0;
            let mut end = start + 1;
            while end < points.len() && within_rounding(points[end].0 - base_r, base_r) {
                end += 1;
            }
            let group = &points[start..end];
            start = end;
            if group.len() < 3 {
                continue;
            }
            let mut members: Vec<(f64, Hole)> = group.iter().map(|&(_, angle, hole)| (angle, hole)).collect();
            members.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.id.cmp(&b.1.id)));
            let n = members.len();
            let gaps: Vec<f64> = (0..n).map(|i| (members[(i + 1) % n].0 - members[i].0).rem_euclid(TAU)).collect();
            let full_pitch = TAU / n as f64;
            let full = gaps.iter().all(|&gap| within_rounding(gap - full_pitch, TAU));
            let (ordered, step, partial) = if full {
                (members.clone(), full_pitch, false)
            } else {
                let mut max_idx = 0;
                for i in 1..n {
                    if gaps[i] > gaps[max_idx] {
                        max_idx = i;
                    }
                }
                let closing = gaps[max_idx];
                let alpha = (TAU - closing) / (n - 1) as f64;
                if !alpha.is_finite() || alpha <= 0.0 || closing <= alpha || within_rounding(closing - alpha, alpha) {
                    continue;
                }
                if (0..n).any(|i| i != max_idx && !within_rounding(gaps[i] - alpha, alpha.min(gaps[i]))) {
                    continue;
                }
                let first = (max_idx + 1) % n;
                let mut seq = Vec::with_capacity(n);
                let mut prev = f64::NEG_INFINITY;
                let mut valid = true;
                for k in 0..n {
                    let idx = (first + k) % n;
                    let mut angle = members[idx].0;
                    if k > 0 && angle <= prev {
                        angle += TAU;
                    }
                    if k > 0 && angle <= prev {
                        valid = false;
                        break;
                    }
                    seq.push((angle, members[idx].1));
                    prev = angle;
                }
                if !valid {
                    continue;
                }
                let span = seq[n - 1].0 - seq[0].0;
                let expected = (n - 1) as f64 * alpha;
                if !within_rounding(span - expected, expected.min(span)) {
                    continue;
                }
                (seq, alpha, true)
            };
            let concentric =
                contours.iter().filter(|&&(p, _)| same_point(p, center, face_scale.max(base_r))).max_by(|a, b| a.1.total_cmp(&b.1)).copied();
            if n == 4 {
                let square = (0..2).all(|axis| ordered.iter().filter(|(_, h)| h.point[axis] == ordered[0].1.point[axis]).count() == 2);
                if square && concentric.is_none() {
                    continue;
                }
            }
            let min_radius = members.iter().map(|(_, h)| h.radius).fold(f64::INFINITY, f64::min);
            let equal = members.iter().all(|(_, h)| within_rounding(h.radius - min_radius, min_radius));
            let mut member_ids: Vec<TopoId> = members.iter().map(|(_, h)| h.id).collect();
            member_ids.sort_unstable();
            let holes: Vec<Hole> = ordered.iter().map(|(_, h)| *h).collect();
            out.push(Candidate {
                kind: HoleGroupKind::CircularRow,
                radius: min_radius,
                members: holes,
                member_ids,
                data: CandidateData::Circular { center, radius: base_r, ordered, step, partial, concentric, equal, min_radius },
            });
        }
    }
    out
}

fn grid_candidates(group: &[Hole], base_radius: f64) -> Vec<Candidate> {
    use mcadr_ops::within_rounding;
    if group.len() < 4 {
        return Vec::new();
    }
    let mut dxs = Vec::new();
    let mut dys = Vec::new();
    for (i, h) in group.iter().enumerate() {
        let mut dx: Option<f64> = None;
        let mut dy: Option<f64> = None;
        for (j, g) in group.iter().enumerate() {
            if i == j {
                continue;
            }
            if coordinate_key(g.point[1]) == coordinate_key(h.point[1]) && g.point[0] > h.point[0] {
                let d = g.point[0] - h.point[0];
                dx = Some(dx.map_or(d, |b: f64| b.min(d)));
            }
            if coordinate_key(g.point[0]) == coordinate_key(h.point[0]) && g.point[1] > h.point[1] {
                let d = g.point[1] - h.point[1];
                dy = Some(dy.map_or(d, |b: f64| b.min(d)));
            }
        }
        if let Some(d) = dx {
            dxs.push(d);
        }
        if let Some(d) = dy {
            dys.push(d);
        }
    }
    dxs.sort_unstable_by(f64::total_cmp);
    dxs.dedup_by(|a, b| *a == *b);
    dys.sort_unstable_by(f64::total_cmp);
    dys.dedup_by(|a, b| *a == *b);
    let uniform = |values: &[f64]| -> bool {
        if values.len() < 2 {
            return false;
        }
        let step = values[1] - values[0];
        step > 0.0
            && values.windows(2).all(|w| {
                let d = w[1] - w[0];
                d > 0.0 && within_rounding(d - step, step.min(d))
            })
    };
    let mut out = Vec::new();
    for &dx in &dxs {
        for &dy in &dys {
            if !(dx > 0.0 && dy > 0.0 && dx.is_finite() && dy.is_finite()) {
                continue;
            }
            let mut phases: Vec<[f64; 2]> = Vec::new();
            for origin in group {
                let same_phase = phases.iter().any(|&phase| {
                    let ix = ((origin.point[0] - phase[0]) / dx).round();
                    let iy = ((origin.point[1] - phase[1]) / dy).round();
                    let nx = phase[0] + ix * dx;
                    let ny = phase[1] + iy * dy;
                    let sx = origin.point[0].abs().max(nx.abs()).max(dx);
                    let sy = origin.point[1].abs().max(ny.abs()).max(dy);
                    within_rounding(origin.point[0] - nx, sx) && within_rounding(origin.point[1] - ny, sy)
                });
                if same_phase {
                    continue;
                }
                phases.push(origin.point);
                let mut nodes: BTreeMap<(i64, i64), Hole> = BTreeMap::new();
                let mut valid = true;
                for &h in group {
                    let ix = ((h.point[0] - origin.point[0]) / dx).round();
                    let iy = ((h.point[1] - origin.point[1]) / dy).round();
                    if !(ix.is_finite() && iy.is_finite()) || ix.abs() > 1e6 || iy.abs() > 1e6 {
                        valid = false;
                        break;
                    }
                    let nx = origin.point[0] + ix * dx;
                    let ny = origin.point[1] + iy * dy;
                    let sx = h.point[0].abs().max(nx.abs()).max(dx);
                    let sy = h.point[1].abs().max(ny.abs()).max(dy);
                    if !within_rounding(h.point[0] - nx, sx) || !within_rounding(h.point[1] - ny, sy) {
                        continue;
                    }
                    if nodes.insert((ix as i64, iy as i64), h).is_some() {
                        valid = false;
                        break;
                    }
                }
                if !valid || nodes.len() < 4 {
                    continue;
                }
                let keys: Vec<(i64, i64)> = nodes.keys().copied().collect();
                let mut visited: BTreeSet<(i64, i64)> = BTreeSet::new();
                for &start in &keys {
                    if visited.contains(&start) {
                        continue;
                    }
                    let mut comp = Vec::new();
                    let mut stack = vec![start];
                    visited.insert(start);
                    while let Some((i, j)) = stack.pop() {
                        comp.push((i, j));
                        for next in [(i - 1, j), (i + 1, j), (i, j - 1), (i, j + 1)] {
                            if nodes.contains_key(&next) && visited.insert(next) {
                                stack.push(next);
                            }
                        }
                    }
                    if comp.len() < 4 {
                        continue;
                    }
                    comp.sort_unstable();
                    let first = comp[0];
                    let (mut imin, mut imax, mut jmin, mut jmax) = (first.0, first.0, first.1, first.1);
                    for &(i, j) in &comp {
                        imin = imin.min(i);
                        imax = imax.max(i);
                        jmin = jmin.min(j);
                        jmax = jmax.max(j);
                    }
                    if imin == imax || jmin == jmax {
                        continue;
                    }
                    let mut members: Vec<Hole> = comp.iter().map(|key| nodes[key]).collect();
                    members.sort_unstable_by(|a, b| a.point[0].total_cmp(&b.point[0]).then(a.point[1].total_cmp(&b.point[1])).then(a.id.cmp(&b.id)));
                    let mut xs: Vec<f64> = members.iter().map(|h| h.point[0]).collect();
                    xs.sort_unstable_by(f64::total_cmp);
                    xs.dedup_by(|a, b| coordinate_key(*a) == coordinate_key(*b));
                    let mut ys: Vec<f64> = members.iter().map(|h| h.point[1]).collect();
                    ys.sort_unstable_by(f64::total_cmp);
                    ys.dedup_by(|a, b| coordinate_key(*a) == coordinate_key(*b));
                    if xs.len() != (imax - imin + 1) as usize || ys.len() != (jmax - jmin + 1) as usize {
                        continue;
                    }
                    if !uniform(&xs) || !uniform(&ys) {
                        continue;
                    }
                    let min_x = xs[0];
                    let max_x = xs[xs.len() - 1];
                    let min_y = ys[0];
                    let max_y = ys[ys.len() - 1];
                    let mut member_ids: Vec<TopoId> = members.iter().map(|h| h.id).collect();
                    member_ids.sort_unstable();
                    out.push(Candidate {
                        kind: HoleGroupKind::Grid,
                        radius: base_radius,
                        members,
                        member_ids,
                        data: CandidateData::Grid { axes: [xs, ys], bbox: [min_x, max_x, min_y, max_y] },
                    });
                }
            }
        }
    }
    out
}

fn linear_candidates(group: &[Hole], base_radius: f64) -> Vec<Candidate> {
    use mcadr_ops::within_rounding;
    if group.len() < 3 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for axis in 0..2 {
        let across = 1 - axis;
        let mut lines: BTreeMap<u64, Vec<Hole>> = BTreeMap::new();
        for &h in group {
            lines.entry(coordinate_key(h.point[across])).or_default().push(h);
        }
        for (_, mut line) in lines {
            if line.len() < 3 {
                continue;
            }
            line.sort_unstable_by(|a, b| a.point[axis].total_cmp(&b.point[axis]).then(a.id.cmp(&b.id)));
            if line.windows(2).any(|w| w[0].point == w[1].point) {
                continue;
            }
            let m = line.len();
            let mut i = 0;
            while i + 2 < m {
                let step = line[i + 1].point[axis] - line[i].point[axis];
                if !(step > 0.0 && step.is_finite()) {
                    i += 1;
                    continue;
                }
                let mut j = i + 2;
                while j < m {
                    let d = line[j].point[axis] - line[j - 1].point[axis];
                    if d > 0.0 && within_rounding(d - step, step.min(d)) {
                        j += 1;
                    } else {
                        break;
                    }
                }
                if j - i >= 3 {
                    let members = line[i..j].to_vec();
                    let values: Vec<f64> = members.iter().map(|h| h.point[axis]).collect();
                    let axes = if axis == 0 { [values, vec![members[0].point[across]]] } else { [vec![members[0].point[across]], values] };
                    let mut member_ids: Vec<TopoId> = members.iter().map(|h| h.id).collect();
                    member_ids.sort_unstable();
                    out.push(Candidate {
                        kind: HoleGroupKind::LinearRow,
                        radius: base_radius,
                        members,
                        member_ids,
                        data: CandidateData::Linear { axes },
                    });
                    i = j;
                } else {
                    i += 1;
                }
            }
        }
    }
    out
}

fn point_in_bbox(point: [f64; 2], [min_x, max_x, min_y, max_y]: [f64; 4], scale: f64) -> bool {
    use mcadr_ops::within_rounding;
    let ge = |a: f64, b: f64| a >= b || within_rounding(a - b, a.abs().max(b.abs()).max(scale));
    let le = |a: f64, b: f64| a <= b || within_rounding(a - b, a.abs().max(b.abs()).max(scale));
    ge(point[0], min_x) && le(point[0], max_x) && ge(point[1], min_y) && le(point[1], max_y)
}

fn apply_candidate(result: &mut HolePatterns, face: Option<TopoId>, cand: &Candidate) {
    match &cand.data {
        CandidateData::Circular { center, radius, ordered, step, partial, concentric, equal, min_radius } => {
            let n = ordered.len();
            let ring_id = cand.member_ids.iter().fold(TopoId::derive("drawing.pitch_circle"), |key, &id| key.id(id)).finish();
            let mut angles = Vec::with_capacity(n);
            let mut axis_ids = Vec::with_capacity(n);
            for (idx, (angle, h)) in ordered.iter().enumerate() {
                if *equal && let Ok(count) = u32::try_from(n) {
                    result.counts.insert(h.id, count);
                }
                result.radial.insert(h.point.map(coordinate_key), *angle);
                let ray = TopoId::derive("drawing.pitch_radius").id(h.id).finish();
                let visible = [-1., 1.].map(|sign| {
                    Vec2::new(
                        h.point[0] + sign * h.radius * (h.point[0] - center.x) / *radius,
                        h.point[1] + sign * h.radius * (h.point[1] - center.y) / *radius,
                    )
                });
                result.axes.insert(ray, ProjectedStraightEdge { endpoints: [*center, h.point.into()], visible: vec![visible] });
                result.axis_rings.insert(ray, (ring_id, idx));
                axis_ids.push(ray);
                angles.push(*angle);
            }
            if *equal && let Ok(count) = u32::try_from(n) {
                let group_id = hole_group_id(face, HoleGroupKind::CircularRow, &cand.member_ids);
                for &member in &cand.member_ids {
                    result.member_groups.entry(member).or_default().push(group_id);
                }
                result.groups.insert(
                    group_id,
                    HoleGroup {
                        id: group_id,
                        members: cand.member_ids.clone(),
                        count,
                        radius: *min_radius,
                        pitch_radius: Some(*radius),
                        face,
                        kind: HoleGroupKind::CircularRow,
                    },
                );
            }
            if let Some((origin, r)) = concentric {
                for (axis, dir) in [(0, Vec2::new(*r, 0.)), (1, Vec2::new(0., *r))] {
                    let key = TopoId::derive("drawing.pitch_axis").id(ring_id).index(axis).finish();
                    let ends = [-1., 1.].map(|sign| Vec2::new(origin.x + sign * dir.x, origin.y + sign * dir.y));
                    result.axes.insert(key, ProjectedStraightEdge { endpoints: ends, visible: vec![ends] });
                }
            }
            result.rings.insert(
                ring_id,
                PitchCircle {
                    circle: ProjectedCircle { center: *center, radius: *radius, visible: Vec::new() },
                    angles,
                    step: *step,
                    partial: *partial,
                    axis_ids,
                },
            );
        }
        CandidateData::Grid { axes, .. } => {
            let Ok(count) = u32::try_from(cand.members.len()) else { return };
            let grid_idx = result.grids.len();
            let group_id = hole_group_id(face, HoleGroupKind::Grid, &cand.member_ids);
            for h in &cand.members {
                result.counts.insert(h.id, count);
                result.member_groups.entry(h.id).or_default().push(group_id);
                result.centers.entry(h.point.map(coordinate_key)).and_modify(|entry| *entry = None).or_insert(Some(grid_idx));
            }
            result.groups.insert(
                group_id,
                HoleGroup {
                    id: group_id,
                    members: cand.member_ids.clone(),
                    count,
                    radius: cand.radius,
                    pitch_radius: None,
                    face,
                    kind: HoleGroupKind::Grid,
                },
            );
            result.grids.push(axes.clone());
        }
        CandidateData::Linear { axes } => {
            let Ok(count) = u32::try_from(cand.members.len()) else { return };
            let grid_idx = result.grids.len();
            let group_id = hole_group_id(face, HoleGroupKind::LinearRow, &cand.member_ids);
            for h in &cand.members {
                result.counts.insert(h.id, count);
                result.member_groups.entry(h.id).or_default().push(group_id);
                result.centers.entry(h.point.map(coordinate_key)).and_modify(|entry| *entry = None).or_insert(Some(grid_idx));
            }
            result.groups.insert(
                group_id,
                HoleGroup {
                    id: group_id,
                    members: cand.member_ids.clone(),
                    count,
                    radius: cand.radius,
                    pitch_radius: None,
                    face,
                    kind: HoleGroupKind::LinearRow,
                },
            );
            result.grids.push(axes.clone());
        }
    }
}

impl HolePatterns {
    fn detect(holes: impl Iterator<Item = (Option<TopoId>, TopoId, Vec2, f64)>, circles: &[(Vec2, f64)], arcs: &[(Vec2, f64)]) -> Self {
        let mut candidates: Vec<Hole> = holes
            .map(|(face, id, center, radius)| {
                let point = [center.x, center.y].map(|v| if v == 0.0 { 0.0 } else { v });
                Hole { id, point, face, radius }
            })
            .collect();
        candidates.sort_unstable_by(|a, b| a.face.cmp(&b.face).then(a.radius.total_cmp(&b.radius)).then(a.id.cmp(&b.id)));
        let mut contours: Vec<(Vec2, f64)> = circles
            .iter()
            .chain(arcs)
            .map(|&(center, radius)| (Vec2::new(if center.x == 0.0 { 0.0 } else { center.x }, if center.y == 0.0 { 0.0 } else { center.y }), radius))
            .collect();
        contours.sort_unstable_by(|a, b| a.0.x.total_cmp(&b.0.x).then(a.0.y.total_cmp(&b.0.y)).then(a.1.total_cmp(&b.1)));
        let mut result = Self::default();
        for face_holes in candidates.chunk_by(|a, b| a.face == b.face) {
            let face = face_holes[0].face;
            let scale = face_holes.iter().map(|h| h.point[0].abs().max(h.point[1].abs()).max(h.radius)).fold(0., f64::max);
            let groups = radius_groups(face_holes);
            let mut all = Vec::new();
            for (base_radius, group) in &groups {
                all.extend(grid_candidates(group, *base_radius));
                all.extend(linear_candidates(group, *base_radius));
            }
            let dominated: BTreeSet<TopoId> = all
                .iter()
                .filter(|cand| cand.kind == HoleGroupKind::Grid && cand.member_ids.len() > 8)
                .flat_map(|cand| cand.member_ids.iter().copied())
                .collect();
            for (_, group) in &groups {
                all.extend(circular_candidates(group, &contours, scale, &dominated));
            }
            let mut unique: BTreeMap<(u8, Vec<TopoId>), Candidate> = BTreeMap::new();
            for cand in all {
                unique.entry((candidate_rank(cand.kind), cand.member_ids.clone())).or_insert(cand);
            }
            let mut sorted: Vec<Candidate> = unique.into_values().collect();
            sorted.sort_by(|a, b| {
                b.member_ids
                    .len()
                    .cmp(&a.member_ids.len())
                    .then(candidate_rank(a.kind).cmp(&candidate_rank(b.kind)))
                    .then(a.member_ids.cmp(&b.member_ids))
            });
            let mut assigned = BTreeSet::new();
            let mut blocked = BTreeSet::new();
            for cand in sorted {
                if cand.member_ids.iter().any(|id| assigned.contains(id) || blocked.contains(id)) {
                    continue;
                }
                if let CandidateData::Grid { bbox, .. } = &cand.data {
                    let same_radius = |h: &Hole| mcadr_ops::within_rounding(h.radius - cand.radius, cand.radius.min(h.radius));
                    let intruder =
                        face_holes.iter().any(|h| same_radius(h) && point_in_bbox(h.point, *bbox, scale) && !cand.member_ids.contains(&h.id));
                    if intruder {
                        for h in face_holes.iter().filter(|h| same_radius(h) && point_in_bbox(h.point, *bbox, scale)) {
                            blocked.insert(h.id);
                        }
                        continue;
                    }
                }
                apply_candidate(&mut result, face, &cand);
                assigned.extend(cand.member_ids.iter().copied());
            }
        }
        for groups in result.member_groups.values_mut() {
            groups.sort_unstable();
            groups.dedup();
        }
        result
    }

    fn pitch(&self, [a, b]: [[f64; 2]; 2], direction: LinearDirection) -> Option<(usize, f64)> {
        let axis = match direction {
            LinearDirection::Horizontal => 0,
            LinearDirection::Vertical => 1,
            LinearDirection::Aligned => return None,
        };
        let key = |p: [f64; 2]| p.map(coordinate_key);
        let grid = |p: [f64; 2]| self.centers.get(&key(p)).copied().flatten();
        let index = grid(a)?;
        if index != grid(b)? || a[1 - axis] != b[1 - axis] {
            return None;
        }
        let values = &self.grids[index][axis];
        let last = values.len().checked_sub(1)?;
        if last <= 1 || a[axis].min(b[axis]) != values[0] || a[axis].max(b[axis]) != values[last] {
            return None;
        }
        for &value in &values[1..last] {
            let mut point = a;
            point[axis] = value;
            if self.centers.get(&key(point)).copied().flatten() != Some(index) {
                return None;
            }
        }
        Some((last, values[1] - values[0]))
    }
}

pub(super) fn clip_segment_to_circle(a: Vec2, b: Vec2, center: Vec2, radius: f64) -> Option<[Vec2; 2]> {
    if !(radius.is_finite() && radius > 0.0) {
        return None;
    }
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let fx = a.x - center.x;
    let fy = a.y - center.y;
    let aa = dx * dx + dy * dy;
    let r2 = radius * radius;
    if aa == 0.0 {
        return (fx * fx + fy * fy <= r2).then_some([a, b]);
    }
    let bb = 2.0 * (fx * dx + fy * dy);
    let cc = fx * fx + fy * fy - r2;
    let disc = bb * bb - 4.0 * aa * cc;
    if disc < 0.0 {
        return None;
    }
    let sqrt_d = libm::sqrt(disc);
    let t0 = ((-bb - sqrt_d) / (2.0 * aa)).max(0.0);
    let t1 = ((-bb + sqrt_d) / (2.0 * aa)).min(1.0);
    if t1 <= t0 {
        return None;
    }
    let p0 = if t0 == 0.0 { a } else { Vec2::new(a.x + dx * t0, a.y + dy * t0) };
    let p1 = if t1 == 1.0 { b } else { Vec2::new(a.x + dx * t1, a.y + dy * t1) };
    (p0 != p1).then_some([p0, p1])
}

// Instances of one projection share model-space references and visible fragments.
#[derive(Default)]
pub(super) struct ProjectionTargets {
    targets: BTreeMap<(TopoId, AnchorKind), [[f64; 2]; 2]>,
    straight_edges: BTreeMap<TopoId, ProjectedStraightEdge>,
    arcs: BTreeMap<TopoId, ProjectedArc>,
    circles: Vec<(Vec2, f64)>,
    hole_patterns: HolePatterns,
    /// Selectable centerline axes (hole rows/columns and view symmetry axes).
    centerline_axes: BTreeMap<TopoId, ProjectedStraightEdge>,
    projected_circles: BTreeMap<TopoId, ProjectedCircle>,
    /// Circle IDs that bound a hole (rather than an outer contour or a boss).
    hole_circles: BTreeSet<TopoId>,
    cylinders: BTreeMap<TopoId, ProjectedCylinder>,
    spheres: BTreeSet<TopoId>,
    corners: BTreeMap<TopoId, [Vec2; 2]>,
    small_fillet_corners: BTreeMap<TopoId, Vec2>,
    section_hole_links: BTreeMap<TopoId, SectionHoleLink>,
    /// Face IDs visible on this view, for validating surface leader targets.
    faces: BTreeSet<TopoId>,
}

impl ProjectionTargets {
    /// Clip visible geometry and selectable anchors to a circular region in model coordinates.
    /// Underlying geometric definitions (`endpoints`, `center`, `radius`, `axis_origin`, `axis_dir`)
    /// stay unclipped so nominal dimensions remain exact at any scale.
    pub(super) fn clipped_to_circle(&self, center: Vec2, radius: f64) -> Self {
        let inside = |p: [f64; 2]| libm::hypot(p[0] - center.x, p[1] - center.y) <= radius;
        let inside_v = |p: Vec2| libm::hypot(p.x - center.x, p.y - center.y) <= radius;
        let clip_list =
            |segs: &[[Vec2; 2]]| -> Vec<[Vec2; 2]> { segs.iter().filter_map(|&[a, b]| clip_segment_to_circle(a, b, center, radius)).collect() };
        let mut straight_edges = BTreeMap::new();
        for (&id, edge) in &self.straight_edges {
            let visible = clip_list(&edge.visible);
            if !visible.is_empty() {
                straight_edges.insert(id, ProjectedStraightEdge { endpoints: edge.endpoints, visible });
            }
        }
        let mut arcs = BTreeMap::new();
        for (&id, arc) in &self.arcs {
            let visible = clip_list(&arc.visible);
            if !visible.is_empty() {
                arcs.insert(id, ProjectedArc { center: arc.center, radius: arc.radius, start: arc.start, sweep: arc.sweep, visible });
            }
        }
        let mut centerline_axes = BTreeMap::new();
        for (&id, edge) in &self.centerline_axes {
            let visible = clip_list(&edge.visible);
            if !visible.is_empty() {
                centerline_axes.insert(id, ProjectedStraightEdge { endpoints: edge.endpoints, visible });
            }
        }
        let mut projected_circles = BTreeMap::new();
        for (&id, circle) in &self.projected_circles {
            let visible = clip_list(&circle.visible);
            if !visible.is_empty() || inside_v(circle.center) {
                projected_circles.insert(id, ProjectedCircle { center: circle.center, radius: circle.radius, visible });
            }
        }
        let mut cylinders = BTreeMap::new();
        for (&id, cyl) in &self.cylinders {
            let s0 = clip_list(&cyl.visible_sides[0]);
            let s1 = clip_list(&cyl.visible_sides[1]);
            if !s0.is_empty() || !s1.is_empty() {
                cylinders.insert(
                    id,
                    ProjectedCylinder { axis_origin: cyl.axis_origin, axis_dir: cyl.axis_dir, radius: cyl.radius, visible_sides: [s0, s1] },
                );
            }
        }
        let mut targets = BTreeMap::new();
        for (&(id, kind), &pts) in &self.targets {
            let keep = match kind {
                AnchorKind::Edge | AnchorKind::Bend => clip_segment_to_circle(Vec2::from(pts[0]), Vec2::from(pts[1]), center, radius).is_some(),
                _ => inside(pts[0]),
            };
            if keep {
                targets.insert((id, kind), pts);
            }
        }
        let corners = self.corners.iter().filter(|(_, pts)| inside_v(pts[0]) || inside_v(pts[1])).map(|(&id, &pts)| (id, pts)).collect();
        let small_fillet_corners = self.small_fillet_corners.iter().filter(|(_, p)| inside_v(**p)).map(|(&id, &p)| (id, p)).collect();
        let circles = self.circles.iter().copied().filter(|(c, _)| inside_v(*c)).collect();
        let hole_circles = self.hole_circles.iter().copied().filter(|id| projected_circles.contains_key(id)).collect();
        let spheres = self.spheres.iter().copied().filter(|id| projected_circles.contains_key(id) || arcs.contains_key(id)).collect();
        let section_hole_links =
            self.section_hole_links.iter().filter(|(id, _)| cylinders.contains_key(id)).map(|(&id, l)| (id, l.clone())).collect();
        Self {
            targets,
            straight_edges,
            arcs,
            circles,
            hole_patterns: HolePatterns::default(),
            centerline_axes,
            projected_circles,
            hole_circles,
            cylinders,
            spheres,
            corners,
            small_fillet_corners,
            section_hole_links,
            faces: self.faces.clone(),
        }
    }

    pub(super) fn clipped_to_polygon(&self, poly: &[Vec2], keep_inside: bool) -> Self {
        let keep_pt = |p: Vec2| super::point_in_polygon(p, poly) == keep_inside;
        let clip_list = |segs: &[[Vec2; 2]]| -> Vec<[Vec2; 2]> {
            segs.iter()
                .flat_map(
                    |&[a, b]| {
                        if keep_inside { super::clip_segment_to_polygon(a, b, poly) } else { super::clip_segment_outside_polygon(a, b, poly) }
                    },
                )
                .collect()
        };
        let mut straight_edges = BTreeMap::new();
        for (&id, edge) in &self.straight_edges {
            let visible = clip_list(&edge.visible);
            if !visible.is_empty() {
                straight_edges.insert(id, ProjectedStraightEdge { endpoints: edge.endpoints, visible });
            }
        }
        let mut arcs = BTreeMap::new();
        for (&id, arc) in &self.arcs {
            let visible = clip_list(&arc.visible);
            if !visible.is_empty() {
                arcs.insert(id, ProjectedArc { center: arc.center, radius: arc.radius, start: arc.start, sweep: arc.sweep, visible });
            }
        }
        let mut centerline_axes = BTreeMap::new();
        for (&id, edge) in &self.centerline_axes {
            let visible = clip_list(&edge.visible);
            if !visible.is_empty() {
                centerline_axes.insert(id, ProjectedStraightEdge { endpoints: edge.endpoints, visible });
            }
        }
        let mut projected_circles = BTreeMap::new();
        for (&id, circle) in &self.projected_circles {
            let visible = clip_list(&circle.visible);
            if !visible.is_empty() || keep_pt(circle.center) {
                projected_circles.insert(id, ProjectedCircle { center: circle.center, radius: circle.radius, visible });
            }
        }
        let mut cylinders = BTreeMap::new();
        for (&id, cyl) in &self.cylinders {
            let s0 = clip_list(&cyl.visible_sides[0]);
            let s1 = clip_list(&cyl.visible_sides[1]);
            if !s0.is_empty() || !s1.is_empty() {
                cylinders.insert(
                    id,
                    ProjectedCylinder { axis_origin: cyl.axis_origin, axis_dir: cyl.axis_dir, radius: cyl.radius, visible_sides: [s0, s1] },
                );
            }
        }
        let mut targets = BTreeMap::new();
        for (&(id, kind), &pts) in &self.targets {
            let keep = match kind {
                AnchorKind::Edge | AnchorKind::Bend => {
                    let a = Vec2::from(pts[0]);
                    let b = Vec2::from(pts[1]);
                    if keep_inside {
                        !super::clip_segment_to_polygon(a, b, poly).is_empty()
                    } else {
                        !super::clip_segment_outside_polygon(a, b, poly).is_empty()
                    }
                }
                _ => keep_pt(Vec2::from(pts[0])),
            };
            if keep {
                targets.insert((id, kind), pts);
            }
        }
        let corners = self.corners.iter().filter(|(_, pts)| keep_pt(pts[0]) || keep_pt(pts[1])).map(|(&id, &pts)| (id, pts)).collect();
        let small_fillet_corners = self.small_fillet_corners.iter().filter(|(_, p)| keep_pt(**p)).map(|(&id, &p)| (id, p)).collect();
        let circles = self.circles.iter().copied().filter(|(c, _)| keep_pt(*c)).collect();
        let hole_circles = self.hole_circles.iter().copied().filter(|id| projected_circles.contains_key(id)).collect();
        let spheres = self.spheres.iter().copied().filter(|id| projected_circles.contains_key(id) || arcs.contains_key(id)).collect();
        let section_hole_links =
            self.section_hole_links.iter().filter(|(id, _)| cylinders.contains_key(id)).map(|(&id, l)| (id, l.clone())).collect();
        Self {
            targets,
            straight_edges,
            arcs,
            circles,
            hole_patterns: if keep_inside { HolePatterns::default() } else { self.hole_patterns.clone() },
            centerline_axes,
            projected_circles,
            hole_circles,
            cylinders,
            spheres,
            corners,
            small_fillet_corners,
            section_hole_links,
            faces: self.faces.clone(),
        }
    }

    pub(super) fn merged_with_local_section(&self, section: &Self, poly: &[Vec2]) -> Self {
        let mut out = self.clipped_to_polygon(poly, false);
        let inner = section.clipped_to_polygon(poly, true);
        for (id, edge) in inner.straight_edges {
            out.straight_edges.entry(id).and_modify(|e| e.visible.extend_from_slice(&edge.visible)).or_insert(edge);
        }
        for (id, edge) in inner.centerline_axes {
            out.centerline_axes.entry(id).and_modify(|e| e.visible.extend_from_slice(&edge.visible)).or_insert(edge);
        }
        for (id, arc) in inner.arcs {
            out.arcs.entry(id).and_modify(|a| a.visible.extend_from_slice(&arc.visible)).or_insert(arc);
        }
        for (id, circle) in inner.projected_circles {
            out.projected_circles.entry(id).and_modify(|c| c.visible.extend_from_slice(&circle.visible)).or_insert(circle);
        }
        let projected = &out.projected_circles;
        out.hole_circles.retain(|id| projected.contains_key(id));
        let inner_holes: Vec<TopoId> = inner.hole_circles.iter().copied().filter(|id| projected.contains_key(id)).collect();
        out.hole_circles.extend(inner_holes);
        for (id, cyl) in inner.cylinders {
            out.cylinders
                .entry(id)
                .and_modify(|c| {
                    c.visible_sides[0].extend_from_slice(&cyl.visible_sides[0]);
                    c.visible_sides[1].extend_from_slice(&cyl.visible_sides[1]);
                })
                .or_insert(cyl);
        }
        for (k, v) in inner.targets {
            out.targets.entry(k).or_insert(v);
        }
        for (id, pts) in inner.corners {
            out.corners.entry(id).or_insert(pts);
        }
        for (id, p) in inner.small_fillet_corners {
            out.small_fillet_corners.entry(id).or_insert(p);
        }
        out.circles.extend(inner.circles);
        out.spheres.extend(inner.spheres);
        for (id, link) in inner.section_hole_links {
            out.section_hole_links.entry(id).or_insert(link);
        }
        out.faces.extend(inner.faces);
        out
    }

    /// Clips targets and visible segments to the complement of `x_breaks` and `y_breaks`,
    /// keeping `hole_patterns` intact so hidden holes remain part of their group (GOST 2.307 cl. 5.48).
    pub(super) fn clipped_to_breaks(&self, x_breaks: &[(f64, f64)], y_breaks: &[(f64, f64)]) -> Self {
        let is_hidden_val = |v: f64, breaks: &[(f64, f64)]| breaks.iter().any(|&(s, e)| v > s && v < e);
        let is_hidden_pt = |p: [f64; 2]| is_hidden_val(p[0], x_breaks) || is_hidden_val(p[1], y_breaks);
        let clip_seg = |[a, b]: [Vec2; 2]| -> Vec<[Vec2; 2]> {
            let mut ts: Vec<f64> = vec![0.0, 1.0];
            for (axis, breaks) in [(0usize, x_breaks), (1usize, y_breaks)] {
                let (v0, v1) = if axis == 0 { (a.x, b.x) } else { (a.y, b.y) };
                let dv = v1 - v0;
                if dv == 0.0 {
                    continue;
                }
                for &(s, e) in breaks {
                    for bound in [s, e] {
                        let t = (bound - v0) / dv;
                        if t > 0.0 && t < 1.0 {
                            ts.push(t);
                        }
                    }
                }
            }
            ts.sort_by(f64::total_cmp);
            ts.dedup_by(|x, y| (*x - *y).abs() <= 1e-12);
            let mut out = Vec::new();
            for w in ts.windows(2) {
                let tmid = 0.5 * (w[0] + w[1]);
                let mid = [a.x + (b.x - a.x) * tmid, a.y + (b.y - a.y) * tmid];
                if !is_hidden_pt(mid) {
                    let p0 = if w[0] == 0.0 { a } else { Vec2::new(a.x + (b.x - a.x) * w[0], a.y + (b.y - a.y) * w[0]) };
                    let p1 = if w[1] == 1.0 { b } else { Vec2::new(a.x + (b.x - a.x) * w[1], a.y + (b.y - a.y) * w[1]) };
                    if p0 != p1 {
                        out.push([p0, p1]);
                    }
                }
            }
            out
        };

        let mut straight_edges = BTreeMap::new();
        for (&id, edge) in &self.straight_edges {
            let visible: Vec<[Vec2; 2]> = edge.visible.iter().flat_map(|&s| clip_seg(s)).collect();
            if !visible.is_empty() {
                straight_edges.insert(id, ProjectedStraightEdge { endpoints: edge.endpoints, visible });
            }
        }
        let mut centerline_axes = BTreeMap::new();
        for (&id, edge) in &self.centerline_axes {
            let visible: Vec<[Vec2; 2]> = edge.visible.iter().flat_map(|&s| clip_seg(s)).collect();
            if !visible.is_empty() {
                centerline_axes.insert(id, ProjectedStraightEdge { endpoints: edge.endpoints, visible });
            }
        }
        let mut targets = BTreeMap::new();
        for (&(id, kind), &pts) in &self.targets {
            if kind == AnchorKind::Edge {
                if straight_edges.contains_key(&id) || centerline_axes.contains_key(&id) {
                    targets.insert((id, kind), pts);
                }
            } else if !is_hidden_pt(pts[0]) && !is_hidden_pt(pts[1]) {
                targets.insert((id, kind), pts);
            }
        }
        let mut projected_circles = BTreeMap::new();
        for (&id, circle) in &self.projected_circles {
            if !is_hidden_pt(circle.center.into()) {
                let visible: Vec<[Vec2; 2]> = circle.visible.iter().flat_map(|&s| clip_seg(s)).collect();
                projected_circles.insert(id, ProjectedCircle { center: circle.center, radius: circle.radius, visible });
            }
        }
        let circles: Vec<(Vec2, f64)> = self.circles.iter().copied().filter(|&(c, _)| !is_hidden_pt(c.into())).collect();
        let hole_circles = self.hole_circles.iter().copied().filter(|id| projected_circles.contains_key(id)).collect();
        let mut arcs = BTreeMap::new();
        for (&id, arc) in &self.arcs {
            if arc.visible.is_empty() {
                if !is_hidden_pt(arc.center.into()) {
                    arcs.insert(id, ProjectedArc { center: arc.center, radius: arc.radius, start: arc.start, sweep: arc.sweep, visible: Vec::new() });
                }
            } else {
                let visible: Vec<[Vec2; 2]> = arc.visible.iter().flat_map(|&s| clip_seg(s)).collect();
                if !visible.is_empty() {
                    arcs.insert(id, ProjectedArc { center: arc.center, radius: arc.radius, start: arc.start, sweep: arc.sweep, visible });
                }
            }
        }
        let mut cylinders = BTreeMap::new();
        for (&id, cyl) in &self.cylinders {
            let sides: [Vec<[Vec2; 2]>; 2] = std::array::from_fn(|i| cyl.visible_sides[i].iter().flat_map(|&s| clip_seg(s)).collect());
            if !sides[0].is_empty() || !sides[1].is_empty() {
                cylinders
                    .insert(id, ProjectedCylinder { axis_origin: cyl.axis_origin, axis_dir: cyl.axis_dir, radius: cyl.radius, visible_sides: sides });
            }
        }
        let corners = self
            .corners
            .iter()
            .filter(|(_, pts)| !is_hidden_pt(pts[0].into()) && !is_hidden_pt(pts[1].into()))
            .map(|(&id, &pts)| (id, pts))
            .collect();
        let small_fillet_corners = self.small_fillet_corners.iter().filter(|(_, p)| !is_hidden_pt((**p).into())).map(|(&id, &p)| (id, p)).collect();
        let spheres = self.spheres.iter().copied().filter(|id| projected_circles.contains_key(id)).collect();
        let section_hole_links =
            self.section_hole_links.iter().filter(|(id, _)| cylinders.contains_key(id)).map(|(&id, link)| (id, link.clone())).collect();
        Self {
            targets,
            straight_edges,
            arcs,
            circles,
            hole_patterns: self.hole_patterns.clone(),
            centerline_axes,
            projected_circles,
            hole_circles,
            cylinders,
            spheres,
            corners,
            small_fillet_corners,
            section_hole_links,
            faces: self.faces.clone(),
        }
    }

    /// Rough retained size of the dynamic target tables and visible fragments for cache limits.
    pub(super) fn estimated_bytes(&self) -> usize {
        let line = std::mem::size_of::<[Vec2; 2]>();
        let edge_bytes = |edge: &ProjectedStraightEdge| std::mem::size_of::<ProjectedStraightEdge>() + edge.visible.len() * line;
        let circle_bytes = |circle: &ProjectedCircle| std::mem::size_of::<ProjectedCircle>() + circle.visible.len() * line;
        let arc_bytes = |arc: &ProjectedArc| std::mem::size_of::<ProjectedArc>() + arc.visible.len() * line;
        let cylinder_bytes = |cylinder: &ProjectedCylinder| {
            std::mem::size_of::<ProjectedCylinder>() + cylinder.visible_sides.iter().map(|side| side.len() * line).sum::<usize>()
        };
        let mut bytes = std::mem::size_of::<Self>() + 128;
        bytes += self.targets.len() * (std::mem::size_of::<(TopoId, AnchorKind)>() + std::mem::size_of::<[[f64; 2]; 2]>() + 32);
        bytes += self.straight_edges.values().map(|edge| edge_bytes(edge) + std::mem::size_of::<TopoId>() + 32).sum::<usize>();
        bytes += self.centerline_axes.values().map(|edge| edge_bytes(edge) + std::mem::size_of::<TopoId>() + 32).sum::<usize>();
        bytes += self.arcs.values().map(|arc| arc_bytes(arc) + std::mem::size_of::<TopoId>() + 32).sum::<usize>();
        bytes += self.circles.len() * std::mem::size_of::<(Vec2, f64)>();
        bytes += self.projected_circles.values().map(|circle| circle_bytes(circle) + std::mem::size_of::<TopoId>() + 32).sum::<usize>();
        bytes += self.hole_circles.len() * (std::mem::size_of::<TopoId>() + 16);
        bytes += self.cylinders.values().map(|cylinder| cylinder_bytes(cylinder) + std::mem::size_of::<TopoId>() + 32).sum::<usize>();
        bytes += self.spheres.len() * (std::mem::size_of::<TopoId>() + 16);
        bytes += self.corners.len() * (std::mem::size_of::<TopoId>() + std::mem::size_of::<[Vec2; 2]>() + 32);
        bytes += self.small_fillet_corners.len() * (std::mem::size_of::<TopoId>() + std::mem::size_of::<Vec2>() + 32);
        bytes += self.hole_patterns.rings.len() * (std::mem::size_of::<TopoId>() + std::mem::size_of::<PitchCircle>() + 32)
            + self
                .hole_patterns
                .rings
                .values()
                .map(|ring| (ring.angles.len() * std::mem::size_of::<f64>()) + ring.axis_ids.len() * std::mem::size_of::<TopoId>())
                .sum::<usize>();
        bytes += self.hole_patterns.axes.values().map(|edge| edge_bytes(edge) + std::mem::size_of::<TopoId>() + 32).sum::<usize>();
        bytes +=
            self.hole_patterns.axis_rings.len() * (std::mem::size_of::<TopoId>() + std::mem::size_of::<TopoId>() + std::mem::size_of::<usize>() + 32);
        bytes += self.hole_patterns.radial.len() * (std::mem::size_of::<[u64; 2]>() + std::mem::size_of::<f64>() + 32);
        bytes += self.hole_patterns.counts.len() * (std::mem::size_of::<TopoId>() + std::mem::size_of::<u32>() + 32);
        bytes += self.hole_patterns.centers.len() * (std::mem::size_of::<[u64; 2]>() + std::mem::size_of::<Option<usize>>() + 32);
        bytes += self.hole_patterns.grids.len() * std::mem::size_of::<[Vec<f64>; 2]>()
            + self
                .hole_patterns
                .grids
                .iter()
                .map(|grid| grid.iter().map(|axis| axis.len() * std::mem::size_of::<f64>()).sum::<usize>())
                .sum::<usize>();
        bytes
    }
}

/// Registers selectable anchors of a straight edge and its endpoints as shared vertices.
fn insert_straight_edge(
    targets: &mut BTreeMap<(TopoId, AnchorKind), [[f64; 2]; 2]>,
    vertex_points: &mut BTreeSet<[u64; 2]>,
    id: TopoId,
    [start, end]: [Vec2; 2],
) {
    let middle = Vec2::new((start.x + end.x) * 0.5, (start.y + end.y) * 0.5);
    targets.entry((id, AnchorKind::Start)).or_insert([start.into(); 2]);
    targets.entry((id, AnchorKind::End)).or_insert([end.into(); 2]);
    targets.entry((id, AnchorKind::Edge)).or_insert([start.into(), end.into()]);
    targets.entry((id, AnchorKind::Middle)).or_insert([middle.into(); 2]);
    for (index, point) in [start, end].into_iter().enumerate() {
        let key = [coordinate_key(point.x), coordinate_key(point.y)];
        if vertex_points.insert(key) {
            let vertex = TopoId::derive("drawing.vertex").id(id).index(index as u64).finish();
            targets.insert((vertex, AnchorKind::Vertex), [point.into(); 2]);
        }
    }
}

/// Origin-derived ID and canonical orientation of an undirected section contour line.
/// Reversed duplicates share the ID and are deduplicated by the caller.
fn section_edge_line([a, b]: [Vec2; 2]) -> Option<(TopoId, [Vec2; 2])> {
    if a == b {
        return None;
    }
    let key = |point: Vec2| [coordinate_key(point.x), coordinate_key(point.y)];
    let (ka, kb) = (key(a), key(b));
    let ([start, end], [lo, hi]) = if ka <= kb { ([a, b], [ka, kb]) } else { ([b, a], [kb, ka]) };
    let id = TopoId::derive("drawing.section.edge").index(lo[0]).index(lo[1]).index(hi[0]).index(hi[1]).finish();
    Some((id, [start, end]))
}

fn flat_faces(flat: &Flat) -> BTreeSet<TopoId> {
    let mut faces = BTreeSet::new();
    faces.extend(flat.home);
    faces.extend(flat.ids.iter().copied());
    faces.extend(flat.bend_centers.iter().map(|bend| bend.face));
    faces.extend(flat.bend_ids.iter().copied());
    faces
}

/// Selectable points and straight bend axes. Positions are in model or blank millimetres.
#[derive(Clone)]
pub struct DimensionGeometry {
    data: std::sync::Arc<ProjectionTargets>,
    // A known asymmetric cut must not regain a 45° label from its projection.
    chamfer_legs: BTreeMap<TopoId, Option<f64>>,
    pub(super) transform: super::ViewTransform,
    pub(super) style: DimensionStyle,
    pub(super) smart: SmartDimensionRules,
    pub(super) leaders: LeaderStyle,
    pub(super) roughness: mcadr_drawing::sheet::RoughnessStyle,
    pub(super) tolerance_style: mcadr_drawing::sheet::ToleranceStyle,
    pub(super) roughness_sign_width_mm: f64,
    pub(super) automation: DrawingAutomationSettings,
    pub(super) reference_dim: ReferenceDimStyle,
    dim_line: ResolvedLayer,
    arrow: ResolvedLayer,
    ext_line: ResolvedLayer,
    centerline: ResolvedLayer,
    text_style: TextStyle,
}

struct ResolvedRoughnessTarget {
    point: Option<[f64; 2]>,
    boundary: Vec<[f64; 2]>,
    force_leader: bool,
}

impl DimensionGeometry {
    pub(super) fn label_style(&self, all_dimensions_reference: bool) -> DimensionLabelStyle {
        self.reference_dim.label_style(&self.automation.reference_suffix, all_dimensions_reference)
    }

    pub(super) fn flat(flat: &Flat, transform: super::ViewTransform, template: &StandardTemplate, text_style: TextStyle) -> Self {
        let mut targets = BTreeMap::new();
        let mut corners = BTreeMap::new();
        let mut small_fillet_corners = BTreeMap::new();
        let mut arcs = BTreeMap::new();
        let mut circles = Vec::new();
        let mut projected_circles = BTreeMap::new();
        let mut insert = |id, kind, points| {
            // An ambiguous topology reference cannot be picked or silently rebound.
            targets.entry((id, kind)).and_modify(|points| *points = None).or_insert(Some(points));
        };
        let mut hole_circles = BTreeSet::new();
        for (index, (&id, piece)) in flat.ids.iter().zip(&flat.pieces).enumerate() {
            match *piece {
                FlatPiece::Line(start, end) => {
                    insert(id, AnchorKind::Start, [start.into(); 2]);
                    insert(id, AnchorKind::End, [end.into(); 2]);
                    if start != end {
                        insert(id, AnchorKind::Edge, [start.into(), end.into()]);
                    }
                }
                FlatPiece::Arc { center, radius, start, end } => {
                    insert(id, AnchorKind::Center, [center.into(); 2]);
                    let sweep = (end - start).rem_euclid(std::f64::consts::TAU);
                    let arc = ProjectedArc { center, radius, start, sweep, visible: Vec::new() };
                    arcs.entry(id).and_modify(|arc| *arc = None).or_insert(Some(arc));
                }
                FlatPiece::Circle { center, radius } => {
                    insert(id, AnchorKind::Center, [center.into(); 2]);
                    circles.push((center, radius));
                    projected_circles.insert(id, ProjectedCircle { center, radius, visible: Vec::new() });
                    if !flat.outer.contains(&index) {
                        hole_circles.insert(id);
                    }
                }
                _ => {}
            }
            for (kind, point) in TANGENCIES.into_iter().zip(piece.circular_extrema()) {
                if let Some(point) = point {
                    insert(id, kind, [point.into(); 2]);
                }
            }
        }
        let outer = flat.outer.clone();
        for (index, ends) in outer.clone().zip(&flat.ends) {
            if outer.len() < 3 || !matches!(flat.pieces[index], FlatPiece::Arc { .. }) {
                continue;
            }
            let before = if index == outer.start { outer.end - 1 } else { index - 1 };
            let after = if index + 1 == outer.end { outer.start } else { index + 1 };
            let side = |i| {
                let FlatPiece::Line(a, b) = flat.pieces[i] else { return None };
                match (ends.contains(&a), ends.contains(&b)) {
                    (false, true) => Some([a, b]),
                    (true, false) => Some([b, a]),
                    _ => None,
                }
            };
            if let (Some(a), Some(b)) = (side(before), side(after))
                && let Some((point, ends)) = rounded_corner([a, b])
            {
                let arc_id = flat.ids[index];
                let id = corner_id(arc_id, [flat.ids[before], flat.ids[after]]);
                insert(id, AnchorKind::RoundedCorner, [point.into(); 2]);
                corners.insert(id, ends);
                if let FlatPiece::Arc { radius, .. } = flat.pieces[index]
                    && radius <= 1.0
                {
                    small_fillet_corners.insert(arc_id, point);
                }
            }
        }
        // Split bends (e.g. two tabs separated by a V-notch on one bend) emit multiple collinear
        // segments with the same bend face TopoId. Merge collinear segments into one span while
        // keeping all visible pieces for hit-testing; non-collinear duplicates remain ambiguous.
        let mut bend_segments: BTreeMap<TopoId, Option<Vec<[Vec2; 2]>>> = BTreeMap::new();
        let seg_len = |p: Vec2, q: Vec2| libm::hypot(q.x - p.x, q.y - p.y);
        let mut add_bend = |id: TopoId, ends: [Vec2; 2]| {
            if seg_len(ends[0], ends[1]) == 0.0 {
                return;
            }
            match bend_segments.entry(id) {
                std::collections::btree_map::Entry::Vacant(slot) => {
                    slot.insert(Some(vec![ends]));
                }
                std::collections::btree_map::Entry::Occupied(mut slot) => {
                    if let Some(segs) = slot.get_mut() {
                        let [a, b] = segs[0];
                        let dir_len = seg_len(a, b);
                        let on_line = |p: Vec2| {
                            let scale = dir_len * seg_len(a, p).max(dir_len);
                            mcadr_ops::within_rounding(orient2d_det(a, b, p), scale)
                        };
                        if parallel2d(a, b, ends[0], ends[1]) && on_line(ends[0]) && on_line(ends[1]) {
                            segs.push(ends);
                        } else {
                            *slot.get_mut() = None;
                        }
                    }
                }
            }
        };
        for bend in &flat.bend_centers {
            add_bend(bend.face, bend.ends);
        }
        for (index, piece) in flat.bend_curves.iter().enumerate() {
            if let (Some(id), FlatPiece::Line(start, end)) = (flat.bend_curve_id(index), piece) {
                add_bend(id, [*start, *end]);
            }
        }
        drop(insert);
        let mut bend_visible: BTreeMap<TopoId, Vec<[Vec2; 2]>> = BTreeMap::new();
        for (id, segs) in bend_segments {
            let Some(segs) = segs else {
                targets.insert((id, AnchorKind::Bend), None);
                continue;
            };
            let origin = segs[0][0];
            let dx = segs[0][1].x - origin.x;
            let dy = segs[0][1].y - origin.y;
            let mut min_t = f64::INFINITY;
            let mut max_t = f64::NEG_INFINITY;
            let mut min_pt = origin;
            let mut max_pt = segs[0][1];
            for &[p0, p1] in &segs {
                for p in [p0, p1] {
                    let t = (p.x - origin.x) * dx + (p.y - origin.y) * dy;
                    if t < min_t {
                        min_t = t;
                        min_pt = p;
                    }
                    if t > max_t {
                        max_t = t;
                        max_pt = p;
                    }
                }
            }
            targets.entry((id, AnchorKind::Bend)).and_modify(|points| *points = None).or_insert(Some([min_pt.into(), max_pt.into()]));
            targets.entry((id, AnchorKind::Edge)).and_modify(|points| *points = None).or_insert(Some([min_pt.into(), max_pt.into()]));
            bend_visible.insert(id, segs);
        }
        let targets: BTreeMap<_, _> = targets.into_iter().filter_map(|(key, points)| Some((key, points?))).collect();
        let straight_edges = targets
            .iter()
            .filter_map(|(&(id, kind), &[from, to])| {
                let ends = match kind {
                    AnchorKind::Start => [from, targets.get(&(id, AnchorKind::End))?[0]],
                    AnchorKind::Bend => [from, to],
                    _ => return None,
                };
                (ends[0] != ends[1]).then(|| {
                    let endpoints = ends.map(Vec2::from);
                    let visible =
                        if kind == AnchorKind::Bend { bend_visible.get(&id).cloned().unwrap_or_else(|| vec![endpoints]) } else { vec![endpoints] };
                    (id, ProjectedStraightEdge { endpoints, visible })
                })
            })
            .collect();
        let arc_list: Vec<(Vec2, f64)> = arcs.values().flatten().map(|arc| (arc.center, arc.radius)).collect();
        Self {
            chamfer_legs: BTreeMap::new(),
            data: std::sync::Arc::new(ProjectionTargets {
                targets,
                straight_edges,
                arcs: arcs.into_iter().filter_map(|(id, arc)| Some((id, arc?))).collect(),
                hole_patterns: HolePatterns::detect(
                    flat.pieces.iter().enumerate().filter_map(|(i, piece)| {
                        let FlatPiece::Circle { center, radius } = *piece else { return None };
                        (!flat.outer.contains(&i)).then(|| (None, flat.ids[i], center, radius))
                    }),
                    &circles,
                    &arc_list,
                ),
                centerline_axes: BTreeMap::new(),
                circles,
                projected_circles,
                hole_circles,
                cylinders: BTreeMap::new(),
                spheres: BTreeSet::new(),
                corners,
                small_fillet_corners,
                section_hole_links: BTreeMap::new(),
                faces: flat_faces(flat),
            }),
            transform,
            style: template.dimensions,
            smart: template.smart_dimensions,
            leaders: template.leaders,
            roughness: template.roughness,
            tolerance_style: template.tolerance.clone(),
            roughness_sign_width_mm: template.resolved_layer(template.roughness.sign_element).width_mm,
            automation: template.automation.clone(),
            reference_dim: template.reference_dim.clone(),
            dim_line: template.resolved_layer(DrawingElement::DimensionLine),
            arrow: template.resolved_layer(DrawingElement::DimensionArrow),
            ext_line: template.resolved_layer(DrawingElement::ExtensionLine),
            centerline: template.resolved_layer(DrawingElement::Centerline),
            text_style: TextStyle { bold: template.dimensions.bold, ..text_style },
        }
    }

    fn centerline_axis_id(tag: &str, face: Option<TopoId>, orientation: usize, fixed: f64) -> TopoId {
        TopoId::derive(tag).id(face.unwrap_or(TopoId(0))).index(orientation as u64).index(coordinate_key(fixed)).finish()
    }

    fn build_centerline_axes(
        projection: &OrthographicProjection,
        symmetry: Option<(super::SymmetryAxes, Vec2, Vec2)>,
    ) -> BTreeMap<TopoId, ProjectedStraightEdge> {
        let mut out = BTreeMap::new();
        let symmetry_axes = symmetry.map(|(axes, _, _)| axes).unwrap_or_default();
        let tolerance = |a: f64, b: f64| (a - b).abs() <= 1e-6 * a.abs().max(b.abs()).max(1.0);
        let mut rows: BTreeMap<(TopoId, u64), Vec<(f64, f64)>> = BTreeMap::new();
        let mut columns: BTreeMap<(TopoId, u64), Vec<(f64, f64)>> = BTreeMap::new();
        for (&circle_id, &face) in &projection.hole_faces {
            let Some(circle) = projection.projected_circles.get(&circle_id) else { continue };
            rows.entry((face, coordinate_key(circle.center.y))).or_default().push((circle.center.x, circle.radius));
            columns.entry((face, coordinate_key(circle.center.x))).or_default().push((circle.center.y, circle.radius));
        }
        for ((face, y_key), items) in rows {
            let y = f64::from_bits(y_key);
            if symmetry_axes.horizontal_y.is_some_and(|hy| tolerance(hy, y)) {
                continue;
            }
            let left = items.iter().map(|&(x, r)| x - r).fold(f64::INFINITY, f64::min);
            let right = items.iter().map(|&(x, r)| x + r).fold(f64::NEG_INFINITY, f64::max);
            if !(left.is_finite() && right.is_finite() && left < right) {
                continue;
            }
            let endpoints = [Vec2::new(left, y), Vec2::new(right, y)];
            let id = Self::centerline_axis_id("drawing.centerline.axis", Some(face), 0, y);
            out.insert(id, ProjectedStraightEdge { endpoints, visible: vec![endpoints] });
        }
        for ((face, x_key), items) in columns {
            let x = f64::from_bits(x_key);
            if symmetry_axes.vertical_x.is_some_and(|vx| tolerance(vx, x)) {
                continue;
            }
            let bottom = items.iter().map(|&(y, r)| y - r).fold(f64::INFINITY, f64::min);
            let top = items.iter().map(|&(y, r)| y + r).fold(f64::NEG_INFINITY, f64::max);
            if !(bottom.is_finite() && top.is_finite() && bottom < top) {
                continue;
            }
            let endpoints = [Vec2::new(x, bottom), Vec2::new(x, top)];
            let id = Self::centerline_axis_id("drawing.centerline.axis", Some(face), 1, x);
            out.insert(id, ProjectedStraightEdge { endpoints, visible: vec![endpoints] });
        }
        if let Some((axes, minimum, maximum)) = symmetry {
            if let Some(x) = axes.vertical_x
                && minimum.y < maximum.y
            {
                let endpoints = [Vec2::new(x, minimum.y), Vec2::new(x, maximum.y)];
                let id = Self::centerline_axis_id("drawing.symmetry.axis", None, 1, x);
                out.insert(id, ProjectedStraightEdge { endpoints, visible: vec![endpoints] });
            }
            if let Some(y) = axes.horizontal_y
                && minimum.x < maximum.x
            {
                let endpoints = [Vec2::new(minimum.x, y), Vec2::new(maximum.x, y)];
                let id = Self::centerline_axis_id("drawing.symmetry.axis", None, 0, y);
                out.insert(id, ProjectedStraightEdge { endpoints, visible: vec![endpoints] });
            }
        }
        out
    }

    pub(super) fn projection_targets(
        projection: &mut OrthographicProjection,
        symmetry: Option<(super::SymmetryAxes, Vec2, Vec2)>,
    ) -> std::sync::Arc<ProjectionTargets> {
        let mut straight_edges = std::mem::take(&mut projection.straight_edges);
        straight_edges.extend(std::mem::take(&mut projection.outline_edges));
        let line_ends: BTreeSet<[u64; 2]> =
            straight_edges.values().flat_map(|edge| edge.endpoints).map(|point| [coordinate_key(point.x), coordinate_key(point.y)]).collect();
        let mut targets: BTreeMap<(TopoId, AnchorKind), [[f64; 2]; 2]> = projection
            .vertices
            .iter()
            .filter(|(_, point)| line_ends.contains(&[coordinate_key(point.x), coordinate_key(point.y)]))
            .map(|(&id, &point)| ((id, AnchorKind::Vertex), [point.into(); 2]))
            .chain(projection.arc_centers.iter().map(|(&id, &point)| ((id, AnchorKind::Center), [point.into(); 2])))
            .collect();
        for (&id, points) in &projection.arc_tangencies {
            for (kind, point) in TANGENCIES.into_iter().zip(*points) {
                if let Some(point) = point {
                    targets.insert((id, kind), [point.into(); 2]);
                }
            }
        }
        let mut corners = BTreeMap::new();
        let mut small_fillet_corners = BTreeMap::new();
        for (&id, &sides) in &projection.rounded_sides {
            if let Some((point, ends)) = rounded_corner(sides.map(|(_, points)| points)) {
                let corner = corner_id(id, sides.map(|(side, _)| side));
                targets.insert((corner, AnchorKind::RoundedCorner), [point.into(); 2]);
                corners.insert(corner, ends);
                if projection.arcs.get(&id).is_some_and(|arc| arc.radius <= 1.0) {
                    small_fillet_corners.insert(id, point);
                }
            }
        }
        for (&id, corner) in &projection.tangent_corners {
            targets.insert((id, AnchorKind::RoundedCorner), [corner.corner.into(); 2]);
            corners.insert(id, corner.ends);
        }
        let mut vertex_points: BTreeSet<[u64; 2]> = targets
            .iter()
            .filter(|((_, kind), _)| *kind == AnchorKind::Vertex)
            .map(|(_, [point, _])| [coordinate_key(point[0]), coordinate_key(point[1])])
            .collect();
        let mut add_line = |id: TopoId, endpoints: [Vec2; 2]| {
            insert_straight_edge(&mut targets, &mut vertex_points, id, endpoints);
        };
        for (&id, edge) in &straight_edges {
            add_line(id, edge.endpoints);
        }
        let arc_list: Vec<(Vec2, f64)> = projection.arcs.values().map(|arc| (arc.center, arc.radius)).collect();
        let hole_circles: BTreeSet<TopoId> = projection.hole_faces.keys().copied().collect();
        let hole_patterns = HolePatterns::detect(
            projection.hole_faces.iter().map(|(&id, &face)| {
                let circle = &projection.projected_circles[&id];
                (Some(face), id, circle.center, circle.radius)
            }),
            &projection.circles,
            &arc_list,
        );
        for (&id, axis) in &hole_patterns.axes {
            add_line(id, axis.endpoints);
        }
        let centerline_axes = Self::build_centerline_axes(projection, symmetry);
        for (&id, axis) in &centerline_axes {
            targets.entry((id, AnchorKind::Edge)).or_insert([axis.endpoints[0].into(), axis.endpoints[1].into()]);
        }
        for (&id, circle) in &projection.projected_circles {
            targets.entry((id, AnchorKind::Center)).or_insert([circle.center.into(); 2]);
            let cardinals = [
                (AnchorKind::TangentLeft, Vec2::new(circle.center.x - circle.radius, circle.center.y)),
                (AnchorKind::TangentRight, Vec2::new(circle.center.x + circle.radius, circle.center.y)),
                (AnchorKind::TangentBottom, Vec2::new(circle.center.x, circle.center.y - circle.radius)),
                (AnchorKind::TangentTop, Vec2::new(circle.center.x, circle.center.y + circle.radius)),
            ];
            for (kind, point) in cardinals {
                targets.entry((id, kind)).or_insert([point.into(); 2]);
            }
        }
        std::sync::Arc::new(ProjectionTargets {
            targets,
            straight_edges,
            arcs: std::mem::take(&mut projection.arcs),
            circles: projection.circles.clone(),
            hole_patterns,
            centerline_axes,
            projected_circles: std::mem::take(&mut projection.projected_circles),
            hole_circles,
            cylinders: std::mem::take(&mut projection.cylinders),
            spheres: std::mem::take(&mut projection.spheres),
            corners,
            small_fillet_corners,
            section_hole_links: BTreeMap::new(),
            faces: std::mem::take(&mut projection.visible_faces),
        })
    }

    pub(super) fn section(
        lines_in: &[[Vec2; 2]],
        cylinders_in: &[SectionCylinderView],
        parent_view: Option<(DimensionView, &DimensionGeometry)>,
        transform: super::ViewTransform,
        template: &StandardTemplate,
        text_style: TextStyle,
    ) -> Self {
        let mut cylinders = BTreeMap::new();
        let mut section_hole_links = BTreeMap::new();
        let mut straight_edges = BTreeMap::new();
        let mut targets = BTreeMap::new();
        let mut vertex_points = BTreeSet::new();
        for &segment in lines_in {
            let Some((id, endpoints)) = section_edge_line(segment) else { continue };
            if straight_edges.contains_key(&id) {
                continue;
            }
            straight_edges.insert(id, ProjectedStraightEdge { endpoints, visible: vec![endpoints] });
            insert_straight_edge(&mut targets, &mut vertex_points, id, endpoints);
        }
        for cyl in cylinders_in {
            if !cyl.through_axis || !cyl.radius.is_finite() || cyl.radius <= 0.0 {
                continue;
            }
            let axis_dir = cyl.axis_dir;
            let normal = Vec2::new(-axis_dir.y, axis_dir.x);
            let side_for = |sign: f64| {
                let p0 = Vec2::new(
                    cyl.axis_origin.x + axis_dir.x * cyl.y_span[0] + normal.x * sign * cyl.radius,
                    cyl.axis_origin.y + axis_dir.y * cyl.y_span[0] + normal.y * sign * cyl.radius,
                );
                let p1 = Vec2::new(
                    cyl.axis_origin.x + axis_dir.x * cyl.y_span[1] + normal.x * sign * cyl.radius,
                    cyl.axis_origin.y + axis_dir.y * cyl.y_span[1] + normal.y * sign * cyl.radius,
                );
                vec![[p0, p1]]
            };
            cylinders.insert(
                cyl.id,
                ProjectedCylinder { axis_origin: cyl.axis_origin, axis_dir, radius: cyl.radius, visible_sides: [side_for(-1.0), side_for(1.0)] },
            );
            if cyl.internal
                && let Some((parent_key, parent_geom)) = parent_view
            {
                let mut found: Option<(TopoId, Vec<HoleGroupCandidate>)> = None;
                for &rim_id in &cyl.rim_circle_ids {
                    if parent_geom.data.projected_circles.contains_key(&rim_id) {
                        let candidates = parent_geom.hole_group_candidates_for_circle(rim_id);
                        if !candidates.is_empty() {
                            found = Some((rim_id, candidates));
                            break;
                        }
                    }
                }
                if let Some((parent_circle_id, candidates)) = found {
                    section_hole_links.insert(cyl.id, SectionHoleLink { cylinder_id: cyl.id, parent_view: parent_key, parent_circle_id, candidates });
                }
            }
        }
        let faces: BTreeSet<TopoId> = cylinders_in.iter().flat_map(|cyl| cyl.face_ids.iter().copied()).collect();
        Self {
            chamfer_legs: BTreeMap::new(),
            data: std::sync::Arc::new(ProjectionTargets { targets, straight_edges, cylinders, section_hole_links, faces, ..Default::default() }),
            transform,
            style: template.dimensions,
            smart: template.smart_dimensions,
            leaders: template.leaders,
            roughness: template.roughness,
            tolerance_style: template.tolerance.clone(),
            roughness_sign_width_mm: template.resolved_layer(template.roughness.sign_element).width_mm,
            automation: template.automation.clone(),
            reference_dim: template.reference_dim.clone(),
            dim_line: template.resolved_layer(DrawingElement::DimensionLine),
            arrow: template.resolved_layer(DrawingElement::DimensionArrow),
            ext_line: template.resolved_layer(DrawingElement::ExtensionLine),
            centerline: template.resolved_layer(DrawingElement::Centerline),
            text_style: TextStyle { bold: template.dimensions.bold, ..text_style },
        }
    }

    pub fn section_hole_link(&self, cylinder_id: TopoId) -> Option<&SectionHoleLink> {
        self.data.section_hole_links.get(&cylinder_id)
    }

    pub fn hole_group_candidates_for_circle(&self, circle_id: TopoId) -> Vec<HoleGroupCandidate> {
        let Some(group_ids) = self.data.hole_patterns.member_groups.get(&circle_id) else {
            return Vec::new();
        };
        group_ids
            .iter()
            .filter_map(|group_id| {
                let group = self.data.hole_patterns.groups.get(group_id)?;
                Some(HoleGroupCandidate {
                    group_id: group.id,
                    count: group.count,
                    diameter_mm: group.radius * 2.0,
                    pitch_diameter_mm: group.pitch_radius.map(|r| r * 2.0),
                    kind: group.kind,
                    members: group.members.clone(),
                })
            })
            .collect()
    }

    /// Paper-space circle geometry for highlighting a hole on its parent view.
    pub fn projected_circle_paper(&self, id: TopoId) -> Option<Geometry> {
        let circle = self.data.projected_circles.get(&id)?;
        Some(Geometry::Arc {
            center: self.transform.paper(circle.center.into()),
            radius_mm: circle.radius / self.transform.scale,
            start_rad: 0.0,
            sweep_rad: std::f64::consts::TAU,
        })
    }

    pub(super) fn orthographic(
        data: std::sync::Arc<ProjectionTargets>,
        transform: super::ViewTransform,
        template: &StandardTemplate,
        text_style: TextStyle,
    ) -> Self {
        Self {
            chamfer_legs: BTreeMap::new(),
            data,
            transform,
            style: template.dimensions,
            smart: template.smart_dimensions,
            leaders: template.leaders,
            roughness: template.roughness,
            tolerance_style: template.tolerance.clone(),
            roughness_sign_width_mm: template.resolved_layer(template.roughness.sign_element).width_mm,
            automation: template.automation.clone(),
            reference_dim: template.reference_dim.clone(),
            dim_line: template.resolved_layer(DrawingElement::DimensionLine),
            arrow: template.resolved_layer(DrawingElement::DimensionArrow),
            ext_line: template.resolved_layer(DrawingElement::ExtensionLine),
            centerline: template.resolved_layer(DrawingElement::Centerline),
            text_style: TextStyle { bold: template.dimensions.bold, ..text_style },
        }
    }

    pub(super) fn clipped_to_circle(&self, center: Vec2, radius: f64, transform: super::ViewTransform) -> Self {
        Self {
            data: std::sync::Arc::new(self.data.clipped_to_circle(center, radius)),
            chamfer_legs: self.chamfer_legs.clone(),
            transform,
            style: self.style,
            smart: self.smart,
            leaders: self.leaders,
            roughness: self.roughness,
            tolerance_style: self.tolerance_style.clone(),
            roughness_sign_width_mm: self.roughness_sign_width_mm,
            automation: self.automation.clone(),
            reference_dim: self.reference_dim.clone(),
            dim_line: self.dim_line,
            arrow: self.arrow,
            ext_line: self.ext_line,
            centerline: self.centerline,
            text_style: self.text_style.clone(),
        }
    }

    pub(super) fn clipped_to_polygon(&self, poly: &[Vec2], transform: super::ViewTransform) -> Self {
        Self {
            data: std::sync::Arc::new(self.data.clipped_to_polygon(poly, true)),
            chamfer_legs: self.chamfer_legs.clone(),
            transform,
            style: self.style,
            smart: self.smart,
            leaders: self.leaders,
            roughness: self.roughness,
            tolerance_style: self.tolerance_style.clone(),
            roughness_sign_width_mm: self.roughness_sign_width_mm,
            automation: self.automation.clone(),
            reference_dim: self.reference_dim.clone(),
            dim_line: self.dim_line,
            arrow: self.arrow,
            ext_line: self.ext_line,
            centerline: self.centerline,
            text_style: self.text_style.clone(),
        }
    }

    pub(super) fn merged_with_local_section(&self, section: &ProjectionTargets, poly: &[Vec2]) -> Self {
        Self {
            data: std::sync::Arc::new(self.data.merged_with_local_section(section, poly)),
            chamfer_legs: self.chamfer_legs.clone(),
            transform: self.transform.clone(),
            style: self.style,
            smart: self.smart,
            leaders: self.leaders,
            roughness: self.roughness,
            tolerance_style: self.tolerance_style.clone(),
            roughness_sign_width_mm: self.roughness_sign_width_mm,
            automation: self.automation.clone(),
            reference_dim: self.reference_dim.clone(),
            dim_line: self.dim_line,
            arrow: self.arrow,
            ext_line: self.ext_line,
            centerline: self.centerline,
            text_style: self.text_style.clone(),
        }
    }

    pub(super) fn with_breaks(&self, x_breaks: &[(f64, f64)], y_breaks: &[(f64, f64)], transform: super::ViewTransform) -> Self {
        Self {
            data: std::sync::Arc::new(self.data.clipped_to_breaks(x_breaks, y_breaks)),
            chamfer_legs: self.chamfer_legs.clone(),
            transform,
            style: self.style,
            smart: self.smart,
            leaders: self.leaders,
            roughness: self.roughness,
            tolerance_style: self.tolerance_style.clone(),
            roughness_sign_width_mm: self.roughness_sign_width_mm,
            automation: self.automation.clone(),
            reference_dim: self.reference_dim.clone(),
            dim_line: self.dim_line,
            arrow: self.arrow,
            ext_line: self.ext_line,
            centerline: self.centerline,
            text_style: self.text_style.clone(),
        }
    }

    pub fn text_style(&self) -> &TextStyle {
        &self.text_style
    }

    pub(super) fn with_number_tolerance(&self, mut layout: DimensionLayout) -> DimensionLayout {
        layout.number = layout.number.with_tolerance_style(self.tolerance_style.clone());
        layout
    }

    pub(super) fn straight_edges_map(&self) -> &BTreeMap<TopoId, ProjectedStraightEdge> {
        &self.data.straight_edges
    }

    pub(super) fn arcs_map(&self) -> &BTreeMap<TopoId, ProjectedArc> {
        &self.data.arcs
    }

    /// Smart dimension rules inherited from the sheet standard.
    pub fn smart_dimension_rules(&self) -> SmartDimensionRules {
        self.smart
    }

    pub(super) fn width_mm(&self) -> f64 {
        self.dim_line.width_mm
    }

    pub(super) fn centerline(&self) -> ResolvedLayer {
        self.centerline
    }

    fn apply_dimension_layers(&self, strokes: &mut [Stroke<'static>]) {
        for stroke in strokes {
            let layer = match stroke.element {
                DrawingElement::ExtensionLine => self.ext_line,
                DrawingElement::DimensionArrow => self.arrow,
                DrawingElement::DimensionLine => self.dim_line,
                _ => continue,
            };
            if !stroke.round_caps && !matches!(stroke.geometry, Geometry::Triangle { .. }) {
                stroke.width_mm = layer.width_mm;
                stroke.dash_mm = layer.dash_mm;
            }
        }
    }

    pub(super) fn hole_centers<'a>(&'a self, faces: &'a BTreeMap<TopoId, TopoId>) -> impl Iterator<Item = (Option<TopoId>, Vec2)> + 'a {
        faces.iter().map(|(id, &face)| (Some(face), self.data.projected_circles[id].center))
    }

    pub(super) fn rings(&self) -> impl Iterator<Item = &PitchCircle> {
        self.data.hole_patterns.rings.values()
    }

    pub(super) fn radial_angle(&self, key: &[u64; 2]) -> Option<f64> {
        self.data.hole_patterns.radial.get(key).copied()
    }

    pub(super) fn circles(&self) -> &[(Vec2, f64)] {
        &self.data.circles
    }

    pub(super) fn circle_radius_at(&self, point: [f64; 2]) -> Option<f64> {
        self.data.circles.iter().find_map(|&(center, radius)| (self.transform.paper(center.into()) == point).then_some(radius))
    }

    pub(super) fn grid_pitch(&self, d: &DrawingDimension) -> Option<(usize, f64)> {
        if d.square || d.from_zero || d.anchors.iter().any(|a| a.kind != AnchorKind::Center) {
            return None;
        }
        self.data.hole_patterns.pitch([self.anchor_point(&d.anchors[0])?, self.anchor_point(&d.anchors[1])?], d.direction)
    }

    pub(super) fn angular_pitch(&self, d: &AngularDimension) -> Option<(usize, f64)> {
        if d.from_zero {
            return None;
        }
        let [a, b] = d.edges.each_ref().map(|edge| {
            let id = TopoId::parse(edge)?;
            self.data.hole_patterns.axis_rings.get(&id).copied()
        });
        let (ring_id, ia) = a?;
        let (other_ring, ib) = b?;
        if ring_id != other_ring {
            return None;
        }
        let ring = self.data.hole_patterns.rings.get(&ring_id)?;
        if !ring.partial || !(ring.step.is_finite() && ring.step > 0.0) {
            return None;
        }
        let line = self.resolve_angle(d)?;
        let sweep = line.sweep_rad.abs();
        let k = (sweep / ring.step).round();
        if !(k.is_finite() && k >= 2.0) {
            return None;
        }
        let k = k as usize;
        let expected = k as f64 * ring.step;
        if !mcadr_ops::within_rounding(sweep - expected, expected.min(sweep)) {
            return None;
        }
        let (i, j) = (ia.min(ib), ia.max(ib));
        if j - i != k {
            return None;
        }
        let span = ring.angles.get(j)? - ring.angles.get(i)?;
        if !mcadr_ops::within_rounding(span - sweep, span.min(sweep)) {
            return None;
        }
        for idx in (i + 1)..j {
            let axis = ring.axis_ids.get(idx)?;
            if !self.data.hole_patterns.axes.contains_key(axis) {
                return None;
            }
        }
        Some((k, ring.step))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn layout_lines(
        &self,
        pitch: Option<(usize, f64)>,
        note: Option<&str>,
        line: &DimensionLine,
        ends: [DimensionEnd; 2],
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
        labels: &DimensionLabelStyle,
    ) -> DimensionLayout {
        let start = strokes.len();
        let layout = if let Some((count, step)) = pitch {
            let prefix = format!("{count}×{}=", self.style.format_length(step));
            line.layout_with_prefix_and_note_styled(&prefix, note, ends, self.style, self.dim_line.width_mm, &self.text_style, face, strokes, labels)
        } else {
            line.layout_with_note_styled(note, ends, self.style, self.dim_line.width_mm, &self.text_style, face, strokes, labels)
        };
        self.apply_dimension_layers(&mut strokes[start..]);
        self.with_number_tolerance(layout)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn layout_angle(
        &self,
        pitch: Option<(usize, f64)>,
        note: Option<&str>,
        line: &AngularLine,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
        labels: &DimensionLabelStyle,
    ) -> DimensionLayout {
        let start = strokes.len();
        let layout = if let Some((count, step)) = pitch {
            let prefix = format!("{count}×{}=", angle_text(step));
            line.layout_with_prefix_and_note_styled(&prefix, note, self.style, self.dim_line.width_mm, &self.text_style, face, strokes, labels)
        } else {
            line.layout_with_prefix_and_note_styled("", note, self.style, self.dim_line.width_mm, &self.text_style, face, strokes, labels)
        };
        self.apply_dimension_layers(&mut strokes[start..]);
        self.with_number_tolerance(layout)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn layout_arc_length(
        &self,
        line: &ArcLengthLine,
        note: Option<&str>,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
        labels: &DimensionLabelStyle,
    ) -> DimensionLayout {
        let start = strokes.len();
        let layout = line.layout_with_note_styled(note, self.style, self.dim_line.width_mm, &self.text_style, face, strokes, labels);
        self.apply_dimension_layers(&mut strokes[start..]);
        self.with_number_tolerance(layout)
    }

    pub fn arc_targets(&self) -> impl Iterator<Item = (TopoId, Geometry)> + '_ {
        let arcs = self.data.arcs.iter().flat_map(|(&id, arc)| {
            let exact = arc.visible.is_empty().then(|| Geometry::Arc {
                center: self.transform.paper(arc.center.into()),
                radius_mm: arc.radius / self.transform.scale,
                start_rad: arc.start,
                sweep_rad: arc.sweep,
            });
            let visible = arc.visible.iter().map(|segment| {
                let [from, to] = segment.map(|point| self.transform.paper(point.into()));
                Geometry::Line { from, to }
            });
            exact.into_iter().chain(visible).map(move |geometry| (id, geometry))
        });
        let spheres = self.data.spheres.iter().filter_map(|&id| {
            let circle = self.data.projected_circles.get(&id)?;
            Some((
                id,
                Geometry::Arc {
                    center: self.transform.paper(circle.center.into()),
                    radius_mm: circle.radius / self.transform.scale,
                    start_rad: 0.0,
                    sweep_rad: std::f64::consts::TAU,
                },
            ))
        });
        arcs.chain(spheres)
    }

    pub(super) fn resolve_arc_length(&self, dimension: &ArcLengthDimension) -> Option<ArcLengthLine> {
        use std::f64::consts::TAU;
        let id = TopoId::parse(&dimension.arc)?;
        if let Some(circle) = self.data.projected_circles.get(&id)
            && !self.data.arcs.contains_key(&id)
        {
            let center = self.transform.paper(circle.center.into());
            let [dx, dy] = std::array::from_fn(|i| dimension.placement[i] - center[i]);
            let radius_mm = libm::hypot(dx, dy);
            let source_radius_mm = circle.radius / self.transform.scale;
            let nominal_mm = circle.radius * TAU;
            if radius_mm == 0.0 || radius_mm == source_radius_mm || !(radius_mm * TAU).is_finite() || nominal_mm <= 0.0 {
                return None;
            }
            let concentric = self.data.arcs.values().any(|other| other.center == circle.center && other.radius != circle.radius)
                || self.data.circles.iter().any(|&(c, r)| c == circle.center && r != circle.radius);
            return Some(ArcLengthLine {
                center,
                radius_mm,
                source_radius_mm,
                start_rad: 0.0,
                sweep_rad: TAU,
                nominal_mm,
                concentric,
                reference: dimension.reference,
                role: dimension.role,
                qualifier: dimension.qualifier,
                tolerance: dimension.tolerance.clone(),
            });
        }
        let arc = self.data.arcs.get(&id)?;
        let center = self.transform.paper(arc.center.into());
        let [dx, dy] = std::array::from_fn(|i| dimension.placement[i] - center[i]);
        let radius_mm = libm::hypot(dx, dy);
        let source_radius_mm = arc.radius / self.transform.scale;
        let nominal_mm = arc.radius * arc.sweep;
        if radius_mm == 0.0 || radius_mm == source_radius_mm || !(radius_mm * arc.sweep).is_finite() || !nominal_mm.is_finite() || nominal_mm <= 0.0 {
            return None;
        }
        let concentric = self.data.arcs.values().any(|other| other.center == arc.center && other.radius != arc.radius)
            || self.data.circles.iter().any(|&(center, radius)| center == arc.center && radius != arc.radius);
        Some(ArcLengthLine {
            center,
            radius_mm,
            source_radius_mm,
            start_rad: arc.start,
            sweep_rad: arc.sweep,
            nominal_mm,
            concentric,
            reference: dimension.reference,
            role: dimension.role,
            qualifier: dimension.qualifier,
            tolerance: dimension.tolerance.clone(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn layout_radius(
        &self,
        line: &RadiusLine,
        note: Option<&str>,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
        labels: &DimensionLabelStyle,
    ) -> DimensionLayout {
        let start = strokes.len();
        let layout = line.layout_with_note_styled(note, self.style, self.dim_line.width_mm, &self.text_style, face, strokes, labels);
        self.apply_dimension_layers(&mut strokes[start..]);
        self.with_number_tolerance(layout)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn layout_shared_radius(
        &self,
        line: &SharedRadiusLine,
        note: Option<&str>,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
        labels: &DimensionLabelStyle,
    ) -> DimensionLayout {
        let start = strokes.len();
        let layout =
            line.layout_with_leaders_and_note_styled(note, self.style, self.leaders, self.dim_line.width_mm, &self.text_style, face, strokes, labels);
        self.apply_dimension_layers(&mut strokes[start..]);
        self.with_number_tolerance(layout)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn layout_diameter(
        &self,
        line: &DiameterLine,
        sphere: SpherePrefix,
        holes: Option<u32>,
        note: Option<&str>,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
        labels: &DimensionLabelStyle,
    ) -> DimensionLayout {
        let start = strokes.len();
        let layout = if let Some(count) = holes {
            line.layout_holes_with_leaders_and_note_styled(
                count,
                note,
                self.style,
                self.leaders,
                self.dim_line.width_mm,
                &self.text_style,
                face,
                strokes,
                labels,
            )
        } else {
            line.layout_with_note_styled(sphere, note, self.style, self.dim_line.width_mm, &self.text_style, face, strokes, labels)
        };
        self.apply_dimension_layers(&mut strokes[start..]);
        self.with_number_tolerance(layout)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn layout_slope(
        &self,
        line: &SlopeLine,
        format: SlopeFormat,
        note: Option<&str>,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
        labels: &DimensionLabelStyle,
    ) -> Option<DimensionLayout> {
        let start = strokes.len();
        let layout = line.layout_with_note_styled(format, note, self.style, self.dim_line.width_mm, &self.text_style, face, strokes, labels)?;
        self.apply_dimension_layers(&mut strokes[start..]);
        Some(self.with_number_tolerance(layout))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn layout_chamfer(
        &self,
        line: &ChamferCallout,
        note: Option<&str>,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
        labels: &DimensionLabelStyle,
    ) -> DimensionLayout {
        let start = strokes.len();
        let layout = line.layout_with_note_styled(note, self.style, self.dim_line.width_mm, &self.text_style, face, strokes, labels);
        self.apply_dimension_layers(&mut strokes[start..]);
        self.with_number_tolerance(layout)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn layout_rect_section(
        &self,
        line: &RectSectionLine,
        note: Option<&str>,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
        labels: &DimensionLabelStyle,
    ) -> DimensionLayout {
        let start = strokes.len();
        let layout = line.layout_with_note_styled(note, self.style, self.dim_line.width_mm, &self.text_style, face, strokes, labels);
        self.apply_dimension_layers(&mut strokes[start..]);
        self.with_number_tolerance(layout)
    }

    /// Selects a ray through the visible portion nearest the pointer.
    /// Circular track for rotating a radius or diameter dimension around its arc or circle.
    pub fn curve_rotation(&self, dimension: &DrawingAnnotation) -> Option<CurveRotation> {
        use std::f64::consts::TAU;

        match dimension {
            DrawingAnnotation::Radius(dimension) if dimension.shared_arcs.is_empty() => {
                let id = TopoId::parse(&dimension.arc)?;
                if let Some(circle) = self.data.projected_circles.get(&id)
                    && !self.data.arcs.contains_key(&id)
                {
                    return Some(CurveRotation { center: self.transform.paper(circle.center.into()), sweep: TAU, full_circle: true });
                }
                let arc = self.data.arcs.get(&id)?;
                (arc.sweep > 0.0).then(|| CurveRotation { center: self.transform.paper(arc.center.into()), sweep: arc.sweep, full_circle: false })
            }
            DrawingAnnotation::Diameter(dimension) if matches!(dimension.diameter_style, DiameterStyle::Inside | DiameterStyle::Broken) => {
                let id = TopoId::parse(&dimension.diameter_target)?;
                if let Some(circle) = self.data.projected_circles.get(&id)
                    && !self.data.arcs.contains_key(&id)
                {
                    return Some(CurveRotation { center: self.transform.paper(circle.center.into()), sweep: TAU, full_circle: true });
                }
                if dimension.diameter_style != DiameterStyle::Broken {
                    return None;
                }
                let arc = self.data.arcs.get(&id)?;
                (arc.sweep > 0.0).then(|| CurveRotation { center: self.transform.paper(arc.center.into()), sweep: arc.sweep, full_circle: false })
            }
            _ => None,
        }
    }

    pub fn radius_fraction(&self, id: TopoId, point: [f64; 2]) -> Option<f64> {
        let local = self.transform.local(point);
        if let Some(arc) = self.data.arcs.get(&id) {
            return arc_fraction(arc, local.into());
        }
        if let Some(circle) = self.data.projected_circles.get(&id) {
            let (dx, dy) = (local[0] - circle.center.x, local[1] - circle.center.y);
            if dx == 0.0 && dy == 0.0 {
                return Some(0.0);
            }
            return Some(libm::atan2(dy, dx).rem_euclid(std::f64::consts::TAU) / std::f64::consts::TAU);
        }
        None
    }

    pub fn arc_radius(&self, id: TopoId) -> Option<f64> {
        self.data.arcs.get(&id).map(|arc| arc.radius).or_else(|| self.data.projected_circles.get(&id).map(|circle| circle.radius))
    }

    pub fn small_fillet_corner(&self, id: TopoId) -> Option<Vec2> {
        self.data.small_fillet_corners.get(&id).copied()
    }

    pub fn resolve_shared_radius(&self, dimension: &RadiusDimension) -> Option<SharedRadiusLine> {
        if dimension.shared_arcs.is_empty() || !dimension.placement.iter().all(|x| x.is_finite()) {
            return None;
        }
        let primary = RadiusAnchor { arc: dimension.arc.clone(), fraction: dimension.fraction };
        let mut tips = Vec::with_capacity(1 + dimension.shared_arcs.len());
        let mut expected_radius = None;
        for anchor in std::iter::once(&primary).chain(&dimension.shared_arcs) {
            let id = TopoId::parse(&anchor.arc)?;
            if !(0.0..=1.0).contains(&anchor.fraction) {
                return None;
            }
            let tip = if let Some(arc) = self.data.arcs.get(&id) {
                let radius_mm = arc.radius / self.transform.scale;
                if !(radius_mm.is_finite() && radius_mm > 0.0) {
                    return None;
                }
                match expected_radius {
                    None => expected_radius = Some(arc.radius),
                    Some(r0) if (arc.radius - r0).abs() > 1e-6 * r0.max(1.0) => return None,
                    Some(_) => {}
                }
                if let Some(&corner) = self.data.small_fillet_corners.get(&id) {
                    self.transform.paper(corner.into())
                } else {
                    let angle = arc.start + anchor.fraction * arc.sweep;
                    let (sin, cos) = libm::sincos(angle);
                    let fraction = if arc.visible.is_empty() {
                        anchor.fraction
                    } else {
                        let source = Vec2::new(arc.center.x + arc.radius * cos, arc.center.y + arc.radius * sin);
                        arc_fraction(arc, source)?
                    };
                    let (sin, cos) = libm::sincos(arc.start + fraction * arc.sweep);
                    let center = self.transform.paper(arc.center.into());
                    [center[0] + cos * radius_mm, center[1] + sin * radius_mm]
                }
            } else {
                let circle = self.data.projected_circles.get(&id)?;
                let radius_mm = circle.radius / self.transform.scale;
                if !(radius_mm.is_finite() && radius_mm > 0.0) {
                    return None;
                }
                match expected_radius {
                    None => expected_radius = Some(circle.radius),
                    Some(r0) if (circle.radius - r0).abs() > 1e-6 * r0.max(1.0) => return None,
                    Some(_) => {}
                }
                let (sin, cos) = libm::sincos(anchor.fraction * std::f64::consts::TAU);
                let center = self.transform.paper(circle.center.into());
                [center[0] + cos * radius_mm, center[1] + sin * radius_mm]
            };
            tips.push(tip);
        }
        Some(SharedRadiusLine {
            tips,
            placement: dimension.placement,
            nominal_mm: expected_radius?,
            reference: dimension.reference,
            role: dimension.role,
            qualifier: dimension.qualifier,
            tolerance: dimension.tolerance.clone(),
        })
    }

    pub(super) fn resolve_radius(&self, dimension: &RadiusDimension) -> Option<RadiusLine> {
        if !dimension.shared_arcs.is_empty() {
            return None;
        }
        if !(0.0..=1.0).contains(&dimension.fraction) || !dimension.placement.iter().all(|x| x.is_finite()) {
            return None;
        }
        let id = TopoId::parse(&dimension.arc)?;
        if let Some(circle) = self.data.projected_circles.get(&id)
            && !self.data.arcs.contains_key(&id)
        {
            let radius_mm = circle.radius / self.transform.scale;
            if !(radius_mm.is_finite() && radius_mm > 0.0)
                || (dimension.line_style == RadiusStyle::Jogged && radius_mm <= self.style.arrow_length_mm + self.text_style.height_mm)
            {
                return None;
            }
            let (sin, cos) = libm::sincos(dimension.fraction * std::f64::consts::TAU);
            return Some(RadiusLine {
                center: self.transform.paper(circle.center.into()),
                radius_mm,
                direction: [cos, sin],
                placement: dimension.placement,
                nominal_mm: circle.radius,
                line_style: dimension.line_style,
                corner: None,
                sphere: dimension.sphere,
                reference: dimension.reference,
                role: dimension.role,
                qualifier: dimension.qualifier,
                tolerance: dimension.tolerance.clone(),
            });
        }
        let arc = self.data.arcs.get(&id)?;
        let radius_mm = arc.radius / self.transform.scale;
        if !(radius_mm.is_finite() && radius_mm > 0.0)
            || (dimension.line_style == RadiusStyle::Jogged && radius_mm <= self.style.arrow_length_mm + self.text_style.height_mm)
        {
            return None;
        }
        let angle = arc.start + dimension.fraction * arc.sweep;
        let (sin, cos) = libm::sincos(angle);
        let fraction = if arc.visible.is_empty() {
            dimension.fraction
        } else {
            let source = Vec2::new(arc.center.x + arc.radius * cos, arc.center.y + arc.radius * sin);
            arc_fraction(arc, source)?
        };
        let (sin, cos) = libm::sincos(arc.start + fraction * arc.sweep);
        Some(RadiusLine {
            center: self.transform.paper(arc.center.into()),
            radius_mm,
            direction: [cos, sin],
            placement: dimension.placement,
            nominal_mm: arc.radius,
            line_style: dimension.line_style,
            corner: self.data.small_fillet_corners.get(&id).map(|&p| self.transform.paper(p.into())),
            sphere: dimension.sphere,
            reference: dimension.reference,
            role: dimension.role,
            qualifier: dimension.qualifier,
            tolerance: dimension.tolerance.clone(),
        })
    }

    fn diameter_circle(&self, id: TopoId, style: DiameterStyle) -> Option<&ProjectedCircle> {
        self.data.projected_circles.get(&id).or_else(|| {
            if style != DiameterStyle::Inside {
                return None;
            }
            Some(&self.data.hole_patterns.rings.get(&id)?.circle)
        })
    }

    pub fn diameter_targets(&self, style: DiameterStyle) -> Vec<(TopoId, Geometry)> {
        let mut out = Vec::new();
        if matches!(style, DiameterStyle::Inside | DiameterStyle::Outside | DiameterStyle::Broken | DiameterStyle::Holes) {
            let rings = self.data.hole_patterns.rings.iter().filter(|_| style == DiameterStyle::Inside).map(|(id, r)| (id, &r.circle));
            for (&id, circle) in self.data.projected_circles.iter().chain(rings) {
                if style == DiameterStyle::Holes && !self.data.hole_patterns.counts.contains_key(&id) {
                    continue;
                }
                out.push((
                    id,
                    Geometry::Arc {
                        center: self.transform.paper(circle.center.into()),
                        radius_mm: circle.radius / self.transform.scale,
                        start_rad: 0.0,
                        sweep_rad: std::f64::consts::TAU,
                    },
                ));
            }
        }
        if matches!(style, DiameterStyle::Outside | DiameterStyle::Stepped | DiameterStyle::Broken) {
            for (&id, cyl) in &self.data.cylinders {
                for segment in cyl.visible_sides.iter().flatten() {
                    let [from, to] = segment.map(|point| self.transform.paper(point.into()));
                    out.push((id, Geometry::Line { from, to }));
                }
            }
        }
        if style == DiameterStyle::Holes {
            for (&id, link) in &self.data.section_hole_links {
                if link.candidates.is_empty() {
                    continue;
                }
                if let Some(cyl) = self.data.cylinders.get(&id) {
                    for segment in cyl.visible_sides.iter().flatten() {
                        let [from, to] = segment.map(|point| self.transform.paper(point.into()));
                        out.push((id, Geometry::Line { from, to }));
                    }
                }
            }
        }
        if style == DiameterStyle::Broken {
            out.extend(self.arc_targets());
        }
        out
    }

    pub fn diameter_fraction(&self, id: TopoId, style: DiameterStyle, point: [f64; 2]) -> Option<f64> {
        use std::f64::consts::TAU;

        let local = Vec2::from(self.transform.local(point));
        if let Some(circle) = self.diameter_circle(id, style)
            && matches!(style, DiameterStyle::Inside | DiameterStyle::Outside | DiameterStyle::Broken | DiameterStyle::Holes)
        {
            let (dx, dy) = (local.x - circle.center.x, local.y - circle.center.y);
            if dx == 0.0 && dy == 0.0 {
                return Some(0.0);
            }
            return Some(libm::atan2(dy, dx).rem_euclid(TAU) / TAU);
        }
        if style == DiameterStyle::Broken
            && let Some(arc) = self.data.arcs.get(&id)
        {
            return arc_fraction(arc, local);
        }
        if matches!(style, DiameterStyle::Outside | DiameterStyle::Stepped | DiameterStyle::Holes | DiameterStyle::Broken)
            && let Some(cyl) = self.data.cylinders.get(&id)
        {
            let (min_t, max_t) = cylinder_axial_bounds(cyl)?;
            if max_t <= min_t {
                return Some(0.5);
            }
            let t = (local.x - cyl.axis_origin.x) * cyl.axis_dir.x + (local.y - cyl.axis_origin.y) * cyl.axis_dir.y;
            return Some(((t - min_t) / (max_t - min_t)).clamp(0.0, 1.0));
        }
        None
    }

    pub(super) fn hole_count(&self, d: &DiameterDimension) -> Option<u32> {
        let id = TopoId::parse(&d.diameter_target)?;
        if let Some(count) = self.data.hole_patterns.counts.get(&id).copied() {
            return Some(count);
        }
        let link = self.data.section_hole_links.get(&id)?;
        if let Some(group_str) = d.hole_group.as_deref() {
            let group_id = TopoId::parse(group_str)?;
            if let Some(candidate) = link.candidates.iter().find(|c| c.group_id == group_id) {
                return Some(candidate.count);
            }
            // Member-derived group ids change when a row's hole count changes. A
            // single remaining group on the link keeps the saved callout attached.
            return (link.candidates.len() == 1).then(|| link.candidates[0].count);
        }
        (link.candidates.len() == 1).then(|| link.candidates[0].count)
    }

    pub(super) fn resolve_diameter(&self, dimension: &DiameterDimension) -> Option<DiameterLine> {
        use std::f64::consts::TAU;

        if !(0.0..=1.0).contains(&dimension.fraction) || !dimension.placement.iter().all(|x| x.is_finite()) {
            return None;
        }
        let id = TopoId::parse(&dimension.diameter_target)?;
        match dimension.diameter_style {
            DiameterStyle::Inside | DiameterStyle::Holes => {
                if let Some(circle) = self.diameter_circle(id, dimension.diameter_style) {
                    let radius_mm = circle.radius / self.transform.scale;
                    if !(radius_mm.is_finite() && radius_mm > 0.0) {
                        return None;
                    }
                    let (sin, cos) = libm::sincos(dimension.fraction * TAU);
                    return Some(DiameterLine::Inside {
                        center: self.transform.paper(circle.center.into()),
                        radius_mm,
                        direction: [cos, sin],
                        placement: dimension.placement,
                        nominal_mm: circle.radius * 2.0,
                        reference: dimension.reference,
                        role: dimension.role,
                        qualifier: dimension.qualifier,
                        tolerance: dimension.tolerance.clone(),
                    });
                }
                if dimension.diameter_style == DiameterStyle::Holes
                    && let Some(cyl) = self.data.cylinders.get(&id)
                {
                    let (min_t, max_t) = cylinder_axial_bounds(cyl)?;
                    let t = min_t + dimension.fraction * (max_t - min_t);
                    let normal = Vec2::new(-cyl.axis_dir.y, cyl.axis_dir.x);
                    let mid = Vec2::new(cyl.axis_origin.x + cyl.axis_dir.x * t, cyl.axis_origin.y + cyl.axis_dir.y * t);
                    let anchors =
                        [-1.0, 1.0].map(|sign| self.transform.paper([mid.x + normal.x * sign * cyl.radius, mid.y + normal.y * sign * cyl.radius]));
                    let direction = if normal.x.abs() > 1.0 - 1e-6 {
                        LinearDirection::Horizontal
                    } else if normal.y.abs() > 1.0 - 1e-6 {
                        LinearDirection::Vertical
                    } else {
                        LinearDirection::Aligned
                    };
                    return Some(DiameterLine::Outside(LinearDimension {
                        anchors,
                        direction,
                        placement: dimension.placement,
                        nominal_mm: cyl.radius * 2.0,
                        mark: LinearMark::Plain,
                        reference: dimension.reference,
                        role: dimension.role,
                        qualifier: dimension.qualifier,
                        label_offset: dimension.label_offset,
                        number_placement: NumberPlacement::Auto,
                        tolerance: dimension.tolerance.clone(),
                    }));
                }
                None
            }
            DiameterStyle::Outside => {
                if let Some(circle) = self.data.projected_circles.get(&id) {
                    let center = self.transform.paper(circle.center.into());
                    let r = circle.radius;
                    let dx = (dimension.placement[0] - center[0]).abs();
                    let dy = (dimension.placement[1] - center[1]).abs();
                    let (anchors, direction) = if dx >= dy {
                        (
                            [
                                self.transform.paper([circle.center.x, circle.center.y - r]),
                                self.transform.paper([circle.center.x, circle.center.y + r]),
                            ],
                            LinearDirection::Vertical,
                        )
                    } else {
                        (
                            [
                                self.transform.paper([circle.center.x - r, circle.center.y]),
                                self.transform.paper([circle.center.x + r, circle.center.y]),
                            ],
                            LinearDirection::Horizontal,
                        )
                    };
                    return Some(DiameterLine::Outside(LinearDimension {
                        anchors,
                        direction,
                        placement: dimension.placement,
                        nominal_mm: r * 2.0,
                        mark: LinearMark::Plain,
                        reference: dimension.reference,
                        role: dimension.role,
                        qualifier: dimension.qualifier,
                        label_offset: dimension.label_offset,
                        number_placement: NumberPlacement::Auto,
                        tolerance: dimension.tolerance.clone(),
                    }));
                }
                let cyl = self.data.cylinders.get(&id)?;
                let (min_t, max_t) = cylinder_axial_bounds(cyl)?;
                let t = min_t + dimension.fraction * (max_t - min_t);
                let normal = Vec2::new(-cyl.axis_dir.y, cyl.axis_dir.x);
                let mid = Vec2::new(cyl.axis_origin.x + cyl.axis_dir.x * t, cyl.axis_origin.y + cyl.axis_dir.y * t);
                let anchors =
                    [-1.0, 1.0].map(|sign| self.transform.paper([mid.x + normal.x * sign * cyl.radius, mid.y + normal.y * sign * cyl.radius]));
                let direction = if normal.x.abs() > 1.0 - 1e-6 {
                    LinearDirection::Horizontal
                } else if normal.y.abs() > 1.0 - 1e-6 {
                    LinearDirection::Vertical
                } else {
                    LinearDirection::Aligned
                };
                Some(DiameterLine::Outside(LinearDimension {
                    anchors,
                    direction,
                    placement: dimension.placement,
                    nominal_mm: cyl.radius * 2.0,
                    mark: LinearMark::Plain,
                    reference: dimension.reference,
                    role: dimension.role,
                    qualifier: dimension.qualifier,
                    label_offset: dimension.label_offset,
                    number_placement: NumberPlacement::Auto,
                    tolerance: dimension.tolerance.clone(),
                }))
            }
            DiameterStyle::Broken => {
                if let Some(circle) = self.data.projected_circles.get(&id) {
                    let radius_mm = circle.radius / self.transform.scale;
                    if !(radius_mm.is_finite() && radius_mm > 0.0) {
                        return None;
                    }
                    let (sin, cos) = libm::sincos(dimension.fraction * TAU);
                    return Some(DiameterLine::Broken {
                        center: self.transform.paper(circle.center.into()),
                        radius_mm,
                        direction: [cos, sin],
                        placement: dimension.placement,
                        nominal_mm: circle.radius * 2.0,
                        reference: dimension.reference,
                        role: dimension.role,
                        qualifier: dimension.qualifier,
                        tolerance: dimension.tolerance.clone(),
                    });
                }
                if let Some(arc) = self.data.arcs.get(&id) {
                    let radius_mm = arc.radius / self.transform.scale;
                    if !(radius_mm.is_finite() && radius_mm > 0.0) {
                        return None;
                    }
                    let angle = arc.start + dimension.fraction * arc.sweep;
                    let (sin, cos) = libm::sincos(angle);
                    let fraction = if arc.visible.is_empty() {
                        dimension.fraction
                    } else {
                        let source = Vec2::new(arc.center.x + arc.radius * cos, arc.center.y + arc.radius * sin);
                        arc_fraction(arc, source)?
                    };
                    let (sin, cos) = libm::sincos(arc.start + fraction * arc.sweep);
                    return Some(DiameterLine::Broken {
                        center: self.transform.paper(arc.center.into()),
                        radius_mm,
                        direction: [cos, sin],
                        placement: dimension.placement,
                        nominal_mm: arc.radius * 2.0,
                        reference: dimension.reference,
                        role: dimension.role,
                        qualifier: dimension.qualifier,
                        tolerance: dimension.tolerance.clone(),
                    });
                }
                let cyl = self.data.cylinders.get(&id)?;
                let (min_t, max_t) = cylinder_axial_bounds(cyl)?;
                let t = min_t + dimension.fraction * (max_t - min_t);
                let normal = Vec2::new(-cyl.axis_dir.y, cyl.axis_dir.x);
                let local_place = Vec2::from(self.transform.local(dimension.placement));
                let signed = (local_place.x - cyl.axis_origin.x) * normal.x + (local_place.y - cyl.axis_origin.y) * normal.y;
                let sign = if signed >= 0.0 { 1.0 } else { -1.0 };
                let center_model = [cyl.axis_origin.x + cyl.axis_dir.x * t, cyl.axis_origin.y + cyl.axis_dir.y * t];
                let radius_mm = cyl.radius / self.transform.scale;
                if !(radius_mm.is_finite() && radius_mm > 0.0) {
                    return None;
                }
                Some(DiameterLine::Broken {
                    center: self.transform.paper(center_model),
                    radius_mm,
                    direction: [normal.x * sign, normal.y * sign],
                    placement: dimension.placement,
                    nominal_mm: cyl.radius * 2.0,
                    reference: dimension.reference,
                    role: dimension.role,
                    qualifier: dimension.qualifier,
                    tolerance: dimension.tolerance.clone(),
                })
            }
            DiameterStyle::Stepped => {
                let cyl = self.data.cylinders.get(&id)?;
                let normal = Vec2::new(-cyl.axis_dir.y, cyl.axis_dir.x);
                let local_place = Vec2::from(self.transform.local(dimension.placement));
                let signed = (local_place.x - cyl.axis_origin.x) * normal.x + (local_place.y - cyl.axis_origin.y) * normal.y;
                let mut side_idx = usize::from(signed < 0.0);
                if cyl.visible_sides[side_idx].is_empty() {
                    side_idx = 1 - side_idx;
                }
                let segments = &cyl.visible_sides[side_idx];
                if segments.is_empty() {
                    return None;
                }
                let (min_t, max_t) = segments_axial_bounds(segments, cyl.axis_origin, cyl.axis_dir)?;
                let t = min_t + dimension.fraction * (max_t - min_t);
                let sign = if side_idx == 0 { 1.0 } else { -1.0 };
                let tip_model = [
                    cyl.axis_origin.x + cyl.axis_dir.x * t + normal.x * sign * cyl.radius,
                    cyl.axis_origin.y + cyl.axis_dir.y * t + normal.y * sign * cyl.radius,
                ];
                Some(DiameterLine::Stepped {
                    tip: self.transform.paper(tip_model),
                    normal: [normal.x * sign, normal.y * sign],
                    placement: dimension.placement,
                    nominal_mm: cyl.radius * 2.0,
                    reference: dimension.reference,
                    role: dimension.role,
                    qualifier: dimension.qualifier,
                    tolerance: dimension.tolerance.clone(),
                })
            }
        }
    }

    pub fn predominant_radius(&self, dimensioned_arcs: &BTreeSet<TopoId>) -> Option<(f64, usize)> {
        let mut counts: BTreeMap<u64, (f64, usize)> = BTreeMap::new();
        for (&id, arc) in &self.data.arcs {
            if dimensioned_arcs.contains(&id) || !arc.radius.is_finite() || arc.radius <= 0.0 {
                continue;
            }
            let key = (arc.radius * 1e6).round() as u64;
            counts.entry(key).and_modify(|(_, count)| *count += 1).or_insert((arc.radius, 1));
        }
        counts.into_values().max_by(|(r_a, c_a), (r_b, c_b)| c_a.cmp(c_b).then_with(|| r_b.total_cmp(r_a)))
    }

    /// First visible face ID on this view, if any (used by the interactive leader pointer picker).
    pub fn any_visible_face(&self) -> Option<String> {
        self.data.faces.iter().next().map(|id| format!("{id:?}"))
    }

    /// Hole circles on this view: `(id, model centre, radius)` sorted by id.
    pub fn hole_circles(&self) -> Vec<(TopoId, [f64; 2], f64)> {
        self.data
            .hole_circles
            .iter()
            .filter_map(|&id| {
                let circle = self.data.projected_circles.get(&id)?;
                Some((id, [circle.center.x, circle.center.y], circle.radius))
            })
            .collect()
    }

    /// Datum point in view model millimetres: the explicit anchor when it resolves, or the
    /// lower-left corner of the view outline when `datum` is `None`.
    pub fn datum_point(&self, datum: Option<&Anchor>) -> Option<[f64; 2]> {
        match datum {
            Some(anchor) => self.anchor_point(anchor),
            None => Some(self.transform.minimum),
        }
    }

    /// Maps a model point to sheet (paper) millimetres.
    pub fn paper_point(&self, model: [f64; 2]) -> [f64; 2] {
        self.transform.paper(model)
    }

    /// Maps a sheet (paper) point back to view model millimetres.
    pub fn model_point(&self, paper: [f64; 2]) -> [f64; 2] {
        self.transform.local(paper)
    }

    /// All valid linear anchor points of this view in deterministic id/kind order.
    pub fn anchor_candidates(&self) -> Vec<(Anchor, [f64; 2])> {
        self.data
            .targets
            .iter()
            .filter(|(_, points)| points[0].iter().all(|v| v.is_finite()))
            .map(|(&(id, kind), &points)| (Anchor { id: format!("{id:?}"), kind }, points[0]))
            .collect()
    }

    /// Nearest anchor candidate to `paper` on paper within `max_distance_mm`; ties keep the
    /// earlier candidate order.
    pub fn nearest_anchor(&self, paper: [f64; 2], max_distance_mm: f64) -> Option<Anchor> {
        if !paper.iter().all(|v| v.is_finite()) || !max_distance_mm.is_finite() || max_distance_mm <= 0.0 {
            return None;
        }
        let mut best: Option<(f64, Anchor)> = None;
        for (anchor, point) in self.anchor_candidates() {
            let mapped = self.transform.paper(point);
            let distance = libm::hypot(mapped[0] - paper[0], mapped[1] - paper[1]);
            if !distance.is_finite() {
                continue;
            }
            if best.as_ref().is_none_or(|(current, _)| distance < *current) {
                best = Some((distance, anchor));
            }
        }
        best.filter(|(distance, _)| *distance <= max_distance_mm).map(|(_, anchor)| anchor)
    }

    /// Model-space point of a linear anchor, for closed-chain detection.
    pub(crate) fn anchor_point(&self, anchor: &Anchor) -> Option<[f64; 2]> {
        let points = self.data.targets.get(&(TopoId::parse(&anchor.id)?, anchor.kind))?;
        Some(points[0])
    }

    /// Sheet-space endpoints of the straight support behind a contour anchor.
    pub(super) fn anchor_segment_paper(&self, anchor: &Anchor) -> Option<[[f64; 2]; 2]> {
        let id = TopoId::parse(&anchor.id)?;
        if let Some(edge) = self.data.straight_edges.get(&id) {
            let points = edge.endpoints.map(|point| self.transform.paper([point.x, point.y]));
            if points[0] != points[1] {
                return Some(points);
            }
        }
        let points = self.data.targets.get(&(id, anchor.kind))?.map(|point| self.transform.paper(point));
        if points[0] != points[1] {
            return Some(points);
        }
        let edge = self.data.straight_edges.get(&id)?;
        Some(edge.endpoints.map(|point| self.transform.paper([point.x, point.y])))
    }

    pub(super) fn leader_target_point(&self, target: &LeaderTarget, placement: [f64; 2]) -> Option<[f64; 2]> {
        match target {
            LeaderTarget::Contour { anchor } => {
                let points = self.data.targets.get(&(TopoId::parse(&anchor.id)?, anchor.kind))?;
                let [a, b] = points.map(|point| self.transform.paper(point));
                let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
                let len2 = dx * dx + dy * dy;
                if len2 == 0.0 {
                    return Some(a);
                }
                let t = (((placement[0] - a[0]) * dx + (placement[1] - a[1]) * dy) / len2).clamp(0.0, 1.0);
                Some([a[0] + dx * t, a[1] + dy * t])
            }
            LeaderTarget::Surface { face_id, point } => {
                if !point.iter().all(|value| value.is_finite()) {
                    return None;
                }
                let id = TopoId::parse(face_id)?;
                self.data.faces.contains(&id).then_some(*point)
            }
            LeaderTarget::Point { point } => point.iter().all(|value| value.is_finite()).then_some(*point),
        }
    }

    fn leader_ending(&self, target: &LeaderTarget, explicit: Option<LeaderEnding>) -> LeaderEnding {
        if let Some(ending) = explicit {
            return ending;
        }
        if self.automation.leader_auto_ending_by_target {
            match target {
                LeaderTarget::Contour { .. } => self.leaders.contour_ending,
                LeaderTarget::Surface { .. } | LeaderTarget::Point { .. } => self.leaders.surface_ending,
            }
        } else {
            self.leaders.ending
        }
    }

    pub(super) fn resolve_leader(&self, leader: &LeaderAnnotation, sheet_thickness_mm: Option<f64>) -> Option<LeaderCallout> {
        if leader.tips.is_empty() || !leader.placement.iter().all(|value| value.is_finite()) {
            return None;
        }
        let mut tips = Vec::with_capacity(leader.tips.len());
        for spec in &leader.tips {
            if spec.bend.is_some_and(|bend| !bend.iter().all(|value| value.is_finite())) {
                return None;
            }
            let point = self.leader_target_point(&spec.target, leader.placement)?;
            let ending =
                if leader.thickness_callout && spec.ending.is_none() { LeaderEnding::Dot } else { self.leader_ending(&spec.target, spec.ending) };
            tips.push(LeaderTip { point, ending, bend: spec.bend });
        }
        let text_above = if leader.thickness_callout {
            if let Some(t) = sheet_thickness_mm.filter(|t| t.is_finite() && *t > 0.0) {
                vec![format_sheet_thickness_label(t)]
            } else if !leader.text_above.is_empty() {
                leader.text_above.clone()
            } else {
                vec!["s".into()]
            }
        } else {
            leader.text_above.clone()
        };
        Some(LeaderCallout {
            tips,
            placement: leader.placement,
            shelf_side: leader.shelf_side,
            kind: leader.kind,
            text_above,
            text_below: leader.text_below.clone(),
            thickness_no_removal: leader.thickness_callout,
        })
    }

    /// Resolve one roughness support into its point, area boundary and forced-leader flag.
    fn resolve_roughness_target(&self, attachment: &RoughnessAttachment, placement: [f64; 2]) -> Option<ResolvedRoughnessTarget> {
        match attachment {
            RoughnessAttachment::Contour { anchor, point, .. } => {
                let projected = self.leader_target_point(&LeaderTarget::Contour { anchor: anchor.clone() }, placement)?;
                let point = point.filter(|point| point.iter().all(|value| value.is_finite())).unwrap_or(projected);
                Some(ResolvedRoughnessTarget { point: Some(point), boundary: Vec::new(), force_leader: false })
            }
            RoughnessAttachment::Surface { face_id, point, .. } => {
                let point = self.leader_target_point(&LeaderTarget::Surface { face_id: face_id.clone(), point: *point }, placement)?;
                Some(ResolvedRoughnessTarget { point: Some(point), boundary: Vec::new(), force_leader: false })
            }
            RoughnessAttachment::DimensionLine { .. } => {
                Some(ResolvedRoughnessTarget { point: Some(placement), boundary: Vec::new(), force_leader: false })
            }
            RoughnessAttachment::Hole { id } => {
                let hole_id = TopoId::parse(id)?;
                if !self.data.hole_circles.contains(&hole_id) {
                    return None;
                }
                let circle = self.data.projected_circles.get(&hole_id)?;
                let center = self.transform.paper(circle.center.into());
                let radius_mm = circle.radius / self.transform.scale;
                if !radius_mm.is_finite() || radius_mm <= 0.0 {
                    return None;
                }
                let dx = placement[0] - center[0];
                let dy = placement[1] - center[1];
                let len = libm::hypot(dx, dy);
                let (ux, uy) = if len > 0.0 && len.is_finite() { (dx / len, dy / len) } else { (1.0, 0.0) };
                let point = [center[0] + ux * radius_mm, center[1] + uy * radius_mm];
                Some(ResolvedRoughnessTarget { point: Some(point), boundary: Vec::new(), force_leader: true })
            }
            RoughnessAttachment::Area { face_id, boundary, point } => {
                if boundary.len() < 2 || boundary.iter().flatten().any(|value| !value.is_finite()) {
                    return None;
                }
                let tip = match point {
                    Some(point) if point.iter().all(|value| value.is_finite()) => {
                        TopoId::parse(face_id).filter(|id| self.data.faces.contains(id))?;
                        *point
                    }
                    Some(_) => return None,
                    None => mcadr_drawing::roughness::nearest_point_on_polyline(boundary, placement)?,
                };
                Some(ResolvedRoughnessTarget { point: Some(tip), boundary: boundary.clone(), force_leader: false })
            }
            RoughnessAttachment::Standalone => Some(ResolvedRoughnessTarget { point: None, boundary: Vec::new(), force_leader: false }),
        }
    }

    /// Resolve a local roughness annotation's support into a render mount.
    pub(super) fn resolve_roughness(
        &self,
        roughness: &RoughnessAnnotation,
        dimension_point: Option<[f64; 2]>,
        outward_normal: Option<[f64; 2]>,
        support_segment: Option<[[f64; 2]; 2]>,
    ) -> Option<super::ResolvedRoughness> {
        if !roughness.placement.iter().all(|value| value.is_finite()) {
            return None;
        }
        let dimension_target = match &roughness.attachment {
            RoughnessAttachment::DimensionLine { annotation } => {
                dimension_point?;
                Some(*annotation)
            }
            _ => None,
        };
        let placement = roughness.placement;
        let mut designation = roughness.designation.clone();
        match &roughness.attachment {
            RoughnessAttachment::Contour { all_around, .. } | RoughnessAttachment::Surface { all_around, .. } => {
                designation.all_around |= *all_around;
            }
            _ => {}
        }
        let target = self.resolve_roughness_target(&roughness.attachment, placement)?;
        let (support, boundary, force_leader) = (target.point, target.boundary, target.force_leader);
        let mut extra_tips = Vec::with_capacity(roughness.extra_leaders.len());
        for extra in &roughness.extra_leaders {
            extra_tips.push(self.resolve_roughness_target(extra, roughness.placement)?.point?);
        }
        let leader_requested = roughness.leader || force_leader || !extra_tips.is_empty();
        let mut placement_override = None;
        let mount = match support {
            None => RoughnessMount::Standalone,
            Some(point) if leader_requested => {
                let mut tips = Vec::with_capacity(1 + extra_tips.len());
                tips.push(point);
                tips.extend(extra_tips);
                RoughnessMount::Leader { tips, shelf_side: roughness.shelf_side }
            }
            Some(point) => {
                let normal = outward_normal.unwrap_or([0.0, 1.0]);
                if mcadr_drawing::roughness::allows_direct_mount(normal) {
                    RoughnessMount::Direct { apex: point, normal }
                } else {
                    placement_override = Some(mcadr_drawing::roughness::auto_leader_placement(point, normal, self.roughness, self.text_style()));
                    RoughnessMount::Leader { tips: vec![point], shelf_side: roughness.shelf_side }
                }
            }
        };
        let auto_fallback = !leader_requested && matches!(roughness.attachment, RoughnessAttachment::Contour { .. });
        let support_segment = support_segment.zip(outward_normal);
        Some(super::ResolvedRoughness {
            designation,
            mount,
            boundary,
            placement: placement_override,
            dimension_target,
            support_segment,
            auto_fallback,
        })
    }

    pub fn targets(&self, direction: LinearDirection) -> impl Iterator<Item = (TopoId, AnchorKind, [[f64; 2]; 2])> + '_ {
        self.data
            .targets
            .iter()
            .filter(move |&(&(_, kind), &points)| kind != AnchorKind::Edge && supports(kind, points, direction))
            .map(|(&(id, kind), &points)| (id, kind, points.map(|p| self.transform.paper(p))))
    }

    fn edge_segments<'a>(&'a self, edges: &'a BTreeMap<TopoId, ProjectedStraightEdge>) -> impl Iterator<Item = (TopoId, [[f64; 2]; 2])> + 'a {
        edges.iter().flat_map(move |(&id, edge)| edge.visible.iter().map(move |segment| (id, segment.map(|p| self.transform.paper(p.into())))))
    }

    pub fn straight_targets(&self) -> impl Iterator<Item = (TopoId, [[f64; 2]; 2])> + '_ {
        self.edge_segments(&self.data.straight_edges)
    }

    pub fn edge_targets(&self) -> impl Iterator<Item = (TopoId, [[f64; 2]; 2])> + '_ {
        self.straight_targets().chain(self.edge_segments(&self.data.hole_patterns.axes))
    }

    pub fn centerline_axis_targets(&self) -> impl Iterator<Item = (TopoId, [[f64; 2]; 2])> + '_ {
        self.edge_segments(&self.data.centerline_axes)
    }

    pub fn angular_targets(&self) -> impl Iterator<Item = (TopoId, [[f64; 2]; 2])> + '_ {
        self.straight_targets().chain(self.edge_segments(&self.data.hole_patterns.axes))
    }

    /// Curves selectable by a radius or arc-length tool: visible arcs and full circles.
    pub fn curve_targets(&self) -> impl Iterator<Item = (TopoId, Geometry)> + '_ {
        use std::f64::consts::TAU;
        let centers = self.data.projected_circles.iter().filter(|(id, _)| !self.data.spheres.contains(id) && !self.data.arcs.contains_key(id)).map(
            |(&id, circle)| {
                (
                    id,
                    Geometry::Arc {
                        center: self.transform.paper(circle.center.into()),
                        radius_mm: circle.radius / self.transform.scale,
                        start_rad: 0.0,
                        sweep_rad: TAU,
                    },
                )
            },
        );
        self.arc_targets().chain(centers)
    }

    fn angular_lines(&self, edges: &[String; 2]) -> Option<[std::borrow::Cow<'_, ProjectedStraightEdge>; 2]> {
        let keys = [TopoId::parse(&edges[0])?, TopoId::parse(&edges[1])?];
        let straight = |key: TopoId| self.data.straight_edges.get(&key).or_else(|| self.data.hole_patterns.axes.get(&key));
        let tangent_for_arc = |arc: &ProjectedArc, line: &ProjectedStraightEdge| -> Option<ProjectedStraightEdge> {
            let (s0, c0) = libm::sincos(arc.start);
            let (s1, c1) = libm::sincos(arc.start + arc.sweep);
            let p0 = Vec2::new(arc.center.x + arc.radius * c0, arc.center.y + arc.radius * s0);
            let p1 = Vec2::new(arc.center.x + arc.radius * c1, arc.center.y + arc.radius * s1);
            let dist_to_line = |p: Vec2| {
                let [la, lb] = line.endpoints;
                let d0 = libm::hypot(p.x - la.x, p.y - la.y);
                let d1 = libm::hypot(p.x - lb.x, p.y - lb.y);
                d0.min(d1)
            };
            let (junction, ang) = if dist_to_line(p0) <= dist_to_line(p1) { (p0, arc.start) } else { (p1, arc.start + arc.sweep) };
            let (sa, ca) = libm::sincos(ang);
            let tang = Vec2::new(-sa, ca);
            let step = arc.radius.max(10.0);
            let q = Vec2::new(junction.x + tang.x * step, junction.y + tang.y * step);
            Some(ProjectedStraightEdge { endpoints: [junction, q], visible: vec![[junction, junction]] })
        };
        let (a, b): (std::borrow::Cow<'_, ProjectedStraightEdge>, std::borrow::Cow<'_, ProjectedStraightEdge>) =
            match (straight(keys[0]), straight(keys[1])) {
                (Some(sa), Some(sb)) => (std::borrow::Cow::Borrowed(sa), std::borrow::Cow::Borrowed(sb)),
                (Some(sa), None) => {
                    let arc = self.data.arcs.get(&keys[1])?;
                    (std::borrow::Cow::Borrowed(sa), std::borrow::Cow::Owned(tangent_for_arc(arc, sa)?))
                }
                (None, Some(sb)) => {
                    let arc = self.data.arcs.get(&keys[0])?;
                    (std::borrow::Cow::Owned(tangent_for_arc(arc, sb)?), std::borrow::Cow::Borrowed(sb))
                }
                (None, None) => return None,
            };
        let [p, q] = a.endpoints;
        let [r, s] = b.endpoints;
        (!parallel2d(p, q, r, s)).then_some([a, b])
    }

    pub fn angular_pair(&self, edges: &[String; 2]) -> bool {
        self.angular_lines(edges).is_some()
    }

    fn angular_vertex(&self, edges: &[String; 2]) -> Option<(Vec2, [std::borrow::Cow<'_, ProjectedStraightEdge>; 2])> {
        let lines = self.angular_lines(edges)?;
        let [a, b] = lines[0].endpoints;
        let [c, d] = lines[1].endpoints;
        let side_a = orient2d_det(c, d, a);
        let side_b = orient2d_det(c, d, b);
        let at = side_a / (side_a - side_b);
        let center = Vec2::new(a.x + at * (b.x - a.x), a.y + at * (b.y - a.y));
        Some((center, lines))
    }

    pub(super) fn resolve_angle(&self, dimension: &AngularDimension) -> Option<AngularLine> {
        use std::f64::consts::{PI, TAU};

        let (center, edges_owned) = self.angular_vertex(&dimension.edges)?;
        let edges: [&ProjectedStraightEdge; 2] = [edges_owned[0].as_ref(), edges_owned[1].as_ref()];
        let origin = self.transform.paper(center.into());
        let [dx, dy] = std::array::from_fn(|i| dimension.placement[i] - origin[i]);
        let radius_mm = libm::hypot(dx, dy);
        if radius_mm == 0.0 || !(radius_mm * PI).is_finite() {
            return None;
        }
        if dimension.from_zero {
            // The first edge is the zero ray; the second is this member's ray. The value
            // is the angle between them, positive in the series' direction (figure 68).
            let zero = outward_ray(edges[0], center)?;
            let measured = outward_ray(edges[1], center)?;
            let mut sweep_rad = (measured - zero).rem_euclid(TAU);
            if sweep_rad > PI {
                sweep_rad -= TAU;
            }
            if sweep_rad == 0.0 || sweep_rad.abs() >= PI {
                return None;
            }
            // Radial extension lines start at the centre so they pass through the holes
            // on the rays, as the centre lines of figure 68 do.
            return Some(AngularLine {
                center: origin,
                radius_mm,
                start_rad: zero,
                sweep_rad,
                extensions_from: [0.0; 2],
                from_zero: true,
                reference: dimension.reference,
                role: dimension.role,
                qualifier: dimension.qualifier,
                tolerance: dimension.tolerance.clone(),
            });
        }
        let rays = angular_rays(&edges);
        let cursor = libm::atan2(dy, dx).rem_euclid(TAU);
        let end = rays.partition_point(|&(angle, _)| angle <= cursor) % 4;
        let start = (end + 3) % 4;
        let (start_rad, sweep_rad) = (rays[start].0, (rays[end].0 - rays[start].0).rem_euclid(TAU));
        if !(0.0..PI).contains(&sweep_rad) || sweep_rad == 0.0 {
            return None;
        }
        let extensions_from = [start, end].map(|ray| self.extension_source(edges[rays[ray].1], rays[ray].0, center, radius_mm));
        Some(AngularLine {
            center: origin,
            radius_mm,
            start_rad,
            sweep_rad,
            extensions_from,
            from_zero: false,
            reference: dimension.reference,
            role: dimension.role,
            qualifier: dimension.qualifier,
            tolerance: dimension.tolerance.clone(),
        })
    }

    /// Deterministic standard placements for a smart dimension confirmed by Enter/Space.
    /// The cursor only selects a side, sector or outward ray; offsets come from the style.
    pub(super) fn smart_placements(
        &self,
        dimension: &DrawingAnnotation,
        cursor: Option<[f64; 2]>,
        max_level: usize,
        omitted_tip: Option<[f64; 2]>,
    ) -> Vec<[f64; 2]> {
        let mut out = Vec::new();
        let first = self.style.first_offset();
        let spacing = self.style.spacing_mm;
        if !(first.is_finite() && spacing.is_finite() && spacing > 0.0) {
            return out;
        }
        match dimension {
            DrawingAnnotation::Linear(dimension) => self.smart_linear_placements(dimension, cursor, first, spacing, max_level, &mut out),
            DrawingAnnotation::Angular(dimension) => self.smart_angular_placements(dimension, cursor, first, spacing, max_level, &mut out),
            DrawingAnnotation::Radius(dimension) => self.smart_radius_placements(dimension, first, spacing, max_level, &mut out),
            DrawingAnnotation::Diameter(dimension) => self.smart_diameter_placements(dimension, cursor, first, spacing, max_level, &mut out),
            DrawingAnnotation::Chamfer(dimension) => {
                if dimension.omitted {
                    self.smart_omitted_chamfer_placements(dimension, omitted_tip, first, spacing, max_level, &mut out);
                } else {
                    self.smart_chamfer_placements(dimension, cursor, first, spacing, max_level, &mut out);
                }
            }
            DrawingAnnotation::ArcLength(_)
            | DrawingAnnotation::RectSection(_)
            | DrawingAnnotation::Slope(_)
            | DrawingAnnotation::Leader(_)
            | DrawingAnnotation::Roughness(_) => {}
        }
        out
    }

    fn smart_linear_placements(
        &self,
        dimension: &DrawingDimension,
        cursor: Option<[f64; 2]>,
        first: f64,
        spacing: f64,
        max_level: usize,
        out: &mut Vec<[f64; 2]>,
    ) {
        let Some(resolved) = self.resolve(dimension) else { return };
        let Some(line) = resolved.line() else { return };
        let normal = match dimension.direction {
            LinearDirection::Horizontal => [0.0, 1.0],
            LinearDirection::Vertical => [1.0, 0.0],
            LinearDirection::Aligned => [-line.along[1], line.along[0]],
        };
        let mut points = Vec::new();
        for anchor in &dimension.anchors {
            let Some(id) = TopoId::parse(&anchor.id) else { return };
            let Some(&positions) = self.data.targets.get(&(id, anchor.kind)) else { return };
            for point in positions {
                points.push(self.transform.paper(point));
            }
        }
        let Some((mid, min_normal, max_normal)) = point_cloud_bounds(&points, normal) else { return };
        let cursor_side = cursor.map(|c| (c[0] - mid[0]) * normal[0] + (c[1] - mid[1]) * normal[1]);
        let base = mid[0] * normal[0] + mid[1] * normal[1];
        for sign in smart_side_signs(cursor_side) {
            for level in 0..=max_level {
                let distance = first + spacing * level as f64;
                let coordinate = if sign > 0.0 { max_normal + distance } else { min_normal - distance };
                let shift = coordinate - base;
                push_smart_candidate(out, [mid[0] + normal[0] * shift, mid[1] + normal[1] * shift]);
            }
        }
    }

    fn smart_angular_placements(
        &self,
        dimension: &AngularDimension,
        cursor: Option<[f64; 2]>,
        first: f64,
        spacing: f64,
        max_level: usize,
        out: &mut Vec<[f64; 2]>,
    ) {
        let Some((center, edges_owned)) = self.angular_vertex(&dimension.edges) else { return };
        let origin = self.transform.paper(center.into());
        let edges: [&ProjectedStraightEdge; 2] = [edges_owned[0].as_ref(), edges_owned[1].as_ref()];
        let rays = angular_rays(&edges);
        let direction = cursor
            .and_then(|c| {
                let dx = c[0] - origin[0];
                let dy = c[1] - origin[1];
                (dx != 0.0 || dy != 0.0).then(|| libm::atan2(dy, dx).rem_euclid(std::f64::consts::TAU))
            })
            .unwrap_or_else(|| fallback_angular_direction(&rays));
        let (sin, cos) = libm::sincos(direction);
        let mut extent = 0.0_f64;
        for edge in edges {
            for segment in &edge.visible {
                for point in segment {
                    let paper = self.transform.paper((*point).into());
                    extent = extent.max(libm::hypot(paper[0] - origin[0], paper[1] - origin[1]));
                }
            }
            for point in edge.endpoints {
                let paper = self.transform.paper(point.into());
                extent = extent.max(libm::hypot(paper[0] - origin[0], paper[1] - origin[1]));
            }
        }
        let base = extent + first;
        for level in 0..=max_level {
            let radius = base + spacing * level as f64;
            push_smart_candidate(out, [origin[0] + cos * radius, origin[1] + sin * radius]);
        }
    }

    fn smart_radius_placements(&self, dimension: &RadiusDimension, first: f64, spacing: f64, max_level: usize, out: &mut Vec<[f64; 2]>) {
        let Some(line) = self.resolve_radius(dimension) else { return };
        let base = match line.corner {
            Some(corner) => corner,
            None => [line.center[0] + line.direction[0] * line.radius_mm, line.center[1] + line.direction[1] * line.radius_mm],
        };
        for level in 0..=max_level {
            let distance = first + spacing * level as f64;
            push_smart_candidate(out, [base[0] + line.direction[0] * distance, base[1] + line.direction[1] * distance]);
        }
    }

    fn smart_diameter_placements(
        &self,
        dimension: &DiameterDimension,
        cursor: Option<[f64; 2]>,
        first: f64,
        spacing: f64,
        max_level: usize,
        out: &mut Vec<[f64; 2]>,
    ) {
        let Some(id) = TopoId::parse(&dimension.diameter_target) else { return };
        if let Some(circle) = self.diameter_circle(id, dimension.diameter_style) {
            let center = self.transform.paper(circle.center.into());
            let radius_mm = circle.radius / self.transform.scale;
            if !(radius_mm.is_finite() && radius_mm > 0.0) {
                return;
            }
            match dimension.diameter_style {
                DiameterStyle::Outside => {
                    smart_circle_outside(center, radius_mm, cursor, first, spacing, max_level, out);
                }
                DiameterStyle::Inside | DiameterStyle::Broken | DiameterStyle::Holes => {
                    let (sin, cos) = libm::sincos(dimension.fraction * std::f64::consts::TAU);
                    let direction = [cos, sin];
                    push_smart_candidate(out, center);
                    push_radial_levels(center, direction, radius_mm, first, spacing, max_level, out);
                }
                DiameterStyle::Stepped => {}
            }
            return;
        }
        if let Some(_arc) = self.data.arcs.get(&id) {
            if dimension.diameter_style == DiameterStyle::Broken
                && let Some(DiameterLine::Broken { center, radius_mm, direction, .. }) = self.resolve_diameter(dimension)
            {
                push_smart_candidate(out, center);
                push_radial_levels(center, direction, radius_mm, first, spacing, max_level, out);
            }
            return;
        }
        let Some(cyl) = self.data.cylinders.get(&id) else { return };
        match dimension.diameter_style {
            DiameterStyle::Outside => self.smart_cylinder_outside(id, dimension, cursor, first, spacing, max_level, out),
            DiameterStyle::Broken => self.smart_cylinder_broken(cyl, dimension, cursor, first, spacing, max_level, out),
            DiameterStyle::Stepped => self.smart_cylinder_stepped(cyl, dimension, cursor, first, spacing, max_level, out),
            DiameterStyle::Inside | DiameterStyle::Holes => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn smart_cylinder_outside(
        &self,
        id: TopoId,
        dimension: &DiameterDimension,
        cursor: Option<[f64; 2]>,
        first: f64,
        spacing: f64,
        max_level: usize,
        out: &mut Vec<[f64; 2]>,
    ) {
        let Some(DiameterLine::Outside(linear)) = self.resolve_diameter(dimension) else { return };
        let Some(line) = linear.line() else { return };
        let normal = [-line.along[1], line.along[0]];
        let Some(cyl) = self.data.cylinders.get(&id) else { return };
        let mut points = Vec::new();
        for side in &cyl.visible_sides {
            for segment in side {
                for point in segment {
                    points.push(self.transform.paper((*point).into()));
                }
            }
        }
        let Some((_, min_normal, max_normal)) = point_cloud_bounds(&points, normal) else { return };
        let mid = [(linear.anchors[0][0] + linear.anchors[1][0]) * 0.5, (linear.anchors[0][1] + linear.anchors[1][1]) * 0.5];
        let base = mid[0] * normal[0] + mid[1] * normal[1];
        let cursor_side = cursor.map(|c| (c[0] - mid[0]) * normal[0] + (c[1] - mid[1]) * normal[1]);
        for sign in smart_side_signs(cursor_side) {
            for level in 0..=max_level {
                let distance = first + spacing * level as f64;
                let coordinate = if sign > 0.0 { max_normal + distance } else { min_normal - distance };
                let shift = coordinate - base;
                push_smart_candidate(out, [mid[0] + normal[0] * shift, mid[1] + normal[1] * shift]);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn smart_cylinder_broken(
        &self,
        cyl: &ProjectedCylinder,
        dimension: &DiameterDimension,
        cursor: Option<[f64; 2]>,
        first: f64,
        spacing: f64,
        max_level: usize,
        out: &mut Vec<[f64; 2]>,
    ) {
        for sign in self.cylinder_side_signs(cyl, cursor) {
            let Some(probe) = self.cylinder_side_probe(cyl, sign) else { continue };
            let mut probe_dimension = dimension.clone();
            probe_dimension.placement = probe;
            let Some(DiameterLine::Broken { center, radius_mm, direction, .. }) = self.resolve_diameter(&probe_dimension) else { continue };
            if sign > 0.0 {
                push_smart_candidate(out, center);
            }
            push_radial_levels(center, direction, radius_mm, first, spacing, max_level, out);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn smart_cylinder_stepped(
        &self,
        cyl: &ProjectedCylinder,
        dimension: &DiameterDimension,
        cursor: Option<[f64; 2]>,
        first: f64,
        spacing: f64,
        max_level: usize,
        out: &mut Vec<[f64; 2]>,
    ) {
        for sign in self.cylinder_side_signs(cyl, cursor) {
            let Some(probe) = self.cylinder_side_probe(cyl, sign) else { continue };
            let mut probe_dimension = dimension.clone();
            probe_dimension.placement = probe;
            let Some(DiameterLine::Stepped { tip, normal, .. }) = self.resolve_diameter(&probe_dimension) else { continue };
            for level in 0..=max_level {
                let distance = first + spacing * level as f64;
                push_smart_candidate(out, [tip[0] + normal[0] * distance, tip[1] + normal[1] * distance]);
            }
        }
    }

    fn cylinder_side_signs(&self, cyl: &ProjectedCylinder, cursor: Option<[f64; 2]>) -> [f64; 2] {
        let normal = Vec2::new(-cyl.axis_dir.y, cyl.axis_dir.x);
        let component = cursor.map(|point| {
            let local = self.transform.local(point);
            (local[0] - cyl.axis_origin.x) * normal.x + (local[1] - cyl.axis_origin.y) * normal.y
        });
        smart_side_signs(component)
    }

    fn cylinder_side_probe(&self, cyl: &ProjectedCylinder, sign: f64) -> Option<[f64; 2]> {
        if !(cyl.radius.is_finite() && cyl.radius > 0.0) {
            return None;
        }
        let normal = Vec2::new(-cyl.axis_dir.y, cyl.axis_dir.x);
        Some(self.transform.paper([cyl.axis_origin.x + normal.x * sign * cyl.radius, cyl.axis_origin.y + normal.y * sign * cyl.radius]))
    }

    fn smart_chamfer_placements(
        &self,
        dimension: &ChamferDimension,
        cursor: Option<[f64; 2]>,
        first: f64,
        spacing: f64,
        max_level: usize,
        out: &mut Vec<[f64; 2]>,
    ) {
        let Some(id) = TopoId::parse(&dimension.chamfer_edge) else { return };
        let Some(edge) = self.data.straight_edges.get(&id) else { return };
        let [a, b] = edge.endpoints.map(|point| self.transform.paper(point.into()));
        let mid = [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5];
        let min_x = a[0].min(b[0]);
        let max_x = a[0].max(b[0]);
        let min_y = a[1].min(b[1]);
        let max_y = a[1].max(b[1]);
        let cursor_delta = cursor.map(|c| [c[0] - mid[0], c[1] - mid[1]]);
        let order: [(OffsetAxis, f64); 4] = match cursor_delta {
            Some([dx, dy]) if dx != 0.0 || dy != 0.0 => {
                if dy.abs() >= dx.abs() {
                    let sign = dy.signum();
                    [(OffsetAxis::Y, sign), (OffsetAxis::Y, -sign), (OffsetAxis::X, 1.0), (OffsetAxis::X, -1.0)]
                } else {
                    let sign = dx.signum();
                    [(OffsetAxis::X, sign), (OffsetAxis::X, -sign), (OffsetAxis::Y, 1.0), (OffsetAxis::Y, -1.0)]
                }
            }
            _ => [(OffsetAxis::Y, 1.0), (OffsetAxis::Y, -1.0), (OffsetAxis::X, 1.0), (OffsetAxis::X, -1.0)],
        };
        for (axis, sign) in order {
            for level in 0..=max_level {
                let distance = first + spacing * level as f64;
                let point = match axis {
                    OffsetAxis::X => [if sign > 0.0 { max_x + distance } else { min_x - distance }, mid[1]],
                    OffsetAxis::Y => [mid[0], if sign > 0.0 { max_y + distance } else { min_y - distance }],
                };
                push_smart_candidate(out, point);
            }
        }
    }

    fn smart_omitted_chamfer_placements(
        &self,
        dimension: &ChamferDimension,
        tip: Option<[f64; 2]>,
        first: f64,
        spacing: f64,
        max_level: usize,
        out: &mut Vec<[f64; 2]>,
    ) {
        let Some(tip) = tip else { return };
        let Some(id) = TopoId::parse(&dimension.chamfer_edge) else { return };
        let Some(edge) = self.data.straight_edges.get(&id) else { return };
        let [a, b] = edge.endpoints.map(|point| self.transform.paper(point.into()));
        let edge_mid = [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5];
        let delta = [tip[0] - edge_mid[0], tip[1] - edge_mid[1]];
        let length = libm::hypot(delta[0], delta[1]);
        let mut directions = Vec::new();
        if length > 0.0 {
            directions.push([delta[0] / length, delta[1] / length]);
        }
        if delta[0] != 0.0 {
            directions.push([if delta[0] > 0.0 { 1.0 } else { -1.0 }, 0.0]);
        }
        if delta[1] != 0.0 {
            directions.push([0.0, if delta[1] > 0.0 { 1.0 } else { -1.0 }]);
        }
        for direction in directions {
            for level in 0..=max_level {
                let distance = first + spacing * level as f64;
                push_smart_candidate(out, [tip[0] + direction[0] * distance, tip[1] + direction[1] * distance]);
            }
        }
    }

    /// Radial distance on paper at which an edge starts along its ray from the vertex.
    fn extension_source(&self, edge: &ProjectedStraightEdge, angle: f64, center: Vec2, radius_mm: f64) -> f64 {
        let (sin, cos) = libm::sincos(angle);
        edge.visible
            .iter()
            .map(|segment| {
                let [a, b] = segment.map(|p| ((p.x - center.x) * cos + (p.y - center.y) * sin) / self.transform.scale);
                radius_mm.clamp(a.min(b), a.max(b)).max(0.0)
            })
            .min_by(|a, b| (a - radius_mm).abs().total_cmp(&(b - radius_mm).abs()))
            .unwrap_or_default()
    }

    pub fn resolve(&self, dimension: &DrawingDimension) -> Option<LinearDimension> {
        if !dimension.placement.iter().all(|value| value.is_finite()) {
            return None;
        }
        let [a, b] = dimension.anchors.each_ref().map(|anchor| {
            let &points = self.data.targets.get(&(TopoId::parse(&anchor.id)?, anchor.kind))?;
            supports(anchor.kind, points, dimension.direction).then_some(points)
        });
        let [a, b] = [a?, b?];
        let edge_supports = dimension.anchors.iter().all(|anchor| anchor.kind == AnchorKind::Edge);
        if edge_supports {
            let (a0, a1) = (Vec2::from(a[0]), Vec2::from(a[1]));
            let (b0, b1) = (Vec2::from(b[0]), Vec2::from(b[1]));
            let la = libm::hypot(a1.x - a0.x, a1.y - a0.y);
            let lb = libm::hypot(b1.x - b0.x, b1.y - b0.y);
            let cross = (a1.x - a0.x) * (b1.y - b0.y) - (a1.y - a0.y) * (b1.x - b0.x);
            let is_parallel = parallel2d(a0, a1, b0, b1) || (la > 0.0 && lb > 0.0 && mcadr_math::within_rounding(cross, la * lb));
            if a0 == a1 || b0 == b1 || !is_parallel {
                return None;
            }
        }
        let (anchors, nominal_mm) = if edge_supports && dimension.direction == LinearDirection::Aligned {
            let [a0x, a0y] = a[0];
            let [b0x, b0y] = b[0];
            let dx = a[1][0] - a0x;
            let dy = a[1][1] - a0y;
            let length = libm::hypot(dx, dy);
            if length == 0.0 || !length.is_finite() {
                return None;
            }
            let (ux, uy) = (dx / length, dy / length);
            let nominal_mm = (ux * (b0y - a0y) - uy * (b0x - a0x)).abs();
            if nominal_mm == 0.0 || !nominal_mm.is_finite() {
                return None;
            }
            let a_span: (f64, f64) = (0.0, dx * ux + dy * uy);
            let b_span = ((b[0][0] - a0x) * ux + (b[0][1] - a0y) * uy, (b[1][0] - a0x) * ux + (b[1][1] - a0y) * uy);
            let (a_lo, a_hi) = (a_span.0.min(a_span.1), a_span.0.max(a_span.1));
            let (b_lo, b_hi) = (b_span.0.min(b_span.1), b_span.0.max(b_span.1));
            let local = self.transform.local(dimension.placement);
            let desired = (local[0] - a0x) * ux + (local[1] - a0y) * uy;
            let s = if b_lo <= a_hi && a_lo <= b_hi { desired.clamp(a_lo.max(b_lo), a_hi.min(b_hi)) } else { desired.clamp(a_lo, a_hi) };
            let from = [a0x + ux * s, a0y + uy * s];
            let foot = (from[0] - b0x) * ux + (from[1] - b0y) * uy;
            let to = [b0x + ux * foot, b0y + uy * foot];
            ([from, to], nominal_mm)
        } else {
            let anchors = match dimension.direction {
                LinearDirection::Aligned => [a[0], b[0]],
                direction => {
                    let across = usize::from(direction == LinearDirection::Horizontal);
                    let offset = self.transform.local(dimension.placement)[across];
                    let pick = |[start, end]: [[f64; 2]; 2]| {
                        let delta = end[across] - start[across];
                        let t = if delta != 0.0 { ((offset - start[across]) / delta).clamp(0.0, 1.0) } else { 0.0 };
                        std::array::from_fn(|axis| start[axis] + t * (end[axis] - start[axis]))
                    };
                    [pick(a), pick(b)]
                }
            };
            let [from, to] = anchors;
            let nominal_mm = match dimension.direction {
                LinearDirection::Horizontal => (to[0] - from[0]).abs(),
                LinearDirection::Vertical => (to[1] - from[1]).abs(),
                LinearDirection::Aligned => libm::hypot(to[0] - from[0], to[1] - from[1]),
            };
            (anchors, nominal_mm)
        };
        if nominal_mm == 0.0 || !nominal_mm.is_finite() {
            return None;
        }
        Some(LinearDimension {
            anchors: anchors.map(|p| self.transform.paper(p)),
            direction: dimension.direction,
            placement: dimension.placement,
            nominal_mm,
            mark: if dimension.from_zero {
                if dimension.square || dimension.direction == LinearDirection::Aligned {
                    return None;
                }
                LinearMark::Ordinate
            } else if dimension.square {
                LinearMark::Square
            } else if dimension.no_removal {
                LinearMark::NoRemoval
            } else {
                LinearMark::Plain
            },
            reference: dimension.reference,
            role: dimension.role,
            qualifier: dimension.qualifier,
            label_offset: dimension.label_offset,
            number_placement: dimension.number_placement,
            tolerance: dimension.tolerance.clone(),
        })
    }

    pub(super) fn record_chamfer(&mut self, id: TopoId, leg: Option<f64>) {
        let Some(edge) = self.data.straight_edges.get(&id) else { return };
        let Some(leg) = leg else {
            self.chamfer_legs.insert(id, None);
            return;
        };
        // Replay the offsets from either possible corner. Subtracting rounded world
        // coordinates can lose the exact equality of two identical model offsets.
        let matches = |p: f64, q: f64| p != q && (p + leg == q || p - leg == q);
        let [a, b] = edge.endpoints;
        if (matches(a.x, b.x) && matches(b.y, a.y)) || (matches(b.x, a.x) && matches(a.y, b.y)) {
            self.chamfer_legs.insert(id, Some(leg));
        }
    }

    fn chamfer_edge(&self, id: TopoId, omitted: bool) -> Option<([Vec2; 2], f64)> {
        let edge = self.data.straight_edges.get(&id)?;
        let [a, b] = edge.endpoints;
        if edge.visible.is_empty() || a.x == b.x {
            return None;
        }
        let leg = match self.chamfer_legs.get(&id) {
            Some(&leg) => leg?,
            None if [1., -1.].into_iter().any(|dy| parallel2d(a, b, Vec2::new(0., 0.), Vec2::new(1., dy))) => (a.x - b.x).abs(),
            None => return None,
        };
        // GOST 2.307-2011 §5.44 limits the leg on paper.
        (!omitted || leg / self.transform.scale <= 1.0).then_some(([a, b], leg))
    }

    pub fn chamfer_targets(&self, omitted: bool) -> impl Iterator<Item = (TopoId, [[f64; 2]; 2])> + '_ {
        self.straight_targets().filter(move |(id, _)| self.chamfer_edge(*id, omitted).is_some())
    }

    pub(super) fn resolve_chamfer(&self, dimension: &ChamferDimension) -> Option<LinearDimension> {
        let ([a, b], nominal_mm) = self.chamfer_edge(TopoId::parse(&dimension.chamfer_edge)?, dimension.omitted)?;
        let anchors = [a, b].map(|p| self.transform.paper(p.into()));
        let placement = dimension.placement;
        if !placement.iter().all(|v| v.is_finite()) {
            return None;
        }
        let distance = |i: usize| (placement[i] - (anchors[0][i] + anchors[1][i]) * 0.5).abs();
        let direction = if distance(1) >= distance(0) { LinearDirection::Horizontal } else { LinearDirection::Vertical };
        Some(LinearDimension {
            anchors,
            placement,
            direction,
            nominal_mm,
            mark: LinearMark::Chamfer45,
            reference: dimension.reference,
            role: dimension.role,
            qualifier: dimension.qualifier,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            tolerance: dimension.tolerance.clone(),
        })
    }

    fn incline(&self, id: TopoId) -> Option<([Vec2; 2], f64)> {
        let edge = self.data.straight_edges.get(&id)?;
        let [a, b] = edge.endpoints;
        let slope = (b.y - a.y) / (b.x - a.x);
        (slope.is_finite() && slope != 0.0 && !edge.visible.is_empty()).then_some((edge.endpoints, slope))
    }

    pub fn slope_targets(&self) -> impl Iterator<Item = (TopoId, [[f64; 2]; 2])> + '_ {
        self.straight_targets().filter(|(id, _)| self.incline(*id).is_some())
    }

    // Opposite generators of a horizontal cone must span a common axial interval.
    pub fn taper_gradient(&self, first: TopoId, second: TopoId) -> Option<f64> {
        Some(self.taper_geometry(first, second)?.0)
    }

    fn taper_geometry(&self, first: TopoId, second: TopoId) -> Option<(f64, [Vec2; 2])> {
        let ordered = |[a, b]: [Vec2; 2]| if a.x < b.x { [a, b] } else { [b, a] };
        let (first_edge, m) = self.incline(first)?;
        let [a, b] = ordered(first_edge);
        let [c, d] = ordered(self.incline(second)?.0);
        let mirror = |p: Vec2| Vec2::new(p.x, -p.y);
        if a.x.max(c.x) >= b.x.min(d.x) || !parallel2d(a, b, mirror(c), mirror(d)) {
            return None;
        }
        // At each end of the overlap one generator has an exact endpoint.
        let left = if a.x >= c.x { orient2d_det(c, d, a) } else { -orient2d_det(a, b, c) };
        let right = if b.x <= d.x { orient2d_det(c, d, b) } else { -orient2d_det(a, b, d) };
        if left != 0.0 && right != 0.0 && left.signum() != right.signum() {
            return None;
        }
        let side = if left != 0.0 { left } else { right };
        let start = a.x.max(c.x);
        let end = b.x.min(d.x);
        let y = (a.y + m * (start - a.x) + c.y - m * (start - c.x)) / 2.0;
        (side != 0.0 && y.is_finite()).then_some((2.0 * m * side.signum(), [Vec2::new(start, y), Vec2::new(end, y)]))
    }

    pub(super) fn resolve_slope(&self, d: &SlopeDimension) -> Option<SlopeLine> {
        let id = TopoId::parse(&d.slope_edge)?;
        let edge = self.data.straight_edges.get(&id)?;
        let [a, b] = edge.endpoints;
        let tip = Vec2::new(a.x + (b.x - a.x) * d.fraction, a.y + (b.y - a.y) * d.fraction);
        let (gradient, segment) = match (&d.opposite, d.format) {
            (Some(other), SlopeFormat::Taper) => self.taper_geometry(id, TopoId::parse(other)?)?,
            (_, SlopeFormat::Taper) | (Some(_), _) => return None,
            _ => {
                let segment =
                    if d.direct { *edge.visible.iter().find(|[p, q]| (p.x.min(q.x)..=p.x.max(q.x)).contains(&tip.x))? } else { edge.endpoints };
                (self.incline(id)?.1, segment)
            }
        };
        if !gradient.is_finite()
            || !(1.0 / gradient).is_finite()
            || !(gradient * 1000.0).is_finite()
            || !(0.0..=1.0).contains(&d.fraction)
            || !d.placement.iter().all(|x| x.is_finite())
        {
            return None;
        }
        let baseline = d.direct.then(|| {
            let [p, q] = segment;
            let ordered = if p.x < q.x { [p, q] } else { [q, p] };
            ordered.map(|v| self.transform.paper(v.into()))
        });
        Some(SlopeLine {
            tip: self.transform.paper(tip.into()),
            placement: d.placement,
            gradient: gradient.abs(),
            rises_right: gradient > 0.0,
            baseline,
            reference: d.reference,
            role: d.role,
            qualifier: d.qualifier,
        })
    }

    pub fn slope_fraction(&self, id: TopoId, point: [f64; 2]) -> Option<f64> {
        Some(self.segment_fraction(self.incline(id)?.0, point))
    }

    pub fn edge_fraction(&self, id: TopoId, point: [f64; 2]) -> Option<f64> {
        let edge = self.data.straight_edges.get(&id)?;
        let [a, b] = edge.visible.first().copied().unwrap_or(edge.endpoints);
        Some(self.segment_fraction([a, b], point))
    }

    fn segment_fraction(&self, [a, b]: [Vec2; 2], point: [f64; 2]) -> f64 {
        let [ax, ay] = self.transform.paper(a.into());
        let [bx, by] = self.transform.paper(b.into());
        let (dx, dy) = (bx - ax, by - ay);
        let len_sq = dx * dx + dy * dy;
        if len_sq == 0.0 {
            return 0.5;
        }
        (((point[0] - ax) * dx + (point[1] - ay) * dy) / len_sq).clamp(0.0, 1.0)
    }

    fn rect_edges_resolved(&self, edges: &[String; 2]) -> Option<[(&ProjectedStraightEdge, f64); 2]> {
        let [a, b] = edges.each_ref().map(|id| {
            let key = TopoId::parse(id)?;
            self.data.straight_edges.get(&key).or_else(|| self.data.hole_patterns.axes.get(&key))
        });
        let (a, b) = (a?, b?);
        let [p0, p1] = a.endpoints;
        let [q0, q1] = b.endpoints;
        let (da, db) = (Vec2::new(p1.x - p0.x, p1.y - p0.y), Vec2::new(q1.x - q0.x, q1.y - q0.y));
        let (la, lb) = (libm::hypot(da.x, da.y), libm::hypot(db.x, db.y));
        if la == 0.0 || lb == 0.0 {
            return None;
        }
        let cos = (da.x * db.x + da.y * db.y).abs() / (la * lb);
        (cos <= 1e-6).then_some([(a, la), (b, lb)])
    }

    pub fn rect_section_pair(&self, edges: &[String; 2]) -> bool {
        self.rect_edges_resolved(edges).is_some()
    }

    pub(super) fn resolve_rect_section(&self, dimension: &RectSectionDimension) -> Option<RectSectionLine> {
        if !(0.0..=1.0).contains(&dimension.fraction) || !dimension.placement.iter().all(|x| x.is_finite()) {
            return None;
        }
        let [(first, first_side_mm), (_, second_side_mm)] = self.rect_edges_resolved(&dimension.rect_edges)?;
        let [a, b] = first.visible.first().copied().unwrap_or(first.endpoints);
        let tip = Vec2::new(a.x + (b.x - a.x) * dimension.fraction, a.y + (b.y - a.y) * dimension.fraction);
        Some(RectSectionLine {
            tip: self.transform.paper(tip.into()),
            placement: dimension.placement,
            first_side_mm,
            second_side_mm,
            reference: dimension.reference,
            role: dimension.role,
            qualifier: dimension.qualifier,
            tolerance: dimension.tolerance.clone(),
        })
    }

    pub(super) fn corner_guides(&self, dimension: &DrawingDimension) -> [Option<[[f64; 2]; 2]>; 2] {
        dimension.anchors.each_ref().map(|anchor| {
            if anchor.kind != AnchorKind::RoundedCorner {
                return None;
            }
            let id = TopoId::parse(&anchor.id)?;
            Some(self.data.corners.get(&id)?.map(|point| self.transform.paper(point.into())))
        })
    }

    pub(super) fn layout_corner_guides(&self, dimension: &LinearDimension, guides: [Option<[[f64; 2]; 2]>; 2], strokes: &mut Vec<Stroke<'static>>) {
        for (to, ends) in dimension.anchors.into_iter().zip(guides) {
            for from in ends.into_iter().flatten() {
                strokes.push(Stroke {
                    element: DrawingElement::ExtensionLine,
                    geometry: Geometry::Line { from, to },
                    width_mm: self.ext_line.width_mm,
                    dash_mm: self.ext_line.dash_mm,
                    dash_phase_mm: 0.0,
                    round_caps: false,
                });
            }
        }
    }
}

/// Intersect the two straight sides beyond the points where they meet the arc.
fn corner_id(arc: TopoId, mut sides: [TopoId; 2]) -> TopoId {
    sides.sort_unstable();
    TopoId::derive("drawing.rounded_corner").id(arc).id(sides[0]).id(sides[1]).finish()
}

fn rounded_corner([[a, b], [c, d]]: [[Vec2; 2]; 2]) -> Option<(Vec2, [Vec2; 2])> {
    if b == d || parallel2d(a, b, c, d) {
        return None;
    }
    let t = orient2d_det(c, d, b) / (orient2d_det(c, d, a) - orient2d_det(c, d, b));
    let s = orient2d_det(a, b, d) / (orient2d_det(a, b, c) - orient2d_det(a, b, d));
    let point = Vec2::new(b.x + (b.x - a.x) * t, b.y + (b.y - a.y) * t);
    (t > 0.0 && s > 0.0 && point.x.is_finite() && point.y.is_finite()).then_some((point, [b, d]))
}

/// Marks the common ends of consecutive collinear dimensions when either span is too short for two arrows.
pub(super) fn chain_ends(lines: &[(DimensionView, DimensionLine)], min_inside_span_mm: f64) -> Vec<[DimensionEnd; 2]> {
    let key = |point: [f64; 2]| point.map(coordinate_key);
    let mut junctions = Vec::with_capacity(2 * lines.len());
    let mut origins = BTreeSet::new();
    let mut ends = vec![[DimensionEnd::Arrow; 2]; lines.len()];
    for (index, (view, line)) in lines.iter().enumerate() {
        if let Some(origin) = line.ordinate_origin() {
            ends[index][origin] =
                if origins.insert((*view, key(line.along), key(line.tips[origin]))) { DimensionEnd::Dot } else { DimensionEnd::SharedDot };
            continue;
        }
        for (end, tip) in line.tips.into_iter().enumerate() {
            junctions.push(((*view, key(line.along), key(tip)), end, index));
        }
    }
    junctions.sort_unstable();

    for matching in junctions.chunk_by(|a, b| a.0 == b.0) {
        if let [(_, 0, following), (_, 1, preceding)] = matching
            && lines[*preceding].1.span.min(lines[*following].1.span) < min_inside_span_mm
        {
            ends[*preceding][1] = DimensionEnd::Dot;
            ends[*following][0] = DimensionEnd::SharedDot;
        }
    }
    ends
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum LabelAxis {
    Normal { direction: [u64; 2], projection: u64 },
    Ray { vertex: [u64; 2], angle: u64 },
}

pub(super) struct AlignedLabel {
    view: DimensionView,
    axis: LabelAxis,
    level: f64,
    index: usize,
    side: f64,
}

impl AlignedLabel {
    pub(super) fn linear(view: DimensionView, line: &DimensionLine, index: usize) -> Self {
        let [dx, dy] = line.along;
        let [x, y] = line.tips[0];
        let projection = line.midpoint_projection();
        let axis = LabelAxis::Normal { direction: line.along.map(coordinate_key), projection: coordinate_key(projection) };
        Self { view, axis, level: x * -dy + y * dx, index, side: 0.0 }
    }

    pub(super) fn angular(view: DimensionView, line: &AngularLine, index: usize) -> Self {
        let axis = LabelAxis::Ray { vertex: line.center.map(coordinate_key), angle: coordinate_key(line.bisector_rad()) };
        Self { view, axis, level: line.radius_mm, index, side: 0.0 }
    }

    /// An ordinate number sits at the measured ray; stagger numbers sharing that extension.
    pub(super) fn angular_ordinate(view: DimensionView, center: [f64; 2], measured_rad: f64, radius_mm: f64, index: usize) -> Self {
        let angle = measured_rad.rem_euclid(std::f64::consts::TAU);
        let axis = LabelAxis::Ray { vertex: center.map(coordinate_key), angle: coordinate_key(angle) };
        Self { view, axis, level: radius_mm, index, side: 0.0 }
    }
}

/// Stagger only numbers that share a normal or a radial ray through their midpoints.
pub(super) fn stagger_sides(labels: &mut [AlignedLabel], max_gap: f64) -> impl Iterator<Item = (usize, f64)> {
    labels.sort_unstable_by(|a, b| a.view.cmp(&b.view).then(a.axis.cmp(&b.axis)).then(a.level.total_cmp(&b.level)).then(a.index.cmp(&b.index)));
    for group in labels.chunk_by_mut(|a, b| a.view == b.view && a.axis == b.axis) {
        for i in 1..group.len() {
            let gap = group[i].level - group[i - 1].level;
            if gap > 0.0 && gap <= max_gap {
                if group[i - 1].side == 0.0 {
                    group[i - 1].side = -1.0;
                }
                group[i].side = -group[i - 1].side;
            }
        }
    }
    labels.iter().map(|label| (label.index, label.side))
}

fn arc_fraction(arc: &ProjectedArc, point: Vec2) -> Option<f64> {
    use std::f64::consts::TAU;

    let projected = arc
        .visible
        .iter()
        .filter_map(|&[a, b]| {
            let (dx, dy) = (b.x - a.x, b.y - a.y);
            let length = libm::hypot(dx, dy);
            (length > 0.0).then(|| {
                let along = [dx / length, dy / length];
                let t = ((point.x - a.x) * along[0] + (point.y - a.y) * along[1]).clamp(0.0, length);
                let near = Vec2::new(a.x + along[0] * t, a.y + along[1] * t);
                (libm::hypot(near.x - point.x, near.y - point.y), near)
            })
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map_or(point, |(_, near)| near);
    let (dx, dy) = (projected.x - arc.center.x, projected.y - arc.center.y);
    if (dx == 0.0 && dy == 0.0) || arc.sweep <= 0.0 || !dx.is_finite() || !dy.is_finite() {
        return None;
    }
    let offset = (libm::atan2(dy, dx) - arc.start).rem_euclid(TAU);
    if offset <= arc.sweep {
        Some(offset / arc.sweep)
    } else if libm::cos(offset) >= libm::cos(offset - arc.sweep) {
        Some(0.0)
    } else {
        Some(1.0)
    }
}

/// Direction of an edge's ray away from the angular vertex: towards its farther endpoint.
fn outward_ray(edge: &ProjectedStraightEdge, center: Vec2) -> Option<f64> {
    let [a, b] = edge.endpoints;
    let (da, db) = (libm::hypot(a.x - center.x, a.y - center.y), libm::hypot(b.x - center.x, b.y - center.y));
    let far = if da >= db { a } else { b };
    let (dx, dy) = (far.x - center.x, far.y - center.y);
    (libm::hypot(dx, dy) > 0.0).then(|| libm::atan2(dy, dx))
}

fn supports(kind: AnchorKind, [from, to]: [[f64; 2]; 2], direction: LinearDirection) -> bool {
    if kind != AnchorKind::Bend {
        return true;
    }
    match direction {
        LinearDirection::Horizontal => from[0] == to[0] && from[1] != to[1],
        LinearDirection::Vertical => from[1] == to[1] && from[0] != to[0],
        LinearDirection::Aligned => false,
    }
}

fn segments_axial_bounds(segments: &[[Vec2; 2]], origin: Vec2, dir: Vec2) -> Option<(f64, f64)> {
    let mut min_t = f64::INFINITY;
    let mut max_t = f64::NEG_INFINITY;
    for &[a, b] in segments {
        for p in [a, b] {
            let t = (p.x - origin.x) * dir.x + (p.y - origin.y) * dir.y;
            min_t = min_t.min(t);
            max_t = max_t.max(t);
        }
    }
    (min_t.is_finite() && max_t.is_finite()).then_some((min_t, max_t))
}

fn cylinder_axial_bounds(cyl: &ProjectedCylinder) -> Option<(f64, f64)> {
    let mut min_t = f64::INFINITY;
    let mut max_t = f64::NEG_INFINITY;
    for side in &cyl.visible_sides {
        if let Some((a, b)) = segments_axial_bounds(side, cyl.axis_origin, cyl.axis_dir) {
            min_t = min_t.min(a);
            max_t = max_t.max(b);
        }
    }
    (min_t.is_finite() && max_t.is_finite()).then_some((min_t, max_t))
}

fn angular_rays(edges: &[&ProjectedStraightEdge; 2]) -> [(f64, usize); 4] {
    use std::f64::consts::TAU;
    let mut rays: [(f64, usize); 4] = std::array::from_fn(|index| {
        let edge = index / 2;
        // Compute both directions directly. Adding PI to a rounded angle can
        // move the bisector of a symmetric pair by one representable value.
        let [a, b] = edges[edge].endpoints;
        let (from, to) = if index % 2 == 0 { (a, b) } else { (b, a) };
        let angle = libm::atan2(to.y - from.y, to.x - from.x);
        (angle.rem_euclid(TAU), edge)
    });
    rays.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    rays
}

fn fallback_angular_direction(rays: &[(f64, usize); 4]) -> f64 {
    use std::f64::consts::{PI, TAU};
    let mut best: Option<(f64, f64)> = None;
    for index in 0..4 {
        let next = (index + 1) % 4;
        let sweep = (rays[next].0 - rays[index].0).rem_euclid(TAU);
        if sweep > 0.0 && sweep < PI && best.is_none_or(|(smallest, _)| sweep < smallest) {
            best = Some((sweep, rays[index].0 + sweep / 2.0));
        }
    }
    best.map_or(0.0, |(_, direction)| direction)
}

fn point_cloud_bounds(points: &[[f64; 2]], normal: [f64; 2]) -> Option<([f64; 2], f64, f64)> {
    if points.is_empty() {
        return None;
    }
    let mut sum = [0.0_f64; 2];
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    for point in points {
        sum[0] += point[0];
        sum[1] += point[1];
        let value = point[0] * normal[0] + point[1] * normal[1];
        min = min.min(value);
        max = max.max(value);
    }
    let count = points.len() as f64;
    Some(([sum[0] / count, sum[1] / count], min, max))
}

fn smart_side_signs(component: Option<f64>) -> [f64; 2] {
    match component {
        Some(value) if value > 0.0 => [1.0, -1.0],
        Some(value) if value < 0.0 => [-1.0, 1.0],
        _ => [1.0, -1.0],
    }
}

fn push_smart_candidate(out: &mut Vec<[f64; 2]>, point: [f64; 2]) {
    if point.iter().all(|value| value.is_finite()) && !out.contains(&point) {
        out.push(point);
    }
}

fn push_radial_levels(center: [f64; 2], direction: [f64; 2], radius: f64, first: f64, spacing: f64, max_level: usize, out: &mut Vec<[f64; 2]>) {
    for level in 0..=max_level {
        let distance = radius + first + spacing * level as f64;
        push_smart_candidate(out, [center[0] + direction[0] * distance, center[1] + direction[1] * distance]);
    }
}

#[derive(Clone, Copy)]
enum OffsetAxis {
    X,
    Y,
}

fn smart_circle_outside(
    center: [f64; 2],
    radius: f64,
    cursor: Option<[f64; 2]>,
    first: f64,
    spacing: f64,
    max_level: usize,
    out: &mut Vec<[f64; 2]>,
) {
    let order: [(OffsetAxis, f64); 4] = match cursor.map(|c| [c[0] - center[0], c[1] - center[1]]) {
        Some([dx, dy]) if dx != 0.0 || dy != 0.0 => {
            if dx.abs() >= dy.abs() {
                let sign = dx.signum();
                [(OffsetAxis::X, sign), (OffsetAxis::X, -sign), (OffsetAxis::Y, 1.0), (OffsetAxis::Y, -1.0)]
            } else {
                let sign = dy.signum();
                [(OffsetAxis::Y, sign), (OffsetAxis::Y, -sign), (OffsetAxis::X, 1.0), (OffsetAxis::X, -1.0)]
            }
        }
        _ => [(OffsetAxis::X, 1.0), (OffsetAxis::X, -1.0), (OffsetAxis::Y, 1.0), (OffsetAxis::Y, -1.0)],
    };
    for (axis, sign) in order {
        for level in 0..=max_level {
            let distance = radius + first + spacing * level as f64;
            let point = match axis {
                OffsetAxis::X => [center[0] + sign * distance, center[1]],
                OffsetAxis::Y => [center[0], center[1] + sign * distance],
            };
            push_smart_candidate(out, point);
        }
    }
}

/// Reports holes hidden by or intersected by `breaks`, and dimensions on `view` that lose a support.
pub(super) fn analyze_part_break_impact(
    unbroken: &ProjectionTargets,
    annotations: &[DrawingAnnotation],
    view: DimensionView,
    breaks: &[super::PartBreak],
    transform: &super::ViewTransform,
) -> super::PartBreakImpact {
    let mut x_breaks: Vec<(f64, f64)> = Vec::new();
    let mut y_breaks: Vec<(f64, f64)> = Vec::new();
    for b in breaks {
        if !(b.start.is_finite() && b.end.is_finite() && b.start < b.end) {
            continue;
        }
        match b.axis {
            super::BreakAxis::Horizontal => x_breaks.push((b.start, b.end)),
            super::BreakAxis::Vertical => y_breaks.push((b.start, b.end)),
        }
    }
    let mut hidden_holes = Vec::new();
    let mut partial_holes = Vec::new();
    for (&id, circle) in &unbroken.projected_circles {
        let mut hidden = false;
        let mut partial = false;
        for (coord, list) in [(circle.center.x, &x_breaks), (circle.center.y, &y_breaks)] {
            for &(s, e) in list {
                if coord - circle.radius >= s && coord + circle.radius <= e {
                    hidden = true;
                } else if coord + circle.radius > s && coord - circle.radius < e {
                    partial = true;
                }
            }
        }
        if hidden {
            hidden_holes.push(id);
        } else if partial {
            partial_holes.push(id);
        }
    }
    let _ = transform;
    let clipped = unbroken.clipped_to_breaks(&x_breaks, &y_breaks);
    let lost_dimensions = annotations
        .iter()
        .filter(|ann| ann.view() == view)
        .filter(|ann| match ann {
            DrawingAnnotation::Linear(d) => d.anchors.iter().any(|a| {
                let Some(id) = TopoId::parse(&a.id) else { return false };
                unbroken.targets.contains_key(&(id, a.kind)) && !clipped.targets.contains_key(&(id, a.kind))
            }),
            DrawingAnnotation::Angular(d) => d.edges.iter().any(|e| {
                let Some(id) = TopoId::parse(e) else { return false };
                unbroken.straight_edges.contains_key(&id) && !clipped.straight_edges.contains_key(&id)
            }),
            DrawingAnnotation::ArcLength(d) => {
                TopoId::parse(&d.arc).is_some_and(|id| unbroken.arcs.contains_key(&id) && !clipped.arcs.contains_key(&id))
            }
            DrawingAnnotation::Radius(d) => TopoId::parse(&d.arc).is_some_and(|id| {
                (unbroken.arcs.contains_key(&id) && !clipped.arcs.contains_key(&id))
                    || (unbroken.projected_circles.contains_key(&id) && !clipped.projected_circles.contains_key(&id))
            }),
            DrawingAnnotation::Diameter(d) => TopoId::parse(&d.diameter_target).is_some_and(|id| {
                (unbroken.projected_circles.contains_key(&id) && !clipped.projected_circles.contains_key(&id))
                    || (unbroken.cylinders.contains_key(&id) && !clipped.cylinders.contains_key(&id))
            }),
            DrawingAnnotation::RectSection(d) => d.rect_edges.iter().any(|e| {
                let Some(id) = TopoId::parse(e) else { return false };
                unbroken.straight_edges.contains_key(&id) && !clipped.straight_edges.contains_key(&id)
            }),
            DrawingAnnotation::Chamfer(d) => TopoId::parse(&d.chamfer_edge)
                .is_some_and(|id| unbroken.straight_edges.contains_key(&id) && !clipped.straight_edges.contains_key(&id)),
            DrawingAnnotation::Slope(d) => {
                TopoId::parse(&d.slope_edge).is_some_and(|id| unbroken.straight_edges.contains_key(&id) && !clipped.straight_edges.contains_key(&id))
            }
            DrawingAnnotation::Leader(d) => d.tips.iter().any(|spec| match &spec.target {
                LeaderTarget::Contour { anchor } => {
                    let Some(id) = TopoId::parse(&anchor.id) else { return false };
                    match anchor.kind {
                        AnchorKind::Edge | AnchorKind::Bend => unbroken.straight_edges.contains_key(&id) && !clipped.straight_edges.contains_key(&id),
                        _ => unbroken.targets.contains_key(&(id, anchor.kind)) && !clipped.targets.contains_key(&(id, anchor.kind)),
                    }
                }
                LeaderTarget::Surface { face_id, .. } => {
                    TopoId::parse(face_id).is_some_and(|id| unbroken.faces.contains(&id) && !clipped.faces.contains(&id))
                }
                LeaderTarget::Point { .. } => false,
            }),
            DrawingAnnotation::Roughness(d) => std::iter::once(&d.attachment).chain(d.extra_leaders.iter()).any(|attachment| match attachment {
                RoughnessAttachment::Contour { anchor, .. } => {
                    let Some(id) = TopoId::parse(&anchor.id) else { return false };
                    match anchor.kind {
                        AnchorKind::Edge | AnchorKind::Bend => unbroken.straight_edges.contains_key(&id) && !clipped.straight_edges.contains_key(&id),
                        _ => unbroken.targets.contains_key(&(id, anchor.kind)) && !clipped.targets.contains_key(&(id, anchor.kind)),
                    }
                }
                RoughnessAttachment::Surface { face_id, .. } | RoughnessAttachment::Area { face_id, .. } => {
                    TopoId::parse(face_id).is_some_and(|id| unbroken.faces.contains(&id) && !clipped.faces.contains(&id))
                }
                RoughnessAttachment::Hole { id } => {
                    TopoId::parse(id).is_some_and(|id| unbroken.projected_circles.contains_key(&id) && !clipped.projected_circles.contains_key(&id))
                }
                RoughnessAttachment::DimensionLine { .. } | RoughnessAttachment::Standalone => false,
            }),
        })
        .count();
    super::PartBreakImpact { hidden_holes, partial_holes, lost_dimensions }
}

#[cfg(test)]
mod hole_pattern_tests {
    use super::*;

    #[test]
    fn a_square_grid_needs_a_concentric_contour_to_be_a_circular_row() {
        let holes = [[1., 1.], [-1., 1.], [-1., -1.], [1., -1.]].map(|p| {
            let id = TopoId::derive("test.hole").index(f64::to_bits(p[0])).index(f64::to_bits(p[1])).finish();
            (None, id, Vec2::from(p), 0.1)
        });
        let grid = HolePatterns::detect(holes.into_iter(), &[], &[]);
        assert_eq!(grid.grids.len(), 1);
        assert!(grid.rings.is_empty());
        let circular = HolePatterns::detect(holes.into_iter(), &[(Vec2::default(), 3.)], &[]);
        assert_eq!(circular.rings.len(), 1);
        assert!(circular.grids.is_empty());
    }

    #[test]
    fn concentric_hole_rows_and_different_faces_stay_distinct() {
        use std::f64::consts::TAU;
        let face_a = TopoId::derive("face.a").finish();
        let face_b = TopoId::derive("face.b").finish();
        let mut holes = Vec::new();
        // Inner ring: 6 holes of diameter 10 on R = 15 (face A).
        for k in 0..6 {
            let (s, c) = libm::sincos(k as f64 * TAU / 6.0);
            let id = TopoId::derive("inner").index(k).finish();
            holes.push((Some(face_a), id, Vec2::new(15.0 * c, 15.0 * s), 5.0));
        }
        // Outer ring: 8 holes of diameter 10 on R = 24 (face A).
        for k in 0..8 {
            let (s, c) = libm::sincos(k as f64 * TAU / 8.0);
            let id = TopoId::derive("outer").index(k).finish();
            holes.push((Some(face_a), id, Vec2::new(24.0 * c, 24.0 * s), 5.0));
        }
        // Separate ring on face B: 4 holes of diameter 10 on R = 24.
        for k in 0..4 {
            let (s, c) = libm::sincos(k as f64 * TAU / 4.0);
            let id = TopoId::derive("face_b").index(k).finish();
            holes.push((Some(face_b), id, Vec2::new(24.0 * c, 24.0 * s), 5.0));
        }
        let patterns = HolePatterns::detect(holes.into_iter(), &[], &[]);
        assert_eq!(patterns.groups.len(), 3);
        let inner_id = TopoId::derive("inner").index(0).finish();
        let outer_id = TopoId::derive("outer").index(0).finish();
        let face_b_id = TopoId::derive("face_b").index(0).finish();
        assert_eq!(patterns.counts.get(&inner_id), Some(&6));
        assert_eq!(patterns.counts.get(&outer_id), Some(&8));
        assert_eq!(patterns.counts.get(&face_b_id), Some(&4));
        assert_ne!(patterns.member_groups[&inner_id], patterns.member_groups[&outer_id]);
        assert_ne!(patterns.member_groups[&outer_id], patterns.member_groups[&face_b_id]);
    }

    fn test_hole(face: Option<TopoId>, name: &str, point: [f64; 2], radius: f64) -> (Option<TopoId>, TopoId, Vec2, f64) {
        let id = TopoId::derive("test.hole").id(TopoId::derive(name).finish()).finish();
        (face, id, Vec2::from(point), radius)
    }

    #[test]
    fn partial_circular_row_accepts_equal_steps_and_rejects_unequal() {
        use std::f64::consts::TAU;
        let ring_holes = |angles: &[f64]| -> Vec<_> {
            angles
                .iter()
                .enumerate()
                .map(|(k, &deg)| {
                    let (s, c) = libm::sincos(deg.to_radians());
                    test_hole(None, &format!("p{k}"), [12.0 * c, 12.0 * s], 2.0)
                })
                .collect()
        };
        let angles: Vec<f64> = (0..6).map(|k| 15.0 * k as f64).collect();
        let patterns = HolePatterns::detect(ring_holes(&angles).into_iter(), &[], &[]);
        assert_eq!(patterns.rings.len(), 1);
        let ring = patterns.rings.values().next().unwrap();
        assert!(ring.partial);
        assert_eq!(ring.angles.len(), 6);
        assert!(mcadr_ops::within_rounding(ring.step - (15.0_f64).to_radians(), TAU));
        assert_eq!(patterns.groups.len(), 1);
        assert_eq!(patterns.counts.len(), 6);
        assert!(patterns.groups.values().all(|g| g.kind == HoleGroupKind::CircularRow && g.count == 6));

        let mut unequal = angles.clone();
        unequal[3] = 47.0;
        let broken = HolePatterns::detect(ring_holes(&unequal).into_iter(), &[], &[]);
        assert!(broken.rings.is_empty());
        assert!(broken.groups.is_empty());
    }

    #[test]
    fn multiple_circular_rows_with_different_centres_stay_distinct() {
        use std::f64::consts::TAU;
        let mut holes = Vec::new();
        for k in 0..6 {
            let (s, c) = libm::sincos(k as f64 * TAU / 6.0);
            holes.push(test_hole(None, &format!("a{k}"), [-30.0 + 10.0 * c, 10.0 * s], 2.0));
        }
        for k in 0..6 {
            let (s, c) = libm::sincos((15.0 * k as f64).to_radians());
            holes.push(test_hole(None, &format!("b{k}"), [30.0 + 12.0 * c, 12.0 * s], 2.0));
        }
        let patterns = HolePatterns::detect(holes.into_iter(), &[], &[]);
        assert_eq!(patterns.rings.len(), 2);
        assert_eq!(patterns.groups.len(), 2);
        assert_eq!(patterns.counts.len(), 12);
        assert_eq!(patterns.counts.values().filter(|&&count| count == 6).count(), 12);
        let rings: Vec<_> = patterns.rings.values().collect();
        assert!(rings.iter().any(|r| !r.partial && r.angles.len() == 6 && (r.circle.center.x + 30.).abs() < 1e-9));
        assert!(rings.iter().any(|r| r.partial && r.angles.len() == 6 && (r.circle.center.x - 30.).abs() < 1e-9));
        assert!(patterns.groups.values().all(|g| g.kind == HoleGroupKind::CircularRow && g.count == 6));
    }

    #[test]
    fn incomplete_grid_and_pitch_require_intermediate_nodes() {
        let mut holes = Vec::new();
        for x in [0., 10., 20.] {
            for y in [0., 10., 20.] {
                if x == 10. && y == 10. {
                    continue;
                }
                holes.push(test_hole(None, &format!("h{}_{}", x as i32, y as i32), [x, y], 3.0));
            }
        }
        let patterns = HolePatterns::detect(holes.into_iter(), &[], &[]);
        assert_eq!(patterns.groups.len(), 1);
        let group = patterns.groups.values().next().unwrap();
        assert_eq!(group.kind, HoleGroupKind::Grid);
        assert_eq!(group.count, 8);
        assert_eq!(patterns.counts.len(), 8);
        assert_eq!(patterns.pitch([[0., 0.], [20., 0.]], LinearDirection::Horizontal), Some((2, 10.)));
        assert_eq!(patterns.pitch([[0., 10.], [20., 10.]], LinearDirection::Horizontal), None);
        assert_eq!(patterns.pitch([[0., 0.], [0., 20.]], LinearDirection::Vertical), Some((2, 10.)));
        assert_eq!(patterns.pitch([[10., 0.], [10., 20.]], LinearDirection::Vertical), None);
    }

    #[test]
    fn separate_groups_of_one_diameter_stay_distinct() {
        let mut holes = Vec::new();
        // Two separate 2x2 grids and one single hole, all the same diameter.
        for x in [0., 10.] {
            for y in [0., 10.] {
                holes.push(test_hole(None, &format!("g1_{}_{}", x as i32, y as i32), [x, y], 3.0));
                holes.push(test_hole(None, &format!("g2_{}_{}", x as i32, y as i32), [50. + x, y], 3.0));
            }
        }
        holes.push(test_hole(None, "single", [100., 0.], 3.0));
        let patterns = HolePatterns::detect(holes.into_iter(), &[], &[]);
        assert_eq!(patterns.groups.len(), 2);
        assert!(patterns.groups.values().all(|g| g.kind == HoleGroupKind::Grid && g.count == 4));
        assert_eq!(patterns.counts.len(), 8);
        assert!(!patterns.counts.contains_key(&TopoId::derive("test.hole").id(TopoId::derive("single").finish()).finish()));

        // Two linear rows with different steps and offsets do not merge into a grid.
        let mut rows = Vec::new();
        for k in 0..3 {
            rows.push(test_hole(None, &format!("r1_{k}"), [10. * k as f64, 0.], 3.0));
            rows.push(test_hole(None, &format!("r2_{k}"), [5. + 12. * k as f64, 30.], 3.0));
        }
        let patterns = HolePatterns::detect(rows.into_iter(), &[], &[]);
        assert_eq!(patterns.groups.len(), 2);
        assert!(patterns.groups.values().all(|g| g.kind == HoleGroupKind::LinearRow && g.count == 3));
        assert_eq!(patterns.counts.len(), 6);
    }

    #[test]
    fn section_edge_ids_are_undirected_and_normalize_negative_zero() {
        let a = Vec2::new(0.0, -0.0);
        let b = Vec2::new(10.0, 5.0);
        let (id, endpoints) = section_edge_line([a, b]).unwrap();
        let (reversed_id, reversed_endpoints) = section_edge_line([b, a]).unwrap();
        let (zero_id, _) = section_edge_line([Vec2::new(0.0, 0.0), b]).unwrap();
        assert_eq!(id, reversed_id);
        assert_eq!(id, zero_id);
        assert_eq!(endpoints, reversed_endpoints);
        assert_ne!(id, section_edge_line([a, Vec2::new(11.0, 5.0)]).unwrap().0);
        assert!(section_edge_line([a, Vec2::new(0.0, 0.0)]).is_none());
    }

    #[test]
    fn split_collinear_bend_line_is_dimensionable() {
        use crate::drawing::{ViewTransform, load_standard};
        use mcadr_ops::{BendCenter, Op, Value as Feature};
        let graph = crate::parse(include_str!("../../../../tests/models/sheet_v_tabs.json")).unwrap();
        let eval = mcadr_graph::Evaluator::default().evaluate(&graph);
        let mut flat = graph
            .nodes()
            .iter()
            .zip(&eval.results)
            .find_map(|(n, r)| match (&n.op, r.as_ref().ok().map(AsRef::as_ref)) {
                (Op::Unfold { .. }, Some(Feature::Flat(f))) => Some(f.clone()),
                _ => None,
            })
            .expect("sheet_v_tabs should have an unfold");
        let base = flat.bend_centers.first().cloned().expect("at least one bend center");
        let mid = Vec2::new((base.ends[0].x + base.ends[1].x) * 0.5, (base.ends[0].y + base.ends[1].y) * 0.5);
        let q1 = Vec2::new((base.ends[0].x + mid.x) * 0.5, (base.ends[0].y + mid.y) * 0.5);
        let q3 = Vec2::new((mid.x + base.ends[1].x) * 0.5, (mid.y + base.ends[1].y) * 0.5);
        let bend_id = base.face;
        flat.bend_centers = vec![
            BendCenter { ends: [base.ends[0], q1], face: bend_id, ..base.clone() },
            BendCenter { ends: [q3, base.ends[1]], face: bend_id, ..base.clone() },
        ];
        let template = load_standard("ESKD", None).expect("built-in ESKD");
        let style = TextStyle::gost(3.5);
        let geom = DimensionGeometry::flat(&flat, ViewTransform::affine([0.0, 0.0], [0.0, 0.0], 1.0), &template, style);
        let edge = geom.data.straight_edges.get(&bend_id).expect("split bend should be kept as a dimension target");
        assert_eq!(edge.visible.len(), 2);
        assert!(geom.data.targets.contains_key(&(bend_id, AnchorKind::Bend)));
        assert!(geom.data.targets.contains_key(&(bend_id, AnchorKind::Edge)));

        // Verify smart/linear parallel-edge dimensioning (AnchorKind::Edge to AnchorKind::Edge)
        // between a contour edge parallel to the split bend line and the bend line itself.
        let [b0, b1] = edge.endpoints;
        let parallel_edge = flat
            .ids
            .iter()
            .zip(&flat.pieces)
            .find_map(|(&id, piece)| match *piece {
                FlatPiece::Line(s, e) if s != e && parallel2d(b0, b1, s, e) && orient2d_det(b0, b1, s).abs() > 1e-6 => Some(id),
                _ => None,
            })
            .expect("parallel contour edge to bend line");
        let direction = if (b1.y - b0.y).abs() < (b1.x - b0.x).abs() { LinearDirection::Vertical } else { LinearDirection::Horizontal };
        let dim = DrawingDimension {
            view: DimensionView::Flat,
            anchors: [
                Anchor { id: format!("{parallel_edge:?}"), kind: AnchorKind::Edge },
                Anchor { id: format!("{bend_id:?}"), kind: AnchorKind::Edge },
            ],
            direction,
            placement: [0.0, 0.0],
            square: false,
            from_zero: false,
            reference: false,
            no_removal: false,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            note: None,
            note_below: None,
            role: Default::default(),
            qualifier: Default::default(),
            surface_link: Default::default(),
            tolerance: None,
        };
        let resolved = geom.resolve(&dim).expect("edge-to-bend linear dimension on flat must resolve");
        assert!(resolved.nominal_mm > 0.0);
    }
    #[test]
    fn flat_hole_circles_and_datum_helpers() {
        use crate::drawing::{ViewTransform, load_standard};
        use mcadr_ops::{Op, Value as Feature};
        let graph = crate::parse(include_str!("../../../../tests/models/sheet_pattern_cuts.json")).unwrap();
        let eval = mcadr_graph::Evaluator::default().evaluate(&graph);
        let flat = graph
            .nodes()
            .iter()
            .zip(&eval.results)
            .find_map(|(node, result)| match (&node.op, result.as_ref().ok().map(AsRef::as_ref)) {
                (Op::Unfold { .. }, Some(Feature::Flat(flat))) => Some(flat.clone()),
                _ => None,
            })
            .expect("sheet_pattern_cuts has an unfold");
        let template = load_standard("ESKD", None).unwrap();
        let transform = ViewTransform::affine([50.0, 40.0], [0.0, 0.0], 1.0);
        let geometry = DimensionGeometry::flat(&flat, transform.clone(), &template, TextStyle::gost(2.5));
        let circles = geometry.hole_circles();
        assert_eq!(circles.len(), 6);
        assert!(circles.windows(2).all(|pair| pair[0].0 < pair[1].0), "hole circles must be sorted by id");
        assert!(circles.iter().all(|(_, center, radius)| *radius > 0.0 && center.iter().all(|value| value.is_finite())));
        assert_eq!(geometry.datum_point(None), Some(transform.minimum));
        let (first_id, first_center, _) = circles[0];
        let center_anchor = Anchor { id: format!("{first_id:?}"), kind: AnchorKind::Center };
        assert_eq!(geometry.datum_point(Some(&center_anchor)), Some(first_center));
        let candidates = geometry.anchor_candidates();
        assert!(!candidates.is_empty());
        let paper = [61.0, 47.0];
        let model = geometry.model_point(paper);
        assert_eq!(geometry.paper_point(model), paper);
        let mut expected = (&candidates[0].0, f64::INFINITY);
        for (anchor, point) in &candidates {
            let mapped = geometry.paper_point(*point);
            let distance = libm::hypot(mapped[0] - paper[0], mapped[1] - paper[1]);
            if distance < expected.1 {
                expected = (anchor, distance);
            }
        }
        assert_eq!(geometry.nearest_anchor(paper, 1e6).as_ref(), Some(expected.0));
        let (anchor, point) = &candidates[0];
        let paper = geometry.paper_point(*point);
        assert_eq!(geometry.nearest_anchor(paper, 0.001).as_ref(), Some(anchor));
        assert!(geometry.nearest_anchor(paper, 0.0).is_none());
        assert!(geometry.nearest_anchor(paper, f64::NAN).is_none());
        let missing = Anchor { id: format!("{:?}", TopoId::derive("missing.hole.datum").finish()), kind: AnchorKind::Center };
        assert_eq!(geometry.datum_point(Some(&missing)), None);
    }
}

#[cfg(test)]
mod curve_rotation_tests {
    use super::*;

    fn radius(fraction: f64, placement: [f64; 2]) -> DrawingAnnotation {
        DrawingAnnotation::Radius(RadiusDimension {
            view: DimensionView::Top,
            arc: "arc".into(),
            fraction,
            placement,
            line_style: RadiusStyle::Short,
            shared_arcs: Vec::new(),
            sphere: SpherePrefix::None,
            reference: false,
            role: DimensionRole::Working,
            qualifier: DimensionQualifier::None,
            note: None,
            note_below: None,
            tolerance: None,
        })
    }

    #[test]
    fn circle_rotation_wraps_fraction_and_rotates_placement() {
        let rotation = CurveRotation { center: [10.0, 20.0], sweep: std::f64::consts::TAU, full_circle: true };
        let rotated = rotation.rotate(&radius(0.25, [30.0, 20.0]), std::f64::consts::FRAC_PI_2).unwrap();
        assert!((rotated.curve_fraction().unwrap() - 0.5).abs() < 1e-12);
        let placement = rotated.placement();
        assert!((placement[0] - 10.0).abs() < 1e-9 && (placement[1] - 40.0).abs() < 1e-9, "{placement:?}");
        let wrapped = rotation.rotate(&radius(0.9, [30.0, 20.0]), std::f64::consts::FRAC_PI_2).unwrap();
        assert!((wrapped.curve_fraction().unwrap() - 0.15).abs() < 1e-12);
    }

    #[test]
    fn arc_rotation_clamps_the_arrow_and_rotates_by_the_applied_angle() {
        let rotation = CurveRotation { center: [0.0, 0.0], sweep: std::f64::consts::FRAC_PI_2, full_circle: false };
        let rotated = rotation.rotate(&radius(0.25, [10.0, 0.0]), std::f64::consts::PI).unwrap();
        assert_eq!(rotated.curve_fraction(), Some(1.0));
        let placement = rotated.placement();
        let expected = std::f64::consts::FRAC_PI_2 * 0.75;
        assert!((placement[0] - 10.0 * libm::cos(expected)).abs() < 1e-9, "{placement:?}");
        assert!((placement[1] - 10.0 * libm::sin(expected)).abs() < 1e-9, "{placement:?}");
        let clamped_start = rotation.rotate(&radius(0.25, [10.0, 0.0]), -std::f64::consts::PI).unwrap();
        assert_eq!(clamped_start.curve_fraction(), Some(0.0));
        let expected = -std::f64::consts::FRAC_PI_2 * 0.25;
        let placement = clamped_start.placement();
        assert!((placement[0] - 10.0 * libm::cos(expected)).abs() < 1e-9, "{placement:?}");
        assert!((placement[1] - 10.0 * libm::sin(expected)).abs() < 1e-9, "{placement:?}");
    }
}
