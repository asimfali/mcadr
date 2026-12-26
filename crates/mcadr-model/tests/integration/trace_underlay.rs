//! Tracing raster underlays into a sketch as real sketch geometry (`trace_underlay`,
//! status/underlay-trace.md stage 4): per-layer `TraceSettings` from non-hashed metadata,
//! width/color filtering, ROI and single-contour modes, undo/redo, relative path resolution,
//! and cross-session determinism.
#![allow(clippy::unwrap_used, clippy::panic)] // test helpers outside #[test]

use std::path::PathBuf;

use mcadr_model::Session;
use serde_json::{Value, json};

const IMG_W: u32 = 400;
const IMG_H: u32 = 300;
const SCALE: f64 = 0.1;

fn run(s: &mut Session, cmd: &str, p: Value) -> Value {
    s.execute(cmd, &p).unwrap_or_else(|e| panic!("{cmd}: {e}"))
}

fn feature_of(s: &mut Session, name: &str) -> Value {
    run(s, "inspect", json!({}))["features"].as_array().unwrap().iter().find(|f| f["name"] == name).unwrap().clone()
}

fn sketch_of(s: &mut Session, name: &str) -> Value {
    feature_of(s, name)["sketch"].clone()
}

struct Canvas {
    w: u32,
    h: u32,
    rgba: Vec<u8>,
}

impl Canvas {
    fn white(w: u32, h: u32) -> Self {
        Self { w, h, rgba: vec![255u8; (w as usize) * (h as usize) * 4] }
    }

    fn set_px(&mut self, x: i32, y: i32, rgb: [u8; 3]) {
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 {
            return;
        }
        let off = ((y as usize) * (self.w as usize) + (x as usize)) * 4;
        self.rgba[off] = rgb[0];
        self.rgba[off + 1] = rgb[1];
        self.rgba[off + 2] = rgb[2];
        self.rgba[off + 3] = 255;
    }

    fn draw_disk(&mut self, cx: f64, cy: f64, r: f64, rgb: [u8; 3]) {
        let ir = libm::ceil(r) as i32;
        let x0 = libm::floor(cx) as i32 - ir;
        let x1 = libm::ceil(cx) as i32 + ir;
        let y0 = libm::floor(cy) as i32 - ir;
        let y1 = libm::ceil(cy) as i32 + ir;
        let r2 = r * r;
        for y in y0..=y1 {
            let dy = f64::from(y) + 0.5 - cy;
            for x in x0..=x1 {
                let dx = f64::from(x) + 0.5 - cx;
                if dx * dx + dy * dy <= r2 {
                    self.set_px(x, y, rgb);
                }
            }
        }
    }

    fn draw_line(&mut self, x0: f64, y0: f64, x1: f64, y1: f64, width_px: f64, rgb: [u8; 3]) {
        let len = libm::hypot(x1 - x0, y1 - y0);
        let steps = (len * 2.0).max(1.0) as usize;
        let r = 0.5 * width_px;
        for i in 0..=steps {
            let t = i as f64 / steps as f64;
            self.draw_disk(x0 + (x1 - x0) * t, y0 + (y1 - y0) * t, r, rgb);
        }
    }

    fn draw_circle(&mut self, cx: f64, cy: f64, radius: f64, width_px: f64, rgb: [u8; 3]) {
        let circum = 2.0 * std::f64::consts::PI * radius;
        let steps = (circum * 2.0).max(32.0) as usize;
        let r = 0.5 * width_px;
        for i in 0..=steps {
            let a = 2.0 * std::f64::consts::PI * i as f64 / steps as f64;
            let (s, c) = libm::sincos(a);
            self.draw_disk(cx + radius * c, cy + radius * s, r, rgb);
        }
    }

    fn draw_bezier(&mut self, p0: [f64; 2], p1: [f64; 2], p2: [f64; 2], p3: [f64; 2], width_px: f64, rgb: [u8; 3]) {
        let steps = 400usize;
        let r = 0.5 * width_px;
        for i in 0..=steps {
            let t = i as f64 / steps as f64;
            let u = 1.0 - t;
            let x = u * u * u * p0[0] + 3.0 * u * u * t * p1[0] + 3.0 * u * t * t * p2[0] + t * t * t * p3[0];
            let y = u * u * u * p0[1] + 3.0 * u * u * t * p1[1] + 3.0 * u * t * t * p2[1] + t * t * t * p3[1];
            self.draw_disk(x, y, r, rgb);
        }
    }

    fn encode_png(&self) -> Vec<u8> {
        let mut raw = Vec::with_capacity(((self.w as usize) * 4 + 1) * (self.h as usize));
        let stride = (self.w as usize) * 4;
        for y in 0..self.h as usize {
            raw.push(0); // filter type: None
            raw.extend_from_slice(&self.rgba[y * stride..(y + 1) * stride]);
        }
        let zlib = zlib_stored(&raw);
        let mut out = Vec::new();
        out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&self.w.to_be_bytes());
        ihdr.extend_from_slice(&self.h.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
        push_chunk(&mut out, b"IHDR", &ihdr);
        push_chunk(&mut out, b"IDAT", &zlib);
        push_chunk(&mut out, b"IEND", &[]);
        out
    }
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn adler32(bytes: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &x in bytes {
        a = (a + u32::from(x)) % 65_521;
        b = (b + a) % 65_521;
    }
    (b << 16) | a
}

fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01]; // CMF=8/32K, FLG no dict
    let chunks = data.chunks(65_535);
    let total = chunks.len();
    for (i, chunk) in chunks.enumerate() {
        let is_last = i + 1 == total;
        out.push(if is_last { 0x01 } else { 0x00 });
        let len = chunk.len() as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(chunk);
    }
    if data.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0xFF, 0xFF]);
    }
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

fn push_chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(tag);
    out.extend_from_slice(data);
    let mut crc_buf = Vec::with_capacity(4 + data.len());
    crc_buf.extend_from_slice(tag);
    crc_buf.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_buf).to_be_bytes());
}

/// Writes a synthetic PNG containing:
/// - two thick (7 px = 0.7 mm) black lines
/// - two thin (2 px = 0.2 mm) black lines
/// - one red cubic Bezier (3 px)
/// - one black circle (R = 40 px, 3 px stroke)
fn write_synthetic_png(tag: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("mcadr-trace-underlay-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("drawing.png");

    let mut c = Canvas::white(IMG_W, IMG_H);
    let black = [0, 0, 0];
    let red = [220, 20, 20];

    // Thick (7 px) black lines, well separated.
    c.draw_line(25.0, 45.0, 175.0, 45.0, 7.0, black);
    c.draw_line(25.0, 95.0, 175.0, 95.0, 7.0, black);

    // Thin (2 px) black lines, well separated.
    c.draw_line(25.0, 180.0, 175.0, 180.0, 2.0, black);
    c.draw_line(25.0, 220.0, 175.0, 220.0, 2.0, black);

    // Red cubic Bezier (3 px).
    c.draw_bezier([220.0, 70.0], [260.0, 10.0], [320.0, 130.0], [370.0, 70.0], 3.0, red);

    // Black circle (3 px stroke, R = 40 px).
    c.draw_circle(295.0, 210.0, 40.0, 3.0, black);

    std::fs::write(&path, c.encode_png()).unwrap();
    (dir, path)
}

fn setup_sketch_with_underlay(s: &mut Session, file: &str) {
    run(s, "add", json!({"name": "s", "op": "sketch", "sketch": {"points": {}}}));
    run(
        s,
        "edit_metadata",
        json!({
            "name": "s",
            "target": "feature",
            "set": {
                "underlay": {
                    "file": file,
                    "width_px": IMG_W,
                    "height_px": IMG_H,
                    "scale": SCALE,
                    "center": [0.0, 0.0],
                    "rotation_deg": 0.0
                }
            }
        }),
    );
}

#[test]
fn traces_thick_thin_red_bezier_and_circle_into_layers() {
    let (dir, path) = write_synthetic_png("layers");
    let mut s = Session::default();
    setup_sketch_with_underlay(&mut s, &path.display().to_string());

    // Saving per-layer trace settings must not change the sketch hash.
    let hash_before = feature_of(&mut s, "s")["status"]["hash"].clone();
    let meta_r = run(
        &mut s,
        "edit_metadata",
        json!({
            "name": "s",
            "target": "feature",
            "set": {
                "layer.contour.trace": {
                    "width_px": 7.0,
                    "width_tol_pct": 25.0,
                    "luma_threshold": 200,
                    "fit_tol_mm": 0.2
                }
            }
        }),
    );
    assert_eq!(meta_r["computed"], json!(0));
    assert_eq!(feature_of(&mut s, "s")["status"]["hash"], hash_before);

    // 1. Thick lines into "contour" using saved metadata settings (no explicit width_px or path).
    let r_thick = run(&mut s, "trace_underlay", json!({"name": "s", "layer": "contour"}));
    assert_eq!(r_thick["failed"], json!([]));
    assert_eq!(r_thick["layer"], json!("contour"));
    assert_eq!(r_thick["lines"].as_u64(), Some(2), "contour should get only the 2 thick lines: {r_thick}");
    assert_eq!(r_thick["circles"].as_u64(), Some(0), "{r_thick}");
    assert_eq!(r_thick["beziers"].as_u64(), Some(0), "{r_thick}");
    assert!(r_thick["matched_pixels"].as_u64().unwrap() > 0);

    // 2. Thin lines into "thin" with explicit width override.
    let r_thin = run(&mut s, "trace_underlay", json!({"name": "s", "layer": "thin", "width_px": 2.0, "width_tol_pct": 30.0, "fit_tol_mm": 0.2}));
    assert_eq!(r_thin["layer"], json!("thin"));
    assert_eq!(r_thin["lines"].as_u64(), Some(2), "thin should get only the 2 thin lines: {r_thin}");
    assert_eq!(r_thin["circles"].as_u64(), Some(0), "{r_thin}");
    assert_eq!(r_thin["beziers"].as_u64(), Some(0), "{r_thin}");

    // 3. Red cubic Bezier via color filter.
    let r_red = run(
        &mut s,
        "trace_underlay",
        json!({"name": "s", "layer": "red", "width_px": 0.0, "color": [220, 20, 20], "color_tol": 50, "fit_tol_mm": 0.25}),
    );
    assert_eq!(r_red["layer"], json!("red"));
    assert!(r_red["beziers"].as_u64().unwrap() >= 1, "expected red bezier: {r_red}");
    assert_eq!(r_red["circles"].as_u64(), Some(0), "{r_red}");
    // Confirm color filter excluded all black lines (x < 0) and the black circle (y < 0).
    let sk_after_red = sketch_of(&mut s, "s");
    let pts = sk_after_red["points"].as_object().unwrap();
    for section in ["lines", "arcs", "beziers"] {
        if let Some(map) = sk_after_red[section].as_object() {
            for curve in map.values().filter(|c| c["layer"] == "red") {
                for key in ["from", "to", "c1", "c2"] {
                    if let Some(pn) = curve.get(key).and_then(Value::as_str) {
                        let p = pts[pn].as_array().unwrap();
                        let (x, y) = (p[0].as_f64().unwrap(), p[1].as_f64().unwrap());
                        assert!(x > 0.0 && y > 0.0, "red layer leaked black geometry ({section}.{key} at [{x}, {y}])");
                    }
                }
            }
        }
    }

    // 4. Black circle (width ~3 px, black color filter).
    let r_circle = run(
        &mut s,
        "trace_underlay",
        json!({"name": "s", "layer": "circle", "width_px": 3.0, "width_tol_pct": 35.0, "color": [0, 0, 0], "color_tol": 20, "fit_tol_mm": 0.25}),
    );
    assert_eq!(r_circle["layer"], json!("circle"));
    assert_eq!(r_circle["circles"].as_u64(), Some(1), "expected 1 black circle: {r_circle}");

    // 5. Verify saved color filter can be cleared explicitly with `color: null`.
    run(
        &mut s,
        "edit_metadata",
        json!({"name": "s", "target": "feature", "set": {"layer.cleared.trace": {"width_px": 0.0, "color": [0, 255, 0], "color_tol": 5}}}),
    );
    let r_cleared = run(&mut s, "trace_underlay", json!({"name": "s", "layer": "cleared", "color": null, "region": {"roi": [200, 10, 190, 130]}}));
    assert!(r_cleared["beziers"].as_u64().unwrap() >= 1, "clearing color filter should match red bezier: {r_cleared}");

    // Verify all layers, mixed primitives, and deterministic tr_* naming.
    let sk = sketch_of(&mut s, "s");
    assert!(sk["points"].as_object().unwrap().keys().all(|k| k.starts_with("tr_p")));
    assert!(sk["lines"].as_object().unwrap().keys().all(|k| k.starts_with("tr_l")));
    assert!(sk["circles"].as_object().unwrap().keys().all(|k| k.starts_with("tr_c")));
    assert!(sk["beziers"].as_object().unwrap().keys().all(|k| k.starts_with("tr_b")));
    let lines = sk["lines"].as_object().unwrap();
    assert_eq!(lines.values().filter(|l| l["layer"] == "contour").count(), 2);
    assert_eq!(lines.values().filter(|l| l["layer"] == "thin").count(), 2);
    assert!(sk["layers"].get("contour").is_some());
    assert!(sk["layers"].get("thin").is_some());
    assert!(sk["layers"].get("red").is_some());
    assert!(sk["layers"].get("circle").is_some());

    // Default layer "0" omits the "layer" key on created curves.
    let mut s0 = Session::default();
    setup_sketch_with_underlay(&mut s0, &path.display().to_string());
    let r0 = run(&mut s0, "trace_underlay", json!({"name": "s", "width_px": 7.0, "width_tol_pct": 25.0}));
    assert_eq!(r0["layer"], json!("0"));
    let sk0 = sketch_of(&mut s0, "s");
    assert!(sk0["lines"].as_object().unwrap().values().all(|l| l.get("layer").is_none()));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn roi_and_single_contour_modes() {
    let (dir, path) = write_synthetic_png("regions");
    let mut s = Session::default();
    setup_sketch_with_underlay(&mut s, &path.display().to_string());

    // ROI covering only the first thin line (y = 180).
    let r_roi = run(&mut s, "trace_underlay", json!({"name": "s", "layer": "roi", "width_px": 0.0, "region": {"roi": [10, 165, 180, 30]}}));
    assert_eq!((r_roi["lines"].as_u64(), r_roi["circles"].as_u64(), r_roi["beziers"].as_u64()), (Some(1), Some(0), Some(0)), "{r_roi}");

    // SingleContour targeting the second thin line (y = 220).
    let r_pt = run(&mut s, "trace_underlay", json!({"name": "s", "layer": "single", "width_px": 0.0, "region": {"point": [100.0, 220.0]}}));
    assert_eq!((r_pt["lines"].as_u64(), r_pt["circles"].as_u64(), r_pt["beziers"].as_u64()), (Some(1), Some(0), Some(0)), "{r_pt}");

    // Check world Y of the traced single contour: (150 - 220.5) * 0.1 = -7.05 mm.
    let sk = sketch_of(&mut s, "s");
    let single_line = sk["lines"].as_object().unwrap().values().find(|l| l["layer"] == "single").unwrap();
    let p_name = single_line["from"].as_str().unwrap();
    let py = sk["points"][p_name][1].as_f64().unwrap();
    assert!((py - -7.05).abs() < 0.2, "expected y near -7.05, got {py}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn undo_redo_relative_path_and_determinism() {
    let (dir, _abs_path) = write_synthetic_png("undo");
    let model_path = dir.join("part.mcadr");

    let mut s = Session::default();
    setup_sketch_with_underlay(&mut s, "drawing.png");
    run(&mut s, "save", json!({"path": model_path.display().to_string()}));
    let before = s.graph().clone();

    let r = run(&mut s, "trace_underlay", json!({"name": "s", "layer": "contour", "width_px": 7.0, "width_tol_pct": 25.0}));
    assert_eq!(r["lines"].as_u64(), Some(2), "{r}");
    let traced = s.graph().clone();
    assert_ne!(traced, before);

    run(&mut s, "undo", json!({}));
    assert_eq!(s.graph(), &before, "one undo removes entire trace");
    run(&mut s, "redo", json!({}));
    assert_eq!(s.graph(), &traced, "redo restores exact same graph");

    // Second session produces bit-identical graph.
    let mut other = Session::default();
    setup_sketch_with_underlay(&mut other, "drawing.png");
    run(&mut other, "save", json!({"path": model_path.display().to_string()}));
    run(&mut other, "trace_underlay", json!({"name": "s", "layer": "contour", "width_px": 7.0, "width_tol_pct": 25.0}));
    assert_eq!(other.graph(), &traced, "trace_underlay must be deterministic across sessions");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rejects_invalid_inputs() {
    let (dir, path) = write_synthetic_png("errors");
    let mut s = Session::default();

    // Non-sketch feature.
    run(&mut s, "add", json!({"name": "body", "op": "prism", "polygon": [[0, 0], [10, 0], [0, 10]], "z0": 0, "z1": 1}));
    let e = s.execute("trace_underlay", &json!({"name": "body"})).unwrap_err();
    assert!(e.contains("not a sketch"), "{e}");

    // Missing metadata.underlay.
    run(&mut s, "add", json!({"name": "empty", "op": "sketch", "sketch": {"points": {}}}));
    let e = s.execute("trace_underlay", &json!({"name": "empty"})).unwrap_err();
    assert!(e.contains("metadata.underlay"), "{e}");

    // Relative path without saved model file or explicit path.
    run(
        &mut s,
        "edit_metadata",
        json!({
            "name": "empty",
            "target": "feature",
            "set": {"underlay": {"file": "drawing.png", "width_px": IMG_W, "height_px": IMG_H, "scale": SCALE, "center": [0.0, 0.0]}}
        }),
    );
    let e = s.execute("trace_underlay", &json!({"name": "empty"})).unwrap_err();
    assert!(e.contains("saved model file"), "{e}");

    // Dimension mismatch.
    let mut s2 = Session::default();
    run(&mut s2, "add", json!({"name": "s", "op": "sketch", "sketch": {"points": {}}}));
    run(
        &mut s2,
        "edit_metadata",
        json!({
            "name": "s",
            "target": "feature",
            "set": {"underlay": {"file": path.display().to_string(), "width_px": 100, "height_px": 100, "scale": SCALE, "center": [0.0, 0.0]}}
        }),
    );
    let e = s2.execute("trace_underlay", &json!({"name": "s"})).unwrap_err();
    assert!(e.contains("dimensions"), "{e}");

    // No matching strokes (green color filter on image with only black & red).
    let mut s3 = Session::default();
    setup_sketch_with_underlay(&mut s3, &path.display().to_string());
    let e = s3.execute("trace_underlay", &json!({"name": "s", "color": [0, 255, 0], "color_tol": 5})).unwrap_err();
    assert!(e.contains("no matching strokes"), "{e}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn command_registry_lists_trace_underlay() {
    let list = Session::commands();
    let command =
        list["commands"].as_array().unwrap().iter().find(|c| c["name"] == "trace_underlay").unwrap_or_else(|| panic!("no trace_underlay: {list}"));
    assert!(command["description"].as_str().unwrap().contains("Trace"));
    assert_eq!(command["params"]["required"], json!(["name"]));
    let props = command["params"]["properties"].as_object().unwrap();
    for key in ["name", "path", "layer", "width_px", "width_tol_pct", "color", "color_tol", "luma_threshold", "fit_tol_mm", "region"] {
        assert!(props.contains_key(key), "missing schema property `{key}`");
    }
}
