//! Norm-control checks for technical requirements, letter links and leader intersections.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use mcadr_drawing::dimension::{stroke_inside_rect, stroke_intersects_rect};
use mcadr_drawing::pdf::Geometry;
use mcadr_drawing::sheet::{DrawingAutomationSettings, DrawingElement};
use mcadr_model::Session;
use mcadr_model::drawing::automation::{NormcontrolIssue, suggest_leader_placement};
use mcadr_model::drawing::dimensions::DimensionView;
use mcadr_model::drawing::dimensions::LeaderAnnotation;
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
    assert_eq!(issue_kinds(&report), ["missing_reference_note", "all_dimensions_marked_reference"]);
    set_tt(&mut s, &["* Размеры для справок."]);
    assert_eq!(issue_kinds(&check(&mut s)), ["all_dimensions_marked_reference"]);
    add_dimension(&mut s, false, None);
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
    add_dimension(&mut s, false, None);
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
    set_automation_flag(&mut s, "leader_avoid_obstacles", false);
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

fn rect_overlap(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
}

fn leader_owned_rects(page: &DrawingPage, annotation: usize) -> Vec<[f64; 4]> {
    let hit = page.dimension_hits().iter().find(|hit| hit.annotation == annotation).unwrap_or_else(|| panic!("no hit for annotation {annotation}"));
    let mut rects = Vec::new();
    let text = &page.sheet.texts[hit.text];
    rects.push([text.anchor[0], text.anchor[1], text.width_mm, text.style.height_mm]);
    for stroke in &page.strokes[hit.strokes.clone()] {
        if stroke.element == DrawingElement::DimensionLine
            && let Geometry::Line { from, to } = stroke.geometry
            && from != to
            && from[1] == to[1]
        {
            rects.push([from[0].min(to[0]), from[1] - stroke.width_mm * 0.5, (to[0] - from[0]).abs(), stroke.width_mm]);
        }
    }
    rects
}

fn export_pdf_bytes(s: &mut Session, tag: &str) -> Vec<u8> {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("leader-avoid-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("sheet.pdf");
    run(s, "export_pdf", json!({"path": path.display().to_string()}));
    let bytes = std::fs::read(&path).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    bytes
}

#[test]
fn leader_avoidance_separates_a_dense_group_and_keeps_normcontrol_clean() {
    let mut s = single_view_plate();
    let p = page(&s);
    let view = p.views[0].key();
    let frame = p.sheet.frame;
    let placement = [frame.x + 55.0, frame.y + frame.h - 50.0];
    for (dy, text) in [(75.0, "1"), (90.0, "2")] {
        run(
            &mut s,
            "add_leader",
            json!({
                "sheet": "drawing",
                "leader": point_leader(view, [frame.x + 35.0, frame.y + frame.h - dy], placement, "right", text)
            }),
        );
    }
    let p = page(&s);
    assert_eq!(p.dimension_hits().len(), 2);
    let first = leader_owned_rects(&p, 0);
    let second = leader_owned_rects(&p, 1);
    assert!(!first.iter().any(|a| second.iter().any(|b| rect_overlap(*a, *b))), "{first:?} vs {second:?}");
    for hit in p.dimension_hits() {
        assert!(p.strokes[hit.strokes.clone()].iter().all(|stroke| stroke_inside_rect(*stroke, p.sheet.frame)));
    }
    let report = check(&mut s);
    let issues: Vec<NormcontrolIssue> = serde_json::from_value(report["issues"].clone()).unwrap();
    assert!(!issues.iter().any(|issue| matches!(issue, NormcontrolIssue::LeaderIntersection { .. })), "{issues:?}");
    let pdf = export_pdf_bytes(&mut s, "dense");
    assert!(pdf.starts_with(b"%PDF-"));
}

#[test]
fn leader_avoidance_moves_from_title_block_and_technical_requirements() {
    let mut s = single_view_plate();
    set_tt(&mut s, &["1. Неуказанные радиусы 4 мм.", "2. Острые кромки притупить.", "3. *=Размеры для справок."]);
    let p = page(&s);
    let view = p.views[0].key();
    let frame = p.sheet.frame;
    let title = p.title_block_rect.expect("title block");
    let title_rect = [title[0], title[1], title[2], title[3]];
    let tt_rects: Vec<[f64; 4]> = p.tech_req_rects.iter().map(|r| [r.x, r.y, r.w, r.h]).collect();
    assert!(!tt_rects.is_empty());
    let placement = [title[0] + title[2] - 5.0, title[1] + title[3] - 2.0];
    let leader = point_leader(view, [placement[0] - 30.0, placement[1] + 75.0], placement, "left", "А");
    let annotation: LeaderAnnotation = serde_json::from_value(leader.clone()).unwrap();
    let suggested = suggest_leader_placement(&p, &annotation, &DrawingAutomationSettings::default()).unwrap();
    assert_ne!(suggested, placement);
    run(&mut s, "add_leader", json!({"sheet": "drawing", "leader": leader}));
    let p = page(&s);
    assert_eq!(p.dimension_hits().len(), 1);
    let hit = &p.dimension_hits()[0];
    assert!(p.strokes[hit.strokes.clone()].iter().all(|stroke| stroke_inside_rect(*stroke, frame)));
    let rects = leader_owned_rects(&p, 0);
    for rect in &rects {
        assert!(!rect_overlap(*rect, title_rect), "leader overlaps title block: {rect:?}");
        for tt in &tt_rects {
            assert!(!rect_overlap(*rect, *tt), "leader overlaps TT: {rect:?} vs {tt:?}");
        }
    }
    for stroke in &p.strokes[hit.strokes.clone()] {
        assert!(stroke_inside_rect(*stroke, frame), "stroke leaves frame");
        assert!(
            !stroke_intersects_rect(*stroke, mcadr_drawing::sheet::SheetRect { x: title[0], y: title[1], w: title[2], h: title[3] }),
            "stroke intersects title block"
        );
    }
}

#[test]
fn disabling_leader_avoidance_restores_direct_placement_and_changes_pdf() {
    let setup = |avoid: bool| {
        let mut s = single_view_plate();
        if !avoid {
            set_automation_flag(&mut s, "leader_avoid_obstacles", false);
        }
        set_tt(&mut s, &["1. Неуказанные радиусы 4 мм.", "2. Острые кромки притупить."]);
        let p = page(&s);
        let view = p.views[0].key();
        let title = p.title_block_rect.expect("title block");
        let placement = [title[0] + title[2] - 5.0, title[1] + title[3] - 2.0];
        let leader = point_leader(view, [placement[0] - 30.0, placement[1] + 75.0], placement, "left", "А");
        run(&mut s, "add_leader", json!({"sheet": "drawing", "leader": leader}));
        let p = page(&s);
        let hit = &p.dimension_hits()[0];
        let text = &p.sheet.texts[hit.text];
        let anchor = text.anchor;
        let pdf = export_pdf_bytes(&mut s, if avoid { "avoid" } else { "direct" });
        (anchor, pdf)
    };
    let (avoided_anchor, avoided_pdf) = setup(true);
    let (direct_anchor, direct_pdf) = setup(false);
    assert_ne!(avoided_anchor, direct_anchor);
    assert_ne!(avoided_pdf, direct_pdf);
}

#[test]
fn leader_avoidance_pdf_is_deterministic_on_rayon_thread_counts() {
    let run_thread = |threads: usize| {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
        pool.install(|| {
            let mut s = single_view_plate();
            let p = page(&s);
            let view = p.views[0].key();
            let frame = p.sheet.frame;
            let placement = [frame.x + 55.0, frame.y + frame.h - 50.0];
            for (dy, text) in [(75.0, "1"), (90.0, "2")] {
                run(
                    &mut s,
                    "add_leader",
                    json!({
                        "sheet": "drawing",
                        "leader": point_leader(view, [frame.x + 35.0, frame.y + frame.h - dy], placement, "right", text)
                    }),
                );
            }
            export_pdf_bytes(&mut s, &format!("det-{threads}"))
        })
    };
    let one = run_thread(1);
    assert!(one.starts_with(b"%PDF-"));
    assert_eq!(run_thread(4), one);
    assert_eq!(run_thread(16), one);
}

#[test]
fn dimension_note_below_renders_second_row_in_pdf_and_is_deterministic() {
    let run_thread = |threads: usize, note_below: Option<&str>| {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
        pool.install(|| {
            let mut s = single_view_plate();
            let mut dimension = linear_dimension(&s, false, Some("прим."));
            if let Some(note_below) = note_below {
                dimension["note_below"] = json!(note_below);
            }
            run(&mut s, "add_drawing_dimension", json!({"sheet": "drawing", "dimension": dimension}));
            let p = page(&s);
            let hit = &p.dimension_hits()[0];
            let texts: Vec<String> = hit.texts().filter_map(|index| p.sheet.texts.get(index)).map(|text| text.text.clone()).collect();
            let pdf = export_pdf_bytes(&mut s, &format!("below-{threads}-{}", note_below.is_some()));
            (texts, pdf)
        })
    };
    let (plain_texts, plain_pdf) = run_thread(1, None);
    assert_eq!(plain_texts.len(), 1, "no note_below keeps one text row: {plain_texts:?}");
    let (one_texts, one_pdf) = run_thread(1, Some("Второй ряд"));
    assert_eq!(one_texts.len(), 2, "note_below adds a second placed text row: {one_texts:?}");
    assert_eq!(one_texts[1], "Второй ряд");
    assert!(one_pdf.starts_with(b"%PDF-"));
    assert_ne!(one_pdf, plain_pdf, "note_below changes the exported PDF");
    for threads in [4, 16] {
        let (texts, pdf) = run_thread(threads, Some("Второй ряд"));
        assert_eq!(texts, one_texts);
        assert_eq!(pdf, one_pdf, "note_below PDF is deterministic on {threads} threads");
    }
}

#[test]
fn legacy_dimension_json_without_note_below_deserializes() {
    let json = json!({
        "view": "front",
        "anchors": [
            {"id": "00000000000000000000000000000001", "kind": "vertex"},
            {"id": "00000000000000000000000000000002", "kind": "vertex"}
        ],
        "direction": "horizontal",
        "placement": [20.0, 10.0]
    });
    let dimension: mcadr_model::drawing::dimensions::DrawingDimension = serde_json::from_value(json).unwrap();
    assert_eq!(dimension.note, None);
    assert_eq!(dimension.note_below, None);
    let annotation = mcadr_model::drawing::dimensions::DrawingAnnotation::Linear(dimension);
    assert_eq!(annotation.note_below(), None);
}

#[test]
fn reference_dimension_sync_and_all_reference_mode_commands() {
    use mcadr_model::drawing::dimensions::{ALL_DIMENSIONS_REFERENCE_KEY, DrawingAnnotation};

    let mut s = single_view_plate();
    set_tt(&mut s, &["Острые кромки притупить."]);
    add_dimension(&mut s, true, None);
    add_dimension(&mut s, false, None);
    run(&mut s, "sync_reference_technical_requirements", json!({"sheet": "drawing"}));
    assert_eq!(page(&s).technical_requirements, vec!["Острые кромки притупить.".to_owned(), "* Размер для справок".to_owned()]);

    // Two references use the plural note.
    run(&mut s, "set_dimension_semantics", json!({"sheet": "drawing", "index": 1, "reference": true}));
    run(&mut s, "sync_reference_technical_requirements", json!({"sheet": "drawing"}));
    assert_eq!(page(&s).technical_requirements, vec!["Острые кромки притупить.".to_owned(), "* Размеры для справок".to_owned()]);

    // All-reference mode replaces the star note with the plain note and suppresses stars in rendering.
    run(&mut s, "set_all_dimensions_reference", json!({"sheet": "drawing", "all_dimensions_reference": true}));
    let sheet = s.graph().nodes()[s.graph().find("drawing").unwrap() as usize].metadata.clone();
    assert_eq!(sheet[ALL_DIMENSIONS_REFERENCE_KEY], json!(true));
    run(&mut s, "sync_reference_technical_requirements", json!({"sheet": "drawing"}));
    assert_eq!(page(&s).technical_requirements, vec!["Острые кромки притупить.".to_owned(), "Размеры для справок".to_owned()]);
    let p = page(&s);
    assert!(p.all_dimensions_reference);
    let texts: Vec<&str> = p.sheet.texts.iter().filter(|t| t.element == DrawingElement::DimensionText).map(|t| t.text.as_str()).collect();
    assert!(!texts.is_empty());
    assert!(texts.iter().all(|text| !text.trim_end().ends_with('*')), "all-reference mode must not draw stars: {texts:?}");
    assert!(p.sheet.texts.iter().any(|t| t.text.contains("Размеры для справок")));

    let report = check(&mut s);
    assert_eq!(report["issues"], json!([]), "{report}");

    // A star note or manually written star in all-reference mode is flagged.
    set_tt(&mut s, &["Размеры для справок.", "* Размеры для справок."]);
    let report = check(&mut s);
    assert!(issue_kinds(&report).contains(&"all_reference_mode_has_star"), "{report}");
    set_tt(&mut s, &["* Размеры для справок."]);
    let report = check(&mut s);
    let kinds = issue_kinds(&report);
    assert!(kinds.contains(&"missing_all_reference_note"), "{report}");
    assert!(kinds.contains(&"all_reference_mode_has_star"), "{report}");

    // Leaving all-reference mode keeps explicit references visible again.
    run(&mut s, "set_all_dimensions_reference", json!({"sheet": "drawing", "all_dimensions_reference": false}));
    let sheet = s.graph().nodes()[s.graph().find("drawing").unwrap() as usize].metadata.clone();
    assert!(!sheet.contains_key(ALL_DIMENSIONS_REFERENCE_KEY));
    let p = page(&s);
    assert!(!p.all_dimensions_reference);
    let annotation: DrawingAnnotation = p.annotations()[0].clone();
    assert_eq!(annotation.reference(), Some(true));
}

#[test]
fn special_qualifier_notes_sync_and_normcontrol() {
    let mut s = single_view_plate();
    add_dimension(&mut s, false, None);
    set_tt(&mut s, &["Пользовательский пункт."]);
    run(&mut s, "set_dimension_semantics", json!({"sheet": "drawing", "index": 0, "role": "overall", "qualifier": "tool_controlled"}));
    let p = page(&s);
    let annotation = &p.annotations()[0];
    assert_eq!(annotation.role(), Some(mcadr_drawing::dimension::DimensionRole::Overall));
    assert_eq!(annotation.qualifier(), Some(mcadr_drawing::dimension::DimensionQualifier::ToolControlled));
    run(&mut s, "sync_reference_technical_requirements", json!({"sheet": "drawing"}));
    let lines = page(&s).technical_requirements;
    assert_eq!(lines, vec!["Пользовательский пункт.".to_owned(), "* Размер обеспечивается инструментом".to_owned()]);
    assert_eq!(check(&mut s)["issues"], json!([]));

    // Missing and dangling tool-controlled notes.
    set_tt(&mut s, &["Пользовательский пункт."]);
    let report = check(&mut s);
    assert_eq!(issue_kinds(&report), vec!["missing_tool_controlled_note"]);
    run(&mut s, "set_dimension_semantics", json!({"sheet": "drawing", "index": 0, "qualifier": "fitting_allowance"}));
    let report = check(&mut s);
    assert_eq!(issue_kinds(&report), vec!["missing_fitting_allowance_note"]);
    run(&mut s, "sync_reference_technical_requirements", json!({"sheet": "drawing"}));
    assert_eq!(page(&s).technical_requirements, vec!["Пользовательский пункт.".to_owned(), "* Размер с припуском на пригонку".to_owned()]);
    run(&mut s, "set_dimension_semantics", json!({"sheet": "drawing", "index": 0, "qualifier": "none"}));
    set_tt(&mut s, &["* Размер с припуском на пригонку".to_owned().as_str()]);
    let report = check(&mut s);
    assert!(issue_kinds(&report).contains(&"dangling_fitting_allowance_note"), "{report}");

    // Approximate dimensions and reference dimensions must not carry tolerances.
    run(&mut s, "set_dimension_semantics", json!({"sheet": "drawing", "index": 0, "qualifier": "approximate", "reference": true}));
    set_tt(&mut s, &["* Размер для справок"]);
    // Attach tolerance through update_drawing_dimension (note edit).
    let previous = page(&s).annotations()[0].clone();
    let updated = previous.with_note(Some("±0,1".into()));
    run(&mut s, "update_drawing_dimension", json!({"sheet": "drawing", "previous": previous, "dimension": updated}));
    let report = check(&mut s);
    assert!(
        report["issues"].as_array().unwrap().iter().any(|issue| issue["kind"] == "reference_or_approx_has_tolerance" && issue["annotation"] == 0),
        "{report}"
    );
    set_automation_flag(&mut s, "dim_check_approx_no_tolerance", false);
    let report = check(&mut s);
    assert!(!issue_kinds(&report).contains(&"reference_or_approx_has_tolerance"), "{report}");
}

fn polygon_plate(points: &[[f64; 2]]) -> Session {
    let mut s = Session::default();
    run(
        &mut s,
        "add",
        json!({
            "name": "plate", "op": "prism", "polygon": points, "z0": 0, "z1": 5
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

fn linear_from_anchors(s: &mut Session, view: DimensionView, a: &Value, b: &Value, placement: [f64; 2]) {
    let dimension = json!({
        "view": serde_json::to_value(view).unwrap(),
        "anchors": [a, b],
        "direction": "horizontal",
        "placement": placement
    });
    run(s, "add_drawing_dimension", json!({"sheet": "drawing", "dimension": dimension}));
}

fn issues_of(report: &Value) -> Vec<NormcontrolIssue> {
    serde_json::from_value(report["issues"].clone()).unwrap()
}

fn all_horizontal_anchors(s: &Session) -> Vec<(Value, [f64; 2])> {
    let p = page(s);
    let view = p.views[0].key();
    p.dimension_views[&view].anchor_candidates().into_iter().map(|(anchor, point)| (serde_json::to_value(anchor).unwrap(), point)).collect()
}

#[test]
fn duplicate_dimensions_and_reference_repetition() {
    let mut s = single_view_plate();
    add_dimension(&mut s, false, None);
    add_dimension(&mut s, false, None);
    let issues = issues_of(&check(&mut s));
    assert!(
        issues.iter().any(|issue| matches!(issue, NormcontrolIssue::DuplicateDimension { first_annotation: 0, second_annotation: 1 })),
        "{issues:?}"
    );
    // A reference repetition is allowed.
    run(&mut s, "set_dimension_semantics", json!({"sheet": "drawing", "index": 0, "reference": true}));
    set_tt(&mut s, &["* Размер для справок"]);
    let issues = issues_of(&check(&mut s));
    assert!(!issues.iter().any(|issue| matches!(issue, NormcontrolIssue::DuplicateDimension { .. })), "{issues:?}");
    assert!(issues.is_empty(), "{issues:?}");
    // All-reference mode suppresses duplicate findings entirely.
    run(&mut s, "set_dimension_semantics", json!({"sheet": "drawing", "index": 0, "reference": false}));
    run(&mut s, "set_all_dimensions_reference", json!({"sheet": "drawing", "all_dimensions_reference": true}));
    set_tt(&mut s, &["Размеры для справок"]);
    let issues = issues_of(&check(&mut s));
    assert!(!issues.iter().any(|issue| matches!(issue, NormcontrolIssue::DuplicateDimension { .. })), "{issues:?}");
}

#[test]
fn closed_chain_requires_a_reference_link() {
    let mut s = polygon_plate(&[[0.0, 0.0], [40.0, 0.0], [40.0, 20.0], [100.0, 20.0], [100.0, 50.0], [0.0, 50.0]]);
    let p = page(&s);
    let view = p.views[0].key();
    let anchors = all_horizontal_anchors(&s);
    let find = |x: f64| anchors.iter().find(|(_, point)| (point[0] - x).abs() < 1e-6).unwrap().0.clone();
    let (a, b, c) = (find(0.0), find(40.0), find(100.0));
    linear_from_anchors(&mut s, view, &a, &b, [20.0, 170.0]);
    linear_from_anchors(&mut s, view, &b, &c, [70.0, 180.0]);
    linear_from_anchors(&mut s, view, &a, &c, [50.0, 190.0]);
    // The closing dimension is automatically marked reference; clear it to form a plain closed chain.
    for index in 0..3 {
        run(&mut s, "set_dimension_semantics", json!({"sheet": "drawing", "index": index, "reference": false}));
    }
    let issues = issues_of(&check(&mut s));
    assert!(
        issues.iter().any(|issue| matches!(
            issue,
            NormcontrolIssue::ClosedDimensionChain { direction: mcadr_drawing::dimension::LinearDirection::Horizontal, annotations, .. }
                if annotations == &vec![0, 1, 2]
        )),
        "{issues:?}"
    );
    // One reference link opens the chain.
    run(&mut s, "set_dimension_semantics", json!({"sheet": "drawing", "index": 1, "reference": true}));
    set_tt(&mut s, &["* Размер для справок"]);
    let issues = issues_of(&check(&mut s));
    assert!(!issues.iter().any(|issue| matches!(issue, NormcontrolIssue::ClosedDimensionChain { .. })), "{issues:?}");
    assert!(issues.is_empty(), "{issues:?}");
    // All-reference mode also disables the check.
    run(&mut s, "set_dimension_semantics", json!({"sheet": "drawing", "index": 1, "reference": false}));
    run(&mut s, "set_all_dimensions_reference", json!({"sheet": "drawing", "all_dimensions_reference": true}));
    set_tt(&mut s, &["Размеры для справок"]);
    let issues = issues_of(&check(&mut s));
    assert!(!issues.iter().any(|issue| matches!(issue, NormcontrolIssue::ClosedDimensionChain { .. })), "{issues:?}");
}

#[test]
fn machined_unmachined_rule_limits_one_non_reference_link_per_direction() {
    let mut s = single_view_plate();
    let p = page(&s);
    let view = p.views[0].key();
    let anchors = all_horizontal_anchors(&s);
    let pairs: Vec<(Value, Value)> = anchors
        .iter()
        .enumerate()
        .filter_map(|(i, (a, pa))| {
            anchors.iter().skip(i + 1).find(|(b, pb)| (pa[0] - pb[0]).abs() > 1e-6 && a != b).map(|(b, _)| (a.clone(), b.clone()))
        })
        .collect();
    let first = pairs[0].clone();
    let second = pairs
        .iter()
        .find(|(a, b)| {
            let used: Vec<&Value> = vec![&first.0, &first.1];
            !used.contains(&a) || !used.contains(&b)
        })
        .unwrap()
        .clone();
    linear_from_anchors(&mut s, view, &first.0, &first.1, [80.0, 160.0]);
    linear_from_anchors(&mut s, view, &second.0, &second.1, [120.0, 170.0]);
    run(&mut s, "set_dimension_semantics", json!({"sheet": "drawing", "index": 0, "surface_link": "machined_to_unmachined"}));
    let issues = issues_of(&check(&mut s));
    // One non-reference link is allowed.
    assert!(!issues.iter().any(|issue| matches!(issue, NormcontrolIssue::MachinedUnmachinedMultipleLinks { .. })), "{issues:?}");
    run(&mut s, "set_dimension_semantics", json!({"sheet": "drawing", "index": 1, "surface_link": "machined_to_unmachined"}));
    let issues = issues_of(&check(&mut s));
    assert!(
        issues.iter().any(|issue| matches!(
            issue,
            NormcontrolIssue::MachinedUnmachinedMultipleLinks { direction: mcadr_drawing::dimension::LinearDirection::Horizontal, annotations }
                if annotations == &vec![0, 1]
        )),
        "{issues:?}"
    );
    // A reference second link is an allowed repetition.
    run(&mut s, "set_dimension_semantics", json!({"sheet": "drawing", "index": 1, "reference": true}));
    set_tt(&mut s, &["* Размер для справок"]);
    let issues = issues_of(&check(&mut s));
    assert!(!issues.iter().any(|issue| matches!(issue, NormcontrolIssue::MachinedUnmachinedMultipleLinks { .. })), "{issues:?}");
    assert!(issues.is_empty(), "{issues:?}");
}

#[test]
fn tt_dimension_references_match_sheet_labels_without_false_positives() {
    let mut s = single_view_plate();
    add_dimension(&mut s, false, None);
    let p = page(&s);
    let label = p.dimension_label(0).unwrap().text.clone();
    let nominal = numeric_prefix(&label);
    set_tt(&mut s, &[format!("Размер {nominal}").as_str()]);
    let issues = issues_of(&check(&mut s));
    assert!(!issues.iter().any(|issue| matches!(issue, NormcontrolIssue::DanglingTtDimensionRef { .. })), "{issues:?}");
    set_tt(&mut s, &["Размер 12,5", "Размеры 10 и 20*", "размера 77", "CRC 99"]);
    let issues = issues_of(&check(&mut s));
    let dangling: Vec<&NormcontrolIssue> = issues.iter().filter(|issue| matches!(issue, NormcontrolIssue::DanglingTtDimensionRef { .. })).collect();
    assert!(!dangling.is_empty(), "{issues:?}");
    assert!(issues.iter().any(|issue| matches!(issue, NormcontrolIssue::DanglingTtDimensionRef { value, .. } if value == "12,5")), "{issues:?}");
    // Standard phrases and ГОСТ numbers must not become dangling references.
    set_tt(&mut s, &["Размеры для справок.", "ГОСТ 2.307-2011", "1. Неуказанные радиусы 4 мм."]);
    let issues = issues_of(&check(&mut s));
    assert!(!issues.iter().any(|issue| matches!(issue, NormcontrolIssue::DanglingTtDimensionRef { .. })), "{issues:?}");
    // A diameter/radius token is checked against the corresponding label kind.
    set_tt(&mut s, &["Ø12"]);
    let issues = issues_of(&check(&mut s));
    assert!(issues.iter().any(|issue| matches!(issue, NormcontrolIssue::DanglingTtDimensionRef { value, .. } if value == "Ø12")), "{issues:?}");
}

fn numeric_prefix(label: &str) -> String {
    label.chars().skip_while(|c| !c.is_ascii_digit()).take_while(|c| c.is_ascii_digit() || matches!(c, ',' | '.')).collect()
}

#[test]
fn muting_normcontrol_issues_is_undoable_and_persistent_in_metadata() {
    use mcadr_model::drawing::dimensions::MUTED_NORMCONTROL_ISSUES_KEY;

    let mut s = single_view_plate();
    add_dimension(&mut s, false, None);
    add_dimension(&mut s, false, None);
    let report = check(&mut s);
    let issue: NormcontrolIssue = issues_of(&report).into_iter().find(|issue| matches!(issue, NormcontrolIssue::DuplicateDimension { .. })).unwrap();
    let key = issue.stable_key();
    assert_eq!(key, issue.clone().stable_key());
    assert!(!key.is_empty());
    run(&mut s, "mute_normcontrol_issue", json!({"sheet": "drawing", "key": key, "muted": true}));
    let report = check(&mut s);
    assert!(report["issues"].as_array().unwrap().iter().all(|issued| issued["kind"] != "duplicate_dimension"), "{report}");
    assert!(report["muted"].as_array().unwrap().iter().any(|issued| issued["kind"] == "duplicate_dimension"), "{report}");
    let metadata = s.graph().nodes()[s.graph().find("drawing").unwrap() as usize].metadata.clone();
    assert!(metadata[MUTED_NORMCONTROL_ISSUES_KEY].as_array().unwrap().iter().any(|value| value == &json!(key)));
    run(&mut s, "undo", json!({}));
    let report = check(&mut s);
    assert!(report["issues"].as_array().unwrap().iter().any(|issued| issued["kind"] == "duplicate_dimension"), "{report}");
    assert!(report.get("muted").is_none(), "{report}");
    let metadata = s.graph().nodes()[s.graph().find("drawing").unwrap() as usize].metadata.clone();
    assert!(!metadata.contains_key(MUTED_NORMCONTROL_ISSUES_KEY));
    run(&mut s, "redo", json!({}));
    let report = check(&mut s);
    assert!(report["issues"].as_array().unwrap().iter().all(|issued| issued["kind"] != "duplicate_dimension"), "{report}");
    assert!(report["muted"].as_array().unwrap().iter().any(|issued| issued["kind"] == "duplicate_dimension"), "{report}");
    run(&mut s, "clear_muted_normcontrol_issues", json!({"sheet": "drawing"}));
    let report = check(&mut s);
    assert!(report["issues"].as_array().unwrap().iter().any(|issued| issued["kind"] == "duplicate_dimension"), "{report}");
    assert!(report.get("muted").is_none(), "{report}");
    run(&mut s, "undo", json!({}));
    let report = check(&mut s);
    assert!(report["issues"].as_array().unwrap().iter().all(|issued| issued["kind"] != "duplicate_dimension"), "{report}");
    assert!(run_error(&mut s, "mute_normcontrol_issue", json!({"sheet": "drawing", "key": "  ", "muted": true})).is_some());
}

fn run_error(s: &mut Session, cmd: &str, p: Value) -> Option<String> {
    s.execute(cmd, &p).err()
}

#[test]
fn duplicate_dimensions_with_different_edge_anchors_and_same_projected_span() {
    let mut s = single_view_plate();
    let p = page(&s);
    let view = p.views[0].key();
    let anchors = all_horizontal_anchors(&s);
    let mut spans: std::collections::BTreeMap<(i64, i64), Vec<(Value, Value)>> = std::collections::BTreeMap::new();
    for (i, (a, pa)) in anchors.iter().enumerate() {
        for (b, pb) in anchors.iter().skip(i + 1) {
            let (x1, x2) = ((pa[0] * 1e6).round() as i64, (pb[0] * 1e6).round() as i64);
            if x1 == x2 || a == b {
                continue;
            }
            let key = if x1 < x2 { (x1, x2) } else { (x2, x1) };
            spans.entry(key).or_default().push((a.clone(), b.clone()));
        }
    }
    let pair = spans
        .into_values()
        .find_map(|pairs| {
            let first = pairs.first()?.clone();
            let second = pairs.iter().find(|other| *other != &first && other.0 != first.0 && other.1 != first.1).cloned()?;
            Some((first, second))
        })
        .expect("two horizontal edge anchors with the same projected span");
    linear_from_anchors(&mut s, view, &pair.0.0, &pair.0.1, [60.0, 150.0]);
    linear_from_anchors(&mut s, view, &pair.1.0, &pair.1.1, [60.0, 170.0]);
    let issues = issues_of(&check(&mut s));
    assert!(
        issues.iter().any(|issue| matches!(issue, NormcontrolIssue::DuplicateDimension { first_annotation: 0, second_annotation: 1 })),
        "{issues:?}"
    );
}

#[test]
fn centerline_axes_are_valid_dimension_supports_and_normcontrol_links_them() {
    use mcadr_model::drawing::dimensions::AnchorKind;

    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/hole_table_demo.json");
    let mut s = Session::default();
    run(&mut s, "open", json!({"path": path.display().to_string()}));
    let pages = s.drawing_pages().unwrap().0;
    let page = pages.iter().find(|page| page.name == "coordinate").expect("coordinate sheet");
    let sheet = page.name.clone();
    let (view, axes) = page
        .dimension_views
        .iter()
        .find_map(|(&view, geometry)| {
            let mut verticals: Vec<_> =
                geometry.centerline_axis_targets().filter(|(_, [a, b])| (a[0] - b[0]).abs() < 1e-9 && (a[1] - b[1]).abs() > 5.0).collect();
            verticals.sort_by(|a, b| a.1[0][0].total_cmp(&b.1[0][0]));
            (verticals.len() >= 3).then_some((view, verticals))
        })
        .expect("top view with at least three vertical axes");
    // Use three distinct axes.
    let mut chosen: Vec<_> = axes.iter().filter(|(_, [a, _])| a[0].is_finite()).collect();
    chosen.sort_by(|a, b| a.1[0][0].total_cmp(&b.1[0][0]));
    let distinct: Vec<_> = chosen.into_iter().fold(Vec::new(), |mut out: Vec<&(mcadr_brep::TopoId, [[f64; 2]; 2])>, axis| {
        if out.last().is_none_or(|last| (last.1[0][0] - axis.1[0][0]).abs() > 1e-6) {
            out.push(axis);
        }
        out
    });
    assert!(distinct.len() >= 3, "need three distinct vertical centerline axes");
    let axis_anchor =
        |axis: &(mcadr_brep::TopoId, [[f64; 2]; 2])| json!({"id": format!("{:?}", axis.0), "kind": serde_json::to_value(AnchorKind::Edge).unwrap()});
    let add_axis_dimension = |s: &mut Session, a: &(mcadr_brep::TopoId, [[f64; 2]; 2]), b: &(mcadr_brep::TopoId, [[f64; 2]; 2])| {
        run(
            s,
            "add_drawing_dimension",
            json!({
                "sheet": sheet,
                "dimension": {
                    "view": view,
                    "anchors": [axis_anchor(a), axis_anchor(b)],
                    "direction": "horizontal",
                    "placement": [150.0, 150.0]
                }
            }),
        );
    };
    add_axis_dimension(&mut s, distinct[0], distinct[1]);
    add_axis_dimension(&mut s, distinct[1], distinct[2]);
    add_axis_dimension(&mut s, distinct[0], distinct[2]);
    for index in 0..3 {
        run(&mut s, "set_dimension_semantics", json!({"sheet": sheet, "index": index, "reference": false}));
    }
    let report = run(&mut s, "check_drawing_normcontrol", json!({"sheet": sheet}));
    let issues = issues_of(&report);
    assert!(
        issues.iter().any(|issue| matches!(
            issue,
            NormcontrolIssue::ClosedDimensionChain { view: issue_view, direction: mcadr_drawing::dimension::LinearDirection::Horizontal, annotations }
                if *issue_view == view && annotations == &vec![0, 1, 2]
        )),
        "{issues:?}"
    );
    // Repeating the same axis dimension is detected as a duplicate unless it is reference.
    add_axis_dimension(&mut s, distinct[0], distinct[1]);
    run(&mut s, "set_dimension_semantics", json!({"sheet": sheet, "index": 3, "reference": false}));
    let issues = issues_of(&run(&mut s, "check_drawing_normcontrol", json!({"sheet": sheet})));
    assert!(
        issues.iter().any(|issue| matches!(issue, NormcontrolIssue::DuplicateDimension { first_annotation: 0, second_annotation: 3 })),
        "{issues:?}"
    );
    run(&mut s, "set_dimension_semantics", json!({"sheet": sheet, "index": 0, "reference": true}));
    let issues = issues_of(&run(&mut s, "check_drawing_normcontrol", json!({"sheet": sheet})));
    assert!(!issues.iter().any(|issue| matches!(issue, NormcontrolIssue::DuplicateDimension { .. })), "{issues:?}");
}
