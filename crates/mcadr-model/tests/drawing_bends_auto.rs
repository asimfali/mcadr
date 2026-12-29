//! End-to-end integration tests for the 4 author reference examples from
//! `status/drawing-bends-auto.md` (stage 6):
//! 1. Symmetric & asymmetric U-channel (`Flange`) with 1 central flat break on sheet 1.
//! 2. Flat plate (`Заглушка` / `Экран межблочный`) with 2 symmetry axes and edge thickness.
//! 3. Asymmetric profile with sloped flange (`Язык`): 170°** and rotated 90°**, 2 symmetric flat breaks & sheet-2 overflow.
//! 4. Trapezoid profile (`Стенка задняя`): 150°** angles, short flanges, thickness, PDF determinism across 1/4/16 threads.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::path::PathBuf;

use mcadr_brep::{Ix, Surface};
use mcadr_drawing::dimension::LinearDirection;
use mcadr_drawing::font::FontStore;
use mcadr_drawing::sheet::StandardTemplate;
use mcadr_graph::Evaluator;
use mcadr_math::Vec2;
use mcadr_model::Session;
use mcadr_model::drawing::automation::{plan_flat_auto_breaks, plan_flat_auto_layout, synthesize_sheet_bend_dimensions};
use mcadr_model::drawing::dimensions::{DimensionView, DrawingAnnotation};
use mcadr_model::drawing::{BreakAxis, SymmetryAxes, layout_graph_sheets};
use mcadr_ops::{Flat, FlatPiece};
use serde_json::json;

fn repo_fonts() -> FontStore {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap().to_path_buf();
    FontStore::load_dirs(&[root.join("fonts")]).unwrap()
}

fn eskd_template() -> StandardTemplate {
    serde_json::from_value(mcadr_drawing::standard_files::built_in_eskd().unwrap()).unwrap()
}

/// Runs `auto_dimension_bends` + `export_pdf` on 1, 4, and 16 Rayon threads and asserts
/// byte-identical PDF output (`%PDF-` header + identical bytes across all thread counts)
/// and zero unresolved dimensions on the rebuilt sheet.
fn assert_auto_dim_pdf_deterministic(model_json: &str, sheet: &str, tag: &str) -> Vec<u8> {
    let dir = std::env::temp_dir().join(format!("mcadr-stage6-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let model_path = dir.join("model.json");
    std::fs::write(&model_path, model_json).unwrap();

    let mut outputs: Vec<Vec<u8>> = Vec::new();
    for threads in [1usize, 4, 16] {
        let pdf_path = dir.join(format!("out-{threads}.pdf"));
        let bytes = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap().install(|| {
            let mut session = Session::default();
            session.execute("open", &json!({"path": model_path.display().to_string()})).unwrap();
            session.execute("auto_dimension_bends", &json!({"sheet": sheet})).unwrap();
            let pages = session.drawing_pages().unwrap().0;
            assert!(!pages[0].annotations().is_empty(), "{tag}: auto_dimension_bends must add dimensions");
            assert!(
                pages[0].unresolved_dimensions.is_empty(),
                "{tag}: all synthesized dimensions must resolve cleanly: {:?}",
                pages[0].unresolved_dimensions
            );
            let res = session.execute("export_pdf", &json!({"path": pdf_path.display().to_string()})).unwrap();
            assert!(res["pages"].as_u64().unwrap_or(0) >= 1, "PDF export must produce at least 1 page");
            std::fs::read(&pdf_path).unwrap()
        });
        assert!(bytes.starts_with(b"%PDF-"), "valid PDF header expected for {tag} ({threads} threads)");
        outputs.push(bytes);
    }

    assert_eq!(outputs[0], outputs[1], "PDF must be byte-identical between 1 and 4 threads for {tag}");
    assert_eq!(outputs[0], outputs[2], "PDF must be byte-identical between 1 and 16 threads for {tag}");
    let _ = std::fs::remove_dir_all(&dir);
    outputs.remove(0)
}

fn build_unfold_from_sheet(sheet_json: &str) -> Flat {
    let graph = mcadr_model::parse(sheet_json).unwrap();
    let eval = Evaluator::default().evaluate(&graph);
    let body = eval.final_values(&graph).into_iter().find_map(|v| v.body()).expect("sheet body");
    let face_id = body
        .faces()
        .iter()
        .enumerate()
        .filter(|(_, f)| matches!(f.surface, Surface::Plane(_)))
        .max_by(|(i, _), (j, _)| body.face_area(*i as Ix).abs().total_cmp(&body.face_area(*j as Ix).abs()))
        .map(|(_, f)| f.id)
        .expect("planar sheet face");
    let mut value: serde_json::Value = serde_json::from_str(sheet_json).unwrap();
    value["features"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name": "u", "op": "unfold", "inputs": ["s"], "face": format!("{face_id:?}"), "k_factor": 0.4}));
    let unfold_graph = mcadr_model::parse(&serde_json::to_string(&value).unwrap()).unwrap();
    let unfold_eval = Evaluator::default().evaluate(&unfold_graph);
    unfold_eval.final_values(&unfold_graph).into_iter().find_map(|v| v.flat().cloned()).expect("unfolded flat")
}

#[test]
fn example1_flange_u_channel_symmetry_asymmetry_and_flat_one_break() {
    // Symmetric U-channel (`Flange`: width 102, legs 20.8, length 500, thickness 0.8).
    let sym_src = r#"{
      "format": "mcadr/1",
      "features": [
        {
          "name": "path",
          "op": "sketch",
          "sketch": {
            "points": { "a": [0, 20.8], "b": [0, 0], "c": [102, 0], "d": [102, 20.8] },
            "lines": {
              "ab": { "from": "a", "to": "b" },
              "bc": { "from": "b", "to": "c" },
              "cd": { "from": "c", "to": "d" }
            }
          }
        },
        { "name": "s", "op": "sheet", "inputs": ["path"], "thickness": 0.8, "radius": 1.5, "side": "left", "z0": 0, "z1": 80 },
        { "name": "drawing", "op": "drawing_sheet", "inputs": ["s"], "standard": "ESKD", "format": "A3" }
      ]
    }"#;
    let graph = mcadr_model::parse(sym_src).unwrap();
    let eval = Evaluator::default().evaluate(&graph);
    let body = eval.final_values(&graph).into_iter().find_map(|v| v.body()).unwrap();
    let fonts = repo_fonts();
    let pages = layout_graph_sheets(&graph, &eval, None, &BTreeMap::new(), &fonts).unwrap();
    let tpl = eskd_template();

    assert!(
        pages[0].view_symmetry_axes(DimensionView::Top).is_some_and(|s| s.vertical_x.is_some()),
        "1:1 U-channel Top profile view must have a vertical symmetry axis; bounds={:?}, front={:?}, top={:?}, left={:?}",
        body.bounds(),
        pages[0].view_symmetry_axes(DimensionView::Front),
        pages[0].view_symmetry_axes(DimensionView::Top),
        pages[0].view_symmetry_axes(DimensionView::Left)
    );
    let synth_sym = synthesize_sheet_bend_dimensions(body, &pages[0], &tpl);
    assert!(!synth_sym.added.is_empty(), "symmetric U-channel must generate dimensions");
    // Symmetric U-channel must NOT duplicate the leg height (only 1 controlled `**` flange, no duplicate OverallSpan)
    // and must NOT emit an interior web span (96*) under the outer overall span (102*).
    let controlled_flanges = synth_sym.added.iter().filter(|a| matches!(a, DrawingAnnotation::Linear(_)) && a.note() == Some("**")).count();
    assert_eq!(controlled_flanges, 1, "symmetric U-channel must place exactly 1 controlled (**) flange dimension: {:?}", synth_sym.added);

    // Long flat pattern (500 mm): with `break_protect_symmetry_axis = true` (default) -> 2 symmetric breaks
    // preserving the central symmetry axis; with `break_protect_symmetry_axis = false` -> 1 central break.
    let long_src = sym_src.replace("\"z1\": 80", "\"z1\": 500");
    let flat = build_unfold_from_sheet(&long_src);
    let flat_h = if flat.size.y > flat.size.x { flat.rotated_90_ccw() } else { flat };
    let sym_flat = SymmetryAxes { vertical_x: Some(flat_h.size.x * 0.5), horizontal_y: Some(flat_h.size.y * 0.5) };
    let breaks_sym = plan_flat_auto_breaks(&flat_h, BreakAxis::Horizontal, 2.0, 140.0, sym_flat, &tpl)
        .expect("long symmetric Flange must plan 2 breaks around symmetry axis");
    assert_eq!(breaks_sym.len(), 2, "protected symmetry axis must yield 2 symmetric breaks");
    assert!(breaks_sym[0].end < flat_h.size.x * 0.5 && breaks_sym[1].start > flat_h.size.x * 0.5);

    let mut tpl_single = tpl.clone();
    tpl_single.automation.break_protect_symmetry_axis = false;
    let breaks_one = plan_flat_auto_breaks(&flat_h, BreakAxis::Horizontal, 2.0, 140.0, sym_flat, &tpl_single)
        .expect("unprotected centre on Flange must plan 1 central break");
    assert_eq!(breaks_one.len(), 1, "unprotected clear centre on Flange must yield 1 central break");
    assert!(breaks_one[0].start < flat_h.size.x * 0.5 && breaks_one[0].end > flat_h.size.x * 0.5);

    // Asymmetric U-channel (legs 20 and 38): symmetry axis disappears and both legs are planned.
    let asym_src = r#"{
      "format": "mcadr/1",
      "features": [
        {
          "name": "path",
          "op": "sketch",
          "sketch": {
            "points": { "a": [0, 20], "b": [0, 0], "c": [102, 0], "d": [102, 38] },
            "lines": {
              "ab": { "from": "a", "to": "b" },
              "bc": { "from": "b", "to": "c" },
              "cd": { "from": "c", "to": "d" }
            }
          }
        },
        { "name": "s", "op": "sheet", "inputs": ["path"], "thickness": 0.8, "radius": 1.5, "side": "left", "z0": 0, "z1": 120 },
        { "name": "drawing", "op": "drawing_sheet", "inputs": ["s"], "standard": "ESKD", "format": "A4" }
      ]
    }"#;
    let asym_graph = mcadr_model::parse(asym_src).unwrap();
    let asym_eval = Evaluator::default().evaluate(&asym_graph);
    let asym_body = asym_eval.final_values(&asym_graph).into_iter().find_map(|v| v.body()).unwrap();
    let asym_pages = layout_graph_sheets(&asym_graph, &asym_eval, None, &BTreeMap::new(), &fonts).unwrap();
    let synth_asym = synthesize_sheet_bend_dimensions(asym_body, &asym_pages[0], &tpl);
    assert!(synth_asym.analysis.planned.len() >= synth_sym.analysis.planned.len(), "asymmetric U-channel must not suppress unequal leg");

    // PDF determinism across 1 / 4 / 16 threads.
    assert_auto_dim_pdf_deterministic(sym_src, "drawing", "flange");
}

#[test]
fn example2_flat_plate_two_symmetry_axes_edge_thickness_and_pdf_determinism() {
    let plate_src = r#"{
      "format": "mcadr/1",
      "features": [
        {"name":"plate","op":"prism","polygon":[[0,0],[125,0],[125,276],[0,276]],"z0":0,"z1":0.7},
        {"name":"drawing","op":"drawing_sheet","inputs":["plate"],"standard":"ESKD","format":"A4"}
      ]
    }"#;
    let graph = mcadr_model::parse(plate_src).unwrap();
    let eval = Evaluator::default().evaluate(&graph);
    let body = eval.final_values(&graph).into_iter().find_map(|v| v.body()).unwrap();
    let fonts = repo_fonts();
    let pages = layout_graph_sheets(&graph, &eval, None, &BTreeMap::new(), &fonts).unwrap();
    let tpl = eskd_template();

    // Top view must have both X and Y symmetry axes.
    let top_sym = pages[0].view_symmetry_axes(DimensionView::Top).expect("Top view symmetry axes");
    assert!(top_sym.vertical_x.is_some() && top_sym.horizontal_y.is_some(), "flat plate must have 2 symmetry axes: {top_sym:?}");

    let synth = synthesize_sheet_bend_dimensions(body, &pages[0], &tpl);
    assert!(!synth.added.is_empty());
    // Thickness must be placed on an edge view (Front/Left), not Top.
    assert!(synth.added.iter().any(|a| a.view() != DimensionView::Top), "thickness must be placed on an edge view");

    assert_auto_dim_pdf_deterministic(plate_src, "drawing", "flat-plate");
}

#[test]
fn example3_sloped_profile_tongue_angles_two_flat_breaks_and_pdf_determinism() {
    // Asymmetric profile (`Язык`): horizontal bottom 12 -> 90° -> vertical 42 -> 170° -> sloped 30 -> 90° -> rotated top 15.
    let a170 = 80.0_f64.to_radians(); // 10° tilt from vertical (included angle 170°)
    let x2 = 12.0 + 30.0 * libm::cos(a170);
    let y2 = 42.0 + 30.0 * libm::sin(a170);
    let x3 = x2 - 15.0 * libm::sin(a170);
    let y3 = y2 + 15.0 * libm::cos(a170);
    let tongue_src = format!(
        r#"{{
          "format": "mcadr/1",
          "features": [
            {{
              "name": "path",
              "op": "sketch",
              "sketch": {{
                "points": {{
                  "p0": [0, 0],
                  "p1": [12, 0],
                  "p2": [12, 42],
                  "p3": [{x2:.4}, {y2:.4}],
                  "p4": [{x3:.4}, {y3:.4}]
                }},
                "lines": {{
                  "l0": {{ "from": "p0", "to": "p1" }},
                  "l1": {{ "from": "p1", "to": "p2" }},
                  "l2": {{ "from": "p2", "to": "p3" }},
                  "l3": {{ "from": "p3", "to": "p4" }}
                }}
              }}
            }},
            {{ "name": "s", "op": "sheet", "inputs": ["path"], "thickness": 0.8, "radius": 1.5, "side": "left", "z0": 0, "z1": 420 }},
            {{ "name": "drawing", "op": "drawing_sheet", "inputs": ["s"], "standard": "ESKD", "format": "A4" }}
          ]
        }}"#
    );
    let graph = mcadr_model::parse(&tongue_src).unwrap();
    let eval = Evaluator::default().evaluate(&graph);
    let body = eval.final_values(&graph).into_iter().find_map(|v| v.body()).unwrap();
    let fonts = repo_fonts();
    let pages = layout_graph_sheets(&graph, &eval, None, &BTreeMap::new(), &fonts).unwrap();
    let tpl = eskd_template();

    let synth = synthesize_sheet_bend_dimensions(body, &pages[0], &tpl);
    let angles: Vec<_> = synth.added.iter().filter(|a| matches!(a, DrawingAnnotation::Angular(_))).collect();
    assert!(!angles.is_empty(), "sloped profile must synthesize controlled angles (170°** / rotated 90°**)");
    for ang in &angles {
        assert_eq!(ang.note(), Some("**"), "controlled bend angle must carry ** suffix");
    }
    assert!(
        synth.added.iter().any(|a| matches!(a, DrawingAnnotation::Linear(d) if d.direction == LinearDirection::Aligned)),
        "sloped flange must synthesize an Aligned linear dimension"
    );

    // Unfold with central hole on symmetry axis -> 2 symmetric breaks.
    let mut flat = build_unfold_from_sheet(&tongue_src);
    if flat.size.y > flat.size.x {
        flat = flat.rotated_90_ccw();
    }
    flat.pieces.push(FlatPiece::Circle { center: Vec2::new(flat.size.x * 0.5, flat.size.y * 0.5), radius: 2.25 });
    let sym = SymmetryAxes { vertical_x: Some(flat.size.x * 0.5), horizontal_y: None };
    let breaks =
        plan_flat_auto_breaks(&flat, BreakAxis::Horizontal, 2.0, 130.0, sym, &tpl).expect("central hole on symmetry axis must plan 2 breaks");
    assert_eq!(breaks.len(), 2, "must split into 2 breaks flanking central hole/axis: {breaks:?}");

    // Full flat layout planning succeeds deterministically.
    let plan1 = plan_flat_auto_layout(&flat, &pages[0], &tpl).expect("flat auto layout plan");
    let plan2 = plan_flat_auto_layout(&flat, &pages[0], &tpl).expect("flat auto layout plan");
    assert_eq!(plan1, plan2, "flat auto layout plan must be deterministic");

    assert_auto_dim_pdf_deterministic(&tongue_src, "drawing", "tongue");
}

#[test]
fn example4_trapezoid_profile_150_deg_and_pdf_determinism() {
    // Symmetric trapezoid (`Стенка задняя`): short flange 14 -> 150° -> sloped wall -> 150° -> back wall -> 150° -> sloped -> 150° -> short flange 14.
    let dx = 30.0 * libm::cos(30.0_f64.to_radians());
    let dy = 30.0 * libm::sin(30.0_f64.to_radians());
    let trap_src = format!(
        r#"{{
          "format": "mcadr/1",
          "features": [
            {{
              "name": "path",
              "op": "sketch",
              "sketch": {{
                "points": {{
                  "p0": [0, 0],
                  "p1": [14, 0],
                  "p2": [{:.4}, {:.4}],
                  "p3": [{:.4}, {:.4}],
                  "p4": [{:.4}, 0],
                  "p5": [{:.4}, 0]
                }},
                "lines": {{
                  "l0": {{ "from": "p0", "to": "p1" }},
                  "l1": {{ "from": "p1", "to": "p2" }},
                  "l2": {{ "from": "p2", "to": "p3" }},
                  "l3": {{ "from": "p3", "to": "p4" }},
                  "l4": {{ "from": "p4", "to": "p5" }}
                }}
              }}
            }},
            {{ "name": "s", "op": "sheet", "inputs": ["path"], "thickness": 0.7, "radius": 1.5, "side": "left", "z0": 0, "z1": 80 }},
            {{ "name": "drawing", "op": "drawing_sheet", "inputs": ["s"], "standard": "ESKD", "format": "A4" }}
          ]
        }}"#,
        14.0 + dx,
        dy,
        14.0 + dx + 80.0,
        dy,
        14.0 + 2.0 * dx + 80.0,
        28.0 + 2.0 * dx + 80.0,
    );
    let graph = mcadr_model::parse(&trap_src).unwrap();
    let eval = Evaluator::default().evaluate(&graph);
    let body = eval.final_values(&graph).into_iter().find_map(|v| v.body()).unwrap();
    let fonts = repo_fonts();
    let pages = layout_graph_sheets(&graph, &eval, None, &BTreeMap::new(), &fonts).unwrap();
    let tpl = eskd_template();

    let synth = synthesize_sheet_bend_dimensions(body, &pages[0], &tpl);
    assert!(!synth.added.is_empty());
    assert!(
        synth.added.iter().any(|a| matches!(a, DrawingAnnotation::Angular(_)) && a.note() == Some("**")),
        "trapezoid must synthesize 150°** controlled bend angle"
    );

    assert_auto_dim_pdf_deterministic(&trap_src, "drawing", "trapezoid");
}

#[test]
fn example5_oblique_flange_flat_and_3d_bends() {
    let flange_src = r#"{
      "format": "mcadr/1",
      "features": [
        {
          "name": "sketch1",
          "op": "sketch",
          "plane": {
            "normal": [1.0, 0.0, 0.0],
            "origin": [0.0, 0.0, 0.0],
            "x_axis": [0.0, 1.0, 0.0]
          },
          "sketch": {
            "constraints": [
              { "line": "l1", "type": "length", "value": 200.0 },
              { "line": "l1", "type": "horizontal" },
              { "points": ["origin", "p3"], "type": "vertical" }
            ],
            "lines": {
              "l1": { "from": "origin", "to": "p1" },
              "l2": { "from": "p1", "to": "p2" },
              "l3": { "from": "p2", "to": "p3" },
              "l4": { "from": "p3", "to": "origin" }
            },
            "points": {
              "p1": [200.0, 0.0],
              "p2": [339.7928902495638, 221.9244852253966],
              "p3": [0.0, 250.5567697675958]
            }
          }
        },
        { "inputs": ["sketch1"], "name": "plate1", "op": "plate", "thickness": 2.0 },
        {
          "angle": 90.0,
          "edges": [
            "8a04bf8c008097bff07b34722ea237e6",
            "ff9e217f2618fde5d524684e9d29ebeb",
            "bf814cb83a0c09f5e6955c6289311e3a"
          ],
          "height": 20.0,
          "radius": 2.0,
          "inputs": ["plate1"],
          "name": "flange1",
          "op": "flange"
        },
        {
          "angle": 90.0,
          "edges": ["86d7ebd4945317cbb0598a1e4f268e92"],
          "flip": true,
          "height": 20.0,
          "radius": 2.0,
          "inputs": ["flange1"],
          "name": "flange2",
          "op": "flange"
        }
      ],
      "parts": {
        "plate1": { "rule": "Лист 2 мм" }
      }
    }"#;

    let graph = mcadr_model::parse(flange_src).unwrap();
    let eval = Evaluator::default().evaluate(&graph);
    let body = eval.final_values(&graph).into_iter().find_map(|v| v.body()).unwrap();
    let face_id = body
        .faces()
        .iter()
        .enumerate()
        .filter(|(_, f)| matches!(f.surface, Surface::Plane(_)))
        .max_by(|(i, _), (j, _)| body.face_area(*i as Ix).abs().total_cmp(&body.face_area(*j as Ix).abs()))
        .map(|(_, f)| f.id)
        .expect("base plate face");

    let mut val: serde_json::Value = serde_json::from_str(flange_src).unwrap();
    val["features"].as_array_mut().unwrap().push(json!({
        "name": "unfold1",
        "op": "unfold",
        "inputs": ["flange2"],
        "face": format!("{face_id:?}"),
        "k_factor": 0.4
    }));
    val["features"].as_array_mut().unwrap().push(json!({
        "name": "sheet1",
        "op": "drawing_sheet",
        "inputs": ["flange2"],
        "standard": "ESKD",
        "format": "A4"
    }));
    val["features"].as_array_mut().unwrap().push(json!({
        "name": "sheet2",
        "op": "drawing_sheet",
        "inputs": ["unfold1"],
        "standard": "ESKD",
        "format": "A4"
    }));
    let full_src = serde_json::to_string_pretty(&val).unwrap();
    let full_graph = mcadr_model::parse(&full_src).unwrap();
    let full_eval = Evaluator::default().evaluate(&full_graph);
    let flat = full_eval.final_values(&full_graph).into_iter().find_map(|v| v.flat().cloned()).expect("flat");
    let groups = flat.bend_groups();
    let bend_dims = mcadr_bends::compute_flat_bend_dimensions(&flat, &groups);
    assert_eq!(groups.len(), 4, "flange.mpt must have 4 bend groups");
    assert_eq!(bend_dims.len(), 4, "all 4 bends (including oblique) must have flat backgauge dimensions");
    for d in &bend_dims {
        assert!((d.distance_mm - 18.2).abs() < 0.2, "unexpected backgauge distance for bend {}: {}", d.order, d.distance_mm);
    }

    let fonts = repo_fonts();
    let pages = layout_graph_sheets(&full_graph, &full_eval, None, &BTreeMap::new(), &fonts).unwrap();
    let tpl = eskd_template();
    let synth = synthesize_sheet_bend_dimensions(body, &pages[0], &tpl);
    let flange_reqs = synth
        .analysis
        .requirements
        .items
        .iter()
        .filter(|r| matches!(r.id, mcadr_model::drawing::automation::RequirementId::FlangeLength { .. }))
        .count();
    let angle_reqs = synth
        .analysis
        .requirements
        .items
        .iter()
        .filter(|r| matches!(r.id, mcadr_model::drawing::automation::RequirementId::BendAngle { .. }))
        .count();
    assert_eq!(flange_reqs, 2, "must deduplicate 3 equal +X flanges to 1 and keep opposite -X flange: {:?}", synth.analysis.requirements.items);
    assert_eq!(angle_reqs, 0, "90-degree oblique flanges off a flat base plate must not emit 90° angle requirements");
    assert!(!synth.added.is_empty(), "must synthesize 3D bend dimensions for flange.mpt");

    assert_auto_dim_pdf_deterministic(&full_src, "sheet1", "oblique-flange");
}

#[test]
fn empty_sheet_auto_layout_creates_3d_views_and_flat_sheet_with_bend_table() {
    let dir = std::env::temp_dir().join(format!("mcadr-empty-auto-layout-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let part_path = dir.join("flange.mpt");
    let drawing_path = dir.join("flange.mdw");

    let part_src = r#"{
      "format": "mcadr/1",
      "features": [
        {
          "name": "sketch1",
          "op": "sketch",
          "plane": { "normal": [1.0, 0.0, 0.0], "origin": [0.0, 0.0, 0.0], "x_axis": [0.0, 1.0, 0.0] },
          "sketch": {
            "constraints": [
              { "line": "l1", "type": "length", "value": 200.0 },
              { "line": "l1", "type": "horizontal" },
              { "points": ["origin", "p3"], "type": "vertical" }
            ],
            "lines": {
              "l1": { "from": "origin", "to": "p1" },
              "l2": { "from": "p1", "to": "p2" },
              "l3": { "from": "p2", "to": "p3" },
              "l4": { "from": "p3", "to": "origin" }
            },
            "points": {
              "p1": [200.0, 0.0],
              "p2": [339.7928902495638, 221.9244852253966],
              "p3": [0.0, 250.5567697675958]
            }
          }
        },
        { "inputs": ["sketch1"], "name": "plate1", "op": "plate", "thickness": 2.0 },
        {
          "angle": 90.0,
          "edges": [
            "8a04bf8c008097bff07b34722ea237e6",
            "ff9e217f2618fde5d524684e9d29ebeb",
            "bf814cb83a0c09f5e6955c6289311e3a"
          ],
          "height": 20.0,
          "radius": 2.0,
          "inputs": ["plate1"],
          "name": "flange1",
          "op": "flange"
        },
        {
          "angle": 90.0,
          "edges": ["86d7ebd4945317cbb0598a1e4f268e92"],
          "flip": true,
          "height": 20.0,
          "radius": 2.0,
          "inputs": ["flange1"],
          "name": "flange2",
          "op": "flange"
        }
      ]
    }"#;
    let empty_drawing = r#"{
      "format": "mcadr-drawing/1",
      "sheets": [
        { "name": "sheet", "op": "drawing_sheet", "standard": "ESKD", "format": "A4" }
      ]
    }"#;
    std::fs::write(&part_path, part_src).unwrap();
    std::fs::write(&drawing_path, empty_drawing).unwrap();

    let mut session = mcadr_model::drawing::DrawingSession::open(&drawing_path).unwrap();
    let mut preview = mcadr_model::drawing::DrawingPreview::default();
    let cfg = mcadr_bends::PartBendingConfig { auto_dimension_bends: true, ..Default::default() };
    preview.set_bending_config(cfg);

    let (added, flat_outcome) = session.auto_layout_sheet_with_default(0, Some((&part_path, None)), &mut preview, &|_| None).unwrap();
    assert!(added > 0, "must synthesize 3D bend dimensions on sheet 1");
    assert!(flat_outcome.is_some(), "must create and lay out flat pattern on sheet 2");
    assert_eq!(session.doc().sheets().len(), 2, "must create sheet 2 for flat pattern");
    assert!(session.doc().sheet_flat(1).unwrap().is_some(), "sheet 2 must contain flat view");
    assert_eq!(session.sheet_bend_table(1), Some(true), "sheet 2 must enable bend table");

    let rendered = preview.render(session.doc()).unwrap();
    assert_eq!(rendered.pages.len(), 2);
    assert!(rendered.pages[0].views.len() >= 2, "sheet 1 must have main + projected 3D views");
    assert!(rendered.pages[0].unresolved_dimensions.is_empty(), "sheet 1 dims must resolve: {:?}", rendered.pages[0].unresolved_dimensions);
    assert!(
        rendered.pages[0].annotations().iter().any(|a| matches!(a, DrawingAnnotation::Linear(d) if d.no_removal)),
        "sheet 1 thickness dimension must carry GOST 2.309 no_removal extension marks"
    );
    assert!(rendered.pages[1].bend_table_shown, "sheet 2 must render the bend table");
    assert!(
        rendered.pages[1].annotations().iter().filter(|a| a.view() == DimensionView::Flat).count() >= 6,
        "sheet 2 must materialize editable flat overall + bend dimensions (got {}): {:?}",
        rendered.pages[1].annotations().len(),
        rendered.pages[1].annotations()
    );
    assert!(rendered.pages[1].unresolved_dimensions.is_empty(), "sheet 2 flat dims must resolve: {:?}", rendered.pages[1].unresolved_dimensions);

    // Re-running with custom options updates sheet 1/2 formats and vertical flat orientation.
    let opts = mcadr_model::drawing::AutoLayoutOptions {
        flat_orientation: Some(mcadr_drawing::sheet::FlatViewOrientation::Vertical),
        sheet1_format: Some("A3".into()),
        sheet2_format: Some("A3".into()),
        flat_placement: mcadr_model::drawing::FlatPlacementMode::Sheet2,
    };
    let (_, outcome2) = session.auto_layout_sheet_with_options(0, Some((&part_path, None)), &opts, &mut preview, &|_| None).unwrap();
    assert_eq!(session.doc().sheets()[0]["format"], json!("A3"));
    assert_eq!(session.doc().sheets()[1]["format"], json!("A3"));
    assert!(!outcome2.unwrap().rotated_90, "tall flat blank stays unrotated under Vertical orientation");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn example6_rolled_fairing_obt() {
    let obt_src = r#"{
      "format": "mcadr/1",
      "features": [
        {
          "name": "sketch1",
          "op": "sketch",
          "plane": { "normal": [1.0, 0.0, 0.0], "origin": [0.0, 0.0, 0.0], "x_axis": [0.0, 1.0, 0.0] },
          "sketch": {
            "arcs": { "a1": { "center": "p5", "from": "p4", "to": "p3" } },
            "constraints": [
              { "line": "l1", "type": "length", "value": 20.0 },
              { "line": "l1", "type": "horizontal" },
              { "line": "l2", "type": "vertical" },
              { "curves": ["l3", "a1"], "type": "tangent" }
            ],
            "lines": {
              "l1": { "from": "origin", "to": "p1" },
              "l2": { "from": "p1", "to": "p2" },
              "l3": { "from": "p2", "to": "p3" },
              "l4": { "from": "p4", "to": "p6" }
            },
            "points": {
              "p1": [20.0, 0.0],
              "p2": [20.0, 46.90325210325928],
              "p3": [-10.981619843313638, 99.65213502857247],
              "p4": [44.1832424526246, 166.49423094919834],
              "p5": [28.791248775612765, 123.01240025683029],
              "p6": [48.612537965437156, 176.96347488857347]
            }
          }
        },
        {
          "inputs": ["sketch1"],
          "name": "sheet1",
          "op": "sheet",
          "path": "l1",
          "side": "left",
          "start": "p6",
          "thickness": 2.0,
          "radius": 2.0,
          "z0": 0.0,
          "z1": 1000.0
        }
      ]
    }"#;

    let dir = std::env::temp_dir().join(format!("mcadr-obt-diag-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let part_path = dir.join("obt.mpt");
    let drawing_path = dir.join("obt.mdw");
    let empty_drawing = r#"{
      "format": "mcadr-drawing/1",
      "sheets": [
        { "name": "sheet", "op": "drawing_sheet", "standard": "ESKD", "format": "A4" }
      ]
    }"#;
    std::fs::write(&part_path, obt_src).unwrap();
    std::fs::write(&drawing_path, empty_drawing).unwrap();

    let graph = mcadr_model::parse(obt_src).unwrap();
    let eval = Evaluator::default().evaluate(&graph);
    let body = eval.final_values(&graph).into_iter().find_map(|v| v.body()).unwrap();
    let tpl = eskd_template();
    let reqs = mcadr_model::drawing::automation::extract_sheet_requirements(body, &tpl.automation);
    assert_eq!(reqs.bends.len(), 4, "obt.mpt must detect 2 sharp bends, 1 rolled arc, and 1 arc-to-flange bend");
    assert!(reqs.thickness_mm.is_some_and(|t| (t - 2.0).abs() < 0.05), "obt.mpt sheet thickness must be 2.0 mm, got {:?}", reqs.thickness_mm);
    assert!(
        reqs.items.iter().any(|r| matches!(r.id, mcadr_model::drawing::automation::RequirementId::BendRadius { .. }) && r.suffix == "**"),
        "rolled arc must emit controlled BendRadius (**)"
    );

    let mut session = mcadr_model::drawing::DrawingSession::open(&drawing_path).unwrap();
    let mut preview = mcadr_model::drawing::DrawingPreview::default();
    preview.set_bending_config(mcadr_bends::PartBendingConfig { auto_dimension_bends: true, ..Default::default() });
    let (added, flat_outcome) = session.auto_layout_sheet_with_default(0, Some((&part_path, None)), &mut preview, &|_| None).unwrap();
    assert!(added >= 9, "obt.mpt sheet 1 must synthesize profile flanges, angles, radius, thickness, and overall dimensions (got {added})");
    let flat_outcome = flat_outcome.expect("obt.mpt must create sheet 2 flat layout");
    assert_eq!(flat_outcome.breaks, 2, "symmetric 1000 mm flat blank must insert 2 PartBreaks flanking the central symmetry axis");

    let rendered = preview.render(session.doc()).unwrap();
    let s1_anns = rendered.pages[0].annotations();
    assert!(
        s1_anns.iter().any(|a| matches!(a, DrawingAnnotation::Radius(r) if r.note.as_deref() == Some("**"))),
        "sheet 1 must include rolled R(**)"
    );
    assert!(
        s1_anns.iter().filter(|a| matches!(a, DrawingAnnotation::Angular(ang) if ang.note.as_deref() == Some("**"))).count() >= 2,
        "sheet 1 must include both bend angles (149° and arc-to-flange angle)"
    );
    assert!(
        s1_anns.iter().any(|a| matches!(a, DrawingAnnotation::Linear(d) if d.no_removal)),
        "sheet 1 must include thickness dimension with GOST 2.309 no-removal marks"
    );
    assert!(rendered.pages[0].blocked_dimensions().is_empty(), "sheet 1 must have no blocked dimensions");

    session.save().unwrap();
    let pdf_path = dir.join("obt.pdf");
    let settings = mcadr_model::drawing::DrawingRenderSettings {
        flat_bend_line_types: None,
        bending_config: mcadr_bends::PartBendingConfig { auto_dimension_bends: true, ..Default::default() },
    };
    let pages_written = mcadr_model::drawing::write_pdf_files_with_settings(
        [drawing_path.as_path()],
        None,
        None,
        &pdf_path,
        mcadr_model::drawing::PdfOverrides::default(),
        &settings,
    )
    .unwrap();
    assert_eq!(pages_written, 2, "obt.mpt PDF export must cleanly write both sheets");
    assert_eq!(rendered.pages.len(), 2);
    assert_eq!(rendered.pages[0].views.len(), 2, "sheet 1 must have profile view + broken projection view");
    assert!(rendered.pages[0].views.iter().any(|v| !v.breaks.is_empty()), "long 3D projection view must carry a PartBreak");
    assert!(rendered.pages[1].bend_table_shown, "sheet 2 must render the bend table");
    assert!(rendered.pages[1].annotations().iter().filter(|a| a.view() == DimensionView::Flat).count() >= 6);
    let _ = std::fs::remove_dir_all(&dir);
}
