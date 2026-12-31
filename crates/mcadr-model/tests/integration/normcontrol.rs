//! Norm-control checks for technical requirements, letter links and leader intersections.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use mcadr_model::Session;
use mcadr_model::drawing::automation::NormcontrolIssue;
use mcadr_model::drawing::dimensions::DimensionView;
use mcadr_model::drawing::{DrawingPage, STANDARD_KEY};
use serde_json::{Value, json};

fn run(s: &mut Session, cmd: &str, p: Value) -> Value {
    s.execute(cmd, &p).unwrap_or_else(|e| panic!("{cmd}: {e}"))
}

fn single_view_plate() -> Session {
    let mut s = Session::default();
    run(
        &mut s,
        "add",
        json!({
            "name": "plate", "op": "prism",
            "polygon": [[0, 0], [100, 0], [100, 50], [0, 50]], "z0": 0, "z1": 5
        }),
    );
    run(
        &mut s,
        "add",
        json!({
            "name": "drawing", "op": "drawing_sheet", "inputs": ["plate"],
            "standard": "ESKD", "format": "A3", "orientation": "landscape"
        }),
    );
    s
}

fn page(s: &Session) -> DrawingPage {
    s.drawing_pages().unwrap().0.into_iter().find(|p| p.name == "drawing").unwrap()
}

fn check(s: &mut Session) -> Value {
    run(s, "check_drawing_normcontrol", json!({"sheet": "drawing"}))
}

fn set_tt(s: &mut Session, lines: &[&str]) {
    run(s, "set_technical_requirements", json!({"sheet": "drawing", "lines": lines}));
}

fn set_automation_flag(s: &mut Session, key: &str, value: bool) {
    let ix = s.graph().find("drawing").unwrap() as usize;
    let mut standard = s.graph().nodes()[ix].metadata[STANDARD_KEY].clone();
    standard["automation"][key] = json!(value);
    run(
        s,
        "edit_metadata",
        json!({
            "name": "drawing", "target": "feature", "set": {STANDARD_KEY: standard}
        }),
    );
}

fn linear_dimension(s: &Session, reference: bool, note: Option<&str>) -> Value {
    let p = page(s);
    let view = p.views[0].key();
    let geom = &p.dimension_views[&view];
    let targets: Vec<_> = geom.targets(mcadr_drawing::dimension::LinearDirection::Horizontal).collect();
    let (first, second) = targets
        .iter()
        .enumerate()
        .find_map(|(i, (id_a, kind_a, points_a))| {
            targets
                .iter()
                .skip(i + 1)
                .find_map(|(id_b, kind_b, points_b)| ((points_a[0][0] - points_b[0][0]).abs() > 1e-6).then_some(((*id_a, *kind_a), (*id_b, *kind_b))))
        })
        .expect("two distinct horizontal contour anchors");
    let anchor = |(id, kind): (mcadr_brep::TopoId, mcadr_model::drawing::dimensions::AnchorKind)| json!({"id": format!("{id:?}"), "kind": serde_json::to_value(kind).unwrap()});
    let mut dimension = json!({
        "view": serde_json::to_value(view).unwrap(),
        "anchors": [anchor(first), anchor(second)],
        "direction": "horizontal",
        "placement": [150.0, 150.0],
        "reference": reference
    });
    if let Some(note) = note {
        dimension["note"] = json!(note);
    }
    dimension
}

fn add_dimension(s: &mut Session, reference: bool, note: Option<&str>) {
    let dimension = linear_dimension(s, reference, note);
    run(s, "add_drawing_dimension", json!({"sheet": "drawing", "dimension": dimension}));
}

fn point_leader(view: DimensionView, tip: [f64; 2], placement: [f64; 2], shelf_side: &str, text: &str) -> Value {
    json!({
        "view": serde_json::to_value(view).unwrap(),
        "tips": [{"target": {"kind": "point", "point": tip}}],
        "kind": "note",
        "text_above": [text],
        "placement": placement,
        "shelf_side": shelf_side
    })
}

fn issue_kinds(report: &Value) -> Vec<&str> {
    report["issues"].as_array().unwrap().iter().map(|issue| issue["kind"].as_str().unwrap()).collect()
}

#[test]
fn normcontrol_syncs_reference_and_controlled_marks_with_tt() {
    // One plain note for all-reference drawings is normal without sheet stars.
    let mut s = single_view_plate();
    set_tt(&mut s, &["Размеры для справок."]);
    assert_eq!(check(&mut s)["issues"], json!([]));

    // Partial references require a `*` note.
    add_dimension(&mut s, true, None);
    let report = check(&mut s);
    assert_eq!(issue_kinds(&report), ["missing_reference_note"]);
    set_tt(&mut s, &["* Размеры для справок."]);
    assert_eq!(check(&mut s)["issues"], json!([]));

    // A `*` note without reference dimensions is dangling.
    let mut s = single_view_plate();
    set_tt(&mut s, &["1. *Размеры для справок."]);
    assert_eq!(issue_kinds(&check(&mut s)), ["dangling_reference_note"]);

    // Controlled suffix `**` requires its note, and the tooling phrase is recognized.
    let mut s = single_view_plate();
    add_dimension(&mut s, false, Some("**"));
    assert_eq!(issue_kinds(&check(&mut s)), ["missing_controlled_note"]);
    set_tt(&mut s, &["** Размеры, обеспечиваемые инструментом."]);
    assert_eq!(check(&mut s)["issues"], json!([]));
    set_tt(&mut s, &["Размеры, обеспечиваемые инструментом."]);
    assert_eq!(check(&mut s)["issues"], json!([]));
    let mut s = single_view_plate();
    set_tt(&mut s, &["** Размеры, обеспечиваемые инструментом."]);
    assert_eq!(issue_kinds(&check(&mut s)), ["dangling_controlled_note"]);

    // Both checks can be disabled by the automation rule.
    let mut s = single_view_plate();
    add_dimension(&mut s, true, None);
    set_tt(&mut s, &["** Размеры, обеспечиваемые инструментом."]);
    set_automation_flag(&mut s, "tt_check_reference_sync", false);
    assert_eq!(check(&mut s)["issues"], json!([]));
}

#[test]
fn normcontrol_letter_links_match_leader_labels_and_ignore_standard_acronyms() {
    let mut s = single_view_plate();
    let p = page(&s);
    let view = p.views[0].key();
    let frame = p.sheet.frame;
    let right = frame.x + frame.w - 80.0;
    let top = frame.y + frame.h - 40.0;
    run(
        &mut s,
        "add_leader",
        json!({
            "sheet": "drawing",
            "leader": point_leader(view, [right - 50.0, top - 45.0], [right - 10.0, top], "right", "А")
        }),
    );
    run(
        &mut s,
        "add_leader",
        json!({
            "sheet": "drawing",
            "leader": point_leader(view, [right - 50.0, top - 90.0], [right - 10.0, top - 45.0], "right", "Пов. В")
        }),
    );
    set_tt(
        &mut s,
        &["1. Разрез А-А.", "2. Вид Б.", "3. Поверхность HRC не более 40, Ra 1.6, ГОСТ 2.316, СТП, МПа 12.", "4. Пов. Г.", "5. Поверхность В."],
    );
    let report = check(&mut s);
    let issues: Vec<NormcontrolIssue> = serde_json::from_value(report["issues"].clone()).unwrap();
    assert_eq!(
        issues,
        vec![
            NormcontrolIssue::DanglingLetterLink { letter: "Б".into(), line_index: 1 },
            NormcontrolIssue::DanglingLetterLink { letter: "Г".into(), line_index: 3 },
        ]
    );
    set_automation_flag(&mut s, "tt_check_letter_links", false);
    assert_eq!(check(&mut s)["issues"], json!([]));
}

#[test]
fn normcontrol_detects_leader_intersections_and_ignores_shared_tips() {
    let mut s = single_view_plate();
    let p = page(&s);
    let view = p.views[0].key();
    let frame = p.sheet.frame;
    let (x1, x2) = (frame.x + 25.0, frame.x + 55.0);
    let (y1, y2) = (frame.y + frame.h - 80.0, frame.y + frame.h - 40.0);
    run(
        &mut s,
        "add_leader",
        json!({
            "sheet": "drawing",
            "leader": point_leader(view, [x1, y1], [x2, y2], "right", "1")
        }),
    );
    run(
        &mut s,
        "add_leader",
        json!({
            "sheet": "drawing",
            "leader": point_leader(view, [x2, y1], [x1, y2], "left", "2")
        }),
    );
    let report = check(&mut s);
    let issues: Vec<NormcontrolIssue> = serde_json::from_value(report["issues"].clone()).unwrap();
    assert!(issues.contains(&NormcontrolIssue::LeaderIntersection { first_annotation: 0, second_annotation: 1 }), "{issues:?}");
    set_automation_flag(&mut s, "leader_check_intersections", false);
    assert_eq!(check(&mut s)["issues"], json!([]));

    // Parallel leaders and leaders sharing only a common tip do not intersect.
    let mut s = single_view_plate();
    let p = page(&s);
    let view = p.views[0].key();
    let frame = p.sheet.frame;
    let (x1, x2) = (frame.x + 25.0, frame.x + 55.0);
    let (y1, y2) = (frame.y + frame.h - 80.0, frame.y + frame.h - 40.0);
    for (tip, placement, side) in [([x1, y1], [x2, y2], "right"), ([x1 + 20.0, y1], [x2 + 20.0, y2], "right"), ([x1, y1], [x2, y1 + 20.0], "right")] {
        run(
            &mut s,
            "add_leader",
            json!({
                "sheet": "drawing",
                "leader": point_leader(view, tip, placement, side, "1")
            }),
        );
    }
    let report = check(&mut s);
    let issues: Vec<NormcontrolIssue> = serde_json::from_value(report["issues"].clone()).unwrap();
    assert!(!issues.iter().any(|issue| matches!(issue, NormcontrolIssue::LeaderIntersection { .. })), "{issues:?}");
}

#[test]
fn normcontrol_report_is_deterministic_on_rayon_thread_counts() {
    let scenario = || -> Value {
        let mut s = single_view_plate();
        let p = page(&s);
        let view = p.views[0].key();
        let frame = p.sheet.frame;
        let (x1, x2) = (frame.x + 25.0, frame.x + 55.0);
        let (y1, y2) = (frame.y + frame.h - 80.0, frame.y + frame.h - 40.0);
        add_dimension(&mut s, true, None);
        run(
            &mut s,
            "add_leader",
            json!({
                "sheet": "drawing",
                "leader": point_leader(view, [x1, y1], [x2, y2], "right", "А")
            }),
        );
        run(
            &mut s,
            "add_leader",
            json!({
                "sheet": "drawing",
                "leader": point_leader(view, [x2, y1], [x1, y2], "left", "Б")
            }),
        );
        set_tt(&mut s, &["1. Разрез Б-Б.", "2. Вид В."]);
        check(&mut s)
    };
    let run_thread = |threads: usize| {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
        pool.install(scenario)
    };
    let one = run_thread(1);
    assert!(!one["issues"].as_array().unwrap().is_empty());
    assert_eq!(run_thread(4), one);
    assert_eq!(run_thread(16), one);
}
