//! ASCII DXF importer: parses individual `.dxf` files or folders of `.dxf` files into
//! [`PartBlank`] values for nesting.

use std::f64::consts::{PI, TAU};
use std::fs;
use std::path::{Path, PathBuf};

use mcadr_math::Vec2;
use mcadr_ops::{BendDirection, FlatPiece};

use crate::{BendGuide, PartBlank};

/// Endpoint matching tolerance (mm) for chaining DXF entities into closed contours and welding
/// endpoints of imported sketch geometry.
pub const CONNECT_TOL: f64 = 1e-3;

/// Fallback closure tolerance (mm) when a DXF contains a single almost-closed chain with at least
/// three pieces and no strictly closed loops.
const CLOSE_FALLBACK_TOL: f64 = 0.05;

/// Zero-length / zero-bulge threshold for skipping degenerate geometry.
const EPS: f64 = 1e-12;

/// Non-part layer names ignored during DXF import (matched uppercase).
const IGNORED_LAYERS: &[&str] = &["DEFPOINTS", "SHEET", "TEXT", "MARKER", "TITLE", "FRAME", "DIM", "DIMENSIONS", "ANNOTATION"];

/// Standard bend layer names recognized during DXF import (matched uppercase).
const BEND_LAYERS: &[&str] = &["BEND", "BEND_UP", "BEND_DOWN", "IV_BEND", "IV_BEND_DOWN", "ГИБ"];

/// Windows-1251 (CP1251) decoding table for bytes `0x80..=0xFF`.
const CP1251_HIGH: [char; 128] = [
    // 0x80..=0x8F
    '\u{0402}', '\u{0403}', '\u{201A}', '\u{0453}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}', '\u{20AC}', '\u{2030}', '\u{0409}', '\u{2039}',
    '\u{040A}', '\u{040C}', '\u{040B}', '\u{040F}', // 0x90..=0x9F
    '\u{0452}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}', '\u{FFFD}', '\u{2122}', '\u{0459}', '\u{203A}',
    '\u{045A}', '\u{045C}', '\u{045B}', '\u{045F}', // 0xA0..=0xAF
    '\u{00A0}', '\u{040E}', '\u{045E}', '\u{0408}', '\u{00A4}', '\u{0490}', '\u{00A6}', '\u{00A7}', '\u{0401}', '\u{00A9}', '\u{0404}', '\u{00AB}',
    '\u{00AC}', '\u{00AD}', '\u{00AE}', '\u{0407}', // 0xB0..=0xBF
    '\u{00B0}', '\u{00B1}', '\u{0406}', '\u{0456}', '\u{0491}', '\u{00B5}', '\u{00B6}', '\u{00B7}', '\u{0451}', '\u{2116}', '\u{0454}', '\u{00BB}',
    '\u{0458}', '\u{0405}', '\u{0455}', '\u{0457}', // 0xC0..=0xCF (А..П)
    '\u{0410}', '\u{0411}', '\u{0412}', '\u{0413}', '\u{0414}', '\u{0415}', '\u{0416}', '\u{0417}', '\u{0418}', '\u{0419}', '\u{041A}', '\u{041B}',
    '\u{041C}', '\u{041D}', '\u{041E}', '\u{041F}', // 0xD0..=0xDF (Р..Я)
    '\u{0420}', '\u{0421}', '\u{0422}', '\u{0423}', '\u{0424}', '\u{0425}', '\u{0426}', '\u{0427}', '\u{0428}', '\u{0429}', '\u{042A}', '\u{042B}',
    '\u{042C}', '\u{042D}', '\u{042E}', '\u{042F}', // 0xE0..=0xEF (а..п)
    '\u{0430}', '\u{0431}', '\u{0432}', '\u{0433}', '\u{0434}', '\u{0435}', '\u{0436}', '\u{0437}', '\u{0438}', '\u{0439}', '\u{043A}', '\u{043B}',
    '\u{043C}', '\u{043D}', '\u{043E}', '\u{043F}', // 0xF0..=0xFF (р..я)
    '\u{0440}', '\u{0441}', '\u{0442}', '\u{0443}', '\u{0444}', '\u{0445}', '\u{0446}', '\u{0447}', '\u{0448}', '\u{0449}', '\u{044A}', '\u{044B}',
    '\u{044C}', '\u{044D}', '\u{044E}', '\u{044F}',
];

/// Decodes raw DXF bytes as UTF-8 (stripping an optional leading UTF-8 BOM), falling back to
/// Windows-1251 (CP1251) for legacy Russian CAD exports.
fn decode_dxf_bytes(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.strip_prefix('\u{feff}').unwrap_or(s).to_owned();
    }
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if b < 0x80 {
            out.push(b as char);
        } else {
            out.push(CP1251_HIGH[(b - 0x80) as usize]);
        }
    }
    out
}

/// Result of loading a folder of DXF files.
#[derive(Clone, Debug, PartialEq)]
pub struct LoadedDxfFolder {
    /// Successfully parsed blanks, sorted deterministically by file name.
    pub parts: Vec<PartBlank>,
    /// Non-fatal warnings for files in the folder that could not be loaded (e.g. `"bad.dxf: ..."`).
    pub warnings: Vec<String>,
}

/// Parses a single ASCII DXF text into a [`PartBlank`].
pub fn parse_dxf_blank(
    id: impl Into<String>,
    material: impl Into<String>,
    thickness: f64,
    text: &str,
    bend_layer: &str,
) -> Result<PartBlank, String> {
    let pairs = parse_pairs(text)?;
    let entity_pairs = select_entities_section(&pairs);
    let bend_layer_upper = bend_layer.trim().to_uppercase();

    let mut cut_pieces: Vec<FlatPiece> = Vec::new();
    let mut bends: Vec<BendGuide> = Vec::new();

    let pieces = extract_pieces(entity_pairs);
    for (layer, pieces) in pieces {
        emit_pieces(layer, &bend_layer_upper, pieces, &mut cut_pieces, &mut bends);
    }

    let (outer, inner) = extract_contours(cut_pieces)?;

    let part = PartBlank { id: id.into(), material: material.into(), thickness, outer, inner, bends };
    part.validate()?;
    Ok(part)
}

/// Layer metadata parsed from a DXF `TABLES`/`LAYER` section.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DxfLayerInfo {
    /// RGB color converted from AutoCAD Color Index (ACI, group code `62`), if specified.
    pub color: Option<[u8; 3]>,
}

/// Loose DXF geometry together with each piece's layer name and layer table metadata.
#[derive(Clone, Debug, Default)]
pub struct DxfGeometry {
    pub pieces: Vec<(String, FlatPiece)>,
    pub layers: std::collections::BTreeMap<String, DxfLayerInfo>,
}

/// Converts a basic AutoCAD Color Index (ACI 1..=9 and common colors) into RGB.
fn aci_to_rgb(aci: i32) -> Option<[u8; 3]> {
    match aci.abs() {
        1 => Some([220, 40, 40]),   // red
        2 => Some([210, 180, 20]),  // yellow
        3 => Some([35, 170, 75]),   // green
        4 => Some([20, 175, 190]),  // cyan
        5 => Some([45, 110, 225]),  // blue
        6 => Some([185, 55, 195]),  // magenta
        7 => None,                  // default white/black -> follow theme
        8 => Some([110, 110, 115]), // dark gray
        9 => Some([165, 165, 170]), // light gray
        30 => Some([225, 125, 25]), // orange
        _ => None,
    }
}

/// Extracts `LAYER` table entries (name + ACI color) from a DXF `TABLES` section.
fn extract_layer_table(pairs: &[Pair<'_>]) -> std::collections::BTreeMap<String, DxfLayerInfo> {
    let mut out = std::collections::BTreeMap::new();
    let mut i = 0;
    while i < pairs.len() {
        if pairs[i].0 == 0 && pairs[i].1.eq_ignore_ascii_case("LAYER") {
            let mut name: Option<&str> = None;
            let mut color: Option<[u8; 3]> = None;
            i += 1;
            while i < pairs.len() && pairs[i].0 != 0 {
                match pairs[i].0 {
                    2 => name = Some(pairs[i].1),
                    62 => {
                        if let Ok(aci) = pairs[i].1.parse::<i32>() {
                            color = aci_to_rgb(aci);
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            if let Some(n) = name.filter(|s| !s.is_empty()) {
                out.insert(n.to_string(), DxfLayerInfo { color });
            }
        } else {
            i += 1;
        }
    }
    out
}

/// Parses supported geometry of an ASCII DXF as loose pieces with layer names and layer colors.
pub fn parse_dxf_geometry_with_layers(text: &str) -> Result<DxfGeometry, String> {
    let pairs = parse_pairs(text)?;
    let layer_table = extract_layer_table(&pairs);
    let entity_pairs = select_entities_section(&pairs);
    let mut pieces = Vec::new();
    let mut layers = std::collections::BTreeMap::new();
    for (layer, layer_pieces) in extract_pieces(entity_pairs) {
        if matches!(classify_layer(layer, ""), LayerKind::Ignore) {
            continue;
        }
        let layer_name = if layer.trim().is_empty() { "0" } else { layer.trim() };
        if !layer_pieces.is_empty() {
            layers.entry(layer_name.to_string()).or_insert_with(|| layer_table.get(layer_name).cloned().unwrap_or_default());
        }
        for piece in layer_pieces {
            pieces.push((layer_name.to_string(), piece));
        }
    }
    Ok(DxfGeometry { pieces, layers })
}

/// Parses supported geometry of an ASCII DXF as loose pieces in file order: `LINE`, `ARC`,
/// `CIRCLE`, `LWPOLYLINE` and `POLYLINE` (bulges become [`FlatPiece::Arc`]). Layers in
/// `IGNORED_LAYERS` are skipped; bend layers count as ordinary geometry here. Text, points,
/// inserts, hatches and unknown entities are ignored. The DXF need not contain closed contours.
pub fn parse_dxf_geometry(text: &str) -> Result<Vec<FlatPiece>, String> {
    Ok(parse_dxf_geometry_with_layers(text)?.pieces.into_iter().map(|(_, p)| p).collect())
}

/// Reads and parses a single `.dxf` file into a [`PartBlank`] (using file stem as `id`).
pub fn load_dxf_file(path: &Path, material: impl Into<String>, thickness: f64, bend_layer: &str) -> Result<PartBlank, String> {
    let id = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("missing file stem for DXF path `{}`", path.display()))?;
    let bytes = fs::read(path).map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;
    let text = decode_dxf_bytes(&bytes);
    parse_dxf_blank(id, material, thickness, &text, bend_layer)
}

/// Loads all `.dxf` files (case-insensitive extension, non-recursive, sorted deterministically by
/// file name) from `dir`. Files that fail to parse are recorded in `warnings` instead of aborting
/// the whole folder. Returns `Err` if `dir` cannot be read or contains no valid DXF parts.
pub fn load_dxf_folder(dir: &Path, material: impl Into<String>, thickness: f64, bend_layer: &str) -> Result<LoadedDxfFolder, String> {
    let material = material.into();
    let entries = fs::read_dir(dir).map_err(|e| format!("failed to read directory `{}`: {e}", dir.display()))?;

    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("failed to read entry in `{}`: {e}", dir.display()))?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_dxf = path.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("dxf"));
        if !is_dxf {
            continue;
        }
        let file_name = entry.file_name().to_string_lossy().into_owned();
        files.push((file_name, path));
    }

    files.sort_by(|(a, _), (b, _)| a.cmp(b));

    let mut parts: Vec<PartBlank> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    for (file_name, path) in files {
        match load_dxf_file(&path, material.clone(), thickness, bend_layer) {
            Ok(part) => parts.push(part),
            Err(err) => warnings.push(format!("{file_name}: {err}")),
        }
    }

    if parts.is_empty() {
        return Err(if warnings.is_empty() {
            format!("no `.dxf` files found in `{}`", dir.display())
        } else {
            format!("no valid DXF parts found in `{}` ({} warning(s))", dir.display(), warnings.len())
        });
    }

    Ok(LoadedDxfFolder { parts, warnings })
}

type Pair<'a> = (i32, &'a str);

fn parse_pairs(text: &str) -> Result<Vec<Pair<'_>>, String> {
    let mut lines = text.lines();
    let mut pairs = Vec::new();
    let mut line_no = 0usize;

    while let Some(raw_code) = lines.next() {
        line_no += 1;
        let code_str = raw_code.trim_end_matches('\r').trim();
        let Some(raw_val) = lines.next() else {
            if code_str.is_empty() {
                break;
            }
            return Err(format!("truncated DXF group-code pair at line {line_no}"));
        };
        line_no += 1;
        let code = code_str.parse::<i32>().map_err(|_| format!("invalid DXF group code `{code_str}` at line {}", line_no - 1))?;
        let val = raw_val.trim_end_matches('\r').trim();
        pairs.push((code, val));
    }

    Ok(pairs)
}

fn select_entities_section<'a>(pairs: &'a [Pair<'a>]) -> &'a [Pair<'a>] {
    let mut i = 0;
    while i + 1 < pairs.len() {
        if pairs[i].0 == 0 && pairs[i].1.eq_ignore_ascii_case("SECTION") && pairs[i + 1].0 == 2 && pairs[i + 1].1.eq_ignore_ascii_case("ENTITIES") {
            let start = i + 2;
            let mut end = start;
            while end < pairs.len() {
                if pairs[end].0 == 0 && (pairs[end].1.eq_ignore_ascii_case("ENDSEC") || pairs[end].1.eq_ignore_ascii_case("EOF")) {
                    break;
                }
                end += 1;
            }
            return &pairs[start..end];
        }
        i += 1;
    }

    let mut end = pairs.len();
    for (idx, &(code, val)) in pairs.iter().enumerate() {
        if code == 0 && val.eq_ignore_ascii_case("EOF") {
            end = idx;
            break;
        }
    }
    &pairs[..end]
}

enum LayerKind {
    Ignore,
    Bend(BendDirection),
    Cut,
}

fn classify_layer(layer: &str, custom_bend_upper: &str) -> LayerKind {
    let upper = layer.trim().to_uppercase();
    if IGNORED_LAYERS.contains(&upper.as_str()) {
        return LayerKind::Ignore;
    }
    let is_custom_bend = !custom_bend_upper.is_empty() && upper == custom_bend_upper;
    let is_std_bend = BEND_LAYERS.contains(&upper.as_str());
    if is_custom_bend || is_std_bend {
        let direction = if upper.contains("DOWN") { BendDirection::Down } else { BendDirection::Up };
        return LayerKind::Bend(direction);
    }
    LayerKind::Cut
}

fn emit_pieces(layer: &str, custom_bend_upper: &str, pieces: Vec<FlatPiece>, cuts: &mut Vec<FlatPiece>, bends: &mut Vec<BendGuide>) {
    match classify_layer(layer, custom_bend_upper) {
        LayerKind::Ignore => {}
        LayerKind::Bend(direction) => {
            for curve in pieces {
                bends.push(BendGuide { curve, direction });
            }
        }
        LayerKind::Cut => cuts.extend(pieces),
    }
}

#[derive(Clone, Copy, Debug)]
struct PolyVertex {
    x: f64,
    y: f64,
    bulge: f64,
}

fn extract_pieces<'a>(pairs: &[Pair<'a>]) -> Vec<(&'a str, Vec<FlatPiece>)> {
    let mut out: Vec<(&'a str, Vec<FlatPiece>)> = Vec::new();
    let mut i = 0;
    while i < pairs.len() {
        if pairs[i].0 != 0 {
            i += 1;
            continue;
        }
        let kind = pairs[i].1.to_ascii_uppercase();
        let start = i + 1;
        let mut end = start;
        while end < pairs.len() && pairs[end].0 != 0 {
            end += 1;
        }
        let body = &pairs[start..end];
        i = end;

        match kind.as_str() {
            "LINE" => {
                if let Some((layer, piece)) = parse_line(body) {
                    out.push((layer, vec![piece]));
                }
            }
            "ARC" => {
                if let Some((layer, piece)) = parse_arc(body) {
                    out.push((layer, vec![piece]));
                }
            }
            "CIRCLE" => {
                if let Some((layer, piece)) = parse_circle(body) {
                    out.push((layer, vec![piece]));
                }
            }
            "LWPOLYLINE" => {
                let (layer, pieces) = parse_lwpolyline(body);
                if !pieces.is_empty() {
                    out.push((layer, pieces));
                }
            }
            "SPLINE" => {
                let (layer, pieces) = parse_spline(body);
                if !pieces.is_empty() {
                    out.push((layer, pieces));
                }
            }
            "POLYLINE" => {
                let (layer, flags) = parse_polyline_header(body);
                let mut vertices: Vec<PolyVertex> = Vec::new();
                while i < pairs.len() {
                    if pairs[i].0 != 0 {
                        i += 1;
                        continue;
                    }
                    let sub_kind = pairs[i].1.to_ascii_uppercase();
                    let sub_start = i + 1;
                    let mut sub_end = sub_start;
                    while sub_end < pairs.len() && pairs[sub_end].0 != 0 {
                        sub_end += 1;
                    }
                    let sub_body = &pairs[sub_start..sub_end];
                    i = sub_end;
                    if sub_kind == "SEQEND" {
                        break;
                    }
                    if sub_kind == "VERTEX"
                        && let Some(v) = parse_vertex(sub_body)
                    {
                        vertices.push(v);
                    }
                }
                let pieces = polyline_vertices_to_pieces(&vertices, flags & 1 != 0);
                if !pieces.is_empty() {
                    out.push((layer, pieces));
                }
            }
            "TEXT" | "MTEXT" | "DIMENSION" | "POINT" | "INSERT" | "HATCH" | "SOLID" | "ATTDEF" | "ATTRIB" => {}
            _ => {}
        }
    }
    out
}

fn parse_f64(val: &str) -> Option<f64> {
    val.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn parse_line<'a>(body: &[Pair<'a>]) -> Option<(&'a str, FlatPiece)> {
    let mut layer = "0";
    let (mut x0, mut y0, mut x1, mut y1) = (None, None, None, None);
    for &(code, val) in body {
        match code {
            8 => layer = val,
            10 => x0 = parse_f64(val),
            20 => y0 = parse_f64(val),
            11 => x1 = parse_f64(val),
            21 => y1 = parse_f64(val),
            _ => {}
        }
    }
    let a = Vec2::new(x0?, y0?);
    let b = Vec2::new(x1?, y1?);
    if dist(a, b) <= EPS {
        return None;
    }
    Some((layer, FlatPiece::Line(a, b)))
}

fn parse_arc<'a>(body: &[Pair<'a>]) -> Option<(&'a str, FlatPiece)> {
    let mut layer = "0";
    let (mut cx, mut cy, mut r, mut start_deg, mut end_deg) = (None, None, None, None, None);
    for &(code, val) in body {
        match code {
            8 => layer = val,
            10 => cx = parse_f64(val),
            20 => cy = parse_f64(val),
            40 => r = parse_f64(val),
            50 => start_deg = parse_f64(val),
            51 => end_deg = parse_f64(val),
            _ => {}
        }
    }
    let radius = r?;
    if radius <= EPS {
        return None;
    }
    Some((layer, FlatPiece::Arc { center: Vec2::new(cx?, cy?), radius, start: start_deg?.to_radians(), end: end_deg?.to_radians() }))
}

fn parse_circle<'a>(body: &[Pair<'a>]) -> Option<(&'a str, FlatPiece)> {
    let mut layer = "0";
    let (mut cx, mut cy, mut r) = (None, None, None);
    for &(code, val) in body {
        match code {
            8 => layer = val,
            10 => cx = parse_f64(val),
            20 => cy = parse_f64(val),
            40 => r = parse_f64(val),
            _ => {}
        }
    }
    let radius = r?;
    if radius <= EPS {
        return None;
    }
    Some((layer, FlatPiece::Circle { center: Vec2::new(cx?, cy?), radius }))
}

fn parse_lwpolyline<'a>(body: &[Pair<'a>]) -> (&'a str, Vec<FlatPiece>) {
    let mut layer = "0";
    let mut flags = 0i32;
    let mut vertices: Vec<PolyVertex> = Vec::new();
    let mut current: Option<PolyVertex> = None;

    for &(code, val) in body {
        match code {
            8 => layer = val,
            70 => flags = val.parse::<i32>().unwrap_or(0),
            10 => {
                if let Some(v) = current.take() {
                    vertices.push(v);
                }
                if let Some(x) = parse_f64(val) {
                    current = Some(PolyVertex { x, y: 0.0, bulge: 0.0 });
                }
            }
            20 => {
                if let (Some(v), Some(y)) = (current.as_mut(), parse_f64(val)) {
                    v.y = y;
                }
            }
            42 => {
                if let (Some(v), Some(b)) = (current.as_mut(), parse_f64(val)) {
                    v.bulge = b;
                }
            }
            _ => {}
        }
    }
    if let Some(v) = current {
        vertices.push(v);
    }

    (layer, polyline_vertices_to_pieces(&vertices, flags & 1 != 0))
}

fn parse_polyline_header<'a>(body: &[Pair<'a>]) -> (&'a str, i32) {
    let mut layer = "0";
    let mut flags = 0i32;
    for &(code, val) in body {
        match code {
            8 => layer = val,
            70 => flags = val.parse::<i32>().unwrap_or(0),
            _ => {}
        }
    }
    (layer, flags)
}

fn parse_vertex(body: &[Pair<'_>]) -> Option<PolyVertex> {
    let (mut x, mut y, mut bulge) = (None, None, 0.0);
    for &(code, val) in body {
        match code {
            10 => x = parse_f64(val),
            20 => y = parse_f64(val),
            42 => {
                if let Some(b) = parse_f64(val) {
                    bulge = b;
                }
            }
            _ => {}
        }
    }
    Some(PolyVertex { x: x?, y: y?, bulge })
}

fn polyline_vertices_to_pieces(vertices: &[PolyVertex], closed: bool) -> Vec<FlatPiece> {
    if vertices.len() < 2 {
        return Vec::new();
    }
    let mut pieces = Vec::with_capacity(vertices.len());
    for pair in vertices.windows(2) {
        if let Some(piece) = segment_from_bulge(pair[0], pair[1]) {
            pieces.push(piece);
        }
    }
    if closed
        && let (Some(&last), Some(&first)) = (vertices.last(), vertices.first())
        && let Some(piece) = segment_from_bulge(last, first)
    {
        pieces.push(piece);
    }
    pieces
}

fn segment_from_bulge(v0: PolyVertex, v1: PolyVertex) -> Option<FlatPiece> {
    let p0 = Vec2::new(v0.x, v0.y);
    let p1 = Vec2::new(v1.x, v1.y);
    let dx = p1.x - p0.x;
    let dy = p1.y - p0.y;
    let chord = libm::hypot(dx, dy);
    if chord <= EPS {
        return None;
    }
    let b = v0.bulge;
    if b.abs() <= EPS {
        return Some(FlatPiece::Line(p0, p1));
    }
    let theta = 4.0 * libm::atan(b.abs());
    let denom = 2.0 * libm::sin(0.5 * theta);
    if denom.abs() <= EPS {
        return Some(FlatPiece::Line(p0, p1));
    }
    let radius = chord / denom;
    let mid = Vec2::new(0.5 * (p0.x + p1.x), 0.5 * (p0.y + p1.y));
    let nx = -dy / chord;
    let ny = dx / chord;
    let h = 0.5 * chord * (1.0 - b * b) / (2.0 * b);
    let center = Vec2::new(mid.x + nx * h, mid.y + ny * h);
    let a0 = libm::atan2(p0.y - center.y, p0.x - center.x);
    let a1 = libm::atan2(p1.y - center.y, p1.x - center.x);
    // FlatPiece::Arc is always CCW from start to end.
    let (start, end) = if b > 0.0 { (a0, a1) } else { (a1, a0) };
    Some(FlatPiece::Arc { center, radius, start, end })
}

fn parse_spline<'a>(body: &[Pair<'a>]) -> (&'a str, Vec<FlatPiece>) {
    let mut layer = "0";
    let mut flags = 0i32;
    let mut degree = 3usize;
    let mut knots: Vec<f64> = Vec::new();
    let mut control_points: Vec<Vec2> = Vec::new();
    let mut fit_points: Vec<Vec2> = Vec::new();
    let mut pending_ctrl: Option<Vec2> = None;
    let mut pending_fit: Option<Vec2> = None;

    for &(code, val) in body {
        match code {
            8 => layer = val,
            70 => flags = val.parse::<i32>().unwrap_or(0),
            71 => {
                if let Ok(d) = val.parse::<i32>()
                    && d > 0
                {
                    degree = d as usize;
                }
            }
            40 => {
                if let Some(k) = parse_f64(val) {
                    knots.push(k);
                }
            }
            10 => {
                if let Some(p) = pending_ctrl.take() {
                    control_points.push(p);
                }
                if let Some(x) = parse_f64(val) {
                    pending_ctrl = Some(Vec2::new(x, 0.0));
                }
            }
            20 => {
                if let (Some(p), Some(y)) = (pending_ctrl.as_mut(), parse_f64(val)) {
                    p.y = y;
                }
            }
            11 => {
                if let Some(p) = pending_fit.take() {
                    fit_points.push(p);
                }
                if let Some(x) = parse_f64(val) {
                    pending_fit = Some(Vec2::new(x, 0.0));
                }
            }
            21 => {
                if let (Some(p), Some(y)) = (pending_fit.as_mut(), parse_f64(val)) {
                    p.y = y;
                }
            }
            _ => {}
        }
    }
    if let Some(p) = pending_ctrl {
        control_points.push(p);
    }
    if let Some(p) = pending_fit {
        fit_points.push(p);
    }

    let closed = flags & 1 != 0;
    let pieces =
        if !control_points.is_empty() { sample_bspline(&control_points, degree, &knots, closed) } else { points_to_lines(&fit_points, closed) };
    (layer, pieces)
}

fn points_to_lines(points: &[Vec2], closed: bool) -> Vec<FlatPiece> {
    if points.len() < 2 {
        return Vec::new();
    }
    let mut pieces = Vec::with_capacity(points.len());
    for pair in points.windows(2) {
        if dist(pair[0], pair[1]) > EPS {
            pieces.push(FlatPiece::Line(pair[0], pair[1]));
        }
    }
    if closed
        && let (Some(&last), Some(&first)) = (points.last(), points.first())
        && dist(last, first) > EPS
    {
        pieces.push(FlatPiece::Line(last, first));
    }
    pieces
}

/// Samples a B-spline into line segments using de Boor's algorithm.
fn sample_bspline(control_points: &[Vec2], degree: usize, raw_knots: &[f64], closed: bool) -> Vec<FlatPiece> {
    let n = control_points.len();
    if n < 2 {
        return Vec::new();
    }
    let p = degree.min(n - 1);
    if p == 0 {
        return Vec::new();
    }

    let expected_knots = n + p + 1;
    let raw_valid = raw_knots.len() == expected_knots && raw_knots.windows(2).all(|w| w[0] <= w[1]) && raw_knots[n] > raw_knots[p];

    let owned_knots: Vec<f64>;
    let knots: &[f64] = if raw_valid {
        raw_knots
    } else {
        let spans = (n - p) as f64;
        let mut k = Vec::with_capacity(expected_knots);
        k.resize(p + 1, 0.0);
        for i in 1..(n - p) {
            k.push(i as f64);
        }
        k.resize(expected_knots, spans);
        owned_knots = k;
        &owned_knots
    };

    let t_min = knots[p];
    let t_max = knots[n];
    let spans = (n - p).max(1);
    let segments = (spans * 8).clamp(8, 64);

    let mut buf = Vec::with_capacity(p + 1);
    let mut points = Vec::with_capacity(segments + 1);
    for i in 0..=segments {
        let t = if i == 0 {
            t_min
        } else if i == segments {
            t_max
        } else {
            t_min + (t_max - t_min) * (i as f64 / segments as f64)
        };
        points.push(eval_bspline(control_points, p, knots, t, &mut buf));
    }

    points_to_lines(&points, closed)
}

/// Evaluates a B-spline at parameter `t` in `[knots[degree], knots[n]]` via de Boor's algorithm.
fn eval_bspline(ctrl: &[Vec2], degree: usize, knots: &[f64], t: f64, buf: &mut Vec<Vec2>) -> Vec2 {
    let n = ctrl.len();
    let t_min = knots[degree];
    let t_max = knots[n];
    if t <= t_min && (knots[0] - t_min).abs() <= EPS {
        return ctrl[0];
    }
    if t >= t_max && (knots[n + degree] - t_max).abs() <= EPS {
        return ctrl[n - 1];
    }

    let mut k = degree;
    while k + 1 < n && knots[k + 1] <= t {
        k += 1;
    }

    buf.clear();
    buf.extend_from_slice(&ctrl[(k - degree)..=k]);
    for r in 1..=degree {
        for j in (r..=degree).rev() {
            let i = k - degree + j;
            let denom = knots[i + degree + 1 - r] - knots[i];
            let alpha = if denom.abs() <= EPS { 0.0 } else { (t - knots[i]) / denom };
            buf[j] = Vec2::new((1.0 - alpha) * buf[j - 1].x + alpha * buf[j].x, (1.0 - alpha) * buf[j - 1].y + alpha * buf[j].y);
        }
    }
    buf[degree]
}

struct Chain {
    pieces: Vec<FlatPiece>,
    area: f64,
    closed: bool,
}

fn dist(a: Vec2, b: Vec2) -> f64 {
    libm::hypot(a.x - b.x, a.y - b.y)
}

fn arc_point(center: Vec2, radius: f64, angle: f64) -> Vec2 {
    let (sin, cos) = libm::sincos(angle);
    Vec2::new(center.x + radius * cos, center.y + radius * sin)
}

fn piece_endpoints(piece: &FlatPiece) -> Option<(Vec2, Vec2)> {
    match piece {
        FlatPiece::Line(a, b) => Some((*a, *b)),
        FlatPiece::Arc { center, radius, start, end } => Some((arc_point(*center, *radius, *start), arc_point(*center, *radius, *end))),
        FlatPiece::Circle { .. } | FlatPiece::Polyline(_) | FlatPiece::Spline { .. } => None,
    }
}

fn extract_contours(pieces: Vec<FlatPiece>) -> Result<(Vec<FlatPiece>, Vec<FlatPiece>), String> {
    let mut loops: Vec<Chain> = Vec::new();
    let mut chainable: Vec<(FlatPiece, Vec2, Vec2)> = Vec::new();

    for piece in pieces {
        match piece {
            FlatPiece::Circle { radius, .. } => {
                loops.push(Chain { pieces: vec![piece], area: PI * radius * radius, closed: true });
            }
            other => {
                if let Some((start, end)) = piece_endpoints(&other) {
                    chainable.push((other, start, end));
                }
            }
        }
    }

    let mut used = vec![false; chainable.len()];
    let mut open_chains: Vec<Chain> = Vec::new();

    for seed in 0..chainable.len() {
        if used[seed] {
            continue;
        }
        used[seed] = true;
        let (seed_piece, mut chain_start, mut chain_end) = chainable[seed].clone();
        let mut chain_pieces = vec![seed_piece];
        let mut chain_dirs = vec![true]; // true = traversed start->end, false = traversed end->start

        // Extend forward from chain_end.
        loop {
            if chain_pieces.len() >= 2 && dist(chain_end, chain_start) <= CONNECT_TOL {
                break;
            }
            let Some((next_idx, reversed)) = find_next_piece(&chainable, &used, chain_end) else {
                break;
            };
            used[next_idx] = true;
            let (piece, s, e) = chainable[next_idx].clone();
            if reversed {
                let oriented = match piece {
                    FlatPiece::Line(a, b) => FlatPiece::Line(b, a),
                    arc => arc,
                };
                chain_pieces.push(oriented);
                chain_dirs.push(false);
                chain_end = s;
            } else {
                chain_pieces.push(piece);
                chain_dirs.push(true);
                chain_end = e;
            }
        }

        // If still open, try extending backward from chain_start.
        while dist(chain_end, chain_start) > CONNECT_TOL {
            let Some((prev_idx, attach_at_end)) = find_prev_piece(&chainable, &used, chain_start) else {
                break;
            };
            used[prev_idx] = true;
            let (piece, s, e) = chainable[prev_idx].clone();
            if attach_at_end {
                chain_pieces.insert(0, piece);
                chain_dirs.insert(0, true);
                chain_start = s;
            } else {
                let oriented = match piece {
                    FlatPiece::Line(a, b) => FlatPiece::Line(b, a),
                    arc => arc,
                };
                chain_pieces.insert(0, oriented);
                chain_dirs.insert(0, false);
                chain_start = e;
            }
        }

        let gap = dist(chain_end, chain_start);
        let closed = gap <= CONNECT_TOL;
        let area = directed_chain_area(&chain_pieces, &chain_dirs);
        let chain = Chain { pieces: chain_pieces, area, closed };
        if closed {
            loops.push(chain);
        } else if chain.pieces.len() >= 3 && gap <= CLOSE_FALLBACK_TOL {
            open_chains.push(chain);
        }
    }

    if loops.is_empty() && open_chains.len() == 1 {
        let mut chain = open_chains.remove(0);
        chain.closed = true;
        loops.push(chain);
    }

    if loops.is_empty() {
        return Err("no closed outer contour found in DXF".into());
    }

    loops.sort_by(|a, b| b.area.total_cmp(&a.area));

    let mut iter = loops.into_iter();
    let outer = iter.next().map(|c| c.pieces).unwrap_or_default();
    let mut inner = Vec::new();
    for loop_chain in iter {
        inner.extend(loop_chain.pieces);
    }

    Ok((outer, inner))
}

/// Finds the unused piece closest to `target` within `CONNECT_TOL`.
/// Returns `(index, reversed)` where `reversed == false` means the piece's start matches `target`.
fn find_next_piece(chainable: &[(FlatPiece, Vec2, Vec2)], used: &[bool], target: Vec2) -> Option<(usize, bool)> {
    let mut best: Option<(f64, usize, bool)> = None;
    for (idx, (_, s, e)) in chainable.iter().enumerate() {
        if used[idx] {
            continue;
        }
        let d_start = dist(target, *s);
        if d_start <= CONNECT_TOL && best.is_none_or(|(bd, _, _)| d_start < bd) {
            best = Some((d_start, idx, false));
        }
        let d_end = dist(target, *e);
        if d_end <= CONNECT_TOL && best.is_none_or(|(bd, _, _)| d_end < bd) {
            best = Some((d_end, idx, true));
        }
    }
    best.map(|(_, idx, rev)| (idx, rev))
}

/// Finds the unused piece closest to `target` within `CONNECT_TOL` for prepending before `target`.
/// Returns `(index, attach_at_end)` where `attach_at_end == true` means the piece's end matches `target`.
fn find_prev_piece(chainable: &[(FlatPiece, Vec2, Vec2)], used: &[bool], target: Vec2) -> Option<(usize, bool)> {
    let mut best: Option<(f64, usize, bool)> = None;
    for (idx, (_, s, e)) in chainable.iter().enumerate() {
        if used[idx] {
            continue;
        }
        let d_end = dist(target, *e);
        if d_end <= CONNECT_TOL && best.is_none_or(|(bd, _, _)| d_end < bd) {
            best = Some((d_end, idx, true));
        }
        let d_start = dist(target, *s);
        if d_start <= CONNECT_TOL && best.is_none_or(|(bd, _, _)| d_start < bd) {
            best = Some((d_start, idx, false));
        }
    }
    best.map(|(_, idx, attach_at_end)| (idx, attach_at_end))
}

/// Exact enclosed area of a directed chain of `Line` and `Arc` pieces using shoelace +
/// circular segment corrections.
fn directed_chain_area(pieces: &[FlatPiece], dirs: &[bool]) -> f64 {
    let mut twice_area = 0.0;
    for (piece, &fwd) in pieces.iter().zip(dirs.iter()) {
        match *piece {
            FlatPiece::Line(a, b) => {
                // Lines stored in the chain are already oriented along traversal direction.
                twice_area += a.x * b.y - b.x * a.y;
            }
            FlatPiece::Arc { center, radius, start, end } => {
                let ps = arc_point(center, radius, start);
                let pe = arc_point(center, radius, end);
                let (p0, p1) = if fwd { (ps, pe) } else { (pe, ps) };
                twice_area += p0.x * p1.y - p1.x * p0.y;
                let sweep = (end - start).rem_euclid(TAU);
                let seg = radius * radius * (sweep - libm::sin(sweep));
                twice_area += if fwd { seg } else { -seg };
            }
            FlatPiece::Circle { radius, .. } => {
                twice_area += 2.0 * PI * radius * radius;
            }
            FlatPiece::Polyline(_) | FlatPiece::Spline { .. } => {}
        }
    }
    0.5 * twice_area.abs()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mcadr_ops::dxf_from_layers;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn raw_geometry_reads_supported_entities_in_order() {
        let dxf = "\
  0\nSECTION\n  2\nENTITIES\n\
  0\nLINE\n  8\n0\n 10\n0\n 20\n0\n 11\n100\n 21\n0\n\
  0\nTEXT\n  8\n0\n 10\n1\n 20\n2\n 40\n5\n  1\nhello\n\
  0\nLINE\n  8\nDEFPOINTS\n 10\n0\n 20\n0\n 11\n50\n 21\n50\n\
  0\nARC\n  8\nBEND\n 10\n0\n 20\n0\n 40\n10\n 50\n0\n 51\n90\n\
  0\nCIRCLE\n  8\n0\n 10\n20\n 20\n30\n 40\n5\n\
  0\nLWPOLYLINE\n  8\n0\n 70\n0\n 10\n0\n 20\n0\n 42\n1\n 10\n40\n 20\n0\n\
  0\nPOLYLINE\n  8\n0\n 70\n0\n\
  0\nVERTEX\n  8\n0\n 10\n0\n 20\n10\n 42\n1\n\
  0\nVERTEX\n  8\n0\n 10\n30\n 20\n10\n\
  0\nSEQEND\n\
  0\nPOINT\n  8\n0\n 10\n1\n 20\n1\n\
  0\nWHATEVER\n  8\n0\n\
  0\nENDSEC\n  0\nEOF\n";

        let pieces = parse_dxf_geometry(dxf).expect("raw parse");
        assert_eq!(pieces.len(), 5, "{pieces:?}");
        match pieces[0] {
            FlatPiece::Line(a, b) => {
                assert_eq!((a.x, a.y, b.x, b.y), (0.0, 0.0, 100.0, 0.0));
            }
            _ => panic!("first piece is a line: {:?}", pieces[0]),
        }
        match pieces[1] {
            FlatPiece::Arc { center, radius, start, end } => {
                assert_eq!((center.x, center.y), (0.0, 0.0), "a bend layer is geometry here");
                assert!((radius - 10.0).abs() < 1e-9);
                assert!((start - 0.0).abs() < 1e-9 && (end - std::f64::consts::FRAC_PI_2).abs() < 1e-9);
            }
            _ => panic!("second piece is an arc: {:?}", pieces[1]),
        }
        match pieces[2] {
            FlatPiece::Circle { center, radius } => {
                assert_eq!((center.x, center.y), (20.0, 30.0));
                assert!((radius - 5.0).abs() < 1e-9);
            }
            _ => panic!("third piece is a circle: {:?}", pieces[2]),
        }
        match pieces[3] {
            FlatPiece::Arc { center, radius, .. } => {
                assert!((center.x - 20.0).abs() < 1e-9 && center.y.abs() < 1e-9);
                assert!((radius - 20.0).abs() < 1e-9);
            }
            _ => panic!("fourth piece is the lwpolyline bulge: {:?}", pieces[3]),
        }
        match pieces[4] {
            FlatPiece::Arc { center, radius, .. } => {
                assert!((center.x - 15.0).abs() < 1e-9 && (center.y - 10.0).abs() < 1e-9);
                assert!((radius - 15.0).abs() < 1e-9);
            }
            _ => panic!("fifth piece is the polyline bulge: {:?}", pieces[4]),
        }
    }

    #[test]
    fn raw_geometry_ignores_text_layers_and_rejects_broken_pairs() {
        let dxf = "\
  0\nSECTION\n  2\nENTITIES\n\
  0\nTEXT\n  8\n0\n  1\nhello\n\
  0\nPOINT\n  8\n0\n 10\n1\n 20\n2\n\
  0\nLINE\n  8\nDEFPOINTS\n 10\n0\n 20\n0\n 11\n5\n 21\n0\n\
  0\nUNKNOWN\n  8\n0\n\
  0\nENDSEC\n  0\nEOF\n";
        assert!(parse_dxf_geometry(dxf).expect("raw parse").is_empty());
        assert!(parse_dxf_geometry("  0\n").is_err());
    }

    #[test]
    fn round_trip_dxf_from_layers() {
        let p0 = Vec2::new(0.0, 0.0);
        let p1 = Vec2::new(100.0, 0.0);
        let p2 = Vec2::new(100.0, 60.0);
        let p3 = Vec2::new(0.0, 60.0);
        let hole = FlatPiece::Circle { center: Vec2::new(50.0, 30.0), radius: 8.0 };
        let cuts = vec![FlatPiece::Line(p0, p1), FlatPiece::Line(p1, p2), FlatPiece::Line(p2, p3), FlatPiece::Line(p3, p0), hole.clone()];
        let bend_up = vec![FlatPiece::Line(Vec2::new(30.0, 0.0), Vec2::new(30.0, 60.0))];
        let bend_down = vec![FlatPiece::Line(Vec2::new(70.0, 0.0), Vec2::new(70.0, 60.0))];
        let dxf = dxf_from_layers(&cuts, &[("BEND", 3, &bend_up), ("BEND_DOWN", 4, &bend_down)]);

        let part = parse_dxf_blank("plate", "steel", 2.0, &dxf, "BEND").expect("parse DXF");
        assert_eq!(part.id, "plate");
        assert_eq!(part.material, "steel");
        assert_eq!(part.thickness, 2.0);
        assert_eq!(part.outer.len(), 4);
        assert_eq!(part.inner, vec![hole]);
        assert_eq!(part.bends.len(), 2);
        assert_eq!(part.bends[0].direction, BendDirection::Up);
        assert_eq!(part.bends[1].direction, BendDirection::Down);
    }

    #[test]
    fn lwpolyline_with_bulge_slot() {
        // Stadium/slot: width 60 (straight 40 + two semicircles of radius 10), height 20.
        let r = 10.0;
        let dxf = "\
  0\nSECTION\n  2\nENTITIES\n\
  0\nLWPOLYLINE\n  8\n0\n 70\n1\n\
 10\n0.0\n 20\n0.0\n 42\n0.0\n\
 10\n40.0\n 20\n0.0\n 42\n1.0\n\
 10\n40.0\n 20\n20.0\n 42\n0.0\n\
 10\n0.0\n 20\n20.0\n 42\n1.0\n\
  0\nENDSEC\n  0\nEOF\n";

        let part = parse_dxf_blank("slot", "alu", 1.5, dxf, "BEND").expect("parse slot");
        assert_eq!(part.outer.len(), 4);
        assert!(part.inner.is_empty());

        let arcs: Vec<_> = part
            .outer
            .iter()
            .filter_map(|p| match *p {
                FlatPiece::Arc { center, radius, start, end } => Some((center, radius, start, end)),
                _ => None,
            })
            .collect();
        assert_eq!(arcs.len(), 2);
        for &(_, radius, _, _) in &arcs {
            assert!((radius - r).abs() < 1e-9);
        }
        assert!((arcs[0].0.x - 40.0).abs() < 1e-9 && (arcs[0].0.y - 10.0).abs() < 1e-9);
        assert!((arcs[1].0.x - 0.0).abs() < 1e-9 && (arcs[1].0.y - 10.0).abs() < 1e-9);

        let area = directed_chain_area(&part.outer, &[true; 4]);
        let expected = 40.0 * 20.0 + PI * r * r;
        assert!((area - expected).abs() < 1e-6, "area {area} != {expected}");
    }

    #[test]
    fn load_dxf_folder_sorts_and_warns() {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_nanos();
        let dir = std::env::temp_dir().join(format!("mcadr_dxf_import_test_{nanos}"));
        fs::create_dir_all(&dir).expect("create temp dir");

        let rect = |w: f64, h: f64| {
            dxf_from_layers(
                &[
                    FlatPiece::Line(Vec2::new(0.0, 0.0), Vec2::new(w, 0.0)),
                    FlatPiece::Line(Vec2::new(w, 0.0), Vec2::new(w, h)),
                    FlatPiece::Line(Vec2::new(w, h), Vec2::new(0.0, h)),
                    FlatPiece::Line(Vec2::new(0.0, h), Vec2::new(0.0, 0.0)),
                ],
                &[],
            )
        };

        fs::write(dir.join("b_part.DXF"), rect(50.0, 20.0)).expect("write b_part");
        fs::write(dir.join("a_part.dxf"), rect(40.0, 30.0)).expect("write a_part");
        fs::write(dir.join("broken.dxf"), "not a valid dxf file").expect("write broken");
        fs::write(dir.join("notes.txt"), "ignored").expect("write notes");

        let loaded = load_dxf_folder(&dir, "steel", 2.0, "BEND").expect("load folder");
        let _ = fs::remove_dir_all(&dir);

        let ids: Vec<&str> = loaded.parts.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, vec!["a_part", "b_part"]);
        assert_eq!(loaded.warnings.len(), 1);
        assert!(loaded.warnings[0].starts_with("broken.dxf: "), "unexpected warning: {}", loaded.warnings[0]);
    }

    #[test]
    fn decode_dxf_bytes_utf8_bom_and_cp1251() {
        let plain = "  0\nSECTION\n  2\nENTITIES\n";
        assert_eq!(decode_dxf_bytes(plain.as_bytes()), plain);

        let mut with_bom = vec![0xEF, 0xBB, 0xBF];
        with_bom.extend_from_slice(plain.as_bytes());
        assert_eq!(decode_dxf_bytes(&with_bom), plain);

        // CP1251 bytes for "ГИБ" (0xC3, 0xC8, 0xC1)
        let gib_cp1251: &[u8] = &[0xC3, 0xC8, 0xC1];
        assert_eq!(decode_dxf_bytes(gib_cp1251), "ГИБ");

        // CP1251 bytes for "Основная" (О=CE, с=F1, н=ED, о=EE, в=E2, н=ED, а=E0, я=FF)
        let main_cp1251: &[u8] = &[0xCE, 0xF1, 0xED, 0xEE, 0xE2, 0xED, 0xE0, 0xFF];
        assert_eq!(decode_dxf_bytes(main_cp1251), "Основная");

        // Check special CP1251 characters: Ё (0xA8), ё (0xB8), № (0xB9)
        let special_cp1251: &[u8] = &[0xA8, 0xB8, 0xB9];
        assert_eq!(decode_dxf_bytes(special_cp1251), "Ёё№");
    }

    #[test]
    fn spline_entity_forms_closed_contour_with_lines() {
        // Rectangle-like closed contour: bottom/right/left as LINEs, top edge as a cubic B-spline.
        let dxf = "\
  0\nSECTION\n  2\nENTITIES\n\
  0\nLINE\n  8\n0\n 10\n0.0\n 20\n0.0\n 11\n100.0\n 21\n0.0\n\
  0\nLINE\n  8\n0\n 10\n100.0\n 20\n0.0\n 11\n100.0\n 21\n40.0\n\
  0\nSPLINE\n  8\n0\n 70\n8\n 71\n3\n\
 40\n0.0\n 40\n0.0\n 40\n0.0\n 40\n0.0\n 40\n1.0\n 40\n1.0\n 40\n1.0\n 40\n1.0\n\
 10\n100.0\n 20\n40.0\n\
 10\n70.0\n 20\n60.0\n\
 10\n30.0\n 20\n60.0\n\
 10\n0.0\n 20\n40.0\n\
  0\nLINE\n  8\n0\n 10\n0.0\n 20\n40.0\n 11\n0.0\n 21\n0.0\n\
  0\nENDSEC\n  0\nEOF\n";

        let part = parse_dxf_blank("spline_part", "steel", 2.0, dxf, "BEND").expect("parse spline DXF");
        // 3 LINEs + 8 sampled segments from the single-span cubic spline.
        assert_eq!(part.outer.len(), 3 + 8);
        assert!(part.inner.is_empty());

        let area = directed_chain_area(&part.outer, &vec![true; part.outer.len()]);
        // Exact area under cubic Bezier arch above y=40: 100*40 + (3/4)*20*... > 4000 and < 6000.
        assert!(area > 4000.0 && area < 6000.0, "unexpected area {area}");
    }
}
