#![allow(clippy::unwrap_used, clippy::panic)]

use mcadr_math::Vec2;
use mcadr_ops::{BendDirection, FlatPiece};
use proptest::prelude::*;
use rayon::ThreadPoolBuilder;

use crate::*;

fn minimal() -> NestProfile {
    serde_json::from_str(r#"{"sheet":{"width":2500,"height":1250}}"#).unwrap()
}

fn part(id: &str, material: &str, thickness: f64) -> PartBlank {
    PartBlank {
        id: id.into(),
        material: material.into(),
        thickness,
        outer: vec![FlatPiece::Line(Vec2::new(0.0, 0.0), Vec2::new(10.0, 0.0))],
        inner: Vec::new(),
        bends: Vec::new(),
    }
}

#[test]
fn a_minimal_profile_has_defaults() {
    let p = minimal();
    assert_eq!((p.sheet.width, p.sheet.height, p.sheet.margin), (2500.0, 1250.0, 0.0));
    assert_eq!((p.gap, p.kerf), (0.0, 0.0));
    assert_eq!(
        (p.bridges.width, p.bridges.spacing, p.bridges.count, p.bridges.corner_clearance, p.bridges.bend_clearance, p.bridges.outer_contour),
        (0.0, 0.0, None, 0.0, 0.0, false)
    );
    assert_eq!(p.rotation, RotationProfile { mode: RotationMode::QuarterTurn, step_deg: 90.0, mirror: false });
    assert_eq!(p.cassette, CassetteProfile { enabled: false, max_count: None, max_bend_length: None, break_panel: None, break_all_panels: false });
    assert_eq!(p.fill, FillMode::Exact);
    assert_eq!(p.weights, Weights { cut_length: 1.0, sheet_area: 1.0, insertions: 0.0 });
    assert_eq!(p.dxf.multi_sheet, MultiSheet::Separate);
    assert_eq!(p.dxf.marker_height, 3.0);
    assert_eq!(
        p.dxf.layers,
        DxfLayers {
            cut: "0".into(),
            common_cut: "COMMON".into(),
            inner: "INNER".into(),
            bend: "BEND".into(),
            sheet: "SHEET".into(),
            marker: "TEXT".into(),
        }
    );
    p.validate().unwrap();
}

#[test]
fn a_profile_round_trips_through_json() {
    let p: NestProfile = serde_json::from_str(
        r#"{
            "sheet": {"width": 3000, "height": 1500, "margin": 10},
            "gap": 2, "kerf": 0.2,
            "bridges": {"width": 3, "spacing": 50, "count": 4, "corner_clearance": 5, "bend_clearance": 4, "outer_contour": true},
            "rotation": {"mode": "step", "step_deg": 45, "mirror": true},
            "cassette": {"enabled": true, "max_count": 4, "max_bend_length": 2000, "break_panel": 1, "break_all_panels": false},
            "fill": {"mode": "kits", "count": 3},
            "weights": {"cut_length": 2, "sheet_area": 1.5, "insertions": 0.5},
            "dxf": {"multi_sheet": {"mode": "single", "step_x": 3100, "step_y": 1600, "columns": 2},
                    "marker_height": 4,
                    "layers": {"cut": "CUT", "common_cut": "SHARED", "inner": "INNER", "bend": "FOLD", "sheet": "OUTLINE", "marker": "LABEL"}}
        }"#,
    )
    .unwrap();
    p.validate().unwrap();
    let text = serde_json::to_string(&p).unwrap();
    assert_eq!(serde_json::from_str::<NestProfile>(&text).unwrap(), p);
    assert_eq!(p.bridges.width, 3.0);
    assert_eq!(p.bridges.count, Some(4));
    assert!(p.bridges.outer_contour);
    assert_eq!(p.rotation.step_deg, 45.0);
    assert!(p.rotation.mirror);
    assert_eq!(p.cassette.max_count, Some(4));
    assert_eq!(p.cassette.max_bend_length, Some(2000.0));
    assert_eq!(p.cassette.break_panel, Some(1));
    assert!(!p.cassette.break_all_panels);
    assert_eq!(p.fill, FillMode::Kits { count: 3 });
    assert_eq!(p.dxf.multi_sheet, MultiSheet::Single { step_x: 3100.0, step_y: 1600.0, columns: Some(2) });
    assert_eq!(p.dxf.marker_height, 4.0);
    assert_eq!(p.dxf.layers.cut, "CUT");

    let mut all_panels = p.clone();
    all_panels.cassette.break_panel = None;
    all_panels.cassette.break_all_panels = true;
    let text = serde_json::to_string(&all_panels).unwrap();
    assert_eq!(serde_json::from_str::<NestProfile>(&text).unwrap(), all_panels);
}

#[test]
fn sheet_errors_are_reported() {
    for (width, height, needle) in [(0.0, 1250.0, "sheet.width"), (2500.0, 0.0, "sheet.height"), (-1.0, 1250.0, "sheet.width")] {
        let mut p = minimal();
        p.sheet.width = width;
        p.sheet.height = height;
        let e = p.validate().unwrap_err();
        assert!(e.contains(needle), "{e}");
    }
    for margin in [-1.0, 1250.0, 2000.0] {
        let mut p = minimal();
        p.sheet.margin = margin;
        assert!(p.validate().unwrap_err().contains("sheet.margin"));
    }
    let mut p = minimal();
    p.sheet.height = 400.0;
    p.sheet.margin = 200.0;
    assert!(p.validate().unwrap_err().contains("sheet.margin"));
}

#[test]
fn gap_kerf_and_bridge_errors_are_reported() {
    for (gap, kerf, needle) in [(-0.1, 0.0, "gap"), (0.0, -0.1, "kerf"), (f64::NAN, 0.0, "gap"), (0.0, f64::INFINITY, "kerf")] {
        let mut p = minimal();
        p.gap = gap;
        p.kerf = kerf;
        assert!(p.validate().unwrap_err().contains(needle));
    }
    let mut p = minimal();
    p.bridges.width = 2.0;
    assert!(p.validate().unwrap_err().contains("bridges.spacing"));
    let mut p = minimal();
    p.bridges.corner_clearance = -1.0;
    assert!(p.validate().unwrap_err().contains("bridges.corner_clearance"));
    let mut p = minimal();
    p.bridges.bend_clearance = f64::NAN;
    assert!(p.validate().unwrap_err().contains("bridges.bend_clearance"));
    let mut p = minimal();
    p.bridges.count = Some(0);
    assert!(p.validate().unwrap_err().contains("bridges.count"));
    let mut p = minimal();
    p.bridges = BridgesProfile { width: 2.0, spacing: 0.0, count: Some(3), ..BridgesProfile::default() };
    p.validate().unwrap();
    let mut p = minimal();
    p.bridges.outer_contour = true;
    p.validate().unwrap();
}

#[test]
fn rotation_cassette_and_fill_errors_are_reported() {
    for step in [0.0, -45.0, 361.0, f64::NAN] {
        let mut p = minimal();
        p.rotation.mode = RotationMode::Step;
        p.rotation.step_deg = step;
        assert!(p.validate().unwrap_err().contains("rotation.step_deg"));
    }
    let mut p = minimal();
    p.cassette.max_count = Some(0);
    assert!(p.validate().unwrap_err().contains("cassette.max_count"));
    for length in [0.0, -1.0, f64::INFINITY] {
        let mut p = minimal();
        p.cassette.max_bend_length = Some(length);
        assert!(p.validate().unwrap_err().contains("cassette.max_bend_length"));
    }
    let mut p = minimal();
    p.cassette.break_panel = Some(0);
    p.cassette.break_all_panels = true;
    let e = p.validate().unwrap_err();
    assert!(e.contains("break_panel") && e.contains("break_all_panels"), "{e}");
    let mut p = minimal();
    p.cassette.enabled = true;
    p.cassette.break_all_panels = true;
    p.validate().unwrap();
    p.fill = FillMode::Kits { count: 0 };
    assert!(p.validate().unwrap_err().contains("fill.count"));
    let mut p = minimal();
    p.fill = FillMode::Kits { count: 2 };
    p.validate().unwrap();
}

#[test]
fn weights_dxf_and_layer_errors_are_reported() {
    let mut p = minimal();
    p.weights.cut_length = -1.0;
    assert!(p.validate().unwrap_err().contains("weights.cut_length"));
    let mut p = minimal();
    p.weights = Weights { cut_length: 0.0, sheet_area: 0.0, insertions: 0.0 };
    assert!(p.validate().unwrap_err().contains("weights"));
    let mut p = minimal();
    p.weights.insertions = f64::NAN;
    assert!(p.validate().unwrap_err().contains("weights.insertions"));
    let mut p = minimal();
    p.dxf.multi_sheet = MultiSheet::Single { step_x: 0.0, step_y: 10.0, columns: None };
    assert!(p.validate().unwrap_err().contains("dxf.multi_sheet.step_x"));
    let mut p = minimal();
    p.dxf.multi_sheet = MultiSheet::Single { step_x: 10.0, step_y: -1.0, columns: None };
    assert!(p.validate().unwrap_err().contains("dxf.multi_sheet.step_y"));
    let mut p = minimal();
    p.dxf.multi_sheet = MultiSheet::Single { step_x: 10.0, step_y: 10.0, columns: Some(0) };
    assert!(p.validate().unwrap_err().contains("dxf.multi_sheet.columns"));
    for height in [0.0, -1.0, f64::INFINITY] {
        let mut p = minimal();
        p.dxf.marker_height = height;
        assert!(p.validate().unwrap_err().contains("dxf.marker_height"));
    }
    for blank in ["", "   "] {
        let mut p = minimal();
        p.dxf.layers.marker = blank.into();
        assert!(p.validate().unwrap_err().contains("dxf.layers.marker"));
    }
    let mut p = minimal();
    p.dxf.layers.common_cut = String::new();
    assert!(p.validate().unwrap_err().contains("dxf.layers.common_cut"));
    // A single-mode JSON profile parses and validates; `columns` defaults to None.
    let single: NestProfile =
        serde_json::from_str(r#"{"sheet":{"width":1000,"height":500},"dxf":{"multi_sheet":{"mode":"single","step_x":1100,"step_y":600}}}"#).unwrap();
    assert_eq!(single.dxf.multi_sheet, MultiSheet::Single { step_x: 1100.0, step_y: 600.0, columns: None });
    assert_eq!(single.dxf.marker_height, 3.0);
    single.validate().unwrap();
}

#[test]
fn groups_are_sorted_and_deterministic() {
    let parts = vec![part("c", "St", 2.0), part("a", "Al", 2.0), part("b", "St", 2.0), part("d", "St", 3.0), part("e", "Al", 1.0)];
    let groups = group_parts(&parts).unwrap();
    let shape: Vec<(String, f64, Vec<String>)> =
        groups.iter().map(|g| (g.material.clone(), g.thickness, g.parts.iter().map(|p| p.id.clone()).collect())).collect();
    assert_eq!(
        shape,
        vec![
            ("Al".into(), 1.0, vec!["e".into()]),
            ("Al".into(), 2.0, vec!["a".into()]),
            ("St".into(), 2.0, vec!["b".into(), "c".into()]),
            ("St".into(), 3.0, vec!["d".into()]),
        ]
    );
    let mut reversed = parts.clone();
    reversed.reverse();
    assert_eq!(group_parts(&reversed).unwrap(), groups);
    let mut shuffled = parts.clone();
    shuffled.swap(0, 3);
    shuffled.swap(1, 4);
    assert_eq!(group_parts(&shuffled).unwrap(), groups);
}

#[test]
fn grouping_rejects_invalid_parts() {
    assert!(group_parts(&[part("", "St", 2.0)]).unwrap_err().contains("id"));
    assert!(group_parts(&[part(" ", "St", 2.0)]).unwrap_err().contains("id"));
    let bad_material = group_parts(&[part("a", "  ", 2.0)]).unwrap_err();
    assert!(bad_material.contains("`a`") && bad_material.contains("material"), "{bad_material}");
    for thickness in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        let e = group_parts(&[part("a", "St", thickness)]).unwrap_err();
        assert!(e.contains("`a`") && e.contains("thickness"), "{e}");
    }
    let mut empty = part("a", "St", 2.0);
    empty.outer.clear();
    let e = group_parts(&[empty]).unwrap_err();
    assert!(e.contains("`a`") && e.contains("outer"), "{e}");
    let e = group_parts(&[part("a", "St", 2.0), part("a", "Al", 3.0)]).unwrap_err();
    assert!(e.contains("`a`") && e.contains("duplicate"), "{e}");
}

fn close(a: f64, b: f64) {
    assert!((a - b).abs() <= 1e-9, "{a} != {b}");
}

fn pose(x: f64, y: f64) -> Pose {
    Pose { offset: Vec2::new(x, y), angle_deg: 0.0, mirror: false }
}

fn rect_outer(w: f64, h: f64) -> Vec<FlatPiece> {
    vec![
        FlatPiece::Line(Vec2::new(0.0, 0.0), Vec2::new(w, 0.0)),
        FlatPiece::Line(Vec2::new(w, 0.0), Vec2::new(w, h)),
        FlatPiece::Line(Vec2::new(w, h), Vec2::new(0.0, h)),
        FlatPiece::Line(Vec2::new(0.0, h), Vec2::new(0.0, 0.0)),
    ]
}

fn raw_blank(id: &str, outer: Vec<FlatPiece>) -> PartBlank {
    PartBlank { id: id.into(), material: "St".into(), thickness: 1.0, outer, inner: Vec::new(), bends: Vec::new() }
}

fn rect_blank(id: &str, w: f64, h: f64) -> PartBlank {
    raw_blank(id, rect_outer(w, h))
}

fn cw_rect_blank(id: &str, w: f64, h: f64) -> PartBlank {
    raw_blank(
        id,
        vec![
            FlatPiece::Line(Vec2::new(0.0, 0.0), Vec2::new(0.0, h)),
            FlatPiece::Line(Vec2::new(0.0, h), Vec2::new(w, h)),
            FlatPiece::Line(Vec2::new(w, h), Vec2::new(w, 0.0)),
            FlatPiece::Line(Vec2::new(w, 0.0), Vec2::new(0.0, 0.0)),
        ],
    )
}

fn dummy_blank(id: &str, bends: Vec<BendGuide>) -> PartBlank {
    PartBlank { id: id.into(), material: "St".into(), thickness: 1.0, outer: Vec::new(), inner: Vec::new(), bends }
}

fn placed<'a>(blanks: &'a [PartBlank], poses: &[Pose]) -> Vec<PlacedBlank<'a>> {
    blanks.iter().zip(poses).map(|(blank, &pose)| PlacedBlank { blank, pose }).collect()
}

fn outer_line_len(pieces: &[FlatPiece]) -> f64 {
    pieces
        .iter()
        .map(|p| match p {
            FlatPiece::Line(a, b) => libm::hypot(b.x - a.x, b.y - a.y),
            _ => 0.0,
        })
        .sum()
}

fn shared_len(shared: &[SharedCut]) -> f64 {
    shared.iter().map(|s| libm::hypot(s.to.x - s.from.x, s.to.y - s.from.y)).sum()
}

fn line_layout(len: f64, parts: usize) -> CutLayout {
    CutLayout {
        shared: vec![SharedCut { from: Vec2::new(0.0, 0.0), to: Vec2::new(len, 0.0), parts: [0, 1] }],
        parts: vec![PartCuts::default(); parts],
        bridges: Vec::new(),
    }
}

#[test]
fn pose_quarter_turns_are_exact() {
    let p = Vec2::new(1.0, 2.0);
    let at = |angle_deg, mirror| Pose { offset: Vec2::new(0.0, 0.0), angle_deg, mirror }.apply_point(p);
    assert_eq!(at(0.0, false), p);
    assert_eq!(at(90.0, false), Vec2::new(-2.0, 1.0));
    assert_eq!(at(180.0, false), Vec2::new(-1.0, -2.0));
    assert_eq!(at(270.0, false), Vec2::new(2.0, -1.0));
    assert_eq!(at(-90.0, false), Vec2::new(2.0, -1.0));
    assert_eq!(at(450.0, false), Vec2::new(-2.0, 1.0));
    assert_eq!(at(360.0, false), p);
    assert_eq!(at(90.0, true), Vec2::new(2.0, 1.0));
    let shifted = Pose { offset: Vec2::new(10.0, 20.0), angle_deg: 180.0, mirror: false };
    assert_eq!(shifted.apply_point(p), Vec2::new(9.0, 18.0));
}

#[test]
fn pose_transforms_every_piece_kind() {
    let p = Pose { offset: Vec2::new(5.0, 0.0), angle_deg: 90.0, mirror: false };
    assert_eq!(p.apply_piece(&FlatPiece::Line(Vec2::new(0.0, 0.0), Vec2::new(1.0, 2.0))), FlatPiece::Line(Vec2::new(5.0, 0.0), Vec2::new(3.0, 1.0)));
    assert_eq!(
        p.apply_piece(&FlatPiece::Circle { center: Vec2::new(1.0, 0.0), radius: 2.0 }),
        FlatPiece::Circle { center: Vec2::new(5.0, 1.0), radius: 2.0 }
    );
    assert_eq!(
        p.apply_piece(&FlatPiece::Polyline(vec![Vec2::new(0.0, 0.0), Vec2::new(1.0, 0.0)])),
        FlatPiece::Polyline(vec![Vec2::new(5.0, 0.0), Vec2::new(5.0, 1.0)])
    );
    let spline = FlatPiece::Spline {
        degree: 2,
        control_points: vec![Vec2::new(0.0, 0.0), Vec2::new(1.0, 0.0), Vec2::new(2.0, 0.0)],
        knots: vec![0.0, 0.0, 1.0, 1.0],
    };
    match p.apply_piece(&spline) {
        FlatPiece::Spline { degree, control_points, knots } => {
            assert_eq!(degree, 2);
            assert_eq!(control_points, vec![Vec2::new(5.0, 0.0), Vec2::new(5.0, 1.0), Vec2::new(5.0, 2.0)]);
            assert_eq!(knots, vec![0.0, 0.0, 1.0, 1.0]);
        }
        other => panic!("unexpected {other:?}"),
    }
    let arc = FlatPiece::Arc { center: Vec2::new(2.0, 3.0), radius: 1.5, start: 0.25, end: 1.0 };
    let mirrored = Pose { offset: Vec2::new(0.0, 0.0), angle_deg: 0.0, mirror: true }.apply_piece(&arc);
    assert_eq!(mirrored, FlatPiece::Arc { center: Vec2::new(2.0, -3.0), radius: 1.5, start: -1.0, end: -0.25 });

    let angle = 30.0;
    let p = Pose { offset: Vec2::new(1.0, -2.0), angle_deg: angle, mirror: false };
    let FlatPiece::Arc { center, radius, start, end } = p.apply_piece(&arc) else {
        panic!("expected arc");
    };
    let expected_center = p.apply_point(Vec2::new(2.0, 3.0));
    close(center.x, expected_center.x);
    close(center.y, expected_center.y);
    close(radius, 1.5);
    let phi = angle.to_radians();
    close(start, 0.25 + phi);
    close(end, 1.0 + phi);
}

#[test]
fn outline_loop_handles_circle_and_rejects_spline() {
    let blank = raw_blank("c", vec![FlatPiece::Circle { center: Vec2::new(5.0, 4.0), radius: 2.0 }]);
    let pose = Pose::identity();
    let lp = outline_loop(&blank, &pose).unwrap();
    assert_eq!(lp.points.len(), 2);
    assert!(lp.arcs.iter().all(|a| matches!(a, Some(arc) if arc.ccw && arc.center == Vec2::new(5.0, 4.0))));
    assert!(lp.counterclockwise());
    let [lo, hi] = PlacedBlank { blank: &blank, pose }.bounds().unwrap();
    close(lo.x, 3.0);
    close(lo.y, 2.0);
    close(hi.x, 7.0);
    close(hi.y, 6.0);

    let spline = raw_blank(
        "sp",
        vec![FlatPiece::Spline {
            degree: 2,
            control_points: vec![Vec2::new(0.0, 0.0), Vec2::new(1.0, 0.0), Vec2::new(2.0, 0.0)],
            knots: vec![0.0, 0.0, 1.0, 1.0],
        }],
    );
    let e = outline_loop(&spline, &pose).unwrap_err();
    assert!(e.contains("spline") && e.contains("sp"), "{e}");
    assert!(PlacedBlank { blank: &spline, pose }.bounds().is_err());
}

#[test]
fn straight_edges_keep_lines_oriented_with_material_left() {
    use mcadr_math::{Sign, orient2d};

    let r = rect_blank("r", 10.0, 6.0);
    let pose = Pose::identity();
    let blanks = [r.clone()];
    let p = placed(&blanks, &[pose]);
    let edges = straight_edges(&p).unwrap();
    assert_eq!(edges.len(), 4);
    assert_eq!(edges.iter().map(|e| e.piece).collect::<Vec<_>>(), vec![0, 1, 2, 3]);
    for e in &edges {
        assert_eq!(orient2d(e.from, e.to, Vec2::new(5.0, 3.0)), Sign::Positive);
    }

    let cw = cw_rect_blank("cw", 10.0, 6.0);
    let blanks = [cw];
    let p = placed(&blanks, &[pose]);
    let edges = straight_edges(&p).unwrap();
    assert_eq!(edges.len(), 4);
    for e in &edges {
        assert_eq!(orient2d(e.from, e.to, Vec2::new(5.0, 3.0)), Sign::Positive);
    }
    assert_eq!((edges[0].piece, edges[0].from, edges[0].to), (0, Vec2::new(0.0, 6.0), Vec2::new(0.0, 0.0)));

    let d = raw_blank(
        "d",
        vec![
            FlatPiece::Line(Vec2::new(0.0, 0.0), Vec2::new(10.0, 0.0)),
            FlatPiece::Arc { center: Vec2::new(5.0, 0.0), radius: 5.0, start: 0.0, end: std::f64::consts::PI },
        ],
    );
    let blanks = [d];
    let p = placed(&blanks, &[pose]);
    let edges = straight_edges(&p).unwrap();
    assert_eq!(edges.len(), 1);
    assert_eq!((edges[0].piece, edges[0].from, edges[0].to), (0, Vec2::new(0.0, 0.0), Vec2::new(10.0, 0.0)));

    let pose = Pose { offset: Vec2::new(100.0, 50.0), angle_deg: 90.0, mirror: true };
    let blanks = [r];
    let p = placed(&blanks, &[pose]);
    let edges = straight_edges(&p).unwrap();
    assert_eq!(edges.len(), 4);
    let center = pose.apply_point(Vec2::new(5.0, 3.0));
    for e in &edges {
        assert_eq!(orient2d(e.from, e.to, center), Sign::Positive);
    }
}

#[test]
fn common_cuts_touch_and_partial_overlaps() {
    let a = rect_blank("a", 10.0, 20.0);
    let b = rect_blank("b", 10.0, 20.0);
    let blanks = [a.clone(), b.clone()];
    let p = placed(&blanks, &[pose(0.0, 0.0), pose(10.0, 0.0)]);
    let layout = common_cuts(&p, 0.0).unwrap();
    assert_eq!(layout.shared.len(), 1);
    let shared = &layout.shared[0];
    assert_eq!(shared.parts, [0, 1]);
    close(shared.from.x, 10.0);
    close(shared.from.y, 0.0);
    close(shared.to.x, 10.0);
    close(shared.to.y, 20.0);
    assert!(layout.bridges.is_empty());
    let total = 2.0 * (2.0 * 10.0 + 2.0 * 20.0);
    let individual = outer_line_len(&layout.parts[0].outer) + outer_line_len(&layout.parts[1].outer);
    close(individual, 80.0);
    close(shared_len(&layout.shared), 20.0);
    close(individual + 2.0 * shared_len(&layout.shared), total);

    let c = rect_blank("c", 10.0, 10.0);
    let blanks = [a.clone(), c];
    let p = placed(&blanks, &[pose(0.0, 0.0), pose(10.0, 5.0)]);
    let layout = common_cuts(&p, 0.0).unwrap();
    assert_eq!(layout.shared.len(), 1);
    let shared = &layout.shared[0];
    close(shared.from.x, 10.0);
    close(shared.from.y, 5.0);
    close(shared.to.x, 10.0);
    close(shared.to.y, 15.0);
    let vertical: Vec<_> = layout.parts[0]
        .outer
        .iter()
        .filter_map(|p| match p {
            FlatPiece::Line(a, b) if a.x == 10.0 && b.x == 10.0 => Some((*a, *b)),
            _ => None,
        })
        .collect();
    assert_eq!(vertical.len(), 2);
    assert_eq!(vertical[0], (Vec2::new(10.0, 0.0), Vec2::new(10.0, 5.0)));
    assert_eq!(vertical[1], (Vec2::new(10.0, 15.0), Vec2::new(10.0, 20.0)));
    let total = 2.0 * (10.0 + 20.0) + 2.0 * (10.0 + 10.0);
    let individual = outer_line_len(&layout.parts[0].outer) + outer_line_len(&layout.parts[1].outer);
    close(individual, 80.0);
    close(individual + 2.0 * shared_len(&layout.shared), total);
}

#[test]
fn common_cuts_reject_false_edges_and_handle_empty() {
    assert_eq!(common_cuts(&[], 0.0).unwrap(), CutLayout::default());
    for kerf in [f64::NAN, f64::INFINITY, -0.1] {
        assert!(common_cuts(&[], kerf).unwrap_err().contains("kerf"));
    }
    let a = rect_blank("a", 10.0, 20.0);
    let blanks = [a.clone()];
    let p = placed(&blanks, &[pose(0.0, 0.0)]);
    let layout = common_cuts(&p, 0.0).unwrap();
    assert!(layout.shared.is_empty());
    close(outer_line_len(&layout.parts[0].outer), 60.0);

    let blanks = [a.clone(), a.clone()];
    let p = placed(&blanks, &[pose(0.0, 0.0), pose(0.0, 0.0)]);
    assert!(common_cuts(&p, 0.0).unwrap().shared.is_empty());

    let blanks = [a, rect_blank("b", 10.0, 20.0)];
    let p = placed(&blanks, &[pose(0.0, 0.0), pose(10.0, 0.0)]);
    assert!(common_cuts(&p, 0.2).unwrap().shared.is_empty());
    assert_eq!(common_cuts(&p, 0.0).unwrap().shared.len(), 1);
    let p = placed(&blanks, &[pose(0.0, 0.0), pose(10.2, 0.0)]);
    assert!(common_cuts(&p, 0.0).unwrap().shared.is_empty());
}

#[test]
fn common_cuts_kerf_places_line_midway() {
    let blanks = [rect_blank("a", 10.0, 20.0), rect_blank("b", 10.0, 20.0)];
    let p = placed(&blanks, &[pose(0.0, 0.0), pose(10.2, 0.0)]);
    let layout = common_cuts(&p, 0.2).unwrap();
    assert_eq!(layout.shared.len(), 1);
    let shared = &layout.shared[0];
    assert_eq!(shared.parts, [0, 1]);
    close(shared.from.x, 10.1);
    close(shared.from.y, 0.0);
    close(shared.to.x, 10.1);
    close(shared.to.y, 20.0);
    close(outer_line_len(&layout.parts[0].outer), 40.0);
    close(outer_line_len(&layout.parts[1].outer), 40.0);
    let total = 2.0 * (2.0 * 10.0 + 2.0 * 20.0);
    let individual = outer_line_len(&layout.parts[0].outer) + outer_line_len(&layout.parts[1].outer);
    close(individual + 2.0 * shared_len(&layout.shared), total);
}

#[test]
fn common_cuts_kerf_on_slanted_edge() {
    let slanted = |id: &str| {
        raw_blank(
            id,
            vec![
                FlatPiece::Line(Vec2::new(0.0, 0.0), Vec2::new(6.0, 8.0)),
                FlatPiece::Line(Vec2::new(6.0, 8.0), Vec2::new(-2.0, 14.0)),
                FlatPiece::Line(Vec2::new(-2.0, 14.0), Vec2::new(-8.0, 6.0)),
                FlatPiece::Line(Vec2::new(-8.0, 6.0), Vec2::new(0.0, 0.0)),
            ],
        )
    };
    let blanks = [slanted("a"), slanted("b")];
    // The right normal of the edge (-8, 6) is (0.6, 0.8); shifting the second square by its
    // width vector (6, 8) plus kerf 1.25 along the normal gives (6.75, 9.0).
    let kerf = 1.25;
    let p = placed(&blanks, &[pose(0.0, 0.0), pose(6.75, 9.0)]);
    let layout = common_cuts(&p, kerf).unwrap();
    assert_eq!(layout.shared.len(), 1, "{:?}", layout.shared);
    let shared = &layout.shared[0];
    assert_eq!(shared.parts, [0, 1]);
    let p0 = Vec2::new(6.0, 8.0);
    let p1 = Vec2::new(-2.0, 14.0);
    let (dx, dy) = (p1.x - p0.x, p1.y - p0.y);
    let len = libm::hypot(dx, dy);
    let distance = |q: Vec2| (dx * (q.y - p0.y) - dy * (q.x - p0.x)).abs() / len;
    close(distance(shared.from), kerf / 2.0);
    close(distance(shared.to), kerf / 2.0);
    // The cut line runs along the slanted edge direction: (-8, 6).
    close((shared.to.x - shared.from.x) * 6.0 + (shared.to.y - shared.from.y) * 8.0, 0.0);
}

#[test]
fn bridges_split_a_shared_line_evenly() {
    let blanks = [dummy_blank("a", Vec::new()), dummy_blank("b", Vec::new())];
    let p = placed(&blanks, &[Pose::identity(), Pose::identity()]);
    let layout = line_layout(100.0, 2);
    let profile = BridgesProfile {
        width: 2.0,
        spacing: 30.0,
        count: None,
        corner_clearance: 0.0,
        bend_clearance: 0.0,
        outer_contour: false,
        max_outer_part_size: None,
    };
    let out = apply_bridges(&layout, &p, &profile).unwrap();
    assert_eq!(out.bridges.len(), 4);
    let expected = [13.25, 37.75, 62.25, 86.75];
    for (bridge, expected) in out.bridges.iter().zip(expected) {
        assert_eq!(bridge.parts, vec![0, 1]);
        let center = 0.5 * (bridge.from.x + bridge.to.x);
        close(center, expected);
        close(bridge.to.x - bridge.from.x, 2.0);
    }
    let cuts_len: f64 = out.shared.iter().map(|s| s.to.x - s.from.x).sum();
    let bridges_length: f64 = out.bridges.iter().map(|b| b.to.x - b.from.x).sum();
    close(cuts_len, 92.0);
    close(bridges_length, 8.0);
    close(cuts_len + bridges_length, 100.0);
    assert_eq!(out.shared.len(), 5);
    for pair in out.bridges.windows(2) {
        assert!(pair[1].from.x - pair[0].from.x > 2.0);
    }
    for b in &out.bridges {
        for s in &out.shared {
            assert!(s.to.x <= b.from.x || s.from.x >= b.to.x);
        }
    }
}

#[test]
fn bridges_respect_corner_and_bend_clearances() {
    let bend = BendGuide { curve: FlatPiece::Line(Vec2::new(50.0, -10.0), Vec2::new(50.0, 10.0)), direction: BendDirection::Up };
    let blanks = [dummy_blank("a", vec![bend]), dummy_blank("b", Vec::new())];
    let p = placed(&blanks, &[Pose::identity(), Pose::identity()]);
    let layout = line_layout(100.0, 2);
    let profile = BridgesProfile {
        width: 2.0,
        spacing: 30.0,
        count: None,
        corner_clearance: 10.0,
        bend_clearance: 5.0,
        outer_contour: false,
        max_outer_part_size: None,
    };
    let out = apply_bridges(&layout, &p, &profile).unwrap();
    assert!(!out.bridges.is_empty());
    for bridge in &out.bridges {
        let (lo, hi) = (bridge.from.x.min(bridge.to.x), bridge.from.x.max(bridge.to.x));
        assert!(lo >= 10.0 - 1e-9 && hi <= 90.0 + 1e-9);
        assert!(hi <= 45.0 + 1e-9 || lo >= 55.0 - 1e-9);
    }
    let cuts_len: f64 = out.shared.iter().map(|s| s.to.x - s.from.x).sum();
    let bridges_length: f64 = out.bridges.iter().map(|b| b.to.x - b.from.x).sum();
    close(cuts_len + bridges_length, 100.0);
}

#[test]
fn bridges_use_arc_bend_intersection_within_sweep() {
    let bend = BendGuide {
        curve: FlatPiece::Arc { center: Vec2::new(50.0, 10.0), radius: 10.0, start: -std::f64::consts::FRAC_PI_2, end: std::f64::consts::FRAC_PI_2 },
        direction: BendDirection::Up,
    };
    let blanks = [dummy_blank("a", vec![bend]), dummy_blank("b", Vec::new())];
    let p = placed(&blanks, &[Pose::identity(), Pose::identity()]);
    let layout = CutLayout {
        shared: vec![SharedCut { from: Vec2::new(0.0, 10.0), to: Vec2::new(100.0, 10.0), parts: [0, 1] }],
        parts: vec![PartCuts::default(); 2],
        bridges: Vec::new(),
    };
    let profile = BridgesProfile {
        width: 2.0,
        spacing: 10.0,
        count: None,
        corner_clearance: 0.0,
        bend_clearance: 5.0,
        outer_contour: false,
        max_outer_part_size: None,
    };
    let out = apply_bridges(&layout, &p, &profile).unwrap();
    let centers: Vec<f64> = out.bridges.iter().map(|b| 0.5 * (b.from.x + b.to.x)).collect();
    assert!(centers.iter().any(|&c| c > 40.0 && c < 45.0), "{centers:?}");
    for bridge in &out.bridges {
        let (lo, hi) = (bridge.from.x.min(bridge.to.x), bridge.from.x.max(bridge.to.x));
        assert!(hi <= 55.0 + 1e-9 || lo >= 65.0 - 1e-9, "{bridge:?}");
    }
}

#[test]
fn bridges_reject_bend_spline() {
    let bend = BendGuide {
        curve: FlatPiece::Spline {
            degree: 2,
            control_points: vec![Vec2::new(50.0, -10.0), Vec2::new(50.0, 0.0), Vec2::new(50.0, 10.0)],
            knots: vec![0.0, 0.0, 1.0, 1.0],
        },
        direction: BendDirection::Up,
    };
    let blanks = [dummy_blank("a", vec![bend]), dummy_blank("b", Vec::new())];
    let p = placed(&blanks, &[Pose::identity(), Pose::identity()]);
    let layout = line_layout(100.0, 2);
    let profile = BridgesProfile {
        width: 2.0,
        spacing: 30.0,
        count: None,
        corner_clearance: 0.0,
        bend_clearance: 0.0,
        outer_contour: false,
        max_outer_part_size: None,
    };
    let err = apply_bridges(&layout, &p, &profile).unwrap_err();
    assert!(err.contains("bend guide spline is not supported for bridges"), "{err}");
}

#[test]
fn bridges_count_exact_and_limits() {
    let blanks = [dummy_blank("a", Vec::new()), dummy_blank("b", Vec::new())];
    let p = placed(&blanks, &[Pose::identity(), Pose::identity()]);
    let layout = line_layout(100.0, 2);
    let profile = BridgesProfile {
        width: 2.0,
        spacing: 0.0,
        count: Some(3),
        corner_clearance: 0.0,
        bend_clearance: 0.0,
        outer_contour: false,
        max_outer_part_size: None,
    };
    let out = apply_bridges(&layout, &p, &profile).unwrap();
    assert_eq!(out.bridges.len(), 3);
    let centers: Vec<f64> = out.bridges.iter().map(|b| 0.5 * (b.from.x + b.to.x)).collect();
    close(centers[0], 1.0 + 98.0 / 6.0);
    close(centers[1], 50.0);
    close(centers[2], 1.0 + 98.0 * 5.0 / 6.0);
    let cuts_len: f64 = out.shared.iter().map(|s| s.to.x - s.from.x).sum();
    let bridges_length: f64 = out.bridges.iter().map(|b| b.to.x - b.from.x).sum();
    close(cuts_len, 94.0);
    close(cuts_len + bridges_length, 100.0);
    assert_eq!(out.shared.len(), 4);

    let empty_count = BridgesProfile { count: Some(0), ..profile.clone() };
    assert!(apply_bridges(&layout, &p, &empty_count).unwrap_err().contains("bridges.count"));

    let short = line_layout(10.0, 2);
    let too_many = BridgesProfile { count: Some(5), ..profile };
    let fitted = apply_bridges(&short, &p, &too_many).unwrap();
    assert!(fitted.bridges.len() < 5, "expected graceful reduction when 5 bridges do not fit");
    assert!(!fitted.bridges.is_empty());
}

#[test]
fn bridges_outer_contour_breaks_only_straight_outer_lines() {
    let blank = dummy_blank("p", Vec::new());
    let blanks = [blank];
    let p = placed(&blanks, &[Pose::identity()]);
    let line = FlatPiece::Line(Vec2::new(0.0, 0.0), Vec2::new(100.0, 0.0));
    let arc = FlatPiece::Arc { center: Vec2::new(50.0, 10.0), radius: 5.0, start: 0.0, end: std::f64::consts::FRAC_PI_2 };
    let circle = FlatPiece::Circle { center: Vec2::new(20.0, 20.0), radius: 3.0 };
    let inner = FlatPiece::Line(Vec2::new(0.0, 5.0), Vec2::new(10.0, 5.0));
    let layout = CutLayout {
        shared: Vec::new(),
        parts: vec![PartCuts { outer: vec![line, arc.clone(), circle.clone()], inner: vec![inner.clone()] }],
        bridges: Vec::new(),
    };
    let profile = BridgesProfile {
        width: 2.0,
        spacing: 1000.0,
        count: None,
        corner_clearance: 0.0,
        bend_clearance: 0.0,
        outer_contour: true,
        max_outer_part_size: None,
    };
    let out = apply_bridges(&layout, &p, &profile).unwrap();
    assert_eq!(out.bridges.len(), 1);
    assert_eq!(out.bridges[0].parts, vec![0]);
    close(out.bridges[0].from.x, 49.0);
    close(out.bridges[0].to.x, 51.0);
    assert_eq!(out.parts[0].outer.len(), 4);
    assert_eq!(out.parts[0].outer[0], FlatPiece::Line(Vec2::new(0.0, 0.0), Vec2::new(49.0, 0.0)));
    assert_eq!(out.parts[0].outer[1], FlatPiece::Line(Vec2::new(51.0, 0.0), Vec2::new(100.0, 0.0)));
    assert_eq!(out.parts[0].outer[2], arc);
    assert_eq!(out.parts[0].outer[3], circle);
    assert_eq!(out.parts[0].inner, vec![inner]);

    let no_outer = BridgesProfile { outer_contour: false, ..profile };
    let out = apply_bridges(&layout, &p, &no_outer).unwrap();
    assert_eq!(out.parts, layout.parts);
    assert!(out.bridges.is_empty());
}

#[test]
fn bridges_with_zero_width_return_layout_unchanged() {
    let blanks = [dummy_blank("a", Vec::new()), dummy_blank("b", Vec::new())];
    let p = placed(&blanks, &[Pose::identity(), Pose::identity()]);
    let layout = line_layout(100.0, 2);
    let out = apply_bridges(&layout, &p, &BridgesProfile::default()).unwrap();
    assert_eq!(out, layout);
}

fn shared_overlap(a: &SharedCut, b: &SharedCut) -> bool {
    use mcadr_math::{Sign, orient2d};
    let zero = |p: Vec2| orient2d(a.from, a.to, p) == Sign::Zero;
    if !(zero(b.from) && zero(b.to)) {
        return false;
    }
    let axis_x = a.from.x != a.to.x;
    let a0 = if axis_x { a.from.x } else { a.from.y };
    let a1 = if axis_x { a.to.x } else { a.to.y };
    let b0 = if axis_x { b.from.x } else { b.from.y };
    let b1 = if axis_x { b.to.x } else { b.to.y };
    let (a_lo, a_hi) = (a0.min(a1), a0.max(a1));
    let (b_lo, b_hi) = (b0.min(b1), b0.max(b1));
    let (lo, hi) = (a_lo.max(b_lo), a_hi.min(b_hi));
    hi > lo
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn property_grid_common_cuts(
        cols in 1usize..=4,
        rows in 1usize..=4,
        w in 5u32..=30,
        h in 5u32..=30,
        kerf in prop_oneof![Just(0.0), Just(0.25), Just(0.5), Just(1.0)],
        margin in 0u32..=10,
    ) {
        let (w, h, margin) = (w as f64, h as f64, margin as f64);
        let sheet_w = 2.0 * margin + cols as f64 * w + (cols.saturating_sub(1)) as f64 * kerf;
        let sheet_h = 2.0 * margin + rows as f64 * h + (rows.saturating_sub(1)) as f64 * kerf;
        let mut blanks = Vec::new();
        let mut poses = Vec::new();
        for r in 0..rows {
            for c in 0..cols {
                blanks.push(rect_blank(&format!("p{r}_{c}"), w, h));
                poses.push(pose(margin + c as f64 * (w + kerf), margin + r as f64 * (h + kerf)));
            }
        }
        let p = placed(&blanks, &poses);
        let layout = common_cuts(&p, kerf).unwrap();
        let expected_count = rows * cols.saturating_sub(1) + cols * rows.saturating_sub(1);
        prop_assert_eq!(layout.shared.len(), expected_count);
        let expected_len = rows as f64 * cols.saturating_sub(1) as f64 * h
            + cols as f64 * rows.saturating_sub(1) as f64 * w;
        prop_assert!((shared_len(&layout.shared) - expected_len).abs() <= 1e-9 * expected_len.max(1.0));
        let total = cols as f64 * rows as f64 * 2.0 * (w + h);
        let individual: f64 = layout.parts.iter().map(|part| outer_line_len(&part.outer)).sum();
        let shared = shared_len(&layout.shared);
        prop_assert!((individual + 2.0 * shared - total).abs() <= 1e-9 * total.max(1.0));
        for i in 0..layout.shared.len() {
            for j in i + 1..layout.shared.len() {
                prop_assert!(!shared_overlap(&layout.shared[i], &layout.shared[j]));
            }
        }
        for placed in &p {
            let [lo, hi] = placed.bounds().unwrap();
            prop_assert!(lo.x >= margin - 1e-9 && lo.y >= margin - 1e-9, "{lo:?}");
            prop_assert!(hi.x <= sheet_w - margin + 1e-9 && hi.y <= sheet_h - margin + 1e-9, "{hi:?}");
        }
        for i in 0..poses.len() {
            for j in i + 1..poses.len() {
                let (xi, yi) = (poses[i].offset.x, poses[i].offset.y);
                let (xj, yj) = (poses[j].offset.x, poses[j].offset.y);
                let gap_x = (xj - (xi + w)).max(xi - (xj + w));
                let gap_y = (yj - (yi + h)).max(yi - (yj + h));
                prop_assert!(!(gap_x < 0.0 && gap_y < 0.0));
                prop_assert!(gap_x.max(gap_y) >= kerf - 1e-9);
            }
        }
    }

    #[test]
    fn property_partial_overlap_along_edge(
        h in 10u32..=60,
        fraction in 0u32..=100,
        offset_fraction in 0u32..=100,
    ) {
        let h = h as f64;
        let h2 = (1 + fraction * (h as u32 - 1) / 101) as f64;
        let offset = ((h - h2) as u32 * offset_fraction / 100) as f64;
        let w = 10.0;
        let blanks = [rect_blank("a", w, h), rect_blank("b", w, h2)];
        let p = placed(&blanks, &[pose(0.0, 0.0), pose(w, offset)]);
        let layout = common_cuts(&p, 0.0).unwrap();
        prop_assert_eq!(layout.shared.len(), 1);
        let shared = &layout.shared[0];
        prop_assert!((shared.from.x - w).abs() < 1e-9 && (shared.to.x - w).abs() < 1e-9);
        prop_assert!((shared.from.y - offset).abs() < 1e-9);
        prop_assert!((shared.to.y - (offset + h2)).abs() < 1e-9);
        let total = 2.0 * (w + h) + 2.0 * (w + h2);
        let individual = outer_line_len(&layout.parts[0].outer) + outer_line_len(&layout.parts[1].outer);
        let shared_length = shared_len(&layout.shared);
        prop_assert!((shared_length - h2).abs() < 1e-9);
        prop_assert!((individual + 2.0 * shared_length - total).abs() < 1e-9);
        let left_vertical: f64 = layout.parts[0].outer.iter().map(|piece| match piece {
            FlatPiece::Line(a, b) if a.x == w && b.x == w => libm::hypot(b.x - a.x, b.y - a.y),
            _ => 0.0,
        }).sum();
        prop_assert!((left_vertical - (h - h2)).abs() < 1e-9);
    }

    #[test]
    fn property_random_bridges_on_shared_line(
        len_int in 80u32..=200,
        width_q in 2u32..=20,
        spacing_extra in 1u32..=40,
        corner_q in 0u32..=20,
        bend_q in 0u32..=12,
        bend_pos in 1u32..=99,
    ) {
        let len = len_int as f64;
        let width = width_q as f64 / 4.0;
        let corner = corner_q as f64 / 4.0;
        let bend_clearance = bend_q as f64 / 4.0;
        let spacing = 2.0 * width + 2.0 + spacing_extra as f64;
        let bend_x = len * bend_pos as f64 / 100.0;
        let bend = BendGuide {
            curve: FlatPiece::Line(Vec2::new(bend_x, -5.0), Vec2::new(bend_x, 5.0)),
            direction: BendDirection::Up,
        };
        let blanks = [dummy_blank("a", vec![bend]), dummy_blank("b", Vec::new())];
        let p = placed(&blanks, &[Pose::identity(), Pose::identity()]);
        let layout = line_layout(len, 2);
        let profile = BridgesProfile {
            width,
            spacing,
            count: None,
            corner_clearance: corner,
            bend_clearance,
            outer_contour: false,
            max_outer_part_size: None,
        };
        let out = apply_bridges(&layout, &p, &profile).unwrap();
        prop_assert!(!out.bridges.is_empty());
        let mut all: Vec<(f64, f64, bool)> = Vec::new();
        for s in &out.shared {
            prop_assert!(s.from.y.abs() < 1e-9 && s.to.y.abs() < 1e-9);
            all.push((s.from.x, s.to.x, false));
        }
        for b in &out.bridges {
            prop_assert!(b.from.y.abs() < 1e-9 && b.to.y.abs() < 1e-9);
            prop_assert!((b.to.x - b.from.x - width).abs() < 1e-9);
            all.push((b.from.x, b.to.x, true));
        }
        all.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
        let mut cursor = 0.0;
        let mut cuts_total = 0.0;
        let mut bridges_total = 0.0;
        for (lo, hi, is_bridge) in all {
            prop_assert!((lo - cursor).abs() <= 1e-8);
            prop_assert!(hi > lo);
            if is_bridge {
                bridges_total += hi - lo;
                let center = 0.5 * (lo + hi);
                prop_assert!(center >= corner + width / 2.0 - 1e-8);
                prop_assert!(center <= len - corner - width / 2.0 + 1e-8);
                prop_assert!(hi <= bend_x - bend_clearance + 1e-8 || lo >= bend_x + bend_clearance - 1e-8);
            } else {
                cuts_total += hi - lo;
            }
            cursor = hi;
        }
        prop_assert!((cursor - len).abs() <= 1e-8);
        prop_assert!((cuts_total + bridges_total - len).abs() <= 1e-8);
    }
}

#[test]
fn pose_remainder_is_shared_by_angles_differing_by_quarters() {
    let vector = Vec2::new(1.7, -0.4);
    let at = |angle_deg| Pose { offset: Vec2::new(0.0, 0.0), angle_deg, mirror: false }.apply_point(vector);
    let v30 = at(30.0);
    let v120 = at(120.0);
    assert_eq!(v120, Vec2::new(-v30.y, v30.x));
    assert_eq!(at(30.0 + 360.0), v30);
    let vm60 = at(-60.0);
    assert_eq!(vm60, Vec2::new(v30.y, -v30.x));
    let origin = Vec2::new(0.0, 0.0);
    assert_eq!(mcadr_math::orient2d(origin, v30, v120), mcadr_math::Sign::Positive);
    let v210 = Vec2::new(-v120.y, v120.x);
    assert!(mcadr_math::parallel2d(origin, v30, origin, v210));
}

#[test]
fn common_cuts_finds_shared_cut_of_30_and_120_degree_rectangles() {
    let blanks = [rect_blank("a", 10.0, 10.0), rect_blank("b", 10.0, 10.0)];
    let pose_a = Pose { offset: Vec2::new(0.0, 0.0), angle_deg: 30.0, mirror: false };
    let rot_b = Pose { offset: Vec2::new(0.0, 0.0), angle_deg: 120.0, mirror: false };
    let a1 = pose_a.apply_point(Vec2::new(10.0, 10.0));
    let b_top = rot_b.apply_point(Vec2::new(10.0, 10.0));
    let normal = pose_a.apply_point(Vec2::new(1.0, 0.0));
    let p0 = pose_a.apply_point(Vec2::new(10.0, 0.0));
    let p1 = pose_a.apply_point(Vec2::new(10.0, 10.0));
    let (dx, dy) = (p1.x - p0.x, p1.y - p0.y);
    let len = libm::hypot(dx, dy);
    let distance = |q: Vec2| (dx * (q.y - p0.y) - dy * (q.x - p0.x)).abs() / len;
    for kerf in [0.0, 0.25] {
        let touch = Vec2::new(a1.x - b_top.x, a1.y - b_top.y);
        let pose_b = Pose { offset: Vec2::new(touch.x + normal.x * kerf, touch.y + normal.y * kerf), angle_deg: 120.0, mirror: false };
        let p = placed(&blanks, &[pose_a, pose_b]);
        let layout = common_cuts(&p, kerf).unwrap();
        assert_eq!(layout.shared.len(), 1, "kerf {kerf}: {:?}", layout.shared);
        let shared = &layout.shared[0];
        assert_eq!(shared.parts, [0, 1]);
        assert!(shared_len(&layout.shared) > 8.0, "{:?}", layout.shared);
        close(distance(shared.from), kerf / 2.0);
        close(distance(shared.to), kerf / 2.0);
    }
}

#[test]
fn empty_outer_is_an_error() {
    let blank = raw_blank("empty", Vec::new());
    let pose = Pose::identity();
    let err = outline_loop(&blank, &pose).unwrap_err();
    assert!(err.contains("part `empty`: outer outline is empty"), "{err}");
    let blanks = [blank];
    let p = placed(&blanks, &[pose]);
    assert!(p[0].bounds().is_err());
    assert!(straight_edges(&p).unwrap_err().contains("outer outline is empty"));
    assert!(common_cuts(&p, 0.0).unwrap_err().contains("outer outline is empty"));
}

#[test]
fn bridges_with_zero_width_still_validate_profile() {
    let blanks = [dummy_blank("a", Vec::new()), dummy_blank("b", Vec::new())];
    let p = placed(&blanks, &[Pose::identity(), Pose::identity()]);
    let layout = line_layout(100.0, 2);
    for (profile, needle) in [
        (BridgesProfile { width: 0.0, spacing: -1.0, ..BridgesProfile::default() }, "bridges.spacing"),
        (BridgesProfile { width: 0.0, spacing: f64::NAN, ..BridgesProfile::default() }, "bridges.spacing"),
        (BridgesProfile { width: 0.0, count: Some(0), ..BridgesProfile::default() }, "bridges.count"),
    ] {
        let err = apply_bridges(&layout, &p, &profile).unwrap_err();
        assert!(err.contains(needle), "{err}");
    }
}

#[test]
fn common_cuts_45_degree_rectangles_keep_remainders_on_each_edge() {
    let (w, h, kerf) = (10.0, 20.0, 0.3);
    let blanks = [rect_blank("a", w, h), rect_blank("b", w, h)];
    let pose_a = Pose { offset: Vec2::new(0.0, 0.0), angle_deg: 45.0, mirror: false };
    let offset_b = pose_a.apply_point(Vec2::new(w + kerf, 0.0));
    let pose_b = Pose { offset: offset_b, angle_deg: 45.0, mirror: false };
    let p = placed(&blanks, &[pose_a, pose_b]);
    let layout = common_cuts(&p, kerf).unwrap();
    assert_eq!(layout.shared.len(), 1, "{:?}", layout.shared);
    let shared = &layout.shared[0];
    assert_eq!(shared.parts, [0, 1]);
    let shared_length = shared_len(&layout.shared);
    assert!(shared_length > 0.0);
    let perimeter = 2.0 * (w + h);
    let total = 2.0 * perimeter;
    let individual = outer_line_len(&layout.parts[0].outer) + outer_line_len(&layout.parts[1].outer);
    close(individual + 2.0 * shared_length, total);
    close(outer_line_len(&layout.parts[0].outer), perimeter - shared_length);
    close(outer_line_len(&layout.parts[1].outer), perimeter - shared_length);
}

fn line(a: (f64, f64), b: (f64, f64)) -> FlatPiece {
    FlatPiece::Line(Vec2::new(a.0, a.1), Vec2::new(b.0, b.1))
}

fn bend_line(a: (f64, f64), b: (f64, f64)) -> BendGuide {
    BendGuide { curve: line(a, b), direction: BendDirection::Up }
}

fn channel_blank() -> PartBlank {
    PartBlank {
        id: "швеллер".into(),
        material: "Сталь 08пс".into(),
        thickness: 2.0,
        outer: rect_outer(300.0, 120.0),
        inner: Vec::new(),
        bends: vec![bend_line((0.0, 40.0), (300.0, 40.0)), bend_line((0.0, 80.0), (300.0, 80.0))],
    }
}

fn channel_profile() -> NestProfile {
    let mut p = minimal();
    p.sheet = SheetProfile { width: 6500.0, height: 1250.0, margin: 10.0 };
    p.kerf = 0.2;
    p.bridges = BridgesProfile {
        width: 2.0,
        spacing: 20.0,
        count: None,
        corner_clearance: 5.0,
        bend_clearance: 3.0,
        outer_contour: false,
        max_outer_part_size: None,
    };
    p.cassette = CassetteProfile { enabled: true, max_count: Some(20), max_bend_length: Some(6005.0), break_panel: None, break_all_panels: false };
    p
}

#[test]
fn stitch_edges_finds_the_rectangular_channel() {
    let blank = channel_blank();
    let s = stitch_edges(&blank).unwrap();
    assert_eq!(s.bend_axis, Vec2::new(1.0, 0.0));
    assert_eq!(s.across, Vec2::new(0.0, 1.0));
    assert_eq!(s.along, [0.0, 300.0]);
    assert_eq!(s.span, [0.0, 120.0]);
    assert_eq!(s.bends, vec![40.0, 80.0]);
    assert_eq!(s.leading, vec![line((0.0, 120.0), (0.0, 0.0))]);
    assert_eq!(s.trailing, vec![line((300.0, 0.0), (300.0, 120.0))]);
}

#[test]
fn stitch_edges_rejects_bad_bends_and_ends() {
    let mut no_bends = channel_blank();
    no_bends.bends.clear();
    assert!(stitch_edges(&no_bends).unwrap_err().contains("no bend guides"));

    let mut curved = channel_blank();
    curved.bends[0].curve = FlatPiece::Arc { center: Vec2::new(150.0, 40.0), radius: 40.0, start: 0.0, end: std::f64::consts::PI };
    assert!(stitch_edges(&curved).unwrap_err().contains("bend guides must be straight for a cassette"));

    let mut nonparallel = channel_blank();
    nonparallel.bends[1] = bend_line((0.0, 80.0), (300.0, 81.0));
    assert!(stitch_edges(&nonparallel).unwrap_err().contains("not parallel"));

    let mut short_bend = channel_blank();
    short_bend.bends[0] = bend_line((0.0, 40.0), (250.0, 40.0));
    assert!(stitch_edges(&short_bend).unwrap_err().contains("does not span the stitching width"));

    let mut slanted = channel_blank();
    slanted.outer =
        vec![line((0.0, 0.0), (300.0, 0.0)), line((300.0, 0.0), (300.0, 100.0)), line((300.0, 100.0), (0.0, 120.0)), line((0.0, 120.0), (0.0, 0.0))];
    assert!(stitch_edges(&slanted).is_err());

    let mut rounded = channel_blank();
    rounded.outer = vec![
        line((0.0, 0.0), (200.0, 0.0)),
        FlatPiece::Arc { center: Vec2::new(200.0, 60.0), radius: 60.0, start: -std::f64::consts::FRAC_PI_2, end: std::f64::consts::FRAC_PI_2 },
        line((200.0, 120.0), (0.0, 120.0)),
        line((0.0, 120.0), (0.0, 0.0)),
    ];
    assert!(stitch_edges(&rounded).is_err());
}

#[test]
fn build_cassettes_rejects_invalid_profiles_and_counts() {
    let blank = channel_blank();
    let profile = channel_profile();

    let mut disabled = profile.clone();
    disabled.cassette.enabled = false;
    assert!(build_cassettes(&blank, 20, &disabled).unwrap_err().contains("disabled"));

    assert!(build_cassettes(&blank, 0, &profile).is_err());

    let mut no_bridges = profile.clone();
    no_bridges.bridges.width = 0.0;
    no_bridges.bridges.spacing = 20.0;
    assert!(build_cassettes(&blank, 20, &no_bridges).unwrap_err().contains("bridges.width"));

    let mut bad_panel = profile.clone();
    bad_panel.cassette.break_panel = Some(3);
    assert!(build_cassettes(&blank, 20, &bad_panel).unwrap_err().contains("cassette.break_panel"));

    let mut one_bend = channel_blank();
    one_bend.bends.truncate(1);
    let mut all_panels = profile.clone();
    all_panels.cassette.break_panel = None;
    all_panels.cassette.break_all_panels = true;
    assert!(build_cassettes(&one_bend, 2, &all_panels).unwrap_err().contains("no panels between bend lines"));
}

#[test]
fn cassette_bridges_respect_panel_choice_and_clearances() {
    let blank = channel_blank();
    let base = channel_profile();

    let mut left = base.clone();
    left.cassette.break_panel = Some(0);
    let cassettes = build_cassettes(&blank, 2, &left).unwrap();
    assert_eq!(cassettes.len(), 1);
    assert!(!cassettes[0].bridges.is_empty());
    for b in &cassettes[0].bridges {
        let (lo, hi) = (b.from.y.min(b.to.y), b.from.y.max(b.to.y));
        assert!(lo >= 5.0 - 1e-9, "{b:?}");
        assert!(hi <= 40.0 - 3.0 + 1e-9, "{b:?}");
    }

    let mut right = base.clone();
    right.cassette.break_panel = Some(2);
    let cassettes = build_cassettes(&blank, 2, &right).unwrap();
    assert!(!cassettes[0].bridges.is_empty());
    for b in &cassettes[0].bridges {
        let (lo, hi) = (b.from.y.min(b.to.y), b.from.y.max(b.to.y));
        assert!(lo >= 80.0 + 3.0 - 1e-9, "{b:?}");
        assert!(hi <= 120.0 - 5.0 + 1e-9, "{b:?}");
    }

    let cassettes = build_cassettes(&blank, 2, &base).unwrap();
    assert!(!cassettes[0].bridges.is_empty());
    for b in &cassettes[0].bridges {
        assert!(b.from.y > 40.0 && b.from.y < 80.0 && b.to.y > 40.0 && b.to.y < 80.0, "{b:?}");
    }

    let mut three = channel_blank();
    three.bends = vec![bend_line((0.0, 30.0), (300.0, 30.0)), bend_line((0.0, 60.0), (300.0, 60.0)), bend_line((0.0, 90.0), (300.0, 90.0))];
    let mut all = base.clone();
    all.cassette.break_all_panels = true;
    all.cassette.break_panel = None;
    all.bridges.spacing = 100.0;
    let cassettes = build_cassettes(&three, 2, &all).unwrap();
    let bridges = &cassettes[0].bridges;
    assert_eq!(bridges.len(), 2);
    assert!(bridges.iter().any(|b| b.from.y > 30.0 && b.from.y < 60.0), "{bridges:?}");
    assert!(bridges.iter().any(|b| b.from.y > 60.0 && b.from.y < 90.0), "{bridges:?}");
    assert!(bridges.iter().all(|b| b.from.y > 30.0 && b.from.y < 90.0), "{bridges:?}");
}

#[test]
fn cassette_of_twenty_channels_aligns_bends_and_saves_cuts() {
    use mcadr_math::{Sign, orient2d};

    let blank = channel_blank();
    let profile = channel_profile();
    let cassettes = build_cassettes(&blank, 20, &profile).unwrap();
    assert_eq!(cassettes.len(), 1);
    let cassette = &cassettes[0];
    assert_eq!(cassette.poses.len(), 20);
    let pitch = 300.2;
    for (k, pose) in cassette.poses.iter().enumerate() {
        close(pose.offset.x, k as f64 * pitch);
        close(pose.offset.y, 0.0);
        assert_eq!((pose.angle_deg, pose.mirror), (0.0, false));
    }

    assert_eq!(cassette.bridges.len(), 38);
    for k in 0..19usize {
        let seam = 0.5 * ((300.0 + k as f64 * pitch) + (k as f64 + 1.0) * pitch);
        let on_seam: Vec<&Bridge> = cassette.bridges.iter().filter(|b| b.parts == vec![k, k + 1]).collect();
        assert_eq!(on_seam.len(), 2, "seam {k}");
        for b in on_seam {
            assert_eq!(b.from.x, b.to.x);
            close(b.from.x, seam);
            assert!(b.from.y > 40.0 && b.from.y < 80.0 && b.to.y > 40.0 && b.to.y < 80.0, "{b:?}");
            close((b.to.y - b.from.y).abs(), 2.0);
        }
    }

    let placed: Vec<PlacedBlank> = cassette.poses.iter().map(|&pose| PlacedBlank { blank: &blank, pose }).collect();
    let guide_sets: Vec<Vec<(Vec2, Vec2)>> = placed
        .iter()
        .map(|p| {
            p.bends()
                .into_iter()
                .map(|g| match g.curve {
                    FlatPiece::Line(a, b) => (a, b),
                    other => panic!("bend guide must be a line: {other:?}"),
                })
                .collect()
        })
        .collect();
    for index in 0..2 {
        let (base_a, base_b) = guide_sets[0][index];
        let mut intervals = Vec::with_capacity(20);
        for set in &guide_sets {
            let (a, b) = set[index];
            assert_eq!(orient2d(base_a, base_b, a), Sign::Zero);
            assert_eq!(orient2d(base_a, base_b, b), Sign::Zero);
            intervals.push((a.x.min(b.x), a.x.max(b.x)));
        }
        intervals.sort_by(|a, b| a.0.total_cmp(&b.0));
        close(intervals[0].0, 0.0);
        close(intervals[0].1, 300.0);
        for pair in intervals.windows(2) {
            close(pair[1].0 - pair[0].1, 0.2);
        }
    }

    let layout = common_cuts(&placed, 0.2).unwrap();
    assert_eq!(layout.shared.len(), 19);
    for cut in &layout.shared {
        close(libm::hypot(cut.to.x - cut.from.x, cut.to.y - cut.from.y), 120.0);
    }
    let individual: f64 = layout.parts.iter().map(|p| outer_line_len(&p.outer)).sum();
    let shared = shared_len(&layout.shared);
    close(individual + shared, 20.0 * 840.0 - 19.0 * 120.0);
    let bridge_len: f64 = cassette.bridges.iter().map(|b| libm::hypot(b.to.x - b.from.x, b.to.y - b.from.y)).sum();
    close(bridge_len, 76.0);
    let cut_with_breaks = individual + shared - bridge_len;
    close(cut_with_breaks, 14444.0);
    assert!(cut_with_breaks < 20.0 * 840.0);
}

#[test]
fn cassettes_split_by_count_bend_length_sheet_and_are_singletons() {
    let blank = channel_blank();
    let base = channel_profile();

    let mut by_count = base.clone();
    by_count.cassette.max_count = Some(6);
    let built = build_cassettes(&blank, 20, &by_count).unwrap();
    let sizes: Vec<usize> = built.iter().map(|c| c.poses.len()).collect();
    assert_eq!(sizes, vec![6, 6, 6, 2]);
    for cassette in &built {
        assert_eq!(cassette.poses[0], Pose::identity());
        for (k, pose) in cassette.poses.iter().enumerate() {
            close(pose.offset.x, k as f64 * 300.2);
        }
    }

    let mut by_bend = base.clone();
    by_bend.cassette.max_bend_length = Some(901.0);
    let sizes: Vec<usize> = build_cassettes(&blank, 20, &by_bend).unwrap().iter().map(|c| c.poses.len()).collect();
    assert_eq!(sizes, vec![3, 3, 3, 3, 3, 3, 2]);

    let mut small_sheet = base.clone();
    small_sheet.sheet = SheetProfile { width: 640.0, height: 200.0, margin: 10.0 };
    let cassettes = build_cassettes(&blank, 20, &small_sheet).unwrap();
    assert_eq!(cassettes.len(), 10);
    for cassette in &cassettes {
        assert_eq!(cassette.poses.len(), 2);
    }

    let one = build_cassettes(&blank, 1, &base).unwrap();
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].poses.len(), 1);
    assert_eq!(one[0].poses[0], Pose::identity());
    assert!(one[0].bridges.is_empty());

    assert_eq!(build_cassettes(&blank, 20, &base).unwrap(), build_cassettes(&blank, 20, &base).unwrap());
}

fn assert_point_close(a: Vec2, b: Vec2) {
    assert!((a.x - b.x).abs() < 1e-9 && (a.y - b.y).abs() < 1e-9, "{a:?} != {b:?}");
}

#[test]
fn pose_compose_matches_sequential_application() {
    let angles = [0.0, 30.0, 45.0, 90.0, 135.0, 180.0, 225.0, 270.0, 315.0];
    let points = [Vec2::new(0.0, 0.0), Vec2::new(1.7, -0.4), Vec2::new(-3.2, 5.1)];
    for outer_angle in angles {
        for inner_angle in angles {
            for outer_mirror in [false, true] {
                for inner_mirror in [false, true] {
                    let outer = Pose { offset: Vec2::new(3.0, -7.5), angle_deg: outer_angle, mirror: outer_mirror };
                    let inner = Pose { offset: Vec2::new(11.0, 5.0), angle_deg: inner_angle, mirror: inner_mirror };
                    let composed = Pose::compose(&outer, &inner);
                    for point in points {
                        assert_point_close(composed.apply_point(point), outer.apply_point(inner.apply_point(point)));
                    }
                }
            }
        }
    }
}

fn placed_bbox(blank: &PartBlank, pose: Pose) -> [Vec2; 2] {
    PlacedBlank { blank, pose }.bounds().unwrap()
}

#[test]
fn nest_rectangles_on_one_sheet_with_common_cuts() {
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 300.0, height: 200.0, margin: 5.0 };
    profile.gap = 5.0;
    profile.kerf = 0.2;
    let parts = vec![rect_blank("plate", 100.0, 50.0)];
    let result = nest(&parts, &[4], &profile).unwrap();
    assert_eq!(result.sheets.len(), 1);
    let sheet = &result.sheets[0];
    assert_eq!(sheet.parts.len(), 4);
    assert!(sheet.bridges.is_empty());
    let mut boxes = Vec::new();
    for placed in &sheet.parts {
        assert_eq!(placed.part, 0);
        let [lo, hi] = placed_bbox(&parts[placed.part], placed.pose);
        assert!(lo.x >= 5.0 - 1e-9 && lo.y >= 5.0 - 1e-9, "{lo:?}");
        assert!(hi.x <= 295.0 + 1e-9 && hi.y <= 195.0 + 1e-9, "{hi:?}");
        boxes.push([lo, hi]);
    }
    for i in 0..boxes.len() {
        for j in i + 1..boxes.len() {
            let dx = (boxes[i][0].x - boxes[j][1].x).max(boxes[j][0].x - boxes[i][1].x);
            let dy = (boxes[i][0].y - boxes[j][1].y).max(boxes[j][0].y - boxes[i][1].y);
            assert!(!(dx < -1e-9 && dy < -1e-9), "parts {i} and {j} overlap");
        }
    }
    let placed: Vec<PlacedBlank> = sheet.parts.iter().map(|placed| PlacedBlank { blank: &parts[placed.part], pose: placed.pose }).collect();
    let layout = common_cuts(&placed, profile.kerf).unwrap();
    assert!(shared_len(&layout.shared) > 0.0);

    assert_eq!(nest(&parts, &[4], &profile).unwrap(), result);
    let single = ThreadPoolBuilder::new().num_threads(1).build().unwrap().install(|| nest(&parts, &[4], &profile)).unwrap();
    let multi = ThreadPoolBuilder::new().num_threads(4).build().unwrap().install(|| nest(&parts, &[4], &profile)).unwrap();
    assert_eq!(single, result);
    assert_eq!(multi, result);
}

#[test]
fn nest_rotates_when_only_quarter_turn_fits() {
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 200.0, height: 500.0, margin: 0.0 };
    profile.gap = 0.0;
    profile.kerf = 0.0;
    let parts = vec![rect_blank("long", 400.0, 100.0)];
    let result = nest(&parts, &[1], &profile).unwrap();
    assert_eq!(result.sheets.len(), 1);
    let pose = result.sheets[0].parts[0].pose;
    assert!(pose.angle_deg == 90.0 || pose.angle_deg == 270.0, "{pose:?}");
    let [lo, hi] = placed_bbox(&parts[0], pose);
    assert!(lo.x >= -1e-9 && lo.y >= -1e-9 && hi.x <= 200.0 + 1e-9 && hi.y <= 500.0 + 1e-9, "{lo:?} {hi:?}");

    let mut fixed = profile.clone();
    fixed.rotation = RotationProfile { mode: RotationMode::Fixed, step_deg: 90.0, mirror: false };
    let err = nest(&parts, &[1], &fixed).unwrap_err();
    assert!(err.contains("does not fit"), "{err}");

    let mut half = profile.clone();
    half.sheet = SheetProfile { width: 500.0, height: 200.0, margin: 0.0 };
    half.rotation = RotationProfile { mode: RotationMode::HalfTurn, step_deg: 90.0, mirror: false };
    let result = nest(&parts, &[1], &half).unwrap();
    assert_eq!(result.sheets.len(), 1);
    assert_eq!(result.sheets[0].parts[0].pose.angle_deg, 0.0);
    let [lo, hi] = placed_bbox(&parts[0], result.sheets[0].parts[0].pose);
    assert!(lo.x >= -1e-9 && lo.y >= -1e-9 && hi.x <= 500.0 + 1e-9 && hi.y <= 200.0 + 1e-9, "{lo:?} {hi:?}");
}

#[test]
fn nest_step_rotation_uses_oblique_orientation() {
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 250.0, height: 250.0, margin: 0.0 };
    profile.gap = 0.0;
    profile.kerf = 0.0;
    profile.rotation = RotationProfile { mode: RotationMode::Step, step_deg: 45.0, mirror: false };
    let parts = vec![rect_blank("bar", 300.0, 10.0)];
    let result = nest(&parts, &[1], &profile).unwrap();
    assert_eq!(result.sheets.len(), 1);
    let pose = result.sheets[0].parts[0].pose;
    assert!([45.0, 135.0, 225.0, 315.0].iter().any(|angle| (pose.angle_deg - angle).abs() < 1e-9), "{pose:?}");
    let [lo, hi] = placed_bbox(&parts[0], pose);
    assert!(lo.x >= -1e-9 && lo.y >= -1e-9 && hi.x <= 250.0 + 1e-9 && hi.y <= 250.0 + 1e-9, "{lo:?} {hi:?}");
    assert_eq!(nest(&parts, &[1], &profile).unwrap(), result);
}

#[test]
fn nest_starts_new_sheets_when_parts_do_not_share_one() {
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 300.0, height: 300.0, margin: 0.0 };
    profile.gap = 0.0;
    profile.kerf = 0.0;
    let parts = vec![rect_blank("square", 200.0, 200.0)];
    let result = nest(&parts, &[3], &profile).unwrap();
    assert_eq!(result.sheets.len(), 3);
    for sheet in &result.sheets {
        assert_eq!(sheet.parts.len(), 1);
        assert_eq!(sheet.parts[0].part, 0);
        assert!(sheet.bridges.is_empty());
    }
}

#[test]
fn nest_kits_multiplies_counts() {
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 300.0, height: 200.0, margin: 5.0 };
    profile.gap = 5.0;
    profile.kerf = 0.0;
    profile.fill = FillMode::Kits { count: 3 };
    let parts = vec![rect_blank("a", 50.0, 50.0), rect_blank("b", 30.0, 20.0)];
    let result = nest(&parts, &[2, 1], &profile).unwrap();
    let mut counts = [0usize; 2];
    for sheet in &result.sheets {
        for placed in &sheet.parts {
            counts[placed.part] += 1;
        }
    }
    assert_eq!(counts, [6, 3]);
}

#[test]
fn nest_packs_cassettes_as_indivisible_blocks() {
    let blank = channel_blank();
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 1300.0, height: 300.0, margin: 10.0 };
    profile.kerf = 0.2;
    profile.gap = 5.0;
    profile.bridges = BridgesProfile {
        width: 2.0,
        spacing: 20.0,
        count: None,
        corner_clearance: 5.0,
        bend_clearance: 3.0,
        outer_contour: false,
        max_outer_part_size: None,
    };
    profile.cassette =
        CassetteProfile { enabled: true, max_count: Some(20), max_bend_length: Some(610.0), break_panel: None, break_all_panels: false };
    let local = build_cassettes(&blank, 4, &profile).unwrap();
    assert_eq!(local.len(), 2);
    assert_eq!(local[0].poses.len(), 2);
    let result = nest(std::slice::from_ref(&blank), &[4], &profile).unwrap();
    assert_eq!(result.sheets.len(), 1);
    let sheet = &result.sheets[0];
    assert_eq!(sheet.parts.len(), 4);
    assert!(sheet.parts.iter().all(|placed| placed.part == 0));
    assert!(!sheet.bridges.is_empty());
    for pair_start in [0usize, 2] {
        let first = sheet.parts[pair_start].pose;
        let second = sheet.parts[pair_start + 1].pose;
        let offset = Vec2::new(second.offset.x - first.offset.x, second.offset.y - first.offset.y);
        let distance = libm::hypot(offset.x, offset.y);
        assert!((distance - 300.2).abs() < 1e-6, "{distance}");
        let placement = first;
        let expected: Vec<Bridge> = local[pair_start / 2]
            .bridges
            .iter()
            .map(|bridge| Bridge {
                from: placement.apply_point(bridge.from),
                to: placement.apply_point(bridge.to),
                parts: bridge.parts.iter().map(|&index| pair_start + index).collect(),
            })
            .collect();
        assert!(!expected.is_empty());
        for bridge in &expected {
            assert!(sheet.bridges.iter().any(|actual| actual.parts == bridge.parts
                && (actual.from.x - bridge.from.x).abs() < 1e-9
                && (actual.from.y - bridge.from.y).abs() < 1e-9
                && (actual.to.x - bridge.to.x).abs() < 1e-9
                && (actual.to.y - bridge.to.y).abs() < 1e-9));
        }
    }
    for bridge in &sheet.bridges {
        assert_eq!(bridge.parts.len(), 2);
        assert_eq!(bridge.parts[1], bridge.parts[0] + 1);
        let pair_start = bridge.parts[0];
        assert!(pair_start < 4 && pair_start % 2 == 0, "{bridge:?}");
    }

    let mut disabled = profile.clone();
    disabled.cassette.enabled = false;
    let separate = nest(&[blank], &[4], &disabled).unwrap();
    let mut total = 0usize;
    for sheet in &separate.sheets {
        total += sheet.parts.len();
        assert!(sheet.bridges.is_empty());
    }
    assert_eq!(total, 4);
}

fn l_blank(id: &str) -> PartBlank {
    raw_blank(
        id,
        vec![
            line((0.0, 0.0), (100.0, 0.0)),
            line((100.0, 0.0), (100.0, 20.0)),
            line((100.0, 20.0), (20.0, 20.0)),
            line((20.0, 20.0), (20.0, 80.0)),
            line((20.0, 80.0), (0.0, 80.0)),
            line((0.0, 80.0), (0.0, 0.0)),
        ],
    )
}

#[test]
fn nest_mirrors_to_share_a_longer_edge() {
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 120.0, height: 180.0, margin: 5.0 };
    profile.gap = 0.0;
    profile.kerf = 0.0;
    profile.rotation = RotationProfile { mode: RotationMode::Fixed, step_deg: 90.0, mirror: true };
    let parts = vec![l_blank("lower"), l_blank("upper")];
    let result = nest(&parts, &[1, 1], &profile).unwrap();
    assert_eq!(result.sheets.len(), 1);
    let sheet = &result.sheets[0];
    assert_eq!(sheet.parts.len(), 2);
    assert!(sheet.parts.iter().any(|p| p.pose.mirror), "at least one L-blank mirrors to share the full 100 mm edge: {:?}", sheet.parts);
    for placed in &sheet.parts {
        let [lo, hi] = placed_bbox(&parts[placed.part], placed.pose);
        assert!(lo.x >= 5.0 - 1e-9 && lo.y >= 5.0 - 1e-9 && hi.x <= 115.0 + 1e-9 && hi.y <= 175.0 + 1e-9, "{lo:?} {hi:?}");
    }
    assert_eq!(nest(&parts, &[1, 1], &profile).unwrap(), result);
}

#[test]
fn nest_reports_errors_and_fill_succeeds() {
    let profile = minimal();
    let part = rect_blank("p", 100.0, 50.0);
    let empty_parts: Vec<PartBlank> = Vec::new();
    assert!(nest(&empty_parts, &[], &profile).unwrap_err().contains("parts"));
    assert!(nest(std::slice::from_ref(&part), &[], &profile).unwrap_err().contains("counts"));
    assert!(nest(std::slice::from_ref(&part), &[0], &profile).unwrap_err().contains("total copy count"));

    let mut small = profile.clone();
    small.sheet = SheetProfile { width: 100.0, height: 100.0, margin: 0.0 };
    let big = rect_blank("big", 400.0, 100.0);
    let err = nest(std::slice::from_ref(&big), &[1], &small).unwrap_err();
    assert!(err.contains("big") && err.contains("does not fit"), "{err}");

    let mut fill = profile;
    fill.fill = FillMode::Fill;
    fill.sheet = SheetProfile { width: 100.0, height: 100.0, margin: 0.0 };
    let result = nest(std::slice::from_ref(&part), &[0], &fill).unwrap();
    assert_eq!(result.sheets.len(), 1);
    assert!(!result.sheets[0].parts.is_empty());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn property_random_rectangles_nest_deterministically(
        parts_desc in prop::collection::vec((5u32..=120, 5u32..=120, 1u32..=3), 1..=4),
        sheet_w in 80u32..=400,
        sheet_h in 80u32..=400,
        margin in 0u32..=10,
        kerf in prop_oneof![Just(0.0), Just(0.2), Just(1.0)],
        gap in prop_oneof![Just(0.0), Just(2.0), Just(5.0)],
    ) {
        let margin = margin as f64;
        let sheet_w = sheet_w as f64;
        let sheet_h = sheet_h as f64;
        prop_assume!(2.0 * margin < sheet_w && 2.0 * margin < sheet_h);
        let mut parts = Vec::new();
        let mut counts = Vec::new();
        for (index, &(w, h, n)) in parts_desc.iter().enumerate() {
            parts.push(rect_blank(&format!("p{index}"), w as f64, h as f64));
            counts.push(n);
        }
        let mut profile = minimal();
        profile.sheet = SheetProfile { width: sheet_w, height: sheet_h, margin };
        profile.kerf = kerf;
        profile.gap = gap;
        let result = match nest(&parts, &counts, &profile) {
            Ok(result) => result,
            Err(error) => {
                prop_assert!(error.contains("does not fit"), "{error}");
                return Ok(());
            }
        };
        let mut actual_counts = vec![0usize; parts.len()];
        let eps = 1e-6;
        for sheet in &result.sheets {
            let mut boxes = Vec::new();
            for placed in &sheet.parts {
                actual_counts[placed.part] += 1;
                let [lo, hi] = placed_bbox(&parts[placed.part], placed.pose);
                prop_assert!(lo.x >= margin - eps && lo.y >= margin - eps, "{lo:?}");
                prop_assert!(hi.x <= sheet_w - margin + eps && hi.y <= sheet_h - margin + eps, "{hi:?}");
                boxes.push([lo, hi]);
            }
            for i in 0..boxes.len() {
                for j in i + 1..boxes.len() {
                    let dx = (boxes[i][0].x - boxes[j][1].x).max(boxes[j][0].x - boxes[i][1].x);
                    let dy = (boxes[i][0].y - boxes[j][1].y).max(boxes[j][0].y - boxes[i][1].y);
                    prop_assert!(!(dx < -eps && dy < -eps), "overlap dx={dx} dy={dy}");
                    if dy < -eps {
                        prop_assert!(dx >= gap - eps || (dx - kerf).abs() <= eps, "side x dx={dx} gap={gap} kerf={kerf}");
                    } else if dx < -eps {
                        prop_assert!(dy >= gap - eps || (dy - kerf).abs() <= eps, "side y dy={dy} gap={gap} kerf={kerf}");
                    } else {
                        prop_assert!(dx >= gap - eps || dy >= gap - eps, "diagonal dx={dx} dy={dy} gap={gap}");
                    }
                }
            }
        }
        for (index, &count) in counts.iter().enumerate() {
            prop_assert_eq!(actual_counts[index], count as usize);
        }
        prop_assert_eq!(nest(&parts, &counts, &profile).unwrap(), result.clone());
        let single = ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap()
            .install(|| nest(&parts, &counts, &profile))
            .unwrap();
        let multi = ThreadPoolBuilder::new()
            .num_threads(4)
            .build()
            .unwrap()
            .install(|| nest(&parts, &counts, &profile))
            .unwrap();
        prop_assert_eq!(single, result.clone());
        prop_assert_eq!(multi, result);
    }
}

fn rect_loop_inner(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<FlatPiece> {
    vec![line((x0, y0), (x1, y0)), line((x1, y0), (x1, y1)), line((x1, y1), (x0, y1)), line((x0, y1), (x0, y0))]
}

fn windowed_blank(id: &str, width: f64, height: f64, inner: Vec<FlatPiece>) -> PartBlank {
    PartBlank { id: id.into(), material: "St".into(), thickness: 1.0, outer: rect_outer(width, height), inner, bends: Vec::new() }
}

#[test]
fn nest_places_small_part_in_rectangular_window() {
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 110.0, height: 110.0, margin: 5.0 };
    profile.gap = 5.0;
    profile.kerf = 0.0;
    let host = windowed_blank("host", 100.0, 100.0, rect_loop_inner(30.0, 30.0, 70.0, 70.0));
    let small = rect_blank("small", 25.0, 25.0);
    let parts = vec![host.clone(), small.clone()];
    let result = nest(&parts, &[1, 1], &profile).unwrap();
    assert_eq!(result.sheets.len(), 1);
    let sheet = &result.sheets[0];
    assert_eq!(sheet.parts.len(), 2);
    let host_placed = sheet.parts.iter().find(|placed| placed.part == 0).unwrap();
    let small_placed = sheet.parts.iter().find(|placed| placed.part == 1).unwrap();
    let [hlo, hhi] = placed_bbox(&host, host_placed.pose);
    assert!((hlo.x - 5.0).abs() < 1e-9 && (hlo.y - 5.0).abs() < 1e-9, "{hlo:?}");
    assert!((hhi.x - 105.0).abs() < 1e-9 && (hhi.y - 105.0).abs() < 1e-9, "{hhi:?}");
    let [slo, shi] = placed_bbox(&small, small_placed.pose);
    assert!(slo.x >= 35.0 - 1e-9 && slo.y >= 35.0 - 1e-9, "{slo:?}");
    assert!(shi.x <= 65.0 + 1e-9 && shi.y <= 65.0 + 1e-9, "{shi:?}");
    assert_eq!(nest(&parts, &[1, 1], &profile).unwrap(), result);
}

#[test]
fn nest_does_not_nest_into_a_too_small_rectangular_window() {
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 110.0, height: 110.0, margin: 5.0 };
    profile.gap = 5.0;
    profile.kerf = 0.0;
    let host = windowed_blank("host", 100.0, 100.0, rect_loop_inner(40.0, 40.0, 60.0, 60.0));
    let small = rect_blank("small", 25.0, 25.0);
    let parts = vec![host, small];
    let result = nest(&parts, &[1, 1], &profile).unwrap();
    assert_eq!(result.sheets.len(), 2);
    let mut counts = [0usize; 2];
    for sheet in &result.sheets {
        assert_eq!(sheet.parts.len(), 1);
        counts[sheet.parts[0].part] += 1;
    }
    assert_eq!(counts, [1, 1]);
}

#[test]
fn nest_places_small_part_in_circular_window() {
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 110.0, height: 110.0, margin: 5.0 };
    profile.gap = 5.0;
    profile.kerf = 0.0;
    let inner = vec![FlatPiece::Circle { center: Vec2::new(50.0, 50.0), radius: 20.0 }];
    let host = windowed_blank("host", 100.0, 100.0, inner.clone());
    let small = rect_blank("small", 15.0, 15.0);
    let parts = vec![host.clone(), small.clone()];
    let result = nest(&parts, &[1, 1], &profile).unwrap();
    assert_eq!(result.sheets.len(), 1);
    let sheet = &result.sheets[0];
    assert_eq!(sheet.parts.len(), 2);
    let host_placed = sheet.parts.iter().find(|placed| placed.part == 0).unwrap();
    let small_placed = sheet.parts.iter().find(|placed| placed.part == 1).unwrap();
    let [hlo, hhi] = placed_bbox(&host, host_placed.pose);
    let center = Vec2::new(0.5 * (hlo.x + hhi.x), 0.5 * (hlo.y + hhi.y));
    let [slo, shi] = placed_bbox(&small, small_placed.pose);
    for corner in [Vec2::new(slo.x, slo.y), Vec2::new(shi.x, slo.y), Vec2::new(shi.x, shi.y), Vec2::new(slo.x, shi.y)] {
        let distance = libm::hypot(corner.x - center.x, corner.y - center.y);
        assert!(distance <= 15.0 + 1e-9, "{corner:?} at {distance}");
    }
    assert_eq!(nest(&parts, &[1, 1], &profile).unwrap(), result);

    let big = rect_blank("big", 30.0, 30.0);
    let parts = vec![windowed_blank("host", 100.0, 100.0, inner), big];
    let result = nest(&parts, &[1, 1], &profile).unwrap();
    assert_eq!(result.sheets.len(), 2);
    assert_eq!(result.sheets.iter().map(|sheet| sheet.parts.len()).sum::<usize>(), 2);
}

#[test]
fn nest_ignores_a_non_rectangular_non_circular_window() {
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 110.0, height: 110.0, margin: 5.0 };
    profile.gap = 5.0;
    profile.kerf = 0.0;
    let triangle = vec![line((30.0, 30.0), (70.0, 30.0)), line((70.0, 30.0), (50.0, 70.0)), line((50.0, 70.0), (30.0, 30.0))];
    let host = windowed_blank("host", 100.0, 100.0, triangle);
    let small = rect_blank("small", 25.0, 25.0);
    let parts = vec![host, small];
    let result = nest(&parts, &[1, 1], &profile).unwrap();
    assert_eq!(result.sheets.len(), 2);
    assert_eq!(result.sheets.iter().map(|sheet| sheet.parts.len()).sum::<usize>(), 2);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn property_random_rectangular_window_nesting(
        host_w in 60u32..=140,
        host_h in 60u32..=140,
        field_left in 5u32..=25,
        field_right in 5u32..=25,
        field_bottom in 5u32..=25,
        field_top in 5u32..=25,
        small_w in 5u32..=40,
        small_h in 5u32..=40,
        gap_u in 1u32..=8,
        margin in 0u32..=8,
    ) {
        let host_w = host_w as f64;
        let host_h = host_h as f64;
        let gap = gap_u as f64;
        let margin = margin as f64;
        let win_x0 = field_left as f64;
        let win_y0 = field_bottom as f64;
        let win_x1 = host_w - field_right as f64;
        let win_y1 = host_h - field_top as f64;
        prop_assume!(win_x1 > win_x0 && win_y1 > win_y0);
        let host = windowed_blank("host", host_w, host_h, rect_loop_inner(win_x0, win_y0, win_x1, win_y1));
        let small = rect_blank("small", small_w as f64, small_h as f64);
        let parts = vec![host, small];
        let mut profile = minimal();
        profile.sheet = SheetProfile { width: host_w + 2.0 * margin, height: host_h + 2.0 * margin, margin };
        profile.gap = gap;
        profile.kerf = 0.0;
        profile.rotation = RotationProfile { mode: RotationMode::Fixed, step_deg: 90.0, mirror: false };
        let result = nest(&parts, &[1, 1], &profile).unwrap();
        let fits = (win_x1 - win_x0) >= (small_w as f64 + 2.0 * gap) - 1e-9
            && (win_y1 - win_y0) >= (small_h as f64 + 2.0 * gap) - 1e-9;
        let mut counts = [0usize; 2];
        for sheet in &result.sheets {
            for placed in &sheet.parts {
                counts[placed.part] += 1;
                let [lo, hi] = placed_bbox(&parts[placed.part], placed.pose);
                prop_assert!(lo.x >= margin - 1e-6 && lo.y >= margin - 1e-6, "{lo:?}");
                prop_assert!(hi.x <= host_w + margin + 1e-6 && hi.y <= host_h + margin + 1e-6, "{hi:?}");
            }
        }
        prop_assert_eq!(counts, [1, 1]);
        if fits {
            prop_assert_eq!(result.sheets.len(), 1);
            let sheet = &result.sheets[0];
            prop_assert_eq!(sheet.parts.len(), 2);
            let small_placed = sheet.parts.iter().find(|placed| placed.part == 1).unwrap();
            let [lo, hi] = placed_bbox(&parts[1], small_placed.pose);
            prop_assert!(lo.x >= win_x0 + gap + margin - 1e-6 && lo.y >= win_y0 + gap + margin - 1e-6, "{lo:?}");
            prop_assert!(hi.x <= win_x1 - gap + margin + 1e-6 && hi.y <= win_y1 - gap + margin + 1e-6, "{hi:?}");
        } else {
            prop_assert_eq!(result.sheets.len(), 2);
            for sheet in &result.sheets {
                prop_assert_eq!(sheet.parts.len(), 1);
            }
        }
        prop_assert_eq!(nest(&parts, &[1, 1], &profile).unwrap(), result.clone());
        let single = ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap()
            .install(|| nest(&parts, &[1, 1], &profile))
            .unwrap();
        let multi = ThreadPoolBuilder::new()
            .num_threads(4)
            .build()
            .unwrap()
            .install(|| nest(&parts, &[1, 1], &profile))
            .unwrap();
        prop_assert_eq!(single, result.clone());
        prop_assert_eq!(multi, result);
    }
}

#[test]
fn fill_single_part_tiles_the_sheet() {
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 100.0, height: 100.0, margin: 0.0 };
    profile.gap = 0.0;
    profile.kerf = 0.0;
    profile.fill = FillMode::Fill;
    let parts = vec![rect_blank("tile", 30.0, 30.0)];
    let result = nest(&parts, &[0], &profile).unwrap();
    assert_eq!(result.sheets.len(), 1);
    let sheet = &result.sheets[0];
    assert_eq!(sheet.parts.len(), 9);
    assert!(sheet.bridges.is_empty());
    let mut boxes = Vec::new();
    for placed in &sheet.parts {
        assert_eq!(placed.part, 0);
        let [lo, hi] = placed_bbox(&parts[0], placed.pose);
        assert!(lo.x >= -1e-9 && lo.y >= -1e-9 && hi.x <= 100.0 + 1e-9 && hi.y <= 100.0 + 1e-9, "{lo:?} {hi:?}");
        boxes.push([lo, hi]);
    }
    for i in 0..boxes.len() {
        for j in i + 1..boxes.len() {
            let dx = (boxes[i][0].x - boxes[j][1].x).max(boxes[j][0].x - boxes[i][1].x);
            let dy = (boxes[i][0].y - boxes[j][1].y).max(boxes[j][0].y - boxes[i][1].y);
            assert!(dx >= -1e-9 || dy >= -1e-9, "parts {i} and {j} overlap: dx={dx} dy={dy}");
        }
    }
    assert_eq!(nest(&parts, &[0], &profile).unwrap(), result);
    let single = ThreadPoolBuilder::new().num_threads(1).build().unwrap().install(|| nest(&parts, &[0], &profile)).unwrap();
    let multi = ThreadPoolBuilder::new().num_threads(4).build().unwrap().install(|| nest(&parts, &[0], &profile)).unwrap();
    assert_eq!(single, result);
    assert_eq!(multi, result);
}

#[test]
fn fill_mixed_combination_beats_single_parts() {
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 100.0, height: 100.0, margin: 0.0 };
    profile.gap = 0.0;
    profile.kerf = 0.0;
    profile.fill = FillMode::Fill;
    let parts = vec![rect_blank("a", 100.0, 60.0), rect_blank("b", 100.0, 40.0)];
    let result = nest(&parts, &[5, 5], &profile).unwrap();
    assert_eq!(result.sheets.len(), 1);
    let sheet = &result.sheets[0];
    let mut part_indices: Vec<usize> = sheet.parts.iter().map(|placed| placed.part).collect();
    part_indices.sort_unstable();
    assert_eq!(part_indices, vec![0, 1]);
    let mut total_area = 0.0;
    let mut boxes = Vec::new();
    for placed in &sheet.parts {
        let [lo, hi] = placed_bbox(&parts[placed.part], placed.pose);
        total_area += (hi.x - lo.x) * (hi.y - lo.y);
        boxes.push([lo, hi]);
    }
    assert!((total_area - 10000.0).abs() < 1e-6, "{total_area}");
    let dx = (boxes[0][0].x - boxes[1][1].x).max(boxes[1][0].x - boxes[0][1].x);
    let dy = (boxes[0][0].y - boxes[1][1].y).max(boxes[1][0].y - boxes[0][1].y);
    assert!(dx >= -1e-9 || dy >= -1e-9, "dx={dx} dy={dy}");
    assert_eq!(nest(&parts, &[5, 5], &profile).unwrap(), result);
    let single = ThreadPoolBuilder::new().num_threads(1).build().unwrap().install(|| nest(&parts, &[5, 5], &profile)).unwrap();
    let multi = ThreadPoolBuilder::new().num_threads(4).build().unwrap().install(|| nest(&parts, &[5, 5], &profile)).unwrap();
    assert_eq!(single, result);
    assert_eq!(multi, result);
}

#[test]
fn fill_uses_quarter_turn_when_needed() {
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 80.0, height: 100.0, margin: 0.0 };
    profile.gap = 0.0;
    profile.kerf = 0.0;
    profile.fill = FillMode::Fill;
    let parts = vec![rect_blank("long", 100.0, 40.0)];
    let result = nest(&parts, &[0], &profile).unwrap();
    assert_eq!(result.sheets.len(), 1);
    let sheet = &result.sheets[0];
    assert_eq!(sheet.parts.len(), 2);
    let mut boxes = Vec::new();
    for placed in &sheet.parts {
        assert!(placed.pose.angle_deg == 90.0 || placed.pose.angle_deg == 270.0, "{:?}", placed.pose);
        let [lo, hi] = placed_bbox(&parts[0], placed.pose);
        assert!(lo.x >= -1e-9 && lo.y >= -1e-9 && hi.x <= 80.0 + 1e-9 && hi.y <= 100.0 + 1e-9, "{lo:?} {hi:?}");
        boxes.push([lo, hi]);
    }
    let dx = (boxes[0][0].x - boxes[1][1].x).max(boxes[1][0].x - boxes[0][1].x);
    let dy = (boxes[0][0].y - boxes[1][1].y).max(boxes[1][0].y - boxes[0][1].y);
    assert!(dx >= -1e-9 || dy >= -1e-9, "dx={dx} dy={dy}");

    let mut fixed = profile.clone();
    fixed.rotation = RotationProfile { mode: RotationMode::Fixed, step_deg: 90.0, mirror: false };
    let err = nest(&parts, &[0], &fixed).unwrap_err();
    assert!(err.contains("fits"), "{err}");
}

#[test]
fn fill_errors_and_ignores_counts() {
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 100.0, height: 100.0, margin: 0.0 };
    profile.gap = 0.0;
    profile.kerf = 0.0;
    profile.fill = FillMode::Fill;
    let a = rect_blank("a", 30.0, 30.0);
    let b = rect_blank("b", 20.0, 20.0);
    let parts = vec![a.clone(), b.clone()];
    let result = nest(&parts, &[0, 0], &profile).unwrap();
    assert_eq!(result.sheets.len(), 1);
    assert!(!result.sheets[0].parts.is_empty());

    let empty: Vec<PartBlank> = Vec::new();
    assert!(nest(&empty, &[], &profile).unwrap_err().contains("parts"));
    assert!(nest(&parts, &[0], &profile).unwrap_err().contains("counts"));

    let big = rect_blank("big", 400.0, 100.0);
    let err = nest(std::slice::from_ref(&big), &[0], &profile).unwrap_err();
    assert!(err.contains("fits"), "{err}");

    let zero = raw_blank("zero", vec![line((0.0, 0.0), (10.0, 0.0))]);
    let err = nest(std::slice::from_ref(&zero), &[0], &profile).unwrap_err();
    assert!(err.contains("zero-area block"), "{err}");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn property_fill_one_sheet_deterministically(
        parts_desc in prop::collection::vec((40u32..=150, 40u32..=150), 1..=3),
        sheet_w in 80u32..=300,
        sheet_h in 80u32..=300,
        margin in 0u32..=5,
        kerf in prop_oneof![Just(0.0), Just(0.2), Just(2.0)],
        gap in prop_oneof![Just(0.0), Just(0.2), Just(2.0)],
    ) {
        let margin = margin as f64;
        let sheet_w = sheet_w as f64;
        let sheet_h = sheet_h as f64;
        prop_assume!(2.0 * margin < sheet_w && 2.0 * margin < sheet_h);
        let mut parts = Vec::new();
        for (index, &(w, h)) in parts_desc.iter().enumerate() {
            parts.push(rect_blank(&format!("p{index}"), w as f64, h as f64));
        }
        let counts = vec![0u32; parts.len()];
        let mut profile = minimal();
        profile.sheet = SheetProfile { width: sheet_w, height: sheet_h, margin };
        profile.kerf = kerf;
        profile.gap = gap;
        profile.fill = FillMode::Fill;
        let result = match nest(&parts, &counts, &profile) {
            Ok(result) => result,
            Err(error) => {
                prop_assert!(error.contains("fits"), "{error}");
                return Ok(());
            }
        };
        prop_assert_eq!(result.sheets.len(), 1);
        let sheet = &result.sheets[0];
        prop_assert!(!sheet.parts.is_empty());
        prop_assert!(sheet.bridges.is_empty());
        let eps = 1e-6;
        let mut boxes = Vec::new();
        for placed in &sheet.parts {
            prop_assert!(placed.part < parts.len());
            let [lo, hi] = placed_bbox(&parts[placed.part], placed.pose);
            prop_assert!(lo.x >= margin - eps && lo.y >= margin - eps, "{lo:?}");
            prop_assert!(hi.x <= sheet_w - margin + eps && hi.y <= sheet_h - margin + eps, "{hi:?}");
            boxes.push([lo, hi]);
        }
        for i in 0..boxes.len() {
            for j in i + 1..boxes.len() {
                let dx = (boxes[i][0].x - boxes[j][1].x).max(boxes[j][0].x - boxes[i][1].x);
                let dy = (boxes[i][0].y - boxes[j][1].y).max(boxes[j][0].y - boxes[i][1].y);
                prop_assert!(!(dx < -eps && dy < -eps), "overlap dx={dx} dy={dy}");
                if dy < -eps {
                    prop_assert!(dx >= gap - eps || (dx - kerf).abs() <= eps, "side x dx={dx} gap={gap} kerf={kerf}");
                } else if dx < -eps {
                    prop_assert!(dy >= gap - eps || (dy - kerf).abs() <= eps, "side y dy={dy} gap={gap} kerf={kerf}");
                } else {
                    prop_assert!(dx >= gap - eps || dy >= gap - eps, "diagonal dx={dx} dy={dy} gap={gap}");
                }
            }
        }
        prop_assert_eq!(nest(&parts, &counts, &profile).unwrap(), result.clone());
        let single = ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap()
            .install(|| nest(&parts, &counts, &profile))
            .unwrap();
        let multi = ThreadPoolBuilder::new()
            .num_threads(4)
            .build()
            .unwrap()
            .install(|| nest(&parts, &counts, &profile))
            .unwrap();
        prop_assert_eq!(single, result.clone());
        prop_assert_eq!(multi, result);
    }
}

fn dxf_layer_entities(dxf: &str, layer: &str) -> usize {
    dxf.matches(&format!("  8\n{layer}\n")).count()
}

fn temp_path(tag: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("mcadr-nest-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    let _ = std::fs::remove_file(&path);
    path
}

#[test]
fn nesting_dxf_contains_layers_texts_and_multi_sheet_shifts() {
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 300.0, height: 200.0, margin: 5.0 };
    profile.kerf = 0.2;
    profile.gap = 5.0;
    let mut a = rect_blank("plate-a", 100.0, 50.0);
    a.inner = vec![FlatPiece::Circle { center: Vec2::new(50.0, 25.0), radius: 5.0 }];
    a.bends = vec![bend_line((0.0, 25.0), (100.0, 25.0))];
    let b = rect_blank("plate-b", 100.0, 50.0);
    let parts = vec![a, b];
    let result = nest(&parts, &[1, 1], &profile).unwrap();
    let dxf = sheet_dxf(&result, 0, &parts, &profile).unwrap();
    for name in ["0", "COMMON", "INNER", "BEND", "SHEET", "TEXT"] {
        assert!(dxf.contains(&format!("  2\n{name}\n")), "missing layer table record {name}");
    }
    assert!(dxf.contains("\nTEXT\n"), "missing TEXT entity");
    assert!(dxf.contains("plate-a"), "missing part id in TEXT");
    assert_eq!(dxf_layer_entities(&dxf, "SHEET"), 4);
    assert!(dxf_layer_entities(&dxf, "0") > 0);
    assert!(dxf_layer_entities(&dxf, "COMMON") > 0);
    assert!(dxf_layer_entities(&dxf, "INNER") > 0);
    assert!(dxf_layer_entities(&dxf, "BEND") > 0);
    assert!(dxf_layer_entities(&dxf, "TEXT") >= 2);
    assert!(sheet_dxf(&result, 1, &parts, &profile).is_err());
    let empty = NestResult::default();
    assert_eq!(sheet_dxf(&empty, 0, &parts, &profile).unwrap_err(), "no sheets to export");
    assert_eq!(nest_dxf(&empty, &parts, &profile).unwrap_err(), "no sheets to export");

    let tall = rect_blank("tall", 200.0, 150.0);
    let two = nest(std::slice::from_ref(&tall), &[2], &profile).unwrap();
    assert_eq!(two.sheets.len(), 2);
    let separate = nest_dxf(&two, std::slice::from_ref(&tall), &profile).unwrap();
    assert_eq!(separate.len(), 2);
    let mut single = profile.clone();
    single.dxf.multi_sheet = MultiSheet::Single { step_x: 1000.0, step_y: 2000.0, columns: None };
    let shifted = nest_dxf(&two, std::slice::from_ref(&tall), &single).unwrap();
    assert_eq!(shifted.len(), 1);
    assert!(shifted[0].contains("1000.0"), "second sheet is not shifted by step_x");
    assert!(!shifted[0].contains("2000.0"), "single row must not shift by step_y");

    let three = nest(std::slice::from_ref(&tall), &[3], &profile).unwrap();
    assert_eq!(three.sheets.len(), 3);
    assert_eq!(nest_dxf(&three, std::slice::from_ref(&tall), &profile).unwrap().len(), 3);
    let mut grid = single.clone();
    grid.dxf.multi_sheet = MultiSheet::Single { step_x: 1000.0, step_y: 2000.0, columns: Some(2) };
    let gridded = nest_dxf(&three, std::slice::from_ref(&tall), &grid).unwrap();
    assert_eq!(gridded.len(), 1);
    assert!(gridded[0].contains("1000.0") && gridded[0].contains("2000.0"), "grid shift is missing");
}

#[test]
fn write_nest_dxf_writes_deterministic_files() {
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 300.0, height: 200.0, margin: 5.0 };
    profile.kerf = 0.2;
    profile.gap = 5.0;
    let tall = rect_blank("tall", 200.0, 150.0);
    let parts = vec![tall];
    let two = nest(&parts, &[2], &profile).unwrap();
    assert_eq!(two.sheets.len(), 2);

    let dir = temp_path("separate-dir");
    let paths = write_nest_dxf(&two, &parts, &profile, &dir).unwrap();
    assert_eq!(paths.len(), 2);
    assert_eq!(paths[0].file_name().and_then(|name| name.to_str()), Some("sheet-1.dxf"));
    assert_eq!(paths[1].file_name().and_then(|name| name.to_str()), Some("sheet-2.dxf"));
    let expected = nest_dxf(&two, &parts, &profile).unwrap();
    assert_eq!(std::fs::read_to_string(&paths[0]).unwrap(), expected[0]);
    assert_eq!(std::fs::read_to_string(&paths[1]).unwrap(), expected[1]);
    let first_bytes = std::fs::read(&paths[0]).unwrap();
    write_nest_dxf(&two, &parts, &profile, &dir).unwrap();
    assert_eq!(std::fs::read(&paths[0]).unwrap(), first_bytes);
    let _ = std::fs::remove_dir_all(&dir);

    let mut single = profile.clone();
    single.dxf.multi_sheet = MultiSheet::Single { step_x: 1000.0, step_y: 2000.0, columns: None };
    let file = temp_path("single.dxf");
    let paths = write_nest_dxf(&two, &parts, &single, &file).unwrap();
    assert_eq!(paths, vec![file.clone()]);
    let expected = nest_dxf(&two, &parts, &single).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), expected[0]);
    let first_bytes = std::fs::read(&file).unwrap();
    write_nest_dxf(&two, &parts, &single, &file).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), first_bytes);
    let _ = std::fs::remove_file(&file);
}

#[test]
fn sheet_cut_layout_breaks_cassette_and_shared_bridges() {
    let blank = channel_blank();
    let profile = channel_profile();
    let parts = vec![blank];
    let result = nest(&parts, &[2], &profile).unwrap();
    assert_eq!(result.sheets.len(), 1);
    let sheet = &result.sheets[0];
    assert!(!sheet.bridges.is_empty());
    let layout = crate::dxf::sheet_cut_layout(sheet, &parts, &profile).unwrap();
    assert_eq!(layout.bridges.len(), sheet.bridges.len());
    let shared: f64 = layout.shared.iter().map(|cut| libm::hypot(cut.to.x - cut.from.x, cut.to.y - cut.from.y)).sum();
    assert!(shared > 0.0 && shared < 120.0, "{shared}");
    let dxf = sheet_dxf(&result, 0, &parts, &profile).unwrap();
    assert_eq!(dxf_layer_entities(&dxf, "COMMON"), layout.shared.len());
    assert!(!layout.shared.is_empty());

    let mut touching = minimal();
    touching.sheet = SheetProfile { width: 300.0, height: 200.0, margin: 0.0 };
    touching.gap = 0.0;
    touching.kerf = 0.0;
    touching.bridges = BridgesProfile {
        width: 2.0,
        spacing: 20.0,
        count: None,
        corner_clearance: 0.0,
        bend_clearance: 0.0,
        outer_contour: false,
        max_outer_part_size: None,
    };
    let rect = rect_blank("rect", 100.0, 50.0);
    let with_bridges = nest(std::slice::from_ref(&rect), &[2], &touching).unwrap();
    assert_eq!(with_bridges.sheets.len(), 1);
    let layout = crate::dxf::sheet_cut_layout(&with_bridges.sheets[0], std::slice::from_ref(&rect), &touching).unwrap();
    assert!(!layout.bridges.is_empty());
    let shared: f64 = layout.shared.iter().map(|cut| libm::hypot(cut.to.x - cut.from.x, cut.to.y - cut.from.y)).sum();
    assert!(shared > 0.0 && shared < 100.0, "{shared}");
    let report = nest_report(&with_bridges, std::slice::from_ref(&rect), &touching).unwrap();
    assert_eq!(report.bridges, layout.bridges.len());
    assert!(report.bridges > 0);

    let mut no_bridges = touching.clone();
    no_bridges.bridges.width = 0.0;
    let plain = nest(std::slice::from_ref(&rect), &[2], &no_bridges).unwrap();
    let layout = crate::dxf::sheet_cut_layout(&plain.sheets[0], std::slice::from_ref(&rect), &no_bridges).unwrap();
    assert!(layout.bridges.is_empty());
    let shared: f64 = layout.shared.iter().map(|cut| libm::hypot(cut.to.x - cut.from.x, cut.to.y - cut.from.y)).sum();
    assert!((shared - 100.0).abs() < 1e-9, "{shared}");
}

#[test]
fn nest_report_matches_exact_lengths_utilization_and_insertions() {
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 300.0, height: 200.0, margin: 0.0 };
    profile.gap = 0.0;
    profile.kerf = 0.0;
    let a = rect_blank("a", 100.0, 50.0);
    let b = rect_blank("b", 100.0, 50.0);
    let parts = vec![a.clone(), b.clone()];
    let at = |x: f64, y: f64| Pose { offset: Vec2::new(x, y), angle_deg: 0.0, mirror: false };

    let apart = NestResult {
        sheets: vec![SheetNest {
            parts: vec![PlacedPart { part: 0, pose: at(0.0, 0.0) }, PlacedPart { part: 1, pose: at(200.0, 0.0) }],
            bridges: Vec::new(),
            suppressed_bridges: Vec::new(),
        }],
    };
    let report = nest_report(&apart, &parts, &profile).unwrap();
    assert_eq!(report.sheets, 1);
    close(report.utilization_percent, 100.0 * 2.0 * 5000.0 / (300.0 * 200.0));
    close(report.cut_length_before_m, 0.6);
    close(report.cut_length_after_m, 0.6);
    close(report.cut_saved_m, 0.0);
    close(report.cut_saved_percent, 0.0);
    assert_eq!(report.insertions, 2);
    assert_eq!(report.bridges, 0);
    assert_eq!(report.sheet_reports.len(), 1);
    let sheet = &report.sheet_reports[0];
    assert_eq!(sheet.sheet, 1);
    close(sheet.utilization_percent, report.utilization_percent);
    close(sheet.cut_length_before_m, 0.6);
    close(sheet.cut_length_after_m, 0.6);
    assert_eq!(sheet.insertions, 2);
    assert_eq!(sheet.bridges, 0);
    assert_eq!(sheet.parts, vec![PartCount { id: "a".into(), count: 1 }, PartCount { id: "b".into(), count: 1 }]);

    let touching = NestResult {
        sheets: vec![SheetNest {
            parts: vec![PlacedPart { part: 0, pose: at(0.0, 0.0) }, PlacedPart { part: 1, pose: at(100.0, 0.0) }],
            bridges: Vec::new(),
            suppressed_bridges: Vec::new(),
        }],
    };
    let report = nest_report(&touching, &parts, &profile).unwrap();
    close(report.cut_length_before_m, 0.6);
    close(report.cut_length_after_m, 0.55);
    close(report.cut_saved_m, 0.05);
    close(report.cut_saved_percent, 0.05 / 0.6 * 100.0);
    assert_eq!(report.insertions, 1);

    let hole = windowed_blank("hole", 100.0, 50.0, vec![FlatPiece::Circle { center: Vec2::new(50.0, 25.0), radius: 10.0 }]);
    let hole_result = NestResult {
        sheets: vec![SheetNest { parts: vec![PlacedPart { part: 0, pose: at(0.0, 0.0) }], bridges: Vec::new(), suppressed_bridges: Vec::new() }],
    };
    let report = nest_report(&hole_result, std::slice::from_ref(&hole), &profile).unwrap();
    let expected_before = (300.0 + std::f64::consts::TAU * 10.0) / 1000.0;
    close(report.cut_length_before_m, expected_before);
    close(report.cut_length_after_m, expected_before);
    close(report.cut_saved_m, 0.0);
    assert_eq!(report.insertions, 2);
    close(report.utilization_percent, 100.0 * (5000.0 - std::f64::consts::PI * 100.0) / (300.0 * 200.0));

    let json = report_json(&report).unwrap();
    assert_eq!(json, report_json(&report).unwrap());
    assert!(json.ends_with('\n'));
    assert_eq!(serde_json::from_str::<NestReport>(&json).unwrap(), report);
}

#[test]
fn dxf_text_writer_escapes_text_and_deduplicates_layers() {
    use mcadr_ops::{DxfText, dxf_from_layers_with_texts};
    let text = DxfText { text: "Пластина\nA".into(), at: Vec2::new(10.0, 20.0), height: 2.5 };
    let empty: &[FlatPiece] = &[];
    let dxf = dxf_from_layers_with_texts(&[], &[("MARK", 2, empty)], &[("MARK", 5, std::slice::from_ref(&text))]);
    assert_eq!(dxf.matches("AcDbLayerTableRecord\n  2\nMARK\n").count(), 1);
    assert!(dxf.contains(" 62\n2\n"), "color must come from the extra layer entry");
    assert!(dxf.contains(" 40\n2.5\n"));
    assert!(dxf.contains("\\U+041F\\U+043B\\U+0430\\U+0441\\U+0442\\U+0438\\U+043D\\U+0430 A\n"));
    assert!(dxf.contains("\nTEXT\n"));
}

#[test]
fn cassette_max_bend_length_includes_kerf() {
    let blank = channel_blank(); // extent_u = 300.0
    let mut profile = channel_profile();
    profile.kerf = 5.0;
    // 3 * 300 = 900 <= 905, but 3 * 300 + 2 * 5 = 910 > 905, so max_n must be 2.
    profile.cassette.max_count = None;
    profile.cassette.max_bend_length = Some(905.0);
    let cassettes = build_cassettes(&blank, 5, &profile).unwrap();
    let sizes: Vec<usize> = cassettes.iter().map(|c| c.poses.len()).collect();
    assert_eq!(sizes, vec![2, 2, 1]);
}

#[test]
fn nest_falls_back_for_non_cassette_bent_part_and_singleton() {
    let channel = channel_blank();
    // Non-parallel bends cannot form a cassette.
    let mut non_parallel = rect_blank("angled", 100.0, 80.0);
    non_parallel.bends = vec![bend_line((0.0, 20.0), (100.0, 20.0)), bend_line((10.0, 60.0), (90.0, 70.0))];
    // A cassette-compatible bent part with count == 1.
    let single = PartBlank { id: "single".into(), ..channel_blank() };

    let mut profile = channel_profile();
    profile.sheet = SheetProfile { width: 2000.0, height: 1000.0, margin: 10.0 };
    profile.cassette =
        CassetteProfile { enabled: true, max_count: Some(4), max_bend_length: Some(2000.0), break_panel: None, break_all_panels: false };

    let result = nest(&[channel, non_parallel, single], &[4, 2, 1], &profile).unwrap();
    let total_parts: usize = result.sheets.iter().map(|s| s.parts.len()).sum();
    assert_eq!(total_parts, 7);
    let total_bridges: usize = result.sheets.iter().map(|s| s.bridges.len()).sum();
    assert!(total_bridges > 0, "the compatible channel must still form a cassette with bridges");
}

#[test]
fn outline_loop_handles_concave_arc_and_mirror() {
    use std::f64::consts::{FRAC_PI_2, PI};
    // 10x10 square with a concave quarter-circle notch of radius 2 centered at (10, 10).
    let concave = PartBlank {
        id: "concave".into(),
        material: "Steel".into(),
        thickness: 1.0,
        outer: vec![
            line((0.0, 0.0), (10.0, 0.0)),
            line((10.0, 0.0), (10.0, 8.0)),
            FlatPiece::Arc { center: Vec2::new(10.0, 10.0), radius: 2.0, start: PI, end: PI + FRAC_PI_2 },
            line((8.0, 10.0), (0.0, 10.0)),
            line((0.0, 10.0), (0.0, 0.0)),
        ],
        inner: Vec::new(),
        bends: Vec::new(),
    };
    let expected_concave = 100.0 - PI;
    let loop_ccw = outline_loop(&concave, &Pose::identity()).unwrap();
    assert!(loop_ccw.counterclockwise());
    close(loop_ccw.area(), expected_concave);

    let mirrored = Pose { offset: Vec2::new(0.0, 0.0), angle_deg: 0.0, mirror: true };
    let loop_mirrored = outline_loop(&concave, &mirrored).unwrap();
    assert!(!loop_mirrored.counterclockwise());
    close(loop_mirrored.area().abs(), expected_concave);

    // Also test a convex fillet contour under mirror: true.
    let convex = PartBlank {
        id: "convex".into(),
        material: "Steel".into(),
        thickness: 1.0,
        outer: vec![
            line((0.0, 0.0), (10.0, 0.0)),
            line((10.0, 0.0), (10.0, 8.0)),
            FlatPiece::Arc { center: Vec2::new(8.0, 8.0), radius: 2.0, start: 0.0, end: FRAC_PI_2 },
            line((8.0, 10.0), (0.0, 10.0)),
            line((0.0, 10.0), (0.0, 0.0)),
        ],
        inner: Vec::new(),
        bends: Vec::new(),
    };
    let expected_convex = 100.0 - (4.0 - PI);
    let convex_id = outline_loop(&convex, &Pose::identity()).unwrap();
    assert!(convex_id.counterclockwise());
    close(convex_id.area(), expected_convex);

    let convex_mir = outline_loop(&convex, &mirrored).unwrap();
    assert!(!convex_mir.counterclockwise());
    close(convex_mir.area().abs(), expected_convex);
}

#[test]
fn apply_bridges_gracefully_skips_short_segments_with_exact_count() {
    let long = rect_blank("long", 200.0, 100.0);
    let short = rect_blank("short", 10.0, 10.0);
    let at = |x: f64, y: f64| Pose { offset: Vec2::new(x, y), angle_deg: 0.0, mirror: false };
    let placed = [
        PlacedBlank { blank: &long, pose: at(0.0, 0.0) },
        PlacedBlank { blank: &long, pose: at(200.0, 0.0) },
        PlacedBlank { blank: &short, pose: at(500.0, 0.0) },
    ];
    let layout = common_cuts(&placed, 0.0).unwrap();
    assert_eq!(layout.shared.len(), 1);
    let bridges = BridgesProfile {
        width: 2.0,
        spacing: 20.0,
        count: Some(2),
        corner_clearance: 10.0,
        bend_clearance: 3.0,
        outer_contour: true,
        max_outer_part_size: None,
    };
    let out = apply_bridges(&layout, &placed, &bridges).unwrap();
    // Long shared cut (length 100) fits both bridges; short outer segments (length 10 < 2*10 + 2) get 0 bridges without error.
    let shared_bridges: Vec<_> = out.bridges.iter().filter(|b| b.parts.len() == 2).collect();
    assert_eq!(shared_bridges.len(), 2);
    let short_bridges: Vec<_> = out.bridges.iter().filter(|b| b.parts == vec![2]).collect();
    assert!(short_bridges.is_empty());
}

#[test]
fn fill_mode_packs_cassettes_when_enabled() {
    let channel = channel_blank(); // 300 x 120, bends along X at y=40 and y=80
    let mut profile = channel_profile();
    profile.sheet = SheetProfile { width: 950.0, height: 300.0, margin: 10.0 };
    profile.gap = 0.0;
    profile.fill = FillMode::Fill;
    profile.rotation.mode = RotationMode::QuarterTurn;
    profile.cassette =
        CassetteProfile { enabled: true, max_count: Some(3), max_bend_length: Some(920.0), break_panel: None, break_all_panels: false };

    let result = nest(&[channel], &[1], &profile).unwrap();
    assert_eq!(result.sheets.len(), 1);
    let sheet = &result.sheets[0];
    assert!(sheet.parts.len() >= 3, "expected at least one cassette of 3 channels");
    assert!(!sheet.bridges.is_empty(), "Fill mode with cassette.enabled must produce cassette bridges");
    // Verify bend lines of bridged pairs are aligned.
    for bridge in &sheet.bridges {
        let p0 = &sheet.parts[bridge.parts[0]].pose;
        let p1 = &sheet.parts[bridge.parts[1]].pose;
        assert_eq!(p0.angle_deg, p1.angle_deg);
        let y0 = p0.apply_point(Vec2::new(0.0, 40.0)).y;
        let y1 = p1.apply_point(Vec2::new(0.0, 40.0)).y;
        let x0 = p0.apply_point(Vec2::new(0.0, 40.0)).x;
        let x1 = p1.apply_point(Vec2::new(0.0, 40.0)).x;
        assert!(mcadr_math::within_rounding(y0 - y1, 1000.0) || mcadr_math::within_rounding(x0 - x1, 1000.0));
    }
}

#[test]
fn hole_in_part_utilization_subtracts_window_area() {
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 220.0, height: 220.0, margin: 10.0 };
    profile.gap = 2.0;
    profile.kerf = 0.0;
    // 200x200 frame with a 160x160 rectangular window (net area = 40000 - 25600 = 14400).
    let frame = windowed_blank(
        "frame",
        200.0,
        200.0,
        rect_outer(160.0, 160.0)
            .into_iter()
            .map(|p| match p {
                FlatPiece::Line(a, b) => FlatPiece::Line(Vec2::new(a.x + 20.0, a.y + 20.0), Vec2::new(b.x + 20.0, b.y + 20.0)),
                other => other,
            })
            .collect(),
    );
    // 100x100 insert fits inside the 160x160 window (area = 10000).
    let insert = rect_blank("insert", 100.0, 100.0);
    let result = nest(&[frame.clone(), insert.clone()], &[1, 1], &profile).unwrap();
    assert_eq!(result.sheets.len(), 1);
    let report = nest_report(&result, &[frame, insert], &profile).unwrap();
    // Net used area = 14400 + 10000 = 24400 (NOT 40000 + 10000 = 50000 > sheet area 48400!).
    let expected = 100.0 * 24400.0 / (220.0 * 220.0);
    close(report.utilization_percent, expected);
    assert!(report.utilization_percent < 100.0);
}

#[test]
fn weights_insertions_prefers_fewer_insertions() {
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 200.0, height: 150.0, margin: 0.0 };
    profile.kerf = 0.0;
    profile.gap = 0.0;
    profile.rotation.mode = RotationMode::QuarterTurn;
    profile.weights = Weights { sheet_area: 0.0, cut_length: 0.0, insertions: 1.0 };
    let a = rect_blank("a", 80.0, 40.0);
    let b = rect_blank("b", 80.0, 40.0);
    let result = nest(&[a.clone(), b.clone()], &[1, 1], &profile).unwrap();
    let report = nest_report(&result, &[a, b], &profile).unwrap();
    assert_eq!(report.insertions, 1, "parts should touch to minimize insertions");
}

#[test]
fn interlocking_right_triangles_share_slanted_common_cut() {
    // Two 100x80 right triangles cannot fit on a 120x100 sheet by AABB packing,
    // but interlocking 0° + 180° along the hypotenuse fits on 1 sheet with a slanted common cut.
    let tri = PartBlank {
        id: "tri".into(),
        material: "Steel".into(),
        thickness: 2.0,
        outer: vec![
            FlatPiece::Line(Vec2::new(0.0, 0.0), Vec2::new(100.0, 0.0)),
            FlatPiece::Line(Vec2::new(100.0, 0.0), Vec2::new(0.0, 80.0)),
            FlatPiece::Line(Vec2::new(0.0, 80.0), Vec2::new(0.0, 0.0)),
        ],
        inner: Vec::new(),
        bends: Vec::new(),
    };
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 120.0, height: 100.0, margin: 5.0 };
    profile.gap = 5.0;
    profile.kerf = 0.0;
    profile.rotation.mode = RotationMode::HalfTurn;
    let result = nest(std::slice::from_ref(&tri), &[2], &profile).unwrap();
    assert_eq!(result.sheets.len(), 1, "interlocking triangles fit on one sheet");
    let sheet = &result.sheets[0];
    let placed_blanks: Vec<PlacedBlank<'_>> = sheet.parts.iter().map(|p| PlacedBlank { blank: &tri, pose: p.pose }).collect();
    let layout = common_cuts(&placed_blanks, profile.kerf).unwrap();
    assert!(!layout.shared.is_empty(), "slanted hypotenuse must produce a shared cut");
    let shared_len: f64 = layout.shared.iter().map(|c| libm::hypot(c.to.x - c.from.x, c.to.y - c.from.y)).sum();
    let hyp = libm::hypot(100.0, 80.0);
    assert!((shared_len - hyp).abs() < 1e-6, "shared length {shared_len} vs hypotenuse {hyp}");
}

#[test]
fn hole_in_part_nesting_supports_rounded_rect_window() {
    // Outer 220x160 with a rounded-rectangle inner window (20..200 x 20..140, corner radius 10).
    let r = 10.0;
    let inner = vec![
        FlatPiece::Line(Vec2::new(20.0 + r, 20.0), Vec2::new(200.0 - r, 20.0)),
        FlatPiece::Arc { center: Vec2::new(200.0 - r, 20.0 + r), radius: r, start: -std::f64::consts::FRAC_PI_2, end: 0.0 },
        FlatPiece::Line(Vec2::new(200.0, 20.0 + r), Vec2::new(200.0, 140.0 - r)),
        FlatPiece::Arc { center: Vec2::new(200.0 - r, 140.0 - r), radius: r, start: 0.0, end: std::f64::consts::FRAC_PI_2 },
        FlatPiece::Line(Vec2::new(200.0 - r, 140.0), Vec2::new(20.0 + r, 140.0)),
        FlatPiece::Arc { center: Vec2::new(20.0 + r, 140.0 - r), radius: r, start: std::f64::consts::FRAC_PI_2, end: std::f64::consts::PI },
        FlatPiece::Line(Vec2::new(20.0, 140.0 - r), Vec2::new(20.0, 20.0 + r)),
        FlatPiece::Arc { center: Vec2::new(20.0 + r, 20.0 + r), radius: r, start: std::f64::consts::PI, end: 3.0 * std::f64::consts::FRAC_PI_2 },
    ];
    let frame = PartBlank { id: "frame".into(), material: "Steel".into(), thickness: 2.0, outer: rect_outer(220.0, 160.0), inner, bends: Vec::new() };
    let small = rect_blank("small", 100.0, 60.0);
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 240.0, height: 180.0, margin: 5.0 };
    profile.gap = 5.0;
    let result = nest(&[frame, small], &[1, 1], &profile).unwrap();
    assert_eq!(result.sheets.len(), 1, "small part nests inside the rounded-rectangle window");
}

#[test]
fn outer_contour_bridges_respect_max_outer_part_size() {
    let small = rect_blank("small", 50.0, 40.0);
    let big = rect_blank("big", 150.0, 100.0);
    let placed_blanks = [
        PlacedBlank { blank: &small, pose: Pose::identity() },
        PlacedBlank { blank: &big, pose: Pose { offset: Vec2::new(100.0, 0.0), angle_deg: 0.0, mirror: false } },
    ];
    let layout = common_cuts(&placed_blanks, 0.0).unwrap();
    let bridges = BridgesProfile {
        width: 2.0,
        spacing: 25.0,
        count: None,
        corner_clearance: 5.0,
        bend_clearance: 3.0,
        outer_contour: true,
        max_outer_part_size: Some(60.0),
    };
    let out = apply_bridges(&layout, &placed_blanks, &bridges).unwrap();
    assert!(out.bridges.iter().any(|b| b.parts == vec![0]), "small part gets outer bridges");
    assert!(out.bridges.iter().all(|b| b.parts != vec![1]), "big part is skipped by max_outer_part_size");
}

#[test]
fn compaction_tucks_part_into_l_shape_recess() {
    // L-shaped blank: 200x100 base with a 40x80 protruding tab on the right (total AABB 200x180).
    let l_pts = [
        Vec2::new(0.0, 0.0),
        Vec2::new(200.0, 0.0),
        Vec2::new(200.0, 180.0),
        Vec2::new(160.0, 180.0),
        Vec2::new(160.0, 100.0),
        Vec2::new(0.0, 100.0),
    ];
    let l_outer: Vec<FlatPiece> = (0..l_pts.len()).map(|i| FlatPiece::Line(l_pts[i], l_pts[(i + 1) % l_pts.len()])).collect();
    let l_part = PartBlank { id: "l_part".into(), material: "Steel".into(), thickness: 1.0, outer: l_outer, inner: Vec::new(), bends: Vec::new() };
    // A 120x60 rectangle fits cleanly into the 160x80 recess above the base without exceeding height 180.
    let small = rect_blank("small", 120.0, 60.0);
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 220.0, height: 200.0, margin: 5.0 };
    profile.gap = 5.0;
    profile.kerf = 0.0;
    let result = nest(&[l_part.clone(), small.clone()], &[1, 1], &profile).unwrap();
    assert_eq!(result.sheets.len(), 1, "small part must tuck into the L-shape recess and fit on one 220x200 sheet");
    let parts = [l_part, small];
    let mut max_y = 0.0f64;
    for placed in &result.sheets[0].parts {
        let [_, hi] = (PlacedBlank { blank: &parts[placed.part], pose: placed.pose }).bounds().unwrap();
        max_y = max_y.max(hi.y);
    }
    assert!(max_y <= 190.0, "expected tucked height <= 190 mm, got {max_y}");
}

#[test]
fn shallow_cw_arc_with_rounding_gap_keeps_tight_bounds_and_no_overlap() {
    use crate::edit::sheet_overlaps;
    // Large-radius shallow concave CW scallop on the top edge of a 200x50 plate (CCW outer loop).
    // Center at (100, 50 + sqrt(500^2 - 100^2)), radius 500: passes through (0, 50) and (200, 50),
    // dipping down to y ≈ 39.9 at x=100.
    // DXF stores arcs CCW, so start is at (0, 50) (-101.5°) and end is at (200, 50) (-78.5°).
    // Perturb both angles slightly to introduce a ~1e-3 mm endpoint gap (simulating DXF angle rounding).
    let r = 500.0;
    let cx = 100.0;
    let y_edge = 50.0;
    let cy = y_edge + (r * r - 100.0 * 100.0f64).sqrt();
    let y_mid = cy - r;
    let start_angle = libm::atan2(y_edge - cy, 0.0 - cx);
    let end_angle = libm::atan2(y_edge - cy, 200.0 - cx);
    let d_theta = 1e-3 / r;
    let arc_part = PartBlank {
        id: "shallow_arc".into(),
        material: "Steel".into(),
        thickness: 1.0,
        outer: vec![
            line((0.0, 0.0), (200.0, 0.0)),
            line((200.0, 0.0), (200.0, y_edge)),
            FlatPiece::Arc { center: Vec2::new(cx, cy), radius: r, start: start_angle + d_theta, end: end_angle + d_theta },
            line((0.0, y_edge), (0.0, 0.0)),
        ],
        inner: Vec::new(),
        bends: Vec::new(),
    };
    let loop_ = outline_loop(&arc_part, &Pose::identity()).unwrap();
    let arc_seg = loop_.arc(2).expect("arc must be preserved at index 2");
    assert!(!arc_seg.ccw, "shallow CW arc must stay oriented CW, got ccw={}", arc_seg.ccw);
    // Verify the arc bulge dips down near y_mid ≈ 39.9 rather than wrapping the full circle up to y ≈ 1040.
    let mid_inside = loop_.winding(Vec2::new(100.0, y_mid - 1.0)) != 0;
    let mid_outside = loop_.winding(Vec2::new(100.0, y_mid + 1.0)) == 0;
    assert!(mid_inside && mid_outside, "concave CW arc bulge must be preserved (y_mid={y_mid:.3})");

    let [lo, hi] = (PlacedBlank { blank: &arc_part, pose: Pose::identity() }).bounds().unwrap();
    assert!((lo.x - 0.0).abs() < 0.01 && (hi.x - 200.0).abs() < 0.01, "x bounds: {lo:?}..{hi:?}");
    assert!((lo.y - 0.0).abs() < 0.01, "y min: {lo:?}");
    assert!((hi.y - y_edge).abs() < 0.05, "tight y max should be ~50 (not ~1040), got {}", hi.y);

    let neighbor = rect_blank("neighbor", 100.0, 50.0);
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 500.0, height: 300.0, margin: 10.0 };
    profile.gap = 5.0;
    profile.kerf = 0.0;
    let parts = [arc_part, neighbor];
    let result = nest(&parts, &[1, 1], &profile).unwrap();
    assert_eq!(result.sheets.len(), 1);
    assert!(sheet_overlaps(&result.sheets[0], &parts, &profile).is_empty());
}

#[test]
fn hit_test_and_sheet_overlaps_respect_windows_and_margins() {
    use crate::edit::{hit_test_part, sheet_overlaps};
    let frame = windowed_blank("frame", 200.0, 200.0, vec![FlatPiece::Circle { center: Vec2::new(100.0, 100.0), radius: 60.0 }]);
    let insert = rect_blank("insert", 40.0, 40.0);
    let parts = [frame, insert];
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 400.0, height: 400.0, margin: 10.0 };
    let at = |x: f64, y: f64| Pose { offset: Vec2::new(x, y), angle_deg: 0.0, mirror: false };

    let sheet = SheetNest {
        parts: vec![PlacedPart { part: 0, pose: at(20.0, 20.0) }, PlacedPart { part: 1, pose: at(100.0, 100.0) }],
        bridges: Vec::new(),
        suppressed_bridges: Vec::new(),
    };
    assert_eq!(hit_test_part(&sheet, &parts, Vec2::new(120.0, 120.0)), Some(1));
    assert_eq!(hit_test_part(&sheet, &parts, Vec2::new(30.0, 30.0)), Some(0));
    assert_eq!(hit_test_part(&sheet, &parts, Vec2::new(350.0, 350.0)), None);
    assert!(sheet_overlaps(&sheet, &parts, &profile).is_empty(), "part strictly inside window must not overlap");

    // Out-of-margin detection.
    let outside = SheetNest { parts: vec![PlacedPart { part: 1, pose: at(5.0, 50.0) }], bridges: Vec::new(), suppressed_bridges: Vec::new() };
    assert_eq!(sheet_overlaps(&outside, &parts, &profile), vec![0]);

    // Overlapping parts.
    let overlapping = SheetNest {
        parts: vec![PlacedPart { part: 1, pose: at(50.0, 50.0) }, PlacedPart { part: 1, pose: at(70.0, 60.0) }],
        bridges: Vec::new(),
        suppressed_bridges: Vec::new(),
    };
    assert_eq!(sheet_overlaps(&overlapping, &parts, &profile), vec![0, 1]);

    // Touching parts do not overlap.
    let touching = SheetNest {
        parts: vec![PlacedPart { part: 1, pose: at(50.0, 50.0) }, PlacedPart { part: 1, pose: at(90.0, 50.0) }],
        bridges: Vec::new(),
        suppressed_bridges: Vec::new(),
    };
    assert!(sheet_overlaps(&touching, &parts, &profile).is_empty());
}

#[test]
fn snap_drag_offset_snaps_to_margin_gap_and_kerf() {
    use crate::edit::snap_drag_offset;
    let r = rect_blank("r", 100.0, 50.0);
    let parts = [r];
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 500.0, height: 300.0, margin: 10.0 };
    profile.gap = 5.0;
    profile.kerf = 0.2;
    let at = |x: f64, y: f64| Pose { offset: Vec2::new(x, y), angle_deg: 0.0, mirror: false };

    let sheet = SheetNest {
        parts: vec![PlacedPart { part: 0, pose: at(20.0, 20.0) }, PlacedPart { part: 0, pose: at(200.0, 20.0) }],
        bridges: Vec::new(),
        suppressed_bridges: Vec::new(),
    };
    // Snap moving part (index 1) left edge to sheet margin x=10 and bottom edge to margin y=10.
    let snapped_margin = snap_drag_offset(&sheet, &parts, &profile, 1, Vec2::new(11.5, 11.2), 3.0);
    close(snapped_margin.x, 10.0);
    close(snapped_margin.y, 10.0);

    // Snap moving part left edge to neighbor right edge (120) + gap (5) = 125.
    let snapped_gap = snap_drag_offset(&sheet, &parts, &profile, 1, Vec2::new(126.5, 22.0), 3.0);
    close(snapped_gap.x, 125.0);

    // Snap moving part left edge to neighbor right edge (120) + kerf (0.2) = 120.2.
    let snapped_kerf = snap_drag_offset(&sheet, &parts, &profile, 1, Vec2::new(120.5, 20.0), 2.0);
    close(snapped_kerf.x, 120.2);

    // Snap moving part bottom edge to neighbor top edge (70) + kerf (0.2) = 70.2.
    let snapped_kerf_y = snap_drag_offset(&sheet, &parts, &profile, 1, Vec2::new(20.0, 70.5), 2.0);
    close(snapped_kerf_y.y, 70.2);
}

#[test]
fn rotate_mirror_and_remove_part_preserve_invariants() {
    use crate::edit::{clear_part_bridges, mirror_part_in_place, remove_part_from_sheet, rotate_part_in_place};
    // Asymmetric L-ish triangle so rotation and mirror move the origin significantly.
    let tri = PartBlank {
        id: "tri".into(),
        material: "Steel".into(),
        thickness: 1.0,
        outer: vec![line((0.0, 0.0), (100.0, 0.0)), line((100.0, 0.0), (20.0, 60.0)), line((20.0, 60.0), (0.0, 0.0))],
        inner: Vec::new(),
        bends: Vec::new(),
    };
    let pose = Pose { offset: Vec2::new(50.0, 30.0), angle_deg: 10.0, mirror: false };
    let center = |p: Pose| {
        let [lo, hi] = (PlacedBlank { blank: &tri, pose: p }).bounds().unwrap();
        Vec2::new(0.5 * (lo.x + hi.x), 0.5 * (lo.y + hi.y))
    };
    let c0 = center(pose);

    let rot = rotate_part_in_place(&tri, pose, -30.0).unwrap();
    close(rot.angle_deg, 340.0);
    let c_rot = center(rot);
    close(c_rot.x, c0.x);
    close(c_rot.y, c0.y);

    let mir = mirror_part_in_place(&tri, pose).unwrap();
    assert!(mir.mirror);
    let c_mir = center(mir);
    close(c_mir.x, c0.x);
    close(c_mir.y, c0.y);

    let mut sheet = SheetNest {
        parts: vec![PlacedPart { part: 0, pose }, PlacedPart { part: 0, pose }, PlacedPart { part: 0, pose }],
        bridges: vec![
            Bridge { from: Vec2::new(0.0, 0.0), to: Vec2::new(2.0, 0.0), parts: vec![0, 1] },
            Bridge { from: Vec2::new(10.0, 0.0), to: Vec2::new(12.0, 0.0), parts: vec![0, 2] },
            Bridge { from: Vec2::new(20.0, 0.0), to: Vec2::new(22.0, 0.0), parts: vec![2] },
        ],
        suppressed_bridges: vec![
            Bridge { from: Vec2::new(5.0, 0.0), to: Vec2::new(7.0, 0.0), parts: vec![1] },
            Bridge { from: Vec2::new(15.0, 0.0), to: Vec2::new(17.0, 0.0), parts: vec![2] },
        ],
    };
    assert!(remove_part_from_sheet(&mut sheet, 1).is_some());
    assert_eq!(sheet.parts.len(), 2);
    assert_eq!(sheet.bridges.len(), 2);
    assert_eq!(sheet.bridges[0].parts, vec![0, 1]);
    assert_eq!(sheet.bridges[1].parts, vec![1]);
    assert_eq!(sheet.suppressed_bridges.len(), 1);
    assert_eq!(sheet.suppressed_bridges[0].parts, vec![1]);

    clear_part_bridges(&mut sheet, 1);
    assert!(sheet.bridges.is_empty());
    assert!(sheet.suppressed_bridges.is_empty());
}

#[test]
fn manual_bridges_and_suppressed_auto_bridges_round_trip() {
    use crate::edit::{find_bridge_at, recompute_sheet_edit, remove_bridge_from_sheet, try_add_manual_bridge};
    let mut blank = rect_blank("bent", 100.0, 60.0);
    blank.bends = vec![bend_line((50.0, 0.0), (50.0, 60.0))];
    let parts = [blank];
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 300.0, height: 200.0, margin: 10.0 };
    profile.gap = 0.0;
    profile.kerf = 0.0;
    profile.bridges = BridgesProfile {
        width: 2.0,
        spacing: 200.0,
        count: None,
        corner_clearance: 10.0,
        bend_clearance: 5.0,
        outer_contour: true,
        max_outer_part_size: None,
    };
    let at = |x: f64, y: f64| Pose { offset: Vec2::new(x, y), angle_deg: 0.0, mirror: false };

    let mut result = NestResult {
        sheets: vec![SheetNest { parts: vec![PlacedPart { part: 0, pose: at(10.0, 10.0) }], bridges: Vec::new(), suppressed_bridges: Vec::new() }],
    };
    let (layout0, report0) = recompute_sheet_edit(&result, &parts, &profile, 0).unwrap();
    assert!(!layout0.bridges.is_empty());
    assert_eq!(report0.bridges, layout0.bridges.len());

    // Reject manual bridge violating corner clearance (near x=10).
    let err_corner = try_add_manual_bridge(&result.sheets[0], &parts, &profile, &layout0, Vec2::new(15.0, 10.0), 5.0).unwrap_err();
    assert!(err_corner.contains("corner"), "{err_corner}");

    // Reject manual bridge violating bend clearance (near x=60).
    let err_bend = try_add_manual_bridge(&result.sheets[0], &parts, &profile, &layout0, Vec2::new(62.0, 10.0), 5.0).unwrap_err();
    assert!(err_bend.contains("bend"), "{err_bend}");

    // Suppress all auto bridges on the bottom edge and verify the continuous 100 mm cut line is restored.
    let bottom_autos: Vec<Bridge> =
        layout0.bridges.iter().filter(|b| (b.from.y - 10.0).abs() < 1e-6 && (b.to.y - 10.0).abs() < 1e-6).cloned().collect();
    assert!(!bottom_autos.is_empty(), "bottom edge must have at least one auto bridge");
    let first_idx = layout0.bridges.iter().position(|b| (b.from.y - 10.0).abs() < 1e-6 && (b.to.y - 10.0).abs() < 1e-6).unwrap();
    let mid_auto = Vec2::new(0.5 * (bottom_autos[0].from.x + bottom_autos[0].to.x), 0.5 * (bottom_autos[0].from.y + bottom_autos[0].to.y));
    assert_eq!(find_bridge_at(&layout0, mid_auto, 2.0), Some(first_idx));

    for auto in &bottom_autos {
        remove_bridge_from_sheet(&mut result.sheets[0], auto);
    }
    assert_eq!(result.sheets[0].suppressed_bridges.len(), bottom_autos.len());
    let (layout1, _) = recompute_sheet_edit(&result, &parts, &profile, 0).unwrap();
    for auto in &bottom_autos {
        assert!(
            layout1.bridges.iter().all(|b| libm::hypot(b.from.x - auto.from.x, b.from.y - auto.from.y) > 1.0),
            "suppressed auto bridge must not be emitted"
        );
    }
    let bottom_cut_len: f64 = layout1.parts[0]
        .outer
        .iter()
        .filter_map(|p| match p {
            FlatPiece::Line(a, b) if (a.y - 10.0).abs() < 1e-6 && (b.y - 10.0).abs() < 1e-6 => Some(libm::hypot(b.x - a.x, b.y - a.y)),
            _ => None,
        })
        .sum();
    close(bottom_cut_len, 100.0);

    // Add a valid manual bridge on the bottom edge (at x=35, well away from corner x=10 and bend x=60).
    let manual = try_add_manual_bridge(&result.sheets[0], &parts, &profile, &layout1, Vec2::new(35.0, 10.0), 5.0).unwrap();
    assert_eq!(manual.parts, vec![0]);
    close(0.5 * (manual.from.x + manual.to.x), 35.0);
    result.sheets[0].bridges.push(manual.clone());

    let (layout2, report2) = recompute_sheet_edit(&result, &parts, &profile, 0).unwrap();
    assert!(find_bridge_at(&layout2, Vec2::new(35.0, 10.0), 1.0).is_some());
    assert_eq!(report2.bridges, layout2.bridges.len());
    let bottom_cut_len_with_manual: f64 = layout2.parts[0]
        .outer
        .iter()
        .filter_map(|p| match p {
            FlatPiece::Line(a, b) if (a.y - 10.0).abs() < 1e-6 && (b.y - 10.0).abs() < 1e-6 => Some(libm::hypot(b.x - a.x, b.y - a.y)),
            _ => None,
        })
        .sum();
    close(bottom_cut_len_with_manual, 98.0);

    // Removing the manual bridge removes it from `sheet.bridges` and restores the cut line.
    remove_bridge_from_sheet(&mut result.sheets[0], &manual);
    assert!(result.sheets[0].bridges.is_empty());
    let (layout3, _) = recompute_sheet_edit(&result, &parts, &profile, 0).unwrap();
    let bottom_cut_len_restored: f64 = layout3.parts[0]
        .outer
        .iter()
        .filter_map(|p| match p {
            FlatPiece::Line(a, b) if (a.y - 10.0).abs() < 1e-6 && (b.y - 10.0).abs() < 1e-6 => Some(libm::hypot(b.x - a.x, b.y - a.y)),
            _ => None,
        })
        .sum();
    close(bottom_cut_len_restored, 100.0);

    // Explicit 1-part manual bridge works even when auto bridges are disabled (`width = 0.0`, `outer_contour = false`).
    let mut manual_only_profile = profile.clone();
    manual_only_profile.bridges.width = 0.0;
    manual_only_profile.bridges.outer_contour = false;
    let mut manual_only_sheet =
        SheetNest { parts: vec![PlacedPart { part: 0, pose: at(10.0, 10.0) }], bridges: vec![manual.clone()], suppressed_bridges: Vec::new() };
    let manual_only_layout = sheet_cut_layout(&manual_only_sheet, &parts, &manual_only_profile).unwrap();
    assert_eq!(manual_only_layout.bridges.len(), 1);
    let bottom_cut_len_manual_only: f64 = manual_only_layout.parts[0]
        .outer
        .iter()
        .filter_map(|p| match p {
            FlatPiece::Line(a, b) if (a.y - 10.0).abs() < 1e-6 && (b.y - 10.0).abs() < 1e-6 => Some(libm::hypot(b.x - a.x, b.y - a.y)),
            _ => None,
        })
        .sum();
    close(bottom_cut_len_manual_only, 98.0);

    // Explicit manual bridge overlapping an auto bridge position prevents a duplicate auto bridge.
    manual_only_sheet.bridges = vec![bottom_autos[0].clone()];
    let dedup_layout = sheet_cut_layout(&manual_only_sheet, &parts, &profile).unwrap();
    let mid_first = Vec2::new(0.5 * (bottom_autos[0].from.x + bottom_autos[0].to.x), 0.5 * (bottom_autos[0].from.y + bottom_autos[0].to.y));
    let matching_at_mid = dedup_layout
        .bridges
        .iter()
        .filter(|b| {
            let m = Vec2::new(0.5 * (b.from.x + b.to.x), 0.5 * (b.from.y + b.to.y));
            libm::hypot(m.x - mid_first.x, m.y - mid_first.y) < 0.5
        })
        .count();
    assert_eq!(matching_at_mid, 1, "explicit bridge must suppress duplicate auto bridge on the same span");
}

#[test]
fn saved_nest_layout_round_trips_and_validates_version() {
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 1000.0, height: 500.0, margin: 10.0 };
    profile.gap = 3.0;
    profile.kerf = 0.2;
    profile.bridges.width = 2.0;
    profile.bridges.spacing = 100.0;
    profile.bridges.outer_contour = true;

    let part_a = rect_blank("a", 100.0, 50.0);
    let manual = Bridge { from: Vec2::new(40.0, 10.0), to: Vec2::new(42.0, 10.0), parts: vec![0] };
    let suppressed = Bridge { from: Vec2::new(80.0, 60.0), to: Vec2::new(82.0, 60.0), parts: vec![0] };
    let layout = SavedNestLayout {
        version: NEST_LAYOUT_VERSION,
        profile,
        groups: vec![SavedNestGroup {
            material: "Steel".into(),
            thickness: 2.0,
            parts: vec![part_a],
            result: NestResult {
                sheets: vec![SheetNest {
                    parts: vec![PlacedPart { part: 0, pose: Pose { offset: Vec2::new(10.0, 10.0), angle_deg: 90.0, mirror: true } }],
                    bridges: vec![manual],
                    suppressed_bridges: vec![suppressed],
                }],
            },
        }],
    };

    let dir = std::env::temp_dir().join(format!("mcadr-nest-layout-test-{}", std::process::id()));
    let path = dir.join("layout.json");
    save_nest_layout(&layout, &path).unwrap();
    let loaded = load_nest_layout(&path).unwrap();
    assert_eq!(loaded, layout);

    // Omitting `bridges` and `suppressed_bridges` defaults both to empty.
    let raw = std::fs::read_to_string(&path).unwrap();
    let mut value: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let sheet_obj = value["groups"][0]["result"]["sheets"][0].as_object_mut().unwrap();
    sheet_obj.remove("bridges");
    sheet_obj.remove("suppressed_bridges");
    std::fs::write(&path, serde_json::to_string_pretty(&value).unwrap()).unwrap();
    let loaded_defaults = load_nest_layout(&path).unwrap();
    assert!(loaded_defaults.groups[0].result.sheets[0].bridges.is_empty());
    assert!(loaded_defaults.groups[0].result.sheets[0].suppressed_bridges.is_empty());

    // Unsupported version is rejected.
    value["version"] = serde_json::json!(NEST_LAYOUT_VERSION + 1);
    std::fs::write(&path, serde_json::to_string_pretty(&value).unwrap()).unwrap();
    let err = load_nest_layout(&path).unwrap_err();
    assert!(err.contains("version"), "{err}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn find_free_position_tries_neighbors_then_grid() {
    let parts = [rect_blank("r", 100.0, 60.0)];
    let mut profile = minimal();
    profile.sheet = SheetProfile { width: 500.0, height: 300.0, margin: 10.0 };
    profile.gap = 5.0;
    let at = |x: f64, y: f64| Pose { offset: Vec2::new(x, y), angle_deg: 0.0, mirror: false };

    let orig = at(120.0, 80.0);
    let orig_bounds = [Vec2::new(120.0, 80.0), Vec2::new(220.0, 140.0)];
    let mut sheet = SheetNest { parts: vec![PlacedPart { part: 0, pose: orig }], bridges: Vec::new(), suppressed_bridges: Vec::new() };

    // Right neighbor is free: placed at x = 120 + 100 + 5 = 225, y = 80.
    let right = find_free_position(&sheet, &parts, &profile, 0, orig, Some(orig_bounds));
    close(right.offset.x, 225.0);
    close(right.offset.y, 80.0);
    sheet.parts.push(PlacedPart { part: 0, pose: right });
    assert!(sheet_overlaps(&sheet, &parts, &profile).is_empty());

    // Right is now blocked: falls back to above (x = 120, y = 80 + 60 + 5 = 145).
    let above = find_free_position(&sheet, &parts, &profile, 0, orig, Some(orig_bounds));
    close(above.offset.x, 120.0);
    close(above.offset.y, 145.0);
    sheet.parts.push(PlacedPart { part: 0, pose: above });
    assert!(sheet_overlaps(&sheet, &parts, &profile).is_empty());

    // Block left and below as well: falls back to bottom-left grid spot (10, 10).
    let left = at(15.0, 80.0);
    let below = at(120.0, 15.0);
    sheet.parts.push(PlacedPart { part: 0, pose: left });
    sheet.parts.push(PlacedPart { part: 0, pose: below });
    let grid = find_free_position(&sheet, &parts, &profile, 0, orig, Some(orig_bounds));
    close(grid.offset.x, 10.0);
    close(grid.offset.y, 10.0);
    sheet.parts.push(PlacedPart { part: 0, pose: grid });
    assert!(sheet_overlaps(&sheet, &parts, &profile).is_empty());

    // Without `near_bounds`, scans grid directly and picks the next free cell.
    let mut small_profile = profile.clone();
    small_profile.sheet = SheetProfile { width: 230.0, height: 150.0, margin: 10.0 };
    let full_sheet = SheetNest {
        parts: vec![
            PlacedPart { part: 0, pose: at(10.0, 10.0) },
            PlacedPart { part: 0, pose: at(115.0, 10.0) },
            PlacedPart { part: 0, pose: at(10.0, 75.0) },
            PlacedPart { part: 0, pose: at(115.0, 75.0) },
        ],
        bridges: Vec::new(),
        suppressed_bridges: Vec::new(),
    };
    let fallback = find_free_position(&full_sheet, &parts, &small_profile, 0, at(10.0, 10.0), Some([Vec2::new(10.0, 10.0), Vec2::new(110.0, 70.0)]));
    // Shifted right by 105, clamped within [10, 220 - 100 = 120].
    close(fallback.offset.x, 115.0);
    close(fallback.offset.y, 10.0);
}
