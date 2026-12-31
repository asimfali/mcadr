//! Leader/note annotations: command layer, rendering, PDF export and lost supports.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use mcadr_model::Session;
use mcadr_model::drawing::dimensions::{DimensionView, LeaderTarget, LeaderTipSpec};
use mcadr_model::drawing::{DrawingPage, STANDARD_KEY, dimensions::METADATA_KEY};
use serde_json::{Value, json};

fn run(s: &mut Session, cmd: &str, p: Value) -> Value {
    s.execute(cmd, &p).unwrap_or_else(|e| panic!("{cmd}: {e}"))
}

fn holed_plate() -> Session {
    let mut s = Session::default();
    run(
        &mut s,
        "add",
        json!({
            "name": "plate", "op": "prism",
            "polygon": [[0, 0], [100, 0], [100, 50], [0, 50]], "z0": 0, "z1": 5
        }),
    );
    let top = run(&mut s, "query_faces", json!({"name": "plate", "normal": [0, 0, 1]}))["faces"][0]["id"].as_str().unwrap().to_string();
    run(
        &mut s,
        "add",
        json!({
            "name": "holes", "op": "sketch", "inputs": ["plate"], "face": top,
            "sketch": {
                "points": {"c1": [25, 25], "c2": [70, 25]},
                "circles": {"h1": {"center": "c1", "diameter": 10}, "h2": {"center": "c2", "diameter": 10}}
            }
        }),
    );
    run(&mut s, "extrude", json!({"name": "part", "sketch": "holes", "mode": "cut", "through": true}));
    run(
        &mut s,
        "add",
        json!({
            "name": "drawing", "op": "drawing_sheet", "inputs": ["part"],
            "standard": "ESKD", "format": "A3", "orientation": "landscape"
        }),
    );
    s
}

fn bossed_plate() -> Session {
    let mut s = Session::default();
    run(
        &mut s,
        "add",
        json!({
            "name": "plate", "op": "prism",
            "polygon": [[0, 0], [100, 0], [100, 50], [0, 50]], "z0": 0, "z1": 5
        }),
    );
    let top = run(&mut s, "query_faces", json!({"name": "plate", "normal": [0, 0, 1]}))["faces"][0]["id"].as_str().unwrap().to_string();
    run(
        &mut s,
        "add",
        json!({
            "name": "bosses", "op": "sketch", "inputs": ["plate"], "face": top,
            "sketch": {
                "points": {
                    "b1a": [10, 10], "b1b": [20, 10], "b1c": [20, 20], "b1d": [10, 20],
                    "b2a": [80, 30], "b2b": [90, 30], "b2c": [90, 40], "b2d": [80, 40]
                },
                "lines": {
                    "b1ab": {"from": "b1a", "to": "b1b"}, "b1bc": {"from": "b1b", "to": "b1c"},
                    "b1cd": {"from": "b1c", "to": "b1d"}, "b1da": {"from": "b1d", "to": "b1a"},
                    "b2ab": {"from": "b2a", "to": "b2b"}, "b2bc": {"from": "b2b", "to": "b2c"},
                    "b2cd": {"from": "b2c", "to": "b2d"}, "b2da": {"from": "b2d", "to": "b2a"}
                }
            }
        }),
    );
    run(&mut s, "extrude", json!({"name": "with_bosses", "sketch": "bosses", "mode": "join", "body": "plate", "z1": 6}));
    run(
        &mut s,
        "add",
        json!({
            "name": "drawing", "op": "drawing_sheet", "inputs": ["with_bosses"],
            "standard": "ESKD", "format": "A3", "orientation": "landscape"
        }),
    );
    s
}

fn page(s: &Session) -> DrawingPage {
    s.drawing_pages().unwrap().0.into_iter().find(|p| p.name == "drawing").unwrap()
}

fn contour_anchor(page: &DrawingPage, view: DimensionView, target: [f64; 2]) -> (String, &'static str) {
    let geometry = &page.dimension_views[&view];
    let mut best: Option<(f64, String, &'static str)> = None;
    for (id, kind, points) in geometry.targets(mcadr_drawing::dimension::LinearDirection::Horizontal) {
        let distance = libm::hypot(points[0][0] - target[0], points[0][1] - target[1]);
        let better = best.as_ref().is_none_or(|(d, _, _)| distance < *d);
        if better {
            let kind = format!("{kind:?}");
            let static_kind = match kind.as_str() {
                "Center" => "center",
                "TangentLeft" => "tangent_left",
                "TangentRight" => "tangent_right",
                "TangentBottom" => "tangent_bottom",
                "TangentTop" => "tangent_top",
                "Start" => "start",
                "End" => "end",
                "Edge" => "edge",
                "Middle" => "middle",
                "Vertex" => "vertex",
                "Bend" => "bend",
                "RoundedCorner" => "rounded_corner",
                other => panic!("unexpected anchor kind {other}"),
            };
            best = Some((distance, format!("{id:?}"), static_kind));
        }
    }
    let (_, id, kind) = best.expect("view has contour targets");
    (id, kind)
}

fn leader_json(anchor_id: &str, anchor_kind: &str, placement: [f64; 2]) -> Value {
    json!({
        "view": "top",
        "tips": [{
            "target": {"kind": "contour", "anchor": {"id": anchor_id, "kind": anchor_kind}}
        }],
        "kind": "note",
        "text_above": ["Отверстие Ø10", "2 отв."],
        "text_below": ["Прим."],
        "placement": placement,
        "shelf_side": "auto"
    })
}

#[test]
fn add_leader_renders_exports_pdf_updates_and_supports_deletion() {
    let mut s = holed_plate();
    let p = page(&s);
    let top_center = p.view_local_to_paper(DimensionView::Top, [25.0, 25.0]).unwrap();
    let (anchor_id, anchor_kind) = contour_anchor(&p, DimensionView::Top, top_center);
    let frame = p.sheet.frame;
    let placement = [frame.x + frame.w - 45.0, frame.y + frame.h - 55.0];
    let leader = leader_json(&anchor_id, anchor_kind, placement);
    let result = run(&mut s, "add_leader", json!({"sheet": "drawing", "leader": leader}));
    assert_eq!(result["failed"], json!([]));
    let p = page(&s);
    assert_eq!(p.annotations().len(), 1);
    assert!(p.unresolved_dimensions.is_empty());
    let texts: Vec<&str> = p.sheet.texts.iter().map(|t| t.text.as_str()).collect();
    for expected in ["Отверстие Ø10", "2 отв.", "Прим."] {
        assert!(texts.iter().any(|text| text.contains(expected)), "missing {expected}: {texts:?}");
    }
    assert!(p.dimension_hits().iter().any(|hit| hit.annotation == 0));
    assert!(p.dimension_label(0).is_some());

    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("leaders-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let pdf_path = dir.join("leader.pdf");
    run(&mut s, "export_pdf", json!({"path": pdf_path.display().to_string()}));
    let bytes = std::fs::read(&pdf_path).unwrap();
    assert!(bytes.starts_with(b"%PDF-"));

    // The update command moves/retypes the same leader annotation, with undo/redo.
    let mut changed = leader.clone();
    changed["placement"] = json!([placement[0] - 15.0, placement[1] - 10.0]);
    changed["text_above"] = json!(["Обновлено"]);
    changed["kind"] = json!("position");
    run(&mut s, "update_drawing_dimension", json!({"sheet": "drawing", "previous": leader, "dimension": changed}));
    let p = page(&s);
    assert_eq!(p.annotations()[0].placement(), [placement[0] - 15.0, placement[1] - 10.0]);
    let texts: Vec<&str> = p.sheet.texts.iter().map(|t| t.text.as_str()).collect();
    assert!(texts.contains(&"Обновлено"));
    assert!(!texts.iter().any(|text| text.contains("Отверстие")));
    run(&mut s, "undo", json!({}));
    assert_eq!(page(&s).annotations()[0].placement(), placement);
    run(&mut s, "redo", json!({}));
    assert_eq!(page(&s).annotations()[0].placement(), [placement[0] - 15.0, placement[1] - 10.0]);

    // Deleting the view carries the leader annotation with its dependencies.
    let mut request = json!({"sheet": "drawing", "view": "top"});
    request["confirm"] = run(&mut s, "delete_drawing_view", request.clone())["confirm"].clone();
    assert_eq!(request["confirm"]["dimensions"].as_array().unwrap().len(), 1);
    run(&mut s, "delete_drawing_view", request);
    assert!(page(&s).annotations().is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn leader_settings_override_endings_and_automation_flags_change_the_pdf() {
    let mut s = holed_plate();
    let p = page(&s);
    let top_center = p.view_local_to_paper(DimensionView::Top, [25.0, 25.0]).unwrap();
    let (anchor_id, anchor_kind) = contour_anchor(&p, DimensionView::Top, top_center);
    let frame = p.sheet.frame;
    let placement = [frame.x + frame.w - 45.0, frame.y + frame.h - 55.0];
    let mut leader = leader_json(&anchor_id, anchor_kind, placement);
    leader["text_above"] = json!(["Отверстие"]);
    run(&mut s, "add_leader", json!({"sheet": "drawing", "leader": leader.clone()}));

    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("leaders-settings-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let export = |s: &mut Session, name: &str| {
        let path = dir.join(name);
        run(s, "export_pdf", json!({"path": path.display().to_string()}));
        std::fs::read(path).unwrap()
    };
    let default_pdf = export(&mut s, "default.pdf");
    let sheet_ix = s.graph().find("drawing").unwrap() as usize;
    let mut standard = s.graph().nodes()[sheet_ix].metadata[STANDARD_KEY].clone();
    standard["leaders"]["contour_ending"] = json!("dot");
    standard["leaders"]["below_text_gap_mm"] = json!(2.5);
    standard["leaders"]["line_spacing_factor"] = json!(1.6);
    standard["leaders"]["position_text_scale"] = json!(1.8);
    standard["automation"]["leader_auto_ending_by_target"] = json!(true);
    run(
        &mut s,
        "edit_metadata",
        json!({
            "name": "drawing", "target": "feature", "set": {STANDARD_KEY: standard}
        }),
    );
    let dot_pdf = export(&mut s, "dot.pdf");
    assert_ne!(dot_pdf, default_pdf, "changed LeaderStyle must affect the PDF");
    let p = page(&s);
    assert!(p.strokes.iter().any(|stroke| {
        stroke.element == mcadr_drawing::sheet::DrawingElement::DimensionArrow
            && stroke.round_caps
            && matches!(stroke.geometry, mcadr_drawing::pdf::Geometry::Line { from, to } if from == to)
    }));

    // Turning the automation flag off falls back to LeaderStyle::ending (arrow by default).
    let mut standard = s.graph().nodes()[sheet_ix].metadata[STANDARD_KEY].clone();
    standard["leaders"]["contour_ending"] = json!("none");
    standard["automation"]["leader_auto_ending_by_target"] = json!(false);
    run(
        &mut s,
        "edit_metadata",
        json!({
            "name": "drawing", "target": "feature", "set": {STANDARD_KEY: standard}
        }),
    );
    let fallback_pdf = export(&mut s, "fallback.pdf");
    assert_ne!(fallback_pdf, dot_pdf);
    let p = page(&s);
    assert!(p.strokes.iter().any(|stroke| {
        stroke.element == mcadr_drawing::sheet::DrawingElement::DimensionArrow
            && matches!(stroke.geometry, mcadr_drawing::pdf::Geometry::Triangle { .. })
    }));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn leader_marks_lost_contour_and_surface_supports_as_unresolved() {
    let mut s = bossed_plate();
    let face_id = {
        let value = s.value("with_bosses").unwrap();
        let body = value.body().unwrap();
        body.faces()
            .iter()
            .find_map(|face| match face.surface {
                mcadr_brep::Surface::Plane(plane) if (plane.origin.z - 11.0).abs() < 1e-6 => {
                    let loop_ix = body.face_loops(body.faces().iter().position(|f| f.id == face.id).unwrap() as u32).next()?;
                    let points: Vec<_> = body.loop_points(loop_ix).collect();
                    let cx = points.iter().map(|p| p.x).sum::<f64>() / points.len() as f64;
                    let cy = points.iter().map(|p| p.y).sum::<f64>() / points.len() as f64;
                    ((cx - 15.0).abs() < 2.0 && (cy - 15.0).abs() < 2.0).then_some(face.id)
                }
                _ => None,
            })
            .expect("top face of the first boss")
    };
    let p = page(&s);
    let top_center = p.view_local_to_paper(DimensionView::Top, [15.0, 15.0]).unwrap();
    let (anchor_id, anchor_kind) = contour_anchor(&p, DimensionView::Top, top_center);
    let frame = p.sheet.frame;
    let placement = [frame.x + frame.w - 45.0, frame.y + frame.h - 55.0];
    let leader = json!({
        "view": "top",
        "tips": [
            {"target": {"kind": "surface", "face_id": format!("{face_id:?}"), "point": top_center}},
            {"target": {"kind": "contour", "anchor": {"id": anchor_id, "kind": anchor_kind}}},
            {"target": {"kind": "point", "point": [frame.x + 10.0, frame.y + 10.0]}}
        ],
        "text_above": ["Два указателя"],
        "placement": placement,
        "shelf_side": "left"
    });
    run(&mut s, "add_leader", json!({"sheet": "drawing", "leader": leader}));
    assert!(page(&s).unresolved_dimensions.is_empty());

    // Remove the first boss from the sketch: its top face and contour anchors disappear.
    run(
        &mut s,
        "edit_sketch",
        json!({
            "name": "bosses",
            "lines": {"b1ab": null, "b1bc": null, "b1cd": null, "b1da": null}
        }),
    );
    let p = page(&s);
    assert_eq!(p.annotations().len(), 1);
    assert_eq!(p.unresolved_dimensions, [placement]);
    assert_eq!(p.lost_dimensions().count(), 1);
    assert!(p.sheet.texts.iter().all(|text| !text.text.contains("Два указателя")));

    // Repairing the lost leader is supported by the same replace command as dimensions.
    let current = serde_json::to_value(&p.annotations()[0]).unwrap();
    let mut fixed = current.clone();
    fixed["tips"][0] = json!({"target": {"kind": "point", "point": top_center}});
    fixed["tips"][1] = json!({"target": {"kind": "point", "point": top_center}});
    run(&mut s, "replace_drawing_dimension", json!({"sheet": "drawing", "previous": current, "dimension": fixed}));
    assert!(page(&s).unresolved_dimensions.is_empty());
}

#[test]
fn leader_rendering_and_pdf_are_deterministic_on_rayon_thread_counts() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("leaders-det-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let run_thread = |threads: usize| -> Vec<u8> {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
        pool.install(|| {
            let mut s = holed_plate();
            let p = page(&s);
            let top_center = p.view_local_to_paper(DimensionView::Top, [25.0, 25.0]).unwrap();
            let (anchor_id, anchor_kind) = contour_anchor(&p, DimensionView::Top, top_center);
            let frame = p.sheet.frame;
            let placement = [frame.x + frame.w - 45.0, frame.y + frame.h - 55.0];
            let leader = leader_json(&anchor_id, anchor_kind, placement);
            run(&mut s, "add_leader", json!({"sheet": "drawing", "leader": leader}));
            let path = dir.join(format!("threads-{threads}.pdf"));
            run(&mut s, "export_pdf", json!({"path": path.display().to_string()}));
            std::fs::read(path).unwrap()
        })
    };
    let one = run_thread(1);
    assert!(one.starts_with(b"%PDF-"));
    assert_eq!(run_thread(4), one);
    assert_eq!(run_thread(16), one);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn leader_annotation_json_exposes_targets_and_update_preserves_leader_kind() {
    let mut s = holed_plate();
    let p = page(&s);
    let top_center = p.view_local_to_paper(DimensionView::Top, [25.0, 25.0]).unwrap();
    let (anchor_id, anchor_kind) = contour_anchor(&p, DimensionView::Top, top_center);
    let frame = p.sheet.frame;
    let leader = json!({
        "view": "top",
        "tips": [
            {"target": {"kind": "point", "point": [frame.x + 5.0, frame.y + 5.0]}},
            {"target": {"kind": "contour", "anchor": {"id": anchor_id, "kind": anchor_kind}}, "ending": "none", "bend": [frame.x + 8.0, frame.y + 12.0]}
        ],
        "kind": "position",
        "text_above": ["Поз. 1"],
        "placement": [frame.x + frame.w - 40.0, frame.y + frame.h - 40.0],
        "shelf_side": "right"
    });
    run(&mut s, "add_leader", json!({"sheet": "drawing", "leader": leader}));
    let stored = s.graph().nodes()[s.graph().find("drawing").unwrap() as usize].metadata[METADATA_KEY][0].clone();
    let annotation: mcadr_model::drawing::dimensions::DrawingAnnotation = serde_json::from_value(stored.clone()).unwrap();
    let mcadr_model::drawing::dimensions::DrawingAnnotation::Leader(parsed) = &annotation else {
        panic!("expected leader annotation, got {stored}");
    };
    assert_eq!(parsed.kind, mcadr_drawing::leader::LeaderKind::Position);
    assert_eq!(parsed.tips.len(), 2);
    assert_eq!(parsed.tips[0].target, LeaderTarget::Point { point: [frame.x + 5.0, frame.y + 5.0] });
    assert_eq!(parsed.tips[1].ending, Some(mcadr_drawing::sheet::LeaderEnding::None));
    assert!(matches!(parsed.tips[1].target, LeaderTarget::Contour { .. }));
    let spec = LeaderTipSpec { target: LeaderTarget::Point { point: [1.0, 2.0] }, ending: None, bend: None };
    assert_eq!(serde_json::to_value(spec).unwrap()["target"]["kind"], json!("point"));

    let mut moved = stored.clone();
    moved["placement"] = json!([frame.x + 20.0, frame.y + frame.h - 35.0]);
    run(&mut s, "update_drawing_dimension", json!({"sheet": "drawing", "previous": stored, "dimension": moved}));
    assert_eq!(page(&s).annotations()[0].placement(), [frame.x + 20.0, frame.y + frame.h - 35.0]);
}
