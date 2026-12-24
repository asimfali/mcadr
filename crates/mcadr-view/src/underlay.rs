//! Raster underlay of a sketch (D309, stage 2): a PNG or JPEG picture placed in the sketch
//! plane under the grid and the sketch's geometry. It is a property of the sketch feature's
//! metadata (`underlay`), never part of the operation, its hash or any export. The module holds
//! the validated JSON shape, path resolution (relative to the model file), image decoding,
//! placement geometry, snapping to sketch snaps and the interaction state.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use crate::camera::SketchCamera;
use crate::draw::{SNAP_CURVE, SNAP_POINT};
use crate::i18n::I18n;
use crate::palette::Palette;
use crate::sketch::SketchEdit;

/// The feature metadata key of the underlay.
pub const KEY: &str = "underlay";
/// The default opacity of a freshly inserted underlay.
pub const DEFAULT_OPACITY: f64 = 0.55;

/// How far outside the picture's edge, in screen pixels, a drag may still grab the underlay.
const DRAG_EDGE_MARGIN_PX: f64 = 10.0;
/// How close to one of the nine anchors, in screen pixels, a drag may still grab the underlay.
const DRAG_ANCHOR_RADIUS_PX: f64 = 12.0;
/// How close to an anchor, in screen pixels, a click selects it in the underlay modes.
const ANCHOR_PICK_PX: f64 = 26.0;

/// The underlay as stored in `metadata.underlay` of the sketch feature. Width and height in
/// pixels are those of the decoded picture; `scale` is millimetres per pixel (positive); `center`
/// is the picture's centre in sketch millimetres; `rotation_deg` turns it counterclockwise
/// around its centre.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Underlay {
    /// Path to the picture: relative to the model file's folder when it can be, else absolute.
    pub file: String,
    pub width_px: u32,
    pub height_px: u32,
    pub scale: f64,
    pub center: [f64; 2],
    pub rotation_deg: f64,
    pub opacity: f64,
    pub visible: bool,
    pub locked: bool,
}

impl Default for Underlay {
    fn default() -> Self {
        Self {
            file: String::new(),
            width_px: 0,
            height_px: 0,
            scale: 0.0,
            center: [0.0; 2],
            rotation_deg: 0.0,
            opacity: DEFAULT_OPACITY,
            visible: true,
            locked: false,
        }
    }
}

impl Underlay {
    /// Reads and validates an underlay from JSON; the message says what is wrong.
    pub fn parse(value: &Json) -> Result<Self, String> {
        let u: Self = serde_json::from_value(value.clone()).map_err(|e| format!("underlay: {e}"))?;
        u.validate()
    }

    /// Checks the values a picture cannot be drawn with; returns the same underlay.
    pub fn validate(self) -> Result<Self, String> {
        if self.file.trim().is_empty() {
            return Err("underlay: `file` is missing".into());
        }
        if self.width_px == 0 || self.height_px == 0 {
            return Err(format!("underlay: image size must be positive (got {} × {})", self.width_px, self.height_px));
        }
        if !self.scale.is_finite() || self.scale <= 0.0 {
            return Err("underlay: `scale` (mm per pixel) must be a positive number".into());
        }
        if !self.center.iter().all(|v| v.is_finite()) {
            return Err("underlay: `center` must be two finite numbers".into());
        }
        if !self.rotation_deg.is_finite() {
            return Err("underlay: `rotation_deg` must be a finite number".into());
        }
        if !self.opacity.is_finite() || !(0.0..=1.0).contains(&self.opacity) {
            return Err("underlay: `opacity` must be between 0 and 1".into());
        }
        Ok(self)
    }

    /// The JSON written into `metadata.underlay`.
    pub fn to_json(&self) -> Json {
        serde_json::to_value(self).unwrap_or(Json::Null)
    }

    /// The picture's width in sketch millimetres.
    pub fn width_mm(&self) -> f64 {
        f64::from(self.width_px) * self.scale
    }

    fn sincos(&self) -> (f64, f64) {
        let a = self.rotation_deg * std::f64::consts::PI / 180.0;
        libm::sincos(a)
    }

    /// A picture pixel (origin at its top-left, Y down) in sketch millimetres.
    pub fn pixel_to_world(&self, px: [f64; 2]) -> [f64; 2] {
        let (s, c) = self.sincos();
        let x = (px[0] - 0.5 * f64::from(self.width_px)) * self.scale;
        let y = (0.5 * f64::from(self.height_px) - px[1]) * self.scale;
        [self.center[0] + c * x - s * y, self.center[1] + s * x + c * y]
    }

    /// Sketch millimetres back to a picture pixel.
    pub fn world_to_pixel(&self, q: [f64; 2]) -> [f64; 2] {
        let (s, c) = self.sincos();
        let dx = q[0] - self.center[0];
        let dy = q[1] - self.center[1];
        let x = c * dx + s * dy;
        let y = -s * dx + c * dy;
        [x / self.scale + 0.5 * f64::from(self.width_px), 0.5 * f64::from(self.height_px) - y / self.scale]
    }

    /// Whether a picture pixel lies inside the image.
    pub fn contains_pixel(&self, px: [f64; 2]) -> bool {
        px[0] >= 0.0 && px[0] <= f64::from(self.width_px) && px[1] >= 0.0 && px[1] <= f64::from(self.height_px)
    }

    /// Whether a sketch point lies inside the image.
    pub fn contains_world(&self, q: [f64; 2]) -> bool {
        self.contains_pixel(self.world_to_pixel(q))
    }

    /// Whether a sketch point `q` grabs the picture on screen: it lies inside the image, within
    /// the edge margin, or near one of the nine anchors, with `per_pixel` millimetres per screen
    /// pixel. Rotation is respected through [`Self::world_to_pixel`].
    pub fn captures_world(&self, q: [f64; 2], per_pixel: f64) -> bool {
        if self.contains_world(q) {
            return true;
        }
        if !per_pixel.is_finite() || per_pixel <= 0.0 {
            return false;
        }
        let px = self.world_to_pixel(q);
        let edge = DRAG_EDGE_MARGIN_PX * per_pixel / self.scale;
        let (w, h) = (f64::from(self.width_px), f64::from(self.height_px));
        if px[0] >= -edge && px[0] <= w + edge && px[1] >= -edge && px[1] <= h + edge {
            return true;
        }
        let radius = DRAG_ANCHOR_RADIUS_PX * per_pixel;
        self.anchor_points_world().iter().any(|a| libm::hypot(a[0] - q[0], a[1] - q[1]) <= radius)
    }

    /// The four corners in picture pixels: top-left, top-right, bottom-right, bottom-left.
    pub fn corner_pixels(&self) -> [[f64; 2]; 4] {
        let (w, h) = (f64::from(self.width_px), f64::from(self.height_px));
        [[0.0, 0.0], [w, 0.0], [w, h], [0.0, h]]
    }

    /// The nine anchor points in picture pixels: four corners, then four side midpoints, then
    /// the centre.
    pub fn anchor_points_pixels(&self) -> [[f64; 2]; 9] {
        let (w, h) = (f64::from(self.width_px), f64::from(self.height_px));
        [[0.0, 0.0], [w, 0.0], [w, h], [0.0, h], [0.5 * w, 0.0], [w, 0.5 * h], [0.5 * w, h], [0.0, 0.5 * h], [0.5 * w, 0.5 * h]]
    }

    /// The nine anchor points in sketch millimetres.
    pub fn anchor_points_world(&self) -> [[f64; 2]; 9] {
        self.anchor_points_pixels().map(|p| self.pixel_to_world(p))
    }

    /// The same underlay with a new width in millimetres; proportions stay.
    pub fn with_width_mm(&self, width_mm: f64) -> Result<Self, String> {
        if !width_mm.is_finite() || width_mm <= 0.0 {
            return Err("underlay: width must be a positive number".into());
        }
        let mut out = self.clone();
        out.scale = width_mm / f64::from(self.width_px);
        out.validate()
    }

    /// The same underlay with another rotation, in degrees counterclockwise.
    pub fn with_rotation_deg(&self, degrees: f64) -> Result<Self, String> {
        let mut out = self.clone();
        out.rotation_deg = degrees;
        out.validate()
    }

    /// The same underlay with opacity from a percentage 0..100.
    pub fn with_opacity_percent(&self, percent: f64) -> Result<Self, String> {
        let mut out = self.clone();
        out.opacity = percent / 100.0;
        out.validate()
    }

    /// The same underlay shifted so anchor `anchor` (`0..9`, see [`Self::anchor_points_pixels`])
    /// lands exactly at `target`.
    pub fn shifted_to_anchor(&self, anchor: usize, target: [f64; 2]) -> Self {
        let anchors = self.anchor_points_world();
        let p = anchors[anchor.min(anchors.len() - 1)];
        let mut out = self.clone();
        out.center = [self.center[0] + target[0] - p[0], self.center[1] + target[1] - p[1]];
        out
    }

    /// The same underlay uniformly scaled to a known distance between two picture pixels:
    /// the scale becomes `distance_mm / pixel_distance`, the rotation stays and the first point
    /// remains where it was in the sketch.
    pub fn scaled_by_two_points(&self, first_px: [f64; 2], second_px: [f64; 2], distance_mm: f64) -> Result<Self, String> {
        if !distance_mm.is_finite() || distance_mm <= 0.0 {
            return Err("underlay: distance must be a positive number".into());
        }
        let pixel_distance = libm::hypot(second_px[0] - first_px[0], second_px[1] - first_px[1]);
        if !pixel_distance.is_finite() || pixel_distance <= 0.0 {
            return Err("underlay: the two points must be different".into());
        }
        let new_scale = distance_mm / pixel_distance;
        let k = new_scale / self.scale;
        let (s, c) = self.sincos();
        let local = [(first_px[0] - 0.5 * f64::from(self.width_px)) * self.scale, (0.5 * f64::from(self.height_px) - first_px[1]) * self.scale];
        let rotated = [c * local[0] - s * local[1], s * local[0] + c * local[1]];
        let mut out = self.clone();
        out.scale = new_scale;
        out.center = [self.center[0] + (1.0 - k) * rotated[0], self.center[1] + (1.0 - k) * rotated[1]];
        out.validate()
    }
}

/// The commit parameters of `edit_metadata` for sketch feature `feature`: set `underlay`, or
/// remove it.
pub fn edit_metadata_params(feature: &str, cfg: Option<&Underlay>) -> Json {
    match cfg {
        Some(c) => {
            let mut set = serde_json::Map::new();
            set.insert(KEY.into(), c.to_json());
            json!({"target": "feature", "name": feature, "set": Json::Object(set)})
        }
        None => json!({"target": "feature", "name": feature, "remove": [KEY]}),
    }
}

/// Why an underlay is not shown, or why an interaction was refused. The window formats it in
/// its language.
#[derive(Clone, Debug, PartialEq)]
pub enum UnderlayError {
    Invalid(String),
    Missing(String),
    Broken(String),
    ClickCorner,
    NoTarget,
    ClickImage,
    BadDistance,
}

impl UnderlayError {
    /// A clear message in the window's language (English default at the call site).
    pub fn text(&self, i18n: &I18n) -> String {
        match self {
            Self::Invalid(why) => i18n.f("underlay-invalid", "Underlay is invalid: { $error }", &[("error", why)]),
            Self::Missing(path) => i18n.f("underlay-missing", "Underlay file not found: { $path }", &[("path", path)]),
            Self::Broken(why) => i18n.f("underlay-broken", "Underlay file cannot be read: { $error }", &[("error", why)]),
            Self::ClickCorner => i18n.t("underlay-click-corner", "Click a corner, side midpoint or centre of the underlay").into(),
            Self::NoTarget => i18n.t("underlay-no-target", "No sketch snap under the cursor").into(),
            Self::ClickImage => i18n.t("underlay-click-image", "Click the underlay to mark a point").into(),
            Self::BadDistance => i18n.t("underlay-bad-distance", "Enter a positive distance between two different points").into(),
        }
    }
}

/// A snap found for an underlay edge point or corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SnapHit {
    pub at: [f64; 2],
    pub kind: SnapKind,
    pub distance: f64,
}

/// Which kind of sketch snap was hit (geometry before the grid).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapKind {
    Point,
    Middle,
    Curve,
    Grid,
}

fn closest_on_segment(a: [f64; 2], b: [f64; 2], q: [f64; 2]) -> ([f64; 2], f64) {
    let d = [b[0] - a[0], b[1] - a[1]];
    let len2 = d[0] * d[0] + d[1] * d[1];
    let p = if len2 == 0.0 {
        a
    } else {
        let t = ((q[0] - a[0]) * d[0] + (q[1] - a[1]) * d[1]) / len2;
        let t = t.clamp(0.0, 1.0);
        [a[0] + t * d[0], a[1] + t * d[1]]
    };
    (p, libm::hypot(q[0] - p[0], q[1] - p[1]))
}

/// The nearest sketch snap to `point`: a point or a middle first, then a point on a curve, then
/// a grid knot when the grid is on. Tolerances are in sketch millimetres.
pub fn snap_point(
    point: [f64; 2],
    points: &[[f64; 2]],
    middles: &[[f64; 2]],
    curves: &[Vec<[f64; 2]>],
    grid: Option<(f64, f64)>,
    point_tol: f64,
    curve_tol: f64,
) -> Option<SnapHit> {
    let mut best: Option<SnapHit> = None;
    for (list, kind) in [(points, SnapKind::Point), (middles, SnapKind::Middle)] {
        for &p in list {
            let d = libm::hypot(p[0] - point[0], p[1] - point[1]);
            if d <= point_tol && best.as_ref().is_none_or(|b| d < b.distance) {
                best = Some(SnapHit { at: p, kind, distance: d });
            }
        }
    }
    if best.is_some() {
        return best;
    }
    for curve in curves {
        for seg in curve.windows(2) {
            let (p, d) = closest_on_segment(seg[0], seg[1], point);
            if d <= curve_tol && best.as_ref().is_none_or(|b| d < b.distance) {
                best = Some(SnapHit { at: p, kind: SnapKind::Curve, distance: d });
            }
        }
    }
    if best.is_some() {
        return best;
    }
    let (step, tol) = grid?;
    if step.is_finite() && step > 0.0 {
        let at = [(point[0] / step).round() * step, (point[1] / step).round() * step];
        let d = libm::hypot(at[0] - point[0], at[1] - point[1]);
        if d <= tol {
            best = Some(SnapHit { at, kind: SnapKind::Grid, distance: d });
        }
    }
    best
}

// --- paths ----------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
enum Root {
    Relative,
    Unix,
    /// A drive letter with its colon, as `C:`.
    Drive(String),
    /// A UNC server and share, as `server\share`.
    Unc(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LexPath {
    root: Root,
    parts: Vec<String>,
    windows: bool,
}

impl LexPath {
    /// Parses and lexically normalizes a path written with either `/` or `\` separators; the
    /// `\?\` verbatim prefix is removed.
    fn parse(input: &str) -> Self {
        let mut s = input;
        let mut windows = s.contains('\\');
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return Self::from_unc(rest, true);
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            windows = true;
            s = rest;
        }
        if let Some(rest) = s.strip_prefix(r"\\") {
            return Self::from_unc(rest, true);
        }
        if let Some(rest) = s.strip_prefix("//")
            && rest.split(['/', '\\']).filter(|p| !p.is_empty()).take(2).count() == 2
        {
            return Self::from_unc(rest, windows);
        }
        let mut root = Root::Relative;
        let mut rest = s;
        if let Some(stripped) = rest.strip_prefix('/') {
            root = Root::Unix;
            rest = stripped;
        } else if let Some(stripped) = rest.strip_prefix('\\') {
            root = Root::Unix;
            rest = stripped;
        } else if let Some((drive, tail)) = split_drive(rest) {
            root = Root::Drive(drive);
            windows = true;
            rest = tail;
        }
        let mut parts: Vec<String> = Vec::new();
        for part in rest.split(['/', '\\']) {
            if part.is_empty() || part == "." {
                continue;
            }
            if part == ".." {
                if matches!(parts.last().map(String::as_str), Some(last) if last != "..") {
                    parts.pop();
                } else if matches!(root, Root::Relative) {
                    parts.push("..".into());
                }
            } else {
                parts.push(part.to_string());
            }
        }
        Self { root, parts, windows }
    }

    fn from_unc(tail: &str, windows: bool) -> Self {
        let parts: Vec<String> = tail.split(['/', '\\']).filter(|p| !p.is_empty()).map(str::to_string).collect();
        let (root, rest) =
            if parts.len() >= 2 { (Root::Unc(format!("{}\\{}", parts[0], parts[1])), parts[2..].to_vec()) } else { (Root::Relative, parts) };
        let mut out = Self { root, parts: Vec::new(), windows };
        for part in rest {
            if part == "." {
                continue;
            }
            if part == ".." {
                if out.parts.last().is_some_and(|last| last != "..") {
                    out.parts.pop();
                } else if matches!(out.root, Root::Relative) {
                    out.parts.push(part);
                }
            } else {
                out.parts.push(part);
            }
        }
        out
    }

    fn render(&self) -> String {
        let sep = if self.windows { '\\' } else { '/' };
        let joined = self.parts.join(&sep.to_string());
        match &self.root {
            Root::Relative => {
                if joined.is_empty() {
                    ".".into()
                } else {
                    joined
                }
            }
            Root::Unix => {
                if joined.is_empty() {
                    "/".into()
                } else {
                    format!("/{joined}")
                }
            }
            Root::Drive(d) => {
                let ssep = if self.windows { '\\' } else { '/' };
                if joined.is_empty() { format!("{d}{ssep}") } else { format!("{d}{ssep}{joined}") }
            }
            Root::Unc(server_share) => {
                let prefix = if self.windows { "\\\\" } else { "//" };
                let shown = if self.windows { server_share.replace('/', "\\") } else { server_share.replace('\\', "/") };
                if joined.is_empty() { format!("{prefix}{shown}") } else { format!("{prefix}{shown}{sep}{joined}") }
            }
        }
    }

    fn is_absolute(&self) -> bool {
        !matches!(self.root, Root::Relative)
    }
}

fn split_drive(s: &str) -> Option<(String, &str)> {
    let bytes = s.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let rest = &s[2..];
        let rest = rest.strip_prefix('/').or_else(|| rest.strip_prefix('\\')).unwrap_or(rest);
        return Some((s[..2].to_string(), rest));
    }
    None
}

fn same_root(a: &Root, b: &Root) -> bool {
    match (a, b) {
        (Root::Relative, Root::Relative) | (Root::Unix, Root::Unix) => true,
        (Root::Drive(x), Root::Drive(y)) => x.eq_ignore_ascii_case(y),
        (Root::Unc(x), Root::Unc(y)) => x.eq_ignore_ascii_case(y),
        _ => false,
    }
}

fn same_part(a: &str, b: &str, windows: bool) -> bool {
    if windows { a.eq_ignore_ascii_case(b) } else { a == b }
}

/// A relative path from directory `base` to `target` written with `/`, or None when they have
/// different roots (drives, UNC shares, or one relative and one absolute). No filesystem access.
pub fn relative_path(target: &Path, base: &Path) -> Option<String> {
    let t = LexPath::parse(&target.to_string_lossy());
    let b = LexPath::parse(&base.to_string_lossy());
    if !same_root(&t.root, &b.root) {
        return None;
    }
    let windows = t.windows || b.windows;
    let mut common = 0;
    while common < t.parts.len() && common < b.parts.len() && same_part(&t.parts[common], &b.parts[common], windows) {
        common += 1;
    }
    let mut out: Vec<String> = Vec::new();
    for _ in common..b.parts.len() {
        out.push("..".into());
    }
    out.extend(t.parts[common..].iter().cloned());
    if out.is_empty() { Some(".".into()) } else { Some(out.join("/")) }
}

/// `path` made absolute lexically when it already has a root (a Windows drive or UNC path on
/// another OS stays as it is), else through the working directory.
fn absolute_string(path: &Path) -> String {
    let text = path.to_string_lossy();
    let lex = LexPath::parse(&text);
    if lex.is_absolute() {
        return lex.render();
    }
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    LexPath::parse(&absolute.to_string_lossy()).render()
}

/// Resolves a stored underlay path against the model file: an absolute path is normalized and
/// kept; a relative one is joined to the model file's folder with `..` applied.
pub fn resolve_path(stored: &str, model_file: Option<&Path>) -> Result<PathBuf, String> {
    if stored.trim().is_empty() {
        return Err("underlay: `file` is missing".into());
    }
    let p = LexPath::parse(stored);
    if p.is_absolute() {
        return Ok(PathBuf::from(p.render()));
    }
    let model = model_file.ok_or_else(|| format!("`{stored}` is relative and the model has no file path"))?;
    let mut base = LexPath::parse(&absolute_string(model));
    if !base.is_absolute() {
        return Err(format!("model path `{}` is not absolute", model.display()));
    }
    base.parts.pop();
    for part in p.parts {
        if part == ".." {
            base.parts.pop();
        } else if part != "." {
            base.parts.push(part);
        }
    }
    Ok(PathBuf::from(base.render()))
}

/// The path stored for a chosen picture: relative to the model file's folder when the model is
/// saved and both share a root, else the normalized absolute path.
pub fn store_file_path(chosen: &Path, model_file: Option<&Path>) -> String {
    let absolute = PathBuf::from(absolute_string(chosen));
    if let Some(model) = model_file {
        let mut base = LexPath::parse(&absolute_string(model));
        if base.parts.pop().is_some() {
            let parent = PathBuf::from(base.render());
            if let Some(rel) = relative_path(&absolute, &parent) {
                return rel;
            }
        }
    }
    LexPath::parse(&absolute.to_string_lossy()).render()
}

/// Lexically normalizes a path without touching the filesystem (as stored in JSON).
pub fn normalize_path_text(path: &Path) -> String {
    LexPath::parse(&path.to_string_lossy()).render()
}

// --- images ---------------------------------------------------------------------------------

/// A decoded picture ready for the GPU.
pub struct ImageData {
    pub size: [u32; 2],
    pub image: Arc<egui::ColorImage>,
}

/// Reads and decodes a PNG or JPEG file.
pub fn decode_file(path: &Path) -> Result<ImageData, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read `{}`: {e}", path.display()))?;
    decode_bytes(&bytes)
}

/// Decodes PNG or JPEG bytes; unsupported formats and broken files give a clear message.
pub fn decode_bytes(bytes: &[u8]) -> Result<ImageData, String> {
    const PNG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if bytes.starts_with(&PNG) {
        decode_png(bytes)
    } else if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        decode_jpeg(bytes)
    } else {
        Err("unsupported image format (PNG or JPEG expected)".into())
    }
}

fn decode_png(bytes: &[u8]) -> Result<ImageData, String> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|e| format!("PNG: {e}"))?;
    let mut buf = vec![0; reader.output_buffer_size().ok_or_else(|| "PNG: no output buffer".to_string())?];
    let info = reader.next_frame(&mut buf).map_err(|e| format!("PNG: {e}"))?;
    let data = &buf[..info.buffer_size()];
    let count = (info.width as usize) * (info.height as usize);
    let mut rgba = Vec::with_capacity(count * 4);
    match info.color_type {
        png::ColorType::Rgb => {
            for px in data.as_chunks::<3>().0 {
                rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
        }
        png::ColorType::Rgba => rgba.extend_from_slice(data),
        png::ColorType::Grayscale => {
            for &g in data.iter().take(count) {
                rgba.extend_from_slice(&[g, g, g, 255]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for px in data.as_chunks::<2>().0.iter().take(count) {
                rgba.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
            }
        }
        png::ColorType::Indexed => return Err("PNG: indexed image was not expanded".into()),
    }
    if rgba.len() != count * 4 {
        return Err(format!("PNG: expected {} pixels, got {} bytes", count, data.len()));
    }
    let size = [info.width, info.height];
    let image = egui::ColorImage::from_rgba_unmultiplied([info.width as usize, info.height as usize], &rgba);
    Ok(ImageData { size, image: Arc::new(image) })
}

fn decode_jpeg(bytes: &[u8]) -> Result<ImageData, String> {
    let mut decoder = zune_jpeg::JpegDecoder::new(std::io::Cursor::new(bytes));
    let pixels = decoder.decode().map_err(|e| format!("JPEG: {e}"))?;
    let (w, h) = decoder.dimensions().ok_or_else(|| "JPEG: no dimensions".to_string())?;
    let count = w * h;
    let mut rgba = Vec::with_capacity(count * 4);
    match pixels.len() / count.max(1) {
        4 => rgba.extend_from_slice(&pixels[..count * 4]),
        3 => {
            for px in pixels.as_chunks::<3>().0.iter().take(count) {
                rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
        }
        1 => {
            for &g in pixels.iter().take(count) {
                rgba.extend_from_slice(&[g, g, g, 255]);
            }
        }
        other => return Err(format!("JPEG: unsupported {other}-channel output")),
    }
    let size = [w as u32, h as u32];
    let image = egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba);
    Ok(ImageData { size, image: Arc::new(image) })
}

// --- state and interaction ------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
struct ImageKey {
    path: PathBuf,
    modified: Option<std::time::SystemTime>,
    len: u64,
    width: u32,
    height: u32,
}

fn image_key(path: &Path, width: u32, height: u32) -> ImageKey {
    let (modified, len) = std::fs::metadata(path).map_or((None, 0), |m| (m.modified().ok(), m.len()));
    ImageKey { path: path.to_path_buf(), modified, len, width, height }
}

#[derive(Clone)]
struct Decoded {
    key: ImageKey,
    image: Arc<egui::ColorImage>,
}

struct TextureCache {
    key: ImageKey,
    handle: egui::TextureHandle,
}

/// What the window is doing with the underlay right now: placing a two-point scale, attaching
/// an anchor point, or dragging it.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Mode {
    #[default]
    None,
    TwoPoint {
        first: Option<[f64; 2]>,
        second: Option<[f64; 2]>,
        hover: Option<[f64; 2]>,
        text: String,
        error: Option<UnderlayError>,
    },
    AttachPoint {
        anchor: Option<usize>,
        error: Option<UnderlayError>,
    },
}

struct Drag {
    start: Underlay,
    grab: [f64; 2],
}

/// The underlay of the sketch being edited: its validated metadata, loaded picture and texture,
/// a live preview during a drag, and the active interaction mode.
pub struct UnderlayState {
    /// Whether the feature metadata names an underlay at all (even one that is invalid).
    pub present: bool,
    /// The last decoded metadata configuration (valid only when `diagnostic` is None).
    pub config: Option<Underlay>,
    pub resolved: Option<PathBuf>,
    pub diagnostic: Option<UnderlayError>,
    /// A message from the last action (insert error, no snap, ...).
    pub message: Option<UnderlayError>,
    pub mode: Mode,
    pub preview: Option<Underlay>,
    pub snap_marker: Option<[f64; 2]>,
    /// Draft values while a numeric field is dragged or typed; committed on release/blur.
    pub draft_width: Option<f64>,
    pub draft_rotation: Option<f64>,
    pub draft_opacity: Option<f64>,
    drag: Option<Drag>,
    decoded: Option<Decoded>,
    texture: RefCell<Option<TextureCache>>,
}

impl Default for UnderlayState {
    fn default() -> Self {
        Self {
            present: false,
            config: None,
            resolved: None,
            diagnostic: None,
            message: None,
            mode: Mode::None,
            preview: None,
            snap_marker: None,
            draft_width: None,
            draft_rotation: None,
            draft_opacity: None,
            drag: None,
            decoded: None,
            texture: RefCell::new(None),
        }
    }
}

impl UnderlayState {
    /// The underlay as shown now: a preview while dragging or hovering a snap, else committed.
    pub fn effective(&self) -> Option<&Underlay> {
        self.preview.as_ref().or(self.config.as_ref())
    }

    /// Whether a picture is decoded and drawable without a diagnostic.
    fn drawable(&self) -> bool {
        self.decoded.is_some() && self.diagnostic.is_none() && self.config.is_some()
    }

    fn clear(&mut self) {
        self.present = false;
        self.config = None;
        self.resolved = None;
        self.diagnostic = None;
        self.message = None;
        self.mode = Mode::None;
        self.preview = None;
        self.snap_marker = None;
        self.draft_width = None;
        self.draft_rotation = None;
        self.draft_opacity = None;
        self.drag = None;
        self.decoded = None;
        self.texture.replace(None);
    }

    /// Applies the metadata value of the sketch feature (`None` when there is no underlay) and
    /// the model's file path. Invalid metadata or a missing/broken file becomes a diagnostic; the
    /// model itself still opens.
    pub fn sync(&mut self, raw: Option<&Json>, model_file: Option<&Path>) {
        let present = match raw {
            None | Some(Json::Null) => false,
            Some(_) => true,
        };
        if !present {
            self.clear();
            return;
        }
        self.present = true;
        let parsed = match raw.map(Underlay::parse) {
            Some(Ok(cfg)) => cfg,
            Some(Err(e)) => {
                self.config = None;
                self.resolved = None;
                self.diagnostic = Some(UnderlayError::Invalid(e));
                self.decoded = None;
                self.mode = Mode::None;
                self.preview = None;
                self.drag = None;
                self.texture.replace(None);
                return;
            }
            None => return,
        };
        self.config = Some(parsed.clone());
        let resolved = match resolve_path(&parsed.file, model_file) {
            Ok(path) => path,
            Err(e) => {
                self.resolved = None;
                self.diagnostic = Some(UnderlayError::Invalid(e));
                self.decoded = None;
                self.texture.replace(None);
                return;
            }
        };
        self.resolved = Some(resolved.clone());
        let meta = match std::fs::metadata(&resolved) {
            Ok(meta) if meta.is_file() => meta,
            Ok(_) | Err(_) => {
                self.diagnostic = Some(UnderlayError::Missing(normalize_path_text(&resolved)));
                self.decoded = None;
                self.texture.replace(None);
                return;
            }
        };
        let key =
            ImageKey { path: resolved.clone(), modified: meta.modified().ok(), len: meta.len(), width: parsed.width_px, height: parsed.height_px };
        if self.decoded.as_ref().is_some_and(|d| d.key == key) {
            self.diagnostic = None;
            return;
        }
        match decode_file(&resolved) {
            Ok(image) => {
                if image.size != [parsed.width_px, parsed.height_px] {
                    self.diagnostic = Some(UnderlayError::Broken(format!(
                        "image is {} × {}, but the underlay says {} × {}",
                        image.size[0], image.size[1], parsed.width_px, parsed.height_px
                    )));
                    self.decoded = None;
                    self.texture.replace(None);
                } else {
                    self.decoded = Some(Decoded { key: key.clone(), image: image.image });
                    self.diagnostic = None;
                    if self.texture.borrow().as_ref().is_some_and(|t| t.key != key) {
                        self.texture.replace(None);
                    }
                }
            }
            Err(e) => {
                self.diagnostic = Some(UnderlayError::Broken(e));
                self.decoded = None;
                self.texture.replace(None);
            }
        }
    }

    /// Installs a freshly decoded picture (insertion): no re-decode until the file changes.
    pub fn set_loaded(&mut self, cfg: Underlay, resolved: PathBuf, image: ImageData) {
        let key = image_key(&resolved, cfg.width_px, cfg.height_px);
        self.present = true;
        self.config = Some(cfg);
        self.resolved = Some(resolved);
        self.diagnostic = None;
        self.message = None;
        self.preview = None;
        self.mode = Mode::None;
        self.snap_marker = None;
        self.decoded = Some(Decoded { key, image: image.image });
        self.texture.replace(None);
    }

    fn commit(&mut self, cfg: Underlay) {
        self.present = true;
        self.config = Some(cfg);
        self.preview = None;
        self.message = None;
    }

    fn texture_id(&self, ctx: &egui::Context) -> Option<egui::TextureId> {
        let decoded = self.decoded.as_ref()?;
        let mut cache = self.texture.borrow_mut();
        if cache.as_ref().is_none_or(|t| t.key != decoded.key) {
            let handle = ctx.load_texture("datum_underlay", (*decoded.image).clone(), egui::TextureOptions::LINEAR);
            *cache = Some(TextureCache { key: decoded.key.clone(), handle });
        }
        cache.as_ref().map(|t| t.handle.id())
    }

    /// Draws the picture in the sketch plane under the grid and the geometry, clipped to `rect`.
    pub fn paint(&self, painter: &egui::Painter, rect: egui::Rect, camera: &SketchCamera, _palette: &Palette) {
        if !self.drawable() {
            return;
        }
        let Some(cfg) = self.effective() else { return };
        if !cfg.visible || cfg.opacity <= 0.0 {
            return;
        }
        let Some(texture) = self.texture_id(painter.ctx()) else { return };
        let height = f64::from(rect.height());
        let corners = cfg.corner_pixels();
        let uvs = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let alpha = (cfg.opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
        let color = egui::Color32::from_white_alpha(alpha);
        let mut mesh = egui::Mesh::with_texture(texture);
        for (px, uv) in corners.iter().zip(uvs) {
            let world = cfg.pixel_to_world(*px);
            let (x, y) = camera.offset(world, height);
            let pos = rect.center() + egui::vec2(x as f32, y as f32);
            mesh.vertices.push(egui::epaint::Vertex { pos, uv: egui::pos2(uv[0] as f32, uv[1] as f32), color });
        }
        mesh.indices.extend([0, 1, 2, 0, 2, 3]);
        let clip = rect.intersect(painter.clip_rect());
        painter.with_clip_rect(clip).add(egui::Shape::mesh(mesh));
    }

    /// Draws the anchor handles, two-point markers, attach anchor and snap marker above the sketch.
    pub fn paint_markers(&self, painter: &egui::Painter, rect: egui::Rect, camera: &SketchCamera, palette: &Palette, select_tool: bool) {
        if !self.drawable() {
            return;
        }
        let Some(cfg) = self.effective() else { return };
        if !cfg.visible {
            return;
        }
        let height = f64::from(rect.height());
        let screen = |w: [f64; 2]| {
            let (x, y) = camera.offset(w, height);
            rect.center() + egui::vec2(x as f32, y as f32)
        };
        let painter = painter.with_clip_rect(rect.intersect(painter.clip_rect()));
        let mode_active = !matches!(self.mode, Mode::None);
        let show_handles = mode_active || self.drag.is_some() || (select_tool && !cfg.locked);
        if show_handles {
            let pts: Vec<egui::Pos2> = cfg.corner_pixels().iter().map(|p| screen(cfg.pixel_to_world(*p))).collect();
            painter.add(egui::Shape::closed_line(pts, egui::Stroke::new(1.0, palette.name)));
            for (i, anchor) in cfg.anchor_points_pixels().iter().enumerate() {
                let at = screen(cfg.pixel_to_world(*anchor));
                let r = if i == 8 {
                    5.0
                } else if i < 4 {
                    4.5
                } else {
                    4.0
                };
                painter.circle_filled(at, r, palette.selected);
                painter.circle_stroke(at, r, egui::Stroke::new(1.0, palette.background_color));
                if i == 8 {
                    painter.circle_stroke(at, r + 2.0, egui::Stroke::new(1.0, palette.selected));
                }
            }
        }
        match &self.mode {
            Mode::TwoPoint { first, second, hover, .. } => {
                let marker = |px: [f64; 2], colour: egui::Color32| {
                    let at = screen(cfg.pixel_to_world(px));
                    painter.circle_filled(at, 5.0, colour);
                    painter.circle_stroke(at, 5.0, egui::Stroke::new(1.5, palette.background_color));
                };
                if let (Some(a), Some(b)) = (first.as_ref(), hover.as_ref().or(second.as_ref())) {
                    let p = screen(cfg.pixel_to_world(*a));
                    let q = screen(cfg.pixel_to_world(*b));
                    painter.line_segment([p, q], egui::Stroke::new(1.2, palette.selected));
                }
                if let Some(px) = first {
                    marker(*px, palette.selected);
                }
                if let Some(px) = second {
                    marker(*px, palette.selected);
                } else if let Some(px) = hover {
                    marker(*px, palette.draft);
                }
            }
            Mode::AttachPoint { anchor: Some(a), .. } => {
                let at = screen(cfg.pixel_to_world(cfg.anchor_points_pixels()[(*a).min(8)]));
                painter.circle_filled(at, 5.0, palette.selected);
                painter.circle_stroke(at, 5.0, egui::Stroke::new(1.5, palette.background_color));
            }
            _ => {}
        }
        if let Some(target) = self.snap_marker {
            let at = screen(target);
            let stroke = egui::Stroke::new(2.0, palette.grid_snap);
            painter.circle_stroke(at, 7.0, stroke);
            painter.line_segment([at - egui::vec2(10.0, 0.0), at + egui::vec2(10.0, 0.0)], egui::Stroke::new(1.5, palette.grid_snap));
            painter.line_segment([at - egui::vec2(0.0, 10.0), at + egui::vec2(0.0, 10.0)], egui::Stroke::new(1.5, palette.grid_snap));
        }
    }
}

/// A scale chosen when an underlay is inserted: 60 % of the view's height or width, whichever is
/// smaller, so the picture shows at once.
pub fn initial_scale(size: [u32; 2], camera: &SketchCamera, aspect: f64) -> f64 {
    let half_h = camera.half_height.max(1e-6);
    let height_mm = 1.2 * half_h;
    let width_mm = 1.2 * half_h * aspect.max(0.01);
    let by_h = height_mm / f64::from(size[1].max(1));
    let by_w = width_mm / f64::from(size[0].max(1));
    by_h.min(by_w).max(1e-9)
}

/// What an underlay point may snap to in the open sketch.
struct SnapGeometry {
    points: Vec<[f64; 2]>,
    middles: Vec<[f64; 2]>,
    curves: Vec<Vec<[f64; 2]>>,
    grid: Option<f64>,
}

impl SketchEdit {
    /// Reads the underlay from the feature's current metadata and the model's file path.
    pub fn sync_underlay(&mut self) {
        if self.underlay.drag.is_some() {
            return;
        }
        let raw = self.json.get("metadata").and_then(|m| m.get(KEY));
        let model = self.model_path.clone();
        self.underlay.sync(raw, model.as_deref().map(Path::new));
    }

    /// Takes the model's file path (for relative underlay pictures) and syncs the underlay.
    pub fn set_model_path(&mut self, path: Option<&Path>) {
        self.model_path = path.map(Path::to_path_buf);
        self.sync_underlay();
    }

    /// The geometry a snap of an underlay point may land on: points, curve middles, curves and
    /// the grid step when its mode is on.
    fn underlay_snap_geometry(&self, height: f64) -> SnapGeometry {
        let Ok(p) = &self.placed else {
            return SnapGeometry { points: Vec::new(), middles: Vec::new(), curves: Vec::new(), grid: None };
        };
        let points: Vec<[f64; 2]> = p.solved.points.values().map(|v| [v.x, v.y]).collect();
        let mut middles = Vec::new();
        let mut curves = Vec::new();
        for n in p.lines.keys().chain(p.arcs.keys()).chain(p.circles.keys()).chain(p.ellipses.keys()) {
            if let Some(m) = Self::middle(p, n) {
                middles.push(m);
            }
            if let Some(pts) = Self::curve_points(p, n) {
                curves.push(pts);
            }
        }
        let grid = if self.grid.enabled && self.grid.snap {
            Some(crate::sketch::grid_level(self.grid.step_mm, self.camera.per_pixel(height)))
        } else {
            None
        };
        SnapGeometry { points, middles, curves, grid }
    }

    fn underlay_snap_world(&self, world: [f64; 2], height: f64) -> Option<SnapHit> {
        let geo = self.underlay_snap_geometry(height);
        let per_pixel = self.camera.per_pixel(height);
        let point_tol = SNAP_POINT * per_pixel;
        let curve_tol = SNAP_CURVE * per_pixel;
        snap_point(world, &geo.points, &geo.middles, &geo.curves, geo.grid.map(|s| (s, point_tol)), point_tol, curve_tol)
    }

    /// Starts the two-point scale mode: clicks on the picture, then a known distance.
    pub fn underlay_start_two_point(&mut self) {
        if self.underlay.config.is_none() {
            return;
        }
        self.draft.take_up(crate::draw::Tool::Select);
        self.underlay.mode = Mode::TwoPoint { first: None, second: None, hover: None, text: String::new(), error: None };
        self.underlay.preview = None;
        self.underlay.snap_marker = None;
        self.underlay.message = None;
    }

    /// Starts the attach-point mode: an anchor point of the picture, then a sketch snap.
    pub fn underlay_start_attach(&mut self) {
        if self.underlay.config.is_none() {
            return;
        }
        self.draft.take_up(crate::draw::Tool::Select);
        self.underlay.mode = Mode::AttachPoint { anchor: None, error: None };
        self.underlay.preview = None;
        self.underlay.snap_marker = None;
        self.underlay.message = None;
    }

    pub fn underlay_cancel_mode(&mut self) {
        self.underlay.mode = Mode::None;
        self.underlay.preview = None;
        self.underlay.snap_marker = None;
    }

    pub fn underlay_mode_active(&self) -> bool {
        !matches!(self.underlay.mode, Mode::None)
    }

    pub fn underlay_asking(&self) -> bool {
        matches!(self.underlay.mode, Mode::TwoPoint { first: Some(_), second: Some(_), .. })
    }

    fn underlay_set_mode_error(&mut self, error: UnderlayError) {
        match &mut self.underlay.mode {
            Mode::AttachPoint { error: slot, .. } | Mode::TwoPoint { error: slot, .. } => *slot = Some(error),
            Mode::None => {}
        }
    }

    /// Updates the hover preview/markers of an active underlay mode from the cursor offset.
    pub fn underlay_mode_hover(&mut self, dx: f64, dy: f64, height: f64) {
        let world = self.camera.at(dx, dy, height);
        let Some(cfg) = self.underlay.config.clone() else { return };
        match &self.underlay.mode {
            Mode::AttachPoint { anchor: Some(a), .. } => {
                if let Some(hit) = self.underlay_snap_world(world, height) {
                    self.underlay.preview = Some(cfg.shifted_to_anchor(*a, hit.at));
                    self.underlay.snap_marker = Some(hit.at);
                } else {
                    self.underlay.preview = None;
                    self.underlay.snap_marker = None;
                }
            }
            Mode::AttachPoint { anchor: None, .. } => {
                self.underlay.preview = None;
                self.underlay.snap_marker = None;
            }
            Mode::TwoPoint { first: Some(_), second: None, .. } => {
                let px = cfg.world_to_pixel(world);
                let per_pixel = self.camera.per_pixel(height);
                let tol = ANCHOR_PICK_PX * per_pixel;
                let mut snapped = if cfg.contains_pixel(px) { Some(px) } else { None };
                let mut best = None;
                for anchor in cfg.anchor_points_pixels() {
                    let d = libm::hypot((anchor[0] - px[0]) * cfg.scale, (anchor[1] - px[1]) * cfg.scale);
                    if d <= tol && best.as_ref().is_none_or(|b: &(f64, [f64; 2])| d < b.0) {
                        best = Some((d, anchor));
                    }
                }
                if let Some((_, anchor)) = best {
                    snapped = Some(anchor);
                }
                if let Mode::TwoPoint { hover, .. } = &mut self.underlay.mode {
                    *hover = snapped;
                }
            }
            Mode::TwoPoint { .. } | Mode::None => {}
        }
    }

    /// One click in an active underlay mode; `Ok(Some(params))` sends the one `edit_metadata`
    /// change (attaching a corner, or applying the two-point distance).
    pub fn underlay_mode_click(&mut self, dx: f64, dy: f64, height: f64) -> Result<Option<Json>, UnderlayError> {
        let world = self.camera.at(dx, dy, height);
        let Some(cfg) = self.underlay.config.clone() else { return Ok(None) };
        let mode = self.underlay.mode.clone();
        match mode {
            Mode::None => Ok(None),
            Mode::AttachPoint { anchor: None, .. } => {
                let per_pixel = self.camera.per_pixel(height);
                let mut best: Option<(f64, usize)> = None;
                for (i, px) in cfg.anchor_points_pixels().iter().enumerate() {
                    let w = cfg.pixel_to_world(*px);
                    let d = libm::hypot(w[0] - world[0], w[1] - world[1]) / per_pixel;
                    if best.as_ref().is_none_or(|b| d < b.0) {
                        best = Some((d, i));
                    }
                }
                if let Some((d, i)) = best
                    && d <= ANCHOR_PICK_PX
                {
                    if let Mode::AttachPoint { anchor, error } = &mut self.underlay.mode {
                        *anchor = Some(i);
                        *error = None;
                    }
                    return Ok(None);
                }
                self.underlay_set_mode_error(UnderlayError::ClickCorner);
                Err(UnderlayError::ClickCorner)
            }
            Mode::AttachPoint { anchor: Some(a), .. } => {
                let Some(hit) = self.underlay_snap_world(world, height) else {
                    self.underlay_set_mode_error(UnderlayError::NoTarget);
                    return Err(UnderlayError::NoTarget);
                };
                let next = cfg.shifted_to_anchor(a, hit.at);
                self.underlay.commit(next.clone());
                self.underlay_cancel_mode();
                Ok(Some(edit_metadata_params(&self.feature, Some(&next))))
            }
            Mode::TwoPoint { first, second, .. } => {
                if second.is_some() {
                    return Ok(None);
                }
                let per_pixel = self.camera.per_pixel(height);
                let tol = ANCHOR_PICK_PX * per_pixel;
                let px = cfg.world_to_pixel(world);
                let mut best: Option<(f64, [f64; 2])> = None;
                for anchor in cfg.anchor_points_pixels() {
                    let aw = cfg.pixel_to_world(anchor);
                    let d = libm::hypot(aw[0] - world[0], aw[1] - world[1]);
                    if d <= tol && best.as_ref().is_none_or(|b| d < b.0) {
                        best = Some((d, anchor));
                    }
                }
                let point = match best {
                    Some((_, anchor)) => anchor,
                    None if cfg.contains_pixel(px) => px,
                    None => {
                        self.underlay_set_mode_error(UnderlayError::ClickImage);
                        return Err(UnderlayError::ClickImage);
                    }
                };
                if first.is_none() {
                    if let Mode::TwoPoint { first, hover, error, .. } = &mut self.underlay.mode {
                        *first = Some(point);
                        *hover = None;
                        *error = None;
                    }
                } else if let Mode::TwoPoint { second, error, .. } = &mut self.underlay.mode {
                    *second = Some(point);
                    *error = None;
                }
                Ok(None)
            }
        }
    }

    /// Applies the known distance of the two points marked in the two-point mode.
    pub fn underlay_apply_two_point(&mut self, text: &str) -> Result<Json, UnderlayError> {
        let Mode::TwoPoint { first: Some(first), second: Some(second), .. } = self.underlay.mode.clone() else {
            return Err(UnderlayError::BadDistance);
        };
        let Some(cfg) = self.underlay.config.clone() else { return Err(UnderlayError::BadDistance) };
        let distance = crate::number::parse(text.trim()).filter(|d| d.is_finite() && *d > 0.0);
        let Some(distance) = distance else {
            self.underlay_set_mode_error(UnderlayError::BadDistance);
            return Err(UnderlayError::BadDistance);
        };
        let next = cfg.scaled_by_two_points(first, second, distance).map_err(|_| {
            let e = UnderlayError::BadDistance;
            self.underlay_set_mode_error(e.clone());
            e
        })?;
        self.underlay.commit(next.clone());
        self.underlay_cancel_mode();
        Ok(edit_metadata_params(&self.feature, Some(&next)))
    }

    /// Whether the underlay may be dragged now (shown, unlocked, Select tool, no mode).
    pub fn underlay_draggable(&self) -> bool {
        let Some(cfg) = self.underlay.config.as_ref() else { return false };
        cfg.visible
            && !cfg.locked
            && self.underlay.drawable()
            && self.draft.tool == crate::draw::Tool::Select
            && !self.underlay_mode_active()
            && self.turned.is_none()
    }

    /// Whether a drag of the underlay is in progress.
    pub fn underlay_dragging(&self) -> bool {
        self.underlay.drag.is_some()
    }

    /// Starts dragging the underlay from `grab` (in sketch millimetres) when the point grabs the
    /// picture or its edge/anchor handles; `height` is the sketch canvas height for the screen
    /// pixel size.
    pub fn underlay_start_drag(&mut self, grab: [f64; 2], height: f64) -> bool {
        if !self.underlay_draggable() {
            return false;
        }
        let Some(cfg) = self.underlay.config.clone() else { return false };
        if !cfg.captures_world(grab, self.camera.per_pixel(height)) {
            return false;
        }
        self.underlay.preview = Some(cfg.clone());
        self.underlay.drag = Some(Drag { start: cfg, grab });
        self.underlay.snap_marker = None;
        self.underlay.message = None;
        true
    }

    /// Moves the drag preview to `world`, snapping its nearest anchor point to the nearest sketch
    /// snap when there is one.
    pub fn underlay_drag_to(&mut self, world: [f64; 2], height: f64) {
        let Some(drag) = self.underlay.drag.as_ref() else { return };
        let mut moved = drag.start.clone();
        moved.center = [drag.start.center[0] + world[0] - drag.grab[0], drag.start.center[1] + world[1] - drag.grab[1]];
        let geo = self.underlay_snap_geometry(height);
        let per_pixel = self.camera.per_pixel(height);
        let point_tol = SNAP_POINT * per_pixel;
        let curve_tol = SNAP_CURVE * per_pixel;
        let anchors = moved.anchor_points_world();
        let mut best: Option<(u8, f64, [f64; 2], SnapHit)> = None;
        for anchor in anchors.iter() {
            if let Some(hit) = snap_point(*anchor, &geo.points, &geo.middles, &geo.curves, geo.grid.map(|s| (s, point_tol)), point_tol, curve_tol) {
                let rank = match hit.kind {
                    SnapKind::Point | SnapKind::Middle => 0u8,
                    SnapKind::Curve => 1,
                    SnapKind::Grid => 2,
                };
                let better = match &best {
                    None => true,
                    Some((b_rank, b_dist, ..)) => (rank, hit.distance) < (*b_rank, *b_dist),
                };
                if better {
                    best = Some((rank, hit.distance, *anchor, hit));
                }
            }
        }
        if let Some((_, _, anchor, hit)) = best {
            moved.center = [moved.center[0] + hit.at[0] - anchor[0], moved.center[1] + hit.at[1] - anchor[1]];
            self.underlay.snap_marker = Some(hit.at);
        } else {
            self.underlay.snap_marker = None;
        }
        self.underlay.preview = Some(moved);
    }

    /// Ends the drag: commits the preview and returns the one `edit_metadata` change, if it moved.
    pub fn underlay_end_drag(&mut self) -> Option<Json> {
        let drag = self.underlay.drag.take()?;
        let preview = self.underlay.preview.take().unwrap_or_else(|| drag.start.clone());
        self.underlay.snap_marker = None;
        if preview == drag.start {
            return None;
        }
        self.underlay.commit(preview.clone());
        Some(edit_metadata_params(&self.feature, Some(&preview)))
    }

    /// Changes the width field (mm); returns the metadata change.
    pub fn underlay_set_width(&mut self, width_mm: f64) -> Result<Json, UnderlayError> {
        let cfg = self.underlay.config.clone().ok_or_else(|| UnderlayError::Invalid("no underlay".into()))?;
        let next = cfg.with_width_mm(width_mm).map_err(UnderlayError::Invalid)?;
        self.underlay.commit(next.clone());
        Ok(edit_metadata_params(&self.feature, Some(&next)))
    }

    /// Changes the rotation field (degrees counterclockwise).
    pub fn underlay_set_rotation(&mut self, degrees: f64) -> Result<Json, UnderlayError> {
        let cfg = self.underlay.config.clone().ok_or_else(|| UnderlayError::Invalid("no underlay".into()))?;
        let next = cfg.with_rotation_deg(degrees).map_err(UnderlayError::Invalid)?;
        self.underlay.commit(next.clone());
        Ok(edit_metadata_params(&self.feature, Some(&next)))
    }

    /// Changes the opacity field (percent 0..100).
    pub fn underlay_set_opacity_percent(&mut self, percent: f64) -> Result<Json, UnderlayError> {
        let cfg = self.underlay.config.clone().ok_or_else(|| UnderlayError::Invalid("no underlay".into()))?;
        let next = cfg.with_opacity_percent(percent).map_err(UnderlayError::Invalid)?;
        self.underlay.commit(next.clone());
        Ok(edit_metadata_params(&self.feature, Some(&next)))
    }

    /// Shows or hides the underlay.
    pub fn underlay_set_visible(&mut self, visible: bool) -> Result<Json, UnderlayError> {
        let mut cfg = self.underlay.config.clone().ok_or_else(|| UnderlayError::Invalid("no underlay".into()))?;
        cfg.visible = visible;
        self.underlay.commit(cfg.clone());
        Ok(edit_metadata_params(&self.feature, Some(&cfg)))
    }

    /// Locks or unlocks the underlay against dragging.
    pub fn underlay_set_locked(&mut self, locked: bool) -> Result<Json, UnderlayError> {
        let mut cfg = self.underlay.config.clone().ok_or_else(|| UnderlayError::Invalid("no underlay".into()))?;
        cfg.locked = locked;
        self.underlay.commit(cfg.clone());
        Ok(edit_metadata_params(&self.feature, Some(&cfg)))
    }

    /// Removes the underlay; returns the one `edit_metadata` change.
    pub fn underlay_remove(&mut self) -> Json {
        self.underlay.clear();
        edit_metadata_params(&self.feature, None)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    /// A tiny 4 × 3 JPEG made from a flat RGB picture (for the decoder tests).
    const JPEG_8X8: &[u8] = &[
        255, 216, 255, 224, 0, 16, 74, 70, 73, 70, 0, 1, 1, 0, 0, 1, 0, 1, 0, 0, 255, 219, 0, 67, 0, 8, 6, 6, 7, 6, 5, 8, 7, 7, 7, 9, 9, 8, 10, 12,
        20, 13, 12, 11, 11, 12, 25, 18, 19, 15, 20, 29, 26, 31, 30, 29, 26, 28, 28, 32, 36, 46, 39, 32, 34, 44, 35, 28, 28, 40, 55, 41, 44, 48, 49,
        52, 52, 52, 31, 39, 57, 61, 56, 50, 60, 46, 51, 52, 50, 255, 219, 0, 67, 1, 9, 9, 9, 12, 11, 12, 24, 13, 13, 24, 50, 33, 28, 33, 50, 50, 50,
        50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50,
        50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 255, 192, 0, 17, 8, 0, 8, 0, 8, 3, 1, 17, 0, 2, 17, 1, 3, 17, 1, 255, 196, 0, 20, 0, 1, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3, 255, 196, 0, 20, 16, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 196, 0, 20, 1, 1, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 6, 255, 196, 0, 20, 17, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 218, 0, 12, 3, 1,
        0, 2, 17, 3, 17, 0, 63, 0, 49, 163, 7, 255, 217,
    ];

    fn png_bytes(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, w, h);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            let mut data = Vec::with_capacity((w * h * 4) as usize);
            for _ in 0..(w * h) {
                data.extend_from_slice(&rgba);
            }
            writer.write_image_data(&data).unwrap();
        }
        out
    }

    fn sample() -> Underlay {
        Underlay {
            file: "scan.png".into(),
            width_px: 4,
            height_px: 2,
            scale: 0.5,
            center: [10.0, -5.0],
            rotation_deg: 30.0,
            opacity: DEFAULT_OPACITY,
            visible: true,
            locked: false,
        }
    }

    #[test]
    fn json_defaults_validate_and_reject_bad_fields() {
        let min = json!({"file": "scan.png", "width_px": 100, "height_px": 50, "scale": 0.25});
        let u = Underlay::parse(&min).unwrap();
        assert_eq!(u.opacity, DEFAULT_OPACITY);
        assert_eq!((u.visible, u.locked, u.center, u.rotation_deg), (true, false, [0.0, 0.0], 0.0));
        assert_eq!(Underlay::parse(&u.to_json()).unwrap(), u);

        for bad in [
            json!({"width_px": 10, "height_px": 10, "scale": 1}),
            json!({"file": "", "width_px": 10, "height_px": 10, "scale": 1}),
            json!({"file": "a.png", "width_px": 0, "height_px": 10, "scale": 1}),
            json!({"file": "a.png", "width_px": 10, "height_px": 10}),
            json!({"file": "a.png", "width_px": 10, "height_px": 10, "scale": -1}),
            json!({"file": "a.png", "width_px": 10, "height_px": 10, "scale": 1, "opacity": 1.5}),
            json!({"file": "a.png", "width_px": 10, "height_px": 10, "scale": 1, "center": [1]}),
            json!({"file": "a.png", "width_px": 10, "height_px": 10, "scale": 1, "extra": true}),
            json!("not an object"),
        ] {
            assert!(Underlay::parse(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn placement_rotates_scales_and_maps_back() {
        let u = sample();
        assert_eq!(u.pixel_to_world([2.0, 1.0]), u.center, "the picture's middle is its center");
        assert_eq!(u.width_mm(), 2.0);
        let px = [0.0, 0.0];
        let w = u.pixel_to_world(px);
        let back = u.world_to_pixel(w);
        assert!((back[0] - px[0]).abs() < 1e-12 && (back[1] - px[1]).abs() < 1e-12, "{back:?}");
        // Rotated 90° counterclockwise: the top-left corner is left-up of the centre before the
        // turn, down-left after it.
        let mut r = u.clone();
        r.rotation_deg = 90.0;
        r.scale = 1.0;
        r.center = [0.0, 0.0];
        // top-left local (-2, +1) -> (-1, -2)
        let tl = r.pixel_to_world([0.0, 0.0]);
        assert!((tl[0] + 1.0).abs() < 1e-12 && (tl[1] + 2.0).abs() < 1e-12, "{tl:?}");
        // The nine anchors are four corners, four side midpoints and the centre.
        let anchors = u.anchor_points_pixels();
        assert_eq!(anchors[0], [0.0, 0.0]);
        assert_eq!(anchors[2], [4.0, 2.0]);
        assert_eq!((anchors[4], anchors[6]), ([2.0, 0.0], [2.0, 2.0]));
        assert_eq!(anchors[8], [u.width_px as f64 / 2.0, u.height_px as f64 / 2.0]);
        // Shifting the centre anchor puts the centre exactly on the target and keeps the rest.
        let target = [-7.5, 12.25];
        let shifted = u.shifted_to_anchor(8, target);
        let centre = shifted.anchor_points_world()[8];
        assert!((shifted.center[0] - target[0]).abs() < 1e-12 && (shifted.center[1] - target[1]).abs() < 1e-12);
        assert!((centre[0] - target[0]).abs() < 1e-12 && (centre[1] - target[1]).abs() < 1e-12);
        assert_eq!((shifted.scale, shifted.rotation_deg), (u.scale, u.rotation_deg));
    }

    #[test]
    fn grab_zone_covers_edge_and_anchor_margins() {
        let u = sample(); // 4 × 2, 0.5 mm/px, turned 30°
        let per_pixel = 0.05; // 1 picture pixel = 10 screen pixels
        let world = |px: [f64; 2]| u.pixel_to_world(px);
        assert!(u.captures_world(world([2.0, 1.0]), per_pixel), "inside the picture");
        assert!(u.captures_world(world([2.0, -0.5]), per_pixel), "5 px outside the top edge");
        assert!(!u.captures_world(world([-2.5, 1.0]), per_pixel), "25 px outside the left edge, away from anchors");
        let corner_near = world([-1.1, 0.2]); // about 11.2 px from the top-left corner, beyond the edge margin
        assert!(!u.contains_world(corner_near));
        assert!(u.captures_world(corner_near, per_pixel), "near the corner anchor");
        assert!(!u.captures_world(world([-2.5, 1.0]), 0.0), "no screen scale, only the picture itself");
    }

    #[test]
    fn scale_by_two_points_keeps_first_point_and_rotation() {
        let u = sample();
        let first = u.pixel_to_world([1.0, 0.0]);
        let next = u.scaled_by_two_points([1.0, 0.0], [3.0, 0.0], 20.0).unwrap();
        assert!((next.scale - 10.0).abs() < 1e-12, "20 mm over 2 px: {}", next.scale);
        assert_eq!(next.rotation_deg, u.rotation_deg);
        let first_after = next.pixel_to_world([1.0, 0.0]);
        assert!((first_after[0] - first[0]).abs() < 1e-10 && (first_after[1] - first[1]).abs() < 1e-10);
        assert!(u.scaled_by_two_points([1.0, 0.0], [1.0, 0.0], 20.0).is_err(), "same points");
        assert!(u.scaled_by_two_points([1.0, 0.0], [2.0, 0.0], 0.0).is_err(), "zero distance");
        let width = u.with_width_mm(12.0).unwrap();
        assert!((width.scale - 3.0).abs() < 1e-12 && width.center == u.center && width.rotation_deg == u.rotation_deg);
        assert!(u.with_width_mm(0.0).is_err());
    }

    #[test]
    fn snap_prefers_points_and_curves_over_grid() {
        let points = [[0.0, 0.0], [10.0, 10.0]];
        let middles = [[5.0, 0.0]];
        let curves = vec![vec![[0.0, 4.0], [10.0, 4.0]]];
        let hit = snap_point([0.2, 0.1], &points, &middles, &curves, Some((1.0, 2.0)), 0.5, 0.5).unwrap();
        assert_eq!((hit.kind, hit.at), (SnapKind::Point, [0.0, 0.0]));
        let hit = snap_point([5.1, 0.2], &points, &middles, &curves, Some((1.0, 2.0)), 0.5, 0.5).unwrap();
        assert_eq!((hit.kind, hit.at), (SnapKind::Middle, [5.0, 0.0]));
        let hit = snap_point([3.3, 4.2], &points, &middles, &curves, Some((1.0, 2.0)), 0.5, 0.5).unwrap();
        assert_eq!(hit.kind, SnapKind::Curve);
        assert!((hit.at[0] - 3.3).abs() < 1e-12 && (hit.at[1] - 4.0).abs() < 1e-12);
        // Geometry wins even when a grid knot is closer.
        let hit = snap_point([0.1, 0.1], &points, &middles, &curves, Some((0.1, 2.0)), 0.5, 0.5).unwrap();
        assert_eq!(hit.kind, SnapKind::Point);
        let hit = snap_point([3.3, 8.8], &points, &middles, &curves, Some((1.0, 2.0)), 0.5, 0.5).unwrap();
        assert_eq!((hit.kind, hit.at), (SnapKind::Grid, [3.0, 9.0]));
        assert!(snap_point([30.0, 30.0], &points, &middles, &curves, None, 0.5, 0.5).is_none());
    }

    #[test]
    fn paths_normalize_on_unix_and_windows() {
        assert_eq!(normalize_path_text(Path::new("/work/models/../img/./scan.png")), "/work/img/scan.png");
        assert_eq!(normalize_path_text(Path::new(r"C:\work\models\..\img\scan.png")), r"C:\work\img\scan.png");
        assert_eq!(normalize_path_text(Path::new(r"\\?\C:\work\a\..\b")), r"C:\work\b");
        assert_eq!(normalize_path_text(Path::new(r"\\?\UNC\server\share\a\..\b")), r"\\server\share\b");
        assert_eq!(relative_path(Path::new("/work/img/scan.png"), Path::new("/work/models")), Some("../img/scan.png".into()));
        assert_eq!(relative_path(Path::new(r"C:\work\img\scan.png"), Path::new(r"C:\work\models")), Some("../img/scan.png".into()));
        assert_eq!(relative_path(Path::new(r"C:\work\models\scan.png"), Path::new(r"C:\work\models")), Some("scan.png".into()));
        assert_eq!(relative_path(Path::new(r"D:\img\scan.png"), Path::new(r"C:\work")), None, "another drive");
        assert_eq!(relative_path(Path::new(r"\\server\share\scan.png"), Path::new(r"\\server\share\models")), Some("../scan.png".into()));
        assert_eq!(relative_path(Path::new(r"\\server\other\scan.png"), Path::new(r"\\server\share")), None, "another share");
    }

    #[test]
    fn paths_resolve_relative_and_fallback_absolute() {
        let unix = resolve_path("../img/scan.png", Some(Path::new("/work/models/part.json"))).unwrap();
        assert_eq!(unix, PathBuf::from("/work/img/scan.png"));
        let win = resolve_path(r"..\img\scan.png", Some(Path::new(r"C:\work\models\part.json"))).unwrap();
        assert_eq!(win.to_string_lossy(), r"C:\work\img\scan.png");
        let abs = resolve_path(r"D:\img\..\other\scan.png", Some(Path::new(r"C:\work\models\part.json"))).unwrap();
        assert_eq!(abs.to_string_lossy(), r"D:\other\scan.png");
        assert!(resolve_path("scan.png", None).is_err());
        assert_eq!(store_file_path(Path::new("/work/img/scan.png"), Some(Path::new("/work/models/part.json"))), "../img/scan.png");
        assert_eq!(store_file_path(Path::new(r"C:\work\img\scan.png"), Some(Path::new(r"C:\work\models\part.json"))), "../img/scan.png");
        assert_eq!(
            store_file_path(Path::new(r"D:\img\scan.png"), Some(Path::new(r"C:\work\models\part.json"))),
            r"D:\img\scan.png",
            "another drive keeps the absolute path"
        );
        assert_eq!(store_file_path(Path::new("/work/img/scan.png"), None), "/work/img/scan.png");
    }

    #[test]
    fn images_decode_png_and_jpeg_and_reject_broken() {
        let png = png_bytes(4, 3, [10, 20, 30, 255]);
        let image = decode_bytes(&png).unwrap();
        assert_eq!(image.size, [4, 3]);
        assert_eq!(image.image.pixels.len(), 12);
        let jpeg = decode_bytes(JPEG_8X8).unwrap();
        assert_eq!(jpeg.size, [8, 8]);
        assert_eq!(jpeg.image.pixels.len(), 64);
        for bad in [&b""[..], b"not an image", &png[..20], &JPEG_8X8[..40]] {
            assert!(decode_bytes(bad).is_err());
        }
        let dir = std::env::temp_dir().join(format!("datum-underlay-decode-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(decode_file(&dir.join("missing.png")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn state_keeps_config_with_missing_or_broken_file_diagnostic() {
        let dir = std::env::temp_dir().join(format!("datum-underlay-state-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let missing = Underlay { file: dir.join("missing.png").display().to_string(), ..sample() };
        let mut state = UnderlayState::default();
        state.sync(Some(&missing.to_json()), None);
        assert!(state.present && state.config.is_some());
        assert!(matches!(state.diagnostic, Some(UnderlayError::Missing(_))));

        let broken_path = dir.join("broken.png");
        std::fs::write(&broken_path, b"not an image").unwrap();
        let broken = Underlay { file: broken_path.display().to_string(), ..sample() };
        state.sync(Some(&broken.to_json()), None);
        assert!(matches!(state.diagnostic, Some(UnderlayError::Broken(_))));

        let valid_path = dir.join("scan.png");
        std::fs::write(&valid_path, png_bytes(4, 3, [255, 255, 255, 255])).unwrap();
        let valid = Underlay { file: valid_path.display().to_string(), width_px: 4, height_px: 3, ..sample() };
        state.sync(Some(&valid.to_json()), None);
        assert!(state.diagnostic.is_none(), "{:?}", state.diagnostic);
        assert!(state.drawable());

        // Invalid metadata is a diagnostic and keeps the model openable.
        state.sync(Some(&json!({"file": "x.png", "width_px": 0})), None);
        assert!(state.present && state.config.is_none());
        assert!(matches!(state.diagnostic, Some(UnderlayError::Invalid(_))));
        state.sync(None, None);
        assert!(!state.present && state.config.is_none() && state.diagnostic.is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn metadata_underlay_changes_no_pdf_export() {
        let dir = std::env::temp_dir().join(format!("datum-underlay-pdf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (models, drawings) = (dir.join("models"), dir.join("drawings"));
        std::fs::create_dir_all(&models).unwrap();
        std::fs::create_dir_all(&drawings).unwrap();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let model = models.join("flange.json");
        let drawing = drawings.join("flange.drawing.json");
        std::fs::copy(root.join("tests/models/flange.json"), &model).unwrap();
        std::fs::copy(root.join("tests/drawings/flange.drawing.json"), &drawing).unwrap();
        let (first, second) = (dir.join("first.pdf"), dir.join("second.pdf"));
        mcadr_model::drawing::write_pdf_files([drawing.as_path()], None, None, &first, Default::default()).unwrap();
        // Add the underlay metadata to the sketch feature of the model file and export again.
        let mut s = mcadr_model::Session::default();
        s.execute("open", &json!({"path": model.display().to_string()})).unwrap();
        let cfg = Underlay {
            file: "scan.png".into(),
            width_px: 4,
            height_px: 3,
            scale: 0.25,
            center: [10.0, 20.0],
            rotation_deg: 45.0,
            opacity: 0.55,
            visible: true,
            locked: false,
        };
        s.execute("edit_metadata", &edit_metadata_params("outline", Some(&cfg))).unwrap();
        s.execute("save", &json!({"path": model.display().to_string()})).unwrap();
        mcadr_model::drawing::write_pdf_files([drawing.as_path()], None, None, &second, Default::default()).unwrap();
        assert_eq!(std::fs::read(&first).unwrap(), std::fs::read(&second).unwrap(), "PDF export ignores the underlay");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn metadata_underlay_changes_no_hash_and_no_dxf() {
        let mut s = mcadr_model::Session::default();
        let run = |s: &mut mcadr_model::Session, cmd: &str, p: Json| -> Json { s.execute(cmd, &p).unwrap_or_else(|e| panic!("{cmd}: {e}")) };
        let sketch = json!({
            "points": {"a": [0, 0], "b": [10, 0], "c": [10, 10], "d": [0, 10]},
            "lines": {"bottom": {"from": "a", "to": "b"}, "right": {"from": "b", "to": "c"},
                      "top": {"from": "c", "to": "d"}, "left": {"from": "d", "to": "a"}},
            "constraints": [{"type": "fix", "point": "a"}, {"type": "horizontal", "line": "bottom"},
                            {"type": "vertical", "line": "right"}, {"type": "horizontal", "line": "top"},
                            {"type": "vertical", "line": "left"}]
        });
        run(&mut s, "add", json!({"name": "outline", "op": "sketch", "sketch": sketch}));
        run(&mut s, "add", json!({"name": "plate", "op": "extrude", "mode": "new", "inputs": ["outline"], "z0": 0, "z1": 2}));
        let inspect = run(&mut s, "inspect", json!({}));
        let feature = |inspect: &Json, name: &str| inspect["features"].as_array().unwrap().iter().find(|f| f["name"] == name).unwrap().clone();
        let before = (feature(&inspect, "outline")["status"]["hash"].clone(), feature(&inspect, "plate")["status"]["hash"].clone());
        let dir = std::env::temp_dir().join(format!("datum-underlay-export-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (before_dxf, after_dxf) = (dir.join("before.dxf"), dir.join("after.dxf"));
        run(&mut s, "export_sketch_dxf", json!({"name": "outline", "path": before_dxf.display().to_string()}));

        let cfg = Underlay {
            file: "scan.png".into(),
            width_px: 100,
            height_px: 50,
            scale: 0.1,
            center: [5.0, 5.0],
            rotation_deg: 0.0,
            opacity: 0.55,
            visible: true,
            locked: false,
        };
        run(&mut s, "edit_metadata", edit_metadata_params("outline", Some(&cfg)));
        let inspect = run(&mut s, "inspect", json!({}));
        let after = (feature(&inspect, "outline")["status"]["hash"].clone(), feature(&inspect, "plate")["status"]["hash"].clone());
        assert_eq!(before, after, "underlay metadata is no geometry and changes no hash");
        assert_eq!(feature(&inspect, "outline")["metadata"]["underlay"], cfg.to_json());
        run(&mut s, "export_sketch_dxf", json!({"name": "outline", "path": after_dxf.display().to_string()}));
        assert_eq!(std::fs::read(&before_dxf).unwrap(), std::fs::read(&after_dxf).unwrap(), "DXF export ignores the underlay");
        // One change, one Undo; the underlay goes and comes back with Redo.
        run(&mut s, "undo", json!({}));
        let inspect = run(&mut s, "inspect", json!({}));
        assert!(feature(&inspect, "outline")["metadata"].get("underlay").is_none());
        run(&mut s, "redo", json!({}));
        let inspect = run(&mut s, "inspect", json!({}));
        assert_eq!(feature(&inspect, "outline")["metadata"]["underlay"], cfg.to_json());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
