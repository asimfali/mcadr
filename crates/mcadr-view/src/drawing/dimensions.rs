use egui::Pos2;
use mcadr_brep::TopoId;
use mcadr_drawing::dimension::{
    DiameterStyle, DimensionQualifier, DimensionRole, LinearDirection, NumberPlacement, RadiusStyle, SlopeFormat, SpherePrefix,
};
use mcadr_drawing::pdf::Geometry;
use mcadr_drawing::sheet::SmartDimensionRules;
use mcadr_model::drawing::DrawingPage;
use mcadr_model::drawing::dimensions::{
    Anchor, AnchorKind, AngularDimension, ArcLengthDimension, ChamferDimension, DiameterDimension, DimensionView, DrawingAnnotation,
    DrawingDimension, HoleGroupCandidate, HoleGroupKind, RadiusAnchor, RadiusDimension, RectSectionDimension, SlopeDimension,
};

use super::smart_dimension::{DimensionCandidate, SmartTarget, discover_targets, fallback_cursor, resolve_candidates, rules_for_page};
use super::{DrawingView, SELECTED, arc_points, path_distance_sq};

const GROUP_HIGHLIGHT: egui::Color32 = egui::Color32::from_rgb(0x28, 0x99, 0x70);

pub(super) const PICK_RADIUS_SQ: f32 = 100.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Smart,
    Linear(LinearDirection),
    Angular,
    ArcLength,
    Radius(RadiusStyle),
    SharedRadius,
    Diameter(DiameterStyle),
    Chamfer,
    RectSection,
    Slope(SlopeFormat),
}

const MODES: [Mode; 13] = [
    Mode::Smart,
    Mode::Linear(LinearDirection::Horizontal),
    Mode::Linear(LinearDirection::Vertical),
    Mode::Linear(LinearDirection::Aligned),
    Mode::Angular,
    Mode::ArcLength,
    Mode::Radius(RadiusStyle::Short),
    Mode::SharedRadius,
    Mode::Diameter(DiameterStyle::Inside),
    Mode::Slope(SlopeFormat::Ratio),
    Mode::Slope(SlopeFormat::Taper),
    Mode::Chamfer,
    Mode::RectSection,
];

impl Mode {
    fn of(dimension: &DrawingAnnotation) -> Self {
        match dimension {
            DrawingAnnotation::Linear(d) => Mode::Linear(d.direction),
            DrawingAnnotation::Angular(_) => Mode::Angular,
            DrawingAnnotation::ArcLength(_) => Mode::ArcLength,
            DrawingAnnotation::Radius(d) if d.shared_arcs.is_empty() => Mode::Radius(d.line_style),
            DrawingAnnotation::Radius(_) => Mode::SharedRadius,
            DrawingAnnotation::Diameter(d) => Mode::Diameter(d.diameter_style),
            DrawingAnnotation::Chamfer(_) => Mode::Chamfer,
            DrawingAnnotation::RectSection(_) => Mode::RectSection,
            DrawingAnnotation::Slope(d) => Mode::Slope(d.format),
            // Leader and roughness annotations have their own tools (stages 4.4 and 6).
            DrawingAnnotation::Leader(_) | DrawingAnnotation::Roughness(_) => Mode::Smart,
        }
    }

    fn label(self, i18n: &crate::i18n::I18n) -> &str {
        match self {
            Mode::Smart => i18n.t("drawing-dimension-smart", "Dimension"),
            Mode::Linear(LinearDirection::Horizontal) => i18n.t("drawing-dimension-horizontal", "Horizontal dimension"),
            Mode::Linear(LinearDirection::Vertical) => i18n.t("drawing-dimension-vertical", "Vertical dimension"),
            Mode::Linear(LinearDirection::Aligned) => i18n.t("drawing-dimension-aligned", "Aligned dimension"),
            Mode::Angular => i18n.t("drawing-dimension-angular", "Angular dimension"),
            Mode::ArcLength => i18n.t("drawing-dimension-arc-length", "Arc length"),
            Mode::Radius(_) => i18n.t("drawing-dimension-radius", "Radius"),
            Mode::SharedRadius => i18n.t("drawing-dimension-shared-radius", "Shared radius"),
            Mode::Diameter(_) => i18n.t("drawing-dimension-diameter", "Diameter"),
            Mode::Slope(SlopeFormat::Ratio | SlopeFormat::Percent | SlopeFormat::PerMille) => i18n.t("drawing-slope", "Slope"),
            Mode::Slope(SlopeFormat::Taper) => i18n.t("drawing-taper", "Taper"),
            Mode::Chamfer => i18n.t("drawing-chamfer", "Chamfer 45°"),
            Mode::RectSection => i18n.t("drawing-dimension-rect-section", "Rectangle"),
        }
    }
}

pub(super) fn annotation_label<'a>(lang: &'a crate::i18n::I18n, annotation: &DrawingAnnotation) -> &'a str {
    Mode::of(annotation).label(lang)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Anchor(TopoId, AnchorKind),
    Edge(TopoId),
    Arc(TopoId),
    Diameter(TopoId),
    LeaderEdge(TopoId),
}

impl Target {
    pub(super) fn is_segment(self) -> bool {
        matches!(self, Self::Edge(_) | Self::Arc(_) | Self::Diameter(_) | Self::LeaderEdge(_) | Self::Anchor(_, AnchorKind::Bend))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Series {
    Single,
    Baseline,
    Ordinate,
    Chain,
}

enum Step {
    First,
    Second {
        sheet: String,
        view: DimensionView,
        first: Target,
    },
    SecondRadius {
        sheet: String,
        view: DimensionView,
        arc: TopoId,
        fraction: f64,
    },
    SecondLeader {
        sheet: String,
        view: DimensionView,
        first_edge: TopoId,
        fraction: f64,
    },
    Place {
        sheet: String,
        view: DimensionView,
        first: Target,
        second: Option<Target>,
    },
    PlaceRadius {
        sheet: String,
        view: DimensionView,
        arc: TopoId,
        fraction: f64,
    },
    PlaceSharedRadius {
        sheet: String,
        view: DimensionView,
        first: (TopoId, f64),
        second: (TopoId, f64),
    },
    ConfirmHoleGroup {
        sheet: String,
        view: DimensionView,
        target: TopoId,
        fraction: f64,
        parent_view: DimensionView,
        parent_circle: TopoId,
        candidates: Vec<HoleGroupCandidate>,
        selected: usize,
    },
    PlaceDiameter {
        sheet: String,
        view: DimensionView,
        target: TopoId,
        fraction: f64,
        hole_group: Option<String>,
    },
    PlaceSlope {
        sheet: String,
        view: DimensionView,
        edge: TopoId,
        opposite: Option<TopoId>,
        fraction: f64,
    },
    PlaceRect {
        sheet: String,
        view: DimensionView,
        edges: [TopoId; 2],
        fraction: f64,
    },
}

pub(super) struct Placement {
    pub dimension: DrawingAnnotation,
    pub confirmed: bool,
    pub standard_placement: bool,
}

#[derive(Default)]
struct SmartState {
    sheet: Option<String>,
    picks: Vec<(DimensionView, Target)>,
    candidates: Vec<DimensionCandidate>,
    selected: usize,
    anchor_cursor: [f64; 2],
    last_cursor: Option<[f64; 2]>,
    tab_pending: bool,
    confirm_pending: bool,
    number_placement: NumberPlacement,
}

pub(super) struct DimensionTool {
    mode: Mode,
    repair_view: Option<DimensionView>,
    reference: bool,
    role: DimensionRole,
    qualifier: DimensionQualifier,
    series: Series,
    ordinate_placement: Option<[f64; 2]>,
    step: Step,
    invalid_pair: bool,
    square: bool,
    omitted: bool,
    direct: bool,
    sphere: SpherePrefix,
    number_placement: NumberPlacement,
    smart: SmartState,
}

impl DimensionTool {
    fn new(mode: Mode) -> Self {
        Self {
            mode,
            repair_view: None,
            reference: false,
            role: DimensionRole::Working,
            qualifier: DimensionQualifier::None,
            series: Series::Single,
            ordinate_placement: None,
            step: Step::First,
            invalid_pair: false,
            square: false,
            omitted: false,
            direct: false,
            sphere: SpherePrefix::None,
            number_placement: NumberPlacement::Auto,
            smart: SmartState::default(),
        }
    }

    fn repair(dimension: &DrawingAnnotation) -> Self {
        let mut tool = Self::new(Mode::of(dimension));
        tool.repair_view = Some(dimension.view());
        tool.reference = dimension.reference().unwrap_or(false);
        tool.role = dimension.role().unwrap_or_default();
        tool.qualifier = dimension.qualifier().unwrap_or_default();
        match dimension {
            DrawingAnnotation::Linear(d) => {
                tool.square = d.square;
                tool.reference = d.reference;
                tool.number_placement = d.number_placement;
                if d.from_zero {
                    tool.series = Series::Ordinate;
                }
            }
            DrawingAnnotation::Angular(d) => {
                tool.reference = d.reference;
                if d.from_zero {
                    tool.series = Series::Ordinate;
                }
            }
            DrawingAnnotation::Radius(d) => tool.sphere = d.sphere,
            DrawingAnnotation::Diameter(d) => tool.sphere = d.sphere,
            DrawingAnnotation::Slope(d) => tool.direct = d.direct,
            DrawingAnnotation::Chamfer(d) => tool.omitted = d.omitted,
            DrawingAnnotation::ArcLength(_) | DrawingAnnotation::RectSection(_) | DrawingAnnotation::Leader(_) | DrawingAnnotation::Roughness(_) => {}
        }
        tool
    }
}

pub(crate) fn view_label(i18n: &crate::i18n::I18n, key: DimensionView) -> String {
    match key {
        DimensionView::Flat => i18n.t("pane-flat", "Flat pattern").to_owned(),
        DimensionView::Front => i18n.t("cube-front", "FRONT").to_owned(),
        DimensionView::Top => i18n.t("cube-top", "TOP").to_owned(),
        DimensionView::Left => i18n.t("cube-left", "LEFT").to_owned(),
        DimensionView::Instance(id) => format!("#{id}"),
    }
}

fn paint_dimension_mode(painter: &egui::Painter, c: Pos2, mode: Mode, colour: egui::Color32) {
    let s = crate::icons::scale(painter.ctx());
    let stroke = egui::Stroke::new(1.5 * s, colour);
    let at = |x: f32, y: f32| c + egui::vec2(x * s, y * s);
    let arc = |cx: f32, cy: f32, r: f32, from: f32, to: f32| -> Vec<Pos2> {
        (0..=16)
            .map(|k| {
                let a = (from + (to - from) * k as f32 / 16.0).to_radians();
                at(cx + r * a.cos(), cy + r * a.sin())
            })
            .collect()
    };
    match mode {
        Mode::Smart => crate::icons::paint(painter, c, crate::icons::Icon::Dimension, colour),
        Mode::Linear(LinearDirection::Horizontal) => {
            painter.line_segment([at(-6.0, 0.0), at(6.0, 0.0)], stroke);
            painter.line_segment([at(-6.0, -3.5), at(-6.0, 3.5)], stroke);
            painter.line_segment([at(6.0, -3.5), at(6.0, 3.5)], stroke);
        }
        Mode::Linear(LinearDirection::Vertical) => {
            painter.line_segment([at(0.0, -6.0), at(0.0, 6.0)], stroke);
            painter.line_segment([at(-3.5, -6.0), at(3.5, -6.0)], stroke);
            painter.line_segment([at(-3.5, 6.0), at(3.5, 6.0)], stroke);
        }
        Mode::Linear(LinearDirection::Aligned) => {
            painter.line_segment([at(-5.0, 5.0), at(5.0, -5.0)], stroke);
            painter.line_segment([at(-6.0, 3.5), at(-3.5, 6.0)], stroke);
            painter.line_segment([at(3.5, -6.0), at(6.0, -3.5)], stroke);
        }
        Mode::Angular => {
            painter.line_segment([at(-6.0, 5.0), at(6.0, 5.0)], stroke);
            painter.line_segment([at(-6.0, 5.0), at(3.0, -6.0)], stroke);
            painter.add(egui::Shape::line(arc(-6.0, 5.0, 8.0, -55.0, 0.0), stroke));
        }
        Mode::ArcLength => {
            painter.add(egui::Shape::line(arc(0.0, 6.0, 9.0, 210.0, 330.0), stroke));
            painter.line_segment([at(-5.0, -2.0), at(5.0, -2.0)], stroke);
            painter.line_segment([at(-5.0, -4.0), at(-5.0, 0.0)], stroke);
            painter.line_segment([at(5.0, -4.0), at(5.0, 0.0)], stroke);
        }
        Mode::Radius(_) => {
            painter.circle_stroke(c, 5.5 * s, stroke);
            painter.line_segment([c, at(5.0, -5.0)], stroke);
        }
        Mode::SharedRadius => {
            painter.circle_stroke(at(-4.0, 3.0), 2.5 * s, stroke);
            painter.circle_stroke(at(4.0, -3.0), 2.5 * s, stroke);
            painter.line_segment([at(-4.0, 0.0), at(2.0, -7.0)], stroke);
            painter.line_segment([at(4.0, -6.0), at(6.0, -6.0)], stroke);
        }
        Mode::Diameter(_) => {
            painter.circle_stroke(c, 5.5 * s, stroke);
            painter.line_segment([at(-5.0, 5.0), at(5.0, -5.0)], stroke);
        }
        Mode::Slope(SlopeFormat::Ratio | SlopeFormat::Percent | SlopeFormat::PerMille) => {
            painter.line_segment([at(-5.0, 5.0), at(5.0, 5.0)], stroke);
            painter.line_segment([at(-5.0, 5.0), at(5.0, -5.0)], stroke);
            painter.line_segment([at(-5.0, 5.0), at(-5.0, -5.0)], stroke);
        }
        Mode::Slope(SlopeFormat::Taper) => {
            painter.line_segment([at(-5.0, -5.0), at(-5.0, 5.0)], stroke);
            painter.line_segment([at(-5.0, 5.0), at(5.0, 2.0)], stroke);
            painter.line_segment([at(-5.0, -5.0), at(5.0, -2.0)], stroke);
            painter.add(egui::Shape::dashed_line(&[at(-5.0, 0.0), at(5.0, 0.0)], stroke, 2.0 * s, 1.5 * s));
        }
        Mode::Chamfer => {
            painter.line_segment([at(-5.0, 5.0), at(5.0, 5.0)], stroke);
            painter.line_segment([at(-5.0, 5.0), at(-5.0, -5.0)], stroke);
            painter.line_segment([at(-5.0, 1.0), at(-1.0, 5.0)], egui::Stroke::new(2.2 * s, colour));
        }
        Mode::RectSection => {
            painter.add(egui::Shape::closed_line(vec![at(-5.0, -4.0), at(5.0, -4.0), at(5.0, 4.0), at(-5.0, 4.0)], stroke));
            for k in 0..2 {
                let x = -2.0 + 4.0 * k as f32;
                painter.line_segment([at(x, -4.0), at(x + 2.5, 4.0)], stroke);
            }
        }
    }
}

fn paint_slope_format(painter: &egui::Painter, c: Pos2, format: SlopeFormat, colour: egui::Color32) {
    let s = crate::icons::scale(painter.ctx());
    let stroke = egui::Stroke::new(1.5 * s, colour);
    let at = |x: f32, y: f32| c + egui::vec2(x * s, y * s);
    painter.line_segment([at(-5.0, 5.0), at(5.0, 5.0)], stroke);
    painter.line_segment([at(-5.0, 5.0), at(5.0, -5.0)], stroke);
    let dots = match format {
        SlopeFormat::Ratio | SlopeFormat::Taper => 0,
        SlopeFormat::Percent => 2,
        SlopeFormat::PerMille => 3,
    };
    for k in 0..dots {
        let y = -3.0 + 3.5 * k as f32;
        painter.circle_filled(at(0.0, y), 1.2 * s, colour);
    }
}

fn paint_slope_direct(painter: &egui::Painter, c: Pos2, direct: bool, colour: egui::Color32) {
    let s = crate::icons::scale(painter.ctx());
    let stroke = egui::Stroke::new(1.5 * s, colour);
    let at = |x: f32, y: f32| c + egui::vec2(x * s, y * s);
    if direct {
        painter.line_segment([at(-6.0, 5.0), at(6.0, -5.0)], stroke);
        painter.line_segment([at(0.0, 0.0), at(4.0, 1.0)], stroke);
        painter.add(egui::Shape::convex_polygon(vec![at(5.0, 1.2), at(2.0, 2.4), at(2.6, -0.4)], colour, egui::Stroke::NONE));
    } else {
        painter.line_segment([at(-6.0, 4.0), at(6.0, 4.0)], stroke);
        painter.line_segment([at(1.0, 4.0), at(4.0, -4.0)], stroke);
        painter.add(egui::Shape::convex_polygon(vec![at(4.4, -5.0), at(1.8, -2.8), at(4.8, -2.0)], colour, egui::Stroke::NONE));
    }
}

fn paint_series(painter: &egui::Painter, c: Pos2, series: Series, colour: egui::Color32) {
    let s = crate::icons::scale(painter.ctx());
    let stroke = egui::Stroke::new(1.5 * s, colour);
    let at = |x: f32, y: f32| c + egui::vec2(x * s, y * s);
    let tick = |x: f32| painter.line_segment([at(x, 1.0), at(x, 5.0)], stroke);
    match series {
        Series::Single => {
            painter.line_segment([at(-5.0, 3.0), at(5.0, 3.0)], stroke);
            tick(-5.0);
            tick(5.0);
        }
        Series::Baseline => {
            painter.line_segment([at(-5.0, -5.0), at(-5.0, 5.0)], stroke);
            painter.line_segment([at(-5.0, 2.0), at(5.0, 2.0)], stroke);
            painter.line_segment([at(-5.0, -3.0), at(5.0, -3.0)], stroke);
        }
        Series::Ordinate => {
            painter.line_segment([at(-5.0, 5.0), at(5.0, 5.0)], stroke);
            painter.line_segment([at(-5.0, 2.0), at(-1.0, 2.0)], stroke);
            painter.line_segment([at(-1.0, 2.0), at(-1.0, -5.0)], stroke);
            painter.line_segment([at(3.0, 2.0), at(3.0, -5.0)], stroke);
        }
        Series::Chain => {
            painter.line_segment([at(-5.0, 2.0), at(5.0, 2.0)], stroke);
            tick(-5.0);
            tick(-1.0);
            tick(3.0);
            tick(5.0);
        }
    }
}

fn paint_radius_style(painter: &egui::Painter, c: Pos2, variant: Mode, colour: egui::Color32) {
    let s = crate::icons::scale(painter.ctx());
    let stroke = egui::Stroke::new(1.5 * s, colour);
    let at = |x: f32, y: f32| c + egui::vec2(x * s, y * s);
    match variant {
        Mode::SharedRadius => {
            painter.circle_stroke(at(-4.0, 2.0), 2.5 * s, stroke);
            painter.circle_stroke(at(4.0, -2.0), 2.5 * s, stroke);
            painter.line_segment([at(-2.0, 0.0), at(1.0, -4.0)], stroke);
            painter.line_segment([at(1.0, -4.0), at(5.0, -4.0)], stroke);
        }
        Mode::Radius(RadiusStyle::Center) => {
            painter.circle_stroke(c, 5.5 * s, stroke);
            painter.line_segment([at(-5.0, 5.0), c], stroke);
            painter.circle_filled(c, 1.2 * s, colour);
        }
        Mode::Radius(RadiusStyle::Jogged) => {
            painter.circle_stroke(c, 5.5 * s, stroke);
            painter.add(egui::Shape::line(vec![at(-3.0, 4.0), at(0.0, 1.0), at(3.0, 3.0), at(5.0, 1.0)], stroke));
        }
        _ => {
            painter.circle_stroke(c, 5.5 * s, stroke);
            painter.line_segment([c, at(-4.0, -4.0)], stroke);
        }
    }
}

fn paint_sphere_prefix(painter: &egui::Painter, c: Pos2, prefix: SpherePrefix, colour: egui::Color32) {
    let s = crate::icons::scale(painter.ctx());
    let stroke = egui::Stroke::new(1.5 * s, colour);
    match prefix {
        SpherePrefix::None => {
            painter.circle_stroke(c, 5.0 * s, stroke);
        }
        SpherePrefix::Word => {
            painter.circle_stroke(c, 5.0 * s, stroke);
            painter.line_segment([c + egui::vec2(-4.0 * s, 2.0 * s), c + egui::vec2(4.0 * s, 2.0 * s)], stroke);
        }
        SpherePrefix::Symbol => {
            painter.circle_stroke(c, 5.0 * s, stroke);
            painter.circle_stroke(c, 3.2 * s, stroke);
        }
    }
}

fn paint_diameter_style(painter: &egui::Painter, c: Pos2, style: DiameterStyle, colour: egui::Color32) {
    let s = crate::icons::scale(painter.ctx());
    let stroke = egui::Stroke::new(1.5 * s, colour);
    let at = |x: f32, y: f32| c + egui::vec2(x * s, y * s);
    painter.circle_stroke(c, 5.5 * s, stroke);
    match style {
        DiameterStyle::Inside => {
            painter.line_segment([at(-4.0, 4.0), at(4.0, -4.0)], stroke);
        }
        DiameterStyle::Outside => {
            painter.line_segment([at(-8.0, 8.0), at(8.0, -8.0)], stroke);
            painter.circle_stroke(c, 5.5 * s, stroke);
        }
        DiameterStyle::Broken => {
            painter.line_segment([at(-6.0, 6.0), at(-1.5, 1.5)], stroke);
            painter.line_segment([at(0.5, -0.5), at(1.5, -2.5)], stroke);
            painter.line_segment([at(1.5, -2.5), at(4.0, -4.0)], stroke);
        }
        DiameterStyle::Holes => {
            painter.circle_stroke(at(-2.0, 2.0), 1.5 * s, stroke);
            painter.circle_stroke(at(2.0, 2.0), 1.5 * s, stroke);
            painter.circle_stroke(at(0.0, -2.5), 1.5 * s, stroke);
        }
        DiameterStyle::Stepped => {
            painter.add(egui::Shape::line(vec![at(-5.0, 4.0), at(0.0, 4.0), at(0.0, -1.0), at(5.0, -1.0)], stroke));
        }
    }
}

fn paint_chamfer_omit(painter: &egui::Painter, c: Pos2, colour: egui::Color32) {
    let s = crate::icons::scale(painter.ctx());
    let stroke = egui::Stroke::new(1.5 * s, colour);
    let at = |x: f32, y: f32| c + egui::vec2(x * s, y * s);
    painter.line_segment([at(-5.0, 5.0), at(5.0, 5.0)], stroke);
    painter.line_segment([at(-5.0, 5.0), at(-5.0, -5.0)], stroke);
    painter.line_segment([at(-5.0, 1.0), at(-1.0, 5.0)], egui::Stroke::new(2.2 * s, colour));
    painter.line_segment([at(-5.0, 5.0), at(-1.0, 1.0)], egui::Stroke::new(1.0 * s, colour));
}

fn paint_square(painter: &egui::Painter, c: Pos2, colour: egui::Color32) {
    let s = crate::icons::scale(painter.ctx());
    let stroke = egui::Stroke::new(1.5 * s, colour);
    painter.add(egui::Shape::closed_line(
        vec![
            c + egui::vec2(-5.0 * s, -5.0 * s),
            c + egui::vec2(5.0 * s, -5.0 * s),
            c + egui::vec2(5.0 * s, 5.0 * s),
            c + egui::vec2(-5.0 * s, 5.0 * s),
        ],
        stroke,
    ));
}

impl DrawingView {
    pub(crate) fn repair_controls(&mut self, ui: &mut egui::Ui, i18n: &crate::i18n::I18n, pages: &[DrawingPage]) {
        let mut current = false;
        let mut start = None;
        for page in pages.iter().filter(|p| !p.unresolved_dimensions.is_empty()) {
            for dimension in page.lost_dimensions() {
                let view = dimension.view();
                let [x, y] = dimension.placement();
                let exists = page.dimension_views.contains_key(&view);
                let selected = exists
                    && self.repair.as_ref().is_some_and(|(sheet, original)| {
                        sheet == &page.name
                            && original.view() == view
                            && original.placement() == [x, y]
                            && serde_json::to_value(original).ok() == serde_json::to_value(dimension).ok()
                    });
                current |= selected;
                ui.horizontal_wrapped(|ui| {
                    let reason = if exists {
                        i18n.t("drawing-repair-anchor", "Dimension anchors unavailable on this view")
                    } else {
                        i18n.t("drawing-repair-view", "Dimension view missing")
                    };
                    let label = view_label(i18n, view);
                    ui.colored_label(ui.visuals().error_fg_color, format!("{reason} · {} · {label} · ({x:.2}, {y:.2})", page.name));
                    if selected {
                        ui.label(i18n.t("drawing-repair-active", "Picking anchors · Esc to cancel"));
                    } else if exists {
                        let label = i18n.t("drawing-repair-start", "Pick anchors");
                        if crate::icons::button(ui, crate::icons::Icon::Dimension, label, label, true).clicked() {
                            start = Some((page.name.clone(), dimension.clone()));
                        }
                    }
                });
            }
        }
        if let Some((sheet, dimension)) = start {
            self.dimension = Some(DimensionTool::repair(&dimension));
            self.repair = Some((sheet, dimension));
        } else if !current && self.repair.take().is_some() {
            self.dimension = None;
        }
    }

    /// Consumes smart-dimension keys before egui focus traversal and other drawing commands.
    /// Returns true when a key belonged to an unfinished smart action.
    pub(super) fn handle_smart_keys(&mut self, ui: &egui::Ui) -> bool {
        let Some(tool) = &mut self.dimension else { return false };
        if tool.mode != Mode::Smart || ui.ctx().text_edit_focused() {
            return false;
        }
        let can_cancel = tool.smart_can_cancel();
        let (tab, enter, space, escape) = ui.input_mut(|input| {
            let tab = input.consume_key(egui::Modifiers::NONE, egui::Key::Tab);
            let enter = input.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
            let space = input.consume_key(egui::Modifiers::NONE, egui::Key::Space);
            let escape = can_cancel && input.consume_key(egui::Modifiers::NONE, egui::Key::Escape);
            (tab, enter, space, escape)
        });
        if tab {
            tool.smart_request_tab();
        }
        if enter || space {
            tool.smart_request_confirm();
        }
        if escape {
            tool.smart_cancel();
        }
        tab || enter || space || escape
    }

    pub(crate) fn smart_dimension_active(&self) -> bool {
        self.dimension_active(Mode::Smart)
    }

    /// Toggles the smart dimension tool on this drawing view, dropping competing creation and
    /// placement modes when it is turned on.
    pub(crate) fn toggle_smart_dimension(&mut self) {
        let active = self.smart_dimension_active();
        self.dimension = (!active).then(|| DimensionTool::new(Mode::Smart));
        if self.dimension.is_some() {
            self.creation = None;
            self.fragment_place = None;
            self.sketch_place = None;
        }
    }

    /// Consumes the dimension tools' keys without showing any controls, so they work with the
    /// side bar hidden too.
    pub(crate) fn dimension_keys(&mut self, ui: &egui::Ui) {
        self.handle_smart_keys(ui);
        if self.dimension.is_some() && ui.input(|input| input.key_pressed(egui::Key::Escape)) {
            self.dimension = None;
            self.repair = None;
        }
    }

    #[cfg(test)]
    pub(crate) fn dimension_controls(&mut self, ui: &mut egui::Ui, i18n: &crate::i18n::I18n) {
        self.dimension_keys(ui);
        ui.horizontal_wrapped(|ui| {
            for mode in MODES {
                let label = mode.label(i18n);
                let active = self.dimension_active(mode);
                if ui.selectable_label(active, label).clicked() {
                    self.repair = None;
                    self.dimension = (!active).then(|| DimensionTool::new(mode));
                }
            }
        });
        self.dimension_parameters(ui, i18n);
    }

    fn dimension_active(&self, mode: Mode) -> bool {
        self.dimension.as_ref().is_some_and(|tool| {
            tool.mode == mode
                || matches!((tool.mode, mode), (Mode::Radius(_) | Mode::SharedRadius, Mode::Radius(_)))
                || matches!((tool.mode, mode), (Mode::Slope(SlopeFormat::Percent | SlopeFormat::PerMille), Mode::Slope(SlopeFormat::Ratio)))
                || matches!((tool.mode, mode), (Mode::Diameter(_), Mode::Diameter(_)))
        })
    }

    pub(crate) fn dimension_toolbar(&mut self, ui: &mut egui::Ui, lang: &crate::i18n::I18n, keys: &crate::actions::Keys) {
        ui.horizontal_wrapped(|ui| {
            let mut chosen = None;
            for mode in MODES {
                let label = mode.label(lang);
                let hint = if mode == Mode::Smart { keys.hint(ui.ctx(), lang, crate::actions::Act::DrawingDimension) } else { label.to_owned() };
                let active = self.dimension.as_ref().is_some_and(|tool| tool.mode == mode);
                if crate::icons::tile(ui, label, &hint, active, ui.is_enabled(), |p, c, color| paint_dimension_mode(p, c, mode, color)).clicked() {
                    chosen = Some((mode, active));
                }
            }
            if let Some((mode, active)) = chosen {
                if let Mode::Linear(direction) = mode {
                    self.linear = Some(direction);
                }
                self.dimension = (!active).then(|| DimensionTool::new(mode));
            }
        });
    }

    pub(crate) fn dimension_panel(&mut self, ui: &mut egui::Ui, lang: &crate::i18n::I18n) {
        if let Some(tool) = &self.dimension {
            egui::CollapsingHeader::new(tool.mode.label(lang))
                .id_salt("dimension-settings")
                .default_open(true)
                .show(ui, |ui| self.dimension_parameters(ui, lang));
        }
    }

    fn dimension_parameters(&mut self, ui: &mut egui::Ui, i18n: &crate::i18n::I18n) {
        if let Some(tool) = &mut self.dimension {
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut tool.reference, i18n.t("drawing-inline-reference", "Reference (*)"))
                    .on_hover_text(i18n.t("add-reference-hint", "Measured, constrains nothing"));
                ui.label(i18n.t("drawing-inline-role", "Role"));
                let role_label = |value: DimensionRole| match value {
                    DimensionRole::Working => i18n.t("drawing-role-working", "Working"),
                    DimensionRole::Overall => i18n.t("drawing-role-overall", "Overall"),
                    DimensionRole::Mounting => i18n.t("drawing-role-mounting", "Mounting"),
                    DimensionRole::Mating => i18n.t("drawing-role-mating", "Mating"),
                };
                egui::ComboBox::from_id_salt("dimension-tool-role").width(110.0).selected_text(role_label(tool.role)).show_ui(ui, |ui| {
                    for value in [DimensionRole::Working, DimensionRole::Overall, DimensionRole::Mounting, DimensionRole::Mating] {
                        ui.selectable_value(&mut tool.role, value, role_label(value));
                    }
                });
                ui.label(i18n.t("drawing-inline-qualifier", "Qualifier"));
                let qualifier_label = |value: DimensionQualifier| match value {
                    DimensionQualifier::None => i18n.t("drawing-qualifier-none", "Normal"),
                    DimensionQualifier::Approximate => i18n.t("drawing-qualifier-approximate", "Machining zone (≈)"),
                    DimensionQualifier::ToolControlled => i18n.t("drawing-qualifier-tool", "Tool-controlled"),
                    DimensionQualifier::FittingAllowance => i18n.t("drawing-qualifier-fitting", "Fitting allowance"),
                };
                egui::ComboBox::from_id_salt("dimension-tool-qualifier").width(160.0).selected_text(qualifier_label(tool.qualifier)).show_ui(
                    ui,
                    |ui| {
                        for value in [
                            DimensionQualifier::None,
                            DimensionQualifier::Approximate,
                            DimensionQualifier::ToolControlled,
                            DimensionQualifier::FittingAllowance,
                        ] {
                            ui.selectable_value(&mut tool.qualifier, value, qualifier_label(value));
                        }
                    },
                );
            });
            if tool.mode == Mode::Smart {
                if let Some(candidate) = tool.smart.candidates.get(tool.smart.selected) {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(i18n.t("drawing-dimension-smart-current", "Current dimension"));
                        ui.strong(candidate.mode.label(i18n));
                    });
                    if tool.smart.candidates.len() > 1 {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(i18n.t("drawing-dimension-smart-alternatives", "Tab:"));
                            for (index, candidate) in tool.smart.candidates.iter().enumerate() {
                                let text = if index == tool.smart.selected {
                                    format!("[{}]", candidate.mode.label(i18n))
                                } else {
                                    candidate.mode.label(i18n).to_owned()
                                };
                                ui.weak(text);
                            }
                        });
                    }
                }
                let hint = if tool.smart.picks.is_empty() {
                    i18n.t("drawing-dimension-smart-first", "Click drawing geometry to dimension.")
                } else if tool.smart.candidates.is_empty() {
                    i18n.t("drawing-dimension-smart-second", "Click a second point or geometry.")
                } else if tool.smart.candidates.len() > 1 {
                    i18n.t(
                        "drawing-dimension-smart-place-ambiguous",
                        "Click empty paper to place, another geometry for a pair; Tab switches the type.",
                    )
                } else {
                    i18n.t("drawing-dimension-smart-place", "Click empty paper to place; click another geometry for a pair.")
                };
                ui.label(hint);
                return;
            }
            if let Mode::Slope(format) = tool.mode {
                ui.horizontal_wrapped(|ui| {
                    let direct_label = if format == SlopeFormat::Taper {
                        i18n.t("drawing-taper-direct", "Above axis")
                    } else {
                        for (variant, label) in [(SlopeFormat::Ratio, "1:n"), (SlopeFormat::Percent, "%"), (SlopeFormat::PerMille, "‰")] {
                            if crate::icons::tile(ui, label, label, tool.mode == Mode::Slope(variant), true, |p, c, colour| {
                                paint_slope_format(p, c, variant, colour)
                            })
                            .clicked()
                            {
                                tool.mode = Mode::Slope(variant);
                            }
                        }
                        ui.separator();
                        i18n.t("drawing-slope-direct", "At surface")
                    };
                    let shelf = i18n.t("drawing-slope-shelf", "On shelf");
                    if crate::icons::tile(ui, shelf, shelf, !tool.direct, true, |p, c, colour| paint_slope_direct(p, c, false, colour)).clicked() {
                        tool.direct = false;
                    }
                    if crate::icons::tile(ui, direct_label, direct_label, tool.direct, true, |p, c, colour| paint_slope_direct(p, c, true, colour))
                        .clicked()
                    {
                        tool.direct = true;
                    }
                });
            } else if tool.mode == Mode::Chamfer {
                let omit = i18n.t("drawing-chamfer-omit", "Omit chamfer (leg ≤ 1 mm on paper)");
                if crate::icons::tile(ui, omit, omit, tool.omitted, true, paint_chamfer_omit).clicked() {
                    tool.omitted = !tool.omitted;
                    tool.reset();
                }
            } else if matches!(tool.mode, Mode::Linear(_) | Mode::Angular) {
                ui.horizontal_wrapped(|ui| {
                    let previous = tool.series;
                    let single = i18n.t("drawing-series-single", "Single");
                    if crate::icons::tile(ui, single, single, tool.series == Series::Single, true, |p, c, colour| {
                        paint_series(p, c, Series::Single, colour)
                    })
                    .clicked()
                    {
                        tool.series = Series::Single;
                    }
                    let base = i18n.t("drawing-series-base", "Common base");
                    if crate::icons::tile(ui, base, base, tool.series == Series::Baseline, true, |p, c, colour| {
                        paint_series(p, c, Series::Baseline, colour)
                    })
                    .clicked()
                    {
                        tool.series = Series::Baseline;
                    }
                    if matches!(tool.mode, Mode::Linear(LinearDirection::Horizontal | LinearDirection::Vertical) | Mode::Angular) {
                        let zero = i18n.t("drawing-series-ordinate", "From zero");
                        if crate::icons::tile(ui, zero, zero, tool.series == Series::Ordinate, true, |p, c, colour| {
                            paint_series(p, c, Series::Ordinate, colour)
                        })
                        .clicked()
                        {
                            tool.series = Series::Ordinate;
                        }
                    }
                    let chain = i18n.t("drawing-series-chain", "Chain");
                    if crate::icons::tile(ui, chain, chain, tool.series == Series::Chain, true, |p, c, colour| {
                        paint_series(p, c, Series::Chain, colour)
                    })
                    .clicked()
                    {
                        tool.series = Series::Chain;
                    }
                    if previous != tool.series {
                        tool.ordinate_placement = None;
                    }
                    let restart = i18n.t("drawing-series-restart", "Start over");
                    if crate::icons::tile(ui, restart, restart, false, !matches!(tool.step, Step::First), |p, c, color| {
                        crate::icons::paint(p, c, crate::icons::Icon::Refresh, color)
                    })
                    .clicked()
                    {
                        tool.reset();
                    }
                    if matches!(tool.mode, Mode::Linear(_)) && tool.series != Series::Ordinate {
                        let square = i18n.t("drawing-dimension-square", "Square");
                        if crate::icons::tile(ui, square, square, tool.square, true, paint_square).clicked() {
                            tool.square = !tool.square;
                        }
                    }
                });
            } else if matches!(tool.mode, Mode::Radius(_) | Mode::SharedRadius) {
                ui.horizontal_wrapped(|ui| {
                    ui.label(i18n.t("drawing-radius-style", "Radius line"));
                    for (variant, label) in [
                        (Mode::Radius(RadiusStyle::Short), i18n.t("drawing-radius-short", "Short")),
                        (Mode::Radius(RadiusStyle::Center), i18n.t("drawing-radius-center", "To centre")),
                        (Mode::Radius(RadiusStyle::Jogged), i18n.t("drawing-radius-jog", "Jogged")),
                        (Mode::SharedRadius, i18n.t("drawing-radius-shared", "Shared shelf")),
                    ] {
                        if crate::icons::tile(ui, label, label, tool.mode == variant, true, |p, c, colour| paint_radius_style(p, c, variant, colour))
                            .clicked()
                            && tool.mode != variant
                        {
                            tool.mode = variant;
                            tool.step = Step::First;
                            tool.invalid_pair = false;
                        }
                    }
                    if matches!(tool.mode, Mode::Radius(_)) {
                        ui.separator();
                        ui.label(i18n.t("drawing-sphere-prefix", "Sphere"));
                        for (prefix, label) in [
                            (SpherePrefix::None, i18n.t("drawing-sphere-none", "None")),
                            (SpherePrefix::Word, i18n.t("drawing-sphere-word", "Sphere")),
                            (SpherePrefix::Symbol, i18n.t("drawing-sphere-symbol", "○")),
                        ] {
                            if crate::icons::tile(ui, label, label, tool.sphere == prefix, true, |p, c, colour| {
                                paint_sphere_prefix(p, c, prefix, colour)
                            })
                            .clicked()
                            {
                                tool.sphere = prefix;
                            }
                        }
                    }
                });
            } else if let Mode::Diameter(style) = &mut tool.mode {
                ui.horizontal_wrapped(|ui| {
                    ui.label(i18n.t("drawing-diameter-style", "Diameter style"));
                    for (variant, label) in [
                        (DiameterStyle::Inside, i18n.t("drawing-diameter-inside", "Inside")),
                        (DiameterStyle::Outside, i18n.t("drawing-diameter-outside", "Outside")),
                        (DiameterStyle::Broken, i18n.t("drawing-diameter-broken", "Broken")),
                        (DiameterStyle::Holes, i18n.t("drawing-diameter-holes", "Hole group")),
                        (DiameterStyle::Stepped, i18n.t("drawing-diameter-stepped", "Stepped")),
                    ] {
                        if crate::icons::tile(ui, label, label, *style == variant, true, |p, c, colour| paint_diameter_style(p, c, variant, colour))
                            .clicked()
                            && *style != variant
                        {
                            *style = variant;
                            tool.step = Step::First;
                            tool.invalid_pair = false;
                        }
                    }
                    if *style == DiameterStyle::Holes {
                        tool.sphere = SpherePrefix::None;
                        return;
                    }
                    ui.separator();
                    ui.label(i18n.t("drawing-sphere-prefix", "Sphere"));
                    for (prefix, label) in [
                        (SpherePrefix::None, i18n.t("drawing-sphere-none", "None")),
                        (SpherePrefix::Word, i18n.t("drawing-sphere-word", "Sphere")),
                        (SpherePrefix::Symbol, i18n.t("drawing-sphere-symbol", "○")),
                    ] {
                        if crate::icons::tile(ui, label, label, tool.sphere == prefix, true, |p, c, colour| paint_sphere_prefix(p, c, prefix, colour))
                            .clicked()
                        {
                            tool.sphere = prefix;
                        }
                    }
                });
            }
            if let Step::ConfirmHoleGroup { sheet, view, target, fraction, parent_view, parent_circle, candidates, selected } = &mut tool.step {
                let mut action = None;
                ui.group(|ui| {
                    ui.label(i18n.t("drawing-hole-group-confirm-title", "Confirm hole group from section"));
                    if candidates.len() > 1 {
                        for (index, candidate) in candidates.iter().enumerate() {
                            let label = hole_group_candidate_label(i18n, candidate);
                            ui.selectable_value(selected, index, label);
                        }
                    } else if let Some(candidate) = candidates.first() {
                        ui.label(hole_group_candidate_label(i18n, candidate));
                    }
                    ui.horizontal_wrapped(|ui| {
                        let confirm = i18n.t("drawing-hole-group-confirm", "Confirm group");
                        if crate::icons::button(ui, crate::icons::Icon::Done, confirm, confirm, true).clicked() {
                            action = Some(0);
                        }
                        let single = i18n.t("drawing-hole-group-single", "Single hole");
                        if crate::icons::button(ui, crate::icons::Icon::Circle, single, single, true).clicked() {
                            action = Some(1);
                        }
                        let cancel = i18n.t("drawing-hole-group-cancel", "Cancel");
                        if crate::icons::button(ui, crate::icons::Icon::Remove, cancel, cancel, true).clicked() {
                            action = Some(2);
                        }
                    });
                });
                let (sheet, view, target, fraction) = (sheet.clone(), *view, *target, *fraction);
                let _ = (parent_view, parent_circle);
                let chosen = candidates.get(*selected).map(|c| format!("{:?}", c.group_id));
                match action {
                    Some(0) => {
                        tool.step = Step::PlaceDiameter { sheet, view, target, fraction, hole_group: chosen };
                    }
                    Some(1) => {
                        tool.mode = Mode::Diameter(DiameterStyle::Outside);
                        tool.step = Step::PlaceDiameter { sheet, view, target, fraction, hole_group: None };
                    }
                    Some(2) => {
                        tool.step = Step::First;
                    }
                    _ => {}
                }
                return;
            }
            let hint = match tool.step {
                Step::First if tool.mode == Mode::Linear(LinearDirection::Aligned) => {
                    i18n.t("drawing-dimension-first-point", "Click an orange point on a drawing view.")
                }
                Step::First if matches!(tool.mode, Mode::Radius(_)) => i18n.t("drawing-radius-first", "Click the arc where the arrow should point."),
                Step::First if tool.mode == Mode::SharedRadius => i18n.t("drawing-radius-shared-first", "Click the first circular arc."),
                Step::First if matches!(tool.mode, Mode::Diameter(_)) => i18n.t("drawing-diameter-first", "Click a circle, arc, or cylinder edge."),
                Step::First if tool.direct && matches!(tool.mode, Mode::Slope(_)) => {
                    i18n.t("drawing-slope-direct-first", "Select an inclined straight edge.")
                }
                Step::First if matches!(tool.mode, Mode::Slope(_)) => {
                    i18n.t("drawing-slope-first", "Click an inclined straight edge at the arrow tip.")
                }
                Step::SecondLeader { .. } if tool.mode == Mode::Slope(SlopeFormat::Taper) => {
                    i18n.t("drawing-taper-second", "Select the opposite generator of the horizontal cone.")
                }
                Step::First if tool.mode == Mode::Chamfer => i18n.t("drawing-chamfer-first", "Select a visible 45° chamfer edge."),
                Step::First if tool.mode == Mode::RectSection => {
                    i18n.t("drawing-rect-first", "Click the first side of the rectangular cross-section.")
                }
                Step::First if tool.mode == Mode::ArcLength => i18n.t("drawing-arc-length-first", "Click a visible circular arc."),
                Step::First if tool.mode == Mode::Angular => i18n.t("drawing-angle-first", "Click a straight edge or a pitch circle axis."),
                Step::First => i18n.t("drawing-dimension-first", "Click an orange point or a bend axis that highlights on hover."),
                Step::SecondRadius { .. } if tool.invalid_pair => {
                    i18n.t("drawing-radius-shared-invalid", "Choose a different arc with the same radius.")
                }
                Step::SecondRadius { .. } => i18n.t("drawing-radius-shared-second", "Click a second arc of equal radius on the same view."),
                Step::SecondLeader { .. } if tool.invalid_pair => {
                    i18n.t("drawing-rect-invalid", "Choose a perpendicular straight edge on the same view.")
                }
                Step::SecondLeader { .. } => i18n.t("drawing-rect-second", "Click the perpendicular side of the rectangle."),
                Step::Second { .. } if tool.mode == Mode::Angular => {
                    i18n.t("drawing-angle-second", "Click a nonparallel edge or axis on the same view.")
                }
                Step::Second { .. } if tool.invalid_pair => {
                    i18n.t("drawing-dimension-invalid", "Choose a different second anchor for this direction.")
                }
                Step::Second { .. } => i18n.t("drawing-dimension-second", "Click a second anchor on the same view."),
                Step::PlaceRadius { .. } | Step::PlaceSharedRadius { .. } => {
                    i18n.t("drawing-radius-place", "Position the radius label and click to place it.")
                }
                Step::ConfirmHoleGroup { .. } => i18n.t("drawing-hole-group-confirm-hint", "Confirm the highlighted hole group on the parent view."),
                Step::PlaceDiameter { .. } => i18n.t("drawing-diameter-place", "Move the pointer to position the diameter and click to place it."),
                Step::PlaceSlope { .. } if tool.direct => {
                    i18n.t("drawing-slope-direct-place", "Move the pointer along the segment and click to place the label.")
                }
                Step::PlaceSlope { .. } | Step::PlaceRect { .. } => i18n.t("drawing-rect-place", "Position the callout shelf and click to place it."),
                Step::Place { .. } if tool.mode == Mode::Chamfer && tool.omitted => {
                    i18n.t("drawing-rect-place", "Position the callout shelf and click to place it.")
                }
                Step::Place { .. } if tool.mode == Mode::ArcLength => {
                    i18n.t("drawing-arc-length-place", "Move the pointer to set the dimension arc radius, then click to place it.")
                }
                Step::Place { .. } if tool.mode == Mode::Angular => {
                    i18n.t("drawing-angle-place", "Move the pointer into the sector to measure and click to place the arc.")
                }
                Step::Place { .. } if tool.ordinate_placement.is_some() => {
                    i18n.t("drawing-ordinate-place", "Click to confirm the dimension on the common line.")
                }
                Step::Place { .. } => i18n.t("drawing-dimension-place", "Move the pointer to position the dimension, then click to place it."),
            };
            ui.label(hint);
        }
    }
}

impl super::Standalone {
    /// Whether the smart dimension tool is the active one.
    pub(crate) fn smart_dimension_active(&self) -> bool {
        self.view.smart_dimension_active()
    }

    /// The Smart dimension action's key: on when off, off when on, as the first tile does.
    pub(crate) fn toggle_smart_dimension(&mut self) {
        self.view.toggle_smart_dimension();
        if self.view.dimension.is_some() || self.view.creation.is_some() {
            self.cancel_flat_placement();
        }
    }
}

impl DimensionTool {
    pub(super) fn finish(&mut self, placement: [f64; 2]) {
        if self.mode == Mode::Smart {
            self.smart = SmartState::default();
            return;
        }
        self.number_placement = NumberPlacement::Auto;
        let step = self.reset();
        if let Step::Place { sheet, view, first, second: Some(second) } = step {
            let first = match self.series {
                Series::Single => return,
                Series::Baseline => first,
                Series::Ordinate => {
                    self.ordinate_placement = Some(placement);
                    first
                }
                Series::Chain => second,
            };
            self.step = Step::Second { sheet, view, first };
        }
    }

    pub(super) fn smart_can_cancel(&self) -> bool {
        self.mode == Mode::Smart && (!self.smart.picks.is_empty() || self.smart.tab_pending || self.smart.confirm_pending)
    }

    pub(super) fn smart_cancel(&mut self) {
        self.smart = SmartState::default();
    }

    pub(super) fn smart_request_tab(&mut self) {
        if self.mode == Mode::Smart {
            self.smart.tab_pending = true;
        }
    }

    pub(super) fn smart_request_confirm(&mut self) {
        if self.mode == Mode::Smart {
            self.smart.confirm_pending = true;
        }
    }

    pub(super) fn keep_active_after_placement(&self, page: &DrawingPage, view: DimensionView) -> bool {
        if self.mode != Mode::Smart {
            return true;
        }
        page.dimension_views.get(&view).map(|geometry| geometry.smart_dimension_rules().keep_active_after_placement).unwrap_or(true)
    }

    fn for_candidate(&self, candidate: &DimensionCandidate, rules: &SmartDimensionRules) -> Self {
        let mut tool = Self::new(candidate.mode);
        tool.omitted = rules.chamfer_omitted;
        tool.reference = self.reference;
        tool.role = self.role;
        tool.qualifier = self.qualifier;
        tool.number_placement = if self.mode == Mode::Smart { self.smart.number_placement } else { self.number_placement };
        tool
    }

    fn radius_annotation(&self, view: DimensionView, arc: TopoId, fraction: f64, placement: [f64; 2], line_style: RadiusStyle) -> DrawingAnnotation {
        DrawingAnnotation::Radius(RadiusDimension {
            view,
            arc: format!("{arc:?}"),
            fraction,
            placement,
            line_style,
            shared_arcs: Vec::new(),
            sphere: self.sphere,
            note: None,
            note_below: None,
            reference: self.reference,
            role: self.role,
            qualifier: self.qualifier,
            tolerance: None,
        })
    }

    fn diameter_annotation(
        &self,
        view: DimensionView,
        target: TopoId,
        fraction: f64,
        placement: [f64; 2],
        diameter_style: DiameterStyle,
        hole_group: Option<String>,
    ) -> DrawingAnnotation {
        DrawingAnnotation::Diameter(DiameterDimension {
            view,
            diameter_target: format!("{target:?}"),
            fraction,
            placement,
            diameter_style,
            sphere: self.sphere,
            hole_group,
            label_offset: None,
            note: None,
            note_below: None,
            reference: self.reference,
            role: self.role,
            qualifier: self.qualifier,
            tolerance: None,
        })
    }

    fn preview_dimension(
        &self,
        page: &DrawingPage,
        candidate: &DimensionCandidate,
        pick_cursor: [f64; 2],
        placement: [f64; 2],
    ) -> Option<DrawingAnnotation> {
        let geometry = page.dimension_views.get(&candidate.view)?;
        match candidate.mode {
            Mode::Linear(_) => match candidate.targets.as_slice() {
                [first] => {
                    let edge = Self::edge_of_first(*first)?;
                    let dimension = self.edge_span(candidate.view, edge, placement)?;
                    let DrawingAnnotation::Linear(resolved) = &dimension else { return None };
                    geometry.resolve(resolved).is_some().then_some(dimension)
                }
                [first, second] => {
                    let dimension = self.dimension(candidate.view, *first, Some(*second), placement)?;
                    let DrawingAnnotation::Linear(resolved) = &dimension else { return None };
                    geometry.resolve(resolved).is_some().then_some(dimension)
                }
                _ => None,
            },
            Mode::Angular => {
                let [Target::Edge(a), Target::Edge(b)] = candidate.targets.as_slice() else { return None };
                let dimension = self.dimension(candidate.view, Target::Edge(*a), Some(Target::Edge(*b)), placement)?;
                let pair = [format!("{a:?}"), format!("{b:?}")];
                geometry.angular_pair(&pair).then_some(dimension)
            }
            Mode::Chamfer => {
                let [Target::Edge(id)] = candidate.targets.as_slice() else { return None };
                if !geometry.chamfer_targets(self.omitted).any(|(chamfer, _)| chamfer == *id) {
                    return None;
                }
                self.dimension(candidate.view, Target::Edge(*id), None, placement)
            }
            Mode::Radius(style) => {
                let [Target::Arc(id)] = candidate.targets.as_slice() else { return None };
                let fraction = geometry.radius_fraction(*id, pick_cursor)?;
                Some(self.radius_annotation(candidate.view, *id, fraction, placement, style))
            }
            Mode::Diameter(style) => {
                let [Target::Diameter(id)] = candidate.targets.as_slice() else { return None };
                let fraction = geometry.diameter_fraction(*id, style, pick_cursor)?;
                Some(self.diameter_annotation(candidate.view, *id, fraction, placement, style, None))
            }
            _ => None,
        }
    }

    fn reset(&mut self) -> Step {
        self.ordinate_placement = None;
        self.invalid_pair = false;
        std::mem::replace(&mut self.step, Step::First)
    }

    fn anchor_of(target: Target) -> Option<Anchor> {
        match target {
            Target::Anchor(id, kind) => Some(Anchor { id: format!("{id:?}"), kind }),
            Target::Edge(id) => Some(Anchor { id: format!("{id:?}"), kind: AnchorKind::Edge }),
            _ => None,
        }
    }

    fn edge_of_first(first: Target) -> Option<TopoId> {
        match first {
            Target::Edge(id) | Target::Anchor(id, AnchorKind::Middle) => Some(id),
            _ => None,
        }
    }

    pub(super) fn same_support(first: Target, second: Target) -> bool {
        match (first, second) {
            (Target::Edge(a), Target::Edge(b)) => a == b,
            (Target::Edge(a), Target::Anchor(b, _)) | (Target::Anchor(a, _), Target::Edge(b)) => a == b,
            (Target::Anchor(a, AnchorKind::Middle), Target::Anchor(b, _)) | (Target::Anchor(a, _), Target::Anchor(b, AnchorKind::Middle)) => a == b,
            _ => false,
        }
    }

    fn edge_span(&self, view: DimensionView, edge: TopoId, placement: [f64; 2]) -> Option<DrawingAnnotation> {
        let Mode::Linear(direction) = self.mode else { return None };
        let from_zero = self.series == Series::Ordinate;
        let placement = self.ordinate_placement.unwrap_or(placement);
        Some(DrawingAnnotation::Linear(DrawingDimension {
            view,
            anchors: [Anchor { id: format!("{edge:?}"), kind: AnchorKind::Start }, Anchor { id: format!("{edge:?}"), kind: AnchorKind::End }],
            direction,
            placement,
            square: self.square && !from_zero,
            from_zero,
            reference: self.reference,
            role: self.role,
            qualifier: self.qualifier,
            no_removal: false,
            label_offset: None,
            number_placement: self.number_placement,
            note: None,
            note_below: None,
            surface_link: Default::default(),
            tolerance: None,
        }))
    }

    fn dimension(&self, view: DimensionView, first: Target, second: Option<Target>, placement: [f64; 2]) -> Option<DrawingAnnotation> {
        match (self.mode, first, second) {
            (Mode::Linear(direction), first, Some(second)) => {
                let anchors = [Self::anchor_of(first)?, Self::anchor_of(second)?];
                let from_zero = self.series == Series::Ordinate;
                let placement = self.ordinate_placement.unwrap_or(placement);
                Some(DrawingAnnotation::Linear(DrawingDimension {
                    view,
                    anchors,
                    direction,
                    placement,
                    square: self.square && !from_zero,
                    from_zero,
                    reference: self.reference,
                    role: self.role,
                    qualifier: self.qualifier,
                    no_removal: false,
                    label_offset: None,
                    number_placement: self.number_placement,
                    note: None,
                    note_below: None,
                    surface_link: Default::default(),
                    tolerance: None,
                }))
            }
            (Mode::Angular, Target::Edge(a), Some(Target::Edge(b))) => {
                let from_zero = self.series == Series::Ordinate;
                let placement = self.ordinate_placement.unwrap_or(placement);
                Some(DrawingAnnotation::Angular(AngularDimension {
                    view,
                    edges: [format!("{a:?}"), format!("{b:?}")],
                    placement,
                    from_zero,
                    reference: self.reference,
                    role: self.role,
                    qualifier: self.qualifier,
                    note: None,
                    note_below: None,
                    tolerance: None,
                }))
            }
            (Mode::Chamfer, Target::Edge(id), None) => Some(DrawingAnnotation::Chamfer(ChamferDimension {
                view,
                omitted: self.omitted,
                chamfer_edge: format!("{id:?}"),
                placement,
                reference: self.reference,
                role: self.role,
                qualifier: self.qualifier,
                note: None,
                note_below: None,
                tolerance: None,
            })),
            (Mode::ArcLength, Target::Arc(id), None) => Some(DrawingAnnotation::ArcLength(ArcLengthDimension {
                view,
                arc: format!("{id:?}"),
                placement,
                reference: self.reference,
                role: self.role,
                qualifier: self.qualifier,
                note: None,
                note_below: None,
                tolerance: None,
            })),
            _ => None,
        }
    }

    fn update_smart_candidates(&mut self, page: &DrawingPage, rules: &SmartDimensionRules, placement: [f64; 2]) {
        if self.smart.picks.is_empty() {
            return;
        }
        let updated = resolve_candidates(page, &self.smart.picks, placement, rules);
        if !updated.is_empty() || self.smart.picks.len() == 1 {
            self.smart.candidates = updated;
            if self.smart.selected >= self.smart.candidates.len() {
                self.smart.selected = 0;
            }
        }
    }

    fn smart_preview(
        &self,
        page: &DrawingPage,
        candidate: &DimensionCandidate,
        rules: &SmartDimensionRules,
        placement: [f64; 2],
        confirmed: bool,
    ) -> Option<Placement> {
        let executor = self.for_candidate(candidate, rules);
        let dimension = executor.preview_dimension(page, candidate, self.smart.anchor_cursor, placement)?;
        Some(Placement { dimension, confirmed, standard_placement: false })
    }

    fn smart_confirm(&mut self, page: &DrawingPage, placement: [f64; 2], rules: &SmartDimensionRules, standard: bool) -> Option<Placement> {
        let candidate = self.smart.candidates.get(self.smart.selected)?.clone();
        let mut placed = self.smart_preview(page, &candidate, rules, placement, true)?;
        placed.standard_placement = standard;
        Some(placed)
    }

    fn smart_on_page(
        &mut self,
        page: &DrawingPage,
        painter: &egui::Painter,
        screen: impl Fn([f64; 2]) -> Pos2,
        cursor: Option<(Pos2, [f64; 2])>,
        clicked: bool,
    ) -> Option<Placement> {
        let active_view = self.smart.picks.first().map(|&(view, _)| view);
        let rules = rules_for_page(page, active_view);
        if self.smart.sheet.as_deref().is_some_and(|sheet| sheet != page.name) {
            return None;
        }
        let discovered = discover_targets(page, &rules);
        let pointer = cursor.map(|(position, _)| position);
        let nearest = pointer.and_then(|pointer| nearest_smart_target(&discovered, pointer, active_view, &screen));
        highlight_smart_picks(&discovered, &self.smart.picks, painter, &screen);
        if let Some((_, target, path)) = &nearest {
            highlight_smart_hover(painter, *target, path);
        }
        if self.smart.tab_pending {
            self.smart.tab_pending = false;
            if !self.smart.candidates.is_empty() && (self.smart.candidates.len() > 1 || !rules.tab_only_on_ambiguity) {
                self.smart.selected = (self.smart.selected + 1) % self.smart.candidates.len();
            } else if self.smart.candidates.len() == 1 && matches!(self.smart.candidates[0].mode, Mode::Linear(LinearDirection::Aligned)) {
                self.smart.number_placement = self.smart.number_placement.next();
            }
        }
        let Some((_, placement)) = cursor else {
            if self.smart.confirm_pending && !self.smart.picks.is_empty() {
                self.smart.confirm_pending = false;
                let placement = self.smart.last_cursor.or_else(|| fallback_cursor(page, &self.smart.picks))?;
                self.update_smart_candidates(page, &rules, placement);
                return self.smart_confirm(page, placement, &rules, true);
            }
            return None;
        };
        self.smart.last_cursor = Some(placement);
        self.update_smart_candidates(page, &rules, placement);
        let nearest_pick = nearest.as_ref().map(|(view, target, _)| (*view, *target));
        let mut pair_switch = None;
        if self.smart.picks.len() == 1
            && rules.switch_to_pair_on_second_click
            && let Some(second) = nearest_pick
        {
            let first = self.smart.picks[0];
            if second != first && !Self::same_support(first.1, second.1) {
                let picks = [first, second];
                let pair = resolve_candidates(page, &picks, placement, &rules);
                if !pair.is_empty() {
                    pair_switch = Some((second, pair));
                }
            }
        }
        if self.smart.picks.is_empty() {
            if clicked && let Some((view, target)) = nearest_pick {
                self.smart.sheet = Some(page.name.clone());
                self.smart.picks = vec![(view, target)];
                self.smart.anchor_cursor = placement;
                self.smart.selected = 0;
                self.smart.number_placement = NumberPlacement::Auto;
                self.smart.candidates = resolve_candidates(page, &self.smart.picks, placement, &rules);
            }
        } else if clicked {
            if let Some((second, pair)) = pair_switch.take() {
                self.smart.picks.push(second);
                self.smart.candidates = pair;
                self.smart.selected = 0;
                self.smart.anchor_cursor = placement;
            } else if self.smart.picks.len() == 1
                && nearest_pick.is_some_and(|second| second != self.smart.picks[0])
                && rules.switch_to_pair_on_second_click
                && nearest_pick.is_some_and(|second| !Self::same_support(self.smart.picks[0].1, second.1))
            {
                // A different geometry that makes no valid pair does not replace the current candidate.
            } else {
                self.smart.confirm_pending = false;
                return self.smart_confirm(page, placement, &rules, false);
            }
        }
        if self.smart.confirm_pending {
            self.smart.confirm_pending = false;
            if !self.smart.picks.is_empty() {
                return self.smart_confirm(page, placement, &rules, true);
            }
        }
        if let Some((_, pair)) = &pair_switch
            && let Some(candidate) = pair.first()
        {
            return self.smart_preview(page, candidate, &rules, placement, false);
        }
        let candidate = self.smart.candidates.get(self.smart.selected)?.clone();
        self.smart_preview(page, &candidate, &rules, placement, false)
    }

    pub(super) fn on_page(
        &mut self,
        page: &DrawingPage,
        painter: &egui::Painter,
        screen: impl Fn([f64; 2]) -> Pos2,
        cursor: Option<(Pos2, [f64; 2])>,
        clicked: bool,
    ) -> Option<Placement> {
        if self.mode == Mode::Smart {
            return self.smart_on_page(page, painter, screen, cursor, clicked);
        }
        let (active_view, selected) = match &self.step {
            Step::First => (self.repair_view, [None, None]),
            Step::Second { sheet, view, first } if *sheet == page.name => (Some(*view), [Some(*first), None]),
            Step::SecondRadius { sheet, view, arc, .. } if *sheet == page.name => (Some(*view), [Some(Target::Arc(*arc)), None]),
            Step::SecondLeader { sheet, view, first_edge, .. } if *sheet == page.name => (Some(*view), [Some(Target::LeaderEdge(*first_edge)), None]),
            Step::Place { sheet, view, first, second } if *sheet == page.name => (Some(*view), [Some(*first), *second]),
            Step::PlaceRadius { sheet, view, arc, .. } if *sheet == page.name => (Some(*view), [Some(Target::Arc(*arc)), None]),
            Step::PlaceSharedRadius { sheet, view, first, second } if *sheet == page.name => {
                (Some(*view), [Some(Target::Arc(first.0)), Some(Target::Arc(second.0))])
            }
            Step::ConfirmHoleGroup { sheet, view, target, .. } if *sheet == page.name => (Some(*view), [Some(Target::Diameter(*target)), None]),
            Step::PlaceDiameter { sheet, view, target, .. } if *sheet == page.name => (Some(*view), [Some(Target::Diameter(*target)), None]),
            Step::PlaceSlope { sheet, view, edge, opposite, .. } if *sheet == page.name => {
                (Some(*view), [Some(Target::LeaderEdge(*edge)), opposite.map(Target::LeaderEdge)])
            }
            Step::PlaceRect { sheet, view, edges, .. } if *sheet == page.name => {
                (Some(*view), [Some(Target::LeaderEdge(edges[0])), Some(Target::LeaderEdge(edges[1]))])
            }
            _ => return None,
        };
        let mut nearest = None;
        let mut score = (f32::INFINITY, true);
        let placing = matches!(
            self.step,
            Step::Place { .. }
                | Step::PlaceRadius { .. }
                | Step::PlaceSharedRadius { .. }
                | Step::ConfirmHoleGroup { .. }
                | Step::PlaceDiameter { .. }
                | Step::PlaceRect { .. }
                | Step::PlaceSlope { .. }
        );
        let mut target_at = |view, target: Target, path: &[Pos2], force_segment: Option<bool>| {
            let from = path[0];
            let is_segment = force_segment.unwrap_or_else(|| target.is_segment());
            let is_selected = selected.contains(&Some(target));
            if is_selected && is_segment {
                let width = if matches!(target, Target::Anchor(..)) { 2.0 } else { 3.0 };
                highlight_path(painter, path, width);
            } else if !is_segment && painter.clip_rect().contains(from) {
                if is_selected {
                    painter.circle_filled(from, 5.0, SELECTED);
                    painter.circle_stroke(from, 6.0, egui::Stroke::new(1.0, SELECTED));
                } else if !placing {
                    painter.circle_filled(from, 3.0, SELECTED);
                }
            }

            if let Some((pointer, _)) = cursor.filter(|_| !placing) {
                let distance_sq = if is_segment { path_distance_sq(pointer, path) } else { pointer.distance_sq(from) };
                if distance_sq < PICK_RADIUS_SQ {
                    let distance = distance_sq.sqrt();
                    // Prefer an explicit point near the cursor, without hiding a short edge under it.
                    let rank = if is_segment { distance } else { (distance - 2.0).max(0.0) };
                    if (rank, is_segment) < score {
                        score = (rank, is_segment);
                        nearest = Some((view, target, path.to_vec()));
                    }
                }
            }
        };
        for (&view, geometry) in page.dimension_views.iter().filter(|&(&view, _)| active_view.is_none_or(|active| active == view)) {
            match self.mode {
                Mode::Smart => {}
                Mode::Linear(direction) => {
                    for (id, kind, positions) in geometry.targets(direction) {
                        target_at(view, Target::Anchor(id, kind), &positions.map(&screen), None);
                    }
                    for (id, positions) in geometry.edge_targets().chain(geometry.centerline_axis_targets()) {
                        target_at(view, Target::Edge(id), &positions.map(&screen), None);
                    }
                    // Clicking a hole/circle also selects its centre point.
                    let center_ids: std::collections::BTreeSet<TopoId> =
                        geometry.targets(direction).filter_map(|(id, kind, _)| (kind == AnchorKind::Center).then_some(id)).collect();
                    for (id, shape) in geometry.curve_targets() {
                        if !center_ids.contains(&id) {
                            continue;
                        }
                        if let Geometry::Arc { center, radius_mm, start_rad, sweep_rad } = shape
                            && sweep_rad == std::f64::consts::TAU
                        {
                            let path = arc_points(center, radius_mm, start_rad, sweep_rad, &screen);
                            target_at(view, Target::Anchor(id, AnchorKind::Center), &path, Some(true));
                        }
                    }
                }
                Mode::Angular => {
                    for (id, positions) in geometry.angular_targets() {
                        target_at(view, Target::Edge(id), &positions.map(&screen), None);
                    }
                }
                Mode::Slope(_) => {
                    for (id, positions) in geometry.slope_targets() {
                        target_at(view, Target::LeaderEdge(id), &positions.map(&screen), None);
                    }
                }
                Mode::Chamfer => {
                    for (id, positions) in geometry.chamfer_targets(self.omitted) {
                        target_at(view, Target::Edge(id), &positions.map(&screen), None);
                    }
                }
                Mode::RectSection => {
                    for (id, positions) in geometry.straight_targets() {
                        target_at(view, Target::LeaderEdge(id), &positions.map(&screen), None);
                    }
                }
                Mode::ArcLength | Mode::Radius(_) | Mode::SharedRadius => {
                    for (id, arc) in geometry.curve_targets() {
                        let target = Target::Arc(id);
                        if placing && !selected.contains(&Some(target)) {
                            continue;
                        }
                        match arc {
                            Geometry::Line { from, to } => target_at(view, target, &[screen(from), screen(to)], None),
                            Geometry::Arc { center, radius_mm, start_rad, sweep_rad } => {
                                let path = arc_points(center, radius_mm, start_rad, sweep_rad, &screen);
                                target_at(view, target, &path, None);
                            }
                            Geometry::Triangle { .. } => {}
                        }
                    }
                }
                Mode::Diameter(style) => {
                    for (id, shape) in geometry.diameter_targets(style) {
                        let target = Target::Diameter(id);
                        if placing && !selected.contains(&Some(target)) {
                            continue;
                        }
                        match shape {
                            Geometry::Line { from, to } => target_at(view, target, &[screen(from), screen(to)], None),
                            Geometry::Arc { center, radius_mm, start_rad, sweep_rad } => {
                                let path = arc_points(center, radius_mm, start_rad, sweep_rad, &screen);
                                target_at(view, target, &path, None);
                            }
                            Geometry::Triangle { .. } => {}
                        }
                    }
                }
            }
        }
        if let Some((_, target, path)) = &nearest {
            if target.is_segment() {
                let width = if matches!(target, Target::Anchor(..)) { 2.5 } else { 3.5 };
                highlight_path(painter, path, width);
            } else {
                painter.circle_stroke(path[0], 6.0, egui::Stroke::new(2.0, SELECTED));
            }
        }
        // Highlight both walls on the section view and the matching hole + group on the parent view.
        if let Step::ConfirmHoleGroup { sheet, view, target, parent_view, parent_circle, candidates, selected, .. } = &self.step
            && *sheet == page.name
        {
            if let Some(section_geom) = page.dimension_views.get(view) {
                for (id, shape) in section_geom.diameter_targets(DiameterStyle::Holes) {
                    if id == *target
                        && let Geometry::Line { from, to } = shape
                    {
                        highlight_path(painter, &[screen(from), screen(to)], 3.5);
                    }
                }
            }
            if let Some(candidate) = candidates.get(*selected) {
                highlight_parent_group(page, *parent_view, *parent_circle, &candidate.members, painter, &screen);
            }
        } else if self.mode == Mode::Diameter(DiameterStyle::Holes)
            && matches!(self.step, Step::First)
            && let Some((hover_view, Target::Diameter(hover_id), _)) = &nearest
            && let Some(section_geom) = page.dimension_views.get(hover_view)
            && let Some(link) = section_geom.section_hole_link(*hover_id)
        {
            for (id, shape) in section_geom.diameter_targets(DiameterStyle::Holes) {
                if id == *hover_id
                    && let Geometry::Line { from, to } = shape
                {
                    highlight_path(painter, &[screen(from), screen(to)], 3.5);
                }
            }
            if let Some(candidate) = link.candidates.first() {
                highlight_parent_group(page, link.parent_view, link.parent_circle_id, &candidate.members, painter, &screen);
            }
        }
        let (_, placement) = cursor?;
        let target = || nearest.map(|(view, target, _)| (view, target));
        match &self.step {
            Step::First if clicked => {
                let (view, first) = target()?;
                let sheet = page.name.clone();
                self.step = match (self.mode, first) {
                    (Mode::Radius(_), Target::Arc(arc)) => {
                        let fraction = page.dimension_views[&view].radius_fraction(arc, placement)?;
                        Step::PlaceRadius { sheet, view, arc, fraction }
                    }
                    (Mode::SharedRadius, Target::Arc(arc)) => {
                        let fraction = page.dimension_views[&view].radius_fraction(arc, placement)?;
                        Step::SecondRadius { sheet, view, arc, fraction }
                    }
                    (Mode::Diameter(style), Target::Diameter(id)) => {
                        let fraction = page.dimension_views[&view].diameter_fraction(id, style, placement)?;
                        if style == DiameterStyle::Holes
                            && let Some(link) = page.dimension_views[&view].section_hole_link(id)
                        {
                            Step::ConfirmHoleGroup {
                                sheet,
                                view,
                                target: id,
                                fraction,
                                parent_view: link.parent_view,
                                parent_circle: link.parent_circle_id,
                                candidates: link.candidates.clone(),
                                selected: 0,
                            }
                        } else {
                            Step::PlaceDiameter { sheet, view, target: id, fraction, hole_group: None }
                        }
                    }
                    (Mode::Slope(format), Target::LeaderEdge(edge)) => {
                        let fraction = page.dimension_views[&view].slope_fraction(edge, placement)?;
                        if format == SlopeFormat::Taper {
                            Step::SecondLeader { sheet, view, first_edge: edge, fraction }
                        } else {
                            Step::PlaceSlope { sheet, view, edge, opposite: None, fraction }
                        }
                    }
                    (Mode::RectSection, Target::LeaderEdge(first_edge)) => {
                        let fraction = page.dimension_views[&view].edge_fraction(first_edge, placement)?;
                        Step::SecondLeader { sheet, view, first_edge, fraction }
                    }
                    (Mode::ArcLength | Mode::Chamfer, _) => Step::Place { sheet, view, first, second: None },
                    _ => Step::Second { sheet, view, first },
                };
            }
            Step::SecondLeader { view, first_edge, fraction, .. } if clicked => {
                let (picked_view, Target::LeaderEdge(second_edge)) = target()? else { return None };
                let geometry = &page.dimension_views[&picked_view];
                if self.mode == Mode::Slope(SlopeFormat::Taper) {
                    self.invalid_pair = picked_view != *view || geometry.taper_gradient(*first_edge, second_edge).is_none();
                    if !self.invalid_pair {
                        self.step = Step::PlaceSlope {
                            sheet: page.name.clone(),
                            view: *view,
                            edge: *first_edge,
                            opposite: Some(second_edge),
                            fraction: *fraction,
                        };
                    }
                    return None;
                }
                let pair = [format!("{first_edge:?}"), format!("{second_edge:?}")];
                self.invalid_pair = picked_view != *view || second_edge == *first_edge || !geometry.rect_section_pair(&pair);
                if !self.invalid_pair {
                    self.step = Step::PlaceRect { sheet: page.name.clone(), view: *view, edges: [*first_edge, second_edge], fraction: *fraction };
                }
            }
            Step::SecondRadius { view, arc: first_arc, fraction: first_fraction, .. } if clicked => {
                let (picked_view, Target::Arc(second_arc)) = target()? else { return None };
                let geometry = &page.dimension_views[&picked_view];
                let r1 = geometry.arc_radius(*first_arc);
                let r2 = geometry.arc_radius(second_arc);
                self.invalid_pair =
                    picked_view != *view || second_arc == *first_arc || !matches!((r1, r2), (Some(a), Some(b)) if (a - b).abs() <= 1e-6 * a.max(1.0));
                if !self.invalid_pair {
                    let second_fraction = geometry.radius_fraction(second_arc, placement)?;
                    self.step = Step::PlaceSharedRadius {
                        sheet: page.name.clone(),
                        view: *view,
                        first: (*first_arc, *first_fraction),
                        second: (second_arc, second_fraction),
                    };
                }
            }
            Step::Second { view, first, .. } => {
                let (view, first) = (*view, *first);
                let valid = target().filter(|(picked_view, second)| *picked_view == view && !Self::same_support(first, *second));
                if clicked {
                    if let Some((picked_view, second)) = valid {
                        let second = Some(second);
                        let dimension = self.dimension(picked_view, first, second, placement)?;
                        let geometry = &page.dimension_views[&picked_view];
                        self.invalid_pair = match &dimension {
                            DrawingAnnotation::Linear(dimension) => geometry.resolve(dimension).is_none(),
                            DrawingAnnotation::Angular(dimension) => !geometry.angular_pair(&dimension.edges),
                            DrawingAnnotation::ArcLength(_)
                            | DrawingAnnotation::Radius(_)
                            | DrawingAnnotation::Diameter(_)
                            | DrawingAnnotation::Slope(_)
                            | DrawingAnnotation::Chamfer(_)
                            | DrawingAnnotation::RectSection(_)
                            | DrawingAnnotation::Leader(_)
                            | DrawingAnnotation::Roughness(_) => return None,
                        };
                        if !self.invalid_pair {
                            self.step = Step::Place { sheet: page.name.clone(), view: picked_view, first, second };
                            return Some(Placement { dimension, confirmed: false, standard_placement: false });
                        }
                        return None;
                    }
                    if let (Mode::Linear(_), Some(edge)) = (self.mode, Self::edge_of_first(first)) {
                        let dimension = self.edge_span(view, edge, placement)?;
                        if matches!(&dimension, DrawingAnnotation::Linear(d) if page.dimension_views.get(&view)?.resolve(d).is_some()) {
                            return Some(Placement { dimension, confirmed: true, standard_placement: false });
                        }
                    }
                    return None;
                }
                if let Some((picked_view, second)) = valid
                    && matches!(self.mode, Mode::Linear(_))
                {
                    let dimension = self.dimension(picked_view, first, Some(second), placement)?;
                    if matches!(&dimension, DrawingAnnotation::Linear(d) if page.dimension_views.get(&picked_view)?.resolve(d).is_some()) {
                        return Some(Placement { dimension, confirmed: false, standard_placement: false });
                    }
                    return None;
                }
                if let (Mode::Linear(_), Some(edge)) = (self.mode, Self::edge_of_first(first)) {
                    let dimension = self.edge_span(view, edge, placement)?;
                    if matches!(&dimension, DrawingAnnotation::Linear(d) if page.dimension_views.get(&view)?.resolve(d).is_some()) {
                        return Some(Placement { dimension, confirmed: false, standard_placement: false });
                    }
                }
                return None;
            }
            Step::PlaceRadius { view, arc, fraction, .. } => {
                let Mode::Radius(line_style) = self.mode else { return None };
                let dimension = self.radius_annotation(*view, *arc, *fraction, placement, line_style);
                return Some(Placement { dimension, confirmed: clicked, standard_placement: false });
            }
            Step::PlaceSharedRadius { view, first, second, .. } => {
                let dimension = DrawingAnnotation::Radius(RadiusDimension {
                    view: *view,
                    arc: format!("{:?}", first.0),
                    fraction: first.1,
                    placement,
                    line_style: RadiusStyle::Short,
                    shared_arcs: vec![RadiusAnchor { arc: format!("{:?}", second.0), fraction: second.1 }],
                    sphere: SpherePrefix::None,
                    reference: self.reference,
                    role: self.role,
                    qualifier: self.qualifier,
                    note: None,
                    note_below: None,
                    tolerance: None,
                });
                return Some(Placement { dimension, confirmed: clicked, standard_placement: false });
            }
            Step::PlaceDiameter { view, target: id, fraction, hole_group, .. } => {
                let Mode::Diameter(diameter_style) = self.mode else { return None };
                let dimension = self.diameter_annotation(*view, *id, *fraction, placement, diameter_style, hole_group.clone());
                return Some(Placement { dimension, confirmed: clicked, standard_placement: false });
            }
            Step::PlaceSlope { view, edge, opposite, fraction, .. } => {
                let Mode::Slope(format) = self.mode else { return None };
                let dimension = DrawingAnnotation::Slope(SlopeDimension {
                    view: *view,
                    direct: self.direct,
                    slope_edge: format!("{edge:?}"),
                    opposite: opposite.map(|id| format!("{id:?}")),
                    fraction: *fraction,
                    placement,
                    format,
                    reference: self.reference,
                    role: self.role,
                    qualifier: self.qualifier,
                    note: None,
                    note_below: None,
                });
                return Some(Placement { dimension, confirmed: clicked, standard_placement: false });
            }
            Step::PlaceRect { view, edges, fraction, .. } => {
                let dimension = DrawingAnnotation::RectSection(RectSectionDimension {
                    view: *view,
                    rect_edges: edges.map(|id| format!("{id:?}")),
                    fraction: *fraction,
                    placement,
                    reference: self.reference,
                    role: self.role,
                    qualifier: self.qualifier,
                    note: None,
                    note_below: None,
                    tolerance: None,
                });
                return Some(Placement { dimension, confirmed: clicked, standard_placement: false });
            }
            Step::Place { view, first, second, .. } => {
                let dimension = self.dimension(*view, *first, *second, placement)?;
                return Some(Placement { dimension, confirmed: clicked, standard_placement: false });
            }
            _ => {}
        }
        None
    }
}

fn hole_group_candidate_label(i18n: &crate::i18n::I18n, candidate: &HoleGroupCandidate) -> String {
    let kind = match candidate.kind {
        HoleGroupKind::CircularRow => i18n.t("drawing-hole-group-kind-circular", "circular row"),
        HoleGroupKind::Grid => i18n.t("drawing-hole-group-kind-grid", "grid"),
        HoleGroupKind::LinearRow => i18n.t("drawing-hole-group-kind-linear", "linear row"),
    };
    let dia = format!("{:.0}", candidate.diameter_mm);
    if let Some(pitch) = candidate.pitch_diameter_mm {
        format!("{} отв. ⌀{dia} ({kind}, ⌀{pitch:.0})", candidate.count)
    } else {
        format!("{} отв. ⌀{dia} ({kind})", candidate.count)
    }
}

fn highlight_parent_group(
    page: &DrawingPage,
    parent_view: DimensionView,
    parent_circle: TopoId,
    members: &[TopoId],
    painter: &egui::Painter,
    screen: &impl Fn([f64; 2]) -> Pos2,
) {
    let Some(parent_geom) = page.dimension_views.get(&parent_view) else { return };
    for &member in members {
        if member == parent_circle {
            continue;
        }
        if let Some(Geometry::Arc { center, radius_mm, start_rad, sweep_rad }) = parent_geom.projected_circle_paper(member) {
            let path = arc_points(center, radius_mm, start_rad, sweep_rad, screen);
            highlight_path_colored(painter, &path, 2.5, GROUP_HIGHLIGHT);
        }
    }
    if let Some(Geometry::Arc { center, radius_mm, start_rad, sweep_rad }) = parent_geom.projected_circle_paper(parent_circle) {
        let path = arc_points(center, radius_mm, start_rad, sweep_rad, screen);
        highlight_path_colored(painter, &path, 3.5, SELECTED);
    }
}

fn highlight_path_colored(painter: &egui::Painter, path: &[Pos2], width: f32, color: egui::Color32) {
    let stroke = egui::Stroke::new(width, color);
    if let &[from, to] = path {
        painter.line_segment([from, to], stroke);
    } else if path.len() > 1 {
        painter.add(egui::Shape::line(path.to_vec(), stroke));
    }
}

fn highlight_path(painter: &egui::Painter, path: &[Pos2], width: f32) {
    highlight_path_colored(painter, path, width, SELECTED);
}

fn smart_shape_path(shape: Geometry, screen: &impl Fn([f64; 2]) -> Pos2) -> Option<Vec<Pos2>> {
    match shape {
        Geometry::Line { from, to } => Some(vec![screen(from), screen(to)]),
        Geometry::Arc { center, radius_mm, start_rad, sweep_rad } => Some(arc_points(center, radius_mm, start_rad, sweep_rad, screen)),
        Geometry::Triangle { .. } => None,
    }
}

fn nearest_smart_target(
    targets: &[SmartTarget],
    pointer: Pos2,
    active_view: Option<DimensionView>,
    screen: &impl Fn([f64; 2]) -> Pos2,
) -> Option<(DimensionView, Target, Vec<Pos2>)> {
    let mut nearest = None;
    let mut score = (f32::INFINITY, true);
    for pick in targets {
        if active_view.is_some_and(|view| view != pick.view) {
            continue;
        }
        let is_segment = pick.target.is_segment();
        for &shape in &pick.shapes {
            let Some(path) = smart_shape_path(shape, screen) else { continue };
            let from = path[0];
            let distance_sq = if is_segment { path_distance_sq(pointer, &path) } else { pointer.distance_sq(from) };
            if distance_sq < PICK_RADIUS_SQ {
                let distance = distance_sq.sqrt();
                if (distance, is_segment) < score {
                    score = (distance, is_segment);
                    nearest = Some((pick.view, pick.target, path));
                }
            }
        }
    }
    nearest
}

fn highlight_smart_picks(targets: &[SmartTarget], picks: &[(DimensionView, Target)], painter: &egui::Painter, screen: &impl Fn([f64; 2]) -> Pos2) {
    for &(view, target) in picks {
        for pick in targets.iter().filter(|pick| pick.view == view && pick.target == target) {
            for &shape in &pick.shapes {
                let Some(path) = smart_shape_path(shape, screen) else { continue };
                if target.is_segment() {
                    let width = if matches!(target, Target::Anchor(..)) { 2.0 } else { 3.0 };
                    highlight_path(painter, &path, width);
                } else if painter.clip_rect().contains(path[0]) {
                    painter.circle_filled(path[0], 5.0, SELECTED);
                    painter.circle_stroke(path[0], 6.0, egui::Stroke::new(1.0, SELECTED));
                }
            }
        }
    }
}

fn highlight_smart_hover(painter: &egui::Painter, target: Target, path: &[Pos2]) {
    if target.is_segment() {
        highlight_path(painter, path, 3.5);
    } else if painter.clip_rect().contains(path[0]) {
        painter.circle_stroke(path[0], 6.0, egui::Stroke::new(2.0, SELECTED));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mcadr_drawing::font::FontStore;

    #[test]
    fn ordinate_keeps_the_origin_and_snapped_placement_until_reset() {
        let anchor = |name| Target::Anchor(TopoId::derive(name).finish(), AnchorKind::Center);
        let origin = anchor("origin");
        let view = DimensionView::Top;
        for direction in [LinearDirection::Horizontal, LinearDirection::Vertical] {
            let mut tool = DimensionTool::new(Mode::Linear(direction));
            tool.series = Series::Ordinate;
            tool.square = true;
            tool.step = Step::Place { sheet: "drawing".into(), view, first: origin, second: Some(anchor("first")) };
            let snapped = [120.0, 60.0];
            tool.finish(snapped);
            let Step::Second { first, .. } = tool.step else { panic!("expected the previous origin") };
            assert!(first == origin);
            let cursor = [95.0, 48.0];
            let next = |tool: &DimensionTool| {
                let Some(DrawingAnnotation::Linear(dimension)) = tool.dimension(view, first, Some(anchor("next")), cursor) else {
                    panic!("expected an ordinate")
                };
                assert!(dimension.from_zero && !dimension.square);
                dimension.placement
            };
            assert_eq!(next(&tool), snapped);
            tool.reset();
            assert_eq!(next(&tool), cursor);
        }
    }

    #[test]
    fn places_a_dimension_between_two_bend_axes() {
        let graph = mcadr_model::parse(include_str!("../../../../examples/sheet_drawing_a4.json")).unwrap();
        let evaluation = mcadr_graph::Evaluator::default().evaluate(&graph);
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let pages = mcadr_model::drawing::layout_graph_sheets(&graph, &evaluation, None, &Default::default(), &fonts).unwrap();
        let page = &pages[1];
        let geometry = page.dimension_views.get(&DimensionView::Flat).unwrap();
        let mut axes = geometry
            .targets(LinearDirection::Vertical)
            .filter(|(_, kind, _)| *kind == AnchorKind::Bend)
            .map(|(_, _, [a, b])| [(a[0] + b[0]) / 2.0, a[1]])
            .collect::<Vec<_>>();
        axes.sort_by(|a, b| a[1].total_cmp(&b[1]));
        let first = axes[0];
        let second = *axes.last().unwrap();
        let placement = [220.0, 100.0];

        let mut tool = DimensionTool::new(Mode::Linear(LinearDirection::Vertical));
        let screen = |[x, y]: [f64; 2]| egui::pos2((x * 10.0) as f32, (y * 10.0) as f32);
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            assert!(tool.on_page(page, ui.painter(), screen, Some((screen(first), first)), false).is_none());
            assert!(matches!(tool.step, Step::First));
            assert!(tool.on_page(page, ui.painter(), screen, Some((screen(first), first)), true).is_none());
            assert!(matches!(
                tool.on_page(page, ui.painter(), screen, Some((screen(second), second)), true),
                Some(Placement { confirmed: false, .. })
            ));
            let Some(Placement { dimension: DrawingAnnotation::Linear(dimension), confirmed: true, .. }) =
                tool.on_page(page, ui.painter(), screen, Some((screen(placement), placement)), true)
            else {
                panic!("expected a confirmed dimension");
            };
            assert_eq!(dimension.anchors.map(|anchor| anchor.kind), [AnchorKind::Bend; 2]);
            assert_eq!(dimension.placement, placement);
            tool.finish(placement);
            assert!(matches!(tool.step, Step::First));
        });
        output.textures_delta.clear();
    }

    #[test]
    fn slope_and_taper_follow_visible_generators_after_json_roundtrip() {
        let model = serde_json::json!({"format":"mcadr/1","features":[
            {"name":"outline","op":"sketch","sketch":{
                "points":{"a":[0,-2],"b":[40,0],"c":[40,20],"d":[0,22]},
                "lines":{"ab":{"from":"a","to":"b"},"bc":{"from":"b","to":"c"},"cd":{"from":"c","to":"d"},"da":{"from":"d","to":"a"}}}},
            {"name":"body","op":"extrude","inputs":["outline"],"mode":"new","z0":0,"z1":2},
            {"name":"drawing","op":"drawing_sheet","inputs":["body"],"standard":"ESKD","format":"A4"}
        ]});
        let mut graph = mcadr_model::parse(&model.to_string()).unwrap();
        let evaluation = mcadr_graph::Evaluator::default().evaluate(&graph);
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let pages = mcadr_model::drawing::layout_graph_sheets(&graph, &evaluation, None, &Default::default(), &fonts).unwrap();
        let page = &pages[0];
        let geometry = &page.dimension_views[&DimensionView::Top];
        let mut edges: Vec<_> = geometry.slope_targets().collect();
        assert!(geometry.chamfer_targets(false).next().is_none());
        assert_eq!(edges.len(), 2);
        edges.sort_by(|(_, a), (_, b)| b[0][1].total_cmp(&a[0][1]));
        let middle = |[a, b]: [[f64; 2]; 2]| [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
        let first = middle(edges[0].1);
        let second = middle(edges[1].1);
        assert_eq!(geometry.taper_gradient(edges[1].0, edges[0].0), Some(-0.1));
        assert_eq!(geometry.taper_gradient(edges[0].0, edges[0].0), None);
        let screen = |[x, y]: [f64; 2]| egui::pos2((x * 10.0) as f32, (y * 10.0) as f32);
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            for direct in [false, true] {
                for (format, text) in
                    [(SlopeFormat::Ratio, "⌳1:20"), (SlopeFormat::Percent, "⌳5%"), (SlopeFormat::PerMille, "⌳50‰"), (SlopeFormat::Taper, "⌲1:10")]
                {
                    let mut tool = DimensionTool::new(Mode::Slope(format));
                    assert!(!tool.direct);
                    tool.direct = direct;
                    let mut pick = |point| tool.on_page(page, ui.painter(), screen, Some((screen(point), point)), true);
                    assert!(pick(first).is_none());
                    if format == SlopeFormat::Taper {
                        assert!(pick(second).is_none());
                    }
                    let start = if direct {
                        let hover = tool.on_page(page, ui.painter(), screen, Some((screen(first), first)), false).unwrap();
                        let preview = page.preview_annotation(&hover.dimension, &fonts).unwrap();
                        let (label, _) = page.preview_texts(&preview).find(|(_, active)| *active).unwrap();
                        Some(label.anchor)
                    } else {
                        None
                    };
                    let cursor = if direct { [first[0] + 2.0, first[1]] } else { [first[0] + 10.0, first[1] + 10.0] };
                    let placement = tool.on_page(page, ui.painter(), screen, Some((screen(cursor), cursor)), true).unwrap();
                    assert!(placement.confirmed);
                    let json = serde_json::to_string(&placement.dimension).unwrap();
                    let dimension: DrawingAnnotation = serde_json::from_str(&json).unwrap();
                    let DrawingAnnotation::Slope(slope) = &dimension else { panic!("expected slope or taper") };
                    assert_eq!(slope.direct, direct);
                    assert_eq!(slope.placement, cursor);
                    let preview = page.preview_annotation(&dimension, &fonts).unwrap();
                    let (label, _) = page.preview_texts(&preview).find(|(t, active)| *active && t.text == text).unwrap();
                    if let Some(start) = start {
                        assert!(label.anchor[0] > start[0]);
                        assert_eq!(label.anchor[1] == start[1], format == SlopeFormat::Taper);
                    }
                    if direct && format != SlopeFormat::Taper {
                        assert_eq!(format!("{:.2}", label.style.angle_deg), "-2.86");
                    } else {
                        assert_eq!(label.style.angle_deg, 0.0);
                    }
                    let metadata = std::collections::BTreeMap::from([(
                        mcadr_model::drawing::dimensions::METADATA_KEY.to_owned(),
                        serde_json::json!([dimension]),
                    )]);
                    graph.set_metadata(graph.find("drawing").unwrap(), metadata);
                    let saved = mcadr_model::drawing::layout_graph_sheets(&graph, &evaluation, None, &Default::default(), &fonts).unwrap();
                    let saved = &saved[0];
                    assert!(saved.sheet.texts.contains(label));
                    let strokes: Vec<_> = page.preview_strokes(&preview).map(|(stroke, _, _)| stroke).collect();
                    let export = |strokes| mcadr_drawing::pdf::export(&[mcadr_drawing::pdf::Page { sheet: &saved.sheet, strokes }], &fonts).unwrap();
                    assert_eq!(export(&strokes), export(&saved.strokes));
                }
            }
        });
        output.textures_delta.clear();
    }

    #[test]
    fn switch_chamfer_and_slope_modes_in_the_toolbar() {
        use egui_kittest::kittest::Queryable;
        let i18n = crate::i18n::I18n::of("en");
        let mut h = egui_kittest::Harness::builder()
            .with_size([900., 400.])
            .build_ui_state(|ui, view: &mut DrawingView| view.dimension_controls(ui, &i18n), DrawingView::default());
        for (label, enabled) in [
            ("Chamfer 45°", false),
            ("Omit chamfer (leg ≤ 1 mm on paper)", true),
            ("Omit chamfer (leg ≤ 1 mm on paper)", false),
            ("Slope", false),
            ("At surface", true),
            ("On shelf", false),
            ("Taper", false),
            ("Above axis", true),
        ] {
            h.get_by_label(label).click();
            h.run();
            let tool = h.state().dimension.as_ref().unwrap();
            assert_eq!(if tool.mode == Mode::Chamfer { tool.omitted } else { tool.direct }, enabled);
        }
    }

    #[test]
    fn chamfer_measures_leg_on_both_axes() {
        check_chamfer(2.0, 1.0, false, "2×45°");
    }

    #[test]
    fn omitted_chamfer_restores_corner_up_to_one_paper_mm() {
        check_chamfer(0.6, 1.0, true, "0,6×45°");
        check_chamfer(1.0, 1.0, true, "1×45°");
        check_chamfer(2.0, 2.0, true, "2×45°");
    }

    fn check_chamfer(leg: f64, scale: f64, omitted: bool, text: &str) {
        let mut model: serde_json::Value = serde_json::from_str(include_str!("../../../../tests/models/edge-finish.json")).unwrap();
        let feature = model["features"].as_array_mut().unwrap().iter_mut().find(|f| f["name"] == "chamfer").unwrap();
        feature["size"] = serde_json::json!(leg);
        if scale == 2.0 {
            // Force the A4 view to 1:2 without changing the bevel in the top view.
            model["features"][1]["z1"] = serde_json::json!(245);
        }
        model["features"].as_array_mut().unwrap().push(serde_json::json!({
            "name": "drawing", "op": "drawing_sheet", "inputs": ["chamfer"], "standard": "ESKD", "format": "A4"
        }));
        let mut graph = mcadr_model::parse(&model.to_string()).unwrap();
        let evaluation = mcadr_graph::Evaluator::default().evaluate(&graph);
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let pages = mcadr_model::drawing::layout_graph_sheets(&graph, &evaluation, None, &Default::default(), &fonts).unwrap();
        let page = &pages[0];
        let (view, geometry) = page.dimension_views.iter().find(|(_, g)| g.chamfer_targets(false).next().is_some()).expect("visible chamfer");
        assert_eq!(geometry.chamfer_targets(true).next().is_some(), leg / scale <= 1.0);
        let (_, [a, b]) = geometry.chamfer_targets(omitted).next().unwrap();
        assert_eq!(format!("{:.1}", (a[0] - b[0]).abs()), format!("{:.1}", leg / scale));
        let center = [(a[0] + b[0]) / 2., (a[1] + b[1]) / 2.];
        let screen = |[x, y]: [f64; 2]| egui::pos2((x * 10.) as f32, (y * 10.) as f32);
        let mut output = egui::Context::default().run_ui(Default::default(), |ui| {
            let cursors = if omitted {
                &[[center[0] - 10., center[1] - 10.], [center[0] - 20., center[1] - 15.]][..]
            } else {
                &[[center[0] + 15., center[1]], [center[0], center[1] + 15.]][..]
            };
            for &cursor in cursors {
                let mut tool = DimensionTool::new(Mode::Chamfer);
                tool.omitted = omitted;
                let mut pick = |point| tool.on_page(page, ui.painter(), screen, Some((screen(point), point)), true);
                assert!(pick(center).is_none());
                let placed = pick(cursor).unwrap();
                assert!(placed.confirmed);
                let dimension: DrawingAnnotation = serde_json::from_value(serde_json::json!(placed.dimension)).unwrap();
                assert_eq!(dimension.view(), *view);
                let preview = page.preview_annotation(&dimension, &fonts).unwrap();
                let (label, _) = page.preview_texts(&preview).find(|(t, active)| *active && t.text == text).unwrap();
                if omitted {
                    assert!(preview.can_place(page));
                    let tip = [a[0].min(b[0]), a[1].min(b[1])];
                    let segment = |p, q| {
                        page.preview_strokes(&preview).any(|(stroke, _, active)| {
                            !active && matches!(stroke.geometry, Geometry::Line{from,to} if [from,to]==[p,q] || [from,to]==[q,p])
                        })
                    };
                    assert!(!segment(a, b));
                    assert!(segment(a, tip) && segment(b, tip));
                } else {
                    // Short dimensions can use horizontal shelves on either axis.
                    let (extension, _, _) = page.preview_strokes(&preview).find(|(_, _, active)| *active).unwrap();
                    let Geometry::Line { from, to } = extension.geometry else { panic!("expected extension line") };
                    assert_eq!(from[0] == to[0], cursor[0] == center[0]);
                    assert_eq!(from[1] == to[1], cursor[1] == center[1]);
                }
                graph.set_metadata(
                    graph.find("drawing").unwrap(),
                    std::collections::BTreeMap::from([(mcadr_model::drawing::dimensions::METADATA_KEY.to_owned(), serde_json::json!([dimension]))]),
                );
                let saved = mcadr_model::drawing::layout_graph_sheets(&graph, &evaluation, None, &Default::default(), &fonts).unwrap();
                let saved = &saved[0];
                assert!(saved.sheet.texts.contains(label));
                let strokes: Vec<_> = page.preview_strokes(&preview).map(|(stroke, _, _)| stroke).collect();
                let export = |strokes| mcadr_drawing::pdf::export(&[mcadr_drawing::pdf::Page { sheet: &saved.sheet, strokes }], &fonts).unwrap();
                assert_eq!(export(&strokes), export(&saved.strokes));
            }
        });
        // The cap edge keeps its ID across edits. The annotation must disappear
        // for unequal offsets and reattach on return to 45°, including at 1 mm.
        if leg == 1.0 {
            let ix = graph.find("chamfer").unwrap();
            for (distance, angle, valid) in [(Some(2.), None, false), (Some(leg), None, true), (None, Some(30.), false), (None, Some(45.), true)] {
                let mut op = graph.nodes()[ix as usize].op.clone();
                let mcadr_ops::Op::EdgeFinish { edge, second, angle_deg, base_faces, .. } = &mut op else { unreachable!() };
                base_faces.insert(edge.clone(), "41f252b3b4add083b31c6912273e650b".into());
                *second = distance.map(mcadr_math::expr::Num::Value);
                *angle_deg = angle.map(mcadr_math::expr::Num::Value);
                graph.set_op(ix, op).unwrap();
                let evaluation = mcadr_graph::Evaluator::default().evaluate(&graph);
                let sheets = mcadr_model::drawing::layout_graph_sheets(&graph, &evaluation, None, &Default::default(), &fonts).unwrap();
                assert_eq!(sheets[0].unresolved_dimensions.is_empty(), valid);
                assert_eq!(sheets[0].sheet.texts.iter().any(|t| t.text == text), valid);
            }
        }
        output.textures_delta.clear();
    }

    fn flange_instances(dimensions: serde_json::Value) -> Vec<DrawingPage> {
        use serde_json::json;
        let mut graph = mcadr_model::parse(include_str!("../../../../tests/models/drawing-flange.json")).unwrap();
        let views = json!([
            {"direction":"front","origin":[89.,238.],"scale":2.},
            {"id":17,"direction":"front","origin":[36.,77.],"scale":0.5}
        ]);
        graph.set_metadata(
            graph.find("drawing").unwrap(),
            [(mcadr_model::drawing::VIEWS_KEY.to_owned(), views), (mcadr_model::drawing::dimensions::METADATA_KEY.to_owned(), dimensions)].into(),
        );
        let evaluation = mcadr_graph::Evaluator::default().evaluate(&graph);
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        mcadr_model::drawing::layout_graph_sheets(&graph, &evaluation, None, &Default::default(), &fonts).unwrap()
    }

    fn flange_screen([x, y]: [f64; 2]) -> Pos2 {
        egui::pos2((x * 5.) as f32, ((297. - y) * 5.) as f32)
    }

    #[test]
    fn lost_diameter_repair_stays_on_its_instance_until_cancelled() {
        use egui_kittest::kittest::Queryable;
        let pages = flange_instances(serde_json::json!([{
            "view":{"instance":17}, "diameter_target":"lost", "fraction":0.25, "placement":[143.,177.]
        }]));
        let i18n = crate::i18n::I18n::of("en");
        let mut h = egui_kittest::Harness::builder().with_size([900., 400.]).build_ui_state(
            |ui, view: &mut DrawingView| {
                view.repair_controls(ui, &i18n, &pages);
                view.dimension_controls(ui, &i18n);
            },
            DrawingView::default(),
        );
        h.get_by_label("Pick anchors").click();
        h.run();
        assert_eq!(h.state().repair.as_ref().unwrap().1.view(), DimensionView::Instance(17));
        let tool = h.state_mut().dimension.as_mut().unwrap();
        let mut output = egui::Context::default().run_ui(Default::default(), |ui| {
            for (point, allowed) in [([106.5, 273.], false), ([106., 217.], true)] {
                tool.on_page(&pages[0], ui.painter(), flange_screen, Some((flange_screen(point), point)), true);
                assert_eq!(matches!(tool.step, Step::PlaceDiameter { view: DimensionView::Instance(17), .. }), allowed);
            }
        });
        output.textures_delta.clear();
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(h.state().repair.is_none() && h.state().dimension.is_none());
        h.get_by_label("Pick anchors").click();
        h.run();
        h.get_by_label("Angular dimension").click();
        h.run();
        assert!(h.state().repair.is_none());
        assert!(h.state().dimension.as_ref().unwrap().mode == Mode::Angular);
    }

    #[test]
    fn diameter_clicks_select_the_instance_at_each_scale() {
        let pages = flange_instances(serde_json::json!([]));
        let page = &pages[0];
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut target = None;
            for (view, point) in [(DimensionView::Front, [106.5, 273.]), (DimensionView::Instance(17), [106., 217.])] {
                let mut tool = DimensionTool::new(Mode::Diameter(DiameterStyle::Inside));
                let mut pick = |point| tool.on_page(page, ui.painter(), flange_screen, Some((flange_screen(point), point)), true);
                pick(point);
                let Some(Placement { dimension: DrawingAnnotation::Diameter(d), confirmed: true, .. }) = pick([point[0] + 10., point[1] + 5.]) else {
                    panic!("expected a diameter on {view:?}");
                };
                assert_eq!(d.view, view);
                assert_eq!(d.fraction, 0.25);
                assert_eq!(target.get_or_insert(d.diameter_target.clone()), &d.diameter_target);
            }
        });
        output.textures_delta.clear();
    }

    #[test]
    fn angular_tool_requires_two_directions_on_the_same_view() {
        let mut model: serde_json::Value = serde_json::from_str(include_str!("../../../../tests/models/edge-finish.json")).unwrap();
        model["features"].as_array_mut().unwrap().push(serde_json::json!({
            "name": "drawing", "op": "drawing_sheet", "inputs": ["box"], "standard": "ESKD", "format": "A4"
        }));
        let graph = mcadr_model::parse(&model.to_string()).unwrap();
        let evaluation = mcadr_graph::Evaluator::default().evaluate(&graph);
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let pages = mcadr_model::drawing::layout_graph_sheets(&graph, &evaluation, None, &Default::default(), &fonts).unwrap();
        let page = &pages[0];
        let geometry = &page.dimension_views[&DimensionView::Top];
        let middle = |[a, b]: [[f64; 2]; 2]| [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
        let (horizontal_id, horizontal) = geometry.angular_targets().find(|(_, [a, b])| a[1] == b[1]).unwrap();
        let (vertical_id, vertical) = geometry.angular_targets().find(|(_, [a, b])| a[0] == b[0]).unwrap();
        let (first, second) = (middle(horizontal), middle(vertical));
        let other_view = middle(page.dimension_views[&DimensionView::Front].angular_targets().next().unwrap().1);
        let placement = [85.0, 74.0];
        let mut tool = DimensionTool::new(Mode::Angular);
        tool.series = Series::Baseline;
        let screen = |[x, y]: [f64; 2]| egui::pos2((x * 10.0) as f32, (y * 10.0) as f32);
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut pick = |point| tool.on_page(page, ui.painter(), screen, Some((screen(point), point)), true);
            assert!(pick(first).is_none());
            assert!(pick(other_view).is_none());
            assert!(pick(first).is_none());
            assert!(matches!(pick(second), Some(Placement { confirmed: false, .. })));
            let Some(Placement { dimension: DrawingAnnotation::Angular(dimension), confirmed: true, .. }) = pick(placement) else {
                panic!("expected a confirmed angular dimension");
            };
            assert_eq!(dimension.view, DimensionView::Top);
            assert_eq!(dimension.edges, [format!("{horizontal_id:?}"), format!("{vertical_id:?}")]);
            assert_eq!(dimension.placement, placement);
            tool.finish(placement);
            assert!(tool.on_page(page, ui.painter(), screen, Some((screen(other_view), other_view)), true).is_none());
            assert!(matches!(&tool.step, Step::Second { sheet, view: DimensionView::Top, first: Target::Edge(id) }
                if sheet == &page.name && *id == horizontal_id));
        });
        output.textures_delta.clear();
    }

    #[test]
    fn clicking_an_arc_and_the_paper_places_length_and_radius_dimensions() {
        let mut model: serde_json::Value = serde_json::from_str(include_str!("../../../../tests/models/edge-finish.json")).unwrap();
        model["features"].as_array_mut().unwrap().push(serde_json::json!({
            "name": "drawing", "op": "drawing_sheet", "inputs": ["fillet"], "standard": "ESKD", "format": "A4"
        }));
        let graph = mcadr_model::parse(&model.to_string()).unwrap();
        let evaluation = mcadr_graph::Evaluator::default().evaluate(&graph);
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let pages = mcadr_model::drawing::layout_graph_sheets(&graph, &evaluation, None, &Default::default(), &fonts).unwrap();
        let page = &pages[0];
        let (&view, id, point) = page
            .dimension_views
            .iter()
            .find_map(|(view, geometry)| {
                let (id, arc) = geometry.arc_targets().next()?;
                let Geometry::Line { from, to } = arc else { return None };
                Some((view, id, std::array::from_fn(|i| (from[i] + to[i]) / 2.0)))
            })
            .expect("visible projected fillet arc");
        let (_, _, [center, _]) = page.dimension_views[&view]
            .targets(LinearDirection::Aligned)
            .find(|&(target, kind, _)| target == id && kind == AnchorKind::Center)
            .expect("center of the projected arc");
        let direction: [f64; 2] = std::array::from_fn(|i| point[i] - center[i]);
        let length = libm::hypot(direction[0], direction[1]);
        let radius_label = std::array::from_fn(|i| point[i] + 20.0 * direction[i] / length);
        let screen = |[x, y]: [f64; 2]| egui::pos2((x * 10.0) as f32, (y * 10.0) as f32);
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            for (mode, placement) in [(Mode::ArcLength, point.map(|coordinate| coordinate + 12.0)), (Mode::Radius(RadiusStyle::Center), radius_label)]
            {
                let mut tool = DimensionTool::new(mode);
                let mut pick = |at, clicked| tool.on_page(page, ui.painter(), screen, Some((screen(at), at)), clicked);
                assert!(pick(point, false).is_none());
                assert!(pick(point, true).is_none());
                let Some(Placement { dimension, confirmed: false, standard_placement: false }) = pick(placement, false) else {
                    panic!("expected a preview after selecting one arc");
                };
                let overlay = page.preview_annotation(&dimension, &fonts).unwrap();
                match mode {
                    Mode::ArcLength => {
                        assert!(
                            page.preview_strokes(&overlay).any(|(stroke, _, preview)| preview && matches!(stroke.geometry, Geometry::Arc { .. }))
                        );
                    }
                    Mode::Radius(_) => {
                        assert!(overlay.can_place(page));
                        assert!(page.preview_texts(&overlay).any(|(label, preview)| preview && label.text == "R2"));
                    }
                    _ => unreachable!(),
                }
                let Some(Placement { dimension, confirmed: true, standard_placement: false }) = pick(placement, true) else {
                    panic!("expected a confirmed dimension");
                };
                assert_eq!(dimension.view(), view);
                assert_eq!(dimension.placement(), placement);
                match (mode, dimension) {
                    (Mode::ArcLength, DrawingAnnotation::ArcLength(dimension)) => assert_eq!(dimension.arc, format!("{id:?}")),
                    (Mode::Radius(style), DrawingAnnotation::Radius(dimension)) => {
                        assert_eq!(dimension.arc, format!("{id:?}"));
                        assert!((0.0..=1.0).contains(&dimension.fraction));
                        assert_eq!(dimension.line_style, style);
                    }
                    _ => panic!("expected the selected dimension type"),
                }
                tool.finish(placement);
                assert!(matches!(tool.step, Step::First));
            }
        });
        output.textures_delta.clear();
    }

    #[test]
    fn clicking_two_points_and_the_paper_places_a_horizontal_dimension() {
        for series in [Series::Single, Series::Baseline, Series::Chain] {
            horizontal_dimension(series);
        }
    }

    fn horizontal_dimension(series: Series) {
        use super::super::{DrawingAction, Preview};

        let graph = mcadr_model::parse(include_str!("../../../../examples/sheet_drawing_a4.json")).unwrap();
        let evaluation = mcadr_graph::Evaluator::default().evaluate(&graph);
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let pages = mcadr_model::drawing::layout_graph_sheets(&graph, &evaluation, None, &Default::default(), &fonts).unwrap();
        let preview = Preview { pages, fonts };
        let page = &preview.pages[1];
        let mut points = page
            .dimension_views
            .get(&DimensionView::Flat)
            .unwrap()
            .targets(LinearDirection::Horizontal)
            .filter(|(_, kind, _)| *kind != AnchorKind::Bend)
            .map(|(_, _, [point, _])| point)
            .collect::<Vec<_>>();
        points.sort_by(|a, b| a[0].total_cmp(&b[0]));

        let mut view = DrawingView { dimension: Some(DimensionTool::new(Mode::Linear(LinearDirection::Horizontal))), ..DrawingView::default() };
        view.dimension.as_mut().unwrap().series = series;
        let ctx = egui::Context::default();
        let bounds = egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(1100.0, 650.0));
        let input = |events| egui::RawInput { screen_rect: Some(bounds), events, ..Default::default() };
        let mut action = None;
        let mut first_frame = ctx.run_ui(input(Vec::new()), |ui| {
            action = preview.show(ui, &mut view, &Default::default(), &Default::default(), |_, _| false);
        });
        let paper = first_frame
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect) if crate::drawing::is_paper_rect(rect) => Some(rect.rect),
                _ => None,
            })
            .max_by(|a, b| a.left().total_cmp(&b.left()))
            .unwrap();
        first_frame.textures_delta.clear();
        assert!(action.is_none());

        let screen = |[x, y]: [f64; 2]| {
            egui::pos2(
                paper.left() + x as f32 * paper.width() / page.sheet.size_mm[0] as f32,
                paper.bottom() - y as f32 * paper.height() / page.sheet.size_mm[1] as f32,
            )
        };
        let mut frame = |events| {
            let mut output = ctx.run_ui(input(events), |ui| {
                action = preview.show(ui, &mut view, &Default::default(), &Default::default(), |_, _| false);
            });
            output.textures_delta.clear();
            (output.shapes, action.take())
        };
        let click =
            |pressed, pos| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        let preview_at = |shapes: &[egui::epaint::ClippedShape], y: f32| {
            assert!(shapes.iter().any(|shape| matches!(
                &shape.shape,
                egui::Shape::LineSegment { points, stroke } if stroke.color == SELECTED && points.iter().all(|p| (p.y - y).abs() < 0.01)
            )));
            assert!(shapes.iter().any(|shape| matches!(
                &shape.shape, egui::Shape::Path(path) if path.fill == SELECTED && path.points.len() == 3
            )));
        };
        for at in [points[0], *points.last().unwrap()] {
            let pos = screen(at);
            assert!(frame(vec![egui::Event::PointerMoved(pos), click(true, pos)]).1.is_none());
            let (shapes, action) = frame(vec![click(false, pos)]);
            assert!(action.is_none());
            if at == *points.last().unwrap() {
                preview_at(&shapes, pos.y);
            }
        }

        let x = page.sheet.size_mm[0] / 2.0;
        let placement = [x, page.sheet.size_mm[1] * 0.9];
        for at in [[x, page.sheet.size_mm[1] * 0.8], placement] {
            let pos = screen(at);
            let (shapes, action) = frame(vec![egui::Event::PointerMoved(pos)]);
            assert!(action.is_none());
            preview_at(&shapes, pos.y);
            assert!(shapes.iter().any(|shape| matches!(
                &shape.shape, egui::Shape::Text(text) if text.fallback_color == SELECTED
            )));
        }

        let (shapes, action) = frame(vec![egui::Event::PointerGone]);
        assert!(action.is_none());
        assert!(!shapes.iter().any(|shape| matches!(
            &shape.shape, egui::Shape::Path(path) if path.fill == SELECTED && path.points.len() == 3
        )));

        let pos = screen(placement);
        assert!(frame(vec![egui::Event::PointerMoved(pos), click(true, pos)]).1.is_none());
        let (_, action) = frame(vec![click(false, pos)]);
        let Some(DrawingAction::AddDimension(target, DrawingAnnotation::Linear(dimension))) = action else { panic!("expected a new dimension") };
        assert_eq!(target.name, page.name);
        assert_eq!(dimension.direction, LinearDirection::Horizontal);
        assert!((dimension.placement[1] - placement[1]).abs() < 1e-3);

        let tool = view.dimension.as_mut().unwrap();
        let previous = match series {
            Series::Single => {
                assert!(matches!(tool.step, Step::First));
                return;
            }
            Series::Baseline | Series::Ordinate => 0,
            Series::Chain => 1,
        };
        let middle = points.iter().copied().find(|p| p[0] > points[0][0] && p[0] < points.last().unwrap()[0]).unwrap();
        let _ = ctx.run_ui(input(Vec::new()), |ui| {
            let pick = |tool: &mut DimensionTool, at| tool.on_page(page, ui.painter(), screen, Some((screen(at), at)), true);
            let repeated = if previous == 0 { points[0] } else { *points.last().unwrap() };
            assert!(pick(tool, repeated).is_none());
            assert!(tool.invalid_pair);
            let Some(Placement { dimension: DrawingAnnotation::Linear(next), confirmed: false, .. }) = pick(tool, middle) else {
                panic!("expected a second dimension preview");
            };
            assert_eq!(next.anchors[0].id, dimension.anchors[previous].id);
            assert_eq!(next.view, dimension.view);
            tool.reset();
            assert!(matches!(tool.step, Step::First));
            assert!(!tool.invalid_pair);
        });
    }

    #[test]
    fn diameter_and_shared_radius_tools_place_annotations() {
        let graph = mcadr_model::parse(include_str!("../../../../examples/sheet_drawing_a4.json")).unwrap();
        let evaluation = mcadr_graph::Evaluator::default().evaluate(&graph);
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let pages = mcadr_model::drawing::layout_graph_sheets(&graph, &evaluation, None, &Default::default(), &fonts).unwrap();
        let page = &pages[1];
        let view = DimensionView::Flat;
        let geometry = &page.dimension_views[&view];
        let screen = |[x, y]: [f64; 2]| egui::pos2((x * 10.0) as f32, (y * 10.0) as f32);
        let ctx = egui::Context::default();

        if let Some((circle_id, Geometry::Arc { center, radius_mm, .. })) = geometry.diameter_targets(DiameterStyle::Inside).into_iter().next() {
            let pick_pt = [center[0] + radius_mm, center[1]];
            let place_pt = [center[0] + radius_mm + 10.0, center[1]];
            let mut tool = DimensionTool::new(Mode::Diameter(DiameterStyle::Inside));
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                assert!(tool.on_page(page, ui.painter(), screen, Some((screen(pick_pt), pick_pt)), true).is_none());
                let Some(Placement { dimension: DrawingAnnotation::Diameter(dim), confirmed: true, .. }) =
                    tool.on_page(page, ui.painter(), screen, Some((screen(place_pt), place_pt)), true)
                else {
                    panic!("expected confirmed diameter");
                };
                assert_eq!(dim.diameter_target, format!("{circle_id:?}"));
                assert_eq!(dim.diameter_style, DiameterStyle::Inside);
            });
            output.textures_delta.clear();
        }
    }

    use crate::app::OpenModels;
    use crate::drawing::Standalone;
    use crate::i18n::I18n;
    use egui::{Color32, Rect};
    use egui_kittest::kittest::Queryable;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    fn bushing_fixture(name: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("mcadr-window-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/revolve.json");
        std::fs::copy(source, dir.join("bushing.json")).unwrap();
        let path = dir.join("sheet.drawing.json");
        let drawing = serde_json::json!({
            "format": "mcadr-drawing/1",
            "source": "bushing.json",
            "sheets": [{
                "name": "sheet", "op": "drawing_sheet", "inputs": ["bushing"],
                "standard": "ESKD", "format": "A4"
            }]
        });
        std::fs::write(&path, serde_json::to_string_pretty(&drawing).unwrap()).unwrap();
        (dir, path)
    }

    fn standard_snapshot(update: impl FnOnce(&mut SmartDimensionRules)) -> serde_json::Value {
        let mut template = mcadr_model::drawing::load_standard("ESKD", None).unwrap();
        update(&mut template.smart_dimensions);
        serde_json::to_value(template).unwrap()
    }

    fn model_fixture(name: &str, model: &str, source: &str, input: &str, standard: Option<serde_json::Value>) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("mcadr-window-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(source), model).unwrap();
        let path = dir.join("sheet.drawing.json");
        let mut sheet = serde_json::json!({
            "name": "sheet", "op": "drawing_sheet", "inputs": [input],
            "standard": "ESKD", "format": "A4"
        });
        if let Some(standard) = standard {
            sheet["metadata"] = serde_json::json!({"drawing_standard": standard});
        }
        let drawing = serde_json::json!({
            "format": "mcadr-drawing/1",
            "source": source,
            "sheets": [sheet]
        });
        std::fs::write(&path, serde_json::to_string_pretty(&drawing).unwrap()).unwrap();
        (dir, path)
    }

    fn polygon_model(points: &[[f64; 2]]) -> String {
        let names = ["a", "b", "c", "d", "e", "f"];
        let points: serde_json::Map<String, serde_json::Value> =
            names.iter().zip(points).map(|(name, point)| ((*name).to_owned(), serde_json::json!(point))).collect();
        let mut lines = serde_json::Map::new();
        for index in 0..points.len() {
            let next = (index + 1) % points.len();
            lines.insert(format!("{}{}", names[index], names[next]), serde_json::json!({"from": names[index], "to": names[next]}));
        }
        serde_json::json!({"format": "mcadr/1", "features": [
            {"name": "outline", "op": "sketch", "sketch": {"points": points, "lines": lines}},
            {"name": "body", "op": "extrude", "inputs": ["outline"], "mode": "new", "z0": 0, "z1": 10}
        ]})
        .to_string()
    }

    fn paper_rect(h: &egui_kittest::Harness<'_, Standalone>) -> Rect {
        h.output()
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(rect) if crate::drawing::is_paper_rect(rect) && rect.rect.width() > 100. => Some(rect.rect),
                _ => None,
            })
            .max_by(|a, b| a.left().total_cmp(&b.left()))
            .unwrap()
    }

    fn screen_on(h: &egui_kittest::Harness<'_, Standalone>, paper: [f64; 2]) -> Pos2 {
        let page = &h.state().pages()[0];
        let rect = paper_rect(h);
        let size = page.sheet.size_mm;
        egui::pos2(rect.left() + (paper[0] / size[0]) as f32 * rect.width(), rect.bottom() - (paper[1] / size[1]) as f32 * rect.height())
    }

    fn click_at(h: &mut egui_kittest::Harness<'_, Standalone>, pos: Pos2) {
        h.hover_at(pos);
        h.run();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE });
            h.step();
        }
        h.run();
    }

    fn settle_preview(h: &mut egui_kittest::Harness<'_, Standalone>) {
        h.run();
        h.state_mut().wait_preview();
        h.run();
    }

    fn collect_texts(shape: &egui::Shape, out: &mut Vec<(String, Pos2, Color32)>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect_texts(shape, out)),
            egui::Shape::Text(text) => out.push((text.galley.text().to_owned(), text.pos, text.fallback_color)),
            _ => {}
        }
    }

    fn preview_texts(h: &egui_kittest::Harness<'_, Standalone>) -> Vec<(String, Pos2)> {
        let mut out = Vec::new();
        for clipped in &h.output().shapes {
            let mut texts = Vec::new();
            collect_texts(&clipped.shape, &mut texts);
            out.extend(texts.into_iter().filter(|(_, _, color)| *color == SELECTED).map(|(text, pos, _)| (text, pos)));
        }
        out
    }

    fn bushing_window(path: PathBuf) -> egui_kittest::Harness<'static, Standalone> {
        let ctx = egui::Context::default();
        let mut drawing = Standalone::open(path, ctx, OpenModels::default());
        drawing.wait_preview();
        let lang = I18n::of("en");
        egui_kittest::Harness::builder().with_size([1400., 900.]).build_ui_state(
            move |ui, drawing: &mut Standalone| {
                drawing.show_with_sections(ui, &BTreeMap::new(), &lang, |_| None, OpenModels::default);
            },
            drawing,
        )
    }

    fn front_top_edge(h: &egui_kittest::Harness<'_, Standalone>) -> ([f64; 2], [f64; 2], TopoId) {
        let page = &h.state().pages()[0];
        let geometry = &page.dimension_views[&DimensionView::Front];
        let mut horizontal: Vec<_> = geometry.edge_targets().filter(|(_, [a, b])| (a[1] - b[1]).abs() < 1e-9 && (a[0] - b[0]).abs() > 1.0).collect();
        horizontal.sort_by(|a, b| a.1[0][1].total_cmp(&b.1[0][1]));
        let (id, [a, b]) = *horizontal.last().unwrap();
        (a, b, id)
    }

    #[test]
    fn window_linear_dimension_previews_follows_cursor_and_places_once() {
        let (dir, path) = bushing_fixture("linear");
        let mut h = bushing_window(path);
        h.run();
        h.get_by_label("Horizontal dimension").click();
        h.run();
        assert!(h.state().view.dimension.is_some());

        let (from, to, edge) = front_top_edge(&h);
        let point = [from[0] + (to[0] - from[0]) * 0.3, from[1]];
        let pos = screen_on(&h, point);
        h.hover_at(pos);
        h.run();
        let edge_screen = [screen_on(&h, from), screen_on(&h, to)];
        assert!(
            h.output().shapes.iter().any(|clipped| matches!(
                &clipped.shape,
                egui::Shape::LineSegment { points, stroke }
                    if stroke.color == SELECTED && points.iter().all(|p| (p.x - points[0].x).abs() < 100.0)
                        && points.iter().any(|p| edge_screen.iter().any(|q| p.distance(*q) < 2.0))
            )),
            "hovered whole edge is highlighted"
        );

        click_at(&mut h, pos);
        assert!(
            matches!(h.state().view.dimension.as_ref().unwrap().step, Step::Second { first: Target::Edge(id), .. } if id == edge),
            "clicking the edge body selects the whole edge, not a point"
        );
        assert!(!h.state().can_undo());

        let placement = [105.0, 238.0];
        let placement_pos = screen_on(&h, placement);
        h.hover_at(placement_pos);
        h.run();
        let first = preview_texts(&h);
        let (first_text, first_pos) = first.iter().find(|(text, _)| text == "6").expect("edge length preview follows the pointer");
        assert_eq!(first_text, "6");
        let moved = [118.0, 244.0];
        h.hover_at(screen_on(&h, moved));
        h.run();
        let second = preview_texts(&h);
        let (_, second_pos) = second.iter().find(|(text, _)| text == "6").expect("edge length preview still follows");
        assert_ne!(*first_pos, *second_pos, "the preview moves with the cursor");
        assert!(!h.state().can_undo(), "preview is not a history step");

        let moved_pos = screen_on(&h, moved);
        click_at(&mut h, moved_pos);
        settle_preview(&mut h);
        let tool = h.state().view.dimension.as_ref().expect("the same dimension stays armed for the next one");
        assert!(matches!(tool.mode, Mode::Linear(LinearDirection::Horizontal)));
        assert!(matches!(tool.step, Step::First));
        assert!(h.state().can_undo(), "error: {:?}", h.state().error_text());
        assert!(h.state().is_modified());
        assert!(h.state().pages()[0].sheet.texts.iter().any(|text| text.text == "6"));
        assert_eq!(h.state().doc().unwrap().sheets()[0]["metadata"][mcadr_model::drawing::dimensions::METADATA_KEY].as_array().unwrap().len(), 1);
        h.state_mut().undo().unwrap();
        h.run();
        h.state_mut().wait_preview();
        h.run();
        let page = &h.state().pages()[0];
        assert!(!page.sheet.texts.iter().any(|text| text.text == "6"));
        assert!(!h.state().is_modified());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn window_linear_dimension_escape_removes_the_preview_without_history() {
        let (dir, path) = bushing_fixture("escape");
        let mut h = bushing_window(path);
        h.run();
        h.get_by_label("Horizontal dimension").click();
        h.run();
        let (from, to, _) = front_top_edge(&h);
        let point = [from[0] + (to[0] - from[0]) * 0.25, from[1]];
        let point_pos = screen_on(&h, point);
        click_at(&mut h, point_pos);
        h.hover_at(screen_on(&h, [108.0, 240.0]));
        h.run();
        assert!(preview_texts(&h).iter().any(|(text, _)| text == "6"), "preview shown before the click");
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(h.state().view.dimension.is_none());
        assert!(!h.state().can_undo());
        assert!(!h.state().is_modified());
        assert!(!preview_texts(&h).iter().any(|(text, _)| text == "6"), "preview is gone after Esc");
        assert!(!h.state().pages()[0].sheet.texts.iter().any(|text| text.text == "6"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn window_diameter_button_picks_the_outer_circle_and_places() {
        let (dir, path) = bushing_fixture("diameter");
        let mut h = bushing_window(path);
        h.run();
        h.get_by_label("Diameter").click();
        h.run();
        assert!(matches!(h.state().view.dimension.as_ref().unwrap().mode, Mode::Diameter(_)));
        let (center, radius) = {
            let page = &h.state().pages()[0];
            let geometry = &page.dimension_views[&DimensionView::Left];
            geometry
                .diameter_targets(DiameterStyle::Inside)
                .into_iter()
                .filter_map(|(_, geometry)| match geometry {
                    Geometry::Arc { center, radius_mm, .. } => Some((center, radius_mm)),
                    _ => None,
                })
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .expect("a projected circle on the left view")
        };
        assert!((radius - 15.0).abs() < 1e-9, "outer radius {radius}");
        let angle = 0.7_f64;
        let pick = [center[0] + radius * libm::cos(angle), center[1] + radius * libm::sin(angle)];
        let pick_pos = screen_on(&h, pick);
        click_at(&mut h, pick_pos);
        assert!(matches!(h.state().view.dimension.as_ref().unwrap().step, Step::PlaceDiameter { .. }));
        let placement = [center[0] + 25.0, center[1] + 20.0];
        h.hover_at(screen_on(&h, placement));
        h.run();
        assert!(preview_texts(&h).iter().any(|(text, _)| text == "⌀30"), "diameter preview: {:?}", preview_texts(&h));
        assert!(!h.state().can_undo());
        let placement_pos = screen_on(&h, placement);
        click_at(&mut h, placement_pos);
        settle_preview(&mut h);
        let tool = h.state().view.dimension.as_ref().expect("diameter stays armed");
        assert!(matches!(tool.mode, Mode::Diameter(_)) && matches!(tool.step, Step::First));
        assert!(h.state().can_undo(), "error: {:?}", h.state().error_text());
        assert!(h.state().pages()[0].sheet.texts.iter().any(|text| text.text == "⌀30"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn front_edges(h: &egui_kittest::Harness<'_, Standalone>) -> Vec<(TopoId, [[f64; 2]; 2])> {
        h.state().pages()[0].dimension_views[&DimensionView::Front].edge_targets().collect()
    }

    #[test]
    fn window_linear_preview_measures_parallel_edge_bodies() {
        let (dir, path) = bushing_fixture("parallel");
        let mut h = bushing_window(path);
        h.run();
        h.get_by_label("Horizontal dimension").click();
        h.run();
        let edges = front_edges(&h);
        let vertical: Vec<_> = edges
            .iter()
            .filter(|(_, [a, b])| (a[0] - b[0]).abs() < 1e-9)
            .filter_map(|(_, [a, b])| {
                let (lo, hi) = if a[1] <= b[1] { (*a, *b) } else { (*b, *a) };
                (hi[1] - lo[1] > 20.0 || (lo[0] - 100.0).abs() < 1e-6).then_some((lo, hi))
            })
            .collect();
        let left = vertical.iter().filter(|(lo, _)| lo[0] < 80.0).min_by(|a, b| a.0[0].total_cmp(&b.0[0])).copied().unwrap();
        let right = vertical.iter().filter(|(lo, _)| lo[0] > 80.0).max_by(|a, b| a.0[0].total_cmp(&b.0[0])).copied().unwrap();
        let body_point = |(lo, hi): ([f64; 2], [f64; 2]), fraction: f64| [lo[0] + (hi[0] - lo[0]) * fraction, lo[1] + (hi[1] - lo[1]) * fraction];
        let left_id = edges.iter().find(|(_, [a, b])| (a[0] - left.0[0]).abs() < 1e-9 && (b[0] - left.0[0]).abs() < 1e-9).unwrap().0;
        let right_id = edges.iter().find(|(_, [a, b])| (a[0] - right.0[0]).abs() < 1e-9 && (b[0] - right.0[0]).abs() < 1e-9).unwrap().0;
        let first = body_point(left, 0.27);
        let second = body_point(right, 0.25);
        assert!((second[0] - first[0] - 30.0).abs() < 1e-9);
        let first_pos = screen_on(&h, first);
        click_at(&mut h, first_pos);
        assert!(
            matches!(h.state().view.dimension.as_ref().unwrap().step, Step::Second { first: Target::Edge(id), .. } if id == left_id),
            "first click is on the edge body"
        );
        let second_pos = screen_on(&h, second);
        click_at(&mut h, second_pos);
        assert!(
            matches!(
                h.state().view.dimension.as_ref().unwrap().step,
                Step::Place { first: Target::Edge(a), second: Some(Target::Edge(b)), .. } if a == left_id && b == right_id
            ),
            "second parallel edge body creates the pair preview"
        );
        let placement = [85.0, 238.0];
        h.hover_at(screen_on(&h, placement));
        h.run();
        let texts = preview_texts(&h);
        assert!(texts.iter().any(|(text, _)| text == "30"), "parallel edge distance preview: {texts:?}");
        assert!(!h.state().can_undo());
        let placement_pos = screen_on(&h, placement);
        click_at(&mut h, placement_pos);
        settle_preview(&mut h);
        let tool = h.state().view.dimension.as_ref().expect("linear stays armed");
        assert!(matches!(tool.mode, Mode::Linear(LinearDirection::Horizontal)) && matches!(tool.step, Step::First));
        assert!(h.state().can_undo());
        assert!(h.state().pages()[0].sheet.texts.iter().any(|text| text.text == "30"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn window_angular_preview_measures_45_degrees_between_profile_edges() {
        let (dir, path) = bushing_fixture("angular");
        let mut h = bushing_window(path);
        h.run();
        h.get_by_label("Angular dimension").click();
        h.run();
        let edges = front_edges(&h);
        let flat = edges
            .iter()
            .filter(|(_, [a, b])| (a[1] - b[1]).abs() < 1e-9)
            .max_by(|a, b| a.1[0][0].max(a.1[1][0]).total_cmp(&b.1[0][0].max(b.1[1][0])))
            .copied()
            .expect("upper step edge");
        let slanted = edges
            .iter()
            .filter(|(_, [a, b])| (a[0] - b[0]).abs() > 1.0 && (a[1] - b[1]).abs() > 1.0)
            .max_by(|a, b| a.1[0][1].max(a.1[1][1]).total_cmp(&b.1[0][1].max(b.1[1][1])))
            .copied()
            .expect("chamfer silhouette edge");
        let body_point = |[a, b]: [[f64; 2]; 2], fraction: f64| [a[0] + (b[0] - a[0]) * fraction, a[1] + (b[1] - a[1]) * fraction];
        let corner = [flat.1[0][0].max(flat.1[1][0]), flat.1[0][1]];
        let flat_pos = screen_on(&h, body_point(flat.1, 0.35));
        click_at(&mut h, flat_pos);
        assert!(
            matches!(h.state().view.dimension.as_ref().unwrap().step, Step::Second { first: Target::Edge(id), .. } if id == flat.0),
            "first angular support is the whole edge"
        );
        let slanted_pos = screen_on(&h, body_point(slanted.1, 0.35));
        click_at(&mut h, slanted_pos);
        assert!(
            matches!(
                h.state().view.dimension.as_ref().unwrap().step,
                Step::Place { first: Target::Edge(a), second: Some(Target::Edge(b)), .. } if a == flat.0 && b == slanted.0
            ),
            "two edge bodies create the angular preview"
        );
        let placement = [corner[0] + 7.0, corner[1] - 4.0];
        h.hover_at(screen_on(&h, placement));
        h.run();
        let texts = preview_texts(&h);
        assert!(texts.iter().any(|(text, _)| text == "45°"), "angular preview: {texts:?}");
        assert!(!h.state().can_undo());
        let placement_pos = screen_on(&h, placement);
        click_at(&mut h, placement_pos);
        settle_preview(&mut h);
        let tool = h.state().view.dimension.as_ref().expect("angular stays armed");
        assert!(matches!(tool.mode, Mode::Angular) && matches!(tool.step, Step::First));
        assert!(h.state().can_undo());
        assert!(h.state().pages()[0].sheet.texts.iter().any(|text| text.text == "45°"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn window_linear_from_circle_center_to_tangent_uses_characteristic_points() {
        let (dir, path) = bushing_fixture("center-tangent");
        let mut h = bushing_window(path);
        h.run();
        h.get_by_label("Horizontal dimension").click();
        h.run();
        let (center, tangent) = {
            let page = &h.state().pages()[0];
            let geometry = &page.dimension_views[&DimensionView::Left];
            let targets: Vec<_> = geometry.targets(LinearDirection::Horizontal).collect();
            let center = targets.iter().find(|(_, kind, _)| *kind == AnchorKind::Center).expect("circle centre").2[0];
            let tangent = targets
                .iter()
                .filter(|(_, kind, _)| *kind == AnchorKind::TangentRight)
                .map(|(_, _, points)| points[0])
                .max_by(|a, b| a[0].total_cmp(&b[0]))
                .expect("outer tangent");
            (center, tangent)
        };
        let horizontal = tangent[0] - center[0];
        assert!((horizontal - 15.0).abs() < 1e-9, "outer radius tangent {horizontal}");
        let center_pos = screen_on(&h, center);
        click_at(&mut h, center_pos);
        assert!(matches!(h.state().view.dimension.as_ref().unwrap().step, Step::Second { .. }));
        let tangent_pos = screen_on(&h, tangent);
        click_at(&mut h, tangent_pos);
        assert!(matches!(h.state().view.dimension.as_ref().unwrap().step, Step::Place { .. }));
        let placement = [center[0] - 8.0, center[1] + 16.0];
        h.hover_at(screen_on(&h, placement));
        h.run();
        assert!(preview_texts(&h).iter().any(|(text, _)| text == "15"), "{:?}", preview_texts(&h));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn window_radius_button_selects_the_projected_circle_curve() {
        let (dir, path) = bushing_fixture("radius");
        let mut h = bushing_window(path);
        h.run();
        h.get_by_label("Radius").click();
        h.run();
        assert!(matches!(h.state().view.dimension.as_ref().unwrap().mode, Mode::Radius(_)));
        let (center, radius) = {
            let page = &h.state().pages()[0];
            let geometry = &page.dimension_views[&DimensionView::Left];
            geometry
                .curve_targets()
                .filter_map(|(_, geometry)| match geometry {
                    Geometry::Arc { center, radius_mm, .. } => Some((center, radius_mm)),
                    _ => None,
                })
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .expect("projected circle curve")
        };
        assert!((radius - 15.0).abs() < 1e-9);
        let angle = 0.7_f64;
        let pick = [center[0] + radius * libm::cos(angle), center[1] + radius * libm::sin(angle)];
        let pick_pos = screen_on(&h, pick);
        click_at(&mut h, pick_pos);
        assert!(matches!(h.state().view.dimension.as_ref().unwrap().step, Step::PlaceRadius { .. }));
        let placement = [center[0] + 28.0, center[1] + 2.0];
        h.hover_at(screen_on(&h, placement));
        h.run();
        assert!(preview_texts(&h).iter().any(|(text, _)| text == "R15"), "{:?}", preview_texts(&h));
        let placement_pos = screen_on(&h, placement);
        click_at(&mut h, placement_pos);
        settle_preview(&mut h);
        let tool = h.state().view.dimension.as_ref().expect("radius stays armed");
        assert!(matches!(tool.mode, Mode::Radius(_)) && matches!(tool.step, Step::First));
        assert!(h.state().can_undo(), "{:?}", h.state().error_text());
        assert!(h.state().pages()[0].sheet.texts.iter().any(|text| text.text == "R15"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn window_two_dimensions_without_repeating_the_button_then_esc_and_independent_undo() {
        let (dir, path) = bushing_fixture("sequence");
        let mut h = bushing_window(path);
        h.run();
        h.get_by_label("Horizontal dimension").click();
        h.run();
        let edges = front_edges(&h);
        let mut horizontal: Vec<_> = edges.iter().filter(|(_, [a, b])| (a[1] - b[1]).abs() < 1e-9 && (a[0] - b[0]).abs() > 5.0).collect();
        horizontal.sort_by(|a, b| a.1[0][1].total_cmp(&b.1[0][1]));
        let bottom = *horizontal.first().unwrap();
        let top = *horizontal.last().unwrap();
        let body_point = |[a, b]: [[f64; 2]; 2]| [a[0] + (b[0] - a[0]) * 0.3, a[1] + (b[1] - a[1]) * 0.3];

        for (edge, placement) in [(top, [105.0, 238.0]), (bottom, [105.0, 172.0])] {
            let edge_pos = screen_on(&h, body_point(edge.1));
            click_at(&mut h, edge_pos);
            assert!(
                matches!(h.state().view.dimension.as_ref().unwrap().step, Step::Second { first: Target::Edge(id), .. } if id == edge.0),
                "the next dimension of the same type starts without pressing its button"
            );
            h.hover_at(screen_on(&h, placement));
            h.run();
            assert!(preview_texts(&h).iter().any(|(text, _)| text == "6"), "edge preview: {:?}", preview_texts(&h));
            let placement_pos = screen_on(&h, placement);
            click_at(&mut h, placement_pos);
            settle_preview(&mut h);
            let tool = h.state().view.dimension.as_ref().expect("the tool remains armed after each placement");
            assert!(matches!(tool.mode, Mode::Linear(LinearDirection::Horizontal)) && matches!(tool.step, Step::First));
        }
        let count = |h: &egui_kittest::Harness<'_, Standalone>, value: &str| {
            h.state().pages()[0].sheet.texts.iter().filter(|text| text.text == value).count()
        };
        assert_eq!(count(&h, "6"), 2, "two consecutive dimensions without pressing the button again");
        assert_eq!(h.state().doc().unwrap().sheets()[0]["metadata"][mcadr_model::drawing::dimensions::METADATA_KEY].as_array().unwrap().len(), 2);
        assert!(h.state().can_undo());

        h.key_press(egui::Key::Escape);
        h.run();
        assert!(h.state().view.dimension.is_none(), "Esc leaves the dimension tool");
        assert_eq!(count(&h, "6"), 2, "Esc keeps placed dimensions");
        assert_eq!(h.state().doc().unwrap().sheets()[0]["metadata"][mcadr_model::drawing::dimensions::METADATA_KEY].as_array().unwrap().len(), 2);
        assert!(h.state().can_undo());

        h.state_mut().undo().unwrap();
        h.run();
        h.state_mut().wait_preview();
        h.run();
        assert_eq!(count(&h, "6"), 1, "undo removes only the last dimension");
        assert_eq!(h.state().doc().unwrap().sheets()[0]["metadata"][mcadr_model::drawing::dimensions::METADATA_KEY].as_array().unwrap().len(), 1);
        assert!(h.state().is_modified());
        h.state_mut().undo().unwrap();
        h.run();
        h.state_mut().wait_preview();
        h.run();
        assert_eq!(count(&h, "6"), 0);
        assert!(!h.state().is_modified());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn aligned_edge_distance_is_perpendicular_and_midpoints_stay_points() {
        let (dir, path) = bushing_fixture("aligned");
        let mut h = bushing_window(path);
        h.run();
        let edges = front_edges(&h);
        let mut vertical: Vec<_> = edges.iter().filter(|(_, [a, b])| a[0] == b[0]).collect();
        vertical.sort_by(|a, b| a.1[0][0].total_cmp(&b.1[0][0]));
        let left = *vertical.first().unwrap();
        let right = *vertical.last().unwrap();
        let mut horizontal: Vec<_> = edges.iter().filter(|(_, [a, b])| a[1] == b[1]).collect();
        horizontal.sort_by(|a, b| b.1[0][1].total_cmp(&a.1[0][1]));
        let top = *horizontal.first().unwrap();
        let step = *horizontal.get(1).unwrap();
        let edge = |id: TopoId| Anchor { id: format!("{id:?}"), kind: AnchorKind::Edge };
        let middle = |id: TopoId| Anchor { id: format!("{id:?}"), kind: AnchorKind::Middle };
        let dimension = |anchors: [Anchor; 2], direction, placement| DrawingDimension {
            view: DimensionView::Front,
            anchors,
            direction,
            placement,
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
        let geometry = &h.state().pages()[0].dimension_views[&DimensionView::Front];

        let aligned = geometry
            .resolve(&dimension([edge(left.0), edge(right.0)], LinearDirection::Aligned, [85.0, 200.0]))
            .expect("parallel vertical edge bodies");
        assert_eq!(aligned.nominal_mm, 30.0, "perpendicular distance, not the shifted-endpoint diagonal");
        assert!((aligned.anchors[0][1] - aligned.anchors[1][1]).abs() < 1e-9, "extension points stay perpendicular: {:?}", aligned.anchors);
        assert!((aligned.anchors[1][0] - aligned.anchors[0][0] - 30.0).abs() < 1e-9);

        let across = geometry
            .resolve(&dimension([edge(top.0), edge(step.0)], LinearDirection::Aligned, [80.0, 220.0]))
            .expect("parallel horizontal edge bodies");
        assert_eq!(across.nominal_mm, 6.0, "parallel horizontal edge distance is vertical, not diagonal");
        assert!((across.anchors[0][0] - across.anchors[1][0]).abs() < 1e-9);

        for direction in [LinearDirection::Aligned, LinearDirection::Horizontal, LinearDirection::Vertical] {
            assert!(
                geometry.resolve(&dimension([edge(top.0), edge(left.0)], direction, [85.0, 220.0])).is_none(),
                "nonparallel whole edges are not a distance pair: {direction:?}"
            );
        }

        let midpoint_pair = geometry
            .resolve(&dimension([middle(top.0), middle(step.0)], LinearDirection::Aligned, [85.0, 220.0]))
            .expect("midpoint pair remains point-to-point");
        let midpoint = |[a, b]: [[f64; 2]; 2]| [f64::midpoint(a[0], b[0]), f64::midpoint(a[1], b[1])];
        let first = midpoint(top.1);
        let second = midpoint(step.1);
        let scale = h.state().pages()[0].views.iter().find(|v| v.key() == DimensionView::Front).unwrap().scale;
        let expected = libm::hypot(second[0] - first[0], second[1] - first[1]) * scale;
        assert!((midpoint_pair.nominal_mm - expected).abs() < 1e-9, "midpoints measure point-to-point: {}", midpoint_pair.nominal_mm);
        assert!((midpoint_pair.nominal_mm - 6.0).abs() > 1.0, "midpoint pair must not become an edge support");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn confirm_hole_group_step_supports_group_choice_single_hole_and_cancel() {
        let group_a = TopoId::derive("test.group.a").finish();
        let group_b = TopoId::derive("test.group.b").finish();
        let target = TopoId::derive("test.section.cyl").finish();
        let parent_circle = TopoId::derive("test.parent.hole").finish();
        let candidates = vec![
            HoleGroupCandidate {
                group_id: group_a,
                count: 6,
                diameter_mm: 10.0,
                pitch_diameter_mm: Some(30.0),
                kind: HoleGroupKind::CircularRow,
                members: vec![parent_circle],
            },
            HoleGroupCandidate {
                group_id: group_b,
                count: 8,
                diameter_mm: 10.0,
                pitch_diameter_mm: Some(48.0),
                kind: HoleGroupKind::CircularRow,
                members: vec![parent_circle],
            },
        ];
        let mut tool = DimensionTool::new(Mode::Diameter(DiameterStyle::Holes));
        tool.step = Step::ConfirmHoleGroup {
            sheet: "sheet".into(),
            view: DimensionView::Instance(2),
            target,
            fraction: 0.5,
            parent_view: DimensionView::Front,
            parent_circle,
            candidates: candidates.clone(),
            selected: 1,
        };
        let Step::ConfirmHoleGroup { selected, candidates: list, .. } = &tool.step else { panic!("expected ConfirmHoleGroup") };
        assert_eq!(list[*selected].group_id, group_b);
        assert_eq!(list[*selected].count, 8);
        let chosen = format!("{:?}", list[*selected].group_id);
        tool.step =
            Step::PlaceDiameter { sheet: "sheet".into(), view: DimensionView::Instance(2), target, fraction: 0.5, hole_group: Some(chosen.clone()) };
        assert!(matches!(&tool.step, Step::PlaceDiameter { hole_group: Some(g), .. } if g == &chosen));

        // Reset cancels back to First.
        let _ = tool.reset();
        assert!(matches!(tool.step, Step::First));

        // Single-hole fallback clears hole_group and switches to DiameterStyle::Outside.
        tool.mode = Mode::Diameter(DiameterStyle::Outside);
        tool.step = Step::PlaceDiameter { sheet: "sheet".into(), view: DimensionView::Instance(2), target, fraction: 0.5, hole_group: None };
        assert!(matches!(tool.mode, Mode::Diameter(DiameterStyle::Outside)));
        assert!(matches!(&tool.step, Step::PlaceDiameter { hole_group: None, .. }));
    }

    #[test]
    fn window_smart_dimension_places_lines_stays_active_and_undoes_separately() {
        let (dir, path) = bushing_fixture("smart-line");
        let mut h = bushing_window(path);
        h.run();
        h.get_by_label("Dimension").click();
        h.run();
        assert!(matches!(h.state().view.dimension.as_ref().unwrap().mode, Mode::Smart));

        let edges = front_edges(&h);
        let mut horizontal: Vec<_> = edges.iter().filter(|(_, [a, b])| (a[1] - b[1]).abs() < 1e-9 && (a[0] - b[0]).abs() > 5.0).collect();
        horizontal.sort_by(|a, b| a.1[0][1].total_cmp(&b.1[0][1]));
        let bottom = *horizontal.first().unwrap();
        let top = *horizontal.last().unwrap();
        let body_point = |[a, b]: [[f64; 2]; 2]| [a[0] + (b[0] - a[0]) * 0.3, a[1] + (b[1] - a[1]) * 0.3];

        for (edge, placement) in [(top, [105.0, 238.0]), (bottom, [105.0, 172.0])] {
            let body = body_point(edge.1);
            let body_pos = screen_on(&h, body);
            h.hover_at(body_pos);
            h.run();
            click_at(&mut h, body_pos);
            {
                let tool = h.state().view.dimension.as_ref().unwrap();
                assert!(matches!(tool.mode, Mode::Smart));
                assert_eq!(tool.smart.picks.len(), 1);
                assert_eq!(tool.smart.candidates.len(), 1, "a straight edge has no ambiguity");
                assert!(matches!(tool.smart.candidates[0].mode, Mode::Linear(LinearDirection::Horizontal)));
            }
            h.key_press(egui::Key::Tab);
            h.run();
            assert_eq!(h.state().view.dimension.as_ref().unwrap().smart.selected, 0, "Tab does nothing for one candidate");

            let placement_pos = screen_on(&h, placement);
            h.hover_at(placement_pos);
            h.run();
            assert!(preview_texts(&h).iter().any(|(text, _)| text == "6"), "smart preview: {:?}", preview_texts(&h));
            let placed_before = h
                .state()
                .doc()
                .and_then(|doc| doc.sheets()[0].get("metadata"))
                .and_then(|m| m.get(mcadr_model::drawing::dimensions::METADATA_KEY))
                .and_then(serde_json::Value::as_array)
                .map_or(0, Vec::len);
            assert_eq!(placed_before, if edge.0 == top.0 { 0 } else { 1 }, "preview is not a history step");
            click_at(&mut h, placement_pos);
            settle_preview(&mut h);
            let tool = h.state().view.dimension.as_ref().expect("the smart tool remains active after placement");
            assert!(matches!(tool.mode, Mode::Smart));
            assert!(tool.smart.picks.is_empty());
            assert!(h.state().can_undo());
        }
        let count = |h: &egui_kittest::Harness<'_, Standalone>, value: &str| {
            h.state().pages()[0].sheet.texts.iter().filter(|text| text.text == value).count()
        };
        assert_eq!(count(&h, "6"), 2);
        assert_eq!(h.state().doc().unwrap().sheets()[0]["metadata"][mcadr_model::drawing::dimensions::METADATA_KEY].as_array().unwrap().len(), 2);
        let annotations: Vec<DrawingAnnotation> = h.state().doc().unwrap().sheets()[0]["metadata"][mcadr_model::drawing::dimensions::METADATA_KEY]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| serde_json::from_value(value.clone()).unwrap())
            .collect();
        assert!(
            annotations.iter().all(|annotation| matches!(annotation, DrawingAnnotation::Linear(d) if d.direction == LinearDirection::Horizontal))
        );

        h.state_mut().undo().unwrap();
        h.run();
        h.state_mut().wait_preview();
        h.run();
        assert_eq!(count(&h, "6"), 1, "undo removes only the last smart dimension");
        assert_eq!(h.state().doc().unwrap().sheets()[0]["metadata"][mcadr_model::drawing::dimensions::METADATA_KEY].as_array().unwrap().len(), 1);
        h.state_mut().undo().unwrap();
        h.run();
        h.state_mut().wait_preview();
        h.run();
        assert_eq!(count(&h, "6"), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn smart_inclined_edge(h: &egui_kittest::Harness<'_, Standalone>) -> (DimensionView, TopoId, [[f64; 2]; 2]) {
        let page = &h.state().pages()[0];
        page.dimension_views
            .iter()
            .find_map(|(&view, geometry)| {
                geometry.edge_targets().find(|(_, [a, b])| a[0] != b[0] && a[1] != b[1]).map(|(id, segment)| (view, id, segment))
            })
            .expect("an inclined edge")
    }

    fn smart_mode_after_hover(h: &mut egui_kittest::Harness<'_, Standalone>, cursor: [f64; 2]) -> Mode {
        let pos = screen_on(h, cursor);
        h.hover_at(pos);
        h.run();
        let tool = h.state().view.dimension.as_ref().unwrap();
        tool.smart.candidates.first().expect("a candidate").mode
    }

    #[test]
    fn window_smart_inclined_edge_follows_cursor_and_direction_zone_rule() {
        let model = polygon_model(&[[0.0, 0.0], [30.0, 0.0], [50.0, 15.0], [20.0, 15.0]]);
        let (dir, path) = model_fixture("smart-inclined", &model, "part.json", "body", None);
        let mut h = bushing_window(path);
        h.run();
        assert!(!h.state().pages().is_empty(), "loading failed: {:?}", h.state().error_text());
        h.get_by_label("Dimension").click();
        h.run();
        let (view, id, segment) = smart_inclined_edge(&h);
        let body = [segment[0][0] + (segment[1][0] - segment[0][0]) * 0.3, segment[0][1] + (segment[1][1] - segment[0][1]) * 0.3];
        let body_pos = screen_on(&h, body);
        click_at(&mut h, body_pos);
        {
            let tool = h.state().view.dimension.as_ref().unwrap();
            assert_eq!(tool.smart.picks, vec![(view, Target::Edge(id))]);
        }
        let mid = [(segment[0][0] + segment[1][0]) * 0.5, (segment[0][1] + segment[1][1]) * 0.5];
        let d = [segment[1][0] - segment[0][0], segment[1][1] - segment[0][1]];
        let len = libm::hypot(d[0], d[1]);
        let perpendicular = [-d[1] / len, d[0] / len];
        let top = segment[0][1].max(segment[1][1]) + 5.0;
        let right = segment[0][0].max(segment[1][0]) + 5.0;
        assert_eq!(smart_mode_after_hover(&mut h, [mid[0], top]), Mode::Linear(LinearDirection::Horizontal));
        assert_eq!(smart_mode_after_hover(&mut h, [right, mid[1]]), Mode::Linear(LinearDirection::Vertical));
        assert_eq!(
            smart_mode_after_hover(&mut h, [mid[0] + perpendicular[0] * 1.5, mid[1] + perpendicular[1] * 1.5]),
            Mode::Linear(LinearDirection::Aligned)
        );

        let cos20 = libm::cos(20.0f64.to_radians());
        let sin20 = libm::sin(20.0f64.to_radians());
        let unit = [d[0] / len, d[1] / len];
        let offset = [perpendicular[0] * cos20 + unit[0] * sin20, perpendicular[1] * cos20 + unit[1] * sin20];
        let zone_cursor = [mid[0] + offset[0] * 1.5, mid[1] + offset[1] * 1.5];
        assert_eq!(smart_mode_after_hover(&mut h, zone_cursor), Mode::Linear(LinearDirection::Horizontal));
        std::fs::remove_dir_all(dir).unwrap();

        let standard = standard_snapshot(|rules| rules.direction_zone_deg = 30.0);
        let (dir, path) = model_fixture("smart-inclined-zone", &model, "part.json", "body", Some(standard));
        let mut h = bushing_window(path);
        h.run();
        assert!(!h.state().pages().is_empty(), "loading failed: {:?}", h.state().error_text());
        h.get_by_label("Dimension").click();
        h.run();
        let (_, _, segment) = smart_inclined_edge(&h);
        let body = [segment[0][0] + (segment[1][0] - segment[0][0]) * 0.3, segment[0][1] + (segment[1][1] - segment[0][1]) * 0.3];
        let body_pos = screen_on(&h, body);
        click_at(&mut h, body_pos);
        assert_eq!(smart_mode_after_hover(&mut h, zone_cursor), Mode::Linear(LinearDirection::Aligned));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn window_smart_second_click_switches_to_angular_and_click_empty_places() {
        let (dir, path) = bushing_fixture("smart-angular");
        let mut h = bushing_window(path);
        h.run();
        h.get_by_label("Dimension").click();
        h.run();
        let edges = front_edges(&h);
        let flat = edges
            .iter()
            .filter(|(_, [a, b])| (a[1] - b[1]).abs() < 1e-9)
            .max_by(|a, b| a.1[0][0].max(a.1[1][0]).total_cmp(&b.1[0][0].max(b.1[1][0])))
            .copied()
            .expect("upper step edge");
        let slanted = edges
            .iter()
            .filter(|(_, [a, b])| (a[0] - b[0]).abs() > 1.0 && (a[1] - b[1]).abs() > 1.0)
            .max_by(|a, b| a.1[0][1].max(a.1[1][1]).total_cmp(&b.1[0][1].max(b.1[1][1])))
            .copied()
            .expect("chamfer silhouette edge");
        let body_point = |[a, b]: [[f64; 2]; 2], fraction: f64| [a[0] + (b[0] - a[0]) * fraction, a[1] + (b[1] - a[1]) * fraction];
        let corner = [flat.1[0][0].max(flat.1[1][0]), flat.1[0][1]];
        let flat_pos = screen_on(&h, body_point(flat.1, 0.35));
        click_at(&mut h, flat_pos);
        assert_eq!(h.state().view.dimension.as_ref().unwrap().smart.picks.len(), 1);
        let slanted_pos = screen_on(&h, body_point(slanted.1, 0.35));
        h.hover_at(slanted_pos);
        h.run();
        click_at(&mut h, slanted_pos);
        {
            let tool = h.state().view.dimension.as_ref().unwrap();
            assert_eq!(tool.smart.picks.len(), 2, "second geometry switches to the pair");
            assert!(matches!(tool.smart.candidates[0].mode, Mode::Angular));
            assert!(tool.smart.candidates[0].targets.iter().all(|target| matches!(target, Target::Edge(_))));
        }
        assert!(!h.state().can_undo(), "the second geometry click must not place the first candidate");
        let placement = [corner[0] + 7.0, corner[1] - 4.0];
        let placement_pos = screen_on(&h, placement);
        h.hover_at(placement_pos);
        h.run();
        assert!(preview_texts(&h).iter().any(|(text, _)| text == "45°"), "angular preview: {:?}", preview_texts(&h));
        click_at(&mut h, placement_pos);
        settle_preview(&mut h);
        assert!(h.state().can_undo());
        let annotation: DrawingAnnotation =
            serde_json::from_value(h.state().doc().unwrap().sheets()[0]["metadata"][mcadr_model::drawing::dimensions::METADATA_KEY][0].clone())
                .unwrap();
        assert!(matches!(annotation, DrawingAnnotation::Angular(_)));
        assert!(h.state().pages()[0].sheet.texts.iter().any(|text| text.text == "45°"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn window_smart_chamfer_tab_enter_space_and_escape() {
        let (dir, path) = model_fixture("smart-chamfer", include_str!("../../../../tests/models/edge-finish.json"), "part.json", "chamfer", None);
        let mut h = bushing_window(path);
        h.run();
        let placed_count = |h: &egui_kittest::Harness<'_, Standalone>| {
            h.state()
                .doc()
                .and_then(|doc| doc.sheets()[0].get("metadata"))
                .and_then(|metadata| metadata.get(mcadr_model::drawing::dimensions::METADATA_KEY))
                .and_then(serde_json::Value::as_array)
                .map_or(0, Vec::len)
        };
        h.get_by_label("Dimension").click();
        h.run();
        let (view, id, segment, center) = {
            let page = &h.state().pages()[0];
            let (view, geometry) =
                page.dimension_views.iter().find(|(_, geometry)| geometry.chamfer_targets(false).next().is_some()).expect("chamfer view");
            let (id, [a, b]) = geometry.chamfer_targets(false).next().unwrap();
            (*view, id, [a, b], [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5])
        };
        let body = [segment[0][0] + (segment[1][0] - segment[0][0]) * 0.3, segment[0][1] + (segment[1][1] - segment[0][1]) * 0.3];
        let body_pos = screen_on(&h, body);
        click_at(&mut h, body_pos);
        {
            let tool = h.state().view.dimension.as_ref().unwrap();
            assert_eq!(tool.smart.picks, vec![(view, Target::Edge(id))]);
            assert_eq!(tool.smart.candidates.len(), 2);
            assert_eq!(tool.smart.candidates[0].mode, Mode::Chamfer);
            assert!(matches!(tool.smart.candidates[1].mode, Mode::Linear(_)));
            assert_eq!(tool.smart.selected, 0);
        }
        let placement = [center[0] + 30.0, center[1]];
        let placement_pos = screen_on(&h, placement);
        h.hover_at(placement_pos);
        h.run();
        assert!(preview_texts(&h).iter().any(|(text, _)| text.contains("45°")), "chamfer preview: {:?}", preview_texts(&h));
        h.key_press(egui::Key::Tab);
        h.run();
        {
            let tool = h.state().view.dimension.as_ref().unwrap();
            assert_eq!(tool.smart.selected, 1);
            assert!(matches!(tool.smart.candidates[tool.smart.selected].mode, Mode::Linear(_)));
        }
        h.key_press(egui::Key::Tab);
        h.run();
        assert_eq!(h.state().view.dimension.as_ref().unwrap().smart.selected, 0);
        h.hover_at(placement_pos);
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
        settle_preview(&mut h);
        assert_eq!(placed_count(&h), 1);
        let first: DrawingAnnotation =
            serde_json::from_value(h.state().doc().unwrap().sheets()[0]["metadata"][mcadr_model::drawing::dimensions::METADATA_KEY][0].clone())
                .unwrap();
        assert!(matches!(first, DrawingAnnotation::Chamfer(_)));
        assert!(h.state().view.dimension.as_ref().is_some_and(|tool| matches!(tool.mode, Mode::Smart) && tool.smart.picks.is_empty()));

        click_at(&mut h, body_pos);
        let placement2 = [center[0], center[1] + 30.0];
        let placement2_pos = screen_on(&h, placement2);
        h.hover_at(placement2_pos);
        h.run();
        h.key_press(egui::Key::Space);
        h.run();
        settle_preview(&mut h);
        assert_eq!(placed_count(&h), 2);
        h.state_mut().undo().unwrap();
        h.run();
        h.state_mut().wait_preview();
        h.run();
        assert_eq!(placed_count(&h), 1);
        h.state_mut().undo().unwrap();
        h.run();
        h.state_mut().wait_preview();
        h.run();
        assert_eq!(placed_count(&h), 0);

        if h.state().view.dimension.is_none() {
            h.get_by_label("Dimension").click();
            h.run();
        }
        click_at(&mut h, body_pos);
        assert_eq!(h.state().view.dimension.as_ref().unwrap().smart.picks.len(), 1);
        h.key_press(egui::Key::Escape);
        h.run();
        {
            let tool = h.state().view.dimension.as_ref().expect("Esc cancels the unfinished action, not the command");
            assert!(matches!(tool.mode, Mode::Smart));
            assert!(tool.smart.picks.is_empty());
        }
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(h.state().view.dimension.is_none(), "Esc without an unfinished action leaves the command");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn window_smart_rules_override_candidate_order_and_keep_active() {
        let standard = standard_snapshot(|rules| {
            rules.chamfer_before_linear = false;
            rules.keep_active_after_placement = false;
        });
        let (dir, path) =
            model_fixture("smart-rules", include_str!("../../../../tests/models/edge-finish.json"), "part.json", "chamfer", Some(standard));
        let mut h = bushing_window(path);
        h.run();
        h.get_by_label("Dimension").click();
        h.run();
        let (segment, center, rules) = {
            let page = &h.state().pages()[0];
            let (_, geometry) = page.dimension_views.iter().find(|(_, geometry)| geometry.chamfer_targets(false).next().is_some()).unwrap();
            let (_, [a, b]) = geometry.chamfer_targets(false).next().unwrap();
            ([a, b], [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5], geometry.smart_dimension_rules())
        };
        assert!(!rules.chamfer_before_linear && !rules.keep_active_after_placement);
        let body = [segment[0][0] + (segment[1][0] - segment[0][0]) * 0.3, segment[0][1] + (segment[1][1] - segment[0][1]) * 0.3];
        let body_pos = screen_on(&h, body);
        click_at(&mut h, body_pos);
        {
            let tool = h.state().view.dimension.as_ref().unwrap();
            assert_eq!(tool.smart.candidates.len(), 2);
            assert!(matches!(tool.smart.candidates[0].mode, Mode::Linear(_)));
            assert_eq!(tool.smart.candidates[1].mode, Mode::Chamfer);
        }
        let placement = [center[0] + 30.0, center[1]];
        let placement_pos = screen_on(&h, placement);
        h.hover_at(placement_pos);
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
        settle_preview(&mut h);
        let annotation: DrawingAnnotation =
            serde_json::from_value(h.state().doc().unwrap().sheets()[0]["metadata"][mcadr_model::drawing::dimensions::METADATA_KEY][0].clone())
                .unwrap();
        assert!(matches!(annotation, DrawingAnnotation::Linear(_)));
        assert!(h.state().view.dimension.is_none(), "keep_active_after_placement=false finishes the command");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn window_smart_enter_and_space_use_standard_placement_and_click_keeps_cursor() {
        let model = polygon_model(&[[0.0, 0.0], [40.0, 0.0], [40.0, 40.0], [0.0, 40.0]]);
        let (dir, path) = model_fixture("smart-standard", &model, "part.json", "body", None);
        let mut h = bushing_window(path);
        h.run();
        assert!(!h.state().pages().is_empty(), "loading failed: {:?}", h.state().error_text());
        h.get_by_label("Dimension").click();
        h.run();
        let first = 10.0;
        let spacing = 7.0;
        let horizontal_edges = |h: &egui_kittest::Harness<'_, Standalone>| {
            let page = &h.state().pages()[0];
            let geometry = &page.dimension_views[&DimensionView::Top];
            let mut edges: Vec<_> = geometry.edge_targets().filter(|(_, [a, b])| a[1] == b[1] && a[0] != b[0]).collect();
            edges.sort_by(|a, b| a.1[0][1].total_cmp(&b.1[0][1]));
            (edges[0], *edges.last().unwrap())
        };
        let body_point = |[a, b]: [[f64; 2]; 2]| [a[0] + (b[0] - a[0]) * 0.3, a[1]];
        let placed = |h: &egui_kittest::Harness<'_, Standalone>| -> Vec<DrawingAnnotation> {
            h.state()
                .doc()
                .and_then(|doc| doc.sheets()[0].get("metadata"))
                .and_then(|metadata| metadata.get(mcadr_model::drawing::dimensions::METADATA_KEY))
                .and_then(serde_json::Value::as_array)
                .map(|values| values.iter().map(|value| serde_json::from_value(value.clone()).unwrap()).collect())
                .unwrap_or_default()
        };
        let placement_of = |annotation: &DrawingAnnotation| annotation.placement();

        // Enter chooses the standard offset above the edge, not the cursor position.
        let (_, top_edge) = horizontal_edges(&h);
        let top = top_edge.1;
        let top_y = top[0][1].max(top[1][1]);
        let top_mid = body_point(top);
        let top_pos = screen_on(&h, top_mid);
        click_at(&mut h, top_pos);
        let above_cursor = [top_mid[0], top_y + 25.0];
        let above_pos = screen_on(&h, above_cursor);
        h.hover_at(above_pos);
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
        settle_preview(&mut h);
        let first_placement = placement_of(&placed(&h)[0]);
        assert!((first_placement[1] - (top_y + first)).abs() < 1e-6, "standard above: {first_placement:?}");
        assert!((first_placement[1] - above_cursor[1]).abs() > 1.0, "not at the cursor");

        // Space on the same edge and side steps to the next level by spacing_mm.
        click_at(&mut h, top_pos);
        h.hover_at(above_pos);
        h.run();
        h.key_press(egui::Key::Space);
        h.run();
        settle_preview(&mut h);
        let annotations = placed(&h);
        assert_eq!(annotations.len(), 2);
        let second_placement = placement_of(&annotations[1]);
        assert!((second_placement[1] - (top_y + first + spacing)).abs() < 1e-6, "next level: {second_placement:?}");

        // The cursor selects the side: below the bottom edge.
        let (bottom_edge, _) = horizontal_edges(&h);
        let bottom = bottom_edge.1;
        let bottom_y = bottom[0][1].min(bottom[1][1]);
        let bottom_mid = body_point(bottom);
        let bottom_pos = screen_on(&h, bottom_mid);
        click_at(&mut h, bottom_pos);
        let below_cursor = [bottom_mid[0], bottom_y - 25.0];
        let below_pos = screen_on(&h, below_cursor);
        h.hover_at(below_pos);
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
        settle_preview(&mut h);
        let annotations = placed(&h);
        assert_eq!(annotations.len(), 3);
        let side_placement = placement_of(&annotations[2]);
        assert!((side_placement[1] - (bottom_y - first)).abs() < 1e-6, "cursor side below: {side_placement:?}");

        // Clicking empty paper still places the dimension at the cursor point.
        click_at(&mut h, bottom_pos);
        let click_cursor = [bottom_mid[0], bottom_y - 30.0];
        let click_pos = screen_on(&h, click_cursor);
        h.hover_at(click_pos);
        h.run();
        click_at(&mut h, click_pos);
        settle_preview(&mut h);
        let annotations = placed(&h);
        assert_eq!(annotations.len(), 4);
        let click_placement = placement_of(&annotations[3]);
        assert!((click_placement[1] - click_cursor[1]).abs() < 0.2, "click stays at cursor: {click_placement:?}");
        assert!((click_placement[1] - (bottom_y - first)).abs() > 1.0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn smart_annotations(h: &egui_kittest::Harness<'_, Standalone>) -> Vec<DrawingAnnotation> {
        h.state()
            .doc()
            .and_then(|doc| doc.sheets().first())
            .and_then(|sheet| sheet.get("metadata"))
            .and_then(|metadata| metadata.get(mcadr_model::drawing::dimensions::METADATA_KEY))
            .and_then(serde_json::Value::as_array)
            .map(|values| values.iter().map(|value| serde_json::from_value(value.clone()).unwrap()).collect())
            .unwrap_or_default()
    }

    fn with_acceptance_sheet(model: &str, input: &str, name: &str) -> String {
        let mut value: serde_json::Value = serde_json::from_str(model).unwrap();
        value["features"].as_array_mut().unwrap().push(serde_json::json!({
            "name": name, "op": "drawing_sheet", "inputs": [input], "standard": "ESKD", "format": "A4"
        }));
        value.to_string()
    }

    fn layout_acceptance(model: &str, dimensions: &[DrawingAnnotation], sheet: &str) -> Vec<DrawingPage> {
        let mut graph = mcadr_model::parse(model).unwrap();
        graph.set_metadata(
            graph.find(sheet).unwrap(),
            BTreeMap::from([(mcadr_model::drawing::dimensions::METADATA_KEY.to_owned(), serde_json::to_value(dimensions).unwrap())]),
        );
        let evaluation = mcadr_graph::Evaluator::default().evaluate(&graph);
        let fonts = FontStore::load_dirs(&[Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        mcadr_model::drawing::layout_graph_sheets(&graph, &evaluation, None, &Default::default(), &fonts).unwrap()
    }

    fn acceptance_pdf(page: &DrawingPage, strokes: Vec<mcadr_drawing::pdf::Stroke<'static>>, fonts: &FontStore) -> Vec<u8> {
        mcadr_drawing::pdf::export(&[mcadr_drawing::pdf::Page { sheet: &page.sheet, strokes: &strokes }], fonts).unwrap()
    }

    fn smart_pick(h: &mut egui_kittest::Harness<'_, Standalone>, paper: [f64; 2]) {
        click_at(h, screen_on(h, paper));
    }

    fn smart_place(h: &mut egui_kittest::Harness<'_, Standalone>, paper: [f64; 2]) {
        let pos = screen_on(h, paper);
        h.hover_at(pos);
        h.run();
        click_at(h, pos);
        settle_preview(h);
    }

    fn acceptance_assert_preview_matches_saved(page: &DrawingPage, annotation: &DrawingAnnotation, saved: &[DrawingPage], fonts: &FontStore) {
        let overlay = page.preview_annotation(annotation, fonts).expect("preview annotation");
        let label = page.preview_texts(&overlay).find(|(_, active)| *active).map(|(text, _)| text.text.clone()).expect("preview label");
        assert!(
            saved[0].sheet.texts.iter().any(|text| text.text == label),
            "placed sheet is missing preview label {label:?}: {:?}",
            saved[0].sheet.texts.iter().map(|text| &text.text).collect::<Vec<_>>()
        );
        let preview_strokes: Vec<_> = page.preview_strokes(&overlay).map(|(stroke, _, _)| stroke).collect();
        assert_eq!(
            acceptance_pdf(&saved[0], preview_strokes, fonts),
            acceptance_pdf(&saved[0], saved[0].strokes.clone(), fonts),
            "preview and saved PDF differ for {annotation:?}"
        );
    }

    #[test]
    fn window_smart_acceptance_covers_all_dimension_types_and_esc_undo_preview_pdf() {
        let style = mcadr_drawing::sheet::DimensionStyle::default();
        let first = style.first_offset_mm;
        let spacing = style.spacing_mm;
        let fonts = FontStore::load_dirs(&[Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();

        let (dir, path) = bushing_fixture("smart-acceptance");
        let mut h = bushing_window(path);
        h.run();
        assert!(!h.state().pages().is_empty(), "loading failed: {:?}", h.state().error_text());
        h.get_by_label("Dimension").click();
        h.run();
        assert!(matches!(h.state().view.dimension.as_ref().unwrap().mode, Mode::Smart));

        let body_point = |[a, b]: [[f64; 2]; 2], fraction: f64| [a[0] + (b[0] - a[0]) * fraction, a[1] + (b[1] - a[1]) * fraction];
        let edges = front_edges(&h);
        let mut verticals: Vec<_> = edges.iter().filter(|(_, [a, b])| a[0] == b[0] && (a[1] - b[1]).abs() > 20.0).copied().collect();
        verticals.sort_by(|a, b| a.1[0][0].total_cmp(&b.1[0][0]));
        let (length_id, length_seg) = *verticals.get(1).expect("vertical length edge");
        let revolve_model = with_acceptance_sheet(include_str!("../../../../tests/models/revolve.json"), "bushing", "sheet");
        let clean_revolve = layout_acceptance(&revolve_model, &[], "sheet");
        let length_x = length_seg[0][0];
        let length_pick = body_point(length_seg, 0.3);
        let right_cursor = [length_x + 44.0, 200.0];

        // 1. Edge length with Enter: standard offset on the cursor side, not the cursor point.
        smart_pick(&mut h, length_pick);
        {
            let tool = h.state().view.dimension.as_ref().unwrap();
            assert_eq!(tool.smart.picks, vec![(DimensionView::Front, Target::Edge(length_id))]);
            assert_eq!(tool.smart.candidates.len(), 1);
            assert_eq!(tool.smart.candidates[0].mode, Mode::Linear(LinearDirection::Vertical));
        }
        h.hover_at(screen_on(&h, right_cursor));
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
        settle_preview(&mut h);
        let annotations = smart_annotations(&h);
        assert_eq!(annotations.len(), 1);
        let DrawingAnnotation::Linear(length) = &annotations[0] else { panic!("expected linear: {:?}", annotations[0]) };
        assert_eq!(length.direction, LinearDirection::Vertical);
        assert_eq!(length.anchors[0].kind, AnchorKind::Start);
        assert_eq!(length.anchors[0].id, format!("{length_id:?}"));
        assert_eq!(length.anchors[1].kind, AnchorKind::End);
        let expected_standard = clean_revolve[0].smart_placement(&annotations[0], Some(right_cursor), &fonts).expect("standard placement");
        assert_eq!(length.placement, expected_standard, "Enter uses the standard placement");
        assert!((length.placement[0] - right_cursor[0]).abs() > 1.0, "Enter does not place at the cursor");
        assert!((length.placement[0] - (length_x + first)).abs() > 1.0, "standard placement avoids crossing the contour");
        assert!(h.state().pages()[0].sheet.texts.iter().any(|text| text.text == "30"));

        // Space on the same edge and side steps to the next standard level, then undo removes only it.
        smart_pick(&mut h, length_pick);
        h.hover_at(screen_on(&h, right_cursor));
        h.run();
        h.key_press(egui::Key::Space);
        h.run();
        settle_preview(&mut h);
        let annotations = smart_annotations(&h);
        assert_eq!(annotations.len(), 2);
        let DrawingAnnotation::Linear(second_level) = &annotations[1] else { panic!("expected linear") };
        assert!(
            (second_level.placement[0] - (expected_standard[0] + spacing)).abs() < 1e-6,
            "Space steps to the next standard level: {:?}",
            second_level.placement
        );
        assert_eq!(second_level.placement[1], expected_standard[1]);
        h.state_mut().undo().unwrap();
        h.run();
        h.state_mut().wait_preview();
        h.run();
        assert_eq!(smart_annotations(&h).len(), 1, "undo removes only the Space-placed dimension");
        if h.state().view.dimension.is_none() {
            h.get_by_label("Dimension").click();
            h.run();
        }
        assert!(matches!(h.state().view.dimension.as_ref().unwrap().mode, Mode::Smart));

        // 2. Distance between two parallel edges by a second click on the second edge.
        let mut parallels: Vec<_> = edges.iter().filter(|(_, [a, b])| (a[1] - b[1]).abs() < 1e-9 && (a[0] - b[0]).abs() > 20.0).copied().collect();
        parallels.sort_by(|a, b| a.1[0][1].total_cmp(&b.1[0][1]));
        let (bottom_id, bottom_seg) = parallels[0];
        let (top_id, top_seg) = parallels[1];
        smart_pick(&mut h, body_point(bottom_seg, 0.3));
        assert_eq!(h.state().view.dimension.as_ref().unwrap().smart.picks, vec![(DimensionView::Front, Target::Edge(bottom_id))]);
        smart_pick(&mut h, body_point(top_seg, 0.3));
        {
            let tool = h.state().view.dimension.as_ref().unwrap();
            assert_eq!(tool.smart.picks, vec![(DimensionView::Front, Target::Edge(bottom_id)), (DimensionView::Front, Target::Edge(top_id))]);
            assert_eq!(tool.smart.candidates.len(), 1);
            assert_eq!(tool.smart.candidates[0].mode, Mode::Linear(LinearDirection::Vertical));
        }
        let parallel_placement = [110.0, 200.0];
        h.hover_at(screen_on(&h, parallel_placement));
        h.run();
        assert!(preview_texts(&h).iter().any(|(text, _)| text == "18"), "parallel preview: {:?}", preview_texts(&h));
        smart_place(&mut h, parallel_placement);
        let annotations = smart_annotations(&h);
        assert_eq!(annotations.len(), 2);
        let DrawingAnnotation::Linear(parallel) = &annotations[1] else { panic!("expected parallel linear") };
        assert_eq!(parallel.direction, LinearDirection::Vertical);
        assert_eq!([parallel.anchors[0].id.clone(), parallel.anchors[1].id.clone()], [format!("{bottom_id:?}"), format!("{top_id:?}")]);
        assert_eq!([parallel.anchors[0].kind, parallel.anchors[1].kind], [AnchorKind::Edge; 2]);
        let nominal = h.state().pages()[0].dimension_views[&DimensionView::Front].resolve(parallel).unwrap().nominal_mm;
        assert!((nominal - 18.0).abs() < 1e-9, "parallel distance nominal {nominal}");

        // 3. Angle between non-parallel edges by a second click on the second edge.
        let corner_x = top_seg[0][0].max(top_seg[1][0]);
        let (corner_vertical_id, corner_vertical_seg) = edges
            .iter()
            .find(|(_, [a, b])| (a[0] - b[0]).abs() < 1e-9 && (a[0] - corner_x).abs() < 1e-9 && (a[1] - b[1]).abs() > 10.0)
            .copied()
            .expect("vertical corner edge");
        smart_pick(&mut h, body_point(top_seg, 0.3));
        smart_pick(&mut h, body_point(corner_vertical_seg, 0.3));
        {
            let tool = h.state().view.dimension.as_ref().unwrap();
            assert_eq!(tool.smart.picks.len(), 2);
            assert_eq!(tool.smart.candidates.len(), 1);
            assert_eq!(tool.smart.candidates[0].mode, Mode::Angular);
        }
        let angular_placement = [corner_x - 4.5, top_seg[0][1] - 6.0];
        h.hover_at(screen_on(&h, angular_placement));
        h.run();
        assert!(preview_texts(&h).iter().any(|(text, _)| text == "90°"), "angular preview: {:?}", preview_texts(&h));
        smart_place(&mut h, angular_placement);
        let annotations = smart_annotations(&h);
        assert_eq!(annotations.len(), 3);
        let DrawingAnnotation::Angular(angle) = &annotations[2] else { panic!("expected angular") };
        assert_eq!(angle.edges, [format!("{top_id:?}"), format!("{corner_vertical_id:?}")]);
        assert!(h.state().pages()[0].sheet.texts.iter().any(|text| text.text == "90°"));

        // 4. Chamfer with Tab toggling, cursor direction on the inclined edge, and placement.
        let (chamfer_id, chamfer_seg) = {
            let geometry = &h.state().pages()[0].dimension_views[&DimensionView::Front];
            geometry.chamfer_targets(false).next().expect("chamfer target")
        };
        smart_pick(&mut h, body_point(chamfer_seg, 0.3));
        {
            let tool = h.state().view.dimension.as_ref().unwrap();
            assert_eq!(tool.smart.picks, vec![(DimensionView::Front, Target::Edge(chamfer_id))]);
            assert_eq!(tool.smart.candidates.len(), 2);
            assert_eq!(tool.smart.candidates[0].mode, Mode::Chamfer);
            assert!(matches!(tool.smart.candidates[1].mode, Mode::Linear(_)));
            assert_eq!(tool.smart.selected, 0);
        }
        let chamfer_mid = body_point(chamfer_seg, 0.5);
        let chamfer_placement = [chamfer_seg[0][0].max(chamfer_seg[1][0]) + 12.0, chamfer_seg[0][1].min(chamfer_seg[1][1]) - 30.0];
        h.hover_at(screen_on(&h, chamfer_placement));
        h.run();
        assert!(preview_texts(&h).iter().any(|(text, _)| text.contains("45°")), "chamfer preview: {:?}", preview_texts(&h));
        h.key_press(egui::Key::Tab);
        h.run();
        {
            let tool = h.state().view.dimension.as_ref().unwrap();
            assert_eq!(tool.smart.candidates.len(), 2);
            assert_eq!(tool.smart.selected, 1);
            assert!(matches!(tool.smart.candidates[1].mode, Mode::Linear(_)));
        }
        h.key_press(egui::Key::Tab);
        h.run();
        {
            let tool = h.state().view.dimension.as_ref().unwrap();
            assert_eq!(tool.smart.candidates.len(), 2);
            assert_eq!(tool.smart.selected, 0);
            assert_eq!(tool.smart.candidates[0].mode, Mode::Chamfer);
        }
        h.key_press(egui::Key::Tab);
        h.run();
        let d = [chamfer_seg[1][0] - chamfer_seg[0][0], chamfer_seg[1][1] - chamfer_seg[0][1]];
        let len = libm::hypot(d[0], d[1]);
        let perpendicular = [-d[1] / len, d[0] / len];
        let max_x = chamfer_seg[0][0].max(chamfer_seg[1][0]);
        let max_y = chamfer_seg[0][1].max(chamfer_seg[1][1]);
        let direction_after_hover = |h: &mut egui_kittest::Harness<'_, Standalone>, cursor: [f64; 2]| {
            h.hover_at(screen_on(h, cursor));
            h.run();
            let tool = h.state().view.dimension.as_ref().unwrap();
            assert_eq!(tool.smart.selected, 1);
            assert_eq!(tool.smart.candidates.len(), 2);
            tool.smart.candidates[1].mode
        };
        assert_eq!(direction_after_hover(&mut h, [chamfer_mid[0], max_y + 5.0]), Mode::Linear(LinearDirection::Horizontal));
        assert_eq!(direction_after_hover(&mut h, [max_x + 5.0, chamfer_mid[1]]), Mode::Linear(LinearDirection::Vertical));
        assert_eq!(
            direction_after_hover(&mut h, [chamfer_mid[0] + perpendicular[0] * 1.5, chamfer_mid[1] + perpendicular[1] * 1.5]),
            Mode::Linear(LinearDirection::Aligned)
        );
        h.key_press(egui::Key::Tab);
        h.run();
        {
            let tool = h.state().view.dimension.as_ref().unwrap();
            assert_eq!(tool.smart.selected, 0);
            assert_eq!(tool.smart.candidates[0].mode, Mode::Chamfer);
        }
        h.hover_at(screen_on(&h, chamfer_placement));
        h.run();
        smart_place(&mut h, chamfer_placement);
        let annotations = smart_annotations(&h);
        assert_eq!(annotations.len(), 4);
        let DrawingAnnotation::Chamfer(chamfer) = &annotations[3] else { panic!("expected chamfer") };
        assert_eq!(chamfer.chamfer_edge, format!("{chamfer_id:?}"));
        assert!(h.state().pages()[0].sheet.texts.iter().any(|text| text.text.contains("45°")));

        // 5. Diameter of a cylinder side silhouette (front view diameter target).
        let (cylinder_id, cylinder_pick) = {
            let geometry = &h.state().pages()[0].dimension_views[&DimensionView::Front];
            geometry
                .diameter_targets(DiameterStyle::Outside)
                .into_iter()
                .find_map(|(id, shape)| match shape {
                    Geometry::Line { from, to } if (to[0] - from[0]).abs() > 10.0 => Some((id, [(from[0] + to[0]) * 0.5, (from[1] + to[1]) * 0.5])),
                    _ => None,
                })
                .expect("cylinder silhouette diameter")
        };
        smart_pick(&mut h, cylinder_pick);
        {
            let tool = h.state().view.dimension.as_ref().unwrap();
            assert_eq!(tool.smart.picks, vec![(DimensionView::Front, Target::Diameter(cylinder_id))]);
            assert_eq!(tool.smart.candidates.len(), 1);
            assert_eq!(tool.smart.candidates[0].mode, Mode::Diameter(DiameterStyle::Outside));
        }
        let cylinder_placement = [length_x - 15.0, 200.0];
        h.hover_at(screen_on(&h, cylinder_placement));
        h.run();
        assert!(preview_texts(&h).iter().any(|(text, _)| text == "⌀18"), "cylinder preview: {:?}", preview_texts(&h));
        smart_place(&mut h, cylinder_placement);
        let annotations = smart_annotations(&h);
        assert_eq!(annotations.len(), 5);
        let DrawingAnnotation::Diameter(cylinder) = &annotations[4] else { panic!("expected cylinder diameter") };
        assert_eq!(cylinder.diameter_target, format!("{cylinder_id:?}"));
        assert_eq!(cylinder.diameter_style, DiameterStyle::Outside);
        assert!(h.state().pages()[0].sheet.texts.iter().any(|text| text.text == "⌀18"));

        // 6. Diameter of a circle (left view).
        let (circle_id, circle_center, circle_radius) = {
            let geometry = &h.state().pages()[0].dimension_views[&DimensionView::Left];
            geometry
                .curve_targets()
                .filter_map(|(id, shape)| match shape {
                    Geometry::Arc { center, radius_mm, sweep_rad, .. } if sweep_rad == std::f64::consts::TAU => Some((id, center, radius_mm)),
                    _ => None,
                })
                .max_by(|a, b| a.2.total_cmp(&b.2))
                .expect("circle target")
        };
        let circle_pick = [circle_center[0] + circle_radius * libm::cos(0.7), circle_center[1] + circle_radius * libm::sin(0.7)];
        smart_pick(&mut h, circle_pick);
        {
            let tool = h.state().view.dimension.as_ref().unwrap();
            assert_eq!(tool.smart.picks, vec![(DimensionView::Left, Target::Diameter(circle_id))]);
            assert_eq!(tool.smart.candidates.len(), 1);
            assert_eq!(tool.smart.candidates[0].mode, Mode::Diameter(DiameterStyle::Inside));
        }
        let circle_placement = [circle_center[0] + 25.0, circle_center[1] + 20.0];
        h.hover_at(screen_on(&h, circle_placement));
        h.run();
        assert!(preview_texts(&h).iter().any(|(text, _)| text == "⌀30"), "circle preview: {:?}", preview_texts(&h));
        smart_place(&mut h, circle_placement);
        let annotations = smart_annotations(&h);
        assert_eq!(annotations.len(), 6);
        let DrawingAnnotation::Diameter(circle) = &annotations[5] else { panic!("expected circle diameter") };
        assert_eq!(circle.diameter_target, format!("{circle_id:?}"));
        assert_eq!(circle.diameter_style, DiameterStyle::Inside);
        assert!(h.state().pages()[0].sheet.texts.iter().any(|text| text.text == "⌀30"));

        // Esc cancels the unfinished pick without leaving the Smart command or changing history.
        smart_pick(&mut h, length_pick);
        assert_eq!(h.state().view.dimension.as_ref().unwrap().smart.picks.len(), 1);
        h.key_press(egui::Key::Escape);
        h.run();
        {
            let tool = h.state().view.dimension.as_ref().expect("Esc keeps the Smart command active");
            assert!(matches!(tool.mode, Mode::Smart));
            assert!(tool.smart.picks.is_empty());
            assert!(tool.smart.candidates.is_empty());
        }
        assert_eq!(smart_annotations(&h).len(), 6);

        // Preview annotation and the saved sheet export the same PDF for every final type.
        for index in 0..annotations.len() {
            let before = layout_acceptance(&revolve_model, &annotations[..index], "sheet");
            let after = layout_acceptance(&revolve_model, &annotations[..index + 1], "sheet");
            acceptance_assert_preview_matches_saved(&before[0], &annotations[index], &after, &fonts);
        }
        let saved = layout_acceptance(&revolve_model, &annotations, "sheet");
        assert!(saved[0].sheet.texts.iter().any(|text| text.text == "30"));
        assert!(saved[0].sheet.texts.iter().any(|text| text.text == "18"));
        assert!(saved[0].sheet.texts.iter().any(|text| text.text == "90°"));
        assert!(saved[0].sheet.texts.iter().any(|text| text.text == "⌀18"));
        assert!(saved[0].sheet.texts.iter().any(|text| text.text == "⌀30"));

        // Every placed dimension is a separate undo step; the tool stays active.
        for remaining in (0..annotations.len()).rev() {
            assert_eq!(smart_annotations(&h).len(), remaining + 1);
            h.state_mut().undo().unwrap();
            h.run();
            h.state_mut().wait_preview();
            h.run();
            assert_eq!(smart_annotations(&h).len(), remaining);
        }
        assert!(!h.state().can_undo());
        std::fs::remove_dir_all(dir).unwrap();

        // 7. Radius of an arc (fillet in the top view of edge-finish).
        let (radius_dir, radius_path) =
            model_fixture("smart-acceptance-radius", include_str!("../../../../tests/models/edge-finish.json"), "part.json", "fillet", None);
        let mut h = bushing_window(radius_path);
        h.run();
        assert!(!h.state().pages().is_empty(), "loading failed: {:?}", h.state().error_text());
        h.get_by_label("Dimension").click();
        h.run();
        assert!(matches!(h.state().view.dimension.as_ref().unwrap().mode, Mode::Smart));
        let (arc_view, arc_pick) = {
            let page = &h.state().pages()[0];
            page.dimension_views
                .iter()
                .find_map(|(&view, geometry)| {
                    let mut segments = Vec::new();
                    let mut arc_id = None;
                    for (id, shape) in geometry.curve_targets() {
                        let Geometry::Line { from, to } = shape else { continue };
                        if geometry.arc_radius(id).is_none() {
                            continue;
                        }
                        if arc_id.is_some_and(|current| current != id) {
                            continue;
                        }
                        arc_id = Some(id);
                        segments.push([from, to]);
                    }
                    let segment = *segments.get(segments.len() / 2)?;
                    Some((view, [(segment[0][0] + segment[1][0]) * 0.5, (segment[0][1] + segment[1][1]) * 0.5]))
                })
                .expect("fillet arc")
        };
        smart_pick(&mut h, arc_pick);
        let arc_id = {
            let tool = h.state().view.dimension.as_ref().unwrap();
            assert_eq!(tool.smart.picks.len(), 1);
            let (picked_view, target) = tool.smart.picks[0];
            assert_eq!(picked_view, arc_view);
            let Target::Arc(id) = target else { panic!("expected arc pick, got {target:?}") };
            let geometry = &h.state().pages()[0].dimension_views[&arc_view];
            assert!(geometry.arc_radius(id).is_some(), "picked target must resolve to an arc");
            assert_eq!(tool.smart.candidates.len(), 1);
            assert_eq!(tool.smart.candidates[0].mode, Mode::Radius(RadiusStyle::Short));
            id
        };
        let radius_placement = [95.0, 142.0];
        h.hover_at(screen_on(&h, radius_placement));
        h.run();
        assert!(preview_texts(&h).iter().any(|(text, _)| text == "R2"), "radius preview: {:?}", preview_texts(&h));
        smart_place(&mut h, radius_placement);
        let annotations = smart_annotations(&h);
        assert_eq!(annotations.len(), 1);
        let DrawingAnnotation::Radius(radius) = &annotations[0] else { panic!("expected radius") };
        assert_eq!(radius.arc, format!("{arc_id:?}"));
        assert_eq!(radius.line_style, RadiusStyle::Short);
        assert!(h.state().pages()[0].sheet.texts.iter().any(|text| text.text == "R2"));

        let radius_model = with_acceptance_sheet(include_str!("../../../../tests/models/edge-finish.json"), "fillet", "sheet");
        let empty = layout_acceptance(&radius_model, &[], "sheet");
        let saved = layout_acceptance(&radius_model, &annotations, "sheet");
        acceptance_assert_preview_matches_saved(&empty[0], &annotations[0], &saved, &fonts);
        h.state_mut().undo().unwrap();
        h.run();
        h.state_mut().wait_preview();
        h.run();
        assert_eq!(smart_annotations(&h).len(), 0);
        std::fs::remove_dir_all(radius_dir).unwrap();
    }

    #[test]
    fn section_noncentral_hole_walls_select_and_pair_in_smart_mode() {
        use mcadr_model::drawing::{DrawingDocument, DrawingPreview};
        use std::collections::BTreeMap;
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/drawings/flange-section.drawing.json");
        let doc = DrawingDocument::open(&path).unwrap();
        let page = DrawingPreview::default().render(&doc).unwrap().pages.remove(0);
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let view = DimensionView::Instance(2);
        let geometry = &page.dimension_views[&view];
        let rules = rules_for_page(&page, Some(view));
        let discovered = discover_targets(&page, &rules);
        let screen = |[x, y]: [f64; 2]| egui::pos2((x * 10.0) as f32, (y * 10.0) as f32);

        let mut groups: BTreeMap<TopoId, Vec<[[f64; 2]; 2]>> = BTreeMap::new();
        for (id, shape) in geometry.diameter_targets(DiameterStyle::Outside) {
            if let Geometry::Line { from, to } = shape {
                groups.entry(id).or_default().push([from, to]);
            }
        }
        let center_x = {
            let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
            for (_, [a, b]) in geometry.edge_targets() {
                lo = lo.min(a[0]).min(b[0]);
                hi = hi.max(a[0]).max(b[0]);
            }
            (lo + hi) * 0.5
        };
        let mut holes: Vec<_> = groups
            .into_iter()
            .filter(|(_, walls)| {
                walls.len() == 2
                    && walls[0][0][0] == walls[0][1][0]
                    && walls[1][0][0] == walls[1][1][0]
                    && ((walls[0][0][0] + walls[1][0][0]) * 0.5 - center_x).abs() > 1.0
            })
            .map(|(cylinder, mut walls)| {
                walls.sort_by(|a, b| a[0][0].total_cmp(&b[0][0]));
                (cylinder, walls)
            })
            .collect();
        holes.sort_by(|a, b| a.1[0][0][0].total_cmp(&b.1[0][0][0]));
        assert_eq!(holes.len(), 2, "two non-central holes are cut by the flange section");

        for (cylinder, walls) in holes {
            let (left, right) = (walls[0], walls[1]);
            let edge_id = |segment: [[f64; 2]; 2]| {
                geometry
                    .edge_targets()
                    .find_map(|(id, other)| ((other == segment) || (other[0] == segment[1] && other[1] == segment[0])).then_some(id))
                    .expect("hole wall is a selectable edge")
            };
            let (left_id, right_id) = (edge_id(left), edge_id(right));
            let (y0, y1) = (left[0][1].min(left[1][1]), left[0][1].max(left[1][1]));
            let probe_y = y0 + (y1 - y0) * 0.25;
            let first_probe = [left[0][0] + 0.2, probe_y];
            let second_probe = [right[0][0] - 0.2, probe_y];
            let nearest = nearest_smart_target(&discovered, screen(first_probe), Some(view), &screen).map(|(_, target, _)| target);
            assert_eq!(nearest, Some(Target::Edge(left_id)), "probe inside the hole hits the contour wall, not a mesh outline");
            let nearest = nearest_smart_target(&discovered, screen(second_probe), Some(view), &screen).map(|(_, target, _)| target);
            assert_eq!(nearest, Some(Target::Edge(right_id)), "second wall is selectable next to the first");

            let mut tool = DimensionTool::new(Mode::Smart);
            let ctx = egui::Context::default();
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                assert!(tool.on_page(&page, ui.painter(), screen, Some((screen(first_probe), first_probe)), false).is_none());
                let single = tool
                    .on_page(&page, ui.painter(), screen, Some((screen(first_probe), first_probe)), true)
                    .expect("first wall gives a diameter preview");
                assert!(!single.confirmed);
                let DrawingAnnotation::Diameter(diameter) = &single.dimension else {
                    panic!("expected a hole diameter, got {:?}", single.dimension);
                };
                assert_eq!(diameter.diameter_target, format!("{cylinder:?}"));
                assert_eq!(diameter.diameter_style, DiameterStyle::Outside);
                let overlay = page.preview_annotation(&single.dimension, &fonts).expect("diameter preview");
                assert!(overlay.can_place(&page), "diameter preview blocked: {:?}", overlay.blocked);
                assert!(
                    page.preview_texts(&overlay).any(|(text, active)| active && text.text == "⌀10"),
                    "hole diameter preview text: {:?}",
                    page.preview_texts(&overlay).map(|(text, _)| text.text.clone()).collect::<Vec<_>>()
                );

                let pair = tool
                    .on_page(&page, ui.painter(), screen, Some((screen(second_probe), second_probe)), false)
                    .expect("second wall previews the hole diameter");
                assert!(!pair.confirmed);
                let DrawingAnnotation::Diameter(diameter) = &pair.dimension else {
                    panic!("expected a hole diameter pair, got {:?}", pair.dimension);
                };
                assert_eq!(diameter.diameter_target, format!("{cylinder:?}"));
                assert_eq!(diameter.diameter_style, DiameterStyle::Outside);
                let overlay = page.preview_annotation(&pair.dimension, &fonts).expect("pair preview");
                assert!(overlay.can_place(&page), "pair preview blocked: {:?}", overlay.blocked);
                assert!(
                    page.preview_texts(&overlay).any(|(text, active)| active && text.text == "⌀10"),
                    "hole diameter preview text: {:?}",
                    page.preview_texts(&overlay).map(|(text, _)| text.text.clone()).collect::<Vec<_>>()
                );

                let selected = tool
                    .on_page(&page, ui.painter(), screen, Some((screen(second_probe), second_probe)), true)
                    .expect("second wall selection keeps the pair");
                assert!(!selected.confirmed);
                assert_eq!(tool.smart.picks, vec![(view, Target::Edge(left_id)), (view, Target::Edge(right_id))]);
                assert!(matches!(
                    tool.smart.candidates.as_slice(),
                    [DimensionCandidate { mode: Mode::Diameter(DiameterStyle::Outside), targets, .. }]
                        if *targets == vec![Target::Diameter(cylinder)]
                ));

                let placement = page.smart_placement(&selected.dimension, None, &fonts).expect("standard placement for the hole diameter");
                let placed = tool.on_page(&page, ui.painter(), screen, Some((screen(placement), placement)), true).expect("diameter placement");
                assert!(placed.confirmed);
                let DrawingAnnotation::Diameter(diameter) = &placed.dimension else {
                    panic!("expected a placed hole diameter, got {:?}", placed.dimension);
                };
                assert_eq!(diameter.placement, placement);
                let overlay = page.preview_annotation(&placed.dimension, &fonts).expect("placed diameter preview");
                assert!(overlay.can_place(&page), "placed diameter blocked: {:?}", overlay.blocked);
            });
            output.textures_delta.clear();
        }
    }

    #[test]
    fn places_dimension_between_selectable_centerline_axes() {
        let graph = mcadr_model::parse(include_str!("../../../../examples/hole_table_demo.json")).unwrap();
        let evaluation = mcadr_graph::Evaluator::default().evaluate(&graph);
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let pages = mcadr_model::drawing::layout_graph_sheets(&graph, &evaluation, None, &Default::default(), &fonts).unwrap();
        let page = &pages[0];
        let view = DimensionView::Top;
        let geometry = page.dimension_views.get(&view).unwrap();
        let mut verticals: Vec<(TopoId, [[f64; 2]; 2])> =
            geometry.centerline_axis_targets().filter(|(_, [a, b])| (a[0] - b[0]).abs() < 1e-9 && (a[1] - b[1]).abs() > 20.0).collect();
        verticals.sort_by(|a, b| a.1[0][0].total_cmp(&b.1[0][0]));
        let first = verticals.first().expect("vertical centerline axis").1;
        let second = verticals.last().expect("vertical centerline axis").1;
        let midpoint = |[a, b]: [[f64; 2]; 2]| [f64::midpoint(a[0], b[0]), f64::midpoint(a[1], b[1])];
        let (first_point, second_point) = (midpoint(first), midpoint(second));
        assert!((first_point[0] - second_point[0]).abs() > 1.0);
        let mut tool = DimensionTool::new(Mode::Linear(LinearDirection::Horizontal));
        let screen = |[x, y]: [f64; 2]| egui::pos2((x * 10.0) as f32, (y * 10.0) as f32);
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            assert!(tool.on_page(page, ui.painter(), screen, Some((screen(first_point), first_point)), false).is_none());
            assert!(matches!(tool.step, Step::First));
            assert!(tool.on_page(page, ui.painter(), screen, Some((screen(first_point), first_point)), true).is_none());
            assert!(matches!(tool.step, Step::Second { .. }));
            let placed = tool
                .on_page(page, ui.painter(), screen, Some((screen(second_point), second_point)), true)
                .expect("pair of centerline axes gives a dimension");
            assert!(!placed.confirmed);
            let DrawingAnnotation::Linear(dimension) = &placed.dimension else { panic!("expected linear dimension") };
            assert_eq!(dimension.anchors.each_ref().map(|anchor| anchor.kind), [AnchorKind::Edge; 2]);
            assert!(geometry.resolve(dimension).is_some());
            let placement = [first_point[0].min(second_point[0]), first_point[1].max(second_point[1]) + 12.0];
            let confirmed = tool.on_page(page, ui.painter(), screen, Some((screen(placement), placement)), true);
            assert!(confirmed.is_some_and(|placement| placement.confirmed));
        });
        output.textures_delta.clear();
    }

    #[test]
    fn linear_dimension_can_pick_hole_centres_by_clicking_their_circles() {
        let graph = mcadr_model::parse(include_str!("../../../../examples/hole_table_demo.json")).unwrap();
        let evaluation = mcadr_graph::Evaluator::default().evaluate(&graph);
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let pages = mcadr_model::drawing::layout_graph_sheets(&graph, &evaluation, None, &Default::default(), &fonts).unwrap();
        let page = &pages[0];
        let (_view, geometry) = page
            .dimension_views
            .iter()
            .find_map(|(&view, geometry)| {
                let mut circles: Vec<_> = geometry
                    .curve_targets()
                    .filter_map(|(id, shape)| match shape {
                        Geometry::Arc { center, radius_mm, sweep_rad, .. } if sweep_rad == std::f64::consts::TAU => Some((id, center, radius_mm)),
                        _ => None,
                    })
                    .collect();
                circles.sort_by(|a, b| a.1[0].total_cmp(&b.1[0]).then(a.1[1].total_cmp(&b.1[1])));
                let (a, b) = (circles.first()?, circles.last()?);
                (a.0 != b.0 && ((a.1[0] - b.1[0]).abs() > 1.0 || (a.1[1] - b.1[1]).abs() > 1.0)).then_some((view, geometry))
            })
            .expect("view with two distinct circles");
        let circles: Vec<_> = geometry
            .curve_targets()
            .filter_map(|(id, shape)| match shape {
                Geometry::Arc { center, radius_mm, sweep_rad, .. } if sweep_rad == std::f64::consts::TAU => Some((id, center, radius_mm)),
                _ => None,
            })
            .collect();
        let mut sorted = circles.clone();
        sorted.sort_by(|a, b| a.1[0].total_cmp(&b.1[0]).then(a.1[1].total_cmp(&b.1[1])));
        let (first, second) = (&sorted[0], sorted.last().unwrap());
        let edge_point = |(_, center, radius): &(TopoId, [f64; 2], f64)| [center[0] + radius * 0.5, center[1] + radius * 0.75];
        let first_point = edge_point(first);
        let second_point = edge_point(second);
        let mut tool = DimensionTool::new(Mode::Linear(LinearDirection::Aligned));
        let screen = |[x, y]: [f64; 2]| egui::pos2((x * 10.0) as f32, (y * 10.0) as f32);
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            assert!(tool.on_page(page, ui.painter(), screen, Some((screen(first_point), first_point)), true).is_none());
            match &tool.step {
                Step::Second { first: Target::Anchor(id, AnchorKind::Center), .. } => assert_eq!(*id, first.0),
                _ => panic!("expected first hole centre point"),
            }
            let placed = tool
                .on_page(page, ui.painter(), screen, Some((screen(second_point), second_point)), true)
                .expect("second hole centre produces a preview");
            let DrawingAnnotation::Linear(dimension) = &placed.dimension else { panic!("expected linear dimension") };
            assert_eq!(dimension.direction, LinearDirection::Aligned);
            assert_eq!(dimension.anchors.each_ref().map(|anchor| anchor.kind), [AnchorKind::Center; 2]);
            assert_eq!(dimension.anchors[0].id, format!("{:?}", first.0));
            assert_eq!(dimension.anchors[1].id, format!("{:?}", second.0));
            let placement = [f64::midpoint(first.1[0], second.1[0]) + 15.0, f64::midpoint(first.1[1], second.1[1]) + 15.0];
            let confirmed = tool
                .on_page(page, ui.painter(), screen, Some((screen(placement), placement)), true)
                .expect("placement of centre-to-centre dimension");
            assert!(confirmed.confirmed);
            let DrawingAnnotation::Linear(dimension) = &confirmed.dimension else { panic!("expected linear dimension") };
            assert!(geometry.resolve(dimension).is_some());
            assert_eq!(dimension.anchors.each_ref().map(|anchor| anchor.kind), [AnchorKind::Center; 2]);
        });
        output.textures_delta.clear();
    }

    #[test]
    fn smart_slanted_pair_tab_cycles_number_placement_stages() {
        let graph = mcadr_model::parse(include_str!("../../../../examples/hole_table_demo.json")).unwrap();
        let evaluation = mcadr_graph::Evaluator::default().evaluate(&graph);
        let fonts = FontStore::load_dirs(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let pages = mcadr_model::drawing::layout_graph_sheets(&graph, &evaluation, None, &Default::default(), &fonts).unwrap();
        let page = &pages[0];
        let (first, second, placement) = page
            .dimension_views
            .values()
            .find_map(|geometry| {
                let mut circles: Vec<_> = geometry
                    .curve_targets()
                    .filter_map(|(_, shape)| match shape {
                        Geometry::Arc { center, radius_mm, sweep_rad, .. } if sweep_rad == std::f64::consts::TAU => Some((center, radius_mm)),
                        _ => None,
                    })
                    .collect();
                circles.sort_by(|a, b| a.0[0].total_cmp(&b.0[0]).then(a.0[1].total_cmp(&b.0[1])));
                for i in 0..circles.len() {
                    for j in i + 1..circles.len() {
                        let (a, b) = (circles[i], circles[j]);
                        let dx = b.0[0] - a.0[0];
                        let dy = b.0[1] - a.0[1];
                        if dx.abs() > 1.0 && dy.abs() > 1.0 {
                            let len = libm::hypot(dx, dy);
                            let dir = [dx / len, dy / len];
                            let mid = [f64::midpoint(a.0[0], b.0[0]), f64::midpoint(a.0[1], b.0[1])];
                            let placement = [mid[0] + dir[0] * 80.0, mid[1] + dir[1] * 80.0];
                            return Some((a, b, placement));
                        }
                    }
                }
                None
            })
            .expect("two diagonal circles");
        let point = |(center, radius): ([f64; 2], f64)| [center[0] + radius * 0.6, center[1] + radius * 0.8];
        let first_point = point(first);
        let second_point = point(second);
        let mut tool = DimensionTool::new(Mode::Smart);
        let screen = |[x, y]: [f64; 2]| egui::pos2((x * 10.0) as f32, (y * 10.0) as f32);
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let _ = tool.on_page(page, ui.painter(), screen, Some((screen(first_point), first_point)), true);
            assert_eq!(tool.smart.picks.len(), 1);
            let picked = tool.on_page(page, ui.painter(), screen, Some((screen(second_point), second_point)), true);
            assert!(picked.is_some());
            assert_eq!(tool.smart.picks.len(), 2);
            assert_eq!(tool.smart.candidates.len(), 1);
            assert!(matches!(tool.smart.candidates[0].mode, Mode::Linear(LinearDirection::Aligned)));
            let preview = |tool: &mut DimensionTool| {
                let placed = tool.on_page(page, ui.painter(), screen, Some((screen(placement), placement)), false).expect("aligned pair preview");
                let DrawingAnnotation::Linear(dimension) = placed.dimension else { panic!("expected linear dimension") };
                dimension.number_placement
            };
            assert_eq!(preview(&mut tool), NumberPlacement::Auto);
            for expected in [NumberPlacement::Continuation, NumberPlacement::Shelf, NumberPlacement::Leader, NumberPlacement::Auto] {
                tool.smart_request_tab();
                assert_eq!(preview(&mut tool), expected);
            }
        });
        output.textures_delta.clear();
    }
}
