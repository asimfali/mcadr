//! Sheet metal blanks of a multi-part model for nesting (status/dxf-nesting.md, stage 1):
//! automatic collection with the material and thickness of each part's sheet rule, grouping by
//! material and thickness, and errors for a missing or wrong rule.
#![allow(clippy::unwrap_used, clippy::panic)]

use mcadr_model::Session;
use mcadr_nest::{PartBlank, group_parts};
use mcadr_ops::FlatPiece;
use serde_json::{Value, json};

fn run(s: &mut Session, cmd: &str, p: Value) -> Value {
    s.execute(cmd, &p).unwrap_or_else(|e| panic!("{cmd}: {e}"))
}

/// A session in a temp project with materials `Сталь 08пс` and `Алюминий`, sheet rules
/// `Лист 2 мм`, `Лист 3 мм`, `Алюминий 2 мм` and the part rule `Деталь`.
fn project(name: &str) -> Session {
    let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("part")).unwrap();
    std::fs::write(root.join("datum-project.json"), "{}").unwrap();
    let mut s = Session::default();
    run(&mut s, "save", json!({"path": root.join("part/nest.json")}));
    let put = |s: &mut Session, level: &str, element: Value| run(s, "put_library", json!({"level": level, "element": element}));
    put(&mut s, "material", json!({"name": "Сталь 08пс", "density": 7850}));
    put(&mut s, "material", json!({"name": "Алюминий", "density": 2700}));
    put(&mut s, "rule", json!({"name": "Лист 2 мм", "kind": "sheet", "material": "Сталь 08пс", "thickness": 2, "radius": "t", "k_factor": 0.44}));
    put(&mut s, "rule", json!({"name": "Лист 3 мм", "kind": "sheet", "material": "Сталь 08пс", "thickness": 3, "radius": "t", "k_factor": 0.44}));
    put(&mut s, "rule", json!({"name": "Алюминий 2 мм", "kind": "sheet", "material": "Алюминий", "thickness": 2, "radius": "t", "k_factor": 0.44}));
    put(&mut s, "rule", json!({"name": "Деталь", "kind": "part", "material": "Сталь 08пс"}));
    s
}

fn rectangle(name: &str, w: f64, h: f64) -> Value {
    json!({"name": name, "op": "sketch", "sketch": {
        "points": {"a": [0, 0], "b": [w, 0], "c": [w, h], "d": [0, h]},
        "lines": {"ab": {"from": "a", "to": "b"}, "bc": {"from": "b", "to": "c"}, "cd": {"from": "c", "to": "d"}, "da": {"from": "d", "to": "a"}}}})
}

fn path_l(name: &str) -> Value {
    json!({"name": name, "op": "sketch", "sketch": {
        "points": {"p": [0, 0], "q": [20, 0], "r": [20, 15]},
        "lines": {"base": {"from": "p", "to": "q"}, "wall": {"from": "q", "to": "r"}}}})
}

#[test]
fn sheets_of_a_model_are_collected_and_grouped() {
    let mut s = project("nest_parts_model");
    // An ordinary body, skipped by nesting.
    run(&mut s, "add", rectangle("regular_sketch", 80.0, 40.0));
    run(&mut s, "extrude", json!({"name": "regular", "sketch": "regular_sketch", "mode": "new", "z1": 10}));
    run(&mut s, "set_part", json!({"body": "regular", "rule": "Деталь"}));
    // A flat plate in Сталь 08пс 2 мм.
    run(&mut s, "add", rectangle("strip_sketch", 120.0, 40.0));
    run(&mut s, "plate", json!({"name": "strip", "sketch": "strip_sketch", "rule": "Лист 2 мм"}));
    // A bent L in the same material and thickness.
    run(&mut s, "add", path_l("path"));
    run(&mut s, "sheet", json!({"name": "bent", "sketch": "path", "rule": "Лист 2 мм", "side": "left", "z1": 10, "start": "p"}));
    // A plate with a round hole in Алюминий 2 мм.
    run(&mut s, "add", rectangle("flat_sketch", 100.0, 50.0));
    run(&mut s, "plate", json!({"name": "flat0", "sketch": "flat_sketch", "rule": "Алюминий 2 мм"}));
    let top = run(&mut s, "query_faces", json!({"name": "flat0", "normal": [0, 0, 1]}))["faces"][0]["id"].as_str().unwrap().to_string();
    run(
        &mut s,
        "add",
        json!({"name": "flat_hole", "op": "sketch", "inputs": ["flat0"], "face": top,
            "sketch": {"points": {"h": [30, 25]}, "circles": {"c": {"center": "h", "diameter": 10}}}}),
    );
    run(&mut s, "extrude", json!({"name": "flat", "sketch": "flat_hole", "mode": "cut"}));
    // A thicker plate in Сталь 08пс 3 мм.
    run(&mut s, "add", rectangle("thick_sketch", 60.0, 60.0));
    run(&mut s, "plate", json!({"name": "thick", "sketch": "thick_sketch", "rule": "Лист 3 мм"}));

    let parts = s.nest_parts().unwrap();
    let ids: Vec<&str> = parts.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["strip", "bent", "flat", "thick"], "bodies in model order, ordinary skipped");
    let rows: Vec<(&str, &str, f64)> = parts.iter().map(|p| (p.id.as_str(), p.material.as_str(), p.thickness)).collect();
    assert_eq!(rows, [("strip", "Сталь 08пс", 2.0), ("bent", "Сталь 08пс", 2.0), ("flat", "Алюминий", 2.0), ("thick", "Сталь 08пс", 3.0),]);
    for p in &parts {
        assert!(!p.outer.is_empty(), "{}: outer", p.id);
    }
    let strip = &parts[0];
    let bent = &parts[1];
    let flat = &parts[2];
    let thick = &parts[3];
    assert!(strip.inner.is_empty(), "{}", strip.inner.len());
    assert!(!bent.bends.is_empty(), "bent has bend guides");
    assert!(
        flat.inner.iter().any(|piece| matches!(piece, FlatPiece::Circle { radius, .. } if (*radius - 5.0).abs() < 1e-12)),
        "flat's hole: {:?}",
        flat.inner
    );
    assert!(thick.inner.is_empty());

    // The blank model serialises to JSON and back.
    let text = serde_json::to_string(bent).unwrap();
    assert_eq!(serde_json::from_str::<PartBlank>(&text).unwrap(), *bent);

    let groups = group_parts(&parts).unwrap();
    let shape: Vec<(String, f64, Vec<String>)> =
        groups.iter().map(|g| (g.material.clone(), g.thickness, g.parts.iter().map(|p| p.id.clone()).collect())).collect();
    assert_eq!(
        shape,
        vec![
            ("Алюминий".into(), 2.0, vec!["flat".into()]),
            ("Сталь 08пс".into(), 2.0, vec!["bent".into(), "strip".into()]),
            ("Сталь 08пс".into(), 3.0, vec!["thick".into()]),
        ]
    );
}

#[test]
fn a_sheet_without_a_rule_is_an_error() {
    let mut s = project("nest_parts_no_rule");
    run(&mut s, "add", path_l("path"));
    run(
        &mut s,
        "add",
        json!({"name": "solo", "op": "sheet", "inputs": ["path"], "side": "left", "z0": 0, "z1": 10, "start": "p", "thickness": 2, "radius": 2}),
    );
    let e = s.nest_parts().unwrap_err();
    assert!(e.contains("`solo`") && e.contains("no sheet rule"), "{e}");
}

#[test]
fn a_rule_of_another_kind_is_an_error() {
    let mut s = project("nest_parts_wrong_rule");
    run(&mut s, "add", rectangle("solo_sketch", 60.0, 40.0));
    run(&mut s, "plate", json!({"name": "solo", "sketch": "solo_sketch", "rule": "Лист 2 мм"}));
    // Replace the rule in the library with an ordinary part rule of the same name.
    run(&mut s, "put_library", json!({"level": "rule", "element": {"name": "Лист 2 мм", "kind": "part", "material": "Сталь 08пс"}}));
    let e = s.nest_parts().unwrap_err();
    assert!(e.contains("`solo`") && e.contains("not a sheet rule"), "{e}");
}

fn nest_profile() -> Value {
    json!({
        "sheet": {"width": 600, "height": 400, "margin": 5},
        "gap": 5,
        "kerf": 0.2,
        "rotation": {"mode": "quarter_turn"},
        "cassette": {"enabled": false},
        "fill": {"mode": "exact"}
    })
}

#[test]
fn nest_command_writes_dxf_and_report_for_each_group() {
    let mut s = project("nest_command_groups");
    run(&mut s, "add", rectangle("strip_sketch", 120.0, 40.0));
    run(&mut s, "plate", json!({"name": "strip", "sketch": "strip_sketch", "rule": "Лист 2 мм"}));
    run(&mut s, "add", path_l("bent_path"));
    run(&mut s, "sheet", json!({"name": "bent", "sketch": "bent_path", "rule": "Лист 2 мм", "side": "left", "z0": 0, "z1": 10, "start": "p"}));
    run(&mut s, "add", rectangle("flat_sketch", 100.0, 50.0));
    run(&mut s, "plate", json!({"name": "flat", "sketch": "flat_sketch", "rule": "Алюминий 2 мм"}));
    run(&mut s, "add", rectangle("thick_sketch", 60.0, 60.0));
    run(&mut s, "plate", json!({"name": "thick", "sketch": "thick_sketch", "rule": "Лист 3 мм"}));

    let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("nest_command_groups_out");
    let _ = std::fs::remove_dir_all(&root);
    let report_path = root.join("meta/report.json");
    let result = run(
        &mut s,
        "nest",
        json!({
            "profile": nest_profile(),
            "counts": {"strip": 2},
            "out": root,
            "report": report_path
        }),
    );
    let groups = result["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 3);
    let shape: Vec<(String, f64)> =
        groups.iter().map(|group| (group["material"].as_str().unwrap().to_string(), group["thickness"].as_f64().unwrap())).collect();
    assert_eq!(shape, [("Алюминий".to_string(), 2.0), ("Сталь 08пс".to_string(), 2.0), ("Сталь 08пс".to_string(), 3.0)]);
    let mut part_counts = std::collections::BTreeMap::new();
    for (index, group) in groups.iter().enumerate() {
        let report = &group["report"];
        let sheets = report["sheets"].as_u64().unwrap() as usize;
        assert!(sheets > 0);
        let sheet_reports = report["sheet_reports"].as_array().unwrap();
        assert_eq!(sheet_reports.len(), sheets);
        for sheet in sheet_reports {
            for part in sheet["parts"].as_array().unwrap() {
                *part_counts.entry(part["id"].as_str().unwrap().to_string()).or_insert(0usize) += part["count"].as_u64().unwrap() as usize;
            }
        }
        let dxf = group["dxf"].as_array().unwrap();
        assert_eq!(dxf.len(), sheets, "default mode is Separate: one DXF per sheet");
        for (sheet_index, path) in dxf.iter().enumerate() {
            let path = std::path::Path::new(path.as_str().unwrap());
            assert!(path.is_file(), "{}", path.display());
            assert_eq!(path, root.join(format!("group-{}/sheet-{}.dxf", index + 1, sheet_index + 1)));
            let text = std::fs::read_to_string(path).unwrap();
            assert!(text.contains("SHEET") && text.contains("TEXT"), "{}", path.display());
        }
    }
    assert_eq!(part_counts.get("strip"), Some(&2));
    assert_eq!(part_counts.get("bent"), Some(&1));
    assert_eq!(part_counts.get("flat"), Some(&1));
    assert_eq!(part_counts.get("thick"), Some(&1));
    let report_text = std::fs::read_to_string(&report_path).unwrap();
    assert!(report_text.ends_with('\n'));
    assert_eq!(serde_json::from_str::<Value>(&report_text).unwrap(), result);

    let single_root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("nest_command_groups_single");
    let _ = std::fs::remove_dir_all(&single_root);
    let mut single = nest_profile();
    single["dxf"] = json!({"multi_sheet": {"mode": "single", "step_x": 700, "step_y": 500, "columns": null}});
    let result = run(&mut s, "nest", json!({"profile": single, "out": single_root}));
    for (index, group) in result["groups"].as_array().unwrap().iter().enumerate() {
        let dxf = group["dxf"].as_array().unwrap();
        assert_eq!(dxf.len(), 1);
        let path = std::path::Path::new(dxf[0].as_str().unwrap());
        assert_eq!(path, single_root.join(format!("group-{}/layout.dxf", index + 1)));
        let text = std::fs::read_to_string(path).unwrap();
        assert!(text.contains("SHEET") && text.contains("TEXT"));
    }
}

#[test]
fn nest_command_reports_parameter_and_profile_errors() {
    let mut s = project("nest_command_errors");
    run(&mut s, "add", rectangle("strip_sketch", 120.0, 40.0));
    run(&mut s, "plate", json!({"name": "strip", "sketch": "strip_sketch", "rule": "Лист 2 мм"}));
    let profile = nest_profile();

    let err = s.execute("nest", &json!({"counts": {}})).unwrap_err();
    assert!(err.contains("profile") && err.contains("profile_path"), "{err}");
    let err = s.execute("nest", &json!({"profile": profile, "profile_path": "x.json"})).unwrap_err();
    assert!(err.contains("either") && err.contains("not both"), "{err}");
    let err = s.execute("nest", &json!({"profile": profile, "counts": {"nope": 1}})).unwrap_err();
    assert!(err.contains("unknown") && err.contains("nope"), "{err}");
    for bad in [json!(-1), json!(1.5), json!("1")] {
        let err = s.execute("nest", &json!({"profile": profile, "counts": {"strip": bad}})).unwrap_err();
        assert!(err.contains("counts") && err.contains("non-negative integer"), "{err}");
    }
    let err = s.execute("nest", &json!({"profile": profile, "out": 5})).unwrap_err();
    assert_eq!(err, "`out` must be a string");
    let mut invalid = nest_profile();
    invalid["sheet"]["width"] = json!(0);
    let err = s.execute("nest", &json!({"profile": invalid})).unwrap_err();
    assert!(err.contains("sheet.width"), "{err}");
    let mut fill = nest_profile();
    fill["fill"] = json!({"mode": "fill"});
    let err = s.execute("nest", &json!({"profile": fill, "counts": {"strip": -1}})).unwrap_err();
    assert!(err.contains("counts") && err.contains("non-negative integer"), "{err}");

    let mut empty = Session::default();
    let err = empty.execute("nest", &json!({"profile": nest_profile()})).unwrap_err();
    assert_eq!(err, "no sheet-metal bodies to nest");
}

#[test]
fn nest_reference_model_is_deterministic_on_threads() {
    let profile = json!({
        "sheet": {"width": 500, "height": 300, "margin": 10},
        "gap": 5,
        "kerf": 0.2,
        "bridges": {"width": 2, "spacing": 25, "corner_clearance": 3, "bend_clearance": 3},
        "rotation": {"mode": "quarter_turn"},
        "cassette": {"enabled": false},
        "fill": {"mode": "exact"},
        "dxf": {"multi_sheet": {"mode": "single", "step_x": 520, "step_y": 320, "columns": null}}
    });
    let counts = json!({"plate_a": 2, "plate_b": 3, "bent": 2});
    let model = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/nest_parts.json");
    let project_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = std::path::PathBuf::from("nest-reference-det-out");
    let report = std::path::PathBuf::from("nest-reference-det-report.json");
    let _ = std::fs::remove_dir_all(&out);
    let _ = std::fs::remove_file(&report);
    let run_thread = |threads: usize| -> (String, String) {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
        pool.install(|| {
            let mut s = Session::default();
            run(&mut s, "open", json!({"path": model, "project": project_root}));
            let result = run(&mut s, "nest", json!({"profile": profile, "counts": counts, "out": out, "report": report}));
            let groups = result["groups"].as_array().unwrap();
            assert_eq!(groups.len(), 1);
            assert!(groups[0]["report"]["sheets"].as_u64().unwrap() > 0);
            let mut paths: Vec<String> =
                groups.iter().flat_map(|group| group["dxf"].as_array().unwrap().iter().map(|path| path.as_str().unwrap().to_string())).collect();
            paths.sort();
            assert!(!paths.is_empty());
            let mut dxf_bytes = Vec::new();
            for path in &paths {
                dxf_bytes.extend(std::fs::read(path).unwrap());
            }
            let report_text = std::fs::read_to_string(&report).unwrap();
            assert_eq!(serde_json::from_str::<Value>(&report_text).unwrap(), result);
            let dxf_hash = blake3::hash(&dxf_bytes).to_hex().to_string();
            let report_hash = blake3::hash(report_text.as_bytes()).to_hex().to_string();
            (dxf_hash, report_hash)
        })
    };
    let one = run_thread(1);
    let four = run_thread(4);
    let sixteen = run_thread(16);
    assert_eq!(one, four);
    assert_eq!(one, sixteen);
    // Reference model `nest_parts.json` and the profile above; the DXF hash is the
    // concatenation of all written DXF files and the report hash is the report JSON file.
    assert_eq!(one.0, "217b77457865cc35996af4b89465cd0d202d2dbb9b7ba7ccf794bae0e9ea5909");
    assert_eq!(one.1, "4b723f9276d38d01e56bc9dfebd8fd67b9068e25299547277a5dc1974cf8c2c8");
    let _ = std::fs::remove_dir_all(&out);
    let _ = std::fs::remove_file(&report);
}

#[test]
fn nest_command_loads_named_and_active_profile_from_settings() {
    let mut s = project("nest_profile_from_settings");
    run(&mut s, "add", rectangle("strip_sketch", 120.0, 40.0));
    run(&mut s, "plate", json!({"name": "strip", "sketch": "strip_sketch", "rule": "Лист 2 мм"}));

    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("nest_profile_settings_dir");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let settings = dir.join("settings.json");
    std::fs::write(
        &settings,
        serde_json::to_string_pretty(&json!({
            "nesting": {
                "active": "Laser 500x300",
                "profiles": {
                    "Laser 500x300": {
                        "sheet": {"width": 500, "height": 300, "margin": 10},
                        "gap": 5,
                        "kerf": 0.2
                    },
                    "Small": {
                        "sheet": {"width": 200, "height": 100, "margin": 5},
                        "gap": 2,
                        "kerf": 0.0
                    }
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    // Active profile (empty `profile_name`).
    let active_res = run(&mut s, "nest", json!({"profile_name": "", "settings_path": settings, "counts": {"strip": 2}}));
    assert_eq!(active_res["groups"][0]["report"]["sheets"], 1);

    // Explicit profile by name.
    let named_res = run(&mut s, "nest", json!({"profile_name": "Small", "settings_path": settings, "counts": {"strip": 2}}));
    assert_eq!(named_res["groups"][0]["report"]["sheets"], 1);

    // Unknown profile name -> clear error.
    let err = s.execute("nest", &json!({"profile_name": "Missing", "settings_path": settings})).unwrap_err();
    assert!(err.contains("Missing"), "{err}");

    let _ = std::fs::remove_dir_all(&dir);
}
