//! ESKD stage 7.2: limit deviations, fits, general tolerance, table 2, zone boundaries and norm control.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use mcadr_math::Vec2;
use mcadr_model::Session;
use mcadr_model::drawing::dimensions::{AnchorKind, DrawingAnnotation};
use mcadr_model::drawing::{
    DrawingDocument, DrawingPreview, GENERAL_TOLERANCE_KEY, STANDARD_KEY, TOLERANCE_NOTES_KEY, TOLERANCE_TABLE_KEY, TOLERANCE_ZONE_BOUNDARIES_KEY,
    ToleranceZoneBoundary,
};
use serde_json::{Value, json};

fn run(s: &mut Session, cmd: &str, p: Value) -> Value {
    s.execute(cmd, &p).unwrap_or_else(|e| panic!("{cmd}: {e}"))
}

fn set_automation_flag(s: &mut Session, key: &str, value: bool) {
    let ix = s.graph().find("drawing").unwrap() as usize;
    let mut standard = s.graph().nodes()[ix].metadata[STANDARD_KEY].clone();
    standard["automation"][key] = json!(value);
    run(s, "edit_metadata", json!({"name": "drawing", "target": "feature", "set": {STANDARD_KEY: standard}}));
}

fn set_sheet_metadata(s: &mut Session, set: Value, remove: &[&str]) {
    run(s, "edit_metadata", json!({"name": "drawing", "target": "feature", "set": set, "remove": remove}));
}

fn plate_session(width: f64, height: f64) -> Session {
    let mut s = Session::default();
    run(
        &mut s,
        "add",
        json!({
            "name": "plate", "op": "prism",
            "polygon": [[0, 0], [width, 0], [width, height], [0, height]], "z0": 0, "z1": 5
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
    set_automation_flag(&mut s, "dim_check_sheet_thickness", false);
    s
}

fn page(s: &Session) -> mcadr_model::drawing::DrawingPage {
    s.drawing_pages().unwrap().0.into_iter().find(|p| p.name == "drawing").unwrap()
}

fn linear_dimension_json(s: &Session, direction: &str, placement: [f64; 2], tolerance: Option<Value>, extra: Value) -> Value {
    let p = page(s);
    let view = p.views[0].key();
    let direction_value: mcadr_drawing::dimension::LinearDirection = serde_json::from_value(json!(direction)).unwrap();
    let geom = &p.dimension_views[&view];
    let targets: Vec<_> = geom.targets(direction_value).collect();
    let (first, second) = targets
        .iter()
        .enumerate()
        .find_map(|(i, (id_a, kind_a, points_a))| {
            targets.iter().skip(i + 1).find_map(|(id_b, kind_b, points_b)| {
                let different = match direction {
                    "horizontal" => (points_a[0][0] - points_b[0][0]).abs() > 1e-6,
                    "vertical" => (points_a[0][1] - points_b[0][1]).abs() > 1e-6,
                    _ => (points_a[0][0] - points_b[0][0]).abs() + (points_a[0][1] - points_b[0][1]).abs() > 1e-6,
                };
                different.then_some(((*id_a, *kind_a), (*id_b, *kind_b)))
            })
        })
        .expect("two distinct anchors");
    let anchor = |(id, kind): (mcadr_brep::TopoId, AnchorKind)| json!({"id": format!("{id:?}"), "kind": serde_json::to_value(kind).unwrap()});
    let mut dimension = json!({
        "view": serde_json::to_value(view).unwrap(),
        "anchors": [anchor(first), anchor(second)],
        "direction": direction,
        "placement": placement,
    });
    if let Some(tolerance) = tolerance {
        dimension["tolerance"] = tolerance;
    }
    if let Some(extra) = extra.as_object() {
        for (key, value) in extra {
            dimension[key] = value.clone();
        }
    }
    dimension
}

fn add_linear(s: &mut Session, direction: &str, placement: [f64; 2], tolerance: Option<Value>, extra: Value) {
    let dimension = linear_dimension_json(s, direction, placement, tolerance, extra);
    run(s, "add_drawing_dimension", json!({"sheet": "drawing", "dimension": dimension}));
}

fn issue_kinds(report: &Value) -> Vec<&str> {
    report["issues"].as_array().unwrap().iter().map(|issue| issue["kind"].as_str().unwrap()).collect()
}

fn check(s: &mut Session) -> Value {
    run(s, "check_drawing_normcontrol", json!({"sheet": "drawing"}))
}

#[test]
fn dimension_tolerances_fits_general_record_and_table_2_render() {
    let mut s = plate_session(100.0, 50.0);
    add_linear(&mut s, "horizontal", [150.0, 170.0], Some(json!({"kind": "field", "field": "H7", "show_numeric_in_parens": true})), json!({}));
    add_linear(
        &mut s,
        "vertical",
        [180.0, 160.0],
        Some(json!({
            "kind": "fit",
            "hole": {"field": "H11"},
            "shaft": {"field": "d11"},
            "mode": {"kind": "fraction_combined"}
        })),
        json!({}),
    );
    let p = page(&s);
    assert_eq!(p.annotations().len(), 2);
    assert!(matches!(p.annotations()[0], DrawingAnnotation::Linear(_)));
    assert!(p.annotations()[0].tolerance().is_some());
    let texts: Vec<&str> = p.sheet.texts.iter().map(|t| t.text.as_str()).collect();
    assert!(texts.iter().any(|text| text.contains("H7")), "{texts:?}");
    assert!(texts.iter().any(|text| text.contains("+0,035")), "{texts:?}");
    assert!(texts.iter().any(|text| text.contains("H11")), "{texts:?}");
    assert!(texts.iter().any(|text| text.contains("d11")), "{texts:?}");
    assert!(texts.iter().any(|text| text.contains("+0,")), "fit numeric values in brackets expected: {texts:?}");

    // General tolerance record is generated into technical requirements once, without duplicates.
    set_sheet_metadata(&mut s, json!({GENERAL_TOLERANCE_KEY: {"kind": "by_class", "class": "m"}}), &[]);
    let p = page(&s);
    let texts: Vec<&str> = p.sheet.texts.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(texts.iter().filter(|text| text.contains("Общие допуски по ГОСТ 30893.1 — m")).count(), 1, "{texts:?}");
    run(&mut s, "set_technical_requirements", json!({"sheet": "drawing", "lines": ["Общие допуски по ГОСТ 30893.1 — m"]}));
    let p = page(&s);
    let texts: Vec<&str> = p.sheet.texts.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(
        texts.iter().filter(|text| text.contains("Общие допуски по ГОСТ 30893.1 — m")).count(),
        1,
        "manual TT line duplicates the general record: {texts:?}"
    );

    // Limit-deviation table 2 collects unique field-tolerance sizes and places on the sheet.
    set_sheet_metadata(&mut s, json!({TOLERANCE_TABLE_KEY: {}}), &[]);
    let p = page(&s);
    assert!(p.tolerance_table_shown, "table 2 should be shown");
    assert!(p.tolerance_table_rect.is_some());
    assert_eq!(p.tolerance_table_rows.len(), 1);
    let texts: Vec<&str> = p.sheet.texts.iter().map(|t| t.text.as_str()).collect();
    for expected in ["Размер", "Предельное отклонение", "В миллиметрах", "100H7", "+0,035"] {
        assert!(texts.iter().any(|text| text.contains(expected)), "missing `{expected}` in {texts:?}");
    }
    assert_eq!(p.tolerance_table_rows[0].size, "100H7");
    assert_eq!(p.tolerance_table_rows[0].nominal_mm, 100.0);

    // Scatter/accumulated-error and coordinate hole-axis notes join technical requirements once.
    set_sheet_metadata(
        &mut s,
        json!({TOLERANCE_NOTES_KEY: [
            {"kind": "scatter", "text": "Разность размеров 0,1 мм."},
            {"kind": "accumulated_error", "text": "Предельные отклонения расстояния между любыми несмежными зубьями ±0,1 мм."},
            {"kind": "coordinate_axis", "text": "Предельные отклонения размеров между осями двух любых отверстий - ±0,35 мм", "dependent_mmc": true}
        ]}),
        &[],
    );
    let p = page(&s);
    let texts: Vec<&str> = p.sheet.texts.iter().map(|t| t.text.as_str()).collect();
    for expected in ["Разность размеров 0,1 мм.", "несмежными зубьями", "между осями двух любых отверстий", "Ⓜ"]
    {
        assert!(texts.iter().any(|text| text.contains(expected)), "missing note `{expected}` in {texts:?}");
    }

    // Removing the table and general tolerance restores the plain sheet.
    set_sheet_metadata(&mut s, json!({}), &[TOLERANCE_TABLE_KEY, GENERAL_TOLERANCE_KEY, TOLERANCE_NOTES_KEY]);
    let p = page(&s);
    assert!(!p.tolerance_table_shown);
    assert!(p.general_tolerance.is_none());
}

#[test]
fn normcontrol_rules_for_tolerance_fields_angular_and_general_record() {
    // 6.4a: 41.5 is outside the GOST 6636 normal linear size series and needs bracketed numbers.
    let mut s = plate_session(41.5, 20.0);
    add_linear(&mut s, "horizontal", [150.0, 170.0], Some(json!({"kind": "field", "field": "H7", "show_numeric_in_parens": false})), json!({}));
    let report = check(&mut s);
    assert!(
        report["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|issue| issue["kind"] == "tolerance_field_needs_numeric_values" && issue["reason"] == "not_normal_size" && issue["field"] == "H7"),
        "{report}"
    );
    // Enabling bracketed numeric values resolves it.
    let p = page(&s);
    let mut dims = serde_json::to_value(p.annotations()).unwrap();
    dims[0]["tolerance"]["show_numeric_in_parens"] = json!(true);
    set_sheet_metadata(&mut s, json!({"drawing.dimensions": dims}), &[]);
    assert!(issue_kinds(&check(&mut s)).iter().all(|kind| *kind != "tolerance_field_needs_numeric_values"));

    // 6.4b: unknown field without explicit numeric deviations in brackets.
    let mut s = plate_session(40.0, 20.0);
    add_linear(&mut s, "horizontal", [150.0, 170.0], Some(json!({"kind": "field", "field": "AB7", "show_numeric_in_parens": false})), json!({}));
    let report = check(&mut s);
    assert!(
        report["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|issue| issue["kind"] == "tolerance_field_needs_numeric_values" && issue["reason"] == "non_standard_field"),
        "{report}"
    );
    let p = page(&s);
    let mut dims = serde_json::to_value(p.annotations()).unwrap();
    dims[0]["tolerance"]["show_numeric_in_parens"] = json!(true);
    dims[0]["tolerance"]["upper_mm"] = json!(0.02);
    dims[0]["tolerance"]["lower_mm"] = json!(0.0);
    set_sheet_metadata(&mut s, json!({"drawing.dimensions": dims}), &[]);
    assert!(issue_kinds(&check(&mut s)).iter().all(|kind| *kind != "tolerance_field_needs_numeric_values"));

    // 6.4c: asymmetric field of a marked ledge requires bracketed numbers.
    let mut s = plate_session(40.0, 20.0);
    add_linear(
        &mut s,
        "horizontal",
        [150.0, 170.0],
        Some(json!({"kind": "field", "field": "H7", "show_numeric_in_parens": false, "ledge": true})),
        json!({}),
    );
    let report = check(&mut s);
    assert!(
        report["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|issue| issue["kind"] == "tolerance_field_needs_numeric_values" && issue["reason"] == "ledged_asymmetric_field"),
        "{report}"
    );

    // 6.5: angular dimensions cannot use a letter tolerance field.
    let mut s = plate_session(40.0, 20.0);
    let view = page(&s).views[0].key();
    set_sheet_metadata(
        &mut s,
        json!({"drawing.dimensions": [{
            "view": serde_json::to_value(view).unwrap(),
            "edges": ["missing-a", "missing-b"],
            "placement": [150.0, 160.0],
            "tolerance": {"kind": "field", "field": "H7"}
        }]}),
        &[],
    );
    assert!(issue_kinds(&check(&mut s)).contains(&"angular_dimension_field_tolerance"));

    // 6.1: working dimensions without explicit tolerance require a general tolerance record.
    let mut s = plate_session(40.0, 20.0);
    add_linear(&mut s, "horizontal", [150.0, 170.0], None, json!({}));
    let report = check(&mut s);
    assert!(issue_kinds(&report).contains(&"missing_general_tolerance_record"), "{report}");
    set_sheet_metadata(&mut s, json!({GENERAL_TOLERANCE_KEY: {"kind": "by_class", "class": "m"}}), &[]);
    assert!(!issue_kinds(&check(&mut s)).contains(&"missing_general_tolerance_record"));
    set_sheet_metadata(&mut s, json!({}), &[GENERAL_TOLERANCE_KEY]);
    run(&mut s, "set_technical_requirements", json!({"sheet": "drawing", "lines": ["Общие допуски по ГОСТ 30893.1 — m"]}));
    assert!(!issue_kinds(&check(&mut s)).contains(&"missing_general_tolerance_record"));

    // 4.13/4.14: reference dimensions must not carry structured tolerance.
    let mut s = plate_session(40.0, 20.0);
    add_linear(&mut s, "horizontal", [150.0, 170.0], Some(json!({"kind": "limits", "upper_mm": 0.1, "lower_mm": 0.0})), json!({"reference": true}));
    assert!(issue_kinds(&check(&mut s)).contains(&"reference_or_approx_has_tolerance"));
}

#[test]
fn tolerance_block_bbox_counts_for_roughness_collisions() {
    let mut s = plate_session(100.0, 50.0);
    add_linear(&mut s, "horizontal", [150.0, 170.0], Some(json!({"kind": "limits", "upper_mm": 0.123, "lower_mm": -0.456})), json!({}));
    let p = page(&s);
    let block = p.annotation_text_rect(0).expect("dimension has texts");
    assert!(block.h > 3.5 + 0.5, "two-line tolerance block bbox must exceed nominal text height: {block:?}");
    let view = p.views[0].key();
    // Put a standalone roughness shelf right on the lower deviation row of the tolerance block.
    let placement = [block.x + block.w * 0.5, block.y];
    run(
        &mut s,
        "add_roughness",
        json!({"sheet": "drawing", "roughness": {
            "view": view,
            "attachment": {"kind": "standalone"},
            "designation": {"shape": "general", "entries": [{"parameter": "ra", "value": "6,3"}]},
            "placement": placement
        }}),
    );
    // Shift the roughness annotation so its placed bbox center meets the tolerance block center.
    for _ in 0..4 {
        let p = page(&s);
        let block_now = p.annotation_text_rect(0).unwrap();
        let mark = p.roughness_marks[0].rect;
        let mark_center = [mark[0] + mark[2] * 0.5, mark[1] + mark[3] * 0.5];
        let block_center = [block_now.x + block_now.w * 0.5, block_now.y + block_now.h * 0.5];
        let dx = block_center[0] - mark_center[0];
        let dy = block_center[1] - mark_center[1];
        if dx.abs() < 0.25 && dy.abs() < 0.25 {
            break;
        }
        let mut annotations = serde_json::to_value(p.annotations()).unwrap();
        let x = annotations[1]["placement"][0].as_f64().unwrap() + dx;
        let y = annotations[1]["placement"][1].as_f64().unwrap() + dy;
        annotations[1]["placement"] = json!([x, y]);
        set_sheet_metadata(&mut s, json!({"drawing.dimensions": annotations}), &[]);
    }
    let p = page(&s);
    let block_now = p.annotation_text_rect(0).unwrap();
    let mark = p.roughness_marks[0].rect;
    assert!(
        mark[0] < block_now.x + block_now.w
            && block_now.x < mark[0] + mark[2]
            && mark[1] < block_now.y + block_now.h
            && block_now.y < mark[1] + mark[3],
        "roughness mark {mark:?} must overlap block {block_now:?}"
    );
    let report = check(&mut s);
    assert!(
        report["issues"].as_array().unwrap().iter().any(|issue| issue["kind"] == "roughness_collision" && issue["target"] == json!({"dimension": 0})),
        "roughness shelf must collide with the enlarged tolerance block bbox: {report}"
    );
}

#[test]
fn tolerances_demo_example_renders_and_is_clean() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let model_path = root.join("examples/tolerances_demo.json");
    let drawing_path = root.join("examples/tolerances_demo.mdw");
    let model: Value = serde_json::from_str(&std::fs::read_to_string(&model_path).unwrap()).unwrap();
    assert!(
        !model["features"].as_array().unwrap().iter().any(|feature| feature["op"] == "drawing_sheet"),
        "the example part must be separate from its standalone .mdw drawing"
    );
    let doc = DrawingDocument::open(&drawing_path).unwrap();
    let rendered = DrawingPreview::default().render(&doc).unwrap();
    let p = rendered.pages.iter().find(|p| p.name == "tolerances").expect("tolerances sheet in example");
    assert_eq!(p.annotations().len(), 9);
    assert!(p.unresolved_dimensions.is_empty(), "{:?}", p.unresolved_dimensions);
    assert!(p.general_tolerance.is_some());
    assert!(p.tolerance_table_shown);
    assert_eq!(p.tolerance_table_rows.len(), 2);
    assert!(p.overall_roughness_rect.is_some());
    assert_eq!(p.tolerance_zone_boundaries.len(), 1);
    assert_eq!(p.tolerance_notes.len(), 3);
    let template = doc.sheet_standard(0).unwrap();
    let report = mcadr_model::drawing::analyze_leaders_and_tt_normcontrol(p, &template.automation);
    let issues = serde_json::to_value(&report).unwrap();
    assert!(issue_kinds(&issues).iter().all(|kind| *kind != "missing_general_tolerance_record"), "{issues}");
    assert!(issue_kinds(&issues).iter().all(|kind| *kind != "sheet_thickness_missing"), "{issues}");
}

fn point_in_polygon(p: Vec2, poly: &[[f64; 2]]) -> bool {
    let mut inside = false;
    let mut j = poly.len().saturating_sub(1);
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[j];
        if (a[1] > p.y) != (b[1] > p.y) && p.x < a[0] + (b[0] - a[0]) * (p.y - a[1]) / (b[1] - a[1]) {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn material(region: &mcadr_drawing::hatch::HatchRegion, p: Vec2) -> bool {
    point_in_polygon(p, &region.outer) && !region.holes.iter().any(|hole| point_in_polygon(p, hole))
}

#[test]
fn zone_boundary_is_thin_and_not_drawn_through_hatched_material() {
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = std::env::temp_dir().join(format!("mcadr-tolerance-zone-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let drawing = dir.join("section.drawing.json");
    std::fs::copy(repo.join("tests/drawings/flange-drill.json"), dir.join("flange-drill.json")).unwrap();
    std::fs::copy(repo.join("tests/drawings/flange-section.drawing.json"), &drawing).unwrap();

    let doc = DrawingDocument::open(&drawing).unwrap();
    let rendered = DrawingPreview::default().render(&doc).unwrap();
    let sheet = rendered.pages.iter().find(|page| page.name == "drawing").unwrap();
    let section_view = sheet.views.iter().find(|view| view.section.is_some()).expect("section view in fixture");
    let regions = sheet.hatch_regions_for_view(section_view.key());
    assert!(!regions.is_empty(), "section must be hatched");
    let region = &regions[0];
    let (min_x, max_x) = region.outer.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), p| (lo.min(p[0]), hi.max(p[0])));
    let (min_y, max_y) = region.outer.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), p| (lo.min(p[1]), hi.max(p[1])));
    let y = (min_y + max_y) * 0.5;
    let boundary =
        ToleranceZoneBoundary { view: section_view.key(), points: vec![[min_x - 18.0, y], [max_x + 18.0, y]], tolerance: None, note: None };
    let mut file: Value = serde_json::from_slice(&std::fs::read(&drawing).unwrap()).unwrap();
    file["sheets"][0]["metadata"][TOLERANCE_ZONE_BOUNDARIES_KEY] = serde_json::to_value(vec![boundary]).unwrap();
    std::fs::write(&drawing, serde_json::to_string(&file).unwrap()).unwrap();

    let doc = DrawingDocument::open(&drawing).unwrap();
    let rendered = DrawingPreview::default().render(&doc).unwrap();
    let sheet = rendered.pages.iter().find(|page| page.name == "drawing").unwrap();
    assert_eq!(sheet.tolerance_zone_boundaries.len(), 1);
    let boundary_segments: Vec<_> = sheet
        .strokes
        .iter()
        .filter_map(|stroke| {
            let mcadr_drawing::pdf::Geometry::Line { from, to } = stroke.geometry else { return None };
            ((from[1] - y).abs() < 1e-6 && (to[1] - y).abs() < 1e-6).then_some((stroke.element, from, to))
        })
        .filter(|(_, from, to)| from[0].min(to[0]) >= min_x - 19.0 && from[0].max(to[0]) <= max_x + 19.0)
        .collect();
    assert!(!boundary_segments.is_empty(), "zone boundary strokes must be drawn");
    assert!(
        boundary_segments.iter().all(|(element, _, _)| *element == mcadr_drawing::sheet::DrawingElement::Thin),
        "zone boundary must be a thin solid line"
    );
    for (_, from, to) in &boundary_segments {
        let mid = Vec2::new((from[0] + to[0]) * 0.5, (from[1] + to[1]) * 0.5);
        for region in &regions {
            assert!(!material(region, mid), "boundary stroke {from:?}..{to:?} crosses hatched material");
        }
    }
    // A horizontal line across a solid section is split into at least two outside pieces.
    assert!(boundary_segments.len() >= 2, "boundary must be trimmed inside hatched material: {boundary_segments:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn model_session_tolerance_commands_roundtrip_metadata_and_pages() {
    let mut s = plate_session(100.0, 50.0);
    add_linear(&mut s, "horizontal", [150.0, 170.0], Some(json!({"kind": "field", "field": "H7", "show_numeric_in_parens": true})), json!({}));
    let view = page(&s).views[0].key();
    run(&mut s, "set_dimension_tolerance", json!({"sheet": "drawing", "index": 0, "tolerance": {"kind": "symmetric", "value_mm": 0.1}}));
    run(&mut s, "set_general_tolerance", json!({"sheet": "drawing", "tolerance": {"kind": "by_class", "class": "m"}}));
    run(&mut s, "set_tolerance_table", json!({"sheet": "drawing", "table": {}}));
    run(&mut s, "set_tolerance_table_origin", json!({"sheet": "drawing", "origin": [120.0, 90.0]}));
    run(
        &mut s,
        "set_tolerance_zone_boundaries",
        json!({"sheet": "drawing", "boundaries": [{"view": serde_json::to_value(view).unwrap(), "points": [[100.0, 130.0], [110.0, 140.0]]}]}),
    );
    run(&mut s, "set_tolerance_notes", json!({"sheet": "drawing", "notes": [{"kind": "scatter", "text": "Разность размеров 0,1 мм."}]}));
    let p = page(&s);
    assert!(
        matches!(p.annotations()[0].tolerance(), Some(mcadr_drawing::tolerance::DimensionTolerance::Symmetric { value_mm, .. }) if (value_mm - 0.1).abs() < 1e-12)
    );
    assert!(p.general_tolerance.is_some());
    assert!(p.tolerance_table_config.is_some());
    assert_eq!(p.tolerance_table_config.as_ref().and_then(|c| c.origin), Some([120.0, 90.0]));
    assert_eq!(p.tolerance_zone_boundaries.len(), 1);
    assert_eq!(p.tolerance_notes.len(), 1);
    let metadata = &s.graph().nodes()[s.graph().find("drawing").unwrap() as usize].metadata;
    let tt = metadata["drawing.technical_requirements"].to_string();
    assert!(tt.contains("Общие допуски по ГОСТ 30893.1 — m"), "{tt}");
    assert!(tt.contains("Разность размеров 0,1 мм."), "{tt}");

    run(&mut s, "set_general_tolerance", json!({"sheet": "drawing", "tolerance": null}));
    run(&mut s, "set_tolerance_table", json!({"sheet": "drawing", "table": null}));
    run(&mut s, "set_tolerance_zone_boundaries", json!({"sheet": "drawing", "boundaries": []}));
    run(&mut s, "set_tolerance_notes", json!({"sheet": "drawing", "notes": []}));
    let p = page(&s);
    assert!(p.general_tolerance.is_none());
    assert!(p.tolerance_table_config.is_none());
    assert!(p.tolerance_zone_boundaries.is_empty());
    assert!(p.tolerance_notes.is_empty());
}
