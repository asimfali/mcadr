//! Dimension geometry shared by drawing preview and PDF export.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::font::{FontFace, TextStyle};
use crate::pdf::{Geometry, Stroke};
use crate::sheet::{
    Align, ChainTightEnd, DimensionArrow, DimensionStyle, DrawingElement, LeaderEnding, LeaderStyle, PlacedText, SheetRect, ToleranceStyle,
};
use crate::tolerance::{self, DimensionTolerance};

/// Role of a dimension on the drawing (GOST 2.307-2011, 4.11–4.15).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DimensionRole {
    #[default]
    Working,
    Overall,
    Mounting,
    Mating,
}

impl DimensionRole {
    pub fn is_working(&self) -> bool {
        *self == Self::Working
    }
}

/// Special qualifier drawn next to a dimension number (GOST 2.307-2011, 4.14–4.15).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DimensionQualifier {
    #[default]
    None,
    ToolControlled,
    Approximate,
    FittingAllowance,
}

impl DimensionQualifier {
    pub fn is_none(&self) -> bool {
        *self == Self::None
    }
}

/// Surface-finish relation between the two supports of a linear dimension
/// (GOST 2.307-2011, clause 4.15: machined vs unmachined).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceLink {
    #[default]
    Unspecified,
    MachinedToMachined,
    UnmachinedToUnmachined,
    MachinedToUnmachined,
}

impl SurfaceLink {
    pub fn is_unspecified(&self) -> bool {
        *self == Self::Unspecified
    }
}

/// Configurable marks and note suppression used while rendering dimension labels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DimensionLabelStyle {
    pub approx_symbol: String,
    pub reference_suffix: String,
    pub tool_controlled_mark: String,
    pub fitting_allowance_mark: String,
    pub all_dimensions_reference: bool,
}

impl Default for DimensionLabelStyle {
    fn default() -> Self {
        Self {
            approx_symbol: "≈".into(),
            reference_suffix: "*".into(),
            tool_controlled_mark: "*".into(),
            fitting_allowance_mark: "*".into(),
            all_dimensions_reference: false,
        }
    }
}

/// Builds a dimension number with GOST qualifier prefix and reference/tool/fitting suffix.
pub fn dimension_label_text(
    prefix: &str,
    core: String,
    reference: bool,
    qualifier: DimensionQualifier,
    note: Option<&str>,
    labels: &DimensionLabelStyle,
) -> String {
    let approx = if qualifier == DimensionQualifier::Approximate { labels.approx_symbol.trim() } else { "" };
    let mut text = format!("{approx}{prefix}{core}");
    let note_body = note.map(str::trim).unwrap_or("");
    let mut marks: Vec<&str> = Vec::new();
    if reference && !labels.all_dimensions_reference {
        marks.push(labels.reference_suffix.trim());
    }
    if qualifier == DimensionQualifier::ToolControlled {
        marks.push(labels.tool_controlled_mark.trim());
    }
    if qualifier == DimensionQualifier::FittingAllowance {
        marks.push(labels.fitting_allowance_mark.trim());
    }
    for mark in marks {
        if !mark.is_empty() && !note_body.starts_with(mark) && !text.ends_with(mark) {
            text.push_str(mark);
        }
    }
    append_note(text, note)
}

/// Direction of measurement on the sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LinearDirection {
    Horizontal,
    Vertical,
    Aligned,
}

/// Preferred stage of the dimension-number placement chain.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NumberPlacement {
    /// Pick the first valid stage: on line, beyond line, shelf, leader.
    #[default]
    Auto,
    /// Continue the dimension line past its end and put the number along it.
    Continuation,
    /// Put the number on a horizontal shelf at the end of the dimension line.
    Shelf,
    /// Put the number on a horizontal shelf reached by a 45-degree leader.
    Leader,
}

impl NumberPlacement {
    pub fn is_auto(&self) -> bool {
        *self == Self::Auto
    }

    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::Continuation,
            Self::Continuation => Self::Shelf,
            Self::Shelf => Self::Leader,
            Self::Leader => Self::Auto,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LinearMark {
    Ordinate,
    Plain,
    Square,
    Chamfer45,
    /// Sheet-thickness dimension with GOST 2.309 "no material removal" symbols on both extension lines.
    NoRemoval,
}

/// A resolved dimension. Positions are in sheet millimetres and the nominal is in model millimetres.
#[derive(Clone)]
pub struct LinearDimension {
    pub anchors: [[f64; 2]; 2],
    pub direction: LinearDirection,
    pub placement: [f64; 2],
    pub nominal_mm: f64,
    pub mark: LinearMark,
    /// Reference size of a closed chain: the number carries a `*` (GOST 2.307-2011, 4.13, 4.4а).
    pub reference: bool,
    pub role: DimensionRole,
    pub qualifier: DimensionQualifier,
    /// Signed shift of the number centre from the span midpoint along the dimension line, mm.
    pub label_offset: Option<f64>,
    pub number_placement: NumberPlacement,
    /// Optional limit deviations / tolerance field / fit (GOST 2.307-2011, cl. 6).
    pub tolerance: Option<DimensionTolerance>,
}

/// A selected sector between two straight edges, in sheet millimetres and radians.
#[derive(Clone)]
pub struct AngularLine {
    pub center: [f64; 2],
    pub radius_mm: f64,
    pub start_rad: f64,
    pub sweep_rad: f64,
    pub extensions_from: [f64; 2],
    /// Angular ordinate series from a common zero ray (GOST 2.307-2011, 5.50, fig. 68).
    /// `start_rad` is the zero ray and `sweep_rad` runs from it to the measured ray.
    pub from_zero: bool,
    pub reference: bool,
    pub role: DimensionRole,
    pub qualifier: DimensionQualifier,
    pub tolerance: Option<DimensionTolerance>,
}

/// An arc length measured in the model, with both radii expressed on the sheet.
#[derive(Clone)]
pub struct ArcLengthLine {
    pub center: [f64; 2],
    pub radius_mm: f64,
    pub source_radius_mm: f64,
    pub start_rad: f64,
    pub sweep_rad: f64,
    pub nominal_mm: f64,
    pub concentric: bool,
    pub reference: bool,
    pub role: DimensionRole,
    pub qualifier: DimensionQualifier,
    pub tolerance: Option<DimensionTolerance>,
}

/// How the radius line terminates on the side opposite its arrow.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RadiusStyle {
    #[default]
    Short,
    Center,
    Jogged,
}

impl RadiusStyle {
    pub fn is_short(&self) -> bool {
        *self == Self::Short
    }
}

/// Optional sphere qualifier for radius and diameter dimensions (GOST 2.307-2011, cl. 5.39).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpherePrefix {
    #[default]
    None,
    Word,
    Symbol,
}

impl SpherePrefix {
    pub fn is_none(&self) -> bool {
        *self == Self::None
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Word => "Сфера ",
            Self::Symbol => "○",
        }
    }
}

/// A radius resolved on the sheet, with an exact model nominal.
#[derive(Clone)]
pub struct RadiusLine {
    pub center: [f64; 2],
    pub radius_mm: f64,
    pub direction: [f64; 2],
    pub placement: [f64; 2],
    pub nominal_mm: f64,
    pub line_style: RadiusStyle,
    /// Conventional sharp intersection for fillets with radius <= 1 mm (GOST 2.307-2011, fig. 47).
    pub corner: Option<[f64; 2]>,
    pub sphere: SpherePrefix,
    pub reference: bool,
    pub role: DimensionRole,
    pub qualifier: DimensionQualifier,
    pub tolerance: Option<DimensionTolerance>,
}

/// Rectangular cross-section callout on a leader shelf (GOST 2.307-2011, cl. 5.58, fig. 79).
#[derive(Clone)]
pub struct RectSectionLine {
    pub tip: [f64; 2],
    pub placement: [f64; 2],
    pub first_side_mm: f64,
    pub second_side_mm: f64,
    pub reference: bool,
    pub role: DimensionRole,
    pub qualifier: DimensionQualifier,
    pub tolerance: Option<DimensionTolerance>,
}

/// Equal radii sharing a single horizontal shelf (GOST 2.307-2011, fig. 48).
#[derive(Clone)]
pub struct SharedRadiusLine {
    pub tips: Vec<[f64; 2]>,
    pub placement: [f64; 2],
    pub nominal_mm: f64,
    pub reference: bool,
    pub role: DimensionRole,
    pub qualifier: DimensionQualifier,
    pub tolerance: Option<DimensionTolerance>,
}

/// Variant of diameter dimensioning (GOST 2.307-2011, cl. 5.18a, 5.25, 5.38, 5.51).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiameterStyle {
    #[default]
    Inside,
    Outside,
    Broken,
    Stepped,
    /// A leader with the number of matching holes and their diameter.
    Holes,
}

impl DiameterStyle {
    pub fn is_inside(&self) -> bool {
        *self == Self::Inside
    }
}

/// A diameter resolved on the sheet, with an exact model nominal.
#[derive(Clone)]
pub enum DiameterLine {
    Inside {
        center: [f64; 2],
        radius_mm: f64,
        direction: [f64; 2],
        placement: [f64; 2],
        nominal_mm: f64,
        reference: bool,
        role: DimensionRole,
        qualifier: DimensionQualifier,
        tolerance: Option<DimensionTolerance>,
    },
    Outside(LinearDimension),
    Broken {
        center: [f64; 2],
        radius_mm: f64,
        direction: [f64; 2],
        placement: [f64; 2],
        nominal_mm: f64,
        reference: bool,
        role: DimensionRole,
        qualifier: DimensionQualifier,
        tolerance: Option<DimensionTolerance>,
    },
    Stepped {
        tip: [f64; 2],
        normal: [f64; 2],
        placement: [f64; 2],
        nominal_mm: f64,
        reference: bool,
        role: DimensionRole,
        qualifier: DimensionQualifier,
        tolerance: Option<DimensionTolerance>,
    },
}

pub fn extension_overrun_mm(text_height_mm: f64) -> f64 {
    (text_height_mm / 2.0).clamp(1.0, 5.0)
}

pub fn text_gap_mm(_text_height_mm: f64) -> f64 {
    0.8
}

/// Shift the start of an extension line away from the contour by `gap_mm` if room permits.
fn extension_start(anchor: [f64; 2], target: [f64; 2], gap_mm: f64) -> [f64; 2] {
    if gap_mm <= 0.0 {
        return anchor;
    }
    let dx = target[0] - anchor[0];
    let dy = target[1] - anchor[1];
    let len = libm::hypot(dx, dy);
    if len <= gap_mm {
        return anchor;
    }
    [anchor[0] + dx / len * gap_mm, anchor[1] + dy / len * gap_mm]
}

/// End coordinates of a dimension-line tail past an outside arrowhead base.
fn outside_tail_end(base: [f64; 2], outward: [f64; 2], style: DimensionStyle) -> [f64; 2] {
    let tail = style.outside_arrow_tail();
    [base[0] + outward[0] * tail, base[1] + outward[1] * tail]
}

/// Offset from an outside arrowhead base to the text start, and total extension length.
fn outside_text_span(style: DimensionStyle, text_height_mm: f64, label_width_mm: f64) -> (f64, f64) {
    let offset = style.outside_text_offset(text_height_mm);
    let overrun = style.outside_line_overrun(text_height_mm);
    (offset, offset + label_width_mm + overrun)
}

/// Draw a dot or 45-degree tick at a tight chain junction (GOST 2.307-2011 cl. 5.22).
fn draw_tight_end(strokes: &mut Vec<Stroke<'static>>, tip: [f64; 2], along: [f64; 2], style: DimensionStyle, width_mm: f64) {
    match style.chain_tight_end {
        ChainTightEnd::Dot => {
            strokes.push(Stroke {
                element: DrawingElement::DimensionArrow,
                geometry: Geometry::Line { from: tip, to: tip },
                width_mm: style.dot_diameter(),
                dash_mm: &[],
                dash_phase_mm: 0.0,
                round_caps: true,
            });
        }
        ChainTightEnd::Tick => {
            let half = style.tick_length() * 0.5;
            let inv = std::f64::consts::FRAC_1_SQRT_2;
            let normal = [-along[1], along[0]];
            let dir = [(along[0] + normal[0]) * inv, (along[1] + normal[1]) * inv];
            let from = [tip[0] - dir[0] * half, tip[1] - dir[1] * half];
            let to = [tip[0] + dir[0] * half, tip[1] + dir[1] * half];
            strokes.push(Stroke { element: DrawingElement::DimensionArrow, ..line_stroke(from, to, width_mm) });
        }
    }
}

/// Ends of a dimension line, ordered along its canonical direction.
#[derive(Clone, Copy)]
pub enum DimensionEnd {
    Arrow,
    Dot,
    /// The adjoining dimension draws the dot at this common end.
    SharedDot,
}

pub struct DimensionLine {
    anchors: [[f64; 2]; 2],
    pub tips: [[f64; 2]; 2],
    pub along: [f64; 2],
    pub span: f64,
    nominal_mm: f64,
    mark: LinearMark,
    reference: bool,
    qualifier: DimensionQualifier,
    tolerance: Option<DimensionTolerance>,
    ordinate_origin: Option<usize>,
    label_offset: Option<f64>,
    number_placement: NumberPlacement,
}

impl LinearDimension {
    pub fn line(&self) -> Option<DimensionLine> {
        let [mut a, mut b] = self.anchors;
        let mut delta = [b[0] - a[0], b[1] - a[1]];
        let reversed = match self.direction {
            LinearDirection::Horizontal => delta[0] < 0.0,
            LinearDirection::Vertical => delta[1] < 0.0,
            LinearDirection::Aligned => delta[0] < 0.0 || (delta[0] == 0.0 && delta[1] < 0.0),
        };
        if reversed {
            std::mem::swap(&mut a, &mut b);
            delta = delta.map(|v| -v);
        }
        let (along, span) = match self.direction {
            LinearDirection::Horizontal => ([1.0, 0.0], delta[0]),
            LinearDirection::Vertical => ([0.0, 1.0], delta[1]),
            LinearDirection::Aligned => {
                let length = libm::hypot(delta[0], delta[1]);
                if length == 0.0 {
                    return None;
                }
                let component = delta[0].abs().max(delta[1].abs());
                let direction = delta.map(|value| value / component);
                let norm = libm::hypot(direction[0], direction[1]);
                (direction.map(|value| value / norm), length)
            }
        };
        if span == 0.0 || !span.is_finite() {
            return None;
        }
        let normal = [-along[1], along[0]];
        let tips = if along[1] == 0.0 {
            [[a[0], self.placement[1]], [b[0], self.placement[1]]]
        } else if along[0] == 0.0 {
            [[self.placement[0], a[1]], [self.placement[0], b[1]]]
        } else {
            [a, b].map(|anchor| {
                let level = (self.placement[0] - anchor[0]) * normal[0] + (self.placement[1] - anchor[1]) * normal[1];
                std::array::from_fn(|i| anchor[i] + normal[i] * level)
            })
        };
        tips.iter().flatten().all(|value| value.is_finite()).then_some(DimensionLine {
            anchors: [a, b],
            tips,
            along,
            span,
            nominal_mm: self.nominal_mm,
            mark: self.mark,
            reference: self.reference,
            qualifier: self.qualifier,
            tolerance: self.tolerance.clone(),
            ordinate_origin: (self.mark == LinearMark::Ordinate).then_some(usize::from(reversed)),
            label_offset: self.label_offset,
            number_placement: self.number_placement,
        })
    }
}

impl DimensionLine {
    /// Use the source anchors so moving an inclined line does not change its projected midpoint.
    pub fn midpoint_projection(&self) -> f64 {
        let [a, b] = self.anchors;
        a[0].midpoint(b[0]) * self.along[0] + a[1].midpoint(b[1]) * self.along[1]
    }

    pub fn ordinate_origin(&self) -> Option<usize> {
        self.ordinate_origin
    }

    /// Read each coordinate along its extension, beyond the end of the stroke (figure 67).
    pub fn ordinate_number(&self, end: usize, value: f64, style: DimensionStyle, text_style: &TextStyle, face: &FontFace) -> DimensionNumber {
        self.ordinate_number_with_note(end, value, None, style, text_style, face)
    }

    pub fn ordinate_number_styled(
        &self,
        end: usize,
        value: f64,
        style: DimensionStyle,
        text_style: &TextStyle,
        face: &FontFace,
        labels: &DimensionLabelStyle,
    ) -> DimensionNumber {
        self.ordinate_number_with_note_styled(end, value, None, style, text_style, face, labels)
    }

    pub fn ordinate_number_with_note(
        &self,
        end: usize,
        value: f64,
        note: Option<&str>,
        style: DimensionStyle,
        text_style: &TextStyle,
        face: &FontFace,
    ) -> DimensionNumber {
        self.ordinate_number_with_note_styled(end, value, note, style, text_style, face, &DimensionLabelStyle::default())
    }

    #[allow(clippy::too_many_arguments)]
    fn ordinate_number_with_note_styled(
        &self,
        end: usize,
        value: f64,
        note: Option<&str>,
        style: DimensionStyle,
        text_style: &TextStyle,
        face: &FontFace,
        labels: &DimensionLabelStyle,
    ) -> DimensionNumber {
        let text = dimension_label_text("", style.format_length(value), self.reference, self.qualifier, note, labels);
        let width = tolerance_label_width(&text, self.tolerance.as_ref(), value, text_style, face);
        let mut anchor = self.tips[end];
        let axis = usize::from(self.along[0] != 0.0);
        let gap = style.text_gap(text_style.height_mm);
        let side_gap = style.text_side_gap(text_style.height_mm);
        let offset = style.extension(text_style.height_mm) + gap;
        let [min, max] = face.ink_bounds_mm(&text, text_style).unwrap_or([[0.0; 2], [width, text_style.height_mm]]);
        anchor[axis] += if anchor[axis] < self.anchors[end][axis] { -offset - max[0] } else { offset - min[0] };
        anchor[1 - axis] += if axis == 1 { text_style.height_mm / 2.0 } else { -text_style.height_mm / 2.0 };
        DimensionNumber {
            rules: style.number_rules(gap, side_gap),
            label: PlacedText {
                element: DrawingElement::DimensionText,
                text,
                anchor,
                width_mm: width,
                style: TextStyle { angle_deg: if axis == 1 { 90.0 } else { 0.0 }, ..text_style.clone() },
                align: Align::Center,
                compressed: false,
            },
            middle: self.tips[end],
            along: [self.along[1], self.along[0]],
            span: width + 2.0 * side_gap,
            stagger_side: 0.0,
            shelf_side: 1.0,
            movement: NumberMovement::Direct,
            arc_mark: false,
            needs_shelf: false,
            outside_continue: None,
            continuation: None,
            radial_shelf: None,
            preferred_offset: None,
            number_placement: NumberPlacement::Auto,
            text_tolerance: number_tolerance(self.tolerance.as_ref(), value),
            tolerance_centered: false,
        }
    }

    /// Appends extension lines, the dimension line and its end marks, then prepares the number.
    pub fn layout(
        &self,
        ends: [DimensionEnd; 2],
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
    ) -> DimensionLayout {
        self.layout_with_note(None, ends, style, width_mm, text_style, face, strokes)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn layout_with_note(
        &self,
        note: Option<&str>,
        ends: [DimensionEnd; 2],
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
    ) -> DimensionLayout {
        let prefix = if self.mark == LinearMark::Square { "□" } else { "" };
        self.layout_with_prefix_and_note(prefix, note, ends, style, width_mm, text_style, face, strokes)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn layout_with_note_styled(
        &self,
        note: Option<&str>,
        ends: [DimensionEnd; 2],
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
        labels: &DimensionLabelStyle,
    ) -> DimensionLayout {
        let prefix = if self.mark == LinearMark::Square { "□" } else { "" };
        self.layout_with_prefix_and_note_styled(prefix, note, ends, style, width_mm, text_style, face, strokes, labels)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn layout_with_prefix(
        &self,
        prefix: &str,
        ends: [DimensionEnd; 2],
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
    ) -> DimensionLayout {
        self.layout_with_prefix_and_note(prefix, None, ends, style, width_mm, text_style, face, strokes)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn layout_with_prefix_and_note(
        &self,
        prefix: &str,
        note: Option<&str>,
        ends: [DimensionEnd; 2],
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
    ) -> DimensionLayout {
        self.layout_with_prefix_and_note_styled(prefix, note, ends, style, width_mm, text_style, face, strokes, &DimensionLabelStyle::default())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn layout_with_prefix_and_note_styled(
        &self,
        prefix: &str,
        note: Option<&str>,
        ends: [DimensionEnd; 2],
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
        labels: &DimensionLabelStyle,
    ) -> DimensionLayout {
        let Self { anchors, tips, along, span, nominal_mm, reference, qualifier, label_offset, number_placement, .. } = *self;
        let normal = [-along[1], along[0]];
        let offset = |[x, y]: [f64; 2], along_mm: f64, normal_mm: f64| {
            [x + along_mm * along[0] + normal_mm * normal[0], y + along_mm * along[1] + normal_mm * normal[1]]
        };
        let mut extension_lines = 0;
        let mut line = |from, to, element| {
            if from != to {
                strokes.push(Stroke { element, ..line_stroke(from, to, width_mm) });
            }
        };

        let overrun = style.extension(text_style.height_mm);
        let mut no_removal_arcs: Vec<Stroke<'static>> = Vec::new();
        let mut extension_ends = [[0.0; 2]; 2];
        let mut extension_rays = [[0.0; 2]; 2];
        for (ext_idx, ((anchor, tip), end)) in anchors.into_iter().zip(tips).zip(ends).enumerate() {
            if self.ordinate_origin.is_some() && matches!(end, DimensionEnd::SharedDot) {
                continue;
            }
            let level = (tip[0] - anchor[0]) * normal[0] + (tip[1] - anchor[1]) * normal[1];
            let end_off = if level < 0.0 { -overrun } else { overrun };
            let ext_end = offset(tip, 0.0, end_off);
            extension_ends[ext_idx] = ext_end;
            let ray_sign = if level < 0.0 { -1.0 } else { 1.0 };
            extension_rays[ext_idx] = [normal[0] * ray_sign, normal[1] * ray_sign];
            let start = extension_start(anchor, ext_end, style.extension_gap_mm);
            line(start, ext_end, DrawingElement::ExtensionLine);
            extension_lines += usize::from(start != ext_end);

            if self.mark == LinearMark::NoRemoval {
                let ex = tip[0] - start[0];
                let ey = tip[1] - start[1];
                let ext_len = libm::hypot(ex, ey);
                if ext_len >= 1.5 {
                    let h = text_style.height_mm;
                    let dist_from_tip = (2.8 * h).min(ext_len * 0.55);
                    let apex = [tip[0] - ex * (dist_from_tip / ext_len), tip[1] - ey * (dist_from_tip / ext_len)];
                    let u_up = if ext_idx == 0 { [-along[0], -along[1]] } else { along };
                    let u_right = [u_up[1], -u_up[0]];
                    const COS30: f64 = 0.866_025_403_784_438_6;
                    const SIN30: f64 = 0.5;
                    let l1 = 1.4 * h;
                    let l2 = 3.0 * h;
                    let short_end = [apex[0] + l1 * (COS30 * u_up[0] - SIN30 * u_right[0]), apex[1] + l1 * (COS30 * u_up[1] - SIN30 * u_right[1])];
                    let long_end = [apex[0] + l2 * (COS30 * u_up[0] + SIN30 * u_right[0]), apex[1] + l2 * (COS30 * u_up[1] + SIN30 * u_right[1])];
                    line(apex, short_end, DrawingElement::Thin);
                    line(apex, long_end, DrawingElement::Thin);
                    let r = 0.35 * h;
                    let center = [apex[0] + 2.0 * r * u_up[0], apex[1] + 2.0 * r * u_up[1]];
                    no_removal_arcs.push(Stroke {
                        element: DrawingElement::Thin,
                        geometry: Geometry::Arc { center, radius_mm: r, start_rad: 0.0, sweep_rad: std::f64::consts::TAU },
                        width_mm,
                        dash_mm: &[],
                        dash_phase_mm: 0.0,
                        round_caps: false,
                    });
                }
            }
        }

        let length = style.arrow_length_mm;
        let outside = self.ordinate_origin.is_none() && span < style.min_inside_span_mm();
        let inset = if outside { -length } else { length };
        let signs = [1.0, -1.0];
        let bases: [_; 2] = std::array::from_fn(|i| offset(tips[i], signs[i] * inset, 0.0));
        let [from, to] = std::array::from_fn(|i| if outside || !matches!(ends[i], DimensionEnd::Arrow) { tips[i] } else { bases[i] });
        line(from, to, DrawingElement::DimensionLine);
        if outside {
            let [left, right] = bases;
            let tails = [(outside_tail_end(left, [-along[0], -along[1]], style), left), (right, outside_tail_end(right, along, style))];
            for (end, (from, to)) in ends.into_iter().zip(tails) {
                if matches!(end, DimensionEnd::Arrow) {
                    line(from, to, DrawingElement::DimensionLine);
                }
            }
        }
        strokes.extend(no_removal_arcs);

        let mut arrows = Vec::with_capacity(2);
        for ((end, tip), base) in ends.into_iter().zip(tips).zip(bases) {
            match end {
                DimensionEnd::Dot => {
                    draw_tight_end(strokes, tip, along, style, width_mm);
                    continue;
                }
                DimensionEnd::SharedDot => continue,
                DimensionEnd::Arrow => {}
            }
            arrows.push(draw_arrow(strokes, tip, base, along, style, width_mm));
        }

        if let Some(origin) = self.ordinate_origin {
            let number = self.ordinate_number_with_note_styled(1 - origin, nominal_mm, note, style, text_style, face, labels);
            return DimensionLayout { number, extension_lines, arrows };
        }
        let text = if self.mark == LinearMark::Chamfer45 {
            dimension_label_text("", chamfer_text(style, nominal_mm), reference, qualifier, note, labels)
        } else {
            dimension_label_text(prefix, style.format_length(nominal_mm), reference, qualifier, note, labels)
        };
        let label_width = tolerance_label_width(&text, self.tolerance.as_ref(), nominal_mm, text_style, face);
        let gap = style.text_gap(text_style.height_mm);
        let side_gap = style.text_side_gap(text_style.height_mm);
        let angle_deg = libm::atan2(along[1], along[0]).to_degrees();
        let needs_shelf = straight_number_needs_shelf(along, style.shelf_angle_deg);
        let outside_continue = if outside {
            let (text_offset, total_run) = outside_text_span(style, text_style.height_mm, label_width);
            Some(OutsideContinue {
                bases,
                tail_len: style.outside_arrow_tail(),
                text_offset,
                total_run,
                ends_arrow: [matches!(ends[0], DimensionEnd::Arrow), matches!(ends[1], DimensionEnd::Arrow)],
            })
        } else {
            let (text_offset, total_run) = outside_text_span(style, text_style.height_mm, label_width);
            Some(OutsideContinue {
                bases: tips,
                tail_len: 0.0,
                text_offset,
                total_run,
                ends_arrow: [matches!(ends[0], DimensionEnd::Arrow), matches!(ends[1], DimensionEnd::Arrow)],
            })
        };
        // GOST 2.307-2011: a number that does not fit between the arrows of a short dimension
        // goes onto a horizontal shelf attached to the continuation of an extension line.
        // An inclined dimension can also continue along its line and bend into a horizontal
        // shelf: the preferred side follows label_offset, and the shelf reaches that position.
        let slanted = along[0] != 0.0 && along[1] != 0.0;
        let radial_shelf = if outside {
            Some(RadialShelf {
                sides: [
                    Some(RadialSide { start: extension_ends[0], ray: extension_rays[0] }),
                    Some(RadialSide { start: extension_ends[1], ray: extension_rays[1] }),
                ],
                run: 0.0,
                step: radial_shelf_step(style, text_style),
                horizontal: 1.0,
            })
        } else if slanted && !needs_shelf {
            let left = RadialSide { start: tips[0], ray: [-along[0], -along[1]] };
            let right = RadialSide { start: tips[1], ray: along };
            let sides = match label_offset.filter(|offset| offset.is_finite()) {
                Some(offset) if offset < 0.0 => [Some(left), None],
                Some(_) => [Some(right), None],
                None => [Some(right), Some(left)],
            };
            let overshoot = label_offset.filter(|offset| offset.is_finite()).map_or(0.0, |offset| (offset.abs() - span * 0.5).max(0.0));
            Some(RadialShelf { sides, run: overshoot, step: radial_shelf_step(style, text_style), horizontal: 1.0 })
        } else {
            None
        };
        let number = DimensionNumber {
            rules: style.number_rules(gap, side_gap),
            label: PlacedText {
                element: DrawingElement::DimensionText,
                text,
                anchor: offset(tips[0], (span - label_width) / 2.0, gap),
                width_mm: label_width,
                style: TextStyle { angle_deg, ..text_style.clone() },
                align: Align::Center,
                compressed: false,
            },
            middle: offset(tips[0], span / 2.0, 0.0),
            along,
            span,
            stagger_side: 0.0,
            shelf_side: 1.0,
            movement: NumberMovement::Slide,
            arc_mark: false,
            needs_shelf,
            outside_continue,
            continuation: None,
            radial_shelf,
            preferred_offset: label_offset,
            number_placement,
            text_tolerance: number_tolerance(self.tolerance.as_ref(), nominal_mm),
            tolerance_centered: true,
        };
        DimensionLayout { number, extension_lines, arrows }
    }
}

pub(crate) struct DrawnLeaderEnding {
    pub line_start: [f64; 2],
    pub arrow: Option<ArrowClearance>,
}

/// Draw a GOST 2.316 leader ending at `tip` and return where its line continues.
pub(crate) fn draw_leader_ending(
    strokes: &mut Vec<Stroke<'static>>,
    tip: [f64; 2],
    ray: [f64; 2],
    ending: LeaderEnding,
    style: DimensionStyle,
    dot_diameter: f64,
    width_mm: f64,
) -> DrawnLeaderEnding {
    match ending {
        LeaderEnding::Arrow => {
            let base = [tip[0] + ray[0] * style.arrow_length_mm, tip[1] + ray[1] * style.arrow_length_mm];
            let arrow = draw_arrow(strokes, tip, base, ray, style, width_mm);
            DrawnLeaderEnding { line_start: base, arrow: Some(arrow) }
        }
        LeaderEnding::Dot => {
            strokes.push(Stroke {
                element: DrawingElement::DimensionArrow,
                geometry: Geometry::Line { from: tip, to: tip },
                width_mm: dot_diameter,
                dash_mm: &[],
                dash_phase_mm: 0.0,
                round_caps: true,
            });
            DrawnLeaderEnding { line_start: tip, arrow: None }
        }
        LeaderEnding::None => DrawnLeaderEnding { line_start: tip, arrow: None },
    }
}

fn draw_arrow(
    strokes: &mut Vec<Stroke<'static>>,
    tip: [f64; 2],
    base: [f64; 2],
    along: [f64; 2],
    style: DimensionStyle,
    width_mm: f64,
) -> ArrowClearance {
    let half_width = style.arrow_width_mm / 2.0;
    let [x, y] = along;
    let [bx, by] = base;
    let points = [tip, [bx - y * -half_width, by + x * -half_width], [bx - y * half_width, by + x * half_width]];
    match style.arrow {
        DimensionArrow::FilledTriangle => {
            strokes.push(Stroke {
                element: DrawingElement::DimensionArrow,
                geometry: Geometry::Triangle { points },
                width_mm,
                dash_mm: &[],
                dash_phase_mm: 0.0,
                round_caps: false,
            });
        }
        DimensionArrow::OutlineTriangle => {
            let [tip, left, right] = points;
            for (from, to) in [(tip, left), (left, right), (right, tip)] {
                strokes.push(Stroke { element: DrawingElement::DimensionArrow, ..line_stroke(from, to, width_mm) });
            }
        }
    }
    ArrowClearance { tip, points }
}

impl AngularLine {
    pub fn bisector_rad(&self) -> f64 {
        (self.start_rad + self.sweep_rad / 2.0).rem_euclid(std::f64::consts::TAU)
    }

    pub fn layout(
        &self,
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
    ) -> DimensionLayout {
        self.layout_with_prefix("", style, width_mm, text_style, face, strokes)
    }

    pub fn layout_with_prefix(
        &self,
        prefix: &str,
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
    ) -> DimensionLayout {
        self.layout_with_prefix_and_note(prefix, None, style, width_mm, text_style, face, strokes)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn layout_with_prefix_and_note(
        &self,
        prefix: &str,
        note: Option<&str>,
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
    ) -> DimensionLayout {
        self.layout_with_prefix_and_note_styled(prefix, note, style, width_mm, text_style, face, strokes, &DimensionLabelStyle::default())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn layout_with_prefix_and_note_styled(
        &self,
        prefix: &str,
        note: Option<&str>,
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
        labels: &DimensionLabelStyle,
    ) -> DimensionLayout {
        if self.from_zero {
            return self.layout_from_zero(prefix, note, style, width_mm, text_style, face, strokes, labels);
        }
        let Self { center, radius_mm, start_rad, sweep_rad, extensions_from, .. } = *self;
        let point = |angle, radius| circular_point(center, angle, radius);
        let angles = [start_rad, start_rad + sweep_rad];
        let overrun = style.extension(text_style.height_mm);
        let mut extension_lines = 0;
        for (angle, from) in angles.into_iter().zip(extensions_from) {
            let to = radius_mm + if from > radius_mm { -overrun } else { overrun };
            if from != to {
                let start = extension_start(point(angle, from), point(angle, to.max(0.0)), style.extension_gap_mm);
                extension_segment(strokes, start, point(angle, to.max(0.0)), width_mm);
                extension_lines += 1;
            }
        }
        let arc = DimensionArc { center, radius_mm, start_rad, sweep_rad };
        let text = dimension_label_text(prefix, angle_text(sweep_rad), self.reference, self.qualifier, note, labels);
        arc.layout(
            style,
            width_mm,
            text_style,
            face,
            strokes,
            CircularNumber { text, extension_lines, arc_side: None, tolerance: self.tolerance.clone(), nominal_mm: 0.0 },
            [true, true],
        )
    }

    /// The `0°` mark at the start of the common arc of an angular ordinate series (figure 68).
    pub fn zero_number(&self, style: DimensionStyle, text_style: &TextStyle, face: &FontFace) -> DimensionNumber {
        self.ray_number(self.start_rad, "0°".into(), style, text_style, face, None, 0.0)
    }

    /// The filled mark at the start of the common dimension arc (GOST 2.307-2011, 5.50, fig. 68).
    pub fn zero_mark(&self) -> [f64; 2] {
        circular_point(self.center, self.start_rad, self.radius_mm)
    }

    /// A number at the end of the radial extension at `angle`, read along it (figure 68).
    #[allow(clippy::too_many_arguments)]
    fn ray_number(
        &self,
        angle: f64,
        text: String,
        style: DimensionStyle,
        text_style: &TextStyle,
        face: &FontFace,
        tolerance: Option<&DimensionTolerance>,
        nominal_mm: f64,
    ) -> DimensionNumber {
        let gap = style.text_gap(text_style.height_mm);
        let side_gap = style.text_side_gap(text_style.height_mm);
        let nominal_width = face.measure_width_mm(&text, text_style.height_mm, text_style.width_factor);
        let width = tolerance_label_width(&text, tolerance, nominal_mm, text_style, face);
        let [min, max] = face.ink_bounds_mm(&text, text_style).unwrap_or([[0.0; 2], [nominal_width, text_style.height_mm]]);
        let (sin, cos) = libm::sincos(angle);
        // Keep the baseline in (-90°, 90°]: a leftward or downward ray is read inwards.
        let direction_deg = angle.rem_euclid(std::f64::consts::TAU).to_degrees();
        let s = if direction_deg > 90.0 && direction_deg <= 270.0 { -1.0 } else { 1.0 };
        let along = [s * cos, s * sin];
        let normal = [-along[1], along[0]];
        let tip = circular_point(self.center, angle, self.radius_mm);
        let offset = style.extension(text_style.height_mm) + gap;
        // The ink sits past the tip in the outward ray direction; when read inwards its
        // far edge meets that offset, as the linear ordinate places a number.
        let tip_out = tip[0] * cos + tip[1] * sin;
        let along_mm = if s > 0.0 { tip_out + offset - min[0] } else { -(tip_out + offset + max[0]) };
        // Centre the ink on the radial extension line through the tip.
        let normal_mm = tip[0] * normal[0] + tip[1] * normal[1] - (min[1] + max[1]) / 2.0;
        let anchor = [along_mm * along[0] + normal_mm * normal[0], along_mm * along[1] + normal_mm * normal[1]];
        let angle_deg = libm::atan2(along[1], along[0]).to_degrees();
        DimensionNumber {
            rules: style.number_rules(gap, side_gap),
            label: PlacedText {
                element: DrawingElement::DimensionText,
                text,
                anchor,
                width_mm: width,
                style: TextStyle { angle_deg, ..text_style.clone() },
                align: Align::Center,
                compressed: false,
            },
            middle: tip,
            along,
            span: (self.radius_mm * self.sweep_rad.abs()).max(width + 2.0 * side_gap),
            stagger_side: 0.0,
            shelf_side: 1.0,
            movement: NumberMovement::Direct,
            arc_mark: false,
            needs_shelf: false,
            outside_continue: None,
            continuation: None,
            radial_shelf: None,
            preferred_offset: None,
            number_placement: NumberPlacement::Auto,
            text_tolerance: number_tolerance(tolerance, nominal_mm),
            tolerance_centered: false,
        }
    }

    /// A number too steep to read radially goes on a horizontal shelf above the arc,
    /// joined to it by a short leader (the 75° and 105° numbers of figure 68).
    #[allow(clippy::too_many_arguments)]
    fn shelf_number(
        &self,
        angle: f64,
        text: String,
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
    ) -> DimensionNumber {
        let gap = style.text_gap(text_style.height_mm);
        let side_gap = style.text_side_gap(text_style.height_mm);
        let width = tolerance_label_width(&text, self.tolerance.as_ref(), 0.0, text_style, face);
        let tip = circular_point(self.center, angle, self.radius_mm);
        let (sin, _) = libm::sincos(angle);
        let up = if sin >= 0.0 { 1.0 } else { -1.0 };
        let rise = 2.0 * text_style.height_mm;
        let shelf_y = tip[1] + up * rise;
        let shelf_len = width + 2.0 * side_gap;
        let left = tip[0];
        let right = left + shelf_len;
        strokes.push(Stroke { element: DrawingElement::DimensionLine, ..line_stroke(tip, [tip[0], shelf_y], width_mm) });
        strokes.push(Stroke { element: DrawingElement::DimensionLine, ..line_stroke([left, shelf_y], [right, shelf_y], width_mm) });
        let anchor_y = if up > 0.0 { shelf_y + gap + width_mm * 0.5 } else { shelf_y - gap - width_mm * 0.5 - text_style.height_mm };
        DimensionNumber {
            rules: style.number_rules(gap, side_gap),
            label: PlacedText {
                element: DrawingElement::DimensionText,
                text,
                anchor: [left + side_gap, anchor_y],
                width_mm: width,
                style: TextStyle { angle_deg: 0.0, ..text_style.clone() },
                align: Align::Center,
                compressed: false,
            },
            middle: tip,
            along: [1.0, 0.0],
            span: shelf_len,
            stagger_side: 0.0,
            shelf_side: 1.0,
            movement: NumberMovement::Direct,
            arc_mark: false,
            needs_shelf: false,
            outside_continue: None,
            continuation: None,
            radial_shelf: None,
            preferred_offset: None,
            number_placement: NumberPlacement::Auto,
            text_tolerance: number_tolerance(self.tolerance.as_ref(), 0.0),
            tolerance_centered: false,
        }
    }

    /// An ordinate series member: the common arc from the zero ray to the measured ray at
    /// the shared radius, one arrow at the measured ray, and its number on the extension.
    #[allow(clippy::too_many_arguments)]
    fn layout_from_zero(
        &self,
        prefix: &str,
        note: Option<&str>,
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
        labels: &DimensionLabelStyle,
    ) -> DimensionLayout {
        let Self { center, radius_mm, start_rad, sweep_rad, extensions_from, .. } = *self;
        let point = |angle, radius| circular_point(center, angle, radius);
        let (start, sweep, extensions) = if sweep_rad >= 0.0 {
            (start_rad, sweep_rad, extensions_from)
        } else {
            (start_rad + sweep_rad, -sweep_rad, [extensions_from[1], extensions_from[0]])
        };
        let overrun = style.extension(text_style.height_mm);
        let mut extension_lines = 0;
        for (angle, from) in [start, start + sweep].into_iter().zip(extensions) {
            let to = radius_mm + if from > radius_mm { -overrun } else { overrun };
            if from != to {
                extension_segment(strokes, point(angle, from), point(angle, to.max(0.0)), width_mm);
                extension_lines += 1;
            }
        }
        let arc = DimensionArc { center, radius_mm, start_rad: start, sweep_rad: sweep };
        // One arrow at the measured ray, pointing along the counting direction. The start
        // mark is a dot with `0°`, never an arrow (figure 68).
        let arrows = if sweep_rad >= 0.0 { [false, true] } else { [true, false] };
        let mut layout = arc.layout(
            style,
            width_mm,
            text_style,
            face,
            strokes,
            CircularNumber { text: String::new(), extension_lines, arc_side: None, tolerance: None, nominal_mm: 0.0 },
            arrows,
        );
        let text = dimension_label_text(prefix, angle_text(sweep.abs()), self.reference, self.qualifier, note, labels);
        let measured = start_rad + sweep_rad;
        let (sin, cos) = libm::sincos(measured);
        let direction_deg = measured.rem_euclid(std::f64::consts::TAU).to_degrees();
        let s = if direction_deg > 90.0 && direction_deg <= 270.0 { -1.0 } else { 1.0 };
        let reading_deg = libm::atan2(s * sin, s * cos).to_degrees();
        // A reading angle exactly at the limit stays radial (the 60° number of figure 68);
        // only a steeper radial direction takes a shelf. The tolerance is a display
        // threshold, not a geometric predicate.
        layout.number = if reading_deg.abs() > style.shelf_angle_deg + 1e-6 {
            self.shelf_number(measured, text, style, width_mm, text_style, face, strokes)
        } else {
            self.ray_number(measured, text, style, text_style, face, self.tolerance.as_ref(), 0.0)
        };
        layout
    }
}

impl ArcLengthLine {
    pub fn layout(
        &self,
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
    ) -> DimensionLayout {
        self.layout_with_note(None, style, width_mm, text_style, face, strokes)
    }

    pub fn layout_with_note(
        &self,
        note: Option<&str>,
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
    ) -> DimensionLayout {
        self.layout_with_note_styled(note, style, width_mm, text_style, face, strokes, &DimensionLabelStyle::default())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn layout_with_note_styled(
        &self,
        note: Option<&str>,
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
        labels: &DimensionLabelStyle,
    ) -> DimensionLayout {
        let Self { center, radius_mm, source_radius_mm, start_rad, sweep_rad, nominal_mm, concentric, .. } = *self;
        let point = |angle, radius| circular_point(center, angle, radius);
        let middle = start_rad + sweep_rad / 2.0;
        // Parallel extensions preserve the endpoint's distance from the bisector.
        let half = source_radius_mm / radius_mm * libm::sin(sweep_rad / 2.0);
        let parallel = sweep_rad <= std::f64::consts::PI && half < 1.0 && half > 0.0;
        let arc = if parallel {
            let half = libm::asin(half);
            DimensionArc { center, radius_mm, start_rad: middle - half, sweep_rad: half * 2.0 }
        } else {
            DimensionArc { center, radius_mm, start_rad, sweep_rad }
        };
        let overrun = style.extension(text_style.height_mm);
        let bisector = [libm::cos(middle), libm::sin(middle)];
        for (anchor, end) in [start_rad, start_rad + sweep_rad].into_iter().zip([arc.start_rad, arc.start_rad + arc.sweep_rad]) {
            let direction = if parallel { bisector } else { [libm::cos(end), libm::sin(end)] };
            let from = point(anchor, source_radius_mm);
            let to = point(end, radius_mm);
            let reach = if !parallel && radius_mm < source_radius_mm { overrun.min(radius_mm) } else { overrun };
            let distance = reach.copysign(radius_mm - source_radius_mm);
            let to = std::array::from_fn(|i| to[i] + direction[i] * distance);
            let start = extension_start(from, to, style.extension_gap_mm);
            extension_segment(strokes, start, to, width_mm);
        }
        let disambiguate = !parallel && concentric;
        if disambiguate {
            extension_segment(strokes, point(middle, radius_mm), point(middle, source_radius_mm), width_mm);
        }
        arc.layout(
            style,
            width_mm,
            text_style,
            face,
            strokes,
            CircularNumber {
                text: dimension_label_text("", style.format_length(nominal_mm), self.reference, self.qualifier, note, labels),
                extension_lines: 2 + usize::from(disambiguate),
                arc_side: Some((radius_mm - source_radius_mm).signum()),
                tolerance: self.tolerance.clone(),
                nominal_mm,
            },
            [true, true],
        )
    }
}

impl RadiusLine {
    pub fn layout(
        &self,
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
    ) -> DimensionLayout {
        self.layout_with_note(None, style, width_mm, text_style, face, strokes)
    }

    pub fn layout_with_note(
        &self,
        note: Option<&str>,
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
    ) -> DimensionLayout {
        self.layout_with_note_styled(note, style, width_mm, text_style, face, strokes, &DimensionLabelStyle::default())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn layout_with_note_styled(
        &self,
        note: Option<&str>,
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
        labels: &DimensionLabelStyle,
    ) -> DimensionLayout {
        let Self { center, radius_mm, direction, placement, nominal_mm, line_style, corner, sphere, .. } = *self;
        let gap = style.text_gap(text_style.height_mm);
        let side_gap = style.text_side_gap(text_style.height_mm);
        let arrow_length = style.arrow_length_mm;
        let text =
            dimension_label_text(&format!("{}R", sphere.as_str()), style.format_length(nominal_mm), self.reference, self.qualifier, note, labels);
        let label_width = tolerance_label_width(&text, self.tolerance.as_ref(), nominal_mm, text_style, face);
        if let Some(tip) = corner {
            let delta = [placement[0] - tip[0], placement[1] - tip[1]];
            let dist = libm::hypot(delta[0], delta[1]);
            let ray = if dist > 0.0 { [delta[0] / dist, delta[1] / dist] } else { direction };
            let readable = if ray[0] < 0.0 || (ray[0] == 0.0 && ray[1] < 0.0) { -1.0 } else { 1.0 };
            let along = ray.map(|c| c * readable);
            let (text_offset, total_run) = outside_text_span(style, text_style.height_mm, label_width);
            let needs_shelf = straight_number_needs_shelf(along, style.shelf_angle_deg) || dist < arrow_length + total_run;
            let run = if needs_shelf { dist.max(arrow_length + style.outside_arrow_tail()) } else { dist.max(arrow_length + total_run) };
            let base = [tip[0] + ray[0] * arrow_length, tip[1] + ray[1] * arrow_length];
            let end = [tip[0] + ray[0] * run, tip[1] + ray[1] * run];
            line_segment(strokes, base, end, width_mm);
            let arrow = draw_arrow(strokes, tip, base, ray, style, width_mm);
            let normal = [-along[1], along[0]];
            let span = run - arrow_length;
            let middle = [tip[0] + ray[0] * (arrow_length + span / 2.0), tip[1] + ray[1] * (arrow_length + span / 2.0)];
            let text_margin = label_width / 2.0 + side_gap;
            let label_center = if span > 2.0 * text_margin {
                let d = dist.clamp(
                    arrow_length + text_offset + label_width / 2.0,
                    (run - side_gap - label_width / 2.0).max(arrow_length + text_offset + label_width / 2.0),
                );
                [tip[0] + ray[0] * d, tip[1] + ray[1] * d]
            } else {
                middle
            };
            let shelf_side = if ray[0] >= 0.0 { 1.0 } else { -1.0 };
            let number = DimensionNumber {
                rules: style.number_rules(gap, side_gap),
                label: PlacedText {
                    element: DrawingElement::DimensionText,
                    text,
                    anchor: std::array::from_fn(|i| label_center[i] - along[i] * label_width / 2.0 + normal[i] * gap),
                    width_mm: label_width,
                    style: TextStyle { angle_deg: libm::atan2(along[1], along[0]).to_degrees(), ..text_style.clone() },
                    align: Align::Center,
                    compressed: false,
                },
                middle: if needs_shelf { end } else { middle },
                along,
                span,
                stagger_side: 0.0,
                shelf_side,
                movement: NumberMovement::Fixed,
                arc_mark: false,
                needs_shelf,
                outside_continue: None,
                continuation: None,
                radial_shelf: (line_style != RadiusStyle::Jogged).then(|| RadialShelf {
                    sides: [Some(RadialSide { start: end, ray }), None],
                    run: 0.0,
                    step: radial_shelf_step(style, text_style),
                    horizontal: shelf_side,
                }),
                preferred_offset: None,
                number_placement: NumberPlacement::Auto,
                text_tolerance: number_tolerance(self.tolerance.as_ref(), nominal_mm),
                tolerance_centered: true,
            };
            return DimensionLayout { number, extension_lines: 0, arrows: vec![arrow] };
        }
        let tip = std::array::from_fn(|i| center[i] + direction[i] * radius_mm);
        let delta: [f64; 2] = std::array::from_fn(|i| placement[i] - tip[i]);
        let advance = delta[0] * direction[0] + delta[1] * direction[1];
        let lateral = direction[0] * delta[1] - direction[1] * delta[0];
        let outward = line_style != RadiusStyle::Jogged && (advance >= 0.0 || radius_mm <= arrow_length + style.arrow_gap());
        let sign = if outward { 1.0 } else { -1.0 };
        let ray = direction.map(|coordinate| coordinate * sign);
        let at = |distance| std::array::from_fn(|i| tip[i] + distance * ray[i]);

        let readable = if ray[0] < 0.0 || (ray[0] == 0.0 && ray[1] < 0.0) { -1.0 } else { 1.0 };
        let along = ray.map(|coordinate| coordinate * readable);
        let needs_shelf =
            straight_number_needs_shelf(along, style.shelf_angle_deg) || (line_style == RadiusStyle::Short && lateral.abs() > text_style.height_mm);
        let (text_offset, total_run) = outside_text_span(style, text_style.height_mm, label_width);
        let needed = arrow_length
            + if needs_shelf && line_style == RadiusStyle::Short {
                style.outside_arrow_tail()
            } else if outward {
                total_run
            } else {
                label_width + 2.0 * side_gap
            };
        let desired = (advance * sign).max(needed);
        let run = match line_style {
            RadiusStyle::Short if outward => desired,
            RadiusStyle::Short => desired.min(radius_mm),
            RadiusStyle::Center if outward => desired,
            RadiusStyle::Center => radius_mm,
            RadiusStyle::Jogged => desired.min(radius_mm - text_style.height_mm),
        };
        let base = at(arrow_length);
        let end = at(run);
        if line_style == RadiusStyle::Center && outward {
            line_segment(strokes, center, tip, width_mm);
        }
        let mark = match line_style {
            RadiusStyle::Short => None,
            RadiusStyle::Center => Some(center),
            RadiusStyle::Jogged => {
                let normal = [-ray[1], ray[0]];
                let jump = text_style.height_mm.copysign(lateral * sign);
                let knee: [f64; 2] = std::array::from_fn(|i| end[i] + normal[i] * jump);
                let tail = text_style.height_mm;
                let apparent = std::array::from_fn(|i| knee[i] + ray[i] * tail);
                line_segment(strokes, end, knee, width_mm);
                line_segment(strokes, knee, apparent, width_mm);
                Some(apparent)
            }
        };
        if let Some(center_mark) = mark {
            for axis in 0..2 {
                let mut from = center_mark;
                let mut to = center_mark;
                from[axis] -= gap;
                to[axis] += gap;
                line_segment(strokes, from, to, width_mm);
            }
        }
        line_segment(strokes, base, end, width_mm);
        let arrow = draw_arrow(strokes, tip, base, ray, style, width_mm);

        let normal = [-along[1], along[0]];
        let span = run - arrow_length;
        let middle = at(arrow_length + span / 2.0);
        let offset = if outward { advance } else { -advance };
        let text_margin = label_width / 2.0 + side_gap;
        let min_center = arrow_length + if outward { text_offset + label_width / 2.0 } else { text_margin };
        let max_center = (run - text_margin).max(min_center);
        let label_center = if span > 2.0 * text_margin { at(offset.clamp(min_center, max_center)) } else { middle };
        let shelf_side = if lateral == 0.0 { 1.0 } else { lateral.signum() * sign * readable };
        let overrun = style.outside_line_overrun(text_style.height_mm);
        // GOST 2.307-2011: when the number does not fit along the radial line, continue that
        // line past either end and place the number along it; the arrow stays on the arc.
        let continuation = (line_style != RadiusStyle::Jogged).then(|| {
            let (away_start, away_ray, other_start, other_ray) =
                if outward { (end, ray, tip, [-ray[0], -ray[1]]) } else { (tip, [-ray[0], -ray[1]], end, ray) };
            LineContinue {
                sides: [
                    Some(radial_continuation_side(away_start, away_ray, text_offset, label_width, overrun)),
                    Some(radial_continuation_side(other_start, other_ray, text_offset, label_width, overrun)),
                ],
            }
        });
        let number = DimensionNumber {
            rules: style.number_rules(gap, side_gap),
            label: PlacedText {
                element: DrawingElement::DimensionText,
                text,
                anchor: std::array::from_fn(|i| label_center[i] - along[i] * label_width / 2.0 + normal[i] * gap),
                width_mm: label_width,
                style: TextStyle { angle_deg: libm::atan2(along[1], along[0]).to_degrees(), ..text_style.clone() },
                align: Align::Center,
                compressed: false,
            },
            middle: if line_style == RadiusStyle::Short { end } else { middle },
            along,
            span,
            stagger_side: 0.0,
            shelf_side,
            movement: NumberMovement::Fixed,
            arc_mark: false,
            needs_shelf,
            outside_continue: None,
            continuation,
            // GOST 2.307-2011: the radius number stays on the radial line when it fits;
            // otherwise it goes onto a horizontal shelf attached directly to the line end.
            radial_shelf: (line_style != RadiusStyle::Jogged).then(|| RadialShelf {
                sides: [Some(RadialSide { start: end, ray }), None],
                run: 0.0,
                step: radial_shelf_step(style, text_style),
                horizontal: shelf_side,
            }),
            preferred_offset: None,
            number_placement: NumberPlacement::Auto,
            text_tolerance: number_tolerance(self.tolerance.as_ref(), nominal_mm),
            tolerance_centered: true,
        };
        DimensionLayout { number, extension_lines: 0, arrows: vec![arrow] }
    }
}

impl SharedRadiusLine {
    pub fn layout(
        &self,
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
    ) -> DimensionLayout {
        self.layout_with_leaders(style, LeaderStyle::default(), width_mm, text_style, face, strokes)
    }

    pub fn layout_with_leaders(
        &self,
        style: DimensionStyle,
        leaders: LeaderStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
    ) -> DimensionLayout {
        self.layout_with_leaders_and_note(None, style, leaders, width_mm, text_style, face, strokes)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn layout_with_leaders_and_note(
        &self,
        note: Option<&str>,
        style: DimensionStyle,
        leaders: LeaderStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
    ) -> DimensionLayout {
        self.layout_with_leaders_and_note_styled(note, style, leaders, width_mm, text_style, face, strokes, &DimensionLabelStyle::default())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn layout_with_leaders_and_note_styled(
        &self,
        note: Option<&str>,
        style: DimensionStyle,
        leaders: LeaderStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
        labels: &DimensionLabelStyle,
    ) -> DimensionLayout {
        let gap = leaders.text_gap(text_style.height_mm);
        let left_over = leaders.shelf_overrun_left(text_style.height_mm);
        let right_over = leaders.shelf_overrun_right(text_style.height_mm);
        let side_gap = left_over.max(right_over);
        let dot_diameter = leaders.dot_diameter(style.arrow_width_mm);
        let text = dimension_label_text("R", style.format_length(self.nominal_mm), self.reference, self.qualifier, note, labels);
        let label_width = tolerance_label_width(&text, self.tolerance.as_ref(), self.nominal_mm, text_style, face);
        let shelf_len = (left_over + label_width + right_over).max(leaders.min_shelf_length_mm);
        let y = self.placement[1];
        let left = self.placement[0] - shelf_len / 2.0;
        let right = self.placement[0] + shelf_len / 2.0;
        let all_left = self.tips.iter().all(|tip| tip[0] <= left);
        let all_right = self.tips.iter().all(|tip| tip[0] >= right);
        let mut arrows = Vec::with_capacity(self.tips.len());
        for &tip in &self.tips {
            let knee_x = if all_left {
                left
            } else if all_right {
                right
            } else if (tip[0] - left).abs() <= (tip[0] - right).abs() {
                left
            } else {
                right
            };
            let knee = [knee_x, y];
            let dx = knee[0] - tip[0];
            let dy = knee[1] - tip[1];
            let len = libm::hypot(dx, dy);
            if len > 0.0 {
                let ray = [dx / len, dy / len];
                let drawn = draw_leader_ending(strokes, tip, ray, leaders.ending, style, dot_diameter, width_mm);
                if let Some(arrow) = drawn.arrow {
                    arrows.push(arrow);
                }
                line_segment(strokes, drawn.line_start, knee, width_mm);
            }
        }
        line_segment(strokes, [left, y], [right, y], width_mm);
        let number = DimensionNumber {
            rules: style.number_rules(gap, side_gap),
            label: PlacedText {
                element: DrawingElement::DimensionText,
                text,
                anchor: [left + left_over, y + gap],
                width_mm: label_width,
                style: TextStyle { angle_deg: 0.0, ..text_style.clone() },
                align: Align::Center,
                compressed: false,
            },
            middle: [self.placement[0], y],
            along: [1.0, 0.0],
            span: shelf_len,
            stagger_side: 0.0,
            shelf_side: 1.0,
            movement: NumberMovement::Fixed,
            arc_mark: false,
            needs_shelf: false,
            outside_continue: None,
            continuation: None,
            radial_shelf: None,
            preferred_offset: None,
            number_placement: NumberPlacement::Auto,
            text_tolerance: number_tolerance(self.tolerance.as_ref(), self.nominal_mm),
            tolerance_centered: false,
        }
        .with_leaders(leaders);
        DimensionLayout { number, extension_lines: 0, arrows }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SlopeFormat {
    #[default]
    Ratio,
    Percent,
    PerMille,
    Taper,
}

pub struct SlopeLine {
    pub tip: [f64; 2],
    pub placement: [f64; 2],
    /// Rise/run for a slope or diameter change/length for a taper.
    pub gradient: f64,
    pub rises_right: bool,
    /// Visible surface or cone axis in sheet coordinates, ordered from left to right.
    pub baseline: Option<[[f64; 2]; 2]>,
    pub reference: bool,
    pub role: DimensionRole,
    pub qualifier: DimensionQualifier,
}

impl SlopeLine {
    pub fn layout(
        &self,
        format: SlopeFormat,
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
    ) -> Option<DimensionLayout> {
        self.layout_with_note(format, None, style, width_mm, text_style, face, strokes)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn layout_with_note(
        &self,
        format: SlopeFormat,
        note: Option<&str>,
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
    ) -> Option<DimensionLayout> {
        self.layout_with_note_styled(format, note, style, width_mm, text_style, face, strokes, &DimensionLabelStyle::default())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn layout_with_note_styled(
        &self,
        format: SlopeFormat,
        note: Option<&str>,
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
        labels: &DimensionLabelStyle,
    ) -> Option<DimensionLayout> {
        // The tip points towards the lower or narrower end of the profile.
        let symbol = match (format, self.rises_right) {
            (SlopeFormat::Taper, true) => '\u{e031}',
            (SlopeFormat::Taper, false) => '⌲',
            (_, true) => '\u{e030}',
            (_, false) => '⌳',
        };
        if !face.has_glyph(symbol) {
            return None;
        }
        // Slopes are dimensionless. Preserve small nonzero inclinations even at low precision.
        let slope_style = DimensionStyle { rounding_mm: None, ..style };
        let number = |value: f64| {
            let rounded = slope_style.format_length(value);
            if rounded == "0" { value.to_string().replace('.', ",") } else { rounded }
        };
        let text = match format {
            SlopeFormat::Percent => format!("{}%", number(self.gradient * 100.0)),
            SlopeFormat::PerMille => format!("{}‰", number(self.gradient * 1000.0)),
            SlopeFormat::Ratio | SlopeFormat::Taper => format!("1:{}", number(self.gradient.recip())),
        };
        let text = dimension_label_text(&symbol.to_string(), text, self.reference, self.qualifier, note, labels);
        if let Some([a, b]) = self.baseline {
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            let span = libm::hypot(dx, dy);
            let width = face.measure_width_mm(&text, text_style.height_mm, text_style.width_factor);
            let gap = style.text_gap(text_style.height_mm);
            let side_gap = style.text_side_gap(text_style.height_mm);
            let margin = width / 2.0 + side_gap;
            if !(span.is_finite() && dx > 0.0 && span >= 2.0 * margin) {
                return None;
            }
            let along = [dx / span, dy / span];
            let projected = (self.placement[0] - a[0]) * along[0] + (self.placement[1] - a[1]) * along[1];
            let distance = projected.clamp(margin, span - margin) - width / 2.0;
            let anchor = [a[0] + distance * along[0] - gap * along[1], a[1] + distance * along[1] + gap * along[0]];
            let number = DimensionNumber {
                rules: style.number_rules(gap, side_gap),
                label: PlacedText {
                    element: DrawingElement::DimensionText,
                    text,
                    anchor,
                    width_mm: width,
                    style: TextStyle { angle_deg: libm::atan2(dy, dx).to_degrees(), ..text_style.clone() },
                    align: Align::Center,
                    compressed: false,
                },
                middle: self.placement,
                along,
                span,
                stagger_side: 0.0,
                shelf_side: 1.0,
                movement: NumberMovement::Direct,
                arc_mark: false,
                needs_shelf: false,
                outside_continue: None,
                continuation: None,
                radial_shelf: None,
                preferred_offset: None,
                number_placement: NumberPlacement::Auto,
                text_tolerance: None,
                tolerance_centered: false,
            };
            return Some(DimensionLayout { number, extension_lines: 0, arrows: Vec::new() });
        }
        // Keep the configured leader angle even when the cursor is near the tip.
        let [dx, dy] = std::array::from_fn(|i| self.placement[i] - self.tip[i]);
        let rise = dy.abs().max(style.arrow_length_mm);
        let knee = [self.tip[0] + leader_run(rise, style.leader_angle_deg).copysign(dx), self.tip[1] + rise.copysign(dy)];
        Some(callout(self.tip, knee, text, style, width_mm, text_style, face, strokes))
    }
}

/// Omitted chamfer with a leader at the restored corner (GOST 2.307-2011, fig. 57).
#[derive(Clone)]
pub struct ChamferCallout {
    pub tip: [f64; 2],
    pub placement: [f64; 2],
    pub leg_mm: f64,
    pub reference: bool,
    pub role: DimensionRole,
    pub qualifier: DimensionQualifier,
    pub tolerance: Option<DimensionTolerance>,
}

impl ChamferCallout {
    pub fn layout(
        &self,
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
    ) -> DimensionLayout {
        self.layout_with_note(None, style, width_mm, text_style, face, strokes)
    }

    pub fn layout_with_note(
        &self,
        note: Option<&str>,
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
    ) -> DimensionLayout {
        self.layout_with_note_styled(note, style, width_mm, text_style, face, strokes, &DimensionLabelStyle::default())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn layout_with_note_styled(
        &self,
        note: Option<&str>,
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
        labels: &DimensionLabelStyle,
    ) -> DimensionLayout {
        let text = dimension_label_text("", chamfer_text(style, self.leg_mm), self.reference, self.qualifier, note, labels);
        callout_with_tolerance(self.tip, self.placement, text, style, width_mm, text_style, face, strokes, self.tolerance.as_ref(), self.leg_mm)
    }
}

fn chamfer_text(style: DimensionStyle, leg_mm: f64) -> String {
    format!("{}×45°", style.format_length(leg_mm))
}

impl RectSectionLine {
    pub fn layout(
        &self,
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
    ) -> DimensionLayout {
        self.layout_with_note(None, style, width_mm, text_style, face, strokes)
    }

    pub fn layout_with_note(
        &self,
        note: Option<&str>,
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
    ) -> DimensionLayout {
        self.layout_with_note_styled(note, style, width_mm, text_style, face, strokes, &DimensionLabelStyle::default())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn layout_with_note_styled(
        &self,
        note: Option<&str>,
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
        labels: &DimensionLabelStyle,
    ) -> DimensionLayout {
        let core = format!("{}×{}", style.format_length(self.first_side_mm), style.format_length(self.second_side_mm));
        let text = dimension_label_text("", core, self.reference, self.qualifier, note, labels);
        callout_with_tolerance(
            self.tip,
            self.placement,
            text,
            style,
            width_mm,
            text_style,
            face,
            strokes,
            self.tolerance.as_ref(),
            self.first_side_mm,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn callout(
    tip: [f64; 2],
    placement: [f64; 2],
    text: String,
    style: DimensionStyle,
    width_mm: f64,
    text_style: &TextStyle,
    face: &FontFace,
    strokes: &mut Vec<Stroke<'static>>,
) -> DimensionLayout {
    callout_with_tolerance(tip, placement, text, style, width_mm, text_style, face, strokes, None, 0.0)
}

#[allow(clippy::too_many_arguments)]
fn callout_with_tolerance(
    tip: [f64; 2],
    placement: [f64; 2],
    text: String,
    style: DimensionStyle,
    width_mm: f64,
    text_style: &TextStyle,
    face: &FontFace,
    strokes: &mut Vec<Stroke<'static>>,
    tolerance: Option<&DimensionTolerance>,
    nominal_mm: f64,
) -> DimensionLayout {
    callout_with_leaders_tolerance(tip, placement, text, style, LeaderStyle::default(), width_mm, text_style, face, strokes, tolerance, nominal_mm)
}

#[allow(clippy::too_many_arguments)]
fn leader_shelf(
    start: [f64; 2],
    placement: [f64; 2],
    text: String,
    style: DimensionStyle,
    leaders: LeaderStyle,
    width_mm: f64,
    text_style: &TextStyle,
    face: &FontFace,
    strokes: &mut Vec<Stroke<'static>>,
) -> DimensionLayout {
    leader_shelf_with_tolerance(start, placement, text, style, leaders, width_mm, text_style, face, strokes, None, 0.0)
}

#[allow(clippy::too_many_arguments)]
fn leader_shelf_with_tolerance(
    start: [f64; 2],
    placement: [f64; 2],
    text: String,
    style: DimensionStyle,
    leaders: LeaderStyle,
    width_mm: f64,
    text_style: &TextStyle,
    face: &FontFace,
    strokes: &mut Vec<Stroke<'static>>,
    tolerance: Option<&DimensionTolerance>,
    nominal_mm: f64,
) -> DimensionLayout {
    let gap = leaders.text_gap(text_style.height_mm);
    let left_over = leaders.shelf_overrun_left(text_style.height_mm);
    let right_over = leaders.shelf_overrun_right(text_style.height_mm);
    let side_gap = left_over.max(right_over);
    let label_width = tolerance_label_width(&text, tolerance, nominal_mm, text_style, face);
    let shelf_len = (left_over + label_width + right_over).max(leaders.min_shelf_length_mm);
    let y = placement[1];
    let knee = [placement[0], y];
    let dir = if placement[0] >= start[0] { 1.0 } else { -1.0 };
    let end = [knee[0] + dir * shelf_len, y];
    let left = knee[0].min(end[0]);
    let right = knee[0].max(end[0]);
    if start != knee {
        line_segment(strokes, start, knee, width_mm);
    }
    line_segment(strokes, [left, y], [right, y], width_mm);
    let number = DimensionNumber {
        rules: style.number_rules(gap, side_gap),
        label: PlacedText {
            element: DrawingElement::DimensionText,
            text,
            anchor: [left + left_over, y + gap],
            width_mm: label_width,
            style: TextStyle { angle_deg: 0.0, ..text_style.clone() },
            align: Align::Center,
            compressed: false,
        },
        middle: [(left + right) * 0.5, y],
        along: [1.0, 0.0],
        span: shelf_len,
        stagger_side: 0.0,
        shelf_side: 1.0,
        movement: NumberMovement::Fixed,
        arc_mark: false,
        needs_shelf: false,
        outside_continue: None,
        continuation: None,
        radial_shelf: None,
        preferred_offset: None,
        number_placement: NumberPlacement::Auto,
        text_tolerance: number_tolerance(tolerance, nominal_mm),
        tolerance_centered: false,
    }
    .with_leaders(leaders);
    DimensionLayout { number, extension_lines: 0, arrows: Vec::new() }
}

#[allow(clippy::too_many_arguments)]
pub fn callout_with_leaders(
    tip: [f64; 2],
    placement: [f64; 2],
    text: String,
    style: DimensionStyle,
    leaders: LeaderStyle,
    width_mm: f64,
    text_style: &TextStyle,
    face: &FontFace,
    strokes: &mut Vec<Stroke<'static>>,
) -> DimensionLayout {
    callout_with_leaders_tolerance(tip, placement, text, style, leaders, width_mm, text_style, face, strokes, None, 0.0)
}

#[allow(clippy::too_many_arguments)]
fn callout_with_leaders_tolerance(
    tip: [f64; 2],
    placement: [f64; 2],
    text: String,
    style: DimensionStyle,
    leaders: LeaderStyle,
    width_mm: f64,
    text_style: &TextStyle,
    face: &FontFace,
    strokes: &mut Vec<Stroke<'static>>,
    tolerance: Option<&DimensionTolerance>,
    nominal_mm: f64,
) -> DimensionLayout {
    let dx = placement[0] - tip[0];
    let dy = placement[1] - tip[1];
    let len = libm::hypot(dx, dy);
    let mut arrows = Vec::with_capacity(1);
    let mut start = tip;
    if len > 0.0 {
        let ray = [dx / len, dy / len];
        let drawn = draw_leader_ending(strokes, tip, ray, leaders.ending, style, leaders.dot_diameter(style.arrow_width_mm), width_mm);
        if let Some(arrow) = drawn.arrow {
            arrows.push(arrow);
        }
        start = drawn.line_start;
    }
    let mut layout = leader_shelf_with_tolerance(start, placement, text, style, leaders, width_mm, text_style, face, strokes, tolerance, nominal_mm);
    layout.arrows = arrows;
    layout
}

/// Hole-group callout for a side-on cylinder (GOST 2.307-2011, fig. 61).
#[allow(clippy::too_many_arguments)]
fn layout_holes_outside(
    line: &DimensionLine,
    placement: [f64; 2],
    count: u32,
    note: Option<&str>,
    style: DimensionStyle,
    leaders: LeaderStyle,
    width_mm: f64,
    text_style: &TextStyle,
    face: &FontFace,
    strokes: &mut Vec<Stroke<'static>>,
    reference: bool,
    qualifier: DimensionQualifier,
    labels: &DimensionLabelStyle,
) -> DimensionLayout {
    let DimensionLine { anchors, tips, along, span, nominal_mm, .. } = *line;
    let normal = [-along[1], along[0]];
    let offset = |[x, y]: [f64; 2], along_mm: f64, normal_mm: f64| {
        [x + along_mm * along[0] + normal_mm * normal[0], y + along_mm * along[1] + normal_mm * normal[1]]
    };
    let emit = |strokes: &mut Vec<Stroke<'static>>, from, to, element| {
        if from != to {
            strokes.push(Stroke { element, ..line_stroke(from, to, width_mm) });
        }
    };

    let mut extension_lines = 0;
    let overrun = style.extension(text_style.height_mm);
    for (anchor, tip) in anchors.into_iter().zip(tips) {
        let level = (tip[0] - anchor[0]) * normal[0] + (tip[1] - anchor[1]) * normal[1];
        let ext_end = offset(tip, 0.0, if level < 0.0 { -overrun } else { overrun });
        let ext_start = extension_start(anchor, ext_end, style.extension_gap_mm);
        emit(strokes, ext_start, ext_end, DrawingElement::ExtensionLine);
        extension_lines += usize::from(ext_start != ext_end);
    }

    let length = style.arrow_length_mm;
    let outside = span < style.min_inside_span_mm();
    let inset = if outside { -length } else { length };
    let signs = [1.0, -1.0];
    let bases: [_; 2] = std::array::from_fn(|i| offset(tips[i], signs[i] * inset, 0.0));
    let [dim_from, dim_to] = std::array::from_fn(|i| if outside { tips[i] } else { bases[i] });
    emit(strokes, dim_from, dim_to, DrawingElement::DimensionLine);
    let tail_len = style.outside_arrow_tail();
    if outside {
        let [left, right] = bases;
        emit(strokes, outside_tail_end(left, [-along[0], -along[1]], style), left, DrawingElement::DimensionLine);
        emit(strokes, right, outside_tail_end(right, along, style), DrawingElement::DimensionLine);
    }

    let mut arrows = Vec::with_capacity(2);
    for (tip, base) in tips.into_iter().zip(bases) {
        arrows.push(draw_arrow(strokes, tip, base, along, style, width_mm));
    }

    let text = dimension_label_text(&format!("{count} отв. ⌀"), style.format_length(nominal_mm), reference, qualifier, note, labels);
    let gap = leaders.text_gap(text_style.height_mm);
    let left_over = leaders.shelf_overrun_left(text_style.height_mm);
    let right_over = leaders.shelf_overrun_right(text_style.height_mm);
    let side_gap = left_over.max(right_over);
    let label_width = face.measure_width_mm(&text, text_style.height_mm, text_style.width_factor);
    let shelf_len = (left_over + label_width + right_over).max(leaders.min_shelf_length_mm);

    let [end_neg, end_pos] = if outside { [offset(bases[0], -tail_len, 0.0), offset(bases[1], tail_len, 0.0)] } else { tips };
    let vertical = along[1].abs() > along[0].abs();
    let (shelf_left, shelf_right, shelf_y) = if vertical {
        // Choose the end closer to the requested placement Y (defaulting upward).
        let go_pos = if (placement[1] - tips[1][1]).abs() <= (placement[1] - tips[0][1]).abs() { along[1] >= 0.0 } else { along[1] < 0.0 };
        let end = if go_pos { end_pos } else { end_neg };
        let dir_y = if go_pos { along[1].signum() } else { -along[1].signum() };
        let min_rise = text_style.height_mm + gap;
        let knee_y = if dir_y >= 0.0 { placement[1].max(end[1] + min_rise) } else { placement[1].min(end[1] - min_rise) };
        let knee = [end[0], knee_y];
        emit(strokes, end, knee, DrawingElement::DimensionLine);
        let dir_x = if placement[0] < knee[0] { -1.0 } else { 1.0 };
        let shelf_end = [knee[0] + dir_x * shelf_len, knee[1]];
        emit(strokes, knee, shelf_end, DrawingElement::DimensionLine);
        (knee[0].min(shelf_end[0]), knee[0].max(shelf_end[0]), knee[1])
    } else {
        let mid_x = (tips[0][0] + tips[1][0]) * 0.5;
        let go_right = placement[0] >= mid_x;
        let end = if go_right { end_pos } else { end_neg };
        let dim_y = end[1];
        if (placement[1] - dim_y).abs() <= text_style.height_mm {
            let dir_x = if go_right { 1.0 } else { -1.0 };
            let shelf_end = [end[0] + dir_x * shelf_len, dim_y];
            emit(strokes, end, shelf_end, DrawingElement::DimensionLine);
            (end[0].min(shelf_end[0]), end[0].max(shelf_end[0]), dim_y)
        } else {
            let knee = [end[0], placement[1]];
            emit(strokes, end, knee, DrawingElement::DimensionLine);
            let dir_x = if go_right { 1.0 } else { -1.0 };
            let shelf_end = [knee[0] + dir_x * shelf_len, knee[1]];
            emit(strokes, knee, shelf_end, DrawingElement::DimensionLine);
            (knee[0].min(shelf_end[0]), knee[0].max(shelf_end[0]), knee[1])
        }
    };

    let number = DimensionNumber {
        rules: style.number_rules(gap, side_gap),
        label: PlacedText {
            element: DrawingElement::DimensionText,
            text,
            anchor: [shelf_left + left_over, shelf_y + gap],
            width_mm: label_width,
            style: TextStyle { angle_deg: 0.0, ..text_style.clone() },
            align: Align::Center,
            compressed: false,
        },
        middle: [(shelf_left + shelf_right) * 0.5, shelf_y],
        along: [1.0, 0.0],
        span: shelf_len,
        stagger_side: 0.0,
        shelf_side: 1.0,
        movement: NumberMovement::Fixed,
        arc_mark: false,
        needs_shelf: false,
        outside_continue: None,
        continuation: None,
        radial_shelf: None,
        preferred_offset: None,
        number_placement: NumberPlacement::Auto,
        text_tolerance: None,
        tolerance_centered: false,
    }
    .with_leaders(leaders);
    DimensionLayout { number, extension_lines, arrows }
}

struct DiameterAxisGeometry {
    tips: [[f64; 2]; 2],
    bases: [[f64; 2]; 2],
}

fn draw_diameter_axis(
    center: [f64; 2],
    radius_mm: f64,
    along: [f64; 2],
    outside_arrows: bool,
    style: DimensionStyle,
    width_mm: f64,
    strokes: &mut Vec<Stroke<'static>>,
) -> (Vec<ArrowClearance>, DiameterAxisGeometry) {
    let arrow_length = style.arrow_length_mm;
    let tips = [std::array::from_fn(|i| center[i] - along[i] * radius_mm), std::array::from_fn(|i| center[i] + along[i] * radius_mm)];
    let bases = if outside_arrows {
        [std::array::from_fn(|i| tips[0][i] - along[i] * arrow_length), std::array::from_fn(|i| tips[1][i] + along[i] * arrow_length)]
    } else {
        [std::array::from_fn(|i| tips[0][i] + along[i] * arrow_length), std::array::from_fn(|i| tips[1][i] - along[i] * arrow_length)]
    };
    let mut arrows = Vec::with_capacity(2);
    if outside_arrows {
        line_segment(strokes, tips[0], tips[1], width_mm);
        arrows.push(draw_arrow(strokes, tips[0], bases[0], [-along[0], -along[1]], style, width_mm));
        arrows.push(draw_arrow(strokes, tips[1], bases[1], along, style, width_mm));
    } else {
        line_segment(strokes, bases[0], bases[1], width_mm);
        arrows.push(draw_arrow(strokes, tips[0], bases[0], along, style, width_mm));
        arrows.push(draw_arrow(strokes, tips[1], bases[1], [-along[0], -along[1]], style, width_mm));
    }
    (arrows, DiameterAxisGeometry { tips, bases })
}

impl DiameterLine {
    /// A single leader identifies all identical holes in the pattern.
    pub fn layout_holes(
        &self,
        count: u32,
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
    ) -> DimensionLayout {
        self.layout_holes_with_leaders(count, style, LeaderStyle::default(), width_mm, text_style, face, strokes)
    }

    /// A single leader identifies all identical holes in the pattern using the template leader rules.
    /// For side-on cylinders (`Outside`, e.g. GOST 2.307-2011, fig. 61 on a section view), draw
    /// extension lines, arrows, and extend to a horizontal shelf for the callout text.
    #[allow(clippy::too_many_arguments)]
    pub fn layout_holes_with_leaders(
        &self,
        count: u32,
        style: DimensionStyle,
        leaders: LeaderStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
    ) -> DimensionLayout {
        self.layout_holes_with_leaders_and_note(count, None, style, leaders, width_mm, text_style, face, strokes)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn layout_holes_with_leaders_and_note(
        &self,
        count: u32,
        note: Option<&str>,
        style: DimensionStyle,
        leaders: LeaderStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
    ) -> DimensionLayout {
        self.layout_holes_with_leaders_and_note_styled(
            count,
            note,
            style,
            leaders,
            width_mm,
            text_style,
            face,
            strokes,
            &DimensionLabelStyle::default(),
        )
    }

    fn semantics(&self) -> (bool, DimensionRole, DimensionQualifier) {
        match *self {
            Self::Outside(ref linear) => (linear.reference, linear.role, linear.qualifier),
            Self::Inside { reference, role, qualifier, .. }
            | Self::Broken { reference, role, qualifier, .. }
            | Self::Stepped { reference, role, qualifier, .. } => (reference, role, qualifier),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn layout_holes_with_leaders_and_note_styled(
        &self,
        count: u32,
        note: Option<&str>,
        style: DimensionStyle,
        leaders: LeaderStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
        labels: &DimensionLabelStyle,
    ) -> DimensionLayout {
        let (reference, _role, qualifier) = self.semantics();
        if let Self::Outside(ref linear) = *self
            && let Some(line) = linear.line()
        {
            return layout_holes_outside(
                &line,
                linear.placement,
                count,
                note,
                style,
                leaders,
                width_mm,
                text_style,
                face,
                strokes,
                reference,
                qualifier,
                labels,
            );
        }
        if let Self::Inside { center, radius_mm, direction, placement, nominal_mm, .. }
        | Self::Broken { center, radius_mm, direction, placement, nominal_mm, .. } = *self
        {
            let span = 2.0 * radius_mm;
            let outside_arrows = span < style.min_inside_span_mm();
            let delta = [placement[0] - center[0], placement[1] - center[1]];
            let distance = libm::hypot(delta[0], delta[1]);
            let readable = if direction[0] < 0.0 || (direction[0] == 0.0 && direction[1] < 0.0) { -1.0 } else { 1.0 };
            let fallback = {
                let length = libm::hypot(direction[0], direction[1]);
                if length > 0.0 { direction.map(|coordinate| coordinate * readable / length) } else { [1.0, 0.0] }
            };
            let along = if distance > 0.0 { [delta[0] / distance, delta[1] / distance] } else { fallback };
            let (arrows, axis) = draw_diameter_axis(center, radius_mm, along, outside_arrows, style, width_mm, strokes);
            let start = if outside_arrows {
                let tail = outside_tail_end(axis.bases[0], [-along[0], -along[1]], style);
                line_segment(strokes, axis.bases[0], tail, width_mm);
                axis.bases[1]
            } else {
                axis.tips[1]
            };
            let start_distance = if outside_arrows { radius_mm + style.arrow_length_mm } else { radius_mm };
            let knee_distance = distance.max(start_distance + text_style.height_mm);
            let knee = std::array::from_fn(|i| center[i] + along[i] * knee_distance);
            let text = dimension_label_text(&format!("{count} отв. ⌀"), style.format_length(nominal_mm), reference, qualifier, note, labels);
            let mut layout = leader_shelf(start, knee, text, style, leaders, width_mm, text_style, face, strokes);
            layout.arrows = arrows;
            return layout;
        }
        let (tip, placement, nominal_mm) = match *self {
            Self::Outside(ref linear) => (linear.anchors[0], linear.placement, linear.nominal_mm),
            Self::Stepped { tip, placement, nominal_mm, .. } => (tip, placement, nominal_mm),
            Self::Inside { .. } | Self::Broken { .. } => unreachable!(),
        };
        let text = dimension_label_text(&format!("{count} отв. ⌀"), style.format_length(nominal_mm), reference, qualifier, note, labels);
        callout_with_leaders(tip, placement, text, style, leaders, width_mm, text_style, face, strokes)
    }

    pub fn layout(
        &self,
        sphere: SpherePrefix,
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
    ) -> DimensionLayout {
        self.layout_with_note(sphere, None, style, width_mm, text_style, face, strokes)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn layout_with_note(
        &self,
        sphere: SpherePrefix,
        note: Option<&str>,
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
    ) -> DimensionLayout {
        self.layout_with_note_styled(sphere, note, style, width_mm, text_style, face, strokes, &DimensionLabelStyle::default())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn layout_with_note_styled(
        &self,
        sphere: SpherePrefix,
        note: Option<&str>,
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
        labels: &DimensionLabelStyle,
    ) -> DimensionLayout {
        let (reference, _role, qualifier) = self.semantics();
        let prefix = format!("{}⌀", sphere.as_str());
        let self_tolerance: Option<&DimensionTolerance> = match self {
            Self::Inside { tolerance, .. } | Self::Broken { tolerance, .. } | Self::Stepped { tolerance, .. } => tolerance.as_ref(),
            Self::Outside(linear) => linear.tolerance.as_ref(),
        };
        match *self {
            Self::Outside(ref linear) => {
                if let Some(line) = linear.line() {
                    return line.layout_with_prefix_and_note_styled(
                        &prefix,
                        note,
                        [DimensionEnd::Arrow; 2],
                        style,
                        width_mm,
                        text_style,
                        face,
                        strokes,
                        labels,
                    );
                }
                Self::Stepped {
                    tip: linear.anchors[0],
                    normal: [0.0, 1.0],
                    placement: linear.placement,
                    nominal_mm: linear.nominal_mm,
                    reference: linear.reference,
                    role: linear.role,
                    qualifier: linear.qualifier,
                    tolerance: linear.tolerance.clone(),
                }
                .layout_with_note_styled(sphere, note, style, width_mm, text_style, face, strokes, labels)
            }
            Self::Inside { center, radius_mm, direction, placement, nominal_mm, .. } => {
                let gap = style.text_gap(text_style.height_mm);
                let side_gap = style.text_side_gap(text_style.height_mm);
                let arrow_length = style.arrow_length_mm;
                let tail_len = style.outside_arrow_tail();
                let text = dimension_label_text(&prefix, style.format_length(nominal_mm), reference, qualifier, note, labels);
                let label_width = tolerance_label_width(&text, self_tolerance, nominal_mm, text_style, face);
                let (text_offset, total_run) = outside_text_span(style, text_style.height_mm, label_width);
                let readable = if direction[0] < 0.0 || (direction[0] == 0.0 && direction[1] < 0.0) { -1.0 } else { 1.0 };
                let along = direction.map(|c| c * readable);
                let normal = [-along[1], along[0]];
                let span = 2.0 * radius_mm;
                let outside_arrows = span < style.min_inside_span_mm();
                let (arrows, axis) = draw_diameter_axis(center, radius_mm, along, outside_arrows, style, width_mm, strokes);
                let (pos_side, neg_side) = if outside_arrows {
                    let tail_neg = outside_tail_end(axis.bases[0], [-along[0], -along[1]], style);
                    let tail_pos = outside_tail_end(axis.bases[1], along, style);
                    line_segment(strokes, tail_neg, axis.bases[0], width_mm);
                    line_segment(strokes, axis.bases[1], tail_pos, width_mm);
                    (RadialSide { start: tail_pos, ray: along }, RadialSide { start: tail_neg, ray: [-along[0], -along[1]] })
                } else {
                    (RadialSide { start: axis.tips[1], ray: along }, RadialSide { start: axis.tips[0], ray: [-along[0], -along[1]] })
                };
                let delta = [placement[0] - center[0], placement[1] - center[1]];
                let advance = delta[0] * along[0] + delta[1] * along[1];
                let lateral = along[0] * delta[1] - along[1] * delta[0];
                let side = if advance >= 0.0 { 1.0 } else { -1.0 };
                let half_inner = radius_mm - arrow_length - side_gap;
                let fits_half = !outside_arrows && half_inner >= label_width + side_gap;
                let orientation_shelf = straight_number_needs_shelf(along, style.shelf_angle_deg);
                let needs_shelf = orientation_shelf || lateral.abs() > text_style.height_mm;
                let mut continuation: Option<LineContinue> = None;
                let mut continuation_only = false;
                let (label_center, num_middle, num_span) = if !needs_shelf && fits_half && advance.abs() < radius_mm {
                    // GOST 2.307-2011, cl. 5.25: offset number from circle center.
                    let min_off = label_width / 2.0 + side_gap;
                    let max_off = radius_mm - arrow_length - side_gap - label_width / 2.0;
                    let off = advance.abs().clamp(min_off, max_off.max(min_off)) * side;
                    let lc = std::array::from_fn(|i| center[i] + along[i] * off);
                    (lc, lc, label_width + 2.0 * side_gap)
                } else if !orientation_shelf && (advance.abs() >= radius_mm || !fits_half) {
                    // GOST 2.307-2011, fig. 36-37: extend dimension line outside for the number.
                    let base_d = radius_mm + if outside_arrows { arrow_length } else { 0.0 };
                    let start_d = if outside_arrows { radius_mm + arrow_length + tail_len } else { radius_mm };
                    let overrun = style.outside_line_overrun(text_style.height_mm);
                    let needed_end = base_d + if outside_arrows { total_run } else { text_offset + label_width + overrun };
                    let end_d = advance.abs().max(needed_end);
                    let lc_d = (base_d + text_offset + label_width / 2.0).max(end_d - overrun - label_width / 2.0);
                    let make_side = |ray: [f64; 2]| {
                        let (along_side, angle_deg) = readable_line(ray);
                        let stroke = (end_d > start_d).then(|| {
                            let from = std::array::from_fn(|i| center[i] + ray[i] * start_d);
                            let to = std::array::from_fn(|i| center[i] + ray[i] * end_d);
                            (from, to)
                        });
                        let center_point = std::array::from_fn(|i| center[i] + ray[i] * lc_d);
                        LineContinueSide { stroke, center: center_point, along: along_side, angle_deg }
                    };
                    let (preferred_ray, alternate_ray) = if side > 0.0 { (along, [-along[0], -along[1]]) } else { ([-along[0], -along[1]], along) };
                    continuation = Some(LineContinue { sides: [Some(make_side(preferred_ray)), Some(make_side(alternate_ray))] });
                    continuation_only = true;
                    let lc = std::array::from_fn(|i| center[i] + along[i] * side * lc_d);
                    (lc, lc, label_width + 2.0 * side_gap)
                } else {
                    let mid = std::array::from_fn(|i| center[i] + along[i] * advance.clamp(-radius_mm * 0.5, radius_mm * 0.5));
                    (mid, mid, span)
                };
                let radial_step = radial_shelf_step(style, text_style);
                let (preferred, alternate) = if side > 0.0 { (pos_side, neg_side) } else { (neg_side, pos_side) };
                let shelf_start = libm::hypot(pos_side.start[0] - center[0], pos_side.start[1] - center[1]);
                let shelf_run = (advance.abs() - shelf_start).max(style.first_offset());
                let radial_shelf = RadialShelf {
                    sides: [Some(preferred), Some(alternate)],
                    run: shelf_run,
                    step: radial_step,
                    horizontal: if delta[0] == 0.0 { 1.0 } else { delta[0].signum() },
                };
                let number = DimensionNumber {
                    rules: style.number_rules(gap, side_gap),
                    label: PlacedText {
                        element: DrawingElement::DimensionText,
                        text,
                        anchor: std::array::from_fn(|i| label_center[i] - along[i] * label_width / 2.0 + normal[i] * gap),
                        width_mm: label_width,
                        style: TextStyle { angle_deg: libm::atan2(along[1], along[0]).to_degrees(), ..text_style.clone() },
                        align: Align::Center,
                        compressed: false,
                    },
                    middle: num_middle,
                    along,
                    span: num_span,
                    stagger_side: 0.0,
                    shelf_side: if lateral == 0.0 { 1.0 } else { lateral.signum() },
                    movement: NumberMovement::Fixed,
                    arc_mark: false,
                    needs_shelf,
                    outside_continue: None,
                    continuation,
                    radial_shelf: Some(radial_shelf),
                    preferred_offset: continuation_only.then_some(f64::INFINITY),
                    number_placement: NumberPlacement::Auto,
                    text_tolerance: number_tolerance(self_tolerance, nominal_mm),
                    tolerance_centered: true,
                };
                DimensionLayout { number, extension_lines: 0, arrows }
            }
            Self::Broken { center, radius_mm, direction, placement, nominal_mm, .. } => {
                let gap = style.text_gap(text_style.height_mm);
                let side_gap = style.text_side_gap(text_style.height_mm);
                let arrow_length = style.arrow_length_mm;
                let tail_len = style.outside_arrow_tail();
                let text = dimension_label_text(&prefix, style.format_length(nominal_mm), reference, qualifier, note, labels);
                let label_width = tolerance_label_width(&text, self_tolerance, nominal_mm, text_style, face);
                let (text_offset, total_run) = outside_text_span(style, text_style.height_mm, label_width);
                let tip = std::array::from_fn(|i| center[i] + direction[i] * radius_mm);
                let max_past = if style.broken_past_center_mm.is_some() { radius_mm * 0.9 } else { radius_mm * 0.5 };
                let past = style.broken_past_center().min(max_past);
                let break_end = std::array::from_fn(|i| center[i] - direction[i] * past);
                let outside_arrow = radius_mm <= arrow_length + style.arrow_gap();
                let (arrow, radial_start) = if outside_arrow {
                    let base = std::array::from_fn(|i| tip[i] + direction[i] * arrow_length);
                    let tail = outside_tail_end(base, direction, style);
                    line_segment(strokes, break_end, tail, width_mm);
                    (draw_arrow(strokes, tip, base, direction, style, width_mm), tail)
                } else {
                    let base = std::array::from_fn(|i| tip[i] - direction[i] * arrow_length);
                    line_segment(strokes, break_end, base, width_mm);
                    (draw_arrow(strokes, tip, base, [-direction[0], -direction[1]], style, width_mm), tip)
                };
                let readable = if direction[0] < 0.0 || (direction[0] == 0.0 && direction[1] < 0.0) { -1.0 } else { 1.0 };
                let along = direction.map(|c| c * readable);
                let normal = [-along[1], along[0]];
                let delta = [placement[0] - center[0], placement[1] - center[1]];
                let advance = delta[0] * direction[0] + delta[1] * direction[1];
                let lateral = along[0] * delta[1] - along[1] * delta[0];
                let base_d = radius_mm + if outside_arrow { arrow_length } else { 0.0 };
                let start_d = if outside_arrow { radius_mm + arrow_length + tail_len } else { radius_mm };
                let overrun = style.outside_line_overrun(text_style.height_mm);
                let make_side = |ray: [f64; 2], base_from_center: f64, start_from_center: f64, advance_on_ray: f64| {
                    let needed_end = base_from_center + total_run;
                    let end_d = advance_on_ray.max(needed_end);
                    let lc_d = (base_from_center + text_offset + label_width / 2.0).max(end_d - overrun - label_width / 2.0);
                    let (along_side, angle_deg) = readable_line(ray);
                    let stroke = (end_d > start_from_center).then(|| {
                        let from = std::array::from_fn(|i| center[i] + ray[i] * start_from_center);
                        let to = std::array::from_fn(|i| center[i] + ray[i] * end_d);
                        (from, to)
                    });
                    let center_point = std::array::from_fn(|i| center[i] + ray[i] * lc_d);
                    LineContinueSide { stroke, center: center_point, along: along_side, angle_deg }
                };
                let preferred_side = make_side(direction, base_d, start_d, advance);
                let alternate_side = make_side([-direction[0], -direction[1]], past, past, -advance);
                let continuation = LineContinue { sides: [Some(preferred_side), Some(alternate_side)] };
                let (middle, span, continuation_only) = if advance >= radius_mm {
                    (preferred_side.center, label_width + 2.0 * side_gap, true)
                } else {
                    let line_len = radius_mm + past - if outside_arrow { 0.0 } else { arrow_length };
                    let mid = std::array::from_fn(|i| center[i] + direction[i] * ((radius_mm - past) * 0.5));
                    (mid, line_len, false)
                };
                let needs_shelf = straight_number_needs_shelf(along, style.shelf_angle_deg) || lateral.abs() > text_style.height_mm;
                let radial_step = radial_shelf_step(style, text_style);
                let shelf_start = libm::hypot(radial_start[0] - center[0], radial_start[1] - center[1]);
                let shelf_run = (advance.abs() - shelf_start).max(style.first_offset());
                let radial_shelf = RadialShelf {
                    sides: [Some(RadialSide { start: radial_start, ray: direction }), None],
                    run: shelf_run,
                    step: radial_step,
                    horizontal: if delta[0] == 0.0 { 1.0 } else { delta[0].signum() },
                };
                let number = DimensionNumber {
                    rules: style.number_rules(gap, side_gap),
                    label: PlacedText {
                        element: DrawingElement::DimensionText,
                        text,
                        anchor: std::array::from_fn(|i| middle[i] - along[i] * label_width / 2.0 + normal[i] * gap),
                        width_mm: label_width,
                        style: TextStyle { angle_deg: libm::atan2(along[1], along[0]).to_degrees(), ..text_style.clone() },
                        align: Align::Center,
                        compressed: false,
                    },
                    middle,
                    along,
                    span,
                    stagger_side: 0.0,
                    shelf_side: if lateral == 0.0 { 1.0 } else { lateral.signum() },
                    movement: NumberMovement::Slide,
                    arc_mark: false,
                    needs_shelf,
                    outside_continue: None,
                    continuation: Some(continuation),
                    radial_shelf: Some(radial_shelf),
                    preferred_offset: continuation_only.then_some(f64::INFINITY),
                    number_placement: NumberPlacement::Auto,
                    text_tolerance: number_tolerance(self_tolerance, nominal_mm),
                    tolerance_centered: true,
                };
                DimensionLayout { number, extension_lines: 0, arrows: vec![arrow] }
            }
            Self::Stepped { tip, normal, placement, nominal_mm, .. } => {
                let gap = style.text_gap(text_style.height_mm);
                let side_gap = style.text_side_gap(text_style.height_mm);
                let arrow_length = style.arrow_length_mm;
                let text = dimension_label_text(&prefix, style.format_length(nominal_mm), reference, qualifier, note, labels);
                let label_width = tolerance_label_width(&text, self_tolerance, nominal_mm, text_style, face);
                let delta = [placement[0] - tip[0], placement[1] - tip[1]];
                let advance = delta[0] * normal[0] + delta[1] * normal[1];
                let run = advance.max(arrow_length + label_width + 2.0 * side_gap);
                let base = std::array::from_fn(|i| tip[i] + normal[i] * arrow_length);
                let end = std::array::from_fn(|i| tip[i] + normal[i] * run);
                line_segment(strokes, base, end, width_mm);
                let arrow = draw_arrow(strokes, tip, base, normal, style, width_mm);
                let readable = if normal[0] < 0.0 || (normal[0] == 0.0 && normal[1] < 0.0) { -1.0 } else { 1.0 };
                let along = normal.map(|c| c * readable);
                let text_normal = [-along[1], along[0]];
                let span = run - arrow_length;
                let middle = std::array::from_fn(|i| tip[i] + normal[i] * (arrow_length + span / 2.0));
                let needs_shelf = straight_number_needs_shelf(along, style.shelf_angle_deg);
                let number = DimensionNumber {
                    rules: style.number_rules(gap, side_gap),
                    label: PlacedText {
                        element: DrawingElement::DimensionText,
                        text,
                        anchor: std::array::from_fn(|i| middle[i] - along[i] * label_width / 2.0 + text_normal[i] * gap),
                        width_mm: label_width,
                        style: TextStyle { angle_deg: libm::atan2(along[1], along[0]).to_degrees(), ..text_style.clone() },
                        align: Align::Center,
                        compressed: false,
                    },
                    middle,
                    along,
                    span,
                    stagger_side: 0.0,
                    shelf_side: 1.0,
                    movement: NumberMovement::Slide,
                    arc_mark: false,
                    needs_shelf,
                    outside_continue: None,
                    continuation: None,
                    radial_shelf: None,
                    preferred_offset: None,
                    number_placement: NumberPlacement::Auto,
                    text_tolerance: number_tolerance(self_tolerance, nominal_mm),
                    tolerance_centered: true,
                };
                DimensionLayout { number, extension_lines: 0, arrows: vec![arrow] }
            }
        }
    }
}

fn circular_point(center: [f64; 2], angle: f64, radius: f64) -> [f64; 2] {
    let (sin, cos) = libm::sincos(angle);
    [center[0] + radius * cos, center[1] + radius * sin]
}

struct DimensionArc {
    center: [f64; 2],
    radius_mm: f64,
    start_rad: f64,
    sweep_rad: f64,
}

struct CircularNumber {
    text: String,
    extension_lines: usize,
    arc_side: Option<f64>,
    tolerance: Option<DimensionTolerance>,
    nominal_mm: f64,
}

impl DimensionArc {
    #[allow(clippy::too_many_arguments)]
    fn layout(
        self,
        style: DimensionStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        strokes: &mut Vec<Stroke<'static>>,
        number: CircularNumber,
        arrows: [bool; 2],
    ) -> DimensionLayout {
        let CircularNumber { text, extension_lines, arc_side, tolerance, nominal_mm } = number;
        let Self { center, radius_mm, start_rad, sweep_rad } = self;
        let point = |angle, radius| circular_point(center, angle, radius);
        let angles = [start_rad, start_rad + sweep_rad];
        let middle_angle = start_rad + sweep_rad / 2.0;
        let middle = point(middle_angle, radius_mm);
        let span = radius_mm * sweep_rad;
        let length = style.arrow_length_mm;
        let outside = span < style.min_inside_span_mm();
        // Trim the arc only where an arrow is drawn; the zero end of an ordinate series
        // keeps the common arc touching its `0°` mark (figure 68).
        let trims = [if arrows[0] && !outside { length / radius_mm } else { 0.0 }, if arrows[1] && !outside { length / radius_mm } else { 0.0 }];
        strokes.push(Stroke {
            element: DrawingElement::DimensionLine,
            geometry: Geometry::Arc { center, radius_mm, start_rad: start_rad + trims[0], sweep_rad: sweep_rad - trims[0] - trims[1] },
            width_mm,
            dash_mm: &[],
            dash_phase_mm: 0.0,
            round_caps: false,
        });
        let arrow_marks: [Option<ArrowClearance>; 2] = std::array::from_fn(|index| {
            if !arrows[index] {
                return None;
            }
            let trim = trims[index];
            let angle = angles[index];
            let tip = point(angle, radius_mm);
            let inward = if index == 0 { 1.0 } else { -1.0 };
            let (base, along) = if outside {
                let (sin, cos) = libm::sincos(angle);
                let along = [sin * inward, -cos * inward];
                let base = std::array::from_fn(|i| tip[i] + along[i] * length);
                let tail = outside_tail_end(base, along, style);
                line_segment(strokes, tip, tail, width_mm);
                (base, along)
            } else {
                let base = point(angle + inward * trim, radius_mm);
                let (sin, cos) = libm::sincos(angle + inward * trim / 2.0);
                (base, [-sin * inward, cos * inward])
            };
            Some(draw_arrow(strokes, tip, base, along, style, width_mm))
        });

        let (sin, cos) = libm::sincos(middle_angle);
        let along = if sin >= 0.0 { [sin, -cos] } else { [-sin, cos] };
        let width = tolerance_label_width(&text, tolerance.as_ref(), nominal_mm, text_style, face);
        let gap = style.text_gap(text_style.height_mm);
        let side_gap = style.text_side_gap(text_style.height_mm);
        let angle_deg = libm::atan2(along[1], along[0]).to_degrees();
        let number = DimensionNumber {
            rules: style.number_rules(gap, side_gap),
            label: PlacedText {
                element: DrawingElement::DimensionText,
                text,
                anchor: [middle[0] - along[0] * width / 2.0 - along[1] * gap, middle[1] - along[1] * width / 2.0 + along[0] * gap],
                width_mm: width,
                style: TextStyle { angle_deg, ..text_style.clone() },
                align: Align::Center,
                compressed: false,
            },
            middle,
            along,
            span,
            stagger_side: 0.0,
            shelf_side: match arc_side {
                Some(side) => {
                    if sin >= 0.0 {
                        side
                    } else {
                        -side
                    }
                }
                None => {
                    if sin >= 0.0 {
                        1.0
                    } else {
                        -1.0
                    }
                }
            },
            movement: if arc_side.is_some() { NumberMovement::Fixed } else { NumberMovement::Angular { center, radius_mm } },
            arc_mark: arc_side.is_some(),
            needs_shelf: angle_deg.abs() >= style.shelf_angle_deg,
            outside_continue: None,
            continuation: None,
            radial_shelf: None,
            preferred_offset: None,
            number_placement: NumberPlacement::Auto,
            text_tolerance: number_tolerance(tolerance.as_ref(), nominal_mm),
            tolerance_centered: true,
        };
        DimensionLayout { number, extension_lines, arrows: arrow_marks.into_iter().flatten().collect() }
    }
}

/// Builds the optional second text row below a placed dimension number. Lines keep the
/// number's rotation and are centred under its primary text, separated by the leader style's
/// below-text gap and line spacing.
pub fn below_note_texts(label: &PlacedText, note_below: Option<&str>, face: &FontFace, leaders: LeaderStyle) -> Vec<PlacedText> {
    let Some(note) = note_below.map(str::trim).filter(|note| !note.is_empty()) else { return Vec::new() };
    let (sin, cos) = libm::sincos(label.style.angle_deg.to_radians());
    let along = [cos, sin];
    let down = [sin, -cos];
    let line_height = label.style.height_mm;
    let gap = leaders.below_text_gap(line_height);
    let spacing = if leaders.line_spacing_factor.is_finite() && leaders.line_spacing_factor > 1.0 { leaders.line_spacing_factor } else { 1.35 };
    let mut texts = Vec::new();
    let mut baseline_drop = line_height + gap;
    for line in note.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let style = TextStyle { height_mm: line_height, angle_deg: label.style.angle_deg, ..label.style.clone() };
        let width_mm = face.measure_width_mm(line, line_height, style.width_factor);
        let shift = (label.width_mm - width_mm) * 0.5;
        let anchor = [label.anchor[0] + along[0] * shift + down[0] * baseline_drop, label.anchor[1] + along[1] * shift + down[1] * baseline_drop];
        texts.push(PlacedText { element: label.element, text: line.to_owned(), anchor, width_mm, style, align: label.align, compressed: false });
        baseline_drop += line_height * spacing;
    }
    texts
}

fn append_note(mut text: String, note: Option<&str>) -> String {
    if let Some(note) = note.map(str::trim).filter(|s| !s.is_empty()) {
        if !note.starts_with('*') {
            text.push(' ');
        }
        text.push_str(note);
    }
    text
}

pub fn angle_text(sweep_rad: f64) -> String {
    let total = (sweep_rad.to_degrees() * 3600.0).round() as u32;
    let (degrees, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
    if seconds != 0 {
        format!("{degrees}°{minutes}'{seconds}\"")
    } else if minutes != 0 {
        format!("{degrees}°{minutes}'")
    } else {
        format!("{degrees}°")
    }
}

#[cfg(test)]
#[test]
fn angular_numbers_round_to_seconds_and_carry_units() {
    let radians = |d: f64, m: f64, s: f64| (d + m / 60.0 + s / 3600.0).to_radians();
    assert_eq!(angle_text(radians(12.0, 45.0, 30.0)), "12°45'30\"");
    assert_eq!(angle_text(radians(0.0, 17.0, 59.8)), "0°18'");
    assert_eq!(angle_text(radians(89.0, 59.0, 59.8)), "90°");
}

pub struct DimensionLayout {
    pub number: DimensionNumber,
    /// Number of extension strokes at the start of the strokes appended by the layout.
    pub extension_lines: usize,
    pub arrows: Vec<ArrowClearance>,
}

#[derive(Clone, Copy, PartialEq)]
enum NumberMovement {
    Slide,
    Angular {
        center: [f64; 2],
        radius_mm: f64,
    },
    Fixed,
    /// Explicitly placed at the surface or axis, without a fallback leader.
    Direct,
}

struct OutsideContinue {
    bases: [[f64; 2]; 2],
    tail_len: f64,
    text_offset: f64,
    total_run: f64,
    ends_arrow: [bool; 2],
}

/// Outward start and ray of a diameter line on one side of its center.
#[derive(Clone, Copy)]
struct RadialSide {
    start: [f64; 2],
    ray: [f64; 2],
}

/// A shelf attached by continuing the diameter line radially from the arrow (GOST 2.307-2011, fig. 36, 37).
#[derive(Clone, Copy)]
struct RadialShelf {
    sides: [Option<RadialSide>; 2],
    run: f64,
    step: f64,
    horizontal: f64,
}

/// One side of a dimension line extended beyond its drawn end to carry the number.
#[derive(Clone, Copy)]
struct LineContinueSide {
    stroke: Option<([f64; 2], [f64; 2])>,
    center: [f64; 2],
    along: [f64; 2],
    angle_deg: f64,
}

/// A radial or axial dimension line that can be continued past either end (GOST 2.307-2011).
#[derive(Clone, Copy)]
struct LineContinue {
    sides: [Option<LineContinueSide>; 2],
}

/// Reading direction (right or up) and text angle for a line along `ray`.
fn readable_line(ray: [f64; 2]) -> ([f64; 2], f64) {
    let sign = if ray[0] < 0.0 || (ray[0] == 0.0 && ray[1] < 0.0) { -1.0 } else { 1.0 };
    let along = ray.map(|coordinate| coordinate * sign);
    (along, libm::atan2(along[1], along[0]).to_degrees())
}

/// Continue a radial dimension line from `start` along `ray` to carry a number of `label_width`.
fn radial_continuation_side(start: [f64; 2], ray: [f64; 2], text_offset: f64, label_width: f64, overrun: f64) -> LineContinueSide {
    let (along, angle_deg) = readable_line(ray);
    let center_distance = text_offset + label_width / 2.0;
    let end_distance = text_offset + label_width + overrun;
    LineContinueSide {
        stroke: Some((start, [start[0] + ray[0] * end_distance, start[1] + ray[1] * end_distance])),
        center: [start[0] + ray[0] * center_distance, start[1] + ray[1] * center_distance],
        along,
        angle_deg,
    }
}

/// Free room around a candidate placement: obstacle clearance first, sheet frame second.
#[derive(Clone, Copy, Default)]
struct PlacementScore {
    obstacles: f64,
    frame: f64,
}

/// A candidate text placement ready to be committed.
struct PlacementCandidate {
    mask: SheetClearance,
    anchor: [f64; 2],
    angle_deg: f64,
    strokes: [Option<Stroke<'static>>; 2],
    score: PlacementScore,
}

struct NumberRules {
    gap: f64,
    side_gap: f64,
    shelf_angle_deg: f64,
    leader_angle_deg: f64,
    leaders: LeaderStyle,
}

impl DimensionStyle {
    fn number_rules(self, gap: f64, side_gap: f64) -> NumberRules {
        NumberRules { gap, side_gap, shelf_angle_deg: self.shelf_angle_deg, leader_angle_deg: self.leader_angle_deg, leaders: LeaderStyle::default() }
    }
}

#[derive(Clone)]
struct NumberTolerance {
    tolerance: DimensionTolerance,
    style: ToleranceStyle,
    nominal_mm: f64,
}

fn number_tolerance(tolerance: Option<&DimensionTolerance>, nominal_mm: f64) -> Option<NumberTolerance> {
    tolerance.cloned().map(|tolerance| NumberTolerance { tolerance, style: ToleranceStyle::default(), nominal_mm })
}

fn tolerance_label_width(text: &str, tolerance: Option<&DimensionTolerance>, nominal_mm: f64, text_style: &TextStyle, face: &FontFace) -> f64 {
    if let Some(tolerance) = tolerance {
        tolerance::layout_tolerance_block(text, nominal_mm, tolerance, ToleranceStyle::default(), text_style, [0.0, 0.0], face).width_mm
    } else {
        face.measure_width_mm(text, text_style.height_mm, text_style.width_factor)
    }
}

/// A number ready to place once all non-breakable drawing strokes are known.
pub struct DimensionNumber {
    rules: NumberRules,
    label: PlacedText,
    middle: [f64; 2],
    along: [f64; 2],
    span: f64,
    stagger_side: f64,
    shelf_side: f64,
    movement: NumberMovement,
    arc_mark: bool,
    needs_shelf: bool,
    outside_continue: Option<OutsideContinue>,
    continuation: Option<LineContinue>,
    radial_shelf: Option<RadialShelf>,
    preferred_offset: Option<f64>,
    number_placement: NumberPlacement,
    text_tolerance: Option<NumberTolerance>,
    tolerance_centered: bool,
}

impl DimensionNumber {
    pub fn set_stagger(&mut self, side: f64) {
        self.stagger_side = side;
    }

    pub fn with_leaders(mut self, leaders: LeaderStyle) -> Self {
        self.rules.leaders = leaders;
        self
    }

    /// Use the active sheet `ToleranceStyle` for the tolerance block width, height and rendering.
    pub fn with_tolerance_style(mut self, style: ToleranceStyle) -> Self {
        if let Some(tolerance) = &mut self.text_tolerance {
            tolerance.style = style;
        }
        self
    }

    /// Consume the number and return its already-positioned [`PlacedText`] label.
    pub fn into_label(self) -> PlacedText {
        self.label
    }

    /// Keep the dimension line fixed. Move just the number, adding a shelf when needed.
    #[allow(clippy::too_many_arguments)]
    pub fn place(
        self,
        face: &FontFace,
        width_mm: f64,
        frame: SheetRect,
        solid: &[Stroke<'_>],
        forbidden_rects: &[SheetRect],
        own_strokes: std::ops::Range<usize>,
        annotations: &mut Vec<Stroke<'static>>,
        masks: &mut Vec<SheetClearance>,
    ) -> Option<PlacedText> {
        self.place_with_output(face, width_mm, frame, solid, forbidden_rects, own_strokes, annotations, masks, None)
    }

    /// Places the number and appends additional tolerance fragments (deviations, fit numerator
    /// and denominator, `Ⓜ`) to `texts`. The returned label is the nominal fragment.
    #[allow(clippy::too_many_arguments)]
    pub fn place_with_texts(
        self,
        face: &FontFace,
        width_mm: f64,
        frame: SheetRect,
        solid: &[Stroke<'_>],
        forbidden_rects: &[SheetRect],
        own_strokes: std::ops::Range<usize>,
        annotations: &mut Vec<Stroke<'static>>,
        masks: &mut Vec<SheetClearance>,
        texts: &mut Vec<PlacedText>,
    ) -> Option<PlacedText> {
        self.place_with_output(face, width_mm, frame, solid, forbidden_rects, own_strokes, annotations, masks, Some(texts))
    }

    #[allow(clippy::too_many_arguments)]
    fn place_with_output(
        mut self,
        face: &FontFace,
        width_mm: f64,
        frame: SheetRect,
        solid: &[Stroke<'_>],
        forbidden_rects: &[SheetRect],
        own_strokes: std::ops::Range<usize>,
        annotations: &mut Vec<Stroke<'static>>,
        masks: &mut Vec<SheetClearance>,
        extra_texts: Option<&mut Vec<PlacedText>>,
    ) -> Option<PlacedText> {
        if let Some(tolerance) = &self.text_tolerance {
            let block = tolerance::layout_tolerance_block_with_stroke(
                &self.label.text,
                tolerance.nominal_mm,
                &tolerance.tolerance,
                tolerance.style.clone(),
                &TextStyle { angle_deg: 0.0, ..self.label.style.clone() },
                [0.0, 0.0],
                face,
                0.18,
                self.label.element,
            );
            let old_width = self.label.width_mm;
            let new_width = block.width_mm;
            if self.tolerance_centered && new_width.is_finite() && old_width.is_finite() && (new_width - old_width).abs() > 1e-9 {
                let shift = (old_width - new_width) * 0.5;
                self.label.anchor[0] += self.along[0] * shift;
                self.label.anchor[1] += self.along[1] * shift;
            }
            if new_width.is_finite() {
                self.label.width_mm = new_width;
            }
        }
        let text_tolerance = self.text_tolerance.clone();
        let label = self.place_core(face, width_mm, frame, solid, forbidden_rects, own_strokes, annotations, masks)?;
        if let Some(tolerance) = text_tolerance {
            let block = tolerance::layout_tolerance_block_with_stroke(
                &label.text,
                tolerance.nominal_mm,
                &tolerance.tolerance,
                tolerance.style.clone(),
                &label.style,
                label.anchor,
                face,
                0.18,
                label.element,
            );
            annotations.extend(block.strokes);
            if let Some(texts) = extra_texts {
                texts.extend(block.texts.into_iter().skip(1));
            }
        }
        Some(label)
    }

    #[allow(clippy::too_many_arguments)]
    fn place_core(
        self,
        face: &FontFace,
        width_mm: f64,
        frame: SheetRect,
        solid: &[Stroke<'_>],
        forbidden_rects: &[SheetRect],
        own_strokes: std::ops::Range<usize>,
        annotations: &mut Vec<Stroke<'static>>,
        masks: &mut Vec<SheetClearance>,
    ) -> Option<PlacedText> {
        let block_local = self.text_tolerance.as_ref().map(|tolerance| {
            tolerance::layout_tolerance_block_with_stroke(
                &self.label.text,
                tolerance.nominal_mm,
                &tolerance.tolerance,
                tolerance.style.clone(),
                &TextStyle { angle_deg: 0.0, ..self.label.style.clone() },
                [0.0, 0.0],
                face,
                0.18,
                DrawingElement::DimensionText,
            )
        });
        let Self {
            rules,
            mut label,
            middle,
            along,
            span,
            stagger_side,
            shelf_side,
            movement,
            arc_mark,
            needs_shelf,
            outside_continue,
            continuation,
            radial_shelf,
            preferred_offset,
            number_placement,
            text_tolerance: _,
            tolerance_centered: _,
        } = self;
        let slanted_linear_shelf = number_placement.is_auto()
            && radial_shelf.is_some()
            && outside_continue.is_some()
            && continuation.is_none()
            && along[0] != 0.0
            && along[1] != 0.0;
        let radial_is_linear = outside_continue.is_some();
        let attempt_stage = |allowed: &[NumberPlacement]| allowed.contains(&number_placement);
        let gap = rules.gap;
        let side_gap = rules.side_gap;
        let pad_x = side_gap / 2.0;
        let pad_y = gap / 2.0;
        let mut mask = if let Some(block) = &block_local {
            let (sin, cos) = libm::sincos(label.style.angle_deg.to_radians());
            SheetClearance {
                anchor: label.anchor,
                sin,
                cos,
                bounds: [
                    [block.local_bounds[0][0] - pad_x, block.local_bounds[0][1] - pad_y],
                    [block.local_bounds[1][0] + pad_x, block.local_bounds[1][1] + pad_y],
                ],
            }
        } else {
            SheetClearance::for_text_padded(&label, face, pad_x, pad_y)?
        };
        let ink_y_min = block_local
            .as_ref()
            .map_or_else(|| face.ink_bounds_mm(&label.text, &label.style).map_or(0.0, |[min, _]| min[1]), |block| block.local_bounds[0][1]);
        let arc = arc_mark.then(|| {
            let half_sweep = std::f64::consts::FRAC_PI_6;
            let radius_mm = label.width_mm.min(label.style.height_mm);
            let peak = mask.bounds[1][1] + radius_mm * (1.0 - libm::cos(half_sweep));
            mask.bounds[1][1] = peak + gap / 2.0 + width_mm / 2.0;
            (label.width_mm / 2.0, peak - radius_mm, half_sweep, radius_mm)
        });
        let draw_mark = |mask: &SheetClearance, annotations: &mut Vec<Stroke<'static>>| {
            if let Some((x, y, half_sweep, radius_mm)) = arc {
                annotations.push(Stroke {
                    element: DrawingElement::DimensionText,
                    geometry: Geometry::Arc {
                        center: [mask.anchor[0] + x * mask.cos - y * mask.sin, mask.anchor[1] + x * mask.sin + y * mask.cos],
                        radius_mm,
                        start_rad: std::f64::consts::FRAC_PI_2 - half_sweep + libm::atan2(mask.sin, mask.cos),
                        sweep_rad: 2.0 * half_sweep,
                    },
                    width_mm,
                    dash_mm: &[],
                    dash_phase_mm: 0.0,
                    round_caps: false,
                });
            }
        };
        let normal = [-along[1], along[0]];
        let line_shelf = straight_number_needs_shelf(along, rules.shelf_angle_deg);
        let baseline_gap = (gap + width_mm / 2.0).max(-ink_y_min + width_mm / 2.0 + 0.05);
        mask.bounds[0][1] = ink_y_min.max(-(baseline_gap - width_mm / 2.0) + 1e-4);
        if movement != NumberMovement::Direct {
            for (coordinate, normal) in label.anchor.iter_mut().zip(normal) {
                *coordinate += normal * (baseline_gap - gap);
            }
        }
        if block_local.is_some() {
            mask.anchor = label.anchor;
        }
        let mut spans = Vec::new();
        let forbidden_masks: Vec<_> = forbidden_rects.iter().copied().map(SheetClearance::from_rect).collect();
        let clear = |mask: &SheetClearance, annotations: &[Stroke<'_>], spans: &mut Vec<[f64; 2]>| {
            mask.inside(frame)
                && !forbidden_masks.iter().any(|rect| mask.overlaps(rect))
                && !masks.iter().any(|other| mask.overlaps(other))
                && !solid.iter().any(|stroke| mask.crosses(stroke, spans))
                && !annotations.iter().enumerate().any(|(index, stroke)| {
                    // A number may sit on its own dimension/extension line or touch its arrow.
                    if own_strokes.contains(&index) {
                        return false;
                    }
                    mask.crosses(stroke, spans)
                })
        };
        let commit = |mut label: PlacedText,
                      candidate: PlacementCandidate,
                      annotations: &mut Vec<Stroke<'static>>,
                      masks: &mut Vec<SheetClearance>|
         -> PlacedText {
            annotations.extend(candidate.strokes.into_iter().flatten());
            draw_mark(&candidate.mask, annotations);
            masks.push(candidate.mask);
            label.anchor = candidate.anchor;
            label.style.angle_deg = candidate.angle_deg;
            label
        };
        let diameter = libm::hypot(frame.w, frame.h);
        // Bound the number of candidates even for profiles with very small lettering.
        let step = gap.max(diameter / 512.0);
        let room = (span - (label.width_mm + 2.0 * side_gap)) / 2.0;
        let preferred_inside = preferred_offset.filter(|&offset| offset.is_finite() && offset.abs() <= room);
        let inside_allowed = preferred_offset.is_none_or(|_| preferred_inside.is_some());
        if attempt_stage(&[NumberPlacement::Auto]) && span >= label.width_mm && !needs_shelf && inside_allowed {
            let limit = if movement == NumberMovement::Slide { room.min(diameter) } else { 0.0 };
            let preferred = (label.width_mm / 2.0 + side_gap).min(room.max(0.0).min(diameter)) * stagger_side;
            let stagger = (preferred != 0.0).then_some(preferred);
            for offset in preferred_inside.into_iter().chain(stagger).chain(offsets(limit, step)) {
                let mut candidate = mask;
                let mut angle_deg = label.style.angle_deg;
                if let NumberMovement::Angular { center, radius_mm } = movement
                    && offset != 0.0
                {
                    // Rotate the baseline and its clearance together about the vertex.
                    let delta = offset / radius_mm;
                    angle_deg += delta.to_degrees();
                    if angle_deg.abs() >= rules.shelf_angle_deg {
                        continue;
                    }
                    let (sin, cos) = libm::sincos(delta);
                    let x = label.anchor[0] - center[0];
                    let y = label.anchor[1] - center[1];
                    candidate.anchor = [center[0] + x * cos - y * sin, center[1] + x * sin + y * cos];
                    (candidate.sin, candidate.cos) = libm::sincos(angle_deg.to_radians());
                } else {
                    candidate.anchor = std::array::from_fn(|i| label.anchor[i] + along[i] * offset);
                }
                if clear(&candidate, annotations, &mut spans) {
                    draw_mark(&candidate, annotations);
                    masks.push(candidate);
                    label.anchor = candidate.anchor;
                    label.style.angle_deg = angle_deg;
                    return Some(label);
                }
            }
        }

        if movement == NumberMovement::Direct {
            return None;
        }
        // Rule: inside the dimension line first, then its continuation past either end (best
        // free side), then a shelf.
        let continuation_allowed = attempt_stage(&[NumberPlacement::Auto, NumberPlacement::Continuation]) && !slanted_linear_shelf;
        if continuation_allowed
            && !line_shelf
            && let Some(preferred) = preferred_offset.filter(|offset| offset.is_finite())
            && let Some(cont) = &outside_continue
        {
            let side = usize::from(preferred >= 0.0);
            if cont.ends_arrow[side] {
                let sign = if side == 1 { 1.0 } else { -1.0 };
                let outward = [along[0] * sign, along[1] * sign];
                let base = cont.bases[side];
                let desired: [f64; 2] = std::array::from_fn(|i| middle[i] + along[i] * preferred);
                let distance = (desired[0] - base[0]) * outward[0] + (desired[1] - base[1]) * outward[1];
                let distance = distance.max(cont.text_offset + label.width_mm / 2.0);
                let overrun = cont.total_run - cont.text_offset - label.width_mm;
                let start_d = cont.tail_len;
                let end_d = (distance + label.width_mm / 2.0 + overrun).max(start_d);
                let ext_from: [f64; 2] = std::array::from_fn(|i| base[i] + outward[i] * start_d);
                let ext_to: [f64; 2] = std::array::from_fn(|i| base[i] + outward[i] * end_d);
                let ext_stroke = (end_d > start_d).then(|| line_stroke(ext_from, ext_to, width_mm));
                let centre: [f64; 2] = std::array::from_fn(|i| base[i] + outward[i] * distance);
                let anchor: [f64; 2] = std::array::from_fn(|i| centre[i] - along[i] * label.width_mm / 2.0 + normal[i] * baseline_gap);
                let candidate_mask = SheetClearance { anchor, ..mask };
                let stroke_ok = ext_stroke.is_none_or(|stroke| {
                    stroke_inside_rect(stroke, frame)
                        && !forbidden_rects.iter().any(|&rect| stroke_intersects_rect(stroke, rect))
                        && !masks.iter().any(|other| other.crosses(&stroke, &mut spans))
                });
                if stroke_ok && clear(&candidate_mask, annotations, &mut spans) {
                    let candidate = PlacementCandidate {
                        mask: candidate_mask,
                        anchor,
                        angle_deg: label.style.angle_deg,
                        strokes: [ext_stroke, None],
                        score: PlacementScore::default(),
                    };
                    return Some(commit(label, candidate, annotations, masks));
                }
            }
        }
        if continuation_allowed
            && !line_shelf
            && let Some(cont) = &outside_continue
        {
            let mut best: Option<PlacementCandidate> = None;
            for side in [1usize, 0usize] {
                if !cont.ends_arrow[side] {
                    continue;
                }
                let sign = if side == 1 { 1.0 } else { -1.0 };
                let base = cont.bases[side];
                let start_d = cont.tail_len;
                let end_d = cont.total_run;
                let ext_from = std::array::from_fn(|i| base[i] + along[i] * sign * start_d);
                let ext_to = std::array::from_fn(|i| base[i] + along[i] * sign * end_d);
                let ext_stroke = (end_d > start_d).then(|| line_stroke(ext_from, ext_to, width_mm));
                let text_start = if side == 1 { cont.text_offset } else { -(cont.text_offset + label.width_mm) };
                let anchor = std::array::from_fn(|i| base[i] + along[i] * text_start + normal[i] * baseline_gap);
                let candidate_mask = SheetClearance { anchor, ..mask };
                let stroke_ok = ext_stroke.is_none_or(|stroke| {
                    stroke_inside_rect(stroke, frame)
                        && !forbidden_rects.iter().any(|&rect| stroke_intersects_rect(stroke, rect))
                        && !masks.iter().any(|other| other.crosses(&stroke, &mut spans))
                });
                if !stroke_ok || !clear(&candidate_mask, annotations, &mut spans) {
                    continue;
                }
                let strokes = [ext_stroke, None];
                let score = placement_clearance_score(&candidate_mask, &strokes, frame, solid, &forbidden_masks, masks, annotations, &own_strokes);
                keep_best(&mut best, PlacementCandidate { mask: candidate_mask, anchor, angle_deg: label.style.angle_deg, strokes, score });
            }
            if let Some(best) = best {
                return Some(commit(label, best, annotations, masks));
            }
        }
        if continuation_allowed
            && !needs_shelf
            && let Some(cont) = continuation
        {
            let mut best: Option<PlacementCandidate> = None;
            for side in cont.sides.into_iter().flatten() {
                let side_normal = [-side.along[1], side.along[0]];
                let anchor: [f64; 2] = std::array::from_fn(|i| side.center[i] - side.along[i] * label.width_mm / 2.0 + side_normal[i] * baseline_gap);
                let (sin, cos) = libm::sincos(side.angle_deg.to_radians());
                let candidate_mask = SheetClearance { anchor, sin, cos, ..mask };
                let ext_stroke = side.stroke.map(|(from, to)| line_stroke(from, to, width_mm));
                let stroke_ok = ext_stroke.is_none_or(|stroke| {
                    stroke_inside_rect(stroke, frame)
                        && !forbidden_rects.iter().any(|&rect| stroke_intersects_rect(stroke, rect))
                        && !masks.iter().any(|other| other.crosses(&stroke, &mut spans))
                        && !candidate_mask.crosses(&stroke, &mut spans)
                        && !solid.iter().any(|other| strokes_conflict(&stroke, other))
                        && !annotations.iter().enumerate().any(|(idx, other)| !own_strokes.contains(&idx) && strokes_conflict(&stroke, other))
                });
                if !stroke_ok || !clear(&candidate_mask, annotations, &mut spans) {
                    continue;
                }
                let strokes = [ext_stroke, None];
                let score = placement_clearance_score(&candidate_mask, &strokes, frame, solid, &forbidden_masks, masks, annotations, &own_strokes);
                keep_best(&mut best, PlacementCandidate { mask: candidate_mask, anchor, angle_deg: side.angle_deg, strokes, score });
            }
            if let Some(best) = best {
                return Some(commit(label, best, annotations, masks));
            }
        }
        label.style.angle_deg = 0.0;
        let rise = label.style.height_mm;
        let leader_gap = rules.leaders.text_gap(label.style.height_mm);
        let leader_baseline_gap = (leader_gap + width_mm / 2.0).max(-ink_y_min + width_mm / 2.0 + 0.05);
        let mut shelf_mask = SheetClearance { sin: 0.0, cos: 1.0, ..mask };
        shelf_mask.bounds[0][1] = ink_y_min.max(-(leader_baseline_gap - width_mm / 2.0) + 1e-4);
        let left_over = rules.leaders.shelf_overrun_left(label.style.height_mm);
        let right_over = rules.leaders.shelf_overrun_right(label.style.height_mm);
        let shelf_length = (left_over + label.width_mm + right_over).max(rules.leaders.min_shelf_length_mm);
        if attempt_stage(&[NumberPlacement::Auto, NumberPlacement::Continuation, NumberPlacement::Shelf])
            && let Some(radial) = radial_shelf
        {
            for avoid_crossing in [true, false] {
                for level in 0..=3 {
                    let mut best: Option<PlacementCandidate> = None;
                    for side in radial.sides.into_iter().flatten() {
                        let preferred_horizontal = if side.ray[0] != 0.0 { side.ray[0].signum() } else { radial.horizontal };
                        let distance = radial.run + radial.step * level as f64;
                        let knee = [side.start[0] + side.ray[0] * distance, side.start[1] + side.ray[1] * distance];
                        for direction in [preferred_horizontal, -preferred_horizontal] {
                            let end = [knee[0] + direction * shelf_length, knee[1]];
                            let anchor = [knee[0].min(end[0]) + left_over, knee[1] + leader_baseline_gap];
                            let candidate_mask = SheetClearance { anchor, ..shelf_mask };
                            let padded = SheetClearance {
                                bounds: [[candidate_mask.bounds[0][0], candidate_mask.bounds[0][1] - gap / 2.0], candidate_mask.bounds[1]],
                                ..candidate_mask
                            };
                            let leader = (side.start != knee).then(|| line_stroke(side.start, knee, width_mm));
                            let shelf = [leader, Some(line_stroke(knee, end, width_mm))];
                            if !clear(&padded, annotations, &mut spans) {
                                continue;
                            }
                            if !shelf.iter().flatten().all(|stroke| {
                                stroke_inside_rect(*stroke, frame)
                                    && !candidate_mask.crosses(stroke, &mut spans)
                                    && !masks.iter().any(|mask| mask.crosses(stroke, &mut spans))
                                    && !forbidden_rects.iter().any(|&rect| stroke_intersects_rect(*stroke, rect))
                            }) {
                                continue;
                            }
                            if avoid_crossing
                                && !shelf.iter().flatten().all(|stroke| {
                                    !solid.iter().any(|other| line_stroke_crosses(stroke, other))
                                        && !annotations.iter().enumerate().any(|(idx, other)| {
                                            if own_strokes.contains(&idx) && other.element != DrawingElement::ExtensionLine {
                                                return false;
                                            }
                                            line_stroke_crosses(stroke, other)
                                        })
                                })
                            {
                                continue;
                            }
                            let score =
                                placement_clearance_score(&candidate_mask, &shelf, frame, solid, &forbidden_masks, masks, annotations, &own_strokes);
                            keep_best(&mut best, PlacementCandidate { mask: candidate_mask, anchor, angle_deg: 0.0, strokes: shelf, score });
                        }
                    }
                    if let Some(best) = best {
                        return Some(commit(label, best, annotations, masks));
                    }
                }
            }
            if !radial_is_linear {
                return None;
            }
        }
        let tangent = (span / 4.0).min(side_gap);
        let outward_levels = [1.0, 2.0, 3.0];
        let inward_levels = [-1.0, -2.0, -3.0];
        let angular = matches!(movement, NumberMovement::Angular { .. });
        let mut shelf_candidate = |level: f64, direction_multiplier: f64, avoid_crossing: bool| -> Option<PlacementCandidate> {
            let side = (shelf_side * level).signum();
            let normal_offset = rise * side;
            let along_shift = [along[0] * tangent, along[1] * tangent];
            let (vertical, horizontal) = if angular {
                let outward = [normal[0] * side, normal[1] * side];
                (
                    if outward[1] != 0.0 {
                        outward[1].signum()
                    } else if along_shift[1] != 0.0 {
                        along_shift[1].signum()
                    } else {
                        side
                    },
                    if outward[0] != 0.0 {
                        outward[0].signum()
                    } else if along_shift[0] != 0.0 {
                        along_shift[0].signum()
                    } else {
                        1.0
                    },
                )
            } else {
                let [dx, dy]: [f64; 2] = std::array::from_fn(|i| normal[i] * normal_offset + along_shift[i]);
                (if dy == 0.0 { side } else { dy.signum() }, dx.signum())
            };
            let height = rise * f64::abs(level) + if vertical < 0.0 { leader_baseline_gap } else { 0.0 };
            let run = leader_run(height, rules.leader_angle_deg);
            let from = middle;
            let knee = [from[0] + horizontal * run, from[1] + vertical * height];
            let direction = horizontal * direction_multiplier;
            let end = [knee[0] + direction * shelf_length, knee[1]];
            let anchor = [knee[0].min(end[0]) + left_over, knee[1] + leader_baseline_gap];
            let candidate_mask = SheetClearance { anchor, ..shelf_mask };
            let padded = SheetClearance {
                bounds: [[candidate_mask.bounds[0][0], candidate_mask.bounds[0][1] - gap / 2.0], candidate_mask.bounds[1]],
                ..candidate_mask
            };
            let shelf = [Some(line_stroke(from, knee, width_mm)), Some(line_stroke(knee, end, width_mm))];
            if !clear(&padded, annotations, &mut spans) {
                return None;
            }
            if !shelf.iter().flatten().all(|stroke| {
                stroke_inside_rect(*stroke, frame)
                    && !candidate_mask.crosses(stroke, &mut spans)
                    && !masks.iter().any(|mask| mask.crosses(stroke, &mut spans))
                    && !forbidden_rects.iter().any(|&rect| stroke_intersects_rect(*stroke, rect))
            }) {
                return None;
            }
            if avoid_crossing
                && !shelf.iter().flatten().all(|stroke| {
                    !solid.iter().any(|other| line_stroke_crosses(stroke, other))
                        && !annotations.iter().enumerate().any(|(idx, other)| {
                            if own_strokes.contains(&idx) && other.element != DrawingElement::ExtensionLine {
                                return false;
                            }
                            line_stroke_crosses(stroke, other)
                        })
                })
            {
                return None;
            }
            let score = placement_clearance_score(&candidate_mask, &shelf, frame, solid, &forbidden_masks, masks, annotations, &own_strokes);
            Some(PlacementCandidate { mask: candidate_mask, anchor, angle_deg: 0.0, strokes: shelf, score })
        };
        if angular {
            for (levels, avoid_crossing) in [
                (outward_levels.as_slice(), true),
                (outward_levels.as_slice(), false),
                (inward_levels.as_slice(), true),
                (inward_levels.as_slice(), false),
            ] {
                for &level in levels {
                    for direction_multiplier in [1.0, -1.0] {
                        if let Some(candidate) = shelf_candidate(level, direction_multiplier, avoid_crossing) {
                            return Some(commit(label, candidate, annotations, masks));
                        }
                    }
                }
            }
        } else {
            for (levels, avoid_crossing) in [
                (outward_levels.as_slice(), true),
                (outward_levels.as_slice(), false),
                (inward_levels.as_slice(), true),
                (inward_levels.as_slice(), false),
            ] {
                for &level in levels {
                    let mut best: Option<PlacementCandidate> = None;
                    for direction_multiplier in [1.0, -1.0] {
                        if let Some(candidate) = shelf_candidate(level, direction_multiplier, avoid_crossing) {
                            keep_best(&mut best, candidate);
                        }
                    }
                    if let Some(best) = best {
                        return Some(commit(label, best, annotations, masks));
                    }
                }
            }
            return None;
        }
        None
    }
}

fn materially_roomier(candidate: f64, current: f64) -> bool {
    const ROOM_GAIN: f64 = 1.25;
    if candidate.is_infinite() {
        !current.is_infinite()
    } else if current.is_infinite() {
        false
    } else {
        candidate > current.max(0.0) * ROOM_GAIN + 1e-9
    }
}

fn keep_best(best: &mut Option<PlacementCandidate>, candidate: PlacementCandidate) {
    // Prefer a materially roomier side over the natural first side (obstacles first, then
    // sheet frame when obstacle clearance is comparable); comparable room keeps the
    // deterministic order of the generator.
    let better = best.as_ref().is_none_or(|current| {
        materially_roomier(candidate.score.obstacles, current.score.obstacles)
            || (!materially_roomier(current.score.obstacles, candidate.score.obstacles)
                && materially_roomier(candidate.score.frame, current.score.frame))
    });
    if better {
        *best = Some(candidate);
    }
}

/// True when a shelf/continuation line stroke crosses the interior of another stroke.
fn line_stroke_crosses(stroke: &Stroke<'_>, other: &Stroke<'_>) -> bool {
    let Geometry::Line { from: a, to: b } = stroke.geometry else { return false };
    match other.geometry {
        Geometry::Line { from: c, to: d } => segments_cross_interior(a, b, c, d),
        Geometry::Arc { center, radius_mm, start_rad, sweep_rad } => segment_crosses_arc_interior(a, b, center, radius_mm, start_rad, sweep_rad),
        Geometry::Triangle { .. } => false,
    }
}

fn point_segment_distance(point: [f64; 2], from: [f64; 2], to: [f64; 2]) -> f64 {
    let dx = to[0] - from[0];
    let dy = to[1] - from[1];
    let length_squared = dx * dx + dy * dy;
    if length_squared == 0.0 {
        return libm::hypot(point[0] - from[0], point[1] - from[1]);
    }
    let t = (((point[0] - from[0]) * dx + (point[1] - from[1]) * dy) / length_squared).clamp(0.0, 1.0);
    libm::hypot(point[0] - (from[0] + t * dx), point[1] - (from[1] + t * dy))
}

fn point_mask_distance(point: [f64; 2], mask: &SheetClearance) -> f64 {
    let corners = mask.corners();
    (0..4).map(|i| point_segment_distance(point, corners[i], corners[(i + 1) % 4])).fold(f64::INFINITY, f64::min)
}

fn point_stroke_distance(point: [f64; 2], stroke: &Stroke<'_>) -> f64 {
    match stroke.geometry {
        Geometry::Line { from, to } => point_segment_distance(point, from, to),
        Geometry::Arc { center, radius_mm, start_rad, sweep_rad } => {
            if !radius_mm.is_finite() || radius_mm <= 0.0 || !sweep_rad.is_finite() || sweep_rad == 0.0 {
                return f64::INFINITY;
            }
            let offset = [point[0] - center[0], point[1] - center[1]];
            let distance = libm::hypot(offset[0], offset[1]);
            let angle = libm::atan2(offset[1], offset[0]);
            let from_start = ((angle - start_rad) * sweep_rad.signum()).rem_euclid(std::f64::consts::TAU);
            if from_start <= sweep_rad.abs() {
                (distance - radius_mm).abs()
            } else {
                let start = circular_point(center, start_rad, radius_mm);
                let end = circular_point(center, start_rad + sweep_rad, radius_mm);
                libm::hypot(point[0] - start[0], point[1] - start[1]).min(libm::hypot(point[0] - end[0], point[1] - end[1]))
            }
        }
        Geometry::Triangle { points: [a, b, c] } => {
            point_segment_distance(point, a, b).min(point_segment_distance(point, b, c)).min(point_segment_distance(point, c, a))
        }
    }
}

/// Free room around a candidate placement: distance from its text and strokes to reserved
/// view rects, occupied masks, contours, other annotation strokes, and the sheet frame.
/// Obstacle clearance is compared first so a side stays clear of other views and lines;
/// the sheet frame breaks a tie when both sides are unobstructed.
#[allow(clippy::too_many_arguments)]
fn placement_clearance_score(
    mask: &SheetClearance,
    strokes: &[Option<Stroke<'static>>; 2],
    frame: SheetRect,
    solid: &[Stroke<'_>],
    forbidden: &[SheetClearance],
    masks: &[SheetClearance],
    annotations: &[Stroke<'_>],
    own_strokes: &std::ops::Range<usize>,
) -> PlacementScore {
    let mut obstacles = f64::INFINITY;
    let mut frame_margin = f64::INFINITY;
    let mut consider = |point: [f64; 2]| {
        frame_margin =
            frame_margin.min((point[0] - frame.x).min(frame.x + frame.w - point[0]).min(point[1] - frame.y).min(frame.y + frame.h - point[1]));
        for rect in forbidden {
            obstacles = obstacles.min(point_mask_distance(point, rect));
        }
        for other in masks {
            obstacles = obstacles.min(point_mask_distance(point, other));
        }
        for stroke in solid {
            obstacles = obstacles.min(point_stroke_distance(point, stroke));
        }
        for (index, stroke) in annotations.iter().enumerate() {
            if !own_strokes.contains(&index) {
                obstacles = obstacles.min(point_stroke_distance(point, stroke));
            }
        }
    };
    for corner in mask.corners() {
        consider(corner);
    }
    for stroke in strokes.iter().flatten() {
        match stroke.geometry {
            Geometry::Line { from, to } => {
                for step in 0..=4 {
                    let t = step as f64 / 4.0;
                    consider([from[0] + (to[0] - from[0]) * t, from[1] + (to[1] - from[1]) * t]);
                }
            }
            Geometry::Arc { center, radius_mm, start_rad, sweep_rad } => {
                for step in 0..=2 {
                    let angle = start_rad + sweep_rad * (step as f64 / 2.0);
                    consider(circular_point(center, angle, radius_mm));
                }
            }
            Geometry::Triangle { points } => {
                for point in points {
                    consider(point);
                }
            }
        }
    }
    PlacementScore { obstacles, frame: frame_margin }
}

fn radial_shelf_step(style: DimensionStyle, text_style: &TextStyle) -> f64 {
    if style.spacing_mm.is_finite() && style.spacing_mm > 0.0 { style.spacing_mm } else { text_style.height_mm }
}

// GOST 2.307-2011, figures 32 and 33. The reading direction points right or straight up.
fn straight_number_needs_shelf([x, y]: [f64; 2], angle_deg: f64) -> bool {
    // Preserve the exact slope comparison at the standard 60° boundary.
    let slope = if angle_deg == 60.0 { libm::sqrt(3.0) } else { libm::tan(angle_deg.to_radians()) };
    y < 0.0 && -y >= x * slope
}

fn leader_run(rise: f64, angle_deg: f64) -> f64 {
    if angle_deg == 45.0 { rise } else { rise / libm::tan(angle_deg.to_radians()) }
}

fn offsets(limit: f64, step: f64) -> impl Iterator<Item = f64> {
    std::iter::once(0.0).chain((1..=(limit / step).ceil() as usize).flat_map(move |i| {
        let offset = (i as f64 * step).min(limit);
        [offset, -offset]
    }))
}

pub fn text_clearances(texts: &[PlacedText], face: &FontFace) -> Vec<SheetClearance> {
    texts.iter().filter_map(|text| SheetClearance::for_text(text, face, text_gap_mm(text.style.height_mm))).collect()
}

fn segments_cross_interior(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    let cross = |u: [f64; 2], v: [f64; 2], w: [f64; 2]| (v[0] - u[0]) * (w[1] - u[1]) - (v[1] - u[1]) * (w[0] - u[0]);
    cross(a, b, c) * cross(a, b, d) < 0.0 && cross(c, d, a) * cross(c, d, b) < 0.0
}

fn segment_crosses_arc_interior(a: [f64; 2], b: [f64; 2], center: [f64; 2], radius: f64, start: f64, sweep: f64) -> bool {
    use std::f64::consts::TAU;
    if !radius.is_finite() || radius <= 0.0 || !sweep.is_finite() || sweep == 0.0 {
        return false;
    }
    let d = [b[0] - a[0], b[1] - a[1]];
    let f = [a[0] - center[0], a[1] - center[1]];
    let aa = d[0] * d[0] + d[1] * d[1];
    if aa == 0.0 {
        return false;
    }
    let bb = 2.0 * (f[0] * d[0] + f[1] * d[1]);
    let cc = f[0] * f[0] + f[1] * f[1] - radius * radius;
    let disc = bb * bb - 4.0 * aa * cc;
    if disc < 0.0 {
        return false;
    }
    let sq = libm::sqrt(disc);
    let roots = if sq == 0.0 { 1 } else { 2 };
    let direction = sweep.signum();
    let magnitude = sweep.abs();
    for root in 0..roots {
        let t = (-bb + if root == 0 { -sq } else { sq }) / (2.0 * aa);
        if t <= 0.0 || t >= 1.0 {
            continue;
        }
        let point = [a[0] + d[0] * t, a[1] + d[1] * t];
        let angle = libm::atan2(point[1] - center[1], point[0] - center[0]);
        let mut offset = ((angle - start) * direction).rem_euclid(TAU);
        if offset >= TAU {
            offset = 0.0;
        }
        if magnitude >= TAU || (offset > 0.0 && offset < magnitude) {
            return true;
        }
    }
    false
}

/// True when two strokes cross in their interiors or overlap collinearly.
pub fn strokes_conflict(a: &Stroke<'_>, b: &Stroke<'_>) -> bool {
    geometry_conflict(a.geometry, b.geometry)
}

fn geometry_conflict(a: Geometry, b: Geometry) -> bool {
    match (a, b) {
        (Geometry::Line { from: a0, to: a1 }, Geometry::Line { from: b0, to: b1 }) => {
            segments_cross_interior(a0, a1, b0, b1) || segments_overlap_collinear(a0, a1, b0, b1)
        }
        (Geometry::Line { from, to }, Geometry::Arc { center, radius_mm, start_rad, sweep_rad })
        | (Geometry::Arc { center, radius_mm, start_rad, sweep_rad }, Geometry::Line { from, to }) => {
            segment_crosses_arc_interior(from, to, center, radius_mm, start_rad, sweep_rad)
        }
        (
            Geometry::Arc { center: c1, radius_mm: r1, start_rad: s1, sweep_rad: w1 },
            Geometry::Arc { center: c2, radius_mm: r2, start_rad: s2, sweep_rad: w2 },
        ) => arcs_conflict((c1, r1, s1, w1), (c2, r2, s2, w2)),
        (Geometry::Triangle { points: [a, b, c] }, other) => {
            [(a, b), (b, c), (c, a)].into_iter().any(|(from, to)| geometry_conflict(Geometry::Line { from, to }, other))
        }
        (other, Geometry::Triangle { points: [a, b, c] }) => {
            [(a, b), (b, c), (c, a)].into_iter().any(|(from, to)| geometry_conflict(other, Geometry::Line { from, to }))
        }
    }
}

fn segments_overlap_collinear(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    if a == b || c == d {
        return false;
    }
    let cross = |u: [f64; 2], v: [f64; 2], w: [f64; 2]| (v[0] - u[0]) * (w[1] - u[1]) - (v[1] - u[1]) * (w[0] - u[0]);
    if cross(a, b, c) != 0.0 || cross(a, b, d) != 0.0 {
        return false;
    }
    let axis = usize::from((b[0] - a[0]).abs() < (b[1] - a[1]).abs());
    let first = (a[axis].min(b[axis]), a[axis].max(b[axis]));
    let second = (c[axis].min(d[axis]), c[axis].max(d[axis]));
    first.0.max(second.0) < first.1.min(second.1)
}

fn angle_in_arc_interior(angle: f64, start: f64, sweep: f64) -> bool {
    use std::f64::consts::TAU;
    let magnitude = sweep.abs();
    if magnitude >= TAU {
        return true;
    }
    let offset = ((angle - start) * sweep.signum()).rem_euclid(TAU);
    offset > 0.0 && offset < magnitude
}

fn arc_angle_segments(start: f64, sweep: f64) -> ([[f64; 2]; 2], usize) {
    use std::f64::consts::TAU;
    let magnitude = sweep.abs();
    let start = start.rem_euclid(TAU);
    if magnitude >= TAU {
        return ([[0.0, TAU], [0.0, 0.0]], 1);
    }
    if sweep >= 0.0 {
        let end = start + magnitude;
        if end <= TAU { ([[start, end], [0.0, 0.0]], 1) } else { ([[start, TAU], [0.0, end - TAU]], 2) }
    } else {
        let end = start - magnitude;
        if end >= 0.0 { ([[end, start], [0.0, 0.0]], 1) } else { ([[0.0, start], [TAU + end, TAU]], 2) }
    }
}

fn arcs_conflict(a: ([f64; 2], f64, f64, f64), b: ([f64; 2], f64, f64, f64)) -> bool {
    let (c1, r1, s1, w1) = a;
    let (c2, r2, s2, w2) = b;
    if !r1.is_finite() || r1 <= 0.0 || !w1.is_finite() || w1 == 0.0 {
        return false;
    }
    if !r2.is_finite() || r2 <= 0.0 || !w2.is_finite() || w2 == 0.0 {
        return false;
    }
    let dx = c2[0] - c1[0];
    let dy = c2[1] - c1[1];
    let distance_sq = dx * dx + dy * dy;
    if distance_sq == 0.0 {
        if r1 != r2 {
            return false;
        }
        let (first, count_first) = arc_angle_segments(s1, w1);
        let (second, count_second) = arc_angle_segments(s2, w2);
        return first[..count_first].iter().any(|a| second[..count_second].iter().any(|b| a[0].max(b[0]) < a[1].min(b[1])));
    }
    let distance = libm::sqrt(distance_sq);
    if distance > r1 + r2 || distance < (r1 - r2).abs() {
        return false;
    }
    let along = (r1 * r1 - r2 * r2 + distance_sq) / (2.0 * distance);
    let height_sq = r1 * r1 - along * along;
    if height_sq <= 0.0 {
        return false;
    }
    let height = libm::sqrt(height_sq);
    let ux = dx / distance;
    let uy = dy / distance;
    let middle = [c1[0] + ux * along, c1[1] + uy * along];
    let offset = [-uy * height, ux * height];
    [1.0, -1.0].into_iter().any(|sign| {
        let point = [middle[0] + offset[0] * sign, middle[1] + offset[1] * sign];
        angle_in_arc_interior(libm::atan2(point[1] - c1[1], point[0] - c1[0]), s1, w1)
            && angle_in_arc_interior(libm::atan2(point[1] - c2[1], point[0] - c2[0]), s2, w2)
    })
}

fn segment_intersects_rect(from: [f64; 2], to: [f64; 2], rect: SheetRect) -> bool {
    let mut t0 = 0.0_f64;
    let mut t1 = 1.0_f64;
    let d = [to[0] - from[0], to[1] - from[1]];
    let bounds = [[rect.x, rect.x + rect.w], [rect.y, rect.y + rect.h]];
    for i in 0..2 {
        let [lo, hi] = bounds[i];
        if d[i] == 0.0 {
            if from[i] < lo || from[i] > hi {
                return false;
            }
        } else {
            let inv = 1.0 / d[i];
            let (mut s0, mut s1) = ((lo - from[i]) * inv, (hi - from[i]) * inv);
            if s0 > s1 {
                std::mem::swap(&mut s0, &mut s1);
            }
            t0 = t0.max(s0);
            t1 = t1.min(s1);
            if t0 > t1 {
                return false;
            }
        }
    }
    true
}

fn point_in_triangle(p: [f64; 2], [a, b, c]: [[f64; 2]; 3]) -> bool {
    let cross = |u: [f64; 2], v: [f64; 2], w: [f64; 2]| (v[0] - u[0]) * (w[1] - u[1]) - (v[1] - u[1]) * (w[0] - u[0]);
    let d1 = cross(a, b, p);
    let d2 = cross(b, c, p);
    let d3 = cross(c, a, p);
    !(d1 < 0.0 || d2 < 0.0 || d3 < 0.0) || !(d1 > 0.0 || d2 > 0.0 || d3 > 0.0)
}

pub fn stroke_inside_rect(stroke: Stroke<'_>, rect: SheetRect) -> bool {
    let point_inside = |p: [f64; 2]| p[0] >= rect.x && p[0] <= rect.x + rect.w && p[1] >= rect.y && p[1] <= rect.y + rect.h;
    match stroke.geometry {
        Geometry::Line { from, to } => point_inside(from) && point_inside(to),
        Geometry::Triangle { points } => points.into_iter().all(point_inside),
        Geometry::Arc { center, radius_mm, start_rad, sweep_rad } => {
            use std::f64::consts::{FRAC_PI_2, PI, TAU};
            if !point_inside(circular_point(center, start_rad, radius_mm)) || !point_inside(circular_point(center, start_rad + sweep_rad, radius_mm))
            {
                return false;
            }
            if sweep_rad == 0.0 {
                return true;
            }
            for cardinal in [0.0, FRAC_PI_2, PI, 3.0 * FRAC_PI_2] {
                let frac = ((cardinal - start_rad) * sweep_rad.signum()).rem_euclid(TAU) / sweep_rad.abs();
                if frac > 0.0 && frac < 1.0 && !point_inside(circular_point(center, cardinal, radius_mm)) {
                    return false;
                }
            }
            true
        }
    }
}

pub fn stroke_intersects_rect(stroke: Stroke<'_>, rect: SheetRect) -> bool {
    match stroke.geometry {
        Geometry::Line { from, to } => segment_intersects_rect(from, to, rect),
        Geometry::Triangle { points } => {
            let [a, b, c] = points;
            [(a, b), (b, c), (c, a)].into_iter().any(|(u, v)| segment_intersects_rect(u, v, rect))
                || [[rect.x, rect.y], [rect.x + rect.w, rect.y], [rect.x + rect.w, rect.y + rect.h], [rect.x, rect.y + rect.h]]
                    .into_iter()
                    .any(|corner| point_in_triangle(corner, points))
        }
        Geometry::Arc { center, radius_mm, start_rad, sweep_rad } => {
            let steps = 16usize;
            let mut prev = circular_point(center, start_rad, radius_mm);
            for i in 1..=steps {
                let next = circular_point(center, start_rad + sweep_rad * (i as f64 / steps as f64), radius_mm);
                if segment_intersects_rect(prev, next, rect) {
                    return true;
                }
                prev = next;
            }
            false
        }
    }
}

fn extension_segment(strokes: &mut Vec<Stroke<'static>>, from: [f64; 2], to: [f64; 2], width_mm: f64) {
    strokes.push(Stroke { element: DrawingElement::ExtensionLine, ..line_stroke(from, to, width_mm) });
}

fn line_segment(strokes: &mut Vec<Stroke<'static>>, from: [f64; 2], to: [f64; 2], width_mm: f64) {
    strokes.push(line_stroke(from, to, width_mm));
}

pub(crate) fn line_stroke(from: [f64; 2], to: [f64; 2], width_mm: f64) -> Stroke<'static> {
    Stroke {
        element: DrawingElement::DimensionLine,
        geometry: Geometry::Line { from, to },
        width_mm,
        dash_mm: &[],
        dash_phase_mm: 0.0,
        round_caps: false,
    }
}

/// A rectangular clearance in local coordinates.
#[derive(Clone, Copy)]
pub struct SheetClearance {
    anchor: [f64; 2],
    sin: f64,
    cos: f64,
    bounds: [[f64; 2]; 2],
}

impl SheetClearance {
    fn from_rect(rect: SheetRect) -> Self {
        Self { anchor: [rect.x, rect.y], sin: 0.0, cos: 1.0, bounds: [[0.0, 0.0], [rect.w, rect.h]] }
    }

    fn for_text(label: &PlacedText, face: &FontFace, gap: f64) -> Option<Self> {
        let padding = gap / 2.0;
        Self::for_text_padded(label, face, padding, padding)
    }

    fn for_text_padded(label: &PlacedText, face: &FontFace, pad_x: f64, pad_y: f64) -> Option<Self> {
        let [min, max] = face.ink_bounds_mm(&label.text, &label.style)?;
        let (sin, cos) = libm::sincos(label.style.angle_deg.to_radians());
        Some(Self { anchor: label.anchor, sin, cos, bounds: [[min[0] - pad_x, min[1] - pad_y], [max[0] + pad_x, max[1] + pad_y]] })
    }

    fn local(&self, [x, y]: [f64; 2]) -> [f64; 2] {
        let [x, y] = [x - self.anchor[0], y - self.anchor[1]];
        [x * self.cos + y * self.sin, y * self.cos - x * self.sin]
    }

    fn corners(&self) -> [[f64; 2]; 4] {
        let [[left, bottom], [right, top]] = self.bounds;
        [[left, bottom], [right, bottom], [right, top], [left, top]]
            .map(|[x, y]| [self.anchor[0] + x * self.cos - y * self.sin, self.anchor[1] + x * self.sin + y * self.cos])
    }

    fn inside(&self, frame: SheetRect) -> bool {
        self.corners().into_iter().all(|[x, y]| x >= frame.x && x <= frame.x + frame.w && y >= frame.y && y <= frame.y + frame.h)
    }

    /// Axis-aligned bounding rectangle of this clearance in sheet coordinates.
    pub fn bounds_rect(&self) -> SheetRect {
        let corners = self.corners();
        let min_x = corners.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min);
        let max_x = corners.iter().map(|p| p[0]).fold(f64::NEG_INFINITY, f64::max);
        let min_y = corners.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min);
        let max_y = corners.iter().map(|p| p[1]).fold(f64::NEG_INFINITY, f64::max);
        SheetRect { x: min_x, y: min_y, w: max_x - min_x, h: max_y - min_y }
    }

    /// True when a drawing stroke crosses the reserved text clearance.
    pub fn crosses_stroke(&self, stroke: &Stroke<'_>) -> bool {
        self.crosses(stroke, &mut Vec::new())
    }

    fn separated(&self, points: &[[f64; 2]]) -> bool {
        let [[left, bottom], [right, top]] = self.bounds;
        let points = points.iter().map(|&p| self.local(p));
        let (mut min, mut max) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for p in points {
            for axis in 0..2 {
                min[axis] = min[axis].min(p[axis]);
                max[axis] = max[axis].max(p[axis]);
            }
        }
        max[0] < left || min[0] > right || max[1] < bottom || min[1] > top
    }

    fn overlaps(&self, other: &Self) -> bool {
        !self.separated(&other.corners()) && !other.separated(&self.corners())
    }

    fn crosses(&self, stroke: &Stroke<'_>, spans: &mut Vec<[f64; 2]>) -> bool {
        if let Geometry::Triangle { points } = stroke.geometry {
            // Conservatively reserve the arrow's projection onto the two mask axes.
            return !self.separated(&points);
        }
        spans.clear();
        self.hidden_spans(stroke.geometry, stroke.width_mm, spans);
        !spans.is_empty()
    }

    fn hidden_spans(&self, geometry: Geometry, width: f64, spans: &mut Vec<[f64; 2]>) {
        let [min, max] = self.bounds;
        let min = min.map(|x| x - width / 2.0);
        let max = max.map(|x| x + width / 2.0);
        match geometry {
            Geometry::Line { from, to } => {
                let a = self.local(from);
                let b = self.local(to);
                let (mut lo, mut hi) = (0.0_f64, 1.0_f64);
                for axis in 0..2 {
                    let d = b[axis] - a[axis];
                    if d == 0.0 {
                        if a[axis] < min[axis] || a[axis] > max[axis] {
                            return;
                        }
                    } else {
                        let u = (min[axis] - a[axis]) / d;
                        let v = (max[axis] - a[axis]) / d;
                        lo = lo.max(u.min(v));
                        hi = hi.min(u.max(v));
                    }
                }
                if lo < hi {
                    spans.push([lo, hi]);
                }
            }
            Geometry::Arc { center, radius_mm, start_rad, sweep_rad } => {
                use std::f64::consts::{FRAC_PI_2, TAU};
                let center = self.local(center);
                if (0..2).any(|axis| center[axis] + radius_mm < min[axis] || center[axis] - radius_mm > max[axis]) {
                    return;
                }
                let start = start_rad - libm::atan2(self.sin, self.cos);
                let mut breaks = [0.0_f64; 10];
                breaks[1] = 1.0;
                let mut count = 2;
                for axis in 0..2 {
                    for edge in [min[axis], max[axis]] {
                        let v = (edge - center[axis]) / radius_mm;
                        if v.abs() <= 1.0 {
                            let angle = libm::acos(v);
                            for root in [-angle, angle] {
                                let crossing = root + (axis as f64) * FRAC_PI_2;
                                let fraction = ((crossing - start) * sweep_rad.signum()).rem_euclid(TAU) / sweep_rad.abs();
                                if 0.0 < fraction && fraction < 1.0 {
                                    breaks[count] = fraction;
                                    count += 1;
                                }
                            }
                        }
                    }
                }
                let breaks = &mut breaks[..count];
                breaks.sort_unstable_by(f64::total_cmp);
                for pair in breaks.windows(2) {
                    let [a, b] = [pair[0], pair[1]];
                    let angle = start + (a + b) / 2.0 * sweep_rad;
                    let (sin, cos) = libm::sincos(angle);
                    let point = [center[0] + radius_mm * cos, center[1] + radius_mm * sin];
                    if a < b && (0..2).all(|axis| min[axis] <= point[axis] && point[axis] <= max[axis]) {
                        spans.push([a, b]);
                    }
                }
            }
            Geometry::Triangle { .. } => {}
        }
    }
}

/// Clearance reserved for an arrow near an obstructing contour or extension line.
#[derive(Clone, Copy)]
pub struct ArrowClearance {
    tip: [f64; 2],
    points: [[f64; 2]; 3],
}

impl ArrowClearance {
    fn inside(&self, point: [f64; 2]) -> bool {
        let cross = |a: [f64; 2], b: [f64; 2], p: [f64; 2]| (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
        let area = cross(self.points[0], self.points[1], self.points[2]);
        if area == 0.0 {
            return false;
        }
        let sign = area.signum();
        (0..3).all(|i| sign * cross(self.points[i], self.points[(i + 1) % 3], point) >= 0.0)
    }

    fn hidden_spans(&self, geometry: Geometry, spans: &mut Vec<[f64; 2]>) {
        let cross = |a: [f64; 2], b: [f64; 2], p: [f64; 2]| (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
        let area = cross(self.points[0], self.points[1], self.points[2]);
        if area == 0.0 {
            return;
        }
        let sign = area.signum();
        match geometry {
            Geometry::Line { from, to } => {
                let (mut lo, mut hi) = (0.0_f64, 1.0_f64);
                for i in 0..3 {
                    let a = self.points[i];
                    let b = self.points[(i + 1) % 3];
                    let f0 = sign * cross(a, b, from);
                    let f1 = sign * cross(a, b, to);
                    if f0 < 0.0 && f1 < 0.0 {
                        return;
                    }
                    if f0 < 0.0 || f1 < 0.0 {
                        let t = f0 / (f0 - f1);
                        if f0 < 0.0 {
                            lo = lo.max(t);
                        } else {
                            hi = hi.min(t);
                        }
                    }
                }
                if lo < hi {
                    spans.push([lo, hi]);
                }
            }
            Geometry::Arc { center, radius_mm, start_rad, sweep_rad } => {
                use std::f64::consts::TAU;
                if !radius_mm.is_finite() || radius_mm <= 0.0 || sweep_rad == 0.0 {
                    return;
                }
                let mut breaks = vec![0.0_f64, 1.0_f64];
                for i in 0..3 {
                    let a = self.points[i];
                    let b = self.points[(i + 1) % 3];
                    let d = [b[0] - a[0], b[1] - a[1]];
                    let len2 = d[0] * d[0] + d[1] * d[1];
                    if len2 == 0.0 {
                        continue;
                    }
                    let rel = [center[0] - a[0], center[1] - a[1]];
                    let t = (rel[0] * d[0] + rel[1] * d[1]) / len2;
                    let foot = [a[0] + d[0] * t, a[1] + d[1] * t];
                    let dist = libm::hypot(center[0] - foot[0], center[1] - foot[1]);
                    if dist > radius_mm {
                        continue;
                    }
                    let along = libm::sqrt((radius_mm - dist) * (radius_mm + dist));
                    let len = libm::sqrt(len2);
                    for side in [-1.0, 1.0] {
                        let point = [foot[0] + side * d[0] / len * along, foot[1] + side * d[1] / len * along];
                        let angle = libm::atan2(point[1] - center[1], point[0] - center[0]);
                        let fraction = ((angle - start_rad) * sweep_rad.signum()).rem_euclid(TAU) / sweep_rad.abs();
                        if 0.0 < fraction && fraction < 1.0 {
                            breaks.push(fraction);
                        }
                    }
                }
                breaks.sort_unstable_by(f64::total_cmp);
                for pair in breaks.windows(2) {
                    let [a, b] = [pair[0], pair[1]];
                    if a >= b {
                        continue;
                    }
                    let angle = start_rad + (a + b) / 2.0 * sweep_rad;
                    let point = [center[0] + radius_mm * libm::cos(angle), center[1] + radius_mm * libm::sin(angle)];
                    if self.inside(point) {
                        spans.push([a, b]);
                    }
                }
            }
            Geometry::Triangle { .. } => {}
        }
    }
}

pub fn break_around_arrows<'a>(stroke: Stroke<'a>, arrows: &[ArrowClearance], hidden: &mut Vec<[f64; 2]>, emit: impl FnMut(Stroke<'a>)) {
    hidden.clear();
    for &arrow in arrows {
        let start = hidden.len();
        arrow.hidden_spans(stroke.geometry, hidden);
        if hidden.len() == start {
            continue;
        }
        // Preserve ink at the tip: this is the line the arrow rests on.
        let end = hidden.len();
        let tip = SheetClearance { anchor: arrow.tip, sin: 0.0, cos: 1.0, bounds: [[0.0; 2]; 2] };
        tip.hidden_spans(stroke.geometry, stroke.width_mm, hidden);
        hidden.truncate(if hidden.len() == end { end } else { start });
    }
    emit_fragments(stroke, hidden, emit);
}

/// Emits the visible fragments of a centre line and keeps the dash phase through its gaps.
pub fn break_centerline<'a>(stroke: Stroke<'a>, labels: &[SheetClearance], hidden: &mut Vec<[f64; 2]>, emit: impl FnMut(Stroke<'a>)) {
    hidden.clear();
    for label in labels {
        label.hidden_spans(stroke.geometry, stroke.width_mm, hidden);
    }
    emit_fragments(stroke, hidden, emit);
}

fn emit_fragments<'a>(stroke: Stroke<'a>, hidden: &mut [[f64; 2]], mut emit: impl FnMut(Stroke<'a>)) {
    if hidden.is_empty() {
        emit(stroke);
        return;
    }
    hidden.sort_unstable_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    let length = match stroke.geometry {
        Geometry::Line { from, to } => libm::hypot(to[0] - from[0], to[1] - from[1]),
        Geometry::Arc { radius_mm, sweep_rad, .. } => radius_mm * sweep_rad.abs(),
        Geometry::Triangle { .. } => return,
    };
    let pattern_length = stroke.dash_mm.iter().sum::<f64>() * if stroke.dash_mm.len().is_multiple_of(2) { 1.0 } else { 2.0 };
    let mut fragment = |first: f64, last: f64| {
        if first >= last {
            return;
        }
        let geometry = match stroke.geometry {
            Geometry::Line { from, to } => {
                let at = |t| if t == 1.0 { to } else { [from[0] + t * (to[0] - from[0]), from[1] + t * (to[1] - from[1])] };
                Geometry::Line { from: at(first), to: at(last) }
            }
            Geometry::Arc { center, radius_mm, start_rad, sweep_rad } => {
                Geometry::Arc { center, radius_mm, start_rad: start_rad + first * sweep_rad, sweep_rad: (last - first) * sweep_rad }
            }
            Geometry::Triangle { .. } => return,
        };
        let dash_phase_mm = if pattern_length > 0.0 { (stroke.dash_phase_mm + first * length).rem_euclid(pattern_length) } else { 0.0 };
        emit(Stroke { geometry, dash_phase_mm, ..stroke });
    };
    let mut cursor = 0.0_f64;
    for &[lo, hi] in hidden.iter() {
        fragment(cursor, lo);
        cursor = cursor.max(hi);
    }
    fragment(cursor, 1.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::font::FontStore;

    fn layout(dimension: LinearDimension) -> (Vec<Stroke<'static>>, PlacedText) {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let text_style = TextStyle { bold: DimensionStyle::default().bold, ..TextStyle::gost_regular(3.5) };
        let mut strokes = Vec::new();
        let face = fonts.resolve_style(&text_style).unwrap();
        let DimensionLayout { number, .. } =
            dimension.line().unwrap().layout([DimensionEnd::Arrow; 2], DimensionStyle::default(), 0.35, &text_style, face, &mut strokes);
        let frame = SheetRect { x: -200.0, y: -200.0, w: 400.0, h: 400.0 };
        let label = number.place(face, 0.35, frame, &[], &[], 0..usize::MAX, &mut strokes, &mut Vec::new()).unwrap();
        (strokes, label)
    }

    #[test]
    fn hole_group_diameter_axis_follows_leader_and_shelf_is_horizontal() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let style = DimensionStyle::default();
        let text_style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&text_style).unwrap();
        let cross = |a: [f64; 2], b: [f64; 2]| a[0] * b[1] - a[1] * b[0];
        let check = |hole: DiameterLine, count: u32, text: &str, placement: [f64; 2], outside: bool| {
            let mut strokes = Vec::new();
            let layout = hole.layout_holes(count, style, 0.35, &text_style, face, &mut strokes);
            assert_eq!(layout.number.label.text, text);
            assert_eq!(layout.arrows.len(), 2);
            let length = libm::hypot(placement[0], placement[1]);
            let along = [placement[0] / length, placement[1] / length];
            let mut bases = Vec::new();
            let mut tips = Vec::new();
            for arrow in &layout.arrows {
                let tip = arrow.points[0];
                let base = [f64::midpoint(arrow.points[1][0], arrow.points[2][0]), f64::midpoint(arrow.points[1][1], arrow.points[2][1])];
                assert!(cross(tip, along).abs() < 1e-9);
                assert!(cross(base, along).abs() < 1e-9);
                tips.push((tip[0] * along[0] + tip[1] * along[1], tip));
                bases.push((base[0] * along[0] + base[1] * along[1], base));
            }
            tips.sort_by(|a, b| a.0.total_cmp(&b.0));
            bases.sort_by(|a, b| a.0.total_cmp(&b.0));
            assert!(tips[0].0 < 0.0 && tips[1].0 > 0.0);
            let far_base = bases[0].1;
            let near_base = bases[1].1;
            let near_tip = tips[1].1;
            let Geometry::Line { from: knee, to: shelf_end } = strokes.last().unwrap().geometry else { panic!("expected shelf") };
            assert_eq!(knee, placement);
            assert_eq!(shelf_end[1], knee[1]);
            assert!(shelf_end[0] > knee[0]);
            let leg_start = if outside { near_base } else { near_tip };
            assert!(strokes.iter().any(|stroke| matches!(stroke.geometry, Geometry::Line { from, to }
                if (from == leg_start && to == knee) || (from == knee && to == leg_start))));
            if outside {
                let tail = outside_tail_end(far_base, [-along[0], -along[1]], style);
                assert!(strokes.iter().any(|stroke| matches!(stroke.geometry, Geometry::Line { from, to }
                    if (from == far_base && to == tail) || (from == tail && to == far_base))));
            }
        };
        let large = DiameterLine::Inside {
            center: [0.0; 2],
            radius_mm: 8.0,
            direction: [1.0, 0.0],
            placement: [20.0, 10.0],
            nominal_mm: 8.0,
            reference: false,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        check(large, 5, "5 отв. ⌀8", [20.0, 10.0], false);
        let small = DiameterLine::Inside {
            center: [0.0; 2],
            radius_mm: 2.0,
            direction: [-1.0, 0.0],
            placement: [20.0, -10.0],
            nominal_mm: 4.0,
            reference: false,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        check(small, 6, "6 отв. ⌀4", [20.0, -10.0], true);
    }

    #[test]
    fn below_note_text_is_centered_under_the_primary_dimension_text() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let text_style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&text_style).unwrap();
        let dimension = LinearDimension {
            anchors: [[0.0, 0.0], [40.0, 0.0]],
            direction: LinearDirection::Horizontal,
            placement: [20.0, 10.0],
            nominal_mm: 40.0,
            mark: LinearMark::Plain,
            reference: false,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let (_, label) = layout(dimension);
        let leaders = LeaderStyle::default();
        let below = below_note_texts(&label, Some("Примечание"), face, leaders);
        assert_eq!(below.len(), 1);
        let note = &below[0];
        assert_eq!(note.text, "Примечание");
        assert_eq!(note.style.angle_deg, label.style.angle_deg);
        let label_center = [label.anchor[0] + label.width_mm * 0.5, label.anchor[1]];
        let note_center = [note.anchor[0] + note.width_mm * 0.5, note.anchor[1]];
        assert!((note_center[0] - label_center[0]).abs() < 1e-9, "below note is centred under the number");
        let expected_drop = label.style.height_mm + leaders.below_text_gap(label.style.height_mm);
        assert!((label_center[1] - note_center[1] - expected_drop).abs() < 1e-9, "below note sits under the text by the below gap");
        let multiline = below_note_texts(&label, Some("Первая\nВторая"), face, leaders);
        assert_eq!(multiline.iter().map(|text| text.text.as_str()).collect::<Vec<_>>(), ["Первая", "Вторая"]);
        assert!(multiline[1].anchor[1] < multiline[0].anchor[1]);
    }

    #[test]
    fn reference_sizes_carry_an_asterisk_after_the_number() {
        let dimension = LinearDimension {
            anchors: [[0.0, 0.0], [40.0, 0.0]],
            direction: LinearDirection::Horizontal,
            placement: [0.0, 10.0],
            nominal_mm: 40.0,
            mark: LinearMark::Plain,
            reference: true,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let (_, label) = layout(dimension);
        assert_eq!(label.text, "40*");

        let ordinate = LinearDimension {
            anchors: [[0.0, 0.0], [40.0, 0.0]],
            direction: LinearDirection::Horizontal,
            placement: [0.0, 10.0],
            nominal_mm: 40.0,
            mark: LinearMark::Ordinate,
            reference: true,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let text = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&text).unwrap();
        assert_eq!(ordinate.line().unwrap().ordinate_number(1, 40.0, DimensionStyle::default(), &text, face).label.text, "40*");

        let angular = AngularLine {
            center: [0.0; 2],
            radius_mm: 40.0,
            start_rad: 0.0,
            sweep_rad: std::f64::consts::FRAC_PI_4,
            extensions_from: [0.0; 2],
            from_zero: false,
            reference: true,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let DimensionLayout { number, .. } = angular.layout(DimensionStyle::default(), 0.35, &text, face, &mut strokes);
        let frame = SheetRect { x: -200.0, y: -200.0, w: 400.0, h: 400.0 };
        let label = number.place(face, 0.35, frame, &[], &[], 0..usize::MAX, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(label.text, "45°*");
    }

    #[test]
    fn radius_shelves_follow_the_shaded_sector_of_straight_dimensions() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&style).unwrap();
        let frame = SheetRect { x: -100.0, y: -100.0, w: 200.0, h: 200.0 };
        assert!(straight_number_needs_shelf([1.0, -libm::sqrt(3.0)], 60.0));

        for (angle, shelf_rise) in [(-56.0_f64, None), (-65.0, Some(1.0)), (-72.0, Some(1.0)), (-89.0, Some(-1.0)), (70.0, None), (90.0, None)] {
            let (sin, cos) = libm::sincos(angle.to_radians());
            for line_style in [RadiusStyle::Short, RadiusStyle::Center, RadiusStyle::Jogged] {
                let line = RadiusLine {
                    center: [0.0; 2],
                    radius_mm: 50.0,
                    direction: [cos, sin],
                    placement: [15.0 * cos - sin, 15.0 * sin + cos],
                    nominal_mm: 50.0,
                    line_style,
                    corner: None,
                    sphere: SpherePrefix::None,
                    role: Default::default(),
                    qualifier: Default::default(),
                    reference: false,
                    tolerance: None,
                };
                let mut strokes = Vec::new();
                let layout = line.layout(DimensionStyle::default(), 0.25, &style, face, &mut strokes);
                let radial_end = strokes
                    .iter()
                    .rev()
                    .find_map(|stroke| match stroke.geometry {
                        Geometry::Line { to, .. } => Some(to),
                        _ => None,
                    })
                    .unwrap();
                let before = strokes.len();
                let label = layout.number.place(face, 0.25, frame, &[], &[], 0..usize::MAX, &mut strokes, &mut Vec::new()).unwrap();
                assert_eq!(label.style.angle_deg == 0.0, shelf_rise.is_some(), "{angle}, {line_style:?}");
                if let Some(shelf_rise) = shelf_rise {
                    if line_style == RadiusStyle::Jogged {
                        let [leader, shelf] = &strokes[before..] else { panic!("expected a leader and a shelf") };
                        let Geometry::Line { from, to: knee } = leader.geometry else { panic!("expected a straight leader") };
                        let Geometry::Line { from: shelf_start, to } = shelf.geometry else { panic!("expected a straight shelf") };
                        assert_eq!(knee, shelf_start);
                        assert_eq!(shelf_start[1], to[1]);
                        assert_eq!((knee[1] - from[1]).signum(), shelf_rise, "{angle}, {line_style:?}");
                        let [dx, dy] = std::array::from_fn(|i| (knee[i] - from[i]).abs());
                        assert!(dy >= style.height_mm - 1e-12 && (dx - dy).abs() < 1e-12, "{angle}, {line_style:?}");
                    } else {
                        let [shelf] = &strokes[before..] else { panic!("expected only a shelf") };
                        let Geometry::Line { from: shelf_start, to } = shelf.geometry else { panic!("expected a straight shelf") };
                        assert_eq!(shelf_start, radial_end, "{angle}, {line_style:?}");
                        assert_eq!(shelf_start[1], to[1], "{angle}, {line_style:?}");
                        assert_ne!(to[0], shelf_start[0], "{angle}, {line_style:?}");
                    }
                } else {
                    assert!((label.style.angle_deg - angle).abs() < 1e-12);
                }
            }
        }
    }

    #[test]
    fn a_tight_radius_number_stays_on_the_radial_line_when_it_fits() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&style).unwrap();
        let frame = SheetRect { x: -100.0, y: -100.0, w: 200.0, h: 200.0 };
        let (sin, cos) = libm::sincos(38.41_f64.to_radians());
        // Radius 22 mm on paper with the label 18.73 mm wide: it fits along the line only
        // with less than the usual side gap, and must not fall back onto a shelf.
        let line = RadiusLine {
            center: [0.0; 2],
            radius_mm: 22.06,
            direction: [cos, sin],
            placement: [-(10.0 * cos), -(10.0 * sin)],
            nominal_mm: 44.13,
            line_style: RadiusStyle::Short,
            corner: None,
            sphere: SpherePrefix::None,
            role: Default::default(),
            qualifier: Default::default(),
            reference: false,
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let layout = line.layout_with_note(Some("**"), DimensionStyle::default(), 0.25, &style, face, &mut strokes);
        let own_end = strokes.len();
        let label = layout.number.place(face, 0.25, frame, &[], &[], 0..own_end, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(label.text, "R44,13**");
        assert!((label.style.angle_deg - 38.41).abs() < 1e-6, "expected the number on the radial line, got {}", label.style.angle_deg);
        assert_eq!(strokes.len(), own_end, "expected no shelf for a number that fits on the line");
    }

    #[test]
    fn a_jogged_radius_marks_the_apparent_center_with_a_right_angle() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&style).unwrap();
        let line = RadiusLine {
            center: [0.0; 2],
            radius_mm: 70.0,
            direction: [1.0, 0.0],
            placement: [30.0, 8.0],
            nominal_mm: 70.0,
            line_style: RadiusStyle::Jogged,
            corner: None,
            sphere: SpherePrefix::None,
            role: Default::default(),
            qualifier: Default::default(),
            reference: false,
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let layout = line.layout(DimensionStyle::default(), 0.25, &style, face, &mut strokes);
        let Geometry::Line { from: before, to: after } = strokes[0].geometry else { panic!("expected the jog") };
        let Geometry::Line { from: knee, to: apparent } = strokes[1].geometry else { panic!("expected the tail") };
        assert_eq!(before[0], after[0]);
        assert_eq!(after, knee);
        assert_eq!(knee[1], apparent[1]);
        assert_ne!(apparent, line.center);
        assert_eq!(layout.arrows.len(), 1);
        let frame = SheetRect { x: -100.0, y: -100.0, w: 200.0, h: 200.0 };
        let label = layout.number.place(face, 0.25, frame, &[], &[], 0..usize::MAX, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(label.text, "R70");
    }

    #[test]
    fn arc_length_uses_parallel_extensions_or_identifies_a_concentric_arc() {
        use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, PI};

        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&style).unwrap();
        let mut line = ArcLengthLine {
            center: [0.0; 2],
            radius_mm: 30.0,
            source_radius_mm: 20.0,
            start_rad: FRAC_PI_4,
            sweep_rad: FRAC_PI_2,
            nominal_mm: 20.0 * FRAC_PI_2,
            concentric: true,
            role: Default::default(),
            qualifier: Default::default(),
            reference: false,
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let layout = line.layout(DimensionStyle::default(), 0.25, &style, face, &mut strokes);
        assert_eq!(layout.extension_lines, 2);
        for stroke in &strokes[..2] {
            let Geometry::Line { from, to } = stroke.geometry else { panic!("expected extension line") };
            assert!((from[0] - to[0]).abs() < 1e-12);
        }

        line.start_rad = -FRAC_PI_4;
        line.sweep_rad = PI + FRAC_PI_2;
        line.nominal_mm = line.source_radius_mm * line.sweep_rad;
        strokes.clear();
        let layout = line.layout(DimensionStyle::default(), 0.25, &style, face, &mut strokes);
        assert_eq!(layout.extension_lines, 3);
        let Geometry::Line { from, to } = strokes[2].geometry else { panic!("expected leader to the measured arc") };
        assert!((from[1] - 30.0).abs() < 1e-12 && (to[1] - 20.0).abs() < 1e-12);
        let frame = SheetRect { x: -50.0, y: -50.0, w: 100.0, h: 100.0 };
        let label = layout.number.place(face, 0.25, frame, &[], &[], 0..usize::MAX, &mut strokes, &mut Vec::new()).unwrap();
        let Geometry::Arc { center, radius_mm, .. } = strokes.last().unwrap().geometry else { panic!("expected an arc mark") };
        assert_eq!(label.text, "94,25");
        assert!((center[0] - label.anchor[0] - label.width_mm / 2.0).abs() < 1e-12);
        assert!(center[1] + radius_mm > label.anchor[1] + style.height_mm);
    }

    #[test]
    fn a_rotated_number_breaks_a_curved_centerline_in_both_sweep_directions() {
        let (sin, cos) = libm::sincos(std::f64::consts::FRAC_PI_4);
        let clearance = SheetClearance { anchor: [10.0, 0.0], sin, cos, bounds: [[-1.5, -2.0], [1.5, 2.0]] };
        for sign in [1.0, -1.0] {
            let mut fragments = Vec::new();
            let stroke = Stroke {
                element: DrawingElement::DimensionLine,
                geometry: Geometry::Arc { center: [0.0; 2], radius_mm: 10.0, start_rad: -sign, sweep_rad: 2.0 * sign },
                width_mm: 0.25,
                dash_mm: &[3.0, 2.0],
                dash_phase_mm: 0.0,
                round_caps: false,
            };
            break_centerline(stroke, std::slice::from_ref(&clearance), &mut Vec::new(), |fragment| fragments.push(fragment));
            let [a, b] = fragments.try_into().unwrap_or_else(|_| panic!("expected two arc fragments"));
            let Geometry::Arc { start_rad: start, sweep_rad: first, .. } = a.geometry else { panic!("expected an arc") };
            let Geometry::Arc { start_rad: restart, sweep_rad: second, .. } = b.geometry else { panic!("expected an arc") };
            assert_eq!(start, -sign);
            assert!((start + first) * sign < 0.0 && restart * sign > 0.0);
            assert!((restart + second - sign).abs() < 1e-12);
            assert!((b.dash_phase_mm - ((restart - start).abs() * 10.0).rem_euclid(5.0)).abs() < 1e-12);
        }
    }

    #[test]
    fn a_number_moves_off_solid_contours_and_neighboring_dimension_lines() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let style = TextStyle { bold: DimensionStyle::default().bold, ..TextStyle::gost_regular(3.5) };
        let face = fonts.resolve_style(&style).unwrap();
        let frame = SheetRect { x: 0.0, y: 0.0, w: 100.0, h: 100.0 };
        let dimension = LinearDimension {
            anchors: [[10.0, 12.0], [50.0, 12.0]],
            direction: LinearDirection::Horizontal,
            placement: [30.0, 25.0],
            nominal_mm: 40.0,
            mark: LinearMark::Plain,
            reference: false,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let DimensionLayout { number, .. } =
            dimension.line().unwrap().layout([DimensionEnd::Arrow; 2], DimensionStyle::default(), 0.35, &style, face, &mut strokes);
        let original = layout(LinearDimension { ..dimension.clone() }).1.anchor;
        let line = |x| line_stroke([x, 15.0], [x, 45.0], 0.35);
        let contour = [line(30.0)];
        let own_end = strokes.len();
        strokes.push(line(34.0));
        let mut masks = Vec::new();
        let label = number.place(face, 0.35, frame, &contour, &[], 0..own_end, &mut strokes, &mut masks).unwrap();
        assert_eq!(label.style.angle_deg, 0.0);
        assert_eq!(label.anchor[1], original[1]);
        assert!(label.anchor[0] < original[0]);
        assert_eq!(strokes.len(), 6);
        assert!(contour.iter().chain(&strokes).all(|stroke| !masks[0].crosses(stroke, &mut Vec::new())));

        let mut strokes = Vec::new();
        let DimensionLayout { number, .. } =
            dimension.line().unwrap().layout([DimensionEnd::Arrow; 2], DimensionStyle::default(), 0.35, &style, face, &mut strokes);
        let contour = [line_stroke([5.0, 28.0], [55.0, 28.0], 0.7)];
        let label = number.place(face, 0.35, frame, &contour, &[], 0..usize::MAX, &mut strokes, &mut Vec::new()).unwrap();
        assert!(label.anchor[1] != original[1]);
        assert_eq!(strokes.len(), 7);
    }

    #[test]
    fn slanted_linear_number_chain_uses_cursor_shelf_and_explicit_stages() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let text = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&text).unwrap();
        let frame = SheetRect { x: -100.0, y: -100.0, w: 200.0, h: 200.0 };
        let base = LinearDimension {
            anchors: [[0.0, 0.0], [40.0, 30.0]],
            direction: LinearDirection::Aligned,
            placement: [0.0, 10.0],
            nominal_mm: 50.0,
            mark: LinearMark::Plain,
            reference: false,
            label_offset: Some(32.0),
            number_placement: NumberPlacement::Auto,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let line = base.line().unwrap();
        let tip = line.tips[1];
        let along = line.along;
        let mut strokes = Vec::new();
        let layout = line.layout([DimensionEnd::Arrow; 2], DimensionStyle::default(), 0.35, &text, face, &mut strokes);
        let own_end = strokes.len();
        let label = layout.number.place(face, 0.35, frame, &[], &[], 0..own_end, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(label.style.angle_deg, 0.0, "slanted continuation must become a horizontal shelf");
        let added = &strokes[own_end..];
        let Geometry::Line { from, to: knee } = added[0].geometry else { panic!("expected slanted leader to the shelf") };
        assert!((from[0] - tip[0]).abs() < 1e-9 && (from[1] - tip[1]).abs() < 1e-9, "leader starts at the end tip: {from:?}");
        let expected_knee = [tip[0] + along[0] * 7.0, tip[1] + along[1] * 7.0];
        assert!((knee[0] - expected_knee[0]).abs() < 1e-9 && (knee[1] - expected_knee[1]).abs() < 1e-9, "knee follows label offset: {knee:?}");
        let Geometry::Line { from: shelf_from, to: shelf_to } = added[1].geometry else { panic!("expected horizontal shelf") };
        assert_eq!(shelf_from, knee);
        assert!((shelf_from[1] - shelf_to[1]).abs() < 1e-9);

        let continuation = LinearDimension { number_placement: NumberPlacement::Continuation, ..base.clone() };
        let line = continuation.line().unwrap();
        let mut strokes = Vec::new();
        let layout = line.layout([DimensionEnd::Arrow; 2], DimensionStyle::default(), 0.35, &text, face, &mut strokes);
        let own_end = strokes.len();
        let label = layout.number.place(face, 0.35, frame, &[], &[], 0..own_end, &mut strokes, &mut Vec::new()).unwrap();
        assert!((label.style.angle_deg - libm::atan2(along[1], along[0]).to_degrees()).abs() < 1e-9, "explicit continuation stays along the line");
        assert_eq!(strokes.len(), own_end + 1, "explicit continuation adds only the straight continuation");

        let leader = LinearDimension { number_placement: NumberPlacement::Leader, ..base.clone() };
        let line = leader.line().unwrap();
        let mut strokes = Vec::new();
        let layout = line.layout([DimensionEnd::Arrow; 2], DimensionStyle::default(), 0.35, &text, face, &mut strokes);
        let own_end = strokes.len();
        let label = layout.number.place(face, 0.35, frame, &[], &[], 0..own_end, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(label.style.angle_deg, 0.0);
        let Geometry::Line { from, to } = strokes[own_end].geometry else { panic!("expected a 45-degree leader") };
        let angle = libm::atan2((to[1] - from[1]).abs(), (to[0] - from[0]).abs()).to_degrees();
        assert!((angle - DimensionStyle::default().leader_angle_deg).abs() < 1e-9, "leader angle {angle}");
    }

    #[test]
    fn diameter_shelf_leader_follows_dragged_placement() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let text = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&text).unwrap();
        let frame = SheetRect { x: -100.0, y: -100.0, w: 200.0, h: 200.0 };
        let line = DiameterLine::Inside {
            center: [0.0, 0.0],
            radius_mm: 4.0,
            direction: [1.0, 0.0],
            placement: [30.0, 6.0],
            nominal_mm: 8.0,
            reference: false,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let layout = line.layout(SpherePrefix::None, DimensionStyle::default(), 0.35, &text, face, &mut strokes);
        let own_end = strokes.len();
        let label = layout.number.place(face, 0.35, frame, &[], &[], 0..own_end, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(label.style.angle_deg, 0.0);
        let Geometry::Line { from, to: knee } = strokes[own_end].geometry else { panic!("expected radial shelf leader") };
        assert_eq!(from, [4.0, 0.0], "leader starts at the hole wall");
        assert!((knee[0] - 30.0).abs() < 1e-9 && knee[1].abs() < 1e-9, "leader reaches the dragged placement: {knee:?}");
        let Geometry::Line { from: shelf_from, to: shelf_to } = strokes[own_end + 1].geometry else { panic!("expected horizontal shelf") };
        assert_eq!(shelf_from, knee);
        assert!((shelf_from[1] - shelf_to[1]).abs() < 1e-9);
    }

    #[test]
    fn standard_rules_drive_dimension_geometry_text_and_shelf() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let text = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&text).unwrap();
        let frame = SheetRect { x: -100.0, y: -100.0, w: 200.0, h: 200.0 };
        let rules = DimensionStyle {
            extension_mm: Some(3.0),
            text_gap_mm: Some(2.0),
            arrow_gap_mm: Some(4.0),
            decimals: 1,
            rounding_mm: Some(0.5),
            shelf_angle_deg: 40.0,
            leader_angle_deg: 35.0,
            ..Default::default()
        };
        let dimension = LinearDimension {
            anchors: [[0., 0.], [8., 0.]],
            direction: LinearDirection::Horizontal,
            placement: [0., 10.],
            nominal_mm: 15.38,
            mark: LinearMark::Plain,
            reference: false,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let line = dimension.line().unwrap();
        let mut strokes = Vec::new();
        let layout = line.layout([DimensionEnd::Arrow; 2], rules, 0.35, &text, face, &mut strokes);
        assert!(matches!(strokes[0].geometry, Geometry::Line { to: [0., 13.], .. }));
        assert!(matches!(strokes[2].geometry, Geometry::Line { from: [0., 10.], to: [8., 10.] }));
        assert_eq!(layout.number.label.text, "15,5");
        assert_eq!(layout.number.label.anchor[1], 12.);
        assert_eq!(line.ordinate_number(1, 15.38, rules, &text, face).label.text, "15,5");

        let inclined = LinearDimension { anchors: [[0., 0.], [40., -40.]], direction: LinearDirection::Aligned, ..dimension };
        let mut strokes = Vec::new();
        let layout = inclined.line().unwrap().layout([DimensionEnd::Arrow; 2], rules, 0.35, &text, face, &mut strokes);
        let before = strokes.len();
        let label = layout.number.place(face, 0.35, frame, &[], &[], 0..usize::MAX, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(label.style.angle_deg, 0.);
        let Geometry::Line { from, to } = strokes[before].geometry else { panic!("expected a shelf leader") };
        let angle = libm::atan2((to[1] - from[1]).abs(), (to[0] - from[0]).abs()).to_degrees();
        assert!((angle - rules.leader_angle_deg).abs() < 1e-12);
    }

    #[test]
    fn inside_arrows_need_a_clear_gap_on_paper() {
        for (span, outside) in [(5., true), (5.5, true), (6.5, true), (7., false)] {
            let (strokes, _) = layout(LinearDimension {
                anchors: [[8., 10.], [9., 10. + span]],
                direction: LinearDirection::Vertical,
                placement: [12., 0.],
                nominal_mm: 5.,
                mark: LinearMark::Plain,
                reference: false,
                label_offset: None,
                number_placement: NumberPlacement::Auto,
                role: Default::default(),
                qualifier: Default::default(),
                tolerance: None,
            });
            let bases: Vec<_> = strokes
                .iter()
                .filter_map(|stroke| match stroke.geometry {
                    Geometry::Triangle { points } => Some(points[1][1]),
                    _ => None,
                })
                .collect();
            assert_eq!(bases, if outside { [7.5, 12.5 + span] } else { [12.5, 12.5 + span - 5.0] });
        }
    }

    #[test]
    fn short_dimensions_put_arrow_bases_outside_the_extension_lines() {
        let (strokes, label) = layout(LinearDimension {
            anchors: [[8.0, 10.0], [9.0, 14.0]],
            direction: LinearDirection::Vertical,
            placement: [12.0, 0.0],
            nominal_mm: 12.34,
            mark: LinearMark::Plain,
            reference: false,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        });
        assert_eq!(label.text, "12,34");
        assert_eq!(label.style.angle_deg, 90.0);
        assert_eq!(strokes.len(), 8);
        assert_eq!(label.element, DrawingElement::DimensionText);
        assert!(strokes[..2].iter().all(|s| s.element == DrawingElement::ExtensionLine));
        assert!(strokes[2..5].iter().all(|s| s.element == DrawingElement::DimensionLine));
        assert!(strokes[5..7].iter().all(|s| s.element == DrawingElement::DimensionArrow));
        assert_eq!(strokes[7].element, DrawingElement::DimensionLine);
        assert!(matches!(strokes[0].geometry, Geometry::Line { from: [8.0, 10.0], to: [13.75, 10.0] }));
        assert!(matches!(strokes[1].geometry, Geometry::Line { from: [9.0, 14.0], to: [13.75, 14.0] }));
        assert!(matches!(strokes[2].geometry, Geometry::Line { from: [12.0, 10.0], to: [12.0, 14.0] }));
        assert!(matches!(strokes[3].geometry, Geometry::Line { from: [12.0, 5.0], to: [12.0, 7.5] }));
        assert!(matches!(strokes[4].geometry, Geometry::Line { from: [12.0, 16.5], to: [12.0, 19.0] }));
        assert!(matches!(strokes[5].geometry, Geometry::Triangle { points: [[12.0, 10.0], [12.5, 7.5], [11.5, 7.5]] }));
        assert!(matches!(strokes[6].geometry, Geometry::Triangle { points: [[12.0, 14.0], [12.5, 16.5], [11.5, 16.5]] }));
    }

    #[test]
    fn a_long_number_extends_the_dimension_line_before_a_shelf() {
        let (strokes, label) = layout(LinearDimension {
            anchors: [[10.0, 10.0], [18.0, 10.0]],
            direction: LinearDirection::Horizontal,
            placement: [14.0, 12.0],
            nominal_mm: 1234.56,
            mark: LinearMark::Plain,
            reference: false,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        });
        assert_eq!(label.text, "1234,56");
        assert!(matches!(strokes[2].geometry, Geometry::Line { from: [12.5, 12.0], to: [15.5, 12.0] }));
        let Geometry::Line { from, to } = strokes[5].geometry else { panic!("expected a line continuation") };
        assert_eq!(from, [18.0, 12.0]);
        assert_eq!(to[1], 12.0);
        assert!(to[0] > 18.0);
        assert_eq!(strokes.len(), 6);
        assert!(label.anchor[0] > 18.0 && label.anchor[1] > 12.0);
    }

    #[test]
    fn a_steep_descending_dimension_uses_a_horizontal_shelf() {
        let (_, label) = layout(LinearDimension {
            anchors: [[10.0, 30.0], [15.0, 10.0]],
            direction: LinearDirection::Aligned,
            placement: [18.0, 24.0],
            nominal_mm: 20.62,
            mark: LinearMark::Plain,
            reference: false,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        });
        assert_eq!(label.style.angle_deg, 0.0);
    }

    #[test]
    fn the_dimension_line_stops_at_the_inner_arrow_bases() {
        let (strokes, _) = layout(LinearDimension {
            anchors: [[10.0, 10.0], [18.0, 8.0]],
            direction: LinearDirection::Horizontal,
            placement: [0.0, 12.0],
            nominal_mm: 8.0,
            mark: LinearMark::Plain,
            reference: false,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        });
        assert_eq!(strokes.len(), 5);
        assert!(matches!(strokes[2].geometry, Geometry::Line { from: [12.5, 12.0], to: [15.5, 12.0] }));
    }

    #[test]
    fn aligned_dimensions_follow_the_segment_and_keep_paper_sizes() {
        for end in [[12.0, 16.0], [6.0, 8.0]] {
            let (strokes, label) = layout(LinearDimension {
                anchors: [end, [0.0, 0.0]],
                direction: LinearDirection::Aligned,
                placement: [4.0, -3.0],
                nominal_mm: 40.0,
                mark: LinearMark::Plain,
                reference: false,
                label_offset: None,
                number_placement: NumberPlacement::Auto,
                role: Default::default(),
                qualifier: Default::default(),
                tolerance: None,
            });
            assert_eq!(label.text, "40");
            assert_eq!(label.style.height_mm, 3.5);
            assert!(label.style.angle_deg > 53.0 && label.style.angle_deg < 54.0);
            let Geometry::Triangle { points } = strokes[3].geometry else { panic!("expected an arrowhead") };
            for ([x, y], [expected_x, expected_y]) in points.into_iter().zip([[4.0, -3.0], [5.9, -1.3], [5.1, -0.7]]) {
                assert!((x - expected_x).abs() < 1e-12 && (y - expected_y).abs() < 1e-12);
            }
        }
    }

    #[test]
    fn small_fillet_corner_radius_uses_sharp_corner_and_optional_shelf() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&style).unwrap();
        let frame = SheetRect { x: 0.0, y: 0.0, w: 100.0, h: 100.0 };

        // Inclined leader (fig. 47 left).
        let inclined = RadiusLine {
            center: [19.5, 19.5],
            radius_mm: 0.5,
            direction: [libm::sqrt(0.5), libm::sqrt(0.5)],
            placement: [35.0, 35.0],
            nominal_mm: 0.5,
            line_style: RadiusStyle::Short,
            corner: Some([20.0, 20.0]),
            sphere: SpherePrefix::None,
            role: Default::default(),
            qualifier: Default::default(),
            reference: false,
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let layout = inclined.layout(DimensionStyle::default(), 0.25, &style, face, &mut strokes);
        let Geometry::Triangle { points } = strokes[1].geometry else { panic!("expected arrow") };
        assert_eq!(points[0], [20.0, 20.0]);
        let label = layout.number.place(face, 0.25, frame, &[], &[], 0..usize::MAX, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(label.text, "R0,5");
        assert!((label.style.angle_deg - 45.0).abs() < 1e-9);

        // Short leader triggers horizontal shelf (fig. 47 right).
        let short = RadiusLine { placement: [24.0, 24.0], ..inclined };
        let mut strokes = Vec::new();
        let layout = short.layout(DimensionStyle::default(), 0.25, &style, face, &mut strokes);
        let radial_end = strokes
            .iter()
            .rev()
            .find_map(|stroke| match stroke.geometry {
                Geometry::Line { to, .. } => Some(to),
                _ => None,
            })
            .unwrap();
        let before = strokes.len();
        let label = layout.number.place(face, 0.25, frame, &[], &[], 0..usize::MAX, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(label.text, "R0,5");
        assert_eq!(label.style.angle_deg, 0.0);
        let [shelf] = &strokes[before..] else { panic!("expected only a shelf") };
        let Geometry::Line { from: shelf_start, to } = shelf.geometry else { panic!("expected a straight shelf") };
        assert_eq!(shelf_start, radial_end);
        assert_eq!(shelf_start[1], to[1]);
        assert_ne!(to[0], shelf_start[0]);
    }

    #[test]
    fn shared_radius_connects_equal_radii_to_one_shelf() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&style).unwrap();
        let frame = SheetRect { x: 0.0, y: 0.0, w: 100.0, h: 100.0 };

        for (tips, label_name) in [([[20.0, 20.0], [50.0, 20.0]], "two-sided"), ([[15.0, 20.0], [20.0, 15.0]], "one-sided")] {
            let shared = SharedRadiusLine {
                tips: tips.to_vec(),
                placement: [35.0, 35.0],
                nominal_mm: 5.0,
                role: Default::default(),
                qualifier: Default::default(),
                reference: false,
                tolerance: None,
            };
            let mut strokes = Vec::new();
            let layout = shared.layout(DimensionStyle::default(), 0.25, &style, face, &mut strokes);
            assert_eq!(layout.arrows.len(), 2, "{label_name}");
            let label = layout.number.place(face, 0.25, frame, &[], &[], 0..usize::MAX, &mut strokes, &mut Vec::new()).unwrap();
            assert_eq!(label.text, "R5", "{label_name}");
            assert_eq!(label.style.angle_deg, 0.0, "{label_name}");
        }
    }

    #[test]
    fn diameter_inside_offsets_from_center_and_uses_outside_arrows_when_small() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&style).unwrap();
        let frame = SheetRect { x: -100.0, y: -100.0, w: 200.0, h: 200.0 };

        // GOST 2.307-2011 cl. 5.25: number inside circle is offset away from center.
        let inside = DiameterLine::Inside {
            center: [0.0, 0.0],
            radius_mm: 20.0,
            direction: [1.0, 0.0],
            placement: [2.0, 0.0],
            nominal_mm: 40.0,
            reference: false,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let layout = inside.layout(SpherePrefix::None, DimensionStyle::default(), 0.25, &style, face, &mut strokes);
        let own_end = strokes.len();
        let label = layout.number.place(face, 0.25, frame, &[], &[], 0..usize::MAX, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(label.text, "⌀40");
        assert!(label.anchor[0] > 0.0, "label must not straddle center: {:?}", label.anchor);
        assert_eq!(strokes.len(), own_end, "inside number needs no leader or shelf");

        // Fig. 36 rotated variant: number along the radial continuation, no shelf.
        let continued = DiameterLine::Inside {
            center: [0.0, 0.0],
            radius_mm: 20.0,
            direction: [1.0, 0.0],
            placement: [40.0, 0.0],
            nominal_mm: 40.0,
            reference: false,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let layout = continued.layout(SpherePrefix::None, DimensionStyle::default(), 0.25, &style, face, &mut strokes);
        let own_end = strokes.len();
        let label = layout.number.place(face, 0.25, frame, &[], &[], 0..usize::MAX, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(label.style.angle_deg, 0.0);
        assert!(label.anchor[0] > 20.0);
        assert_eq!(strokes.len(), own_end + 1, "continuation is one straight stroke");
        let Geometry::Line { from, to } = strokes[own_end].geometry else { panic!("expected continuation line") };
        assert_eq!(from, [20.0, 0.0]);
        assert!(to[0] >= 40.0 && to[1] == 0.0, "continuation runs along the diameter to the cursor: {to:?}");

        // Small diameter (fig. 37): arrows placed outside pointing inward.
        let small = DiameterLine::Inside {
            center: [0.0, 0.0],
            radius_mm: 2.0,
            direction: [1.0, 0.0],
            placement: [12.0, 0.0],
            nominal_mm: 4.0,
            reference: false,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let layout = small.layout(SpherePrefix::None, DimensionStyle::default(), 0.25, &style, face, &mut strokes);
        assert_eq!(layout.arrows.len(), 2);
        let label = layout.number.place(face, 0.25, frame, &[], &[], 0..usize::MAX, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(label.text, "⌀4");
        assert!(label.anchor[0] > 2.0);
    }

    #[test]
    fn diameter_shelf_continues_the_radius_without_a_lateral_leader_or_tail() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&style).unwrap();
        let frame = SheetRect { x: -100.0, y: -100.0, w: 200.0, h: 200.0 };
        let dimension_style = DimensionStyle::default();
        let line = |stroke: &Stroke| match stroke.geometry {
            Geometry::Line { from, to } => (from, to),
            _ => panic!("expected a line stroke"),
        };

        // Inside: the central hole blocks the 5.25 number, so it goes to a shelf on the radius.
        let direction = [0.6, 0.8];
        let inside = DiameterLine::Inside {
            center: [0.0, 0.0],
            radius_mm: 20.0,
            direction,
            placement: [0.0, 0.0],
            nominal_mm: 40.0,
            reference: false,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let layout = inside.layout(SpherePrefix::None, dimension_style, 0.25, &style, face, &mut strokes);
        let mut solid = Vec::new();
        for i in 0..=32 {
            let coordinate = -8.0 + i as f64 * 0.5;
            solid.push(line_stroke([-8.0, coordinate], [8.0, coordinate], 0.25));
            solid.push(line_stroke([coordinate, -8.0], [coordinate, 8.0], 0.25));
        }
        let before = strokes.len();
        let label = layout.number.place(face, 0.25, frame, &solid, &[], 0..usize::MAX, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(label.style.angle_deg, 0.0, "shelf number must be horizontal");
        let added = &strokes[before..];
        assert_eq!(added.len(), 2, "only the radial leader and the shelf are added");
        let (leader_from, leader_to) = line(&added[0]);
        let (shelf_from, shelf_to) = line(&added[1]);
        let expected_tip = [direction[0] * 20.0, direction[1] * 20.0];
        assert!((leader_from[0] - expected_tip[0]).abs() < 1e-9 && (leader_from[1] - expected_tip[1]).abs() < 1e-9);
        let delta = [leader_to[0] - leader_from[0], leader_to[1] - leader_from[1]];
        assert!((direction[0] * delta[1] - direction[1] * delta[0]).abs() < 1e-9, "leader must be radial: {leader_from:?} -> {leader_to:?}");
        assert!(direction[0] * delta[0] + direction[1] * delta[1] > 0.0, "leader runs outward along the radius");
        assert_eq!(shelf_from, leader_to, "shelf starts at the end of the radial leader");
        assert_eq!(shelf_from[1], shelf_to[1], "shelf is horizontal");
        assert!(shelf_to[0] != shelf_from[0]);

        // Broken: the same radial shelf rule, starting at the arrow tip along center -> arrow.
        let steep = [0.3, -libm::sqrt(1.0 - 0.09)];
        let broken = DiameterLine::Broken {
            center: [0.0, 0.0],
            radius_mm: 20.0,
            direction: steep,
            placement: [0.0, 0.0],
            nominal_mm: 40.0,
            reference: false,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let layout = broken.layout(SpherePrefix::None, dimension_style, 0.25, &style, face, &mut strokes);
        let before = strokes.len();
        let label = layout.number.place(face, 0.25, frame, &[], &[], 0..usize::MAX, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(label.style.angle_deg, 0.0);
        let added = &strokes[before..];
        assert_eq!(added.len(), 2);
        let (leader_from, leader_to) = line(&added[0]);
        let (shelf_from, shelf_to) = line(&added[1]);
        let broken_tip = [steep[0] * 20.0, steep[1] * 20.0];
        assert!((leader_from[0] - broken_tip[0]).abs() < 1e-9 && (leader_from[1] - broken_tip[1]).abs() < 1e-9);
        let delta = [leader_to[0] - leader_from[0], leader_to[1] - leader_from[1]];
        assert!((steep[0] * delta[1] - steep[1] * delta[0]).abs() < 1e-9, "broken leader must be radial");
        assert_eq!(shelf_from, leader_to);
        assert_eq!(shelf_from[1], shelf_to[1]);
    }

    #[test]
    fn small_diameter_with_outside_arrows_uses_a_radial_shelf() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&style).unwrap();
        let frame = SheetRect { x: -100.0, y: -100.0, w: 200.0, h: 200.0 };
        let dimension_style = DimensionStyle::default();
        let x = 0.3;
        let direction = [x, -libm::sqrt(1.0 - x * x)];
        let radius_mm = 2.0;
        let small = DiameterLine::Inside {
            center: [0.0, 0.0],
            radius_mm,
            direction,
            placement: [0.0, 0.0],
            nominal_mm: 4.0,
            reference: false,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let layout = small.layout(SpherePrefix::None, dimension_style, 0.25, &style, face, &mut strokes);
        assert_eq!(layout.arrows.len(), 2);
        let before = strokes.len();
        let label = layout.number.place(face, 0.25, frame, &[], &[], 0..usize::MAX, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(label.style.angle_deg, 0.0);
        let added = &strokes[before..];
        assert_eq!(added.len(), 2);
        let (leader_from, leader_to) = match added[0].geometry {
            Geometry::Line { from, to } => (from, to),
            _ => panic!("expected radial leader line"),
        };
        let (shelf_from, shelf_to) = match added[1].geometry {
            Geometry::Line { from, to } => (from, to),
            _ => panic!("expected shelf line"),
        };
        let start_distance = libm::hypot(leader_from[0], leader_from[1]);
        assert!(
            (start_distance - (radius_mm + dimension_style.arrow_length_mm + dimension_style.outside_arrow_tail())).abs() < 1e-9,
            "leader continues from the outside arrow tail: {leader_from:?}"
        );
        let delta = [leader_to[0] - leader_from[0], leader_to[1] - leader_from[1]];
        assert!((direction[0] * delta[1] - direction[1] * delta[0]).abs() < 1e-9, "leader must be radial");
        assert!(direction[0] * delta[0] + direction[1] * delta[1] > 0.0);
        assert_eq!(shelf_from, leader_to);
        assert_eq!(shelf_from[1], shelf_to[1]);
    }

    #[test]
    fn diameter_broken_extends_past_center_and_stepped_reads_from_right() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&style).unwrap();
        let frame = SheetRect { x: -100.0, y: -100.0, w: 200.0, h: 200.0 };

        // GOST 2.307-2011 cl. 5.18a, fig. 22.
        let broken = DiameterLine::Broken {
            center: [0.0, 0.0],
            radius_mm: 20.0,
            direction: [1.0, 0.0],
            placement: [10.0, 0.0],
            nominal_mm: 40.0,
            reference: false,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let layout = broken.layout(SpherePrefix::None, DimensionStyle::default(), 0.25, &style, face, &mut strokes);
        assert_eq!(layout.arrows.len(), 1);
        let Geometry::Line { from, to } = strokes[0].geometry else { panic!("expected broken diameter line") };
        assert!(from[0] < 0.0 && to[0] > 0.0, "broken diameter line must cross past center: {from:?} -> {to:?}");
        let label = layout.number.place(face, 0.25, frame, &[], &[], 0..usize::MAX, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(label.text, "⌀40");

        let d = libm::sqrt(0.5);
        let broken_diag = DiameterLine::Broken {
            center: [0.0, 0.0],
            radius_mm: 20.5,
            direction: [d, -d],
            placement: [14.0, -14.0],
            nominal_mm: 82.0,
            reference: false,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let layout = broken_diag.layout(SpherePrefix::None, DimensionStyle::default(), 0.25, &style, face, &mut strokes);
        let mut solid = Vec::new();
        for r in [6.0_f64, 18.0, 20.5] {
            for i in 0..64 {
                let a0 = (i as f64) * std::f64::consts::TAU / 64.0;
                let a1 = ((i + 1) as f64) * std::f64::consts::TAU / 64.0;
                solid.push(line_stroke(circular_point([0.0, 0.0], a0, r), circular_point([0.0, 0.0], a1, r), 0.5));
            }
        }
        let label = layout.number.place(face, 0.25, frame, &solid, &[], 0..usize::MAX, &mut strokes, &mut Vec::new()).unwrap();
        assert!((label.style.angle_deg + 45.0).abs() < 1e-6, "broken diag got {}", label.style.angle_deg);

        // GOST 2.307-2011 cl. 5.51, fig. 69.
        let stepped = DiameterLine::Stepped {
            tip: [30.0, 20.0],
            normal: [0.0, 1.0],
            placement: [30.0, 45.0],
            nominal_mm: 72.0,
            reference: false,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let layout = stepped.layout(SpherePrefix::None, DimensionStyle::default(), 0.25, &style, face, &mut strokes);
        assert_eq!(layout.arrows.len(), 1);
        let label = layout.number.place(face, 0.25, frame, &[], &[], 0..usize::MAX, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(label.text, "⌀72");
        assert!((label.style.angle_deg - 90.0).abs() < 1e-9);
    }

    #[test]
    fn shelf_avoids_crossing_other_dimension_lines_and_forbidden_view_rects() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&style).unwrap();
        let frame = SheetRect { x: -100.0, y: -100.0, w: 200.0, h: 200.0 };

        let dim = LinearDimension {
            anchors: [[0.0, 0.0], [4.0, 0.0]],
            direction: LinearDirection::Horizontal,
            placement: [2.0, 10.0],
            nominal_mm: 4.0,
            mark: LinearMark::Plain,
            reference: false,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let mut strokes = vec![line_stroke([0.0, 12.0], [20.0, 12.0], 0.25)];
        let own_start = strokes.len();
        let layout = dim.line().unwrap().layout([DimensionEnd::Arrow; 2], DimensionStyle::default(), 0.25, &style, face, &mut strokes);
        let label = layout.number.place(face, 0.25, frame, &[], &[], own_start..strokes.len(), &mut strokes, &mut Vec::new()).unwrap();
        assert!(
            label.anchor[1] < 10.0 || (label.anchor[1] > 10.0 && label.anchor[1] + label.style.height_mm > 12.0 || label.style.angle_deg == 0.0),
            "expected number to avoid crossing y=12: {:?}",
            label.anchor
        );

        let rect = SheetRect { x: 25.0, y: -10.0, w: 30.0, h: 30.0 };
        assert!(stroke_intersects_rect(line_stroke([10.0, 0.0], [30.0, 0.0], 0.25), rect));
        assert!(!stroke_intersects_rect(line_stroke([10.0, 0.0], [20.0, 0.0], 0.25), rect));
    }

    #[test]
    fn long_number_extends_the_dimension_line_vertically() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let text_style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&text_style).unwrap();
        let mut strokes = Vec::new();
        let dim = LinearDimension {
            anchors: [[0.0, 0.0], [0.0, 10.0]],
            direction: LinearDirection::Vertical,
            placement: [-8.0, 5.0],
            nominal_mm: 10.0,
            mark: LinearMark::Plain,
            reference: false,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let layout = dim.line().unwrap().layout_with_prefix(
            "2×10=",
            [DimensionEnd::Arrow; 2],
            DimensionStyle::default(),
            0.35,
            &text_style,
            face,
            &mut strokes,
        );
        let own_end = strokes.len();
        let frame = SheetRect { x: -100.0, y: -100.0, w: 200.0, h: 200.0 };
        let label = layout.number.place(face, 0.35, frame, &[], &[], 0..own_end, &mut strokes, &mut Vec::new()).unwrap();
        let Geometry::Line { from, to } = strokes[own_end].geometry else { panic!("expected a vertical continuation") };
        assert_eq!(from, [-8.0, 10.0]);
        assert_eq!(to[0], -8.0);
        assert!(to[1] > 10.0);
        assert_eq!(strokes.len(), own_end + 1);
        assert_eq!(label.style.angle_deg, 90.0);
        assert!(label.anchor[1] > 10.0);
    }

    #[test]
    fn vertical_long_number_shelf_attaches_to_middle_when_continuation_has_no_room() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let text_style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&text_style).unwrap();
        let mut strokes = Vec::new();
        let dim = LinearDimension {
            anchors: [[0.0, 0.0], [0.0, 10.0]],
            direction: LinearDirection::Vertical,
            placement: [-8.0, 5.0],
            nominal_mm: 10.0,
            mark: LinearMark::Plain,
            reference: false,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let layout = dim.line().unwrap().layout_with_prefix(
            "2×10=",
            [DimensionEnd::Arrow; 2],
            DimensionStyle::default(),
            0.35,
            &text_style,
            face,
            &mut strokes,
        );
        let own_end = strokes.len();
        let middle = layout.number.middle;
        let frame = SheetRect { x: -100.0, y: -100.0, w: 200.0, h: 200.0 };
        let forbidden = [SheetRect { x: -50.0, y: 14.0, w: 100.0, h: 46.0 }, SheetRect { x: -50.0, y: -60.0, w: 100.0, h: 46.0 }];
        let label = layout.number.place(face, 0.35, frame, &[], &forbidden, 0..own_end, &mut strokes, &mut Vec::new()).unwrap();
        let Geometry::Line { from, .. } = strokes[own_end].geometry else { panic!("expected shelf leader") };
        assert_eq!(from, middle);
        let Geometry::Line { from: shelf_start, to: shelf_end } = strokes.last().unwrap().geometry else { panic!("expected shelf") };
        assert_eq!(shelf_start[1], shelf_end[1]);
        let gap = DimensionStyle::default().text_gap(text_style.height_mm);
        let text_mask = SheetClearance::for_text_padded(&label, face, gap / 2.0, gap / 2.0).unwrap();
        let mut spans = Vec::new();
        for stroke in &strokes[..own_end] {
            assert!(!text_mask.crosses(stroke, &mut spans), "number crosses its own {:?} stroke", stroke.element);
            if stroke.element != DrawingElement::ExtensionLine {
                continue;
            }
            let Geometry::Line { from: a, to: b } = stroke.geometry else { continue };
            for shelf in &strokes[own_end..] {
                let Geometry::Line { from: c, to: d } = shelf.geometry else { continue };
                assert!(!segments_cross_interior(a, b, c, d), "shelf crosses its own extension line");
            }
        }
    }

    #[test]
    fn horizontal_long_number_shelf_attaches_to_middle_when_continuation_has_no_room() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let text_style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&text_style).unwrap();
        let mut strokes = Vec::new();
        let dim = LinearDimension {
            anchors: [[0.0, 0.0], [10.0, 0.0]],
            direction: LinearDirection::Horizontal,
            placement: [5.0, 8.0],
            nominal_mm: 10.0,
            mark: LinearMark::Plain,
            reference: false,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let layout = dim.line().unwrap().layout_with_prefix(
            "2×10=",
            [DimensionEnd::Arrow; 2],
            DimensionStyle::default(),
            0.35,
            &text_style,
            face,
            &mut strokes,
        );
        let own_end = strokes.len();
        let middle = layout.number.middle;
        let frame = SheetRect { x: -100.0, y: -100.0, w: 200.0, h: 200.0 };
        let forbidden = [SheetRect { x: 14.0, y: -50.0, w: 60.0, h: 100.0 }, SheetRect { x: -74.0, y: -50.0, w: 60.0, h: 100.0 }];
        let label = layout.number.place(face, 0.35, frame, &[], &forbidden, 0..own_end, &mut strokes, &mut Vec::new()).unwrap();
        let Geometry::Line { from, .. } = strokes[own_end].geometry else { panic!("expected shelf leader") };
        assert_eq!(from, middle);
        let Geometry::Line { from: shelf_start, to: shelf_end } = strokes.last().unwrap().geometry else { panic!("expected shelf") };
        assert_eq!(shelf_start[1], shelf_end[1]);
        let gap = DimensionStyle::default().text_gap(text_style.height_mm);
        let text_mask = SheetClearance::for_text_padded(&label, face, gap / 2.0, gap / 2.0).unwrap();
        let mut spans = Vec::new();
        for stroke in &strokes[..own_end] {
            assert!(!text_mask.crosses(stroke, &mut spans), "number crosses its own {:?} stroke", stroke.element);
        }
    }

    #[test]
    fn direct_slope_stays_on_the_segment_without_a_fallback_shelf() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&style).unwrap();
        let frame = SheetRect { x: -100.0, y: -100.0, w: 200.0, h: 200.0 };
        let mut strokes = Vec::new();
        let mut layout = |end, placement| {
            let line = SlopeLine {
                tip: [0.0; 2],
                placement,
                gradient: 0.05,
                rises_right: true,
                baseline: Some([[0.0; 2], end]),
                role: Default::default(),
                qualifier: Default::default(),
                reference: false,
            };
            line.layout(SlopeFormat::Ratio, DimensionStyle::default(), 0.25, &style, face, &mut strokes)
        };
        assert!(layout([2.0, 0.1], [1.0, 0.0]).is_none());
        let mut masks = Vec::new();
        let mut marks = Vec::new();
        let mut place = || layout([40.0, 2.0], [100.0, 5.0]).unwrap().number.place(face, 0.25, frame, &[], &[], 0..0, &mut marks, &mut masks);
        let label = place().unwrap();
        assert!(label.anchor[0] > 0.0 && label.anchor[0] + label.width_mm < 40.0);
        assert!(label.style.angle_deg > 0.0);
        assert!(place().is_none());
        assert!(strokes.is_empty() && marks.is_empty());
    }

    #[test]
    fn slope_sign_follows_the_surface_and_survives_placement() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&style).unwrap();
        let frame = SheetRect { x: -100.0, y: -100.0, w: 200.0, h: 200.0 };
        for (format, expected) in
            [(SlopeFormat::Ratio, "1:20"), (SlopeFormat::Percent, "5%"), (SlopeFormat::PerMille, "50‰"), (SlopeFormat::Taper, "1:20")]
        {
            for rises_right in [false, true] {
                let line = SlopeLine {
                    tip: [0.0; 2],
                    placement: [20.0; 2],
                    gradient: 0.05,
                    rises_right,
                    baseline: None,
                    role: Default::default(),
                    qualifier: Default::default(),
                    reference: false,
                };
                let mut strokes = Vec::new();
                let layout = line.layout(format, DimensionStyle::default(), 0.25, &style, face, &mut strokes);
                let layout = layout.unwrap();
                let mut marks = Vec::new();
                let label = layout.number.place(face, 0.25, frame, &strokes, &[], 0..strokes.len(), &mut marks, &mut Vec::new()).unwrap();
                let symbols = if format == SlopeFormat::Taper { ['⌲', '\u{e031}'] } else { ['⌳', '\u{e030}'] };
                let symbol = symbols[usize::from(rises_right)];
                assert_eq!(label.text, format!("{symbol}{expected}"));
                assert!(marks.is_empty());
            }
        }
    }

    #[test]
    fn sphere_square_and_rect_section_format_gost_symbols() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&style).unwrap();
        let frame = SheetRect { x: -100.0, y: -100.0, w: 200.0, h: 200.0 };

        let sphere_r = RadiusLine {
            center: [0.0, 0.0],
            radius_mm: 12.0,
            direction: [1.0, 0.0],
            placement: [20.0, 0.0],
            nominal_mm: 12.0,
            line_style: RadiusStyle::Short,
            corner: None,
            sphere: SpherePrefix::Symbol,
            role: Default::default(),
            qualifier: Default::default(),
            reference: false,
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let layout = sphere_r.layout(DimensionStyle::default(), 0.25, &style, face, &mut strokes);
        let label = layout.number.place(face, 0.25, frame, &[], &[], 0..usize::MAX, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(label.text, "○R12");

        let sphere_d = DiameterLine::Outside(LinearDimension {
            anchors: [[0.0, -9.0], [0.0, 9.0]],
            direction: LinearDirection::Vertical,
            placement: [-15.0, 0.0],
            nominal_mm: 18.0,
            mark: LinearMark::Plain,
            reference: false,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        });
        let mut strokes = Vec::new();
        let layout = sphere_d.layout(SpherePrefix::Word, DimensionStyle::default(), 0.25, &style, face, &mut strokes);
        let label = layout.number.place(face, 0.25, frame, &[], &[], 0..usize::MAX, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(label.text, "Сфера ⌀18");

        let square = LinearDimension {
            anchors: [[0.0, -15.0], [0.0, 15.0]],
            direction: LinearDirection::Vertical,
            placement: [-15.0, 0.0],
            nominal_mm: 30.0,
            mark: LinearMark::Square,
            reference: false,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let layout = square.line().unwrap().layout([DimensionEnd::Arrow; 2], DimensionStyle::default(), 0.25, &style, face, &mut strokes);
        let label = layout.number.place(face, 0.25, frame, &[], &[], 0..usize::MAX, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(label.text, "□30");

        let rect_ab = RectSectionLine {
            tip: [0.0, 0.0],
            placement: [20.0, 20.0],
            first_side_mm: 200.0,
            second_side_mm: 400.0,
            role: Default::default(),
            qualifier: Default::default(),
            reference: false,
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let layout = rect_ab.layout(DimensionStyle::default(), 0.25, &style, face, &mut strokes);
        let label = layout.number.place(face, 0.25, frame, &[], &[], 0..usize::MAX, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(label.text, "200×400");

        let rect_ba = RectSectionLine {
            tip: [0.0, 0.0],
            placement: [20.0, 20.0],
            first_side_mm: 400.0,
            second_side_mm: 200.0,
            role: Default::default(),
            qualifier: Default::default(),
            reference: false,
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let layout = rect_ba.layout(DimensionStyle::default(), 0.25, &style, face, &mut strokes);
        let label = layout.number.place(face, 0.25, frame, &[], &[], 0..usize::MAX, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(label.text, "400×200");
    }

    #[test]
    fn tuned_dimension_and_leader_rules_apply_uniformly() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let text_style = TextStyle { bold: true, ..TextStyle::gost_regular(3.5) };
        let face = fonts.resolve_style(&text_style).unwrap();
        let frame = SheetRect { x: -100.0, y: -100.0, w: 200.0, h: 200.0 };

        // Baseline for integers and decimal commas stays tightly seated without jumping by the comma descender.
        let mut ys = Vec::new();
        for nominal in [25.0, 26.85] {
            let dim = LinearDimension {
                anchors: [[0.0, 0.0], [30.0, 0.0]],
                direction: LinearDirection::Horizontal,
                placement: [15.0, 10.0],
                nominal_mm: nominal,
                mark: LinearMark::Plain,
                reference: false,
                label_offset: None,
                number_placement: NumberPlacement::Auto,
                role: Default::default(),
                qualifier: Default::default(),
                tolerance: None,
            };
            let mut strokes = Vec::new();
            let layout = dim.line().unwrap().layout([DimensionEnd::Arrow; 2], DimensionStyle::default(), 0.25, &text_style, face, &mut strokes);
            let label = layout.number.place(face, 0.25, frame, &[], &[], 0..strokes.len(), &mut strokes, &mut Vec::new()).unwrap();
            ys.push(label.anchor[1]);
        }
        assert!((ys[1] - ys[0]).abs() < 0.05, "expected consistent baseline height: {ys:?}");

        // Extension gap shifts extension line start off the contour, and Tick draws a 45° diagonal mark.
        let dim = LinearDimension {
            anchors: [[0.0, 0.0], [4.0, 0.0]],
            direction: LinearDirection::Horizontal,
            placement: [2.0, 10.0],
            nominal_mm: 4.0,
            mark: LinearMark::Plain,
            reference: false,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let style = DimensionStyle {
            extension_gap_mm: 1.0,
            outside_arrow_tail_mm: Some(3.0),
            chain_tight_end: ChainTightEnd::Tick,
            dot_diameter_mm: Some(2.0),
            ..Default::default()
        };
        let mut strokes = Vec::new();
        let _ = dim.line().unwrap().layout([DimensionEnd::Arrow, DimensionEnd::Dot], style, 0.25, &text_style, face, &mut strokes);
        assert!(matches!(strokes[0].geometry, Geometry::Line { from: [0.0, 1.0], .. }));
        let tick =
            strokes.iter().find(|s| s.element == DrawingElement::DimensionArrow && matches!(s.geometry, Geometry::Line { from, to } if from != to));
        assert!(tick.is_some(), "expected 45-degree tick stroke for ChainTightEnd::Tick");

        // Independent LeaderStyle controls gap, overruns, min shelf length, and dot ending.
        let leaders = LeaderStyle {
            text_gap_mm: Some(1.5),
            shelf_overrun_left_mm: Some(2.0),
            shelf_overrun_right_mm: Some(4.0),
            min_shelf_length_mm: 20.0,
            ending: LeaderEnding::Dot,
            dot_diameter_mm: Some(1.4),
            ..LeaderStyle::default()
        };
        let shared = SharedRadiusLine {
            tips: vec![[0.0, 0.0]],
            placement: [15.0, 10.0],
            nominal_mm: 5.0,
            role: Default::default(),
            qualifier: Default::default(),
            reference: false,
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let layout = shared.layout_with_leaders(DimensionStyle::default(), leaders, 0.25, &text_style, face, &mut strokes);
        assert!(strokes.iter().any(|s| s.element == DrawingElement::DimensionArrow && s.round_caps && s.width_mm == 1.4));
        let shelf = strokes.iter().find_map(|s| match s.geometry {
            Geometry::Line { from, to } if (from[1] - 10.0).abs() < 1e-9 && (to[1] - 10.0).abs() < 1e-9 => Some((to[0] - from[0]).abs()),
            _ => None,
        });
        assert!((shelf.unwrap() - 20.0).abs() < 1e-9);
        assert!((layout.number.label.anchor[1] - 11.5).abs() < 1e-9);

        // Broken diameter honors explicit broken_past_center_mm.
        let broken = DiameterLine::Broken {
            center: [0.0, 0.0],
            radius_mm: 20.0,
            direction: [1.0, 0.0],
            placement: [10.0, 0.0],
            nominal_mm: 40.0,
            reference: false,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let _ = broken.layout(
            SpherePrefix::None,
            DimensionStyle { broken_past_center_mm: Some(9.0), ..Default::default() },
            0.25,
            &text_style,
            face,
            &mut strokes,
        );
        assert!(matches!(strokes[0].geometry, Geometry::Line { from: [-9.0, 0.0], .. }));
    }

    #[test]
    fn hole_group_outside_callout_draws_fig61_vertical_and_horizontal() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let text_style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&text_style).unwrap();
        let style = DimensionStyle::default();
        let leaders = LeaderStyle {
            text_gap_mm: Some(1.2),
            shelf_overrun_left_mm: Some(1.5),
            shelf_overrun_right_mm: Some(2.5),
            min_shelf_length_mm: 40.0,
            ..Default::default()
        };

        // Vertical dimension (horizontal hole walls, as in GOST 2.307-2011 fig. 61).
        let vertical = DiameterLine::Outside(LinearDimension {
            anchors: [[10.0, 20.0], [10.0, 30.0]],
            direction: LinearDirection::Vertical,
            placement: [22.0, 42.0],
            nominal_mm: 10.0,
            mark: LinearMark::Plain,
            reference: false,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        });
        let mut strokes = Vec::new();
        let layout = vertical.layout_holes_with_leaders(8, style, leaders, 0.25, &text_style, face, &mut strokes);
        assert_eq!(layout.extension_lines, 2);
        assert_eq!(layout.arrows.len(), 2);
        assert_eq!(layout.number.label.text, "8 отв. ⌀10");
        assert!((layout.number.label.anchor[1] - 43.2).abs() < 1e-9);
        let shelf = strokes.iter().find_map(|s| match s.geometry {
            Geometry::Line { from, to }
                if s.element == DrawingElement::DimensionLine && (from[1] - 42.0).abs() < 1e-9 && (to[1] - 42.0).abs() < 1e-9 =>
            {
                Some((to[0] - from[0]).abs())
            }
            _ => None,
        });
        assert!((shelf.unwrap() - 40.0).abs() < 1e-9);

        // Horizontal dimension (vertical hole walls, e.g. unrotated Top/Bottom section).
        let horizontal = DiameterLine::Outside(LinearDimension {
            anchors: [[19.0, 0.0], [29.0, 0.0]],
            direction: LinearDirection::Horizontal,
            placement: [45.0, 12.0],
            nominal_mm: 10.0,
            mark: LinearMark::Plain,
            reference: false,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        });
        let mut strokes = Vec::new();
        let layout = horizontal.layout_holes_with_leaders(8, style, leaders, 0.25, &text_style, face, &mut strokes);
        assert_eq!(layout.extension_lines, 2);
        assert_eq!(layout.arrows.len(), 2);
        assert_eq!(layout.number.label.text, "8 отв. ⌀10");
        let shelf = strokes
            .iter()
            .filter_map(|s| match s.geometry {
                Geometry::Line { from, to }
                    if s.element == DrawingElement::DimensionLine && (from[1] - 12.0).abs() < 1e-9 && (to[1] - 12.0).abs() < 1e-9 =>
                {
                    Some((to[0] - from[0]).abs())
                }
                _ => None,
            })
            .fold(0.0_f64, f64::max);
        assert!((shelf - 40.0).abs() < 1e-9);
    }

    #[test]
    fn sheet_clearance_crosses_stroke_reports_text_obstruction() {
        let clearance = SheetClearance { anchor: [0.0, 0.0], sin: 0.0, cos: 1.0, bounds: [[0.0, 0.0], [10.0, 2.0]] };
        let stroke = |from, to| Stroke {
            element: DrawingElement::DimensionLine,
            geometry: Geometry::Line { from, to },
            width_mm: 0.25,
            dash_mm: &[],
            dash_phase_mm: 0.0,
            round_caps: false,
        };
        assert!(clearance.crosses_stroke(&stroke([-1.0, 1.0], [11.0, 1.0])));
        assert!(!clearance.crosses_stroke(&stroke([-1.0, 3.0], [11.0, 3.0])));
        assert!(!clearance.crosses_stroke(&stroke([12.0, 0.0], [12.0, 2.0])));
    }

    #[test]
    fn strokes_conflict_detects_crossings_and_collinear_overlap_but_not_touching_ends() {
        let stroke =
            |geometry| Stroke { element: DrawingElement::Contour, geometry, width_mm: 0.5, dash_mm: &[], dash_phase_mm: 0.0, round_caps: false };
        let line = |from, to| stroke(Geometry::Line { from, to });
        let horizontal = line([0.0, 0.0], [10.0, 0.0]);
        assert!(strokes_conflict(&horizontal, &line([5.0, -5.0], [5.0, 5.0])));
        assert!(strokes_conflict(&horizontal, &line([5.0, 0.0], [15.0, 0.0])));
        assert!(!strokes_conflict(&horizontal, &line([10.0, 0.0], [20.0, 0.0])));
        let circle = stroke(Geometry::Arc { center: [0.0, 0.0], radius_mm: 10.0, start_rad: 0.0, sweep_rad: std::f64::consts::TAU });
        assert!(strokes_conflict(&line([0.0, 0.0], [20.0, 0.0]), &circle));
        let quarter = stroke(Geometry::Arc { center: [0.0, 0.0], radius_mm: 10.0, start_rad: 0.0, sweep_rad: std::f64::consts::FRAC_PI_2 });
        assert!(strokes_conflict(&quarter, &circle));
        assert!(strokes_conflict(
            &quarter,
            &stroke(Geometry::Arc {
                center: [10.0, 0.0],
                radius_mm: 10.0,
                start_rad: std::f64::consts::FRAC_PI_2,
                sweep_rad: std::f64::consts::FRAC_PI_2
            })
        ));
    }

    #[test]
    fn arc_contours_cross_shelves_and_break_at_arrows() {
        use std::f64::consts::{FRAC_PI_2, TAU};
        assert!(segment_crosses_arc_interior([-2.0, 0.0], [2.0, 0.0], [0.0, 0.0], 1.0, 0.0, TAU));
        assert!(!segment_crosses_arc_interior([2.0, 0.0], [4.0, 0.0], [0.0, 0.0], 1.0, 0.0, TAU));
        assert!(!segment_crosses_arc_interior([-2.0, 0.0], [2.0, 0.0], [0.0, 0.0], 1.0, 0.0, FRAC_PI_2));
        assert!(segment_crosses_arc_interior([0.5, -2.0], [0.5, 2.0], [0.0, 0.0], 1.0, 0.0, FRAC_PI_2));

        let stroke = Stroke {
            element: DrawingElement::Contour,
            geometry: Geometry::Arc { center: [0.0, 0.0], radius_mm: 10.0, start_rad: 0.0, sweep_rad: TAU },
            width_mm: 0.5,
            dash_mm: &[],
            dash_phase_mm: 0.0,
            round_caps: false,
        };
        let arrow = ArrowClearance { tip: [8.0, 0.0], points: [[8.0, 0.0], [11.0, 1.0], [11.0, -1.0]] };
        let mut hidden = Vec::new();
        let mut fragments = Vec::new();
        break_around_arrows(stroke, &[arrow], &mut hidden, |fragment| fragments.push(fragment));
        assert!(!fragments.is_empty());
        let remaining: f64 = fragments
            .iter()
            .map(|fragment| match fragment.geometry {
                Geometry::Arc { sweep_rad, .. } => sweep_rad,
                _ => 0.0,
            })
            .sum();
        assert!(remaining > 0.0 && remaining < TAU, "arrow breaks the arc contour");
        let partial =
            Stroke { geometry: Geometry::Arc { center: [0.0, 0.0], radius_mm: 10.0, start_rad: -FRAC_PI_2 / 2.0, sweep_rad: FRAC_PI_2 }, ..stroke };
        let mut partial_fragments = Vec::new();
        break_around_arrows(partial, &[arrow], &mut hidden, |fragment| partial_fragments.push(fragment));
        let partial_remaining: f64 = partial_fragments
            .iter()
            .map(|fragment| match fragment.geometry {
                Geometry::Arc { sweep_rad, .. } => sweep_rad,
                _ => 0.0,
            })
            .sum();
        assert!(partial_remaining > 0.0 && partial_remaining < FRAC_PI_2, "arrow breaks a partial arc contour");
        let on_arc = SheetClearance { anchor: [10.0, 0.0], sin: 0.0, cos: 1.0, bounds: [[-0.2, -0.2], [0.2, 0.2]] };
        assert!(on_arc.crosses(&stroke, &mut Vec::new()));
        let inside = SheetClearance { anchor: [0.0, 0.0], sin: 0.0, cos: 1.0, bounds: [[-0.2, -0.2], [0.2, 0.2]] };
        assert!(!inside.crosses(&stroke, &mut Vec::new()));
    }

    #[test]
    fn preferred_label_offset_slides_the_number_inside_the_span() {
        let dimension = LinearDimension {
            anchors: [[10.0, 10.0], [50.0, 10.0]],
            direction: LinearDirection::Horizontal,
            placement: [30.0, 25.0],
            nominal_mm: 40.0,
            mark: LinearMark::Plain,
            reference: false,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let (_, centered) = layout(dimension);
        let shifted = LinearDimension {
            anchors: [[10.0, 10.0], [50.0, 10.0]],
            direction: LinearDirection::Horizontal,
            placement: [30.0, 25.0],
            nominal_mm: 40.0,
            mark: LinearMark::Plain,
            reference: false,
            label_offset: Some(6.0),
            number_placement: NumberPlacement::Auto,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let (_, moved) = layout(shifted);
        assert!((moved.anchor[0] - centered.anchor[0] - 6.0).abs() < 1e-9, "centered {:?}, moved {:?}", centered.anchor, moved.anchor);
        assert!((moved.anchor[1] - centered.anchor[1]).abs() < 1e-9);
        assert_eq!(moved.text, centered.text);
    }

    #[test]
    fn preferred_label_offset_extends_an_outside_dimension_line_to_the_number() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let text_style = TextStyle { bold: DimensionStyle::default().bold, ..TextStyle::gost_regular(3.5) };
        let face = fonts.resolve_style(&text_style).unwrap();
        let frame = SheetRect { x: -200.0, y: -200.0, w: 400.0, h: 400.0 };
        let dimension = LinearDimension {
            anchors: [[10.0, 10.0], [14.0, 10.0]],
            direction: LinearDirection::Horizontal,
            placement: [12.0, 20.0],
            nominal_mm: 4.0,
            mark: LinearMark::Plain,
            reference: false,
            label_offset: Some(12.0),
            number_placement: NumberPlacement::Auto,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let DimensionLayout { number, .. } =
            dimension.line().unwrap().layout([DimensionEnd::Arrow; 2], DimensionStyle::default(), 0.35, &text_style, face, &mut strokes);
        let own_end = strokes.len();
        let mut masks = Vec::new();
        let label = number.place(face, 0.35, frame, &[], &[], 0..own_end, &mut strokes, &mut masks).unwrap();
        let centre = label.anchor[0] + label.width_mm / 2.0;
        assert!((centre - 24.0).abs() < 1e-9, "label centre {centre}, anchor {:?}", label.anchor);
        assert_eq!(masks.len(), 1, "the number must not be blocked");
        let Geometry::Line { from, to } = strokes.last().unwrap().geometry else { panic!("expected an extension line") };
        assert!((from[1] - 20.0).abs() < 1e-9 && (to[1] - 20.0).abs() < 1e-9);
        assert!(from[0] > 14.0, "extension starts outside the arrow: {from:?}");
        assert!(to[0] >= label.anchor[0] + label.width_mm - 1e-9, "extension reaches the number: {to:?}, label {label:?}");
    }

    #[test]
    fn linear_number_priority_inside_then_continuation_then_shelf() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let text_style = TextStyle { bold: DimensionStyle::default().bold, ..TextStyle::gost_regular(3.5) };
        let face = fonts.resolve_style(&text_style).unwrap();
        let frame = SheetRect { x: -200.0, y: -200.0, w: 400.0, h: 400.0 };
        let dimension = |anchors, placement, nominal_mm| LinearDimension {
            anchors,
            direction: LinearDirection::Horizontal,
            placement,
            nominal_mm,
            mark: LinearMark::Plain,
            reference: false,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };

        // (1) The number fits on the dimension line: no continuation or shelf is added.
        let dim = dimension([[0.0, 10.0], [40.0, 10.0]], [20.0, 20.0], 40.0);
        let mut strokes = Vec::new();
        let DimensionLayout { number, .. } =
            dim.line().unwrap().layout([DimensionEnd::Arrow; 2], DimensionStyle::default(), 0.35, &text_style, face, &mut strokes);
        let own_end = strokes.len();
        let label = number.place(face, 0.35, frame, &[], &[], 0..own_end, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(label.style.angle_deg, 0.0);
        assert_eq!(strokes.len(), own_end, "inside the dimension line adds no strokes");

        // (2) It does not fit: the dimension line is extended (not a shelf).
        let dim = dimension([[10.0, 10.0], [18.0, 10.0]], [14.0, 12.0], 1234.56);
        let mut strokes = Vec::new();
        let DimensionLayout { number, .. } =
            dim.line().unwrap().layout([DimensionEnd::Arrow; 2], DimensionStyle::default(), 0.35, &text_style, face, &mut strokes);
        let own_end = strokes.len();
        let label = number.place(face, 0.35, frame, &[], &[], 0..own_end, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(label.text, "1234,56");
        assert_eq!(strokes.len(), own_end + 1, "continuation is one straight stroke, not a shelf");
        let Geometry::Line { from, to } = strokes[own_end].geometry else { panic!("expected continuation line") };
        assert_eq!(from, [18.0, 12.0]);
        assert_eq!(to[1], 12.0);
        assert!(to[0] > 18.0);

        // (3) Both continuation directions are occupied: fall back to a shelf.
        let dim = dimension([[0.0, 0.0], [10.0, 0.0]], [5.0, 8.0], 250.0);
        let mut strokes = Vec::new();
        let DimensionLayout { number, .. } = dim.line().unwrap().layout_with_prefix(
            "2×10=",
            [DimensionEnd::Arrow; 2],
            DimensionStyle::default(),
            0.35,
            &text_style,
            face,
            &mut strokes,
        );
        let own_end = strokes.len();
        let forbidden = [SheetRect { x: 14.0, y: -50.0, w: 60.0, h: 100.0 }, SheetRect { x: -74.0, y: -50.0, w: 60.0, h: 100.0 }];
        let label = number.place(face, 0.35, frame, &[], &forbidden, 0..own_end, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(label.style.angle_deg, 0.0);
        assert_eq!(strokes.len(), own_end + 2, "shelf leader and shelf are added");
        let Geometry::Line { from, to } = strokes[own_end].geometry else { panic!("expected shelf leader") };
        assert_eq!(from, [5.0, 8.0], "shelf attaches to the line middle");
        let Geometry::Line { from: shelf_from, to: shelf_to } = strokes[own_end + 1].geometry else { panic!("expected shelf line") };
        assert_eq!(shelf_from, to);
        assert_eq!(shelf_from[1], shelf_to[1]);
    }

    #[test]
    fn continuation_prefers_the_side_with_more_room() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let text_style = TextStyle { bold: DimensionStyle::default().bold, ..TextStyle::gost_regular(3.5) };
        let face = fonts.resolve_style(&text_style).unwrap();
        let dim = LinearDimension {
            anchors: [[10.0, 10.0], [18.0, 10.0]],
            direction: LinearDirection::Horizontal,
            placement: [14.0, 12.0],
            nominal_mm: 1234.56,
            mark: LinearMark::Plain,
            reference: false,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let DimensionLayout { number, .. } =
            dim.line().unwrap().layout([DimensionEnd::Arrow; 2], DimensionStyle::default(), 0.35, &text_style, face, &mut strokes);
        let own_end = strokes.len();
        let label_width = number.label.width_mm;
        let style = DimensionStyle::default();
        let total_run = style.outside_text_offset(text_style.height_mm) + label_width + style.outside_line_overrun(text_style.height_mm);
        let right_end = 18.0 + total_run;
        // Both directions fit, but the right extension almost touches the frame.
        let frame = SheetRect { x: -100.0, y: -100.0, w: right_end + 0.5 + 100.0, h: 200.0 };
        let label = number.place(face, 0.35, frame, &[], &[], 0..own_end, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(strokes.len(), own_end + 1);
        let Geometry::Line { from, to } = strokes[own_end].geometry else { panic!("expected continuation line") };
        assert_eq!(from, [10.0, 12.0], "the roomier left side must be chosen");
        assert!(to[0] < 10.0);
        assert!(label.anchor[0] < 10.0);
    }

    #[test]
    fn radius_number_priority_inside_then_continuation_then_shelf() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let text_style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&text_style).unwrap();
        let frame = SheetRect { x: -100.0, y: -100.0, w: 200.0, h: 200.0 };
        let radius = |radius_mm, placement| RadiusLine {
            center: [0.0, 0.0],
            radius_mm,
            direction: [0.0, 1.0],
            placement,
            nominal_mm: 123.45,
            line_style: RadiusStyle::Center,
            corner: None,
            sphere: SpherePrefix::None,
            role: Default::default(),
            qualifier: Default::default(),
            reference: false,
            tolerance: None,
        };

        // (1) Fits along the radial line inside the arc.
        let mut strokes = Vec::new();
        let layout = radius(40.0, [0.0, 20.0]).layout(DimensionStyle::default(), 0.25, &text_style, face, &mut strokes);
        let own_end = strokes.len();
        let label = layout.number.place(face, 0.25, frame, &[], &[], 0..own_end, &mut strokes, &mut Vec::new()).unwrap();
        assert!((label.style.angle_deg - 90.0).abs() < 1e-9);
        assert_eq!(strokes.len(), own_end, "a fitting radius number adds nothing");

        // (2) Does not fit inside: the radial line is continued outward, not a shelf.
        let mut strokes = Vec::new();
        let layout = radius(10.0, [0.0, 5.0]).layout(DimensionStyle::default(), 0.25, &text_style, face, &mut strokes);
        let own_end = strokes.len();
        let label = layout.number.place(face, 0.25, frame, &[], &[], 0..own_end, &mut strokes, &mut Vec::new()).unwrap();
        assert!((label.style.angle_deg - 90.0).abs() < 1e-9, "radius continuation stays along the radial line");
        assert_eq!(strokes.len(), own_end + 1, "one continuation line, no shelf");
        let Geometry::Line { from, to } = strokes[own_end].geometry else { panic!("expected radial continuation") };
        assert!((from[0] - 0.0).abs() < 1e-9 && (from[1] - 10.0).abs() < 1e-9);
        assert!(to[1] > 10.0);

        // (3) Both continuation directions are occupied: fall back to a horizontal shelf.
        let mut strokes = Vec::new();
        let layout = radius(10.0, [0.0, 5.0]).layout(DimensionStyle::default(), 0.25, &text_style, face, &mut strokes);
        let own_end = strokes.len();
        let forbidden = [SheetRect { x: -30.0, y: 11.0, w: 60.0, h: 60.0 }, SheetRect { x: -30.0, y: -60.0, w: 60.0, h: 59.0 }];
        let label = layout.number.place(face, 0.25, frame, &[], &forbidden, 0..own_end, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(label.style.angle_deg, 0.0, "shelf number is horizontal");
        let Geometry::Line { from, to } = strokes[own_end].geometry else { panic!("expected horizontal shelf") };
        assert_eq!(from[1], to[1]);
    }

    #[test]
    fn diameter_continuation_prefers_the_open_side() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let text_style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&text_style).unwrap();
        let dimension = DiameterLine::Inside {
            center: [0.0, 0.0],
            radius_mm: 10.0,
            direction: [1.0, 0.0],
            placement: [30.0, 0.0],
            nominal_mm: 20.0,
            reference: false,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let layout = dimension.layout(SpherePrefix::None, DimensionStyle::default(), 0.25, &text_style, face, &mut strokes);
        let own_end = strokes.len();
        let style = DimensionStyle::default();
        let total_run =
            style.outside_text_offset(text_style.height_mm) + layout.number.label.width_mm + style.outside_line_overrun(text_style.height_mm);
        let end_d = 30.0_f64.max(10.0 + total_run);
        let frame = SheetRect { x: -100.0, y: -100.0, w: end_d + 0.5 + 100.0, h: 200.0 };
        let label = layout.number.place(face, 0.25, frame, &[], &[], 0..own_end, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(strokes.len(), own_end + 1);
        let Geometry::Line { from, to } = strokes[own_end].geometry else { panic!("expected diameter continuation") };
        assert_eq!(from, [-10.0, 0.0], "the open left side must be chosen");
        assert!(to[0] <= -end_d + 1e-9);
        assert!(label.anchor[0] < 0.0);
    }

    #[test]
    fn continuation_breaks_obstacle_tie_using_frame_margin() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let text_style = TextStyle { bold: DimensionStyle::default().bold, ..TextStyle::gost_regular(3.5) };
        let face = fonts.resolve_style(&text_style).unwrap();
        let dim = LinearDimension {
            anchors: [[10.0, 10.0], [18.0, 10.0]],
            direction: LinearDirection::Horizontal,
            placement: [14.0, 12.0],
            nominal_mm: 1234.56,
            mark: LinearMark::Plain,
            reference: false,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let DimensionLayout { number, .. } =
            dim.line().unwrap().layout([DimensionEnd::Arrow; 2], DimensionStyle::default(), 0.35, &text_style, face, &mut strokes);
        let own_end = strokes.len();
        let style = DimensionStyle::default();
        let total_run = style.outside_text_offset(text_style.height_mm) + number.label.width_mm + style.outside_line_overrun(text_style.height_mm);
        let right_end = 18.0 + total_run;
        // A horizontal part contour below gives both sides identical finite obstacle clearance,
        // so the tight right frame margin must still steer the continuation to the left.
        let solid = [line_stroke([-100.0, 0.0], [100.0, 0.0], 0.5)];
        let frame = SheetRect { x: -100.0, y: -100.0, w: right_end + 0.5 + 100.0, h: 200.0 };
        let label = number.place(face, 0.35, frame, &solid, &[], 0..own_end, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(strokes.len(), own_end + 1);
        let Geometry::Line { from, to } = strokes[own_end].geometry else { panic!("expected continuation line") };
        assert_eq!(from, [10.0, 12.0], "frame tie-breaker must pick the roomier left side");
        assert!(to[0] < 10.0);
        assert!(label.anchor[0] < 10.0);
    }

    #[test]
    fn shelf_stays_at_closest_unobstructed_level() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let text_style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&text_style).unwrap();
        let frame = SheetRect { x: -100.0, y: -100.0, w: 200.0, h: 200.0 };
        let radius = RadiusLine {
            center: [0.0, 0.0],
            radius_mm: 10.0,
            direction: [0.0, 1.0],
            placement: [0.0, 5.0],
            nominal_mm: 123.45,
            line_style: RadiusStyle::Center,
            corner: None,
            sphere: SpherePrefix::None,
            role: Default::default(),
            qualifier: Default::default(),
            reference: false,
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let layout = radius.layout(DimensionStyle::default(), 0.25, &text_style, face, &mut strokes);
        let own_end = strokes.len();
        // Block both radial continuations (upward and vertical-left downward) while leaving
        // rightward shelves at levels 0..=3 open; a solid contour above gives deeper levels
        // larger obstacle clearance than level 0.
        let forbidden = [SheetRect { x: -30.0, y: 11.0, w: 60.0, h: 60.0 }, SheetRect { x: -10.0, y: -40.0, w: 9.5, h: 39.5 }];
        let solid = [line_stroke([-50.0, 8.0], [50.0, 8.0], 0.5)];
        let _label = layout.number.place(face, 0.25, frame, &solid, &forbidden, 0..own_end, &mut strokes, &mut Vec::new()).unwrap();
        let Geometry::Line { from, to } = strokes[own_end].geometry else { panic!("expected horizontal shelf at level 0") };
        assert!((from[1] - 0.0).abs() < 1e-9 && (to[1] - 0.0).abs() < 1e-9, "shelf must stay at level 0 (y=0), got {from:?}..{to:?}");
        assert_eq!(strokes.len(), own_end + 1, "level 0 attaches directly without an extra radial leader");
    }

    #[test]
    fn broken_diameter_alternate_continuation_starts_tight_to_break_end() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let text_style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&text_style).unwrap();
        let frame = SheetRect { x: -100.0, y: -100.0, w: 200.0, h: 200.0 };
        let dim = DiameterLine::Broken {
            center: [0.0, 0.0],
            radius_mm: 40.0,
            direction: [1.0, 0.0],
            placement: [50.0, 0.0],
            nominal_mm: 80.0,
            reference: false,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let style = DimensionStyle::default();
        let layout = dim.layout(SpherePrefix::None, style, 0.25, &text_style, face, &mut strokes);
        let own_end = strokes.len();
        // Block the preferred right side so the alternate continuation past the break end is used.
        let forbidden = [SheetRect { x: 40.5, y: -30.0, w: 60.0, h: 60.0 }];
        let label = layout.number.place(face, 0.25, frame, &[], &forbidden, 0..own_end, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(strokes.len(), own_end + 1);
        let Geometry::Line { from, to } = strokes[own_end].geometry else { panic!("expected alternate continuation line") };
        let past = style.broken_past_center().min(40.0 * 0.5);
        assert!((from[0] + past).abs() < 1e-9, "alternate continuation must start at break_end (-{past}), got {from:?}");
        assert!(to[0] < from[0]);
        let right_edge_of_text = label.anchor[0] + label.width_mm;
        assert!(
            (from[0] - right_edge_of_text) < style.outside_text_offset(text_style.height_mm) + 1.0,
            "label must sit right next to break_end without a radius-past gap: from={from:?}, text_right={right_edge_of_text}"
        );
    }

    #[test]
    fn shaded_sector_dimension_skips_line_and_continuation_for_horizontal_shelf() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let text_style = TextStyle { bold: DimensionStyle::default().bold, ..TextStyle::gost_regular(3.5) };
        let face = fonts.resolve_style(&text_style).unwrap();
        let frame = SheetRect { x: -100.0, y: -100.0, w: 200.0, h: 200.0 };
        // Direction at -70° (inside the GOST 2.307-2011 fig. 32 shaded sector): must skip both
        // inside placement and line continuation and place the number horizontally on a shelf.
        let (sin, cos) = libm::sincos((-70.0_f64).to_radians());
        let len = 13.14;
        let dim = LinearDimension {
            anchors: [[0.0, 0.0], [len * cos, len * sin]],
            direction: LinearDirection::Aligned,
            placement: [10.0, 0.0],
            nominal_mm: len,
            mark: LinearMark::Plain,
            reference: false,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            role: Default::default(),
            qualifier: Default::default(),
            tolerance: None,
        };
        let mut strokes = Vec::new();
        let DimensionLayout { number, .. } =
            dim.line().unwrap().layout([DimensionEnd::Arrow; 2], DimensionStyle::default(), 0.35, &text_style, face, &mut strokes);
        let own_end = strokes.len();
        let label = number.place(face, 0.35, frame, &[], &[], 0..own_end, &mut strokes, &mut Vec::new()).unwrap();
        assert_eq!(label.style.angle_deg, 0.0, "shaded-sector dimension must be horizontal on a shelf");
        let Geometry::Line { from, to } = strokes.last().unwrap().geometry else { panic!("expected horizontal shelf") };
        assert!((from[1] - to[1]).abs() < 1e-9, "shelf must be horizontal: {from:?}..{to:?}");
    }

    #[test]
    fn qualifier_and_reference_marks_render_on_all_dimension_types() {
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let text_style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&text_style).unwrap();
        let dim_style = DimensionStyle::default();
        let marks = DimensionLabelStyle::default();
        let label = |layout: DimensionLayout| layout.number.into_label().text;

        let mut strokes = Vec::new();
        let linear = LinearDimension {
            anchors: [[0.0, 0.0], [25.0, 0.0]],
            direction: LinearDirection::Horizontal,
            placement: [0.0, 10.0],
            nominal_mm: 25.0,
            mark: LinearMark::Plain,
            reference: false,
            role: DimensionRole::Overall,
            qualifier: DimensionQualifier::Approximate,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            tolerance: None,
        };
        let line = linear.line().unwrap();
        assert_eq!(
            label(line.layout_with_note_styled(None, [DimensionEnd::Arrow; 2], dim_style, 0.35, &text_style, face, &mut strokes, &marks)),
            "≈25"
        );

        let angular = AngularLine {
            center: [0.0; 2],
            radius_mm: 30.0,
            start_rad: 0.0,
            sweep_rad: std::f64::consts::FRAC_PI_4,
            extensions_from: [0.0; 2],
            from_zero: false,
            reference: false,
            role: DimensionRole::Working,
            qualifier: DimensionQualifier::Approximate,
            tolerance: None,
        };
        assert_eq!(label(angular.layout_with_prefix_and_note_styled("", None, dim_style, 0.35, &text_style, face, &mut strokes, &marks)), "≈45°");

        let arc = ArcLengthLine {
            center: [0.0; 2],
            radius_mm: 20.0,
            source_radius_mm: 10.0,
            start_rad: 0.0,
            sweep_rad: 1.0,
            nominal_mm: 25.0,
            concentric: false,
            reference: false,
            role: DimensionRole::Working,
            qualifier: DimensionQualifier::Approximate,
            tolerance: None,
        };
        assert_eq!(label(arc.layout_with_note_styled(None, dim_style, 0.35, &text_style, face, &mut strokes, &marks)), "≈25");

        let radius = RadiusLine {
            center: [0.0; 2],
            radius_mm: 10.0,
            direction: [1.0, 0.0],
            placement: [15.0, 5.0],
            nominal_mm: 10.0,
            line_style: RadiusStyle::Short,
            corner: None,
            sphere: SpherePrefix::None,
            reference: false,
            role: DimensionRole::Working,
            qualifier: DimensionQualifier::Approximate,
            tolerance: None,
        };
        assert_eq!(label(radius.layout_with_note_styled(None, dim_style, 0.35, &text_style, face, &mut strokes, &marks)), "≈R10");

        let diameter = DiameterLine::Inside {
            center: [0.0; 2],
            radius_mm: 12.5,
            direction: [1.0, 0.0],
            placement: [20.0, 10.0],
            nominal_mm: 25.0,
            reference: false,
            role: DimensionRole::Working,
            qualifier: DimensionQualifier::Approximate,
            tolerance: None,
        };
        assert_eq!(
            label(diameter.layout_with_note_styled(SpherePrefix::None, None, dim_style, 0.35, &text_style, face, &mut strokes, &marks)),
            "≈⌀25"
        );

        let chamfer = ChamferCallout {
            tip: [10.0, 10.0],
            placement: [20.0, 20.0],
            leg_mm: 2.0,
            reference: false,
            role: DimensionRole::Working,
            qualifier: DimensionQualifier::Approximate,
            tolerance: None,
        };
        assert_eq!(label(chamfer.layout_with_note_styled(None, dim_style, 0.35, &text_style, face, &mut strokes, &marks)), "≈2×45°");

        let rect = RectSectionLine {
            tip: [10.0, 10.0],
            placement: [20.0, 20.0],
            first_side_mm: 10.0,
            second_side_mm: 20.0,
            reference: false,
            role: DimensionRole::Working,
            qualifier: DimensionQualifier::Approximate,
            tolerance: None,
        };
        assert_eq!(label(rect.layout_with_note_styled(None, dim_style, 0.35, &text_style, face, &mut strokes, &marks)), "≈10×20");

        let slope = SlopeLine {
            tip: [0.0, 0.0],
            placement: [20.0, 10.0],
            gradient: 0.05,
            rises_right: true,
            baseline: None,
            reference: false,
            role: DimensionRole::Working,
            qualifier: DimensionQualifier::Approximate,
        };
        if let Some(layout) = slope.layout_with_note_styled(SlopeFormat::Ratio, None, dim_style, 0.35, &text_style, face, &mut strokes, &marks) {
            let slope_text = label(layout);
            assert!(slope_text.contains('≈') && slope_text.contains("1:20"), "slope approximate qualifier: {slope_text}");
        }

        let reference = LinearDimension { reference: true, qualifier: DimensionQualifier::None, ..linear.clone() };
        assert_eq!(
            label(reference.line().unwrap().layout_with_note_styled(
                None,
                [DimensionEnd::Arrow; 2],
                dim_style,
                0.35,
                &text_style,
                face,
                &mut strokes,
                &marks
            )),
            "25*"
        );
        let mut all_marks = marks.clone();
        all_marks.all_dimensions_reference = true;
        assert_eq!(
            label(reference.line().unwrap().layout_with_note_styled(
                None,
                [DimensionEnd::Arrow; 2],
                dim_style,
                0.35,
                &text_style,
                face,
                &mut strokes,
                &all_marks
            )),
            "25"
        );
        let tool = LinearDimension { qualifier: DimensionQualifier::ToolControlled, ..linear.clone() };
        assert_eq!(
            label(tool.line().unwrap().layout_with_note_styled(
                None,
                [DimensionEnd::Arrow; 2],
                dim_style,
                0.35,
                &text_style,
                face,
                &mut strokes,
                &marks
            )),
            "25*"
        );
        let fitting = LinearDimension { qualifier: DimensionQualifier::FittingAllowance, ..linear.clone() };
        assert_eq!(
            label(fitting.line().unwrap().layout_with_note_styled(
                None,
                [DimensionEnd::Arrow; 2],
                dim_style,
                0.35,
                &text_style,
                face,
                &mut strokes,
                &marks
            )),
            "25*"
        );
        assert_eq!(
            label(reference.line().unwrap().layout_with_note_styled(
                Some("*"),
                [DimensionEnd::Arrow; 2],
                dim_style,
                0.35,
                &text_style,
                face,
                &mut strokes,
                &marks
            )),
            "25*"
        );
    }

    #[test]
    fn surface_link_defaults_and_serde_names() {
        assert_eq!(SurfaceLink::default(), SurfaceLink::Unspecified);
        assert!(SurfaceLink::Unspecified.is_unspecified());
        assert!(!SurfaceLink::MachinedToUnmachined.is_unspecified());
        let links = [
            (SurfaceLink::Unspecified, "\"unspecified\""),
            (SurfaceLink::MachinedToMachined, "\"machined_to_machined\""),
            (SurfaceLink::UnmachinedToUnmachined, "\"unmachined_to_unmachined\""),
            (SurfaceLink::MachinedToUnmachined, "\"machined_to_unmachined\""),
        ];
        for (link, name) in links {
            let encoded = serde_json::to_string(&link).unwrap();
            assert_eq!(encoded, name);
            assert_eq!(serde_json::from_str::<SurfaceLink>(&encoded).unwrap(), link);
        }
    }
}

#[cfg(test)]
mod tolerance_integration_tests {
    use super::*;
    use crate::font::FontStore;
    use crate::sheet::{SheetLayout, TableTemplate, ToleranceStyle};
    use crate::tolerance::{AngularDeviation, AngularUnit, FitDisplayMode, FitPart, LimitBound};
    use std::collections::BTreeMap;

    fn fonts() -> FontStore {
        FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap()
    }

    fn linear(nominal_mm: f64, tolerance: Option<DimensionTolerance>) -> LinearDimension {
        LinearDimension {
            anchors: [[0.0, 0.0], [50.0, 0.0]],
            direction: LinearDirection::Horizontal,
            placement: [0.0, 12.0],
            nominal_mm,
            mark: LinearMark::Plain,
            reference: false,
            role: DimensionRole::Working,
            qualifier: DimensionQualifier::None,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            tolerance,
        }
    }

    #[test]
    fn linear_without_tolerance_stays_identical_and_with_tolerance_adds_block() {
        let fonts = fonts();
        let text_style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&text_style).unwrap();
        let frame = SheetRect { x: -100.0, y: -100.0, w: 200.0, h: 200.0 };
        let plain = linear(50.0, None);
        let mut strokes = Vec::new();
        let layout = plain.line().unwrap().layout([DimensionEnd::Arrow; 2], DimensionStyle::default(), 0.35, &text_style, face, &mut strokes);
        assert_eq!(layout.number.label.text, "50");
        let plain_width = layout.number.label.width_mm;
        assert!((plain_width - face.measure_width_mm("50", 3.5, 1.0)).abs() < 1e-12);
        let mut masks = Vec::new();
        let mut texts = Vec::new();
        let mut marks = strokes.clone();
        let label = layout.number.place_with_texts(face, 0.35, frame, &[], &[], 0..usize::MAX, &mut marks, &mut masks, &mut texts).unwrap();
        assert_eq!(label.text, "50");
        assert!(texts.is_empty(), "no extra tolerance fragments without tolerance");

        let with = linear(
            50.0,
            Some(DimensionTolerance::Field {
                field: "H11".into(),
                show_numeric_in_parens: true,
                letter_nominal: false,
                upper_mm: None,
                lower_mm: None,
                ledge: false,
                dependent_mmc: false,
            }),
        );
        let mut strokes2 = Vec::new();
        let layout2 = with.line().unwrap().layout([DimensionEnd::Arrow; 2], DimensionStyle::default(), 0.35, &text_style, face, &mut strokes2);
        assert_eq!(layout2.number.label.text, "50");
        assert!(layout2.number.label.width_mm > plain_width);
        let mut masks2 = Vec::new();
        let mut texts2 = Vec::new();
        let mut marks2 = strokes2.clone();
        let label2 = layout2.number.place_with_texts(face, 0.35, frame, &[], &[], 0..usize::MAX, &mut marks2, &mut masks2, &mut texts2).unwrap();
        assert_eq!(label2.text, "50");
        let combined: String = std::iter::once(label2.text.as_str()).chain(texts2.iter().map(|t| t.text.as_str())).collect();
        assert!(combined.contains("H11"));
        assert!(combined.contains("+0,16"));
        assert_eq!(texts2.iter().filter(|t| !t.text.is_empty()).count(), 2);
        assert_eq!(masks2.len(), 1);
        assert!(masks2[0].bounds_rect().w > plain_width);
    }

    #[test]
    fn narrow_linear_tolerance_goes_to_shelf_and_avoids_forbidden_rect() {
        let fonts = fonts();
        let text_style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&text_style).unwrap();
        let frame = SheetRect { x: -100.0, y: -100.0, w: 200.0, h: 200.0 };
        let mut dim = linear(5.0, Some(DimensionTolerance::Limits { upper_mm: 0.025, lower_mm: -0.015, dependent_mmc: false }));
        dim.anchors = [[0.0, 0.0], [5.0, 0.0]];
        let mut strokes = Vec::new();
        let layout = dim.line().unwrap().layout([DimensionEnd::Arrow; 2], DimensionStyle::default(), 0.35, &text_style, face, &mut strokes);
        assert!(layout.number.label.width_mm > 5.0, "block wider than the dimension span");
        let before = strokes.len();
        let forbidden = [SheetRect { x: 1.0, y: 10.0, w: 4.0, h: 4.0 }];
        let mut masks = Vec::new();
        let mut texts = Vec::new();
        let label = layout.number.place_with_texts(face, 0.35, frame, &[], &forbidden, 0..usize::MAX, &mut strokes, &mut masks, &mut texts).unwrap();
        assert_eq!(label.text, "5");
        assert!(texts.len() >= 2, "two-level deviations placed with the number");
        assert!(strokes.len() > before, "shelf/leader strokes added for the widened block");
        assert!(!masks.is_empty());
    }

    #[test]
    fn angular_radius_diameter_chamfer_and_arc_support_tolerance() {
        let fonts = fonts();
        let text_style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&text_style).unwrap();
        let frame = SheetRect { x: -100.0, y: -100.0, w: 200.0, h: 200.0 };
        let place = |number: DimensionNumber, strokes: &mut Vec<Stroke<'static>>| -> (PlacedText, Vec<PlacedText>) {
            let mut texts = Vec::new();
            let label = number.place_with_texts(face, 0.25, frame, &[], &[], 0..usize::MAX, strokes, &mut Vec::new(), &mut texts).unwrap();
            (label, texts)
        };

        let angular = AngularLine {
            center: [0.0, 0.0],
            radius_mm: 20.0,
            start_rad: 0.0,
            sweep_rad: std::f64::consts::FRAC_PI_4,
            extensions_from: [0.0, 0.0],
            from_zero: false,
            reference: false,
            role: DimensionRole::Working,
            qualifier: DimensionQualifier::None,
            tolerance: Some(DimensionTolerance::Angular {
                symmetric: Some(AngularDeviation::new(30.0, AngularUnit::Minute)),
                upper: None,
                lower: None,
                dependent_mmc: false,
            }),
        };
        let mut strokes = Vec::new();
        let layout = angular.layout(DimensionStyle::default(), 0.25, &text_style, face, &mut strokes);
        assert_eq!(layout.number.label.text, "45°");
        let (label, extra) = place(layout.number, &mut strokes);
        assert_eq!(label.text, "45°");
        assert!(extra.iter().any(|t| t.text == "±30′"));

        let radius = RadiusLine {
            center: [0.0, 0.0],
            radius_mm: 10.0,
            direction: [1.0, 0.0],
            placement: [5.0, 1.0],
            nominal_mm: 10.0,
            line_style: RadiusStyle::Short,
            corner: None,
            sphere: SpherePrefix::None,
            reference: false,
            role: DimensionRole::Working,
            qualifier: DimensionQualifier::None,
            tolerance: Some(DimensionTolerance::Limits { upper_mm: 0.1, lower_mm: -0.1, dependent_mmc: false }),
        };
        let mut strokes = Vec::new();
        let layout = radius.layout(DimensionStyle::default(), 0.25, &text_style, face, &mut strokes);
        assert_eq!(layout.number.label.text, "R10");
        let (label, extra) = place(layout.number, &mut strokes);
        assert_eq!(label.text, "R10");
        assert!(extra.iter().any(|t| t.text == "±0,1"));

        let diameter = DiameterLine::Inside {
            center: [0.0, 0.0],
            radius_mm: 15.0,
            direction: [1.0, 0.0],
            placement: [5.0, 2.0],
            nominal_mm: 30.0,
            reference: false,
            role: DimensionRole::Working,
            qualifier: DimensionQualifier::None,
            tolerance: Some(DimensionTolerance::Limits { upper_mm: 0.05, lower_mm: 0.0, dependent_mmc: false }),
        };
        let mut strokes = Vec::new();
        let layout = diameter.layout(SpherePrefix::None, DimensionStyle::default(), 0.25, &text_style, face, &mut strokes);
        assert!(layout.number.label.text.starts_with('⌀'));
        let (_, extra) = place(layout.number, &mut strokes);
        assert!(extra.iter().any(|t| t.text == "+0,05"));

        let chamfer = ChamferCallout {
            tip: [0.0, 0.0],
            placement: [15.0, 12.0],
            leg_mm: 2.0,
            reference: false,
            role: DimensionRole::Working,
            qualifier: DimensionQualifier::None,
            tolerance: Some(DimensionTolerance::Symmetric { value_mm: 0.1, dependent_mmc: false }),
        };
        let mut strokes = Vec::new();
        let layout = chamfer.layout(DimensionStyle::default(), 0.25, &text_style, face, &mut strokes);
        assert_eq!(layout.number.label.text, "2×45°");
        let (_, extra) = place(layout.number, &mut strokes);
        assert!(extra.iter().any(|t| t.text == "±0,1"));

        let arc = ArcLengthLine {
            center: [0.0, 0.0],
            radius_mm: 20.0,
            source_radius_mm: 20.0,
            start_rad: 0.0,
            sweep_rad: 0.5,
            nominal_mm: 10.0,
            concentric: false,
            reference: false,
            role: DimensionRole::Working,
            qualifier: DimensionQualifier::None,
            tolerance: Some(DimensionTolerance::LimitBound { bound: LimitBound::Max, dependent_mmc: false }),
        };
        let mut strokes = Vec::new();
        let layout = arc.layout(DimensionStyle::default(), 0.25, &text_style, face, &mut strokes);
        assert_eq!(layout.number.label.text, "10");
        let (_, extra) = place(layout.number, &mut strokes);
        assert!(extra.iter().any(|t| t.text.trim() == "max"));
    }

    #[test]
    fn fit_block_places_with_fraction_and_exports_pdf() {
        let fonts = fonts();
        let text_style = TextStyle::gost_regular(3.5);
        let face = fonts.resolve_style(&text_style).unwrap();
        let frame = SheetRect { x: 0.0, y: 0.0, w: 210.0, h: 297.0 };
        let dim = LinearDimension {
            tolerance: Some(DimensionTolerance::Fit {
                hole: FitPart::field("H11"),
                shaft: FitPart::field("d11"),
                mode: FitDisplayMode::FractionFields,
                dependent_mmc: true,
            }),
            placement: [0.0, 40.0],
            anchors: [[20.0, 0.0], [70.0, 0.0]],
            ..linear(50.0, None)
        };
        let mut strokes = Vec::new();
        let layout = dim.line().unwrap().layout([DimensionEnd::Arrow; 2], DimensionStyle::default(), 0.35, &text_style, face, &mut strokes);
        let mut texts = Vec::new();
        let label = layout.number.place_with_texts(face, 0.35, frame, &[], &[], 0..usize::MAX, &mut strokes, &mut Vec::new(), &mut texts).unwrap();
        assert_eq!(label.text, "50");
        let combined: String = std::iter::once(label.text.as_str()).chain(texts.iter().map(|t| t.text.as_str())).collect();
        assert!(combined.contains("H11") && combined.contains("d11") && combined.ends_with('Ⓜ'));
        assert!(strokes.iter().any(|stroke| matches!(stroke.geometry, Geometry::Line { .. })));
        let mut sheet_texts = vec![label];
        sheet_texts.extend(texts);
        let sheet = SheetLayout {
            pdf: Default::default(),
            colors: BTreeMap::new(),
            format: "A4".into(),
            size_mm: [210.0, 297.0],
            origin_x_mm: 0.0,
            frame,
            lines: Vec::new(),
            texts: sheet_texts,
            hash: [0; 32],
        };
        let _ =
            TableTemplate { columns_mm: vec![], rows_mm: vec![], header_rows: 0, auto_merge: false, thin_h: vec![], thin_v: vec![], cells: vec![] };
        let pdf = crate::pdf::export(&[crate::pdf::Page { sheet: &sheet, strokes: &strokes }], &fonts).unwrap();
        assert!(String::from_utf8_lossy(&pdf[..4]) == "%PDF");
        let again = crate::pdf::export(&[crate::pdf::Page { sheet: &sheet, strokes: &strokes }], &fonts).unwrap();
        assert_eq!(pdf, again);
        let _ = ToleranceStyle::default();
    }

    #[test]
    fn tolerance_style_defaults_without_breaking_existing_standard_json() {
        let style: ToleranceStyle = serde_json::from_str("{}").unwrap();
        assert_eq!(style, ToleranceStyle::default());
        assert_eq!(style.deviation_font_scale, 0.7);
        assert_eq!(style.min_deviation_height_mm, 2.5);
        assert!(!style.fit_style_linear);
        assert!(!style.default_show_numeric_in_parens);
        assert!(style.trailing_zero_alignment);
        assert!(style.omit_zero_deviation);
        assert_eq!(style.default_general_tolerance.record_text(), "Общие допуски по ГОСТ 30893.1: H14, h14, ±IT14/2");
        assert!(style.valid());
        let invalid = ToleranceStyle { deviation_font_scale: 0.1, ..style.clone() };
        assert!(!invalid.valid());
        assert!(serde_json::from_str::<ToleranceStyle>(r#"{"deviation_font_scale":0.5}"#).unwrap().valid());
        assert!(serde_json::from_str::<ToleranceStyle>(r#"{"bogus":true}"#).is_err());
    }
}
