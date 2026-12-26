#![allow(clippy::unwrap_used, clippy::panic)] // helpers outside #[test] functions

use mcadr_graph::{Graph, Op};
use mcadr_math::{Vec2, Vec3};
use mcadr_model::{ModelError, parse, to_json};
use mcadr_ops::Mode;

fn sample() -> Graph {
    let mut g = Graph::default();
    // Values chosen to break naive float printing: 0.1 + 0.2, a subnormal-adjacent tiny number.
    let poly = vec![Vec2::new(0.0, 0.0), Vec2::new(0.1 + 0.2, 0.0), Vec2::new(0.0, 1e-300 * 1e299)];
    let p = g.add("plate", Op::Prism { polygon: poly, z0: (-1.5).into(), z1: std::f64::consts::PI.into() }, &[]).unwrap();
    g.add(
        "moved",
        Op::Transform { translate: [1e7.into(), (-3.0).into(), 0.0.into()], axis: Vec3::new(0.3, -0.5, 0.8), angle_deg: 37.25.into() },
        &[p],
    )
    .unwrap();
    g
}

#[test]
fn round_trip_is_exact_and_canonical() {
    let g = sample();
    let text = to_json(&g);
    let back = parse(&text).unwrap();
    assert_eq!(back, g);
    assert_eq!(to_json(&back), text);
}

#[test]
fn defaults_and_input_order() {
    let g = parse(
        r#"{"format": "mcadr/1", "features": [
        {"name": "a", "op": "prism", "polygon": [[0, 0], [1, 0], [0, 1]], "z0": 0, "z1": 1},
        {"name": "b", "op": "transform", "inputs": ["a"]}
    ]}"#,
    )
    .unwrap();
    assert_eq!(
        g.nodes()[1].op,
        Op::Transform { translate: [0.0.into(), 0.0.into(), 0.0.into()], axis: Vec3::new(0.0, 0.0, 1.0), angle_deg: 0.0.into() }
    );
}

#[test]
fn mistakes_are_reported_with_the_feature() {
    let case = |features: &str| parse(&format!(r#"{{"format": "mcadr/1", "features": [{features}]}}"#)).unwrap_err().to_string();
    assert!(case(r#"{"name": "b", "op": "transform", "inputs": ["a"]}"#).contains("unknown input `a`"));
    assert!(case(r#"{"name": "a", "op": "prism", "polygon": [], "z0": 0, "z1": 1, "z2": 5}"#).contains("z2"));
    assert!(case(r#"{"name": "a", "op": "cylinder"}"#).contains("cylinder"));
    assert!(matches!(parse(r#"{"format": "mcadr/2", "features": []}"#), Err(ModelError::Format(_))));
}

#[test]
fn parses_legacy_datum_model_format() {
    let g =
        parse(r#"{"format": "datum/1", "features": [{"name": "a", "op": "prism", "polygon": [[0, 0], [1, 0], [0, 1]], "z0": 0, "z1": 1}]}"#).unwrap();
    assert_eq!(g.nodes().len(), 1);
}

/// A file from before patterns in sketches (D128): a cut's `pattern` becomes a pattern of its
/// sketch, named after the cut, copying a group of all the sketch's profile curves; and from
/// before extrusion modes (D187), the cut an extrusion cutting through.
#[test]
fn a_cut_pattern_moves_into_its_sketch() {
    let old = r#"{"format": "mcadr/1", "features": [
        {"name": "s", "op": "sketch", "sketch": {"points": {"h": [5, 5]}, "circles": {"hole": {"center": "h", "diameter": 2}}}},
        {"name": "perf", "op": "cut", "inputs": ["s", "s"], "pattern": {"count": [3, 2], "step": [[4, 0], [0, 4]]}}]}"#;
    let g = parse(old).unwrap();
    let Op::Sketch { sketch, .. } = &g.nodes()[0].op else { panic!("a sketch") };
    assert_eq!(sketch.groups["perf_cell"], ["hole"]);
    let p = &sketch.patterns["perf"];
    assert_eq!((p.of.as_str(), p.count.clone()), ("perf_cell", Some([3.0.into(), 2.0.into()])));
    let through = Op::Extrude {
        z0: 0.0.into(),
        z1: None,
        symmetric: false,
        mode: Mode::Cut,
        through: true,
        wall: false,
        profiles: Vec::new(),
        layer: None,
        blank_only: false,
        kerf: None,
    };
    assert_eq!(g.nodes()[1].op, through);
}

#[test]
fn master_sketch_two_layers_extrude_and_layer_commands() {
    let mut s = mcadr_model::Session::default();
    let run = |s: &mut mcadr_model::Session, cmd: &str, p: serde_json::Value| s.execute(cmd, &p).unwrap_or_else(|e| panic!("{cmd}: {e}"));

    run(
        &mut s,
        "add",
        serde_json::json!({
            "name": "master",
            "op": "sketch",
            "sketch": {
                "layers": {
                    "board": {"color": [30, 165, 80], "locked": true},
                    "substrate": {"color": [45, 120, 225]}
                },
                "points": {
                    "a": [0, 0], "b": [100, 0], "c": [100, 60], "d": [0, 60],
                    "e": [-10, -10], "f": [110, -10], "g": [110, 70], "h": [-10, 70]
                },
                "lines": {
                    "b1": {"from": "a", "to": "b", "layer": "board"},
                    "b2": {"from": "b", "to": "c", "layer": "board"},
                    "b3": {"from": "c", "to": "d", "layer": "board"},
                    "b4": {"from": "d", "to": "a", "layer": "board"},
                    "s1": {"from": "e", "to": "f", "layer": "substrate"},
                    "s2": {"from": "f", "to": "g", "layer": "substrate"},
                    "s3": {"from": "g", "to": "h", "layer": "substrate"},
                    "s4": {"from": "h", "to": "e", "layer": "substrate"}
                }
            }
        }),
    );

    // Two independent extrusions from one master sketch by layer filter.
    run(&mut s, "extrude", serde_json::json!({"name": "board_body", "sketch": "master", "mode": "new", "z1": 2.0, "layer": "board"}));
    run(
        &mut s,
        "extrude",
        serde_json::json!({"name": "substrate_body", "sketch": "master", "mode": "new", "z0": -3.0, "z1": 0.0, "layer": "substrate"}),
    );

    let board_mass = run(&mut s, "mass_properties", serde_json::json!({"name": "board_body"}));
    let sub_mass = run(&mut s, "mass_properties", serde_json::json!({"name": "substrate_body"}));
    assert!((board_mass["volume"].as_f64().unwrap() - 100.0 * 60.0 * 2.0).abs() < 1e-6);
    assert!((sub_mass["volume"].as_f64().unwrap() - 120.0 * 80.0 * 3.0).abs() < 1e-6);

    let feature = |s: &mut mcadr_model::Session, name: &str| {
        s.execute("inspect", &serde_json::json!({})).unwrap()["features"].as_array().unwrap().iter().find(|f| f["name"] == name).cloned().unwrap()
    };

    // Rename layer, move primitive, delete layer (moves primitives to "0") and Undo.
    run(&mut s, "edit_sketch", serde_json::json!({"name": "master", "rename_layer": {"from": "substrate", "to": "base"}}));
    let insp = feature(&mut s, "master");
    assert_eq!(insp["sketch"]["lines"]["s1"]["layer"], "base");

    run(&mut s, "edit_sketch", serde_json::json!({"name": "master", "set_layer": {"layer": "board", "elements": ["s1"]}}));
    let insp = feature(&mut s, "master");
    assert_eq!(insp["sketch"]["lines"]["s1"]["layer"], "board");

    run(&mut s, "edit_sketch", serde_json::json!({"name": "master", "layers": {"base": null}}));
    let insp = feature(&mut s, "master");
    assert!(insp["sketch"]["layers"].get("base").is_none());
    assert!(insp["sketch"]["lines"]["s2"].get("layer").is_none(), "deleted layer primitives move to default layer 0");

    // Undo restores deleted layer.
    run(&mut s, "undo", serde_json::json!({}));
    let insp = feature(&mut s, "master");
    assert!(insp["sketch"]["layers"].get("base").is_some());
    assert_eq!(insp["sketch"]["lines"]["s2"]["layer"], "base");
}

#[test]
fn import_sketch_dxf_preserves_layers_and_aci_colors() {
    let dxf = "\
0
SECTION
2
TABLES
0
TABLE
2
LAYER
0
LAYER
2
CUT_OUTER
62
3
0
LAYER
2
HOLES
62
5
0
ENDTAB
0
ENDSEC
0
SECTION
2
ENTITIES
0
LINE
8
CUT_OUTER
10
0.0
20
0.0
11
50.0
21
0.0
0
CIRCLE
8
HOLES
10
25.0
20
10.0
40
5.0
0
ENDSEC
0
EOF
";
    let dir = std::env::temp_dir().join(format!("mcadr_dxf_layers_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("layered.dxf");
    std::fs::write(&path, dxf).unwrap();

    let mut s = mcadr_model::Session::default();
    s.execute("add", &serde_json::json!({"name": "sk", "op": "sketch", "sketch": {"points": {}}})).unwrap();
    let reply = s.execute("import_sketch_dxf", &serde_json::json!({"name": "sk", "path": path.to_str().unwrap()})).unwrap();
    assert_eq!(reply["lines"], 1);
    assert_eq!(reply["circles"], 1);

    let feature = |s: &mut mcadr_model::Session, name: &str| {
        s.execute("inspect", &serde_json::json!({})).unwrap()["features"].as_array().unwrap().iter().find(|f| f["name"] == name).cloned().unwrap()
    };
    let insp = feature(&mut s, "sk");
    assert_eq!(insp["sketch"]["layers"]["CUT_OUTER"]["color"], serde_json::json!([35, 170, 75]));
    assert_eq!(insp["sketch"]["layers"]["HOLES"]["color"], serde_json::json!([45, 110, 225]));
    assert_eq!(insp["sketch"]["lines"]["dxf_l1"]["layer"], "CUT_OUTER");
    assert_eq!(insp["sketch"]["circles"]["dxf_c1"]["layer"], "HOLES");

    // Importing into an explicit target layer places everything on that layer.
    s.execute("import_sketch_dxf", &serde_json::json!({"name": "sk", "path": path.to_str().unwrap(), "layer": "imported"})).unwrap();
    let insp = feature(&mut s, "sk");
    assert_eq!(insp["sketch"]["lines"]["dxf_l2"]["layer"], "imported");
    assert_eq!(insp["sketch"]["circles"]["dxf_c2"]["layer"], "imported");

    let _ = std::fs::remove_dir_all(&dir);
}
