//! Smart dimension context resolution (stage 1): turns picked geometry and the cursor into
//! ordered candidates for the existing dimension tool modes.

use mcadr_brep::TopoId;
use mcadr_drawing::dimension::{DiameterStyle, LinearDirection};
use mcadr_drawing::pdf::Geometry;
use mcadr_drawing::sheet::SmartDimensionRules;
use mcadr_model::drawing::DrawingPage;
use mcadr_model::drawing::dimensions::{AnchorKind, DimensionGeometry, DimensionView};

use super::dimensions::{DimensionTool, Mode, Target};

use std::f64::consts::TAU;

/// What a discovered pick can mean, from the `DimensionGeometry` target sets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct TargetRoles {
    pub straight: bool,
    pub chamfer: bool,
    pub cylinder: Option<TopoId>,
    pub arc: bool,
    pub circle: bool,
    pub point: bool,
}

impl TargetRoles {
    fn merge(&mut self, other: Self) {
        self.straight |= other.straight;
        self.chamfer |= other.chamfer;
        self.cylinder = self.cylinder.or(other.cylinder);
        self.arc |= other.arc;
        self.circle |= other.circle;
        self.point |= other.point;
    }
}

/// A pickable target with its paper geometry and possible roles.
pub(super) struct SmartTarget {
    pub view: DimensionView,
    pub target: Target,
    pub roles: TargetRoles,
    pub shapes: Vec<Geometry>,
}

/// One concrete candidate for the existing dimension tool.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct DimensionCandidate {
    pub view: DimensionView,
    pub mode: Mode,
    pub targets: Vec<Target>,
}

/// Discovers pickable targets of every view in a deterministic order.
pub(super) fn discover_targets(page: &DrawingPage, rules: &SmartDimensionRules) -> Vec<SmartTarget> {
    let mut out = Vec::new();
    for (&view, geometry) in &page.dimension_views {
        discover_view(view, geometry, rules, &mut out);
    }
    out
}

/// Resolves picked targets (all in one view) and the paper cursor into ordered candidates.
/// Picks from different views or the same support yield no candidates.
pub(super) fn resolve_candidates(
    page: &DrawingPage,
    picks: &[(DimensionView, Target)],
    cursor: [f64; 2],
    rules: &SmartDimensionRules,
) -> Vec<DimensionCandidate> {
    let Some(&(view, _)) = picks.first() else { return Vec::new() };
    if picks.iter().any(|&(pick_view, _)| pick_view != view) {
        return Vec::new();
    }
    let Some(geometry) = page.dimension_views.get(&view) else { return Vec::new() };
    match picks {
        [(_, target)] => resolve_single(view, geometry, *target, cursor, rules),
        [(_, first), (_, second)] => {
            if first == second || DimensionTool::same_support(*first, *second) {
                return Vec::new();
            }
            resolve_pair(view, geometry, *first, *second, cursor, rules)
        }
        _ => Vec::new(),
    }
}

fn discover_view(view: DimensionView, geometry: &DimensionGeometry, rules: &SmartDimensionRules, out: &mut Vec<SmartTarget>) {
    let chamfer_ids: Vec<TopoId> = geometry.chamfer_targets(rules.chamfer_omitted).map(|(id, _)| id).collect();
    let mut edge_segments = Vec::new();
    for (id, segment) in geometry.edge_targets() {
        edge_segments.push(segment);
        let roles = TargetRoles {
            straight: true,
            chamfer: chamfer_ids.contains(&id),
            cylinder: cylinder_side_match(geometry, rules, segment),
            ..TargetRoles::default()
        };
        add_target(out, view, Target::Edge(id), roles, Geometry::Line { from: segment[0], to: segment[1] });
    }
    for (id, shape) in geometry.diameter_targets(rules.cylinder_diameter_style) {
        if let Geometry::Line { from, to } = shape
            && !edge_segments.iter().any(|&segment| segments_equal(segment, [from, to]))
        {
            let roles = TargetRoles { cylinder: Some(id), ..TargetRoles::default() };
            add_target(out, view, Target::Diameter(id), roles, shape);
        }
    }
    for (id, shape) in geometry.curve_targets() {
        let roles = if is_full_arc(shape) {
            TargetRoles { circle: true, ..TargetRoles::default() }
        } else {
            TargetRoles { arc: true, ..TargetRoles::default() }
        };
        let target = if is_full_arc(shape) { Target::Diameter(id) } else { Target::Arc(id) };
        add_target(out, view, target, roles, shape);
    }
    for (id, shape) in geometry.diameter_targets(DiameterStyle::Inside) {
        if is_full_arc(shape) && !out.iter().any(|pick| pick.view == view && pick.target == Target::Diameter(id)) {
            let roles = TargetRoles { circle: true, ..TargetRoles::default() };
            add_target(out, view, Target::Diameter(id), roles, shape);
        }
    }
    for ((id, kind), point) in point_targets(geometry) {
        let roles = TargetRoles { point: true, ..TargetRoles::default() };
        add_target(out, view, Target::Anchor(id, kind), roles, Geometry::Line { from: point, to: point });
    }
}

fn add_target(out: &mut Vec<SmartTarget>, view: DimensionView, target: Target, roles: TargetRoles, shape: Geometry) {
    if let Some(existing) = out.iter_mut().find(|pick| pick.view == view && pick.target == target) {
        existing.roles.merge(roles);
        existing.shapes.push(shape);
        return;
    }
    out.push(SmartTarget { view, target, roles, shapes: vec![shape] });
}

fn resolve_single(
    view: DimensionView,
    geometry: &DimensionGeometry,
    target: Target,
    cursor: [f64; 2],
    rules: &SmartDimensionRules,
) -> Vec<DimensionCandidate> {
    let mut out = Vec::new();
    match target {
        Target::Edge(id) => {
            let Some(segment) = first_edge_segment(geometry, id) else { return out };
            let chamfer = geometry.chamfer_targets(rules.chamfer_omitted).any(|(chamfer_id, _)| chamfer_id == id);
            if chamfer && rules.chamfer_candidate {
                let linear = DimensionCandidate {
                    view,
                    mode: Mode::Linear(linear_direction(segment[0], segment[1], cursor, rules)),
                    targets: vec![Target::Edge(id)],
                };
                let chamfer = DimensionCandidate { view, mode: Mode::Chamfer, targets: vec![Target::Edge(id)] };
                let mut push = |candidate: DimensionCandidate| out.push(candidate);
                if rules.chamfer_before_linear {
                    push(chamfer);
                    if rules.chamfer_linear_alternative {
                        push(linear);
                    }
                } else {
                    if rules.chamfer_linear_alternative {
                        push(linear);
                    }
                    push(chamfer);
                }
            } else if let Some(cylinder) = cylinder_side_match(geometry, rules, segment)
                && rules.cylinder_silhouette_diameter
            {
                out.push(DimensionCandidate { view, mode: Mode::Diameter(rules.cylinder_diameter_style), targets: vec![Target::Diameter(cylinder)] });
            } else {
                out.push(DimensionCandidate {
                    view,
                    mode: Mode::Linear(linear_direction(segment[0], segment[1], cursor, rules)),
                    targets: vec![Target::Edge(id)],
                });
            }
        }
        Target::Diameter(id) => {
            if is_circle(geometry, id) {
                if rules.circle_diameter {
                    out.push(DimensionCandidate { view, mode: Mode::Diameter(rules.circle_diameter_style), targets: vec![Target::Diameter(id)] });
                }
            } else if is_cylinder_target(geometry, rules, id) && rules.cylinder_silhouette_diameter {
                out.push(DimensionCandidate { view, mode: Mode::Diameter(rules.cylinder_diameter_style), targets: vec![Target::Diameter(id)] });
            }
        }
        Target::Arc(id) => {
            if is_circle(geometry, id) {
                if rules.circle_diameter {
                    out.push(DimensionCandidate { view, mode: Mode::Diameter(rules.circle_diameter_style), targets: vec![Target::Diameter(id)] });
                }
            } else if is_arc(geometry, id) && rules.arc_radius {
                out.push(DimensionCandidate { view, mode: Mode::Radius(rules.radius_style), targets: vec![Target::Arc(id)] });
            }
        }
        _ => {}
    }
    out
}

fn resolve_pair(
    view: DimensionView,
    geometry: &DimensionGeometry,
    first: Target,
    second: Target,
    cursor: [f64; 2],
    rules: &SmartDimensionRules,
) -> Vec<DimensionCandidate> {
    match (first, second) {
        (Target::Edge(a), Target::Edge(b)) => {
            let (Some(first_segment), Some(_second_segment)) = (first_edge_segment(geometry, a), first_edge_segment(geometry, b)) else {
                return Vec::new();
            };
            let pair = [format!("{a:?}"), format!("{b:?}")];
            if geometry.angular_pair(&pair) {
                if rules.nonparallel_edges_angle {
                    vec![DimensionCandidate { view, mode: Mode::Angular, targets: vec![Target::Edge(a), Target::Edge(b)] }]
                } else {
                    Vec::new()
                }
            } else if rules.parallel_edges_distance {
                let direction = match first_segment {
                    [from, to] if from[0] == to[0] => LinearDirection::Horizontal,
                    [from, to] if from[1] == to[1] => LinearDirection::Vertical,
                    _ => LinearDirection::Aligned,
                };
                vec![DimensionCandidate { view, mode: Mode::Linear(direction), targets: vec![Target::Edge(a), Target::Edge(b)] }]
            } else {
                Vec::new()
            }
        }
        (Target::Anchor(a_id, a_kind), Target::Anchor(b_id, b_kind)) => {
            let (Some(first), Some(second)) = (anchor_point(geometry, a_id, a_kind), anchor_point(geometry, b_id, b_kind)) else {
                return Vec::new();
            };
            vec![DimensionCandidate {
                view,
                mode: Mode::Linear(linear_direction(first, second, cursor, rules)),
                targets: vec![Target::Anchor(a_id, a_kind), Target::Anchor(b_id, b_kind)],
            }]
        }
        // A point and an edge would need a perpendicular point-line measurement that the
        // existing linear resolve path does not represent; skip it instead of inventing anchors.
        _ => Vec::new(),
    }
}

fn first_edge_segment(geometry: &DimensionGeometry, id: TopoId) -> Option<[[f64; 2]; 2]> {
    geometry.edge_targets().find_map(|(edge, segment)| (edge == id).then_some(segment))
}

fn point_targets(geometry: &DimensionGeometry) -> std::collections::BTreeMap<(TopoId, AnchorKind), [f64; 2]> {
    let mut points = std::collections::BTreeMap::new();
    for direction in [LinearDirection::Horizontal, LinearDirection::Vertical, LinearDirection::Aligned] {
        for (id, kind, positions) in geometry.targets(direction) {
            if matches!(kind, AnchorKind::Edge | AnchorKind::Bend) {
                continue;
            }
            points.entry((id, kind)).or_insert(positions[0]);
        }
    }
    points
}

fn anchor_point(geometry: &DimensionGeometry, id: TopoId, kind: AnchorKind) -> Option<[f64; 2]> {
    if matches!(kind, AnchorKind::Edge | AnchorKind::Bend) {
        return None;
    }
    for direction in [LinearDirection::Horizontal, LinearDirection::Vertical, LinearDirection::Aligned] {
        if let Some((_, _, positions)) = geometry.targets(direction).find(|&(target, target_kind, _)| target == id && target_kind == kind) {
            return Some(positions[0]);
        }
    }
    None
}

fn is_full_arc(shape: Geometry) -> bool {
    matches!(shape, Geometry::Arc { sweep_rad, .. } if sweep_rad == TAU)
}

fn is_circle(geometry: &DimensionGeometry, id: TopoId) -> bool {
    geometry.diameter_targets(DiameterStyle::Inside).into_iter().any(|(circle, shape)| circle == id && is_full_arc(shape))
        || geometry.curve_targets().any(|(curve, shape)| curve == id && is_full_arc(shape))
}

fn is_arc(geometry: &DimensionGeometry, id: TopoId) -> bool {
    !is_circle(geometry, id) && geometry.curve_targets().any(|(curve, _)| curve == id)
}

fn is_cylinder_target(geometry: &DimensionGeometry, rules: &SmartDimensionRules, id: TopoId) -> bool {
    geometry
        .diameter_targets(rules.cylinder_diameter_style)
        .into_iter()
        .any(|(cylinder, shape)| cylinder == id && matches!(shape, Geometry::Line { .. }))
}

fn cylinder_side_match(geometry: &DimensionGeometry, rules: &SmartDimensionRules, segment: [[f64; 2]; 2]) -> Option<TopoId> {
    geometry.diameter_targets(rules.cylinder_diameter_style).into_iter().find_map(|(id, shape)| match shape {
        Geometry::Line { from, to } if segments_equal(segment, [from, to]) => Some(id),
        _ => None,
    })
}

fn segments_equal(a: [[f64; 2]; 2], b: [[f64; 2]; 2]) -> bool {
    (a[0] == b[0] && a[1] == b[1]) || (a[0] == b[1] && a[1] == b[0])
}

fn linear_direction(a: [f64; 2], b: [f64; 2], cursor: [f64; 2], rules: &SmartDimensionRules) -> LinearDirection {
    let d = [b[0] - a[0], b[1] - a[1]];
    if d[0] == 0.0 && d[1] == 0.0 {
        return rules.zero_offset_direction;
    }
    if rules.canonical_axis_edges {
        if d[1] == 0.0 {
            return LinearDirection::Horizontal;
        }
        if d[0] == 0.0 {
            return LinearDirection::Vertical;
        }
    }
    let w = [cursor[0] - (a[0] + b[0]) * 0.5, cursor[1] - (a[1] + b[1]) * 0.5];
    if w[0] == 0.0 && w[1] == 0.0 {
        return rules.zero_offset_direction;
    }
    let within = |axis: usize| a[axis].min(b[axis]) <= cursor[axis] && cursor[axis] <= a[axis].max(b[axis]);
    let len = libm::hypot(d[0], d[1]);
    let off = libm::hypot(w[0], w[1]);
    let zone = libm::sin(rules.direction_zone_deg * std::f64::consts::PI / 180.0);
    let across = len > 0.0 && off > 0.0 && (d[0] * w[0] + d[1] * w[1]).abs() / (len * off) < zone;
    match (within(0), within(1)) {
        _ if across => LinearDirection::Aligned,
        (true, false) => LinearDirection::Horizontal,
        (false, true) => LinearDirection::Vertical,
        (false, false) => LinearDirection::Aligned,
        (true, true) if w[1].abs() >= w[0].abs() => LinearDirection::Horizontal,
        (true, true) => LinearDirection::Vertical,
    }
}

/// Rules inherited from the standard of the active view (or the first view of the page).
pub(super) fn rules_for_page(page: &DrawingPage, view: Option<DimensionView>) -> SmartDimensionRules {
    view.and_then(|view| page.dimension_views.get(&view))
        .or_else(|| page.dimension_views.values().next())
        .map(DimensionGeometry::smart_dimension_rules)
        .unwrap_or_default()
}

/// Deterministic placement fallback when Enter/Space is pressed without a pointer position.
pub(super) fn fallback_cursor(page: &DrawingPage, picks: &[(DimensionView, Target)]) -> Option<[f64; 2]> {
    let mut sum = [0.0; 2];
    let mut count = 0.0;
    for &(view, target) in picks {
        let center = target_center(page, view, target)?;
        sum[0] += center[0];
        sum[1] += center[1];
        count += 1.0;
    }
    (count > 0.0).then(|| [sum[0] / count, sum[1] / count])
}

fn target_center(page: &DrawingPage, view: DimensionView, target: Target) -> Option<[f64; 2]> {
    let geometry = page.dimension_views.get(&view)?;
    match target {
        Target::Edge(id) | Target::LeaderEdge(id) => {
            let [a, b] = first_edge_segment(geometry, id)?;
            Some([(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5])
        }
        Target::Anchor(id, kind) => anchor_point(geometry, id, kind).or_else(|| {
            geometry.targets(LinearDirection::Aligned).find(|&(target, target_kind, _)| target == id && target_kind == kind).map(|(_, _, [p, _])| p)
        }),
        Target::Arc(id) | Target::Diameter(id) => geometry
            .curve_targets()
            .chain(geometry.diameter_targets(DiameterStyle::Outside))
            .chain(geometry.diameter_targets(DiameterStyle::Inside))
            .find_map(|(candidate, shape)| (candidate == id).then(|| shape_center(shape)).flatten()),
    }
}

fn shape_center(shape: Geometry) -> Option<[f64; 2]> {
    match shape {
        Geometry::Line { from, to } => Some([(from[0] + to[0]) * 0.5, (from[1] + to[1]) * 0.5]),
        Geometry::Arc { center, .. } => Some(center),
        Geometry::Triangle { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mcadr_drawing::dimension::RadiusStyle;
    use mcadr_drawing::font::FontStore;
    use std::path::Path;

    fn layout(model: &str) -> Vec<DrawingPage> {
        let graph = mcadr_model::parse(model).unwrap();
        let evaluation = mcadr_graph::Evaluator::default().evaluate(&graph);
        let fonts = FontStore::load_dirs(&[Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        mcadr_model::drawing::layout_graph_sheets(&graph, &evaluation, None, &Default::default(), &fonts).unwrap()
    }

    fn with_sheet(model: &str, input: &str) -> String {
        let mut value: serde_json::Value = serde_json::from_str(model).unwrap();
        value["features"].as_array_mut().unwrap().push(serde_json::json!({
            "name": "drawing", "op": "drawing_sheet", "inputs": [input], "standard": "ESKD", "format": "A4"
        }));
        value.to_string()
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
        serde_json::json!({"format": "datum/1", "features": [
            {"name": "outline", "op": "sketch", "sketch": {"points": points, "lines": lines}},
            {"name": "body", "op": "extrude", "inputs": ["outline"], "mode": "new", "z0": 0, "z1": 10},
            {"name": "drawing", "op": "drawing_sheet", "inputs": ["body"], "standard": "ESKD", "format": "A4"}
        ]})
        .to_string()
    }

    fn quad_model() -> String {
        polygon_model(&[[0.0, 0.0], [40.0, 0.0], [40.0, 40.0], [0.0, 40.0]])
    }

    fn parallelogram_model() -> String {
        polygon_model(&[[0.0, 0.0], [30.0, 0.0], [50.0, 15.0], [20.0, 15.0]])
    }

    fn midpoint([a, b]: [[f64; 2]; 2]) -> [f64; 2] {
        [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5]
    }

    fn single_edge(pages: &[DrawingPage], pick: impl Fn([[f64; 2]; 2]) -> bool) -> (DimensionView, TopoId, [[f64; 2]; 2]) {
        pages
            .iter()
            .flat_map(|page| page.dimension_views.iter().map(move |(&view, geometry)| (view, geometry)))
            .find_map(|(view, geometry)| geometry.edge_targets().find(|(_, segment)| pick(*segment)).map(|(id, segment)| (view, id, segment)))
            .expect("matching edge")
    }

    #[test]
    fn single_straight_edge_directions_follow_cursor_and_canonical_axes() {
        let pages = layout(&quad_model());
        let page = &pages[0];
        let rules = SmartDimensionRules::default();
        let (view, horizontal_id, horizontal) = single_edge(&pages, |[a, b]| a[1] == b[1] && a[0] != b[0]);
        let (vertical_view, vertical_id, vertical) = single_edge(&pages, |[a, b]| a[0] == b[0] && a[1] != b[1]);
        let horizontal_mid = midpoint(horizontal);
        for cursor in [
            [horizontal_mid[0], horizontal_mid[1] + 20.0],
            [horizontal_mid[0] + 20.0, horizontal_mid[1]],
            [horizontal_mid[0], horizontal_mid[1] - 20.0],
        ] {
            let candidates = resolve_candidates(page, &[(view, Target::Edge(horizontal_id))], cursor, &rules);
            assert_eq!(candidates.len(), 1);
            assert_eq!(candidates[0].mode, Mode::Linear(LinearDirection::Horizontal));
            assert_eq!(candidates[0].targets, vec![Target::Edge(horizontal_id)]);
            assert_eq!(candidates[0].view, view);
        }
        let vertical_mid = midpoint(vertical);
        for cursor in [[vertical_mid[0] + 20.0, vertical_mid[1]], [vertical_mid[0], vertical_mid[1] + 20.0]] {
            let candidates = resolve_candidates(page, &[(vertical_view, Target::Edge(vertical_id))], cursor, &rules);
            assert_eq!(candidates.len(), 1);
            assert_eq!(candidates[0].mode, Mode::Linear(LinearDirection::Vertical));
        }
        let cursor = [horizontal[0][0].max(horizontal[1][0]) + 20.0, horizontal_mid[1]];
        let mut overridden = rules;
        overridden.canonical_axis_edges = false;
        let candidates = resolve_candidates(page, &[(view, Target::Edge(horizontal_id))], cursor, &overridden);
        assert_eq!(candidates[0].mode, Mode::Linear(LinearDirection::Vertical));
    }

    #[test]
    fn inclined_edge_directions_and_direction_zone_rule() {
        let pages = layout(&parallelogram_model());
        let page = &pages[0];
        let rules = SmartDimensionRules::default();
        let (view, id, segment) = single_edge(&pages, |[a, b]| a[0] != b[0] && a[1] != b[1]);
        let mid = midpoint(segment);
        let d = [segment[1][0] - segment[0][0], segment[1][1] - segment[0][1]];
        let len = libm::hypot(d[0], d[1]);
        let perpendicular = [-d[1] / len, d[0] / len];
        let mode = |cursor, rules: &SmartDimensionRules| {
            let candidates = resolve_candidates(page, &[(view, Target::Edge(id))], cursor, rules);
            assert_eq!(candidates.len(), 1);
            candidates[0].mode
        };
        assert_eq!(mode([mid[0], mid[1] + 20.0], &rules), Mode::Linear(LinearDirection::Horizontal));
        assert_eq!(mode([mid[0] + 20.0, mid[1]], &rules), Mode::Linear(LinearDirection::Vertical));
        assert_eq!(mode([mid[0] + perpendicular[0] * 1.5, mid[1] + perpendicular[1] * 1.5], &rules), Mode::Linear(LinearDirection::Aligned));
        assert_eq!(mode(mid, &rules), Mode::Linear(LinearDirection::Horizontal));
        let mut vertical_zero = rules;
        vertical_zero.zero_offset_direction = LinearDirection::Vertical;
        assert_eq!(mode(mid, &vertical_zero), Mode::Linear(LinearDirection::Vertical));

        // 20° off the perpendicular: outside the default 15° zone, inside a 30° zone.
        let unit = [d[0] / len, d[1] / len];
        let cos20 = libm::cos(20.0f64.to_radians());
        let sin20 = libm::sin(20.0f64.to_radians());
        let offset = [perpendicular[0] * cos20 + unit[0] * sin20, perpendicular[1] * cos20 + unit[1] * sin20];
        let cursor = [mid[0] + offset[0] * 1.5, mid[1] + offset[1] * 1.5];
        assert_eq!(mode(cursor, &rules), Mode::Linear(LinearDirection::Horizontal));
        let mut wide = rules;
        wide.direction_zone_deg = 30.0;
        assert_eq!(mode(cursor, &wide), Mode::Linear(LinearDirection::Aligned));
    }

    #[test]
    fn chamfer_edge_offers_chamfer_and_linear_in_configured_order() {
        let pages = layout(&with_sheet(include_str!("../../../../tests/models/edge-finish.json"), "chamfer"));
        let page = &pages[0];
        let rules = SmartDimensionRules::default();
        let (view, geometry) =
            page.dimension_views.iter().find(|(_, geometry)| geometry.chamfer_targets(false).next().is_some()).expect("chamfer view");
        let view = *view;
        let (id, segment) = geometry.chamfer_targets(false).next().unwrap();
        let cursor = [midpoint(segment)[0] + 15.0, midpoint(segment)[1]];
        let candidates = resolve_candidates(page, &[(view, Target::Edge(id))], cursor, &rules);
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].mode, Mode::Chamfer);
        assert_eq!(candidates[0].targets, vec![Target::Edge(id)]);
        assert!(matches!(candidates[1].mode, Mode::Linear(_)));
        assert_eq!(candidates[1].targets, vec![Target::Edge(id)]);

        let mut linear_first = rules;
        linear_first.chamfer_before_linear = false;
        let candidates = resolve_candidates(page, &[(view, Target::Edge(id))], cursor, &linear_first);
        assert!(matches!(candidates[0].mode, Mode::Linear(_)));
        assert_eq!(candidates[1].mode, Mode::Chamfer);

        let mut no_chamfer = rules;
        no_chamfer.chamfer_candidate = false;
        let candidates = resolve_candidates(page, &[(view, Target::Edge(id))], cursor, &no_chamfer);
        assert_eq!(candidates.len(), 1);
        assert!(matches!(candidates[0].mode, Mode::Linear(_)));

        let mut no_linear = rules;
        no_linear.chamfer_linear_alternative = false;
        let candidates = resolve_candidates(page, &[(view, Target::Edge(id))], cursor, &no_linear);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].mode, Mode::Chamfer);

        let straight = geometry
            .edge_targets()
            .find(|(edge, _)| *edge != id && !geometry.chamfer_targets(false).any(|(chamfer, _)| chamfer == *edge))
            .expect("straight edge");
        let candidates = resolve_candidates(page, &[(view, Target::Edge(straight.0))], midpoint(straight.1), &rules);
        assert_eq!(candidates.len(), 1, "one candidate means no Tab ambiguity");
        assert!(matches!(candidates[0].mode, Mode::Linear(_)));
        assert_eq!(candidates[0].targets, vec![Target::Edge(straight.0)]);
    }

    #[test]
    fn cylinder_side_silhouette_resolves_to_diameter_not_linear() {
        let pages = layout(&with_sheet(include_str!("../../../../tests/models/revolve.json"), "bushing"));
        let page = &pages[0];
        let rules = SmartDimensionRules::default();
        let discovered = discover_targets(page, &rules);
        let pick = discovered.iter().find(|pick| pick.roles.cylinder.is_some() && pick.roles.straight).expect("cylinder side silhouette pick");
        let cylinder = pick.roles.cylinder.unwrap();
        let geometry = &page.dimension_views[&pick.view];
        let segment = match pick.shapes[0] {
            Geometry::Line { from, to } => [from, to],
            _ => panic!("cylinder side pick is a line"),
        };
        let cursor = midpoint(segment);
        let candidates = resolve_candidates(page, &[(pick.view, pick.target)], cursor, &rules);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].mode, Mode::Diameter(DiameterStyle::Outside));
        assert_eq!(candidates[0].targets, vec![Target::Diameter(cylinder)]);
        assert!(!matches!(candidates[0].mode, Mode::Linear(_)));
        assert!(geometry.diameter_targets(DiameterStyle::Outside).into_iter().any(|(id, _)| id == cylinder));

        let mut stepped = rules;
        stepped.cylinder_diameter_style = DiameterStyle::Stepped;
        let candidates = resolve_candidates(page, &[(pick.view, pick.target)], cursor, &stepped);
        assert_eq!(candidates[0].mode, Mode::Diameter(DiameterStyle::Stepped));
        assert_eq!(candidates[0].targets, vec![Target::Diameter(cylinder)]);

        let mut linear = rules;
        linear.cylinder_silhouette_diameter = false;
        let candidates = resolve_candidates(page, &[(pick.view, pick.target)], cursor, &linear);
        assert_eq!(candidates.len(), 1);
        assert!(matches!(candidates[0].mode, Mode::Linear(_)));
    }

    #[test]
    fn arc_resolves_to_radius_and_full_circle_to_diameter() {
        let pages = layout(&with_sheet(include_str!("../../../../tests/models/edge-finish.json"), "fillet"));
        let page = &pages[0];
        let rules = SmartDimensionRules::default();
        let (view, id, _) = page
            .dimension_views
            .iter()
            .find_map(|(&view, geometry)| {
                geometry.curve_targets().find(|(_, shape)| !is_full_arc(*shape)).map(|(id, shape)| {
                    let center = match shape {
                        Geometry::Line { from, to } => [(from[0] + to[0]) * 0.5, (from[1] + to[1]) * 0.5],
                        Geometry::Arc { center, .. } => center,
                        Geometry::Triangle { .. } => [0.0, 0.0],
                    };
                    (view, id, center)
                })
            })
            .expect("arc target");
        let candidates = resolve_candidates(page, &[(view, Target::Arc(id))], [0.0, 0.0], &rules);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].mode, Mode::Radius(RadiusStyle::Short));
        assert_eq!(candidates[0].targets, vec![Target::Arc(id)]);
        let mut center = rules;
        center.radius_style = RadiusStyle::Center;
        let candidates = resolve_candidates(page, &[(view, Target::Arc(id))], [0.0, 0.0], &center);
        assert_eq!(candidates[0].mode, Mode::Radius(RadiusStyle::Center));
        let mut disabled = rules;
        disabled.arc_radius = false;
        assert!(resolve_candidates(page, &[(view, Target::Arc(id))], [0.0, 0.0], &disabled).is_empty());

        let pages = layout(include_str!("../../../../tests/models/drawing-flange.json"));
        let (page, view, id) = pages
            .iter()
            .find_map(|page| {
                page.dimension_views.iter().find_map(|(&view, geometry)| {
                    geometry
                        .diameter_targets(DiameterStyle::Inside)
                        .into_iter()
                        .find_map(|(id, shape)| is_full_arc(shape).then_some((page, view, id)))
                })
            })
            .expect("full circle target");
        for pick in [Target::Diameter(id), Target::Arc(id)] {
            let candidates = resolve_candidates(page, &[(view, pick)], [0.0, 0.0], &rules);
            assert_eq!(candidates.len(), 1);
            assert_eq!(candidates[0].mode, Mode::Diameter(DiameterStyle::Inside));
            assert_eq!(candidates[0].targets, vec![Target::Diameter(id)]);
        }
        let mut outside = rules;
        outside.circle_diameter_style = DiameterStyle::Outside;
        let candidates = resolve_candidates(page, &[(view, Target::Diameter(id))], [0.0, 0.0], &outside);
        assert_eq!(candidates[0].mode, Mode::Diameter(DiameterStyle::Outside));
        let mut disabled = rules;
        disabled.circle_diameter = false;
        assert!(resolve_candidates(page, &[(view, Target::Diameter(id))], [0.0, 0.0], &disabled).is_empty());
    }

    #[test]
    fn edge_pairs_choose_angle_or_distance_and_reject_invalid_pairs() {
        let pages = layout(&quad_model());
        let page = &pages[0];
        let rules = SmartDimensionRules::default();
        let (view, geometry) = page
            .dimension_views
            .iter()
            .find(|(_, geometry)| {
                let horizontal = geometry.edge_targets().any(|(_, [a, b])| a[1] == b[1] && a[0] != b[0]);
                let vertical = geometry.edge_targets().any(|(_, [a, b])| a[0] == b[0] && a[1] != b[1]);
                horizontal && vertical
            })
            .expect("view with horizontal and vertical edges");
        let view = *view;
        let horizontal: Vec<_> = geometry.edge_targets().filter(|(_, [a, b])| a[1] == b[1] && a[0] != b[0]).collect();
        let vertical: Vec<_> = geometry.edge_targets().filter(|(_, [a, b])| a[0] == b[0] && a[1] != b[1]).collect();
        let candidates = resolve_candidates(page, &[(view, Target::Edge(horizontal[0].0)), (view, Target::Edge(vertical[0].0))], [0.0, 0.0], &rules);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].mode, Mode::Angular);
        assert_eq!(candidates[0].targets, vec![Target::Edge(horizontal[0].0), Target::Edge(vertical[0].0)]);
        let mut no_angle = rules;
        no_angle.nonparallel_edges_angle = false;
        assert!(
            resolve_candidates(page, &[(view, Target::Edge(horizontal[0].0)), (view, Target::Edge(vertical[0].0))], [0.0, 0.0], &no_angle).is_empty()
        );

        let vertical_pair = resolve_candidates(page, &[(view, Target::Edge(vertical[0].0)), (view, Target::Edge(vertical[1].0))], [0.0, 0.0], &rules);
        assert_eq!(vertical_pair.len(), 1);
        assert_eq!(vertical_pair[0].mode, Mode::Linear(LinearDirection::Horizontal));
        let horizontal_pair =
            resolve_candidates(page, &[(view, Target::Edge(horizontal[0].0)), (view, Target::Edge(horizontal[1].0))], [0.0, 0.0], &rules);
        assert_eq!(horizontal_pair.len(), 1);
        assert_eq!(horizontal_pair[0].mode, Mode::Linear(LinearDirection::Vertical));
        let mut no_distance = rules;
        no_distance.parallel_edges_distance = false;
        assert!(
            resolve_candidates(page, &[(view, Target::Edge(vertical[0].0)), (view, Target::Edge(vertical[1].0))], [0.0, 0.0], &no_distance)
                .is_empty()
        );

        // Same support is not a pair.
        assert!(resolve_candidates(page, &[(view, Target::Edge(vertical[0].0)), (view, Target::Edge(vertical[0].0))], [0.0, 0.0], &rules).is_empty());

        // Picks from different views are not combined.
        let views: Vec<_> =
            page.dimension_views.iter().filter_map(|(&view, geometry)| geometry.edge_targets().next().map(|(id, _)| (view, id))).collect();
        let other = views.iter().find(|(other_view, _)| *other_view != view).expect("another view");
        assert!(resolve_candidates(page, &[(view, Target::Edge(horizontal[0].0)), (other.0, Target::Edge(other.1))], [0.0, 0.0], &rules).is_empty());

        let pages = layout(&parallelogram_model());
        let page = &pages[0];
        let (view, geometry) = page
            .dimension_views
            .iter()
            .find(|(_, geometry)| geometry.edge_targets().filter(|(_, [a, b])| a[0] != b[0] && a[1] != b[1]).count() >= 2)
            .expect("view with parallel inclined edges");
        let view = *view;
        let inclined: Vec<_> = geometry.edge_targets().filter(|(_, [a, b])| a[0] != b[0] && a[1] != b[1]).collect();
        let candidates = resolve_candidates(page, &[(view, Target::Edge(inclined[0].0)), (view, Target::Edge(inclined[1].0))], [0.0, 0.0], &rules);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].mode, Mode::Linear(LinearDirection::Aligned));
    }

    #[test]
    fn two_point_anchors_choose_linear_direction_from_cursor() {
        let pages = layout(&quad_model());
        let rules = SmartDimensionRules::default();
        let pair_ok = |points: &std::collections::BTreeMap<(TopoId, AnchorKind), [f64; 2]>| {
            points.values().any(|a| {
                points.values().any(|b| {
                    let d = [b[0] - a[0], b[1] - a[1]];
                    let len = libm::hypot(d[0], d[1]);
                    len > 0.0 && d[0].abs() / len > 0.3 && d[1].abs() / len > 0.3
                })
            })
        };
        let (page, view, geometry) = pages
            .iter()
            .find_map(|page| {
                page.dimension_views.iter().find(|(_, geometry)| pair_ok(&point_targets(geometry))).map(|(&view, geometry)| (page, view, geometry))
            })
            .expect("view with diagonal points");
        let points = point_targets(geometry);
        let mut entries: Vec<_> = points.into_iter().collect();
        let first_index = entries
            .iter()
            .position(|(_, a)| {
                entries.iter().any(|(_, b)| {
                    let d = [b[0] - a[0], b[1] - a[1]];
                    let len = libm::hypot(d[0], d[1]);
                    len > 0.0 && d[0].abs() / len > 0.3 && d[1].abs() / len > 0.3
                })
            })
            .unwrap();
        let (first_key, first) = entries.remove(first_index);
        let second_index = entries
            .iter()
            .position(|(_, b)| {
                let d = [b[0] - first[0], b[1] - first[1]];
                let len = libm::hypot(d[0], d[1]);
                len > 0.0 && d[0].abs() / len > 0.3 && d[1].abs() / len > 0.3
            })
            .unwrap();
        let (second_key, second) = entries.remove(second_index);
        let first_target = Target::Anchor(first_key.0, first_key.1);
        let second_target = Target::Anchor(second_key.0, second_key.1);
        let mid = [(first[0] + second[0]) * 0.5, (first[1] + second[1]) * 0.5];
        let mode = |cursor| {
            let candidates = resolve_candidates(page, &[(view, first_target), (view, second_target)], cursor, &rules);
            assert_eq!(candidates.len(), 1);
            assert_eq!(candidates[0].targets, vec![first_target, second_target]);
            candidates[0].mode
        };
        let top = first[1].max(second[1]) + 20.0;
        assert_eq!(mode([mid[0], top]), Mode::Linear(LinearDirection::Horizontal));
        let right = first[0].max(second[0]) + 20.0;
        assert_eq!(mode([right, mid[1]]), Mode::Linear(LinearDirection::Vertical));
        let d = [second[0] - first[0], second[1] - first[1]];
        let len = libm::hypot(d[0], d[1]);
        let perpendicular = [-d[1] / len, d[0] / len];
        assert_eq!(mode([mid[0] + perpendicular[0], mid[1] + perpendicular[1]]), Mode::Linear(LinearDirection::Aligned));
    }
}
