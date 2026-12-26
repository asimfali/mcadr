//! Importing PDF vector paths into a sketch as real sketch geometry (`import_sketch_pdf`,
//! status/underlay-trace.md stage 3): one undoable edit of welded points, lines, arcs, circles
//! and cubic Beziers.
#![allow(clippy::unwrap_used, clippy::panic)] // helpers outside #[test] functions

use std::path::PathBuf;

use mcadr_model::Session;
use serde_json::{Value, json};

const PT_TO_MM: f64 = 25.4 / 72.0;

fn run(s: &mut Session, cmd: &str, p: Value) -> Value {
    s.execute(cmd, &p).unwrap_or_else(|e| panic!("{cmd}: {e}"))
}

fn empty_sketch(s: &mut Session) -> Value {
    run(s, "add", json!({"name": "s", "op": "sketch", "sketch": {"points": {}}}))
}

fn sketch_of(s: &mut Session, name: &str) -> Value {
    s.execute("inspect", &json!({})).unwrap()["features"].as_array().unwrap().iter().find(|f| f["name"] == name).unwrap()["sketch"].clone()
}

fn write_pdf(tag: &str, pages: &[(f64, f64, &str, Option<&str>)]) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("datum-import-pdf-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("drawing.pdf");

    // 1: Catalog, 2: Pages; then per page: page_obj, content_obj, [img_obj].
    let mut objs: Vec<String> = Vec::new();
    objs.push("<< /Type /Catalog /Pages 2 0 R >>".to_string());
    let mut kids = Vec::new();
    let mut page_bodies = Vec::new();
    let mut next_id = 3usize;
    for &(w, h, content, img_xobj) in pages {
        let page_id = next_id;
        let content_id = next_id + 1;
        next_id += 2;
        kids.push(format!("{page_id} 0 R"));
        let resources = if let Some(_img) = img_xobj {
            let img_id = next_id;
            next_id += 1;
            format!("<< /XObject << /Im0 {img_id} 0 R >> >>")
        } else {
            "<< >>".to_string()
        };
        page_bodies.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}] /Resources {resources} /Contents {content_id} 0 R >>"));
        page_bodies.push(format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()));
        if let Some(img) = img_xobj {
            page_bodies.push(img.to_string());
        }
    }
    objs.push(format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), pages.len()));
    objs.extend(page_bodies);

    let mut out = Vec::new();
    out.extend_from_slice(b"%PDF-1.4\n");
    let mut offsets = vec![0usize];
    for (i, body) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
    }
    let xref_pos = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", objs.len() + 1).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for off in offsets.iter().skip(1) {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n", objs.len() + 1).as_bytes());
    std::fs::write(&path, out).unwrap();
    (dir, path)
}

fn circle_pdf_pt(cx: f64, cy: f64, r: f64) -> String {
    let k = 4.0 * (libm::sqrt(2.0) - 1.0) / 3.0 * r;
    format!(
        "{:.4} {:.4} m\n\
         {:.4} {:.4} {:.4} {:.4} {:.4} {:.4} c\n\
         {:.4} {:.4} {:.4} {:.4} {:.4} {:.4} c\n\
         {:.4} {:.4} {:.4} {:.4} {:.4} {:.4} c\n\
         {:.4} {:.4} {:.4} {:.4} {:.4} {:.4} c\nh\nS",
        cx + r,
        cy,
        cx + r,
        cy + k,
        cx + k,
        cy + r,
        cx,
        cy + r,
        cx - k,
        cy + r,
        cx - r,
        cy + k,
        cx - r,
        cy,
        cx - r,
        cy - k,
        cx - k,
        cy - r,
        cx,
        cy - r,
        cx + k,
        cy - r,
        cx + r,
        cy - k,
        cx + r,
        cy,
    )
}

#[test]
fn imports_rectangle_and_hole_into_extrudable_profile() {
    let mm = |v: f64| v / PT_TO_MM;
    // 100 x 50 mm plate with R=10 mm hole centered at (50, 25) mm.
    let content = format!(
        "{:.4} w 0 0 0 RG\n\
         {:.4} {:.4} {:.4} {:.4} re S\n\
         {}\n",
        0.5 / PT_TO_MM,
        mm(0.0),
        mm(0.0),
        mm(100.0),
        mm(50.0),
        circle_pdf_pt(mm(50.0), mm(25.0), mm(10.0)),
    );
    let (dir, path) = write_pdf("plate", &[(mm(100.0), mm(50.0), &content, None)]);
    let mut s = Session::default();
    empty_sketch(&mut s);

    let r = run(&mut s, "import_sketch_pdf", json!({"name": "s", "path": path.display().to_string()}));
    assert_eq!(r["failed"], json!([]));
    assert_eq!(
        (
            r["points"].as_u64(),
            r["lines"].as_u64(),
            r["arcs"].as_u64(),
            r["circles"].as_u64(),
            r["beziers"].as_u64(),
            r["page"].as_u64(),
            r["page_count"].as_u64()
        ),
        (Some(5), Some(4), Some(0), Some(1), Some(0), Some(1), Some(1)),
        "{r}"
    );
    let sk = sketch_of(&mut s, "s");
    assert!(sk["points"].as_object().unwrap().keys().all(|k| k.starts_with("pdf_p")));
    assert!(sk["lines"].as_object().unwrap().keys().all(|k| k.starts_with("pdf_l")));
    assert!(sk["circles"].as_object().unwrap().keys().all(|k| k.starts_with("pdf_c")));

    run(&mut s, "extrude", json!({"name": "body", "sketch": "s", "mode": "new", "z0": 0, "z1": 10}));
    let volume = run(&mut s, "mass_properties", json!({"name": "body"}))["volume"].as_f64().unwrap();
    let expected = (100.0 * 50.0 - std::f64::consts::PI * 100.0) * 10.0;
    assert!((volume - expected).abs() < 2.0, "volume={volume}, expected={expected}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn undo_redo_and_determinism_across_sessions() {
    let content = "1 w\n10 10 m 60 10 l 60 40 l 10 40 l h S\n10 10 m 20 80 80 -30 120 20 c S\n";
    let (dir, path) = write_pdf("undo", &[(200.0, 200.0, content, None)]);
    let mut s = Session::default();
    empty_sketch(&mut s);
    let before = s.graph().clone();
    let r = run(&mut s, "import_sketch_pdf", json!({"name": "s", "path": path.display().to_string()}));
    assert_eq!(r["lines"].as_u64(), Some(4));
    assert_eq!(r["beziers"].as_u64(), Some(1));
    let imported = s.graph().clone();
    assert_ne!(imported, before);

    run(&mut s, "undo", json!({}));
    assert_eq!(s.graph(), &before, "one undo removes entire PDF import");
    run(&mut s, "redo", json!({}));
    assert_eq!(s.graph(), &imported, "redo restores exact same graph");

    let mut other = Session::default();
    empty_sketch(&mut other);
    run(&mut other, "import_sketch_pdf", json!({"name": "s", "path": path.display().to_string()}));
    assert_eq!(other.graph(), &imported, "deterministic names and coordinates across sessions");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn groups_by_style_and_respects_multipage_underlay_and_crop() {
    let page1 = "1 w\n10 10 m 90 10 l S\n";
    // Page 2: left thick red line, right thin blue line.
    let lw_thick = 0.5 / PT_TO_MM;
    let lw_thin = 0.25 / PT_TO_MM;
    let page2 = format!("{lw_thick:.4} w 1 0 0 RG\n20 50 m 60 50 l S\n{lw_thin:.4} w 0 0 1 RG\n140 50 m 180 50 l S\n");
    let (dir, path) = write_pdf("styles", &[(200.0, 100.0, page1, None), (200.0, 100.0, &page2, None)]);

    // group_by_style on page 2 creates two distinct style layers with RGB colors.
    let mut s = Session::default();
    empty_sketch(&mut s);
    let r = run(&mut s, "import_sketch_pdf", json!({"name": "s", "path": path.display().to_string(), "page": 2, "group_by_style": true}));
    assert_eq!((r["lines"].as_u64(), r["page"].as_u64(), r["page_count"].as_u64()), (Some(2), Some(2), Some(2)), "{r}");
    assert_eq!(r["layers"], json!(["pdf_0.25mm_#0000ff", "pdf_0.50mm_#ff0000"]));
    let sk = sketch_of(&mut s, "s");
    assert_eq!(sk["layers"]["pdf_0.50mm_#ff0000"]["color"], json!([255, 0, 0]));
    assert_eq!(sk["layers"]["pdf_0.25mm_#0000ff"]["color"], json!([0, 0, 255]));

    // use_underlay uses underlay page (2), transform, and crop (left half only).
    let mut su = Session::default();
    empty_sketch(&mut su);
    run(
        &mut su,
        "edit_metadata",
        json!({
            "name": "s",
            "target": "feature",
            "set": {
                "underlay": {
                    "file": "drawing.pdf",
                    "width_px": 400,
                    "height_px": 200,
                    "scale": 0.5,
                    "center": [10.0, 20.0],
                    "rotation_deg": 0.0,
                    "page": 2,
                    "crop": [0, 0, 200, 200]
                }
            }
        }),
    );
    let ru = run(&mut su, "import_sketch_pdf", json!({"name": "s", "path": path.display().to_string(), "use_underlay": true, "layer": "from_pdf"}));
    assert_eq!((ru["lines"].as_u64(), ru["skipped"].as_u64(), ru["page"].as_u64()), (Some(1), Some(1), Some(2)), "{ru}");
    let sku = sketch_of(&mut su, "s");
    assert!(sku["layers"].get("from_pdf").is_some());
    // (20, 50) pt -> px (40, 100) -> local (-80, 0) -> world (-70, 20)
    let p1 = sku["points"]["pdf_p1"].as_array().unwrap();
    assert!((p1[0].as_f64().unwrap() - -70.0).abs() < 1e-6 && (p1[1].as_f64().unwrap() - 20.0).abs() < 1e-6, "{p1:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn refuses_raster_only_and_invalid_inputs() {
    let img =
        "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 1 >>\nstream\n\x00\nendstream";
    let (dir, raster_path) = write_pdf("raster", &[(100.0, 100.0, "q 100 0 0 100 0 0 cm /Im0 Do Q", Some(img))]);
    let mut s = Session::default();
    empty_sketch(&mut s);

    let e = s.execute("import_sketch_pdf", &json!({"name": "s", "path": raster_path.display().to_string()})).unwrap_err();
    assert!(e.contains("raster"), "{e}");

    let e = s.execute("import_sketch_pdf", &json!({"name": "s", "path": raster_path.display().to_string(), "crop": [0, 0, 10, 10]})).unwrap_err();
    assert!(e.contains("use_underlay"), "{e}");

    run(&mut s, "add", json!({"name": "body", "op": "prism", "polygon": [[0, 0], [10, 0], [0, 10]], "z0": 0, "z1": 1}));
    let e = s.execute("import_sketch_pdf", &json!({"name": "body", "path": raster_path.display().to_string()})).unwrap_err();
    assert!(e.contains("not a sketch"), "{e}");

    assert_eq!(sketch_of(&mut s, "s")["points"], json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn command_registry_lists_import_sketch_pdf() {
    let list = Session::commands();
    let command = list["commands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "import_sketch_pdf")
        .unwrap_or_else(|| panic!("no import_sketch_pdf: {list}"));
    assert!(command["description"].as_str().unwrap().contains("PDF"));
    assert_eq!(command["params"]["required"], json!(["name", "path"]));
    assert_eq!(command["params"]["properties"]["use_underlay"]["type"], json!("boolean"));
    assert_eq!(command["params"]["properties"]["group_by_style"]["type"], json!("boolean"));
}
