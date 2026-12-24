//! Importing DXF geometry into a sketch as real sketch geometry (status/sketch-usability.md,
//! stage 3): `import_sketch_dxf` builds one undoable edit of welded points and curves.
#![allow(clippy::unwrap_used, clippy::panic)] // helpers outside #[test] functions

use std::path::{Path, PathBuf};

use mcadr_model::Session;
use serde_json::{Value, json};

fn run(s: &mut Session, cmd: &str, p: Value) -> Value {
    s.execute(cmd, &p).unwrap_or_else(|e| panic!("{cmd}: {e}"))
}

fn dxf(body: &str) -> String {
    format!("  0\nSECTION\n  2\nENTITIES\n{body}  0\nENDSEC\n  0\nEOF\n")
}

fn text(name: &str, body: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("datum-import-dxf-{}-{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("part.dxf");
    std::fs::write(&path, body).unwrap();
    (dir, path)
}

fn write(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, body).unwrap();
    path
}

fn square_dxf(extra: &str) -> String {
    dxf(&format!(
        "\
  0\nLINE\n  8\n0\n 10\n0\n 20\n0\n 11\n100\n 21\n0\n\
  0\nLINE\n  8\n0\n 10\n100\n 20\n0\n 11\n100\n 21\n50\n\
  0\nLINE\n  8\n0\n 10\n100\n 20\n50\n 11\n0\n 21\n50\n\
  0\nLINE\n  8\n0\n 10\n0\n 20\n50\n 11\n0\n 21\n0\n{extra}"
    ))
}

fn empty_sketch(s: &mut Session) -> Value {
    run(s, "add", json!({"name": "s", "op": "sketch", "sketch": {"points": {}}}))
}

fn sketch_of(s: &mut Session, name: &str) -> Value {
    s.execute("inspect", &json!({})).unwrap()["features"].as_array().unwrap().iter().find(|f| f["name"] == name).unwrap()["sketch"].clone()
}

#[test]
fn imports_rectangle_as_closed_profile() {
    let (dir, path) = text("rect", &square_dxf(""));
    let mut s = Session::default();
    empty_sketch(&mut s);
    let r = run(&mut s, "import_sketch_dxf", json!({"name": "s", "path": path.display().to_string()}));
    assert_eq!(
        (r["points"].as_u64(), r["lines"].as_u64(), r["arcs"].as_u64(), r["circles"].as_u64(), r["skipped"].as_u64()),
        (Some(4), Some(4), Some(0), Some(0), Some(0)),
        "{r}"
    );
    assert_eq!(r["failed"], json!([]));

    let sk = sketch_of(&mut s, "s");
    let points = sk["points"].as_object().unwrap();
    assert_eq!(points.len(), 4, "four welded corners: {points:?}");
    assert!(points.keys().all(|n| n.starts_with("dxf_p")), "{points:?}");
    let lines = sk["lines"].as_object().unwrap();
    assert_eq!(lines.len(), 4);
    assert!(lines.keys().all(|n| n.starts_with("dxf_l")), "{lines:?}");

    run(&mut s, "extrude", json!({"name": "body", "sketch": "s", "mode": "new", "z0": 0, "z1": 10}));
    let volume = run(&mut s, "mass_properties", json!({"name": "body"}))["volume"].as_f64().unwrap();
    assert!((volume - 50_000.0).abs() < 1e-6, "{volume}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn welds_endpoints_within_the_importer_tolerance() {
    let body = dxf("\
  0\nLINE\n  8\n0\n 10\n0\n 20\n0\n 11\n10\n 21\n0\n\
  0\nLINE\n  8\n0\n 10\n10.0005\n 20\n-0.0004\n 11\n10\n 21\n10\n\
  0\nLINE\n  8\n0\n 10\n0\n 20\n0\n 11\n0.0004\n 21\n0\n");
    let (dir, path) = text("weld", &body);
    let mut s = Session::default();
    empty_sketch(&mut s);
    let r = run(&mut s, "import_sketch_dxf", json!({"name": "s", "path": path.display().to_string()}));
    assert_eq!((r["points"].as_u64(), r["lines"].as_u64(), r["skipped"].as_u64()), (Some(3), Some(2), Some(1)), "{r}");
    let sk = sketch_of(&mut s, "s");
    assert_eq!(sk["points"].as_object().unwrap().len(), 3);
    assert_eq!(sk["lines"].as_object().unwrap().len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn imports_circle_and_arc() {
    let body = dxf("\
  0\nCIRCLE\n  8\n0\n 10\n20\n 20\n20\n 40\n10\n\
  0\nARC\n  8\n0\n 10\n60\n 20\n20\n 40\n10\n 50\n0\n 51\n90\n");
    let (dir, path) = text("arcs", &body);
    let mut s = Session::default();
    empty_sketch(&mut s);
    let r = run(&mut s, "import_sketch_dxf", json!({"name": "s", "path": path.display().to_string()}));
    assert_eq!((r["points"].as_u64(), r["lines"].as_u64(), r["arcs"].as_u64(), r["circles"].as_u64()), (Some(4), Some(0), Some(1), Some(1)), "{r}");
    let sk = sketch_of(&mut s, "s");
    let circles = sk["circles"].as_object().unwrap();
    assert_eq!(circles.len(), 1);
    let circle = circles.values().next().unwrap();
    assert_eq!(circle["diameter"].as_f64(), Some(20.0));
    let arcs = sk["arcs"].as_object().unwrap();
    assert_eq!(arcs.len(), 1);
    let arc = arcs.values().next().unwrap();
    let points = sk["points"].as_object().unwrap();
    let center = &points[arc["center"].as_str().unwrap()];
    assert_eq!((center[0].as_f64(), center[1].as_f64()), (Some(60.0), Some(20.0)), "{arc}");

    // The open arc leaves no profile; the circle does.
    run(&mut s, "extrude", json!({"name": "body", "sketch": "s", "mode": "new", "z0": 0, "z1": 5}));
    let volume = run(&mut s, "mass_properties", json!({"name": "body"}))["volume"].as_f64().unwrap();
    assert!((volume - 500.0 * std::f64::consts::PI).abs() < 1e-6, "{volume}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn imports_bulged_lwpolyline_as_closed_profile() {
    let body = dxf("\
  0\nLWPOLYLINE\n  8\n0\n 70\n1\n\
 10\n0.0\n 20\n0.0\n 42\n0.0\n\
 10\n40.0\n 20\n0.0\n 42\n1.0\n\
 10\n40.0\n 20\n20.0\n 42\n0.0\n\
 10\n0.0\n 20\n20.0\n 42\n1.0\n");
    let (dir, path) = text("slot", &body);
    let mut s = Session::default();
    empty_sketch(&mut s);
    let r = run(&mut s, "import_sketch_dxf", json!({"name": "s", "path": path.display().to_string()}));
    // Four corners plus the two arc centres.
    assert_eq!((r["points"].as_u64(), r["lines"].as_u64(), r["arcs"].as_u64(), r["circles"].as_u64()), (Some(6), Some(2), Some(2), Some(0)), "{r}");
    run(&mut s, "extrude", json!({"name": "body", "sketch": "s", "mode": "new", "z0": 0, "z1": 1}));
    let volume = run(&mut s, "mass_properties", json!({"name": "body"}))["volume"].as_f64().unwrap();
    let expected = 40.0 * 20.0 + 100.0 * std::f64::consts::PI;
    assert!((volume - expected).abs() < 1e-6, "{volume} != {expected}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn names_avoid_existing_sketch_elements() {
    let (dir, path) = text(
        "names",
        &dxf("\
  0\nLINE\n  8\n0\n 10\n20\n 20\n0\n 11\n30\n 21\n0\n\
  0\nARC\n  8\n0\n 10\n50\n 20\n0\n 40\n5\n 50\n0\n 51\n90\n\
  0\nCIRCLE\n  8\n0\n 10\n70\n 20\n0\n 40\n4\n"),
    );
    let mut s = Session::default();
    run(
        &mut s,
        "add",
        json!({"name": "s", "op": "sketch", "sketch": {
            "points": {"dxf_p1": [0, 0], "a": [5, 0], "b": [0, 5]},
            "lines": {"dxf_l1": {"from": "dxf_p1", "to": "a"}},
            "arcs": {"dxf_a1": {"center": "dxf_p1", "from": "a", "to": "b"}},
            "circles": {"dxf_c1": {"center": "dxf_p1", "diameter": 2}},
            "groups": {"dxf_p2": ["a"]},
            "measures": {"dxf_l2": {"type": "length", "line": "dxf_l1"}}
        }}),
    );
    let r = run(&mut s, "import_sketch_dxf", json!({"name": "s", "path": path.display().to_string()}));
    assert_eq!(r["failed"], json!([]));
    let sk = sketch_of(&mut s, "s");
    let points = sk["points"].as_object().unwrap();
    let lines = sk["lines"].as_object().unwrap();
    let arcs = sk["arcs"].as_object().unwrap();
    let circles = sk["circles"].as_object().unwrap();
    assert_eq!(sk["groups"]["dxf_p2"], json!(["a"]), "existing group kept");
    assert_eq!(sk["measures"]["dxf_l2"], json!({"type": "length", "line": "dxf_l1"}), "existing measure kept");
    assert_eq!(lines["dxf_l1"], json!({"from": "dxf_p1", "to": "a"}), "existing line kept");
    assert!(arcs.contains_key("dxf_a1") && circles.contains_key("dxf_c1"), "existing curves kept");
    // Taken names are skipped: points past dxf_p1/dxf_p2, lines past dxf_l1/dxf_l2.
    assert!(points.contains_key("dxf_p3") && !points.contains_key("dxf_p2"), "{points:?}");
    assert!(lines.contains_key("dxf_l3") && !lines.contains_key("dxf_l2"), "{lines:?}");
    assert!(arcs.contains_key("dxf_a2") && circles.contains_key("dxf_c2"), "new curves skip taken names");
    assert_eq!(points["dxf_p1"], json!([0.0, 0.0]), "existing point kept");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn import_is_one_undo_step_and_deterministic() {
    let body = square_dxf("");
    let (dir, path) = text("undo", &body);
    let mut s = Session::default();
    empty_sketch(&mut s);
    let before = s.graph().clone();
    run(&mut s, "import_sketch_dxf", json!({"name": "s", "path": path.display().to_string()}));
    let imported = s.graph().clone();
    assert_ne!(imported, before);
    run(&mut s, "undo", json!({}));
    assert_eq!(s.graph(), &before, "one undo takes the whole import back");
    run(&mut s, "redo", json!({}));
    assert_eq!(s.graph(), &imported, "redo brings the same names and geometry back");

    let mut other = Session::default();
    empty_sketch(&mut other);
    run(&mut other, "import_sketch_dxf", json!({"name": "s", "path": path.display().to_string()}));
    assert_eq!(other.graph(), &imported, "same file gives the same sketch names and order");

    // Ignored entities do not change the model at all: the geometry is what counts.
    let dirty = write(
        &dir,
        "dirty.dxf",
        &square_dxf(
            "  0\nTEXT\n  8\n0\n 10\n1\n 20\n1\n 40\n2\n  1\nnote\n  0\nLINE\n  8\nDEFPOINTS\n 10\n0\n 20\n0\n 11\n1\n 21\n1\n  0\nPOINT\n  8\n0\n 10\n2\n 20\n2\n",
        ),
    );
    let mut with_junk = Session::default();
    empty_sketch(&mut with_junk);
    run(&mut with_junk, "import_sketch_dxf", json!({"name": "s", "path": dirty.display().to_string()}));
    assert_eq!(with_junk.graph(), &imported, "ignored entities leave the model unchanged");

    // The extruded body's geometry hash is the same for both files.
    let mut a = Session::default();
    empty_sketch(&mut a);
    run(&mut a, "import_sketch_dxf", json!({"name": "s", "path": path.display().to_string()}));
    run(&mut a, "extrude", json!({"name": "body", "sketch": "s", "mode": "new", "z0": 0, "z1": 3}));
    let mut b = Session::default();
    empty_sketch(&mut b);
    run(&mut b, "import_sketch_dxf", json!({"name": "s", "path": dirty.display().to_string()}));
    run(&mut b, "extrude", json!({"name": "body", "sketch": "s", "mode": "new", "z0": 0, "z1": 3}));
    assert_eq!(a.value("body").unwrap().body().unwrap().hash(), b.value("body").unwrap().body().unwrap().hash());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn refuses_empty_unsupported_and_non_sketch() {
    let (dir, empty) = text("bad", "");
    let mut s = Session::default();
    empty_sketch(&mut s);
    let e = s.execute("import_sketch_dxf", &json!({"name": "s", "path": empty.display().to_string()})).unwrap_err();
    assert!(e.contains("no supported DXF geometry"), "{e}");

    let only_text = write(&dir, "text.dxf", &dxf("  0\nTEXT\n  8\n0\n  1\nhello\n  0\nPOINT\n  8\n0\n 10\n1\n 20\n2\n"));
    let e = s.execute("import_sketch_dxf", &json!({"name": "s", "path": only_text.display().to_string()})).unwrap_err();
    assert!(e.contains("no supported DXF geometry"), "{e}");

    let broken = write(&dir, "broken.dxf", "  0\n");
    let e = s.execute("import_sketch_dxf", &json!({"name": "s", "path": broken.display().to_string()})).unwrap_err();
    assert!(e.contains("broken.dxf"), "{e}");

    let missing = dir.join("missing.dxf");
    let e = s.execute("import_sketch_dxf", &json!({"name": "s", "path": missing.display().to_string()})).unwrap_err();
    assert!(e.contains("failed to read"), "{e}");

    run(&mut s, "add", json!({"name": "body", "op": "prism", "polygon": [[0, 0], [10, 0], [0, 10]], "z0": 0, "z1": 1}));
    let good = write(&dir, "good.dxf", &square_dxf(""));
    let e = s.execute("import_sketch_dxf", &json!({"name": "body", "path": good.display().to_string()})).unwrap_err();
    assert!(e.contains("not a sketch"), "{e}");
    assert_eq!(sketch_of(&mut s, "s")["points"], json!({}), "a refused import changes nothing");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn command_registry_lists_import_sketch_dxf() {
    let list = Session::commands();
    let command = list["commands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "import_sketch_dxf")
        .unwrap_or_else(|| panic!("no import_sketch_dxf: {list}"));
    assert!(command["description"].as_str().unwrap().contains("DXF"));
    assert_eq!(command["params"]["required"], json!(["name", "path"]));
    assert_eq!(command["params"]["properties"]["name"]["type"], json!("string"));
    assert_eq!(command["params"]["properties"]["path"]["type"], json!("string"));
}
