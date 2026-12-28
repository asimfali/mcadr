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
/// The default 1-based page number for a PDF underlay.
pub const DEFAULT_PDF_PAGE: u32 = 1;
/// The default rasterization DPI for a PDF underlay.
pub const DEFAULT_PDF_DPI: u16 = 200;
/// Minimum allowed PDF rasterization DPI.
pub const MIN_PDF_DPI: u16 = 36;
/// Maximum allowed PDF rasterization DPI.
pub const MAX_PDF_DPI: u16 = 1200;
/// Maximum width or height in pixels for a rasterized PDF page.
const MAX_PDF_DIM_PX: f32 = 16_384.0;
/// Millimetres per PDF point (1 pt = 1/72 inch).
const PDF_PT_TO_MM: f64 = 25.4 / 72.0;

/// How far outside the picture's edge, in screen pixels, a drag may still grab the underlay.
const DRAG_EDGE_MARGIN_PX: f64 = 10.0;
/// How close to one of the nine anchors, in screen pixels, a drag may still grab the underlay.
const DRAG_ANCHOR_RADIUS_PX: f64 = 12.0;
/// How close to an anchor, in screen pixels, a click selects it in the underlay modes.
const ANCHOR_PICK_PX: f64 = 26.0;

/// The underlay as stored in `metadata.underlay` of the sketch feature. Width and height in
/// pixels are those of the decoded picture; `scale` is millimetres per pixel (positive); `center`
/// is the picture's centre in sketch millimetres; `rotation_deg` turns it counterclockwise
/// around its centre. For PDF files, `page` (1-based) and `dpi` select the rasterized page.
/// `crop` is an optional non-destructive rectangle `[x, y, w, h]` in pixels of the original image.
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dpi: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<[u32; 4]>,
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
            page: None,
            dpi: None,
            crop: None,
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
        if let Some(page) = self.page
            && page == 0
        {
            return Err("underlay: `page` must be at least 1".into());
        }
        if let Some(dpi) = self.dpi
            && !(MIN_PDF_DPI..=MAX_PDF_DPI).contains(&dpi)
        {
            return Err(format!("underlay: `dpi` must be between {MIN_PDF_DPI} and {MAX_PDF_DPI}"));
        }
        if let Some([x, y, w, h]) = self.crop
            && (w == 0 || h == 0 || x.saturating_add(w) > self.width_px || y.saturating_add(h) > self.height_px)
        {
            return Err(format!("underlay: `crop` [{x}, {y}, {w}, {h}] is empty or outside {} × {}", self.width_px, self.height_px));
        }
        Ok(self)
    }

    /// The JSON written into `metadata.underlay`.
    pub fn to_json(&self) -> Json {
        serde_json::to_value(self).unwrap_or(Json::Null)
    }

    /// Whether this underlay comes from a PDF file.
    pub fn is_pdf(&self) -> bool {
        self.page.is_some() || self.dpi.is_some() || self.file.to_ascii_lowercase().ends_with(".pdf")
    }

    /// The active rectangle `[x0, y0, x1, y1]` in full-image pixel coordinates (the crop
    /// rectangle when set, else the whole image).
    pub fn active_rect_pixels(&self) -> [f64; 4] {
        match self.crop {
            Some([x, y, w, h]) => [f64::from(x), f64::from(y), f64::from(x + w), f64::from(y + h)],
            None => [0.0, 0.0, f64::from(self.width_px), f64::from(self.height_px)],
        }
    }

    /// Width in pixels of the active (cropped) region.
    pub fn active_width_px(&self) -> u32 {
        self.crop.map_or(self.width_px, |c| c[2])
    }

    /// The active (cropped) picture's width in sketch millimetres.
    pub fn width_mm(&self) -> f64 {
        f64::from(self.active_width_px()) * self.scale
    }

    fn sincos(&self) -> (f64, f64) {
        let a = self.rotation_deg * std::f64::consts::PI / 180.0;
        libm::sincos(a)
    }

    /// A picture pixel (origin at full image's top-left, Y down) in sketch millimetres.
    pub fn pixel_to_world(&self, px: [f64; 2]) -> [f64; 2] {
        let (s, c) = self.sincos();
        let x = (px[0] - 0.5 * f64::from(self.width_px)) * self.scale;
        let y = (0.5 * f64::from(self.height_px) - px[1]) * self.scale;
        [self.center[0] + c * x - s * y, self.center[1] + s * x + c * y]
    }

    /// Sketch millimetres back to a full-image picture pixel.
    pub fn world_to_pixel(&self, q: [f64; 2]) -> [f64; 2] {
        let (s, c) = self.sincos();
        let dx = q[0] - self.center[0];
        let dy = q[1] - self.center[1];
        let x = c * dx + s * dy;
        let y = -s * dx + c * dy;
        [x / self.scale + 0.5 * f64::from(self.width_px), 0.5 * f64::from(self.height_px) - y / self.scale]
    }

    /// Whether a picture pixel lies inside the active (cropped) image.
    pub fn contains_pixel(&self, px: [f64; 2]) -> bool {
        let [x0, y0, x1, y1] = self.active_rect_pixels();
        px[0] >= x0 && px[0] <= x1 && px[1] >= y0 && px[1] <= y1
    }

    /// Whether a sketch point lies inside the active (cropped) image.
    pub fn contains_world(&self, q: [f64; 2]) -> bool {
        self.contains_pixel(self.world_to_pixel(q))
    }

    /// Whether a sketch point `q` grabs the picture on screen: it lies inside the active image,
    /// within the edge margin, or near one of the nine anchors, with `per_pixel` millimetres per
    /// screen pixel. Rotation is respected through [`Self::world_to_pixel`].
    pub fn captures_world(&self, q: [f64; 2], per_pixel: f64) -> bool {
        if self.contains_world(q) {
            return true;
        }
        if !per_pixel.is_finite() || per_pixel <= 0.0 {
            return false;
        }
        let px = self.world_to_pixel(q);
        let edge = DRAG_EDGE_MARGIN_PX * per_pixel / self.scale;
        let [x0, y0, x1, y1] = self.active_rect_pixels();
        if px[0] >= x0 - edge && px[0] <= x1 + edge && px[1] >= y0 - edge && px[1] <= y1 + edge {
            return true;
        }
        let radius = DRAG_ANCHOR_RADIUS_PX * per_pixel;
        self.anchor_points_world().iter().any(|a| libm::hypot(a[0] - q[0], a[1] - q[1]) <= radius)
    }

    /// The four corners of the full uncropped image in picture pixels.
    pub fn full_corner_pixels(&self) -> [[f64; 2]; 4] {
        let (w, h) = (f64::from(self.width_px), f64::from(self.height_px));
        [[0.0, 0.0], [w, 0.0], [w, h], [0.0, h]]
    }

    /// The four corners of the active (cropped) region in picture pixels: top-left, top-right,
    /// bottom-right, bottom-left.
    pub fn corner_pixels(&self) -> [[f64; 2]; 4] {
        let [x0, y0, x1, y1] = self.active_rect_pixels();
        [[x0, y0], [x1, y0], [x1, y1], [x0, y1]]
    }

    /// The nine anchor points of the active (cropped) region in picture pixels: four corners,
    /// then four side midpoints, then the centre.
    pub fn anchor_points_pixels(&self) -> [[f64; 2]; 9] {
        let [x0, y0, x1, y1] = self.active_rect_pixels();
        let (xm, ym) = (0.5 * (x0 + x1), 0.5 * (y0 + y1));
        [[x0, y0], [x1, y0], [x1, y1], [x0, y1], [xm, y0], [x1, ym], [xm, y1], [x0, ym], [xm, ym]]
    }

    /// The nine anchor points in sketch millimetres.
    pub fn anchor_points_world(&self) -> [[f64; 2]; 9] {
        self.anchor_points_pixels().map(|p| self.pixel_to_world(p))
    }

    /// The same underlay with a new active width in millimetres; proportions and the active
    /// centre stay fixed.
    pub fn with_width_mm(&self, width_mm: f64) -> Result<Self, String> {
        if !width_mm.is_finite() || width_mm <= 0.0 {
            return Err("underlay: width must be a positive number".into());
        }
        let old_centre = self.anchor_points_world()[8];
        let mut out = self.clone();
        out.scale = width_mm / f64::from(self.active_width_px());
        let new_centre = out.anchor_points_world()[8];
        out.center = [out.center[0] + old_centre[0] - new_centre[0], out.center[1] + old_centre[1] - new_centre[1]];
        out.validate()
    }

    /// The same underlay with a new non-destructive crop rectangle (or `None` to clear crop).
    /// All remaining pixels stay at the exact same world coordinates.
    pub fn with_crop(&self, crop: Option<[u32; 4]>) -> Result<Self, String> {
        let mut out = self.clone();
        out.crop = crop;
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

/// The commit parameters of `edit_metadata` for per-layer trace settings (non-hashed metadata).
pub fn edit_layer_trace_params(feature: &str, layer: &str, settings: &mcadr_trace::TraceSettings) -> Json {
    let mut set = serde_json::Map::new();
    let key = mcadr_trace::layer_trace_metadata_key(layer);
    set.insert(key, serde_json::to_value(settings).unwrap_or(Json::Null));
    json!({"target": "feature", "name": feature, "set": Json::Object(set)})
}

/// Action returned by an underlay canvas click or drag completion.
#[derive(Clone, Debug, PartialEq)]
pub enum ModeAction {
    EditMetadata(Json),
    TraceUnderlay(Json),
    /// Create a new sketch layer and save its trace metadata in one click.
    CreateLayerAndMetadata {
        layer: Json,
        metadata: Json,
    },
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
    EmptyCrop,
    NoStroke,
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
            Self::EmptyCrop => i18n.t("underlay-empty-crop", "Select a non-empty crop rectangle inside the underlay").into(),
            Self::NoStroke => i18n.t("underlay-no-stroke", "No dark stroke found under the cursor").into(),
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

/// Metadata for a rasterized PDF page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PdfInfo {
    pub page: u32,
    pub page_count: u32,
    pub dpi: u16,
    pub page_size_pt: [f64; 2],
}

/// A decoded picture ready for the GPU.
pub struct ImageData {
    pub size: [u32; 2],
    pub image: Arc<egui::ColorImage>,
    pub pdf: Option<PdfInfo>,
}

impl ImageData {
    /// Physical millimetres per pixel for a rasterized PDF page (derived from page size in pt).
    pub fn pdf_initial_scale_mm(&self) -> Option<f64> {
        let info = self.pdf?;
        let w = f64::from(self.size[0].max(1));
        let scale = (info.page_size_pt[0] * PDF_PT_TO_MM) / w;
        (scale.is_finite() && scale > 0.0).then_some(scale)
    }
}

/// Returns `true` when `bytes` contain a PDF header signature (`%PDF-`) within the first 1024 bytes.
pub fn is_pdf_bytes(bytes: &[u8]) -> bool {
    let prefix = &bytes[..bytes.len().min(1024)];
    prefix.windows(5).any(|w| w == b"%PDF-")
}

/// Reads and decodes a PNG, JPEG or PDF file using default PDF page/DPI.
pub fn decode_file(path: &Path) -> Result<ImageData, String> {
    decode_file_with_options(path, None, None)
}

/// Reads and decodes a PNG, JPEG or PDF file with optional PDF `page` (1-based) and `dpi`.
pub fn decode_file_with_options(path: &Path, page: Option<u32>, dpi: Option<u16>) -> Result<ImageData, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read `{}`: {e}", path.display()))?;
    decode_bytes_with_options(&bytes, page, dpi)
}

/// Decodes PNG, JPEG or PDF bytes; unsupported formats and broken files give a clear message.
pub fn decode_bytes_with_options(bytes: &[u8], page: Option<u32>, dpi: Option<u16>) -> Result<ImageData, String> {
    const PNG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if bytes.starts_with(&PNG) {
        decode_png(bytes)
    } else if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        decode_jpeg(bytes)
    } else if is_pdf_bytes(bytes) {
        decode_pdf(bytes, page.unwrap_or(DEFAULT_PDF_PAGE), dpi.unwrap_or(DEFAULT_PDF_DPI))
    } else {
        Err("unsupported image format (PNG, JPEG or PDF expected)".into())
    }
}

fn decode_pdf(bytes: &[u8], page: u32, dpi: u16) -> Result<ImageData, String> {
    if !(MIN_PDF_DPI..=MAX_PDF_DPI).contains(&dpi) {
        return Err(format!("PDF: DPI {dpi} out of range ({MIN_PDF_DPI}..={MAX_PDF_DPI})"));
    }
    let pdf = hayro::hayro_syntax::Pdf::new(Arc::new(bytes.to_vec())).map_err(|e| format!("PDF: {e:?}"))?;
    let pages = pdf.pages();
    let page_count = pages.len() as u32;
    if page_count == 0 {
        return Err("PDF: document has no pages".into());
    }
    if page == 0 || page > page_count {
        return Err(format!("PDF: page {page} is out of range (1..={page_count})"));
    }
    let pdf_page = &pages[(page - 1) as usize];
    let (pw, ph) = pdf_page.render_dimensions();
    if !pw.is_finite() || !ph.is_finite() || pw <= 0.0 || ph <= 0.0 {
        return Err("PDF: page has non-positive dimensions".into());
    }
    let scale = f32::from(dpi) / 72.0;
    if pw * scale > MAX_PDF_DIM_PX || ph * scale > MAX_PDF_DIM_PX {
        return Err(format!("PDF: page at {dpi} DPI exceeds maximum bitmap size ({} px); lower DPI", MAX_PDF_DIM_PX as u32));
    }
    let cache = hayro::RenderCache::new();
    let pixmap = hayro::render(
        pdf_page,
        &cache,
        &hayro::hayro_interpret::InterpreterSettings::default(),
        &hayro::RenderSettings::default(),
        &hayro::PixmapSettings { x_scale: scale, y_scale: scale, bg_color: hayro::vello_cpu::color::palette::css::WHITE },
    );
    let (w, h) = (u32::from(pixmap.width()), u32::from(pixmap.height()));
    if w == 0 || h == 0 {
        return Err("PDF: page rendered to an empty image".into());
    }
    let image = egui::ColorImage::from_rgba_premultiplied([w as usize, h as usize], pixmap.data_as_u8_slice());
    Ok(ImageData { size: [w, h], image: Arc::new(image), pdf: Some(PdfInfo { page, page_count, dpi, page_size_pt: [f64::from(pw), f64::from(ph)] }) })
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
    Ok(ImageData { size, image: Arc::new(image), pdf: None })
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
    Ok(ImageData { size, image: Arc::new(image), pdf: None })
}

// --- state and interaction ------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
struct ImageKey {
    path: PathBuf,
    modified: Option<std::time::SystemTime>,
    len: u64,
    width: u32,
    height: u32,
    page: Option<u32>,
    dpi: Option<u16>,
}

fn image_key(path: &Path, width: u32, height: u32, page: Option<u32>, dpi: Option<u16>) -> ImageKey {
    let (modified, len) = std::fs::metadata(path).map_or((None, 0), |m| (m.modified().ok(), m.len()));
    ImageKey { path: path.to_path_buf(), modified, len, width, height, page, dpi }
}

#[derive(Clone)]
struct Decoded {
    key: ImageKey,
    image: Arc<egui::ColorImage>,
}

struct TextureCache {
    key: ImageKey,
    nearest: bool,
    handle: egui::TextureHandle,
}

/// Which corner or side handle of an existing crop rectangle is being dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CropHandle {
    TopLeft,
    TopRight,
    BottomRight,
    BottomLeft,
    Top,
    Right,
    Bottom,
    Left,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TraceFieldKey {
    image: ImageKey,
    crop: Option<[u32; 4]>,
    luma_threshold: u8,
    color_filter: Option<([u8; 3], u8)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MaskCacheKey {
    field: TraceFieldKey,
    width_px_bits: u64,
    width_tol_bits: u64,
    rgb: [u8; 3],
}

struct MaskTextureCache {
    key: MaskCacheKey,
    rgba_buf: Vec<u8>,
    handle: egui::TextureHandle,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct InkSatKey {
    image: ImageKey,
    luma_threshold: u8,
}

/// Cached 2D summed-area table (prefix sum) of dark ink pixels (`luma < luma_threshold && a >= 128`)
/// for O(1) column/row content-boundary snapping during crop mode.
struct InkSatCache {
    key: InkSatKey,
    w: usize,
    h: usize,
    sat: Vec<u32>,
}

impl InkSatCache {
    fn build(key: InkSatKey, pixels: &[egui::Color32], w: usize, h: usize, thr: u8) -> Self {
        let stride = w + 1;
        let mut sat = vec![0u32; stride * (h + 1)];
        for y in 0..h {
            let mut row_sum = 0u32;
            let src_row = y * w;
            let dst_row = (y + 1) * stride;
            let prev_row = y * stride;
            for x in 0..w {
                let c = pixels[src_row + x];
                let ink = u32::from(c.a() >= 128 && (((u32::from(c.r()) * 77 + u32::from(c.g()) * 150 + u32::from(c.b()) * 29) >> 8) as u8) < thr);
                row_sum += ink;
                sat[dst_row + x + 1] = sat[prev_row + x + 1] + row_sum;
            }
        }
        Self { key, w, h, sat }
    }

    #[inline]
    fn rect_count(&self, x0: usize, y0: usize, x1: usize, y1: usize) -> u32 {
        if x0 >= x1 || y0 >= y1 || x1 > self.w || y1 > self.h {
            return 0;
        }
        let s = self.w + 1;
        self.sat[y1 * s + x1] + self.sat[y0 * s + x0] - self.sat[y0 * s + x1] - self.sat[y1 * s + x0]
    }

    #[inline]
    fn col_has_ink(&self, x: usize, y0: usize, y1: usize) -> bool {
        self.rect_count(x, y0, x + 1, y1) > 0
    }

    #[inline]
    fn row_has_ink(&self, y: usize, x0: usize, x1: usize) -> bool {
        self.rect_count(x0, y, x1, y + 1) > 0
    }
}

/// What the window is doing with the underlay right now: placing a two-point scale, attaching
/// an anchor point, cropping with a rectangle, picking a stroke, or tracing a region/contour.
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
    Crop {
        first: Option<[u32; 2]>,
        hover: Option<[u32; 2]>,
        snapped_edge: bool,
        resize: Option<(CropHandle, [u32; 4])>,
        draft_rect: Option<[u32; 4]>,
        error: Option<UnderlayError>,
    },
    PickStroke {
        error: Option<UnderlayError>,
    },
    TraceRoi {
        first: Option<[u32; 2]>,
        hover: Option<[u32; 2]>,
        error: Option<UnderlayError>,
    },
    TraceContour {
        error: Option<UnderlayError>,
    },
}

struct Drag {
    start: Underlay,
    grab: [f64; 2],
}

/// The underlay of the sketch being edited: its validated metadata, loaded picture and texture,
/// a live preview during a drag, cached distance-transform stroke field + live mask texture, and
/// the active interaction mode.
pub struct UnderlayState {
    /// Whether the feature metadata names an underlay at all (even one that is invalid).
    pub present: bool,
    /// The last decoded metadata configuration (valid only when `diagnostic` is None).
    pub config: Option<Underlay>,
    pub resolved: Option<PathBuf>,
    pub diagnostic: Option<UnderlayError>,
    /// A message from the last action (insert error, no snap, ...).
    pub message: Option<UnderlayError>,
    /// Number of pages when the underlay is a PDF file.
    pub pdf_page_count: Option<u32>,
    pub mode: Mode,
    pub preview: Option<Underlay>,
    pub snap_marker: Option<[f64; 2]>,
    /// Live highlight mask of strokes matching the active layer's trace settings.
    pub show_trace_mask: bool,
    pub mask_color: [u8; 3],
    pub mask_settings: mcadr_trace::TraceSettings,
    pub last_sampled_color: Option<[u8; 3]>,
    /// When `Shift` is held during crop mode, disables dark-pixel edge snapping (free integer px).
    pub crop_free: bool,
    /// Rounding step in mm passed to `import_sketch_pdf` and `trace_underlay` (`0` = no rounding).
    pub round_step_mm: f64,
    /// Draft values while a numeric field is dragged or typed; committed on release/blur.
    pub draft_width: Option<f64>,
    pub draft_rotation: Option<f64>,
    pub draft_opacity: Option<f64>,
    pub draft_dpi: Option<u16>,
    drag: Option<Drag>,
    decoded: Option<Decoded>,
    texture: RefCell<Option<TextureCache>>,
    trace_field: RefCell<Option<(TraceFieldKey, mcadr_trace::StrokeField)>>,
    mask_texture: RefCell<Option<MaskTextureCache>>,
    ink_sat: RefCell<Option<InkSatCache>>,
}

impl Default for UnderlayState {
    fn default() -> Self {
        Self {
            present: false,
            config: None,
            resolved: None,
            diagnostic: None,
            message: None,
            pdf_page_count: None,
            mode: Mode::None,
            preview: None,
            snap_marker: None,
            show_trace_mask: false,
            mask_color: [35, 165, 80],
            mask_settings: mcadr_trace::TraceSettings::default(),
            last_sampled_color: None,
            crop_free: false,
            round_step_mm: crate::settings::DEFAULT_UNDERLAY_ROUND_STEP_MM,
            draft_width: None,
            draft_rotation: None,
            draft_opacity: None,
            draft_dpi: None,
            drag: None,
            decoded: None,
            texture: RefCell::new(None),
            trace_field: RefCell::new(None),
            mask_texture: RefCell::new(None),
            ink_sat: RefCell::new(None),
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
        self.pdf_page_count = None;
        self.mode = Mode::None;
        self.preview = None;
        self.snap_marker = None;
        self.show_trace_mask = false;
        self.last_sampled_color = None;
        self.draft_width = None;
        self.draft_rotation = None;
        self.draft_opacity = None;
        self.draft_dpi = None;
        self.drag = None;
        self.decoded = None;
        self.texture.replace(None);
        self.trace_field.replace(None);
        self.mask_texture.replace(None);
        self.ink_sat.replace(None);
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
        let key = ImageKey {
            path: resolved.clone(),
            modified: meta.modified().ok(),
            len: meta.len(),
            width: parsed.width_px,
            height: parsed.height_px,
            page: parsed.page,
            dpi: parsed.dpi,
        };
        if self.decoded.as_ref().is_some_and(|d| d.key == key) {
            self.diagnostic = None;
            return;
        }
        match decode_file_with_options(&resolved, parsed.page, parsed.dpi) {
            Ok(image) => {
                if image.size != [parsed.width_px, parsed.height_px] {
                    self.diagnostic = Some(UnderlayError::Broken(format!(
                        "image is {} × {}, but the underlay says {} × {}",
                        image.size[0], image.size[1], parsed.width_px, parsed.height_px
                    )));
                    self.decoded = None;
                    self.pdf_page_count = image.pdf.map(|p| p.page_count);
                    self.texture.replace(None);
                } else {
                    self.decoded = Some(Decoded { key: key.clone(), image: image.image });
                    self.pdf_page_count = image.pdf.map(|p| p.page_count);
                    self.diagnostic = None;
                    if self.texture.borrow().as_ref().is_some_and(|t| t.key != key) {
                        self.texture.replace(None);
                    }
                }
            }
            Err(e) => {
                self.diagnostic = Some(UnderlayError::Broken(e));
                self.decoded = None;
                self.pdf_page_count = None;
                self.texture.replace(None);
            }
        }
    }

    /// Installs a freshly decoded picture (insertion or PDF page/DPI change): no re-decode until
    /// the file or PDF parameters change.
    pub fn set_loaded(&mut self, cfg: Underlay, resolved: PathBuf, image: ImageData) {
        let key = image_key(&resolved, cfg.width_px, cfg.height_px, cfg.page, cfg.dpi);
        self.present = true;
        self.config = Some(cfg);
        self.resolved = Some(resolved);
        self.diagnostic = None;
        self.message = None;
        self.pdf_page_count = image.pdf.map(|p| p.page_count);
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

    fn texture_id(&self, ctx: &egui::Context, nearest: bool) -> Option<egui::TextureId> {
        let decoded = self.decoded.as_ref()?;
        let mut cache = self.texture.borrow_mut();
        if cache.as_ref().is_none_or(|t| t.key != decoded.key || t.nearest != nearest) {
            let opts = if nearest { egui::TextureOptions::NEAREST } else { egui::TextureOptions::LINEAR };
            let handle = ctx.load_texture("mcadr_underlay", (*decoded.image).clone(), opts);
            *cache = Some(TextureCache { key: decoded.key.clone(), nearest, handle });
        }
        cache.as_ref().map(|t| t.handle.id())
    }

    /// Snaps a pixel coordinate `[x, y]` to the nearest image border, local dark-pixel edge, or
    /// content-boundary tangent along the crosshair (via cached O(1) ink summed-area table) within
    /// `radius_px` image pixels.
    fn snap_pixel_to_edge(&self, cfg: &Underlay, raw: [u32; 2], radius_px: i32, active_span: Option<([u32; 2], [u32; 2])>) -> ([u32; 2], bool) {
        let Some(decoded) = self.decoded.as_ref() else {
            return (raw, false);
        };
        let (w, h) = (cfg.width_px as i32, cfg.height_px as i32);
        if w <= 1 || h <= 1 {
            return (raw, false);
        }
        let wu = w as usize;
        let hu = h as usize;
        let pixels = &decoded.image.pixels;
        if pixels.len() < wu * hu {
            return (raw, false);
        }
        let thr = self.mask_settings.luma_threshold;
        let sat_key = InkSatKey { image: decoded.key.clone(), luma_threshold: thr };
        {
            let mut cache = self.ink_sat.borrow_mut();
            if cache.as_ref().is_none_or(|c| c.key != sat_key) {
                *cache = Some(InkSatCache::build(sat_key, pixels, wu, hu, thr));
            }
        }
        let sat_guard = self.ink_sat.borrow();
        let Some(sat) = sat_guard.as_ref() else {
            return (raw, false);
        };

        let is_ink = |x: i32, y: i32| -> bool { sat.rect_count(x as usize, y as usize, x as usize + 1, y as usize + 1) > 0 };

        let rx = raw[0] as i32;
        let ry = raw[1] as i32;
        let y_sample = ry.clamp(0, h - 1);

        // Candidate vertical bands for X content-boundary tangent snapping:
        // active crop rect Y span (if dragging/resizing), or a local band around cursor + full height.
        let y_band_primary = match active_span {
            Some((_, [ya, yb])) if yb > ya.saturating_add(2) => (ya as usize, (yb as usize).min(hu)),
            _ => ((ry.saturating_sub(h / 3)).max(0) as usize, ((ry + h / 2).min(h)).max(1) as usize),
        };

        let mut best_x: Option<(i32, u8, u32)> = None;
        let mut consider_x = |cand: u32, prio: u8| {
            let d = (cand as i32 - rx).abs();
            if d <= radius_px && best_x.is_none_or(|(bd, bp, _)| (d, prio) < (bd, bp)) {
                best_x = Some((d, prio, cand));
            }
        };
        consider_x(0, 0);
        consider_x(cfg.width_px, 0);

        let x0 = (rx - radius_px).max(1);
        let x1 = (rx + radius_px).min(w - 1);
        for x in x0..=x1 {
            let xu = x as usize;
            let mut local_edge = false;
            for dy in [-1, 0, 1] {
                let yy = (y_sample + dy).clamp(0, h - 1);
                if is_ink(x - 1, yy) != is_ink(x, yy) {
                    local_edge = true;
                    break;
                }
            }
            if local_edge {
                consider_x(x as u32, 0);
                continue;
            }
            if sat.col_has_ink(xu - 1, y_band_primary.0, y_band_primary.1) != sat.col_has_ink(xu, y_band_primary.0, y_band_primary.1) {
                consider_x(x as u32, 1);
            } else if sat.col_has_ink(xu - 1, 0, hu) != sat.col_has_ink(xu, 0, hu) {
                consider_x(x as u32, 2);
            }
        }

        // Sample Y along the snapped X (if any) + horizontal content-boundary tangents.
        let x_sample = best_x.map_or(rx, |(_, _, x)| x as i32).clamp(0, w - 1);
        let x_band_primary = match active_span {
            Some(([xa, xb], _)) if xb > xa.saturating_add(2) => (xa as usize, (xb as usize).min(wu)),
            _ => ((rx.saturating_sub(w / 3)).max(0) as usize, ((rx + w / 2).min(w)).max(1) as usize),
        };

        let mut best_y: Option<(i32, u8, u32)> = None;
        let mut consider_y = |cand: u32, prio: u8| {
            let d = (cand as i32 - ry).abs();
            if d <= radius_px && best_y.is_none_or(|(bd, bp, _)| (d, prio) < (bd, bp)) {
                best_y = Some((d, prio, cand));
            }
        };
        consider_y(0, 0);
        consider_y(cfg.height_px, 0);

        let y0 = (ry - radius_px).max(1);
        let y1 = (ry + radius_px).min(h - 1);
        for y in y0..=y1 {
            let yu = y as usize;
            let mut local_edge = false;
            for dx in [-1, 0, 1] {
                let xx = (x_sample + dx).clamp(0, w - 1);
                if is_ink(xx, y - 1) != is_ink(xx, y) {
                    local_edge = true;
                    break;
                }
            }
            if local_edge {
                consider_y(y as u32, 0);
                continue;
            }
            if sat.row_has_ink(yu - 1, x_band_primary.0, x_band_primary.1) != sat.row_has_ink(yu, x_band_primary.0, x_band_primary.1) {
                consider_y(y as u32, 1);
            } else if sat.row_has_ink(yu - 1, 0, wu) != sat.row_has_ink(yu, 0, wu) {
                consider_y(y as u32, 2);
            }
        }

        let snapped = best_x.is_some() || best_y.is_some();
        ([best_x.map_or(raw[0], |(_, _, x)| x), best_y.map_or(raw[1], |(_, _, y)| y)], snapped)
    }

    fn ensure_stroke_field(&self, cfg: &Underlay, luma_threshold: u8, color_filter: Option<([u8; 3], u8)>) -> Option<TraceFieldKey> {
        let decoded = self.decoded.as_ref()?;
        let key = TraceFieldKey { image: decoded.key.clone(), crop: cfg.crop, luma_threshold, color_filter };
        let mut cache = self.trace_field.borrow_mut();
        if cache.as_ref().is_none_or(|(k, _)| *k != key) {
            let rgba = decoded.image.as_raw();
            let field = mcadr_trace::StrokeField::compute(rgba, cfg.width_px, cfg.height_px, cfg.crop, luma_threshold, color_filter);
            *cache = Some((key.clone(), field));
        }
        Some(key)
    }

    /// Samples the stroke width (px) and RGB color at full-image pixel `px_full`.
    pub fn sample_stroke_at(&self, px_full: [f64; 2], luma_threshold: u8) -> Option<mcadr_trace::StrokeSample> {
        let cfg = self.config.as_ref()?;
        let decoded = self.decoded.as_ref()?;
        // Sample using full ink (no color filter) so the user can pick any colored stroke.
        self.ensure_stroke_field(cfg, luma_threshold, None)?;
        let cache = self.trace_field.borrow();
        let (_, field) = cache.as_ref()?;
        field.sample_stroke(decoded.image.as_raw(), cfg.width_px, px_full)
    }

    fn mask_texture_id(&self, ctx: &egui::Context, cfg: &Underlay) -> Option<egui::TextureId> {
        let settings = &self.mask_settings;
        let color_filter = settings.color.map(|c| (c, settings.color_tol));
        let field_key = self.ensure_stroke_field(cfg, settings.luma_threshold, color_filter)?;
        let mask_key = MaskCacheKey {
            field: field_key,
            width_px_bits: settings.width_px.to_bits(),
            width_tol_bits: settings.width_tol_pct.to_bits(),
            rgb: self.mask_color,
        };
        let mut mask_cache = self.mask_texture.borrow_mut();
        if mask_cache.as_ref().is_none_or(|c| c.key != mask_key) {
            let field_borrow = self.trace_field.borrow();
            let (_, field) = field_borrow.as_ref()?;
            if field.width == 0 || field.height == 0 {
                return None;
            }
            let mut rgba_buf = mask_cache.take().map(|c| c.rgba_buf).unwrap_or_default();
            field.build_overlay_rgba(settings.width_px, settings.width_tol_pct, self.mask_color, 170, &mut rgba_buf);
            let img = egui::ColorImage::from_rgba_unmultiplied([field.width as usize, field.height as usize], &rgba_buf);
            let handle = ctx.load_texture("mcadr_underlay_mask", img, egui::TextureOptions::NEAREST);
            *mask_cache = Some(MaskTextureCache { key: mask_key, rgba_buf, handle });
        }
        mask_cache.as_ref().map(|c| c.handle.id())
    }

    /// Draws the picture in the sketch plane under the grid and the geometry, clipped to `rect`.
    /// When `crop` is active (outside `Mode::Crop`), only the cropped sub-rectangle is drawn.
    /// When live trace mask highlight is active, draws the cached mask texture over the active region.
    pub fn paint(&self, painter: &egui::Painter, rect: egui::Rect, camera: &SketchCamera, _palette: &Palette) {
        if !self.drawable() {
            return;
        }
        let Some(cfg) = self.effective() else { return };
        if !cfg.visible || cfg.opacity <= 0.0 {
            return;
        }
        let height = f64::from(rect.height());
        let cropping = matches!(self.mode, Mode::Crop { .. });
        let screen_px_per_img_px = cfg.scale / camera.per_pixel(height).max(1e-9);
        let nearest = cropping && screen_px_per_img_px >= 4.0;
        let Some(texture) = self.texture_id(painter.ctx(), nearest) else { return };
        let (corners, uvs) = if cropping {
            (cfg.full_corner_pixels(), [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]])
        } else {
            let [x0, y0, x1, y1] = cfg.active_rect_pixels();
            let (fw, fh) = (f64::from(cfg.width_px.max(1)), f64::from(cfg.height_px.max(1)));
            let (u0, v0, u1, v1) = (x0 / fw, y0 / fh, x1 / fw, y1 / fh);
            (cfg.corner_pixels(), [[u0, v0], [u1, v0], [u1, v1], [u0, v1]])
        };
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
        let clipped = painter.with_clip_rect(clip);
        clipped.add(egui::Shape::mesh(mesh));

        // Live trace mask overlay (zero work on steady frames: cached TextureHandle + 4-vertex quad).
        if self.show_trace_mask
            && !cropping
            && let Some(mask_tex) = self.mask_texture_id(painter.ctx(), cfg)
        {
            let mask_uvs = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
            let mut mm = egui::Mesh::with_texture(mask_tex);
            for (px, uv) in cfg.corner_pixels().iter().zip(mask_uvs) {
                let world = cfg.pixel_to_world(*px);
                let (x, y) = camera.offset(world, height);
                let pos = rect.center() + egui::vec2(x as f32, y as f32);
                mm.vertices.push(egui::epaint::Vertex { pos, uv: egui::pos2(uv[0] as f32, uv[1] as f32), color: egui::Color32::WHITE });
            }
            mm.indices.extend([0, 1, 2, 0, 2, 3]);
            clipped.add(egui::Shape::mesh(mm));
        }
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
            Mode::Crop { first, hover, snapped_edge, draft_rect, .. } => {
                let full_pts: Vec<egui::Pos2> = cfg.full_corner_pixels().iter().map(|p| screen(cfg.pixel_to_world(*p))).collect();
                painter.add(egui::Shape::closed_line(full_pts, egui::Stroke::new(1.0, palette.name)));

                // Pixel grid around cursor when zoomed in (1 image pixel >= 8 screen pixels).
                let screen_px_per_img_px = cfg.scale / camera.per_pixel(height).max(1e-9);
                if screen_px_per_img_px >= 8.0
                    && let Some(hpx) = hover
                {
                    let half = 10u32;
                    let gx0 = hpx[0].saturating_sub(half);
                    let gy0 = hpx[1].saturating_sub(half);
                    let gx1 = (hpx[0] + half).min(cfg.width_px);
                    let gy1 = (hpx[1] + half).min(cfg.height_px);
                    let grid_col = egui::Color32::from_rgba_unmultiplied(128, 128, 128, 80);
                    let stroke = egui::Stroke::new(0.75, grid_col);
                    for gx in gx0..=gx1 {
                        let a = screen(cfg.pixel_to_world([f64::from(gx), f64::from(gy0)]));
                        let b = screen(cfg.pixel_to_world([f64::from(gx), f64::from(gy1)]));
                        painter.line_segment([a, b], stroke);
                    }
                    for gy in gy0..=gy1 {
                        let a = screen(cfg.pixel_to_world([f64::from(gx0), f64::from(gy)]));
                        let b = screen(cfg.pixel_to_world([f64::from(gx1), f64::from(gy)]));
                        painter.line_segment([a, b], stroke);
                    }
                }

                // Crosshair guide lines at hover pixel across the full image.
                if let Some(hpx) = hover {
                    let guide = if *snapped_edge {
                        egui::Stroke::new(1.0, palette.grid_snap.gamma_multiply(0.85))
                    } else {
                        egui::Stroke::new(0.8, palette.draft.gamma_multiply(0.55))
                    };
                    let vx0 = screen(cfg.pixel_to_world([f64::from(hpx[0]), 0.0]));
                    let vx1 = screen(cfg.pixel_to_world([f64::from(hpx[0]), f64::from(cfg.height_px)]));
                    let hy0 = screen(cfg.pixel_to_world([0.0, f64::from(hpx[1])]));
                    let hy1 = screen(cfg.pixel_to_world([f64::from(cfg.width_px), f64::from(hpx[1])]));
                    painter.line_segment([vx0, vx1], guide);
                    painter.line_segment([hy0, hy1], guide);
                }

                // Active / preview crop rectangle + 8 interactive handles (4 corners + 4 midpoints).
                let crop_u32 = match (draft_rect, first, hover) {
                    (Some(r), _, _) => Some(*r),
                    (None, Some(a), Some(b)) => {
                        let x0 = a[0].min(b[0]);
                        let y0 = a[1].min(b[1]);
                        Some([x0, y0, a[0].max(b[0]).saturating_sub(x0), a[1].max(b[1]).saturating_sub(y0)])
                    }
                    _ => cfg.crop,
                };
                if let Some([x, y, w, h]) = crop_u32
                    && w > 0
                    && h > 0
                {
                    let (x0, y0, x1, y1) = (f64::from(x), f64::from(y), f64::from(x + w), f64::from(y + h));
                    let (xm, ym) = (0.5 * (x0 + x1), 0.5 * (y0 + y1));
                    let corners = [[x0, y0], [x1, y0], [x1, y1], [x0, y1]];
                    let pts: Vec<egui::Pos2> = corners.iter().map(|p| screen(cfg.pixel_to_world(*p))).collect();
                    painter.add(egui::Shape::closed_line(pts, egui::Stroke::new(2.0, palette.selected)));
                    for (i, hp) in [[x0, y0], [x1, y0], [x1, y1], [x0, y1], [xm, y0], [x1, ym], [xm, y1], [x0, ym]].iter().enumerate() {
                        let pt = screen(cfg.pixel_to_world(*hp));
                        let r = if i < 4 { 4.5 } else { 3.5 };
                        painter.circle_filled(pt, r, palette.selected);
                        painter.circle_stroke(pt, r, egui::Stroke::new(1.0, palette.background_color));
                    }
                }

                // Cursor marker + edge-snap badge + coordinate/size label.
                if let Some(a) = first {
                    let at = screen(cfg.pixel_to_world([f64::from(a[0]), f64::from(a[1])]));
                    painter.circle_filled(at, 5.0, palette.selected);
                    painter.circle_stroke(at, 5.0, egui::Stroke::new(1.5, palette.background_color));
                }
                if let Some(hpx) = hover {
                    let at = screen(cfg.pixel_to_world([f64::from(hpx[0]), f64::from(hpx[1])]));
                    let col = if *snapped_edge { palette.grid_snap } else { palette.draft };
                    painter.circle_filled(at, 4.5, col);
                    painter.circle_stroke(at, 4.5, egui::Stroke::new(1.2, palette.background_color));
                    if *snapped_edge {
                        painter.circle_stroke(at, 8.0, egui::Stroke::new(1.5, palette.grid_snap));
                    }
                    let label = if let Some([_, _, cw, ch]) = crop_u32.filter(|_| first.is_some() || draft_rect.is_some()) {
                        let wm = f64::from(cw) * cfg.scale;
                        let hm = f64::from(ch) * cfg.scale;
                        format!("{cw} × {ch} px ({wm:.1} × {hm:.1} mm)")
                    } else {
                        format!("{}, {} px", hpx[0], hpx[1])
                    };
                    let font = egui::FontId::monospace(11.0);
                    let galley = painter.layout_no_wrap(label, font, palette.background_color);
                    let badge = egui::Rect::from_min_size(at + egui::vec2(10.0, -22.0), galley.size() + egui::vec2(8.0, 4.0));
                    painter.rect_filled(badge, 3.0, col.gamma_multiply(0.9));
                    painter.galley(badge.min + egui::vec2(4.0, 2.0), galley, palette.background_color);
                }
            }
            Mode::TraceRoi { first, hover, .. } => {
                if let (Some(a), Some(b)) = (first, hover) {
                    let (x0, y0) = (f64::from(a[0].min(b[0])), f64::from(a[1].min(b[1])));
                    let (x1, y1) = (f64::from(a[0].max(b[0])), f64::from(a[1].max(b[1])));
                    let corners = [[x0, y0], [x1, y0], [x1, y1], [x0, y1]];
                    let pts: Vec<egui::Pos2> = corners.iter().map(|p| screen(cfg.pixel_to_world(*p))).collect();
                    painter.add(egui::Shape::closed_line(pts, egui::Stroke::new(2.0, palette.selected)));
                }
                if let Some(a) = first {
                    let at = screen(cfg.pixel_to_world([f64::from(a[0]), f64::from(a[1])]));
                    painter.circle_filled(at, 4.5, palette.selected);
                } else if let Some(h) = hover {
                    let at = screen(cfg.pixel_to_world([f64::from(h[0]), f64::from(h[1])]));
                    painter.circle_filled(at, 4.0, palette.draft);
                }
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

    /// Reads saved `TraceSettings` for `layer` from non-hashed `feature.metadata`, or `None` if not set.
    pub fn underlay_saved_layer_trace_settings(&self, layer: &str) -> Option<mcadr_trace::TraceSettings> {
        let key = mcadr_trace::layer_trace_metadata_key(layer);
        self.json.get("metadata").and_then(|m| m.get(&key)).and_then(|v| serde_json::from_value::<mcadr_trace::TraceSettings>(v.clone()).ok())
    }

    /// Reads saved `TraceSettings` for `layer` from non-hashed `feature.metadata`.
    pub fn underlay_layer_trace_settings(&self, layer: &str) -> mcadr_trace::TraceSettings {
        self.underlay_saved_layer_trace_settings(layer).unwrap_or_default()
    }

    /// Syncs the cached live mask settings and color from the currently active sketch layer.
    pub fn underlay_sync_mask(&mut self) {
        let layer = self.active_layer.clone();
        let settings = self.underlay_layer_trace_settings(&layer);
        if let Some(c) = settings.color {
            self.underlay.last_sampled_color = Some(c);
        }
        self.underlay.mask_settings = settings;
        let rgb = self.layers_shared().get(&layer).and_then(|l| l.color).unwrap_or([35, 165, 80]);
        self.underlay.mask_color = rgb;
    }

    /// Saves updated `TraceSettings` for the active layer into `feature.metadata` (no hash change).
    pub fn underlay_set_layer_trace_settings(&mut self, settings: mcadr_trace::TraceSettings) -> Json {
        let layer = self.active_layer.clone();
        let key = mcadr_trace::layer_trace_metadata_key(&layer);
        if let Some(c) = settings.color {
            self.underlay.last_sampled_color = Some(c);
        }
        self.underlay.mask_settings = settings.clone();
        let val = serde_json::to_value(&settings).unwrap_or(Json::Null);
        if let Some(obj) = self.json.as_object_mut() {
            let meta = obj.entry("metadata").or_insert_with(|| Json::Object(serde_json::Map::new()));
            if let Some(m) = meta.as_object_mut() {
                m.insert(key, val);
            }
        }
        edit_layer_trace_params(&self.feature, &layer, &settings)
    }

    /// Builds `trace_underlay` command parameters for the active layer and given region JSON.
    pub fn underlay_trace_params(&self, region: Json) -> Option<Json> {
        let resolved = self.underlay.resolved.as_ref()?;
        let layer = &self.active_layer;
        let s = self.underlay_layer_trace_settings(layer);
        let mut params = json!({
            "name": self.feature,
            "path": resolved.display().to_string(),
            "layer": layer,
            "width_px": s.width_px,
            "width_tol_pct": s.width_tol_pct,
            "color": s.color,
            "color_tol": s.color_tol,
            "luma_threshold": s.luma_threshold,
            "fit_tol_mm": s.fit_tol_mm,
            "round_step_mm": self.underlay.round_step_mm,
            "region": region,
        });
        if layer == mcadr_sketch::DEFAULT_LAYER {
            params.as_object_mut().map(|m| m.remove("layer"));
        }
        Some(params)
    }

    /// Starts the stroke eyedropper mode for the active layer.
    pub fn underlay_start_pick_stroke(&mut self) {
        if self.underlay.config.is_none() {
            return;
        }
        self.draft.take_up(crate::draw::Tool::Select);
        self.underlay_sync_mask();
        self.underlay.mode = Mode::PickStroke { error: None };
        self.underlay.preview = None;
        self.underlay.snap_marker = None;
        self.underlay.message = None;
    }

    /// Starts rectangular ROI tracing mode for the active layer.
    pub fn underlay_start_trace_roi(&mut self) {
        if self.underlay.config.is_none() {
            return;
        }
        self.draft.take_up(crate::draw::Tool::Select);
        self.underlay_sync_mask();
        self.underlay.mode = Mode::TraceRoi { first: None, hover: None, error: None };
        self.underlay.preview = None;
        self.underlay.snap_marker = None;
        self.underlay.message = None;
    }

    /// Starts single-contour click tracing mode for the active layer.
    pub fn underlay_start_trace_contour(&mut self) {
        if self.underlay.config.is_none() {
            return;
        }
        self.draft.take_up(crate::draw::Tool::Select);
        self.underlay_sync_mask();
        self.underlay.mode = Mode::TraceContour { error: None };
        self.underlay.preview = None;
        self.underlay.snap_marker = None;
        self.underlay.message = None;
    }

    /// Starts the non-destructive rectangular crop mode.
    pub fn underlay_start_crop(&mut self) {
        if self.underlay.config.is_none() {
            return;
        }
        self.draft.take_up(crate::draw::Tool::Select);
        self.underlay.mode = Mode::Crop { first: None, hover: None, snapped_edge: false, resize: None, draft_rect: None, error: None };
        self.underlay.preview = None;
        self.underlay.snap_marker = None;
        self.underlay.message = None;
    }

    /// Clears the underlay crop rectangle without shifting pixels in sketch coordinates.
    pub fn underlay_reset_crop(&mut self) -> Result<Json, UnderlayError> {
        let cfg = self.underlay.config.clone().ok_or_else(|| UnderlayError::Invalid("no underlay".into()))?;
        let next = cfg.with_crop(None).map_err(UnderlayError::Invalid)?;
        self.underlay.commit(next.clone());
        if matches!(self.underlay.mode, Mode::Crop { .. }) {
            self.underlay_cancel_mode();
        }
        Ok(edit_metadata_params(&self.feature, Some(&next)))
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
            Mode::AttachPoint { error: slot, .. }
            | Mode::TwoPoint { error: slot, .. }
            | Mode::Crop { error: slot, .. }
            | Mode::PickStroke { error: slot }
            | Mode::TraceRoi { error: slot, .. }
            | Mode::TraceContour { error: slot } => *slot = Some(error),
            Mode::None => {}
        }
    }

    fn snap_crop_pixel(cfg: &Underlay, world: [f64; 2]) -> [u32; 2] {
        let px = cfg.world_to_pixel(world);
        let x = px[0].round().clamp(0.0, f64::from(cfg.width_px)) as u32;
        let y = px[1].round().clamp(0.0, f64::from(cfg.height_px)) as u32;
        [x, y]
    }

    /// Snaps `world` to an integer pixel and (unless `Shift` / `crop_free` is held) magnetically
    /// aligns to the nearest dark-pixel edge, content-boundary tangent, or image border within
    /// 14 screen pixels.
    fn snap_crop_pixel_smart(&self, cfg: &Underlay, world: [f64; 2], height: f64) -> ([u32; 2], bool) {
        let raw = Self::snap_crop_pixel(cfg, world);
        if self.underlay.crop_free {
            return (raw, false);
        }
        let per_pixel = self.camera.per_pixel(height);
        let radius_px = ((14.0 * per_pixel / cfg.scale.max(1e-9)).round() as i32).clamp(1, 32);
        let active_span = match &self.underlay.mode {
            Mode::Crop { resize: Some((_, [rx, ry, rw, rh])), .. } => Some(([(*rx), rx + rw], [(*ry), ry + rh])),
            Mode::Crop { first: Some(a), .. } => Some(([a[0].min(raw[0]), a[0].max(raw[0])], [a[1].min(raw[1]), a[1].max(raw[1])])),
            _ => None,
        };
        self.underlay.snap_pixel_to_edge(cfg, raw, radius_px, active_span)
    }

    /// Picks one of the 8 resize handles (4 corners, 4 side midpoints) of an existing crop rect.
    fn pick_crop_handle(&self, cfg: &Underlay, world: [f64; 2], height: f64) -> Option<(CropHandle, [u32; 4])> {
        let rect = cfg.crop?;
        let [x, y, w, h] = rect;
        let (x0, y0, x1, y1) = (f64::from(x), f64::from(y), f64::from(x + w), f64::from(y + h));
        let (xm, ym) = (0.5 * (x0 + x1), 0.5 * (y0 + y1));
        let handles = [
            (CropHandle::TopLeft, [x0, y0]),
            (CropHandle::TopRight, [x1, y0]),
            (CropHandle::BottomRight, [x1, y1]),
            (CropHandle::BottomLeft, [x0, y1]),
            (CropHandle::Top, [xm, y0]),
            (CropHandle::Right, [x1, ym]),
            (CropHandle::Bottom, [xm, y1]),
            (CropHandle::Left, [x0, ym]),
        ];
        let per_pixel = self.camera.per_pixel(height);
        let mut best: Option<(f64, CropHandle)> = None;
        for (handle, px) in handles {
            let hw = cfg.pixel_to_world(px);
            let d = libm::hypot(hw[0] - world[0], hw[1] - world[1]) / per_pixel.max(1e-9);
            if d <= 16.0 && best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, handle));
            }
        }
        best.map(|(_, hnd)| (hnd, rect))
    }

    fn resize_crop_rect(start: [u32; 4], handle: CropHandle, pt: [u32; 2]) -> [u32; 4] {
        let mut x0 = start[0];
        let mut y0 = start[1];
        let mut x1 = start[0] + start[2];
        let mut y1 = start[1] + start[3];
        match handle {
            CropHandle::TopLeft => {
                x0 = pt[0];
                y0 = pt[1];
            }
            CropHandle::TopRight => {
                x1 = pt[0];
                y0 = pt[1];
            }
            CropHandle::BottomRight => {
                x1 = pt[0];
                y1 = pt[1];
            }
            CropHandle::BottomLeft => {
                x0 = pt[0];
                y1 = pt[1];
            }
            CropHandle::Top => y0 = pt[1],
            CropHandle::Right => x1 = pt[0],
            CropHandle::Bottom => y1 = pt[1],
            CropHandle::Left => x0 = pt[0],
        }
        let lx0 = x0.min(x1);
        let ly0 = y0.min(y1);
        [lx0, ly0, x0.max(x1).saturating_sub(lx0), y0.max(y1).saturating_sub(ly0)]
    }

    fn apply_crop_corners(&mut self, cfg: &Underlay, a: [u32; 2], b: [u32; 2]) -> Result<Json, UnderlayError> {
        let x0 = a[0].min(b[0]);
        let y0 = a[1].min(b[1]);
        let x1 = a[0].max(b[0]);
        let y1 = a[1].max(b[1]);
        let w = x1.saturating_sub(x0);
        let h = y1.saturating_sub(y0);
        if w == 0 || h == 0 {
            self.underlay_set_mode_error(UnderlayError::EmptyCrop);
            return Err(UnderlayError::EmptyCrop);
        }
        let next = cfg.with_crop(Some([x0, y0, w, h])).map_err(|_| {
            self.underlay_set_mode_error(UnderlayError::EmptyCrop);
            UnderlayError::EmptyCrop
        })?;
        self.underlay.commit(next.clone());
        self.underlay_cancel_mode();
        Ok(edit_metadata_params(&self.feature, Some(&next)))
    }

    /// Starts a drag rectangle in `Mode::Crop` (either resizing an existing handle or drawing a
    /// new crop frame) or `Mode::TraceRoi` from `dx, dy`.
    pub fn underlay_crop_drag_start(&mut self, dx: f64, dy: f64, height: f64) -> bool {
        if !matches!(self.underlay.mode, Mode::Crop { .. } | Mode::TraceRoi { .. }) {
            return false;
        }
        let Some(cfg) = self.underlay.config.clone() else { return false };
        let world = self.camera.at(dx, dy, height);
        if matches!(self.underlay.mode, Mode::Crop { .. })
            && let Some((handle, start_rect)) = self.pick_crop_handle(&cfg, world, height)
        {
            let (pt, snapped) = self.snap_crop_pixel_smart(&cfg, world, height);
            if let Mode::Crop { first, hover, snapped_edge, resize, draft_rect, error } = &mut self.underlay.mode {
                *first = None;
                *hover = Some(pt);
                *snapped_edge = snapped;
                *resize = Some((handle, start_rect));
                *draft_rect = Some(start_rect);
                *error = None;
            }
            return true;
        }
        let (pt, snapped) = self.snap_crop_pixel_smart(&cfg, world, height);
        match &mut self.underlay.mode {
            Mode::Crop { first, hover, snapped_edge, resize, draft_rect, error } => {
                *first = Some(pt);
                *hover = Some(pt);
                *snapped_edge = snapped;
                *resize = None;
                *draft_rect = None;
                *error = None;
            }
            Mode::TraceRoi { first, hover, error } => {
                *first = Some(pt);
                *hover = Some(pt);
                *error = None;
            }
            _ => return false,
        }
        true
    }

    /// Finishes a drag rectangle in `Mode::Crop` or `Mode::TraceRoi` at `dx, dy`.
    pub fn underlay_crop_drag_end(&mut self, dx: f64, dy: f64, height: f64) -> Result<Option<ModeAction>, UnderlayError> {
        let Some(cfg) = self.underlay.config.clone() else { return Ok(None) };
        let world = self.camera.at(dx, dy, height);
        let (b, _) = self.snap_crop_pixel_smart(&cfg, world, height);
        match self.underlay.mode {
            Mode::Crop { resize: Some((handle, start_rect)), .. } => {
                let r = Self::resize_crop_rect(start_rect, handle, b);
                if r[2] == 0 || r[3] == 0 {
                    self.underlay_set_mode_error(UnderlayError::EmptyCrop);
                    return Err(UnderlayError::EmptyCrop);
                }
                let next = cfg.with_crop(Some(r)).map_err(|_| {
                    self.underlay_set_mode_error(UnderlayError::EmptyCrop);
                    UnderlayError::EmptyCrop
                })?;
                self.underlay.commit(next.clone());
                self.underlay_cancel_mode();
                Ok(Some(ModeAction::EditMetadata(edit_metadata_params(&self.feature, Some(&next)))))
            }
            Mode::Crop { first: Some(a), .. } => self.apply_crop_corners(&cfg, a, b).map(|j| Some(ModeAction::EditMetadata(j))),
            Mode::TraceRoi { first: Some(a), .. } => self.apply_trace_roi_corners(a, b).map(Some),
            _ => Ok(None),
        }
    }

    fn apply_trace_roi_corners(&mut self, a: [u32; 2], b: [u32; 2]) -> Result<ModeAction, UnderlayError> {
        let x0 = a[0].min(b[0]);
        let y0 = a[1].min(b[1]);
        let w = a[0].max(b[0]).saturating_sub(x0);
        let h = a[1].max(b[1]).saturating_sub(y0);
        if w == 0 || h == 0 {
            self.underlay_set_mode_error(UnderlayError::EmptyCrop);
            return Err(UnderlayError::EmptyCrop);
        }
        self.underlay_cancel_mode();
        let params = self.underlay_trace_params(json!({"roi": [x0, y0, w, h]})).ok_or(UnderlayError::ClickImage)?;
        Ok(ModeAction::TraceUnderlay(params))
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
            Mode::Crop { .. } => {
                let (pt, snapped) = self.snap_crop_pixel_smart(&cfg, world, height);
                if let Mode::Crop { hover, snapped_edge, resize, draft_rect, .. } = &mut self.underlay.mode {
                    *hover = Some(pt);
                    *snapped_edge = snapped;
                    if let Some((handle, start_rect)) = *resize {
                        *draft_rect = Some(Self::resize_crop_rect(start_rect, handle, pt));
                    }
                }
            }
            Mode::TraceRoi { .. } => {
                let (pt, _) = self.snap_crop_pixel_smart(&cfg, world, height);
                if let Mode::TraceRoi { hover, .. } = &mut self.underlay.mode {
                    *hover = Some(pt);
                }
            }
            Mode::TwoPoint { .. } | Mode::PickStroke { .. } | Mode::TraceContour { .. } | Mode::None => {}
        }
    }

    /// One click in an active underlay mode; returns an `EditMetadata` or `TraceUnderlay` action.
    pub fn underlay_mode_click(&mut self, dx: f64, dy: f64, height: f64) -> Result<Option<ModeAction>, UnderlayError> {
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
                Ok(Some(ModeAction::EditMetadata(edit_metadata_params(&self.feature, Some(&next)))))
            }
            Mode::Crop { first, .. } => {
                let (pt, snapped) = self.snap_crop_pixel_smart(&cfg, world, height);
                match first {
                    None => {
                        if let Mode::Crop { first, hover, snapped_edge, resize, draft_rect, error } = &mut self.underlay.mode {
                            *first = Some(pt);
                            *hover = Some(pt);
                            *snapped_edge = snapped;
                            *resize = None;
                            *draft_rect = None;
                            *error = None;
                        }
                        Ok(None)
                    }
                    Some(a) => self.apply_crop_corners(&cfg, a, pt).map(|j| Some(ModeAction::EditMetadata(j))),
                }
            }
            Mode::PickStroke { .. } => {
                let px = cfg.world_to_pixel(world);
                if !cfg.contains_pixel(px) {
                    self.underlay_set_mode_error(UnderlayError::ClickImage);
                    return Err(UnderlayError::ClickImage);
                }
                let saved = self.underlay_saved_layer_trace_settings(&self.active_layer);
                let mut settings = saved.clone().unwrap_or_default();
                let Some(sample) = self.underlay.sample_stroke_at(px, settings.luma_threshold) else {
                    self.underlay_set_mode_error(UnderlayError::NoStroke);
                    return Err(UnderlayError::NoStroke);
                };
                let new_width = (sample.width_px * 10.0).round() / 10.0;
                let has_curves = self.layer_has_curves(&self.active_layer);
                let width_differs = saved.as_ref().is_some_and(|s| (s.width_px - new_width).abs() > (s.width_px * 0.2).max(0.5));
                let need_new_layer = width_differs || (has_curves && saved.is_none());

                let mut created_layer: Option<Json> = None;
                if need_new_layer {
                    let base = format!("Линия {new_width:.1} px");
                    let layers = self.layers_shared();
                    let name = if !layers.contains_key(&base) {
                        base
                    } else {
                        let mut n = 2usize;
                        loop {
                            let cand = format!("{base} ({n})");
                            if !layers.contains_key(&cand) {
                                break cand;
                            }
                            n += 1;
                        }
                    };
                    let color = self.next_layer_color(Some(self.underlay.mask_color));
                    drop(layers);
                    if let Some(layer_cmd) = self.add_layer(&name, Some(color)) {
                        self.underlay.mask_color = color;
                        created_layer = Some(layer_cmd);
                    }
                }

                settings.width_px = new_width;
                settings.color = Some(sample.color);
                self.underlay.show_trace_mask = true;
                self.underlay_cancel_mode();
                let metadata = self.underlay_set_layer_trace_settings(settings);
                if let Some(layer) = created_layer {
                    Ok(Some(ModeAction::CreateLayerAndMetadata { layer, metadata }))
                } else {
                    Ok(Some(ModeAction::EditMetadata(metadata)))
                }
            }
            Mode::TraceRoi { first, .. } => {
                let pt = Self::snap_crop_pixel(&cfg, world);
                match first {
                    None => {
                        if let Mode::TraceRoi { first, hover, error } = &mut self.underlay.mode {
                            *first = Some(pt);
                            *hover = Some(pt);
                            *error = None;
                        }
                        Ok(None)
                    }
                    Some(a) => self.apply_trace_roi_corners(a, pt).map(Some),
                }
            }
            Mode::TraceContour { .. } => {
                let px = cfg.world_to_pixel(world);
                if !cfg.contains_pixel(px) {
                    self.underlay_set_mode_error(UnderlayError::ClickImage);
                    return Err(UnderlayError::ClickImage);
                }
                self.underlay_cancel_mode();
                let params = self.underlay_trace_params(json!({"point": [px[0], px[1]]})).ok_or(UnderlayError::ClickImage)?;
                Ok(Some(ModeAction::TraceUnderlay(params)))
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

    /// Changes the PDF page (1-based), re-renders the underlay and clears any crop.
    pub fn underlay_set_page(&mut self, page: u32) -> Result<Json, UnderlayError> {
        let cfg = self.underlay.config.clone().ok_or_else(|| UnderlayError::Invalid("no underlay".into()))?;
        let resolved = self.underlay.resolved.clone().ok_or_else(|| UnderlayError::Invalid("no resolved underlay file".into()))?;
        let dpi = cfg.dpi.unwrap_or(DEFAULT_PDF_DPI);
        let image = decode_file_with_options(&resolved, Some(page), Some(dpi)).map_err(UnderlayError::Broken)?;
        let mut next = cfg.clone();
        next.page = Some(page);
        next.dpi = Some(dpi);
        next.width_px = image.size[0];
        next.height_px = image.size[1];
        next.crop = None;
        if let Some(pdf_scale) = image.pdf_initial_scale_mm() {
            next.scale = pdf_scale;
        }
        let next = next.validate().map_err(UnderlayError::Invalid)?;
        self.underlay.set_loaded(next.clone(), resolved, image);
        Ok(edit_metadata_params(&self.feature, Some(&next)))
    }

    /// Changes the PDF rasterization DPI, re-renders the underlay and preserves its physical size
    /// in mm (and scales any active crop proportionally).
    pub fn underlay_set_dpi(&mut self, dpi: u16) -> Result<Json, UnderlayError> {
        let cfg = self.underlay.config.clone().ok_or_else(|| UnderlayError::Invalid("no underlay".into()))?;
        let resolved = self.underlay.resolved.clone().ok_or_else(|| UnderlayError::Invalid("no resolved underlay file".into()))?;
        let page = cfg.page.unwrap_or(DEFAULT_PDF_PAGE);
        let image = decode_file_with_options(&resolved, Some(page), Some(dpi)).map_err(UnderlayError::Broken)?;
        let old_w = f64::from(cfg.width_px.max(1));
        let old_h = f64::from(cfg.height_px.max(1));
        let new_w = f64::from(image.size[0].max(1));
        let new_h = f64::from(image.size[1].max(1));
        let mut next = cfg.clone();
        next.page = Some(page);
        next.dpi = Some(dpi);
        next.width_px = image.size[0];
        next.height_px = image.size[1];
        next.scale = cfg.scale * (old_w / new_w);
        if let Some([cx, cy, cw, ch]) = cfg.crop {
            let sx = new_w / old_w;
            let sy = new_h / old_h;
            let x = (f64::from(cx) * sx).round().clamp(0.0, new_w - 1.0) as u32;
            let y = (f64::from(cy) * sy).round().clamp(0.0, new_h - 1.0) as u32;
            let w = (f64::from(cw) * sx).round().clamp(1.0, (image.size[0].saturating_sub(x)).max(1) as f64) as u32;
            let h = (f64::from(ch) * sy).round().clamp(1.0, (image.size[1].saturating_sub(y)).max(1) as f64) as u32;
            next.crop = Some([x, y, w, h]);
        }
        let next = next.validate().map_err(UnderlayError::Invalid)?;
        self.underlay.set_loaded(next.clone(), resolved, image);
        Ok(edit_metadata_params(&self.feature, Some(&next)))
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
            page: None,
            dpi: None,
            crop: None,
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
        let image = decode_bytes_with_options(&png, None, None).unwrap();
        assert_eq!(image.size, [4, 3]);
        assert_eq!(image.image.pixels.len(), 12);
        let jpeg = decode_bytes_with_options(JPEG_8X8, None, None).unwrap();
        assert_eq!(jpeg.size, [8, 8]);
        assert_eq!(jpeg.image.pixels.len(), 64);
        for bad in [&b""[..], b"not an image", &png[..20], &JPEG_8X8[..40]] {
            assert!(decode_bytes_with_options(bad, None, None).is_err());
        }
        let dir = std::env::temp_dir().join(format!("mcadr-underlay-decode-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(decode_file(&dir.join("missing.png")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn state_keeps_config_with_missing_or_broken_file_diagnostic() {
        let dir = std::env::temp_dir().join(format!("mcadr-underlay-state-{}", std::process::id()));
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
        let dir = std::env::temp_dir().join(format!("mcadr-underlay-pdf-{}", std::process::id()));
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
            ..Underlay::default()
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
        let dir = std::env::temp_dir().join(format!("mcadr-underlay-export-{}", std::process::id()));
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
            ..Underlay::default()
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

    /// Builds a minimal valid PDF with `pages` pages (each with a page-specific vector rectangle
    /// or an embedded 2x2 raster image when `raster` is true).
    fn build_test_pdf(page_sizes_pt: &[(f64, f64)], raster: bool) -> Vec<u8> {
        let mut out = Vec::new();
        let mut offsets = Vec::new();
        out.extend_from_slice(b"%PDF-1.4\n");
        let n = page_sizes_pt.len();
        // Object 1: Catalog, Object 2: Pages
        // For each page i (0..n):
        //   page_obj = 3 + i * 2
        //   content_obj = 4 + i * 2
        // Optional image XObject at 3 + n * 2 if raster
        let img_obj = 3 + n * 2;
        let write_obj = |out: &mut Vec<u8>, offsets: &mut Vec<usize>, id: usize, body: &[u8]| {
            offsets.push(out.len());
            out.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
            out.extend_from_slice(body);
            out.extend_from_slice(b"\nendobj\n");
        };
        write_obj(&mut out, &mut offsets, 1, b"<< /Type /Catalog /Pages 2 0 R >>");
        let kids: String = (0..n).map(|i| format!("{} 0 R", 3 + i * 2)).collect::<Vec<_>>().join(" ");
        write_obj(&mut out, &mut offsets, 2, format!("<< /Type /Pages /Kids [ {kids} ] /Count {n} >>").as_bytes());
        for (i, &(w, h)) in page_sizes_pt.iter().enumerate() {
            let page_id = 3 + i * 2;
            let content_id = 4 + i * 2;
            let resources = if raster { format!("<< /XObject << /Im0 {img_obj} 0 R >> >>") } else { "<< >>".into() };
            write_obj(
                &mut out,
                &mut offsets,
                page_id,
                format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}] /Resources {resources} /Contents {content_id} 0 R >>").as_bytes(),
            );
            let stream = if raster {
                format!("q {w} 0 0 {h} 0 0 cm /Im0 Do Q")
            } else {
                format!("0 0 0 RG 1 w 10 10 {} {} re S", (w - 20.0).max(1.0), (h - 20.0).max(1.0))
            };
            write_obj(&mut out, &mut offsets, content_id, format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()).as_bytes());
        }
        if raster {
            // 2x2 RGB raw image: 12 bytes
            let raw: [u8; 12] = [255, 0, 0, 0, 255, 0, 0, 0, 255, 40, 40, 40];
            let mut body = format!(
                "<< /Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length {} >>\nstream\n",
                raw.len()
            )
            .into_bytes();
            body.extend_from_slice(&raw);
            body.extend_from_slice(b"\nendstream");
            write_obj(&mut out, &mut offsets, img_obj, &body);
        }
        let xref_pos = out.len();
        let total = offsets.len() + 1;
        out.extend_from_slice(format!("xref\n0 {total}\n0000000000 65535 f \n").as_bytes());
        for off in offsets {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {total} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n").as_bytes());
        out
    }

    #[test]
    fn old_json_is_backward_compatible_and_validates_pdf_and_crop_fields() {
        let old = json!({"file": "scan.png", "width_px": 100, "height_px": 80, "scale": 0.2});
        let u = Underlay::parse(&old).unwrap();
        assert_eq!((u.page, u.dpi, u.crop), (None, None, None));
        let serialized = u.to_json();
        assert!(serialized.get("page").is_none());
        assert!(serialized.get("dpi").is_none());
        assert!(serialized.get("crop").is_none());

        let with_pdf_crop = json!({
            "file": "sheet.pdf", "width_px": 200, "height_px": 100, "scale": 0.127,
            "page": 2, "dpi": 200, "crop": [10, 20, 50, 40]
        });
        let parsed = Underlay::parse(&with_pdf_crop).unwrap();
        assert_eq!(parsed.page, Some(2));
        assert_eq!(parsed.dpi, Some(200));
        assert_eq!(parsed.crop, Some([10, 20, 50, 40]));
        assert!(parsed.is_pdf());

        for bad in [
            json!({"file": "a.pdf", "width_px": 100, "height_px": 100, "scale": 1, "page": 0}),
            json!({"file": "a.pdf", "width_px": 100, "height_px": 100, "scale": 1, "dpi": 10}),
            json!({"file": "a.pdf", "width_px": 100, "height_px": 100, "scale": 1, "dpi": 5000}),
            json!({"file": "a.png", "width_px": 100, "height_px": 100, "scale": 1, "crop": [10, 10, 0, 10]}),
            json!({"file": "a.png", "width_px": 100, "height_px": 100, "scale": 1, "crop": [90, 10, 20, 10]}),
            json!({"file": "a.png", "width_px": 100, "height_px": 100, "scale": 1, "crop": [10, 90, 10, 20]}),
        ] {
            assert!(Underlay::parse(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn crop_preserves_pixel_world_coordinates_anchors_and_width_mm() {
        let u = Underlay {
            file: "scan.png".into(),
            width_px: 100,
            height_px: 80,
            scale: 0.5,
            center: [12.0, -7.0],
            rotation_deg: 25.0,
            opacity: DEFAULT_OPACITY,
            visible: true,
            locked: false,
            page: None,
            dpi: None,
            crop: None,
        };
        let test_px = [35.0, 42.0];
        let world_before = u.pixel_to_world(test_px);
        let cropped = u.with_crop(Some([20, 10, 60, 40])).unwrap();
        let world_after = cropped.pixel_to_world(test_px);
        assert!((world_before[0] - world_after[0]).abs() < 1e-12 && (world_before[1] - world_after[1]).abs() < 1e-12);
        assert!((cropped.width_mm() - 30.0).abs() < 1e-12, "cropped width is 60 * 0.5 = 30 mm");
        let anchors = cropped.anchor_points_pixels();
        assert_eq!(anchors[0], [20.0, 10.0]);
        assert_eq!(anchors[2], [80.0, 50.0]);
        assert_eq!(anchors[8], [50.0, 30.0]);
        assert!(cropped.contains_pixel([50.0, 30.0]));
        assert!(!cropped.contains_pixel([5.0, 5.0]));

        // Resetting crop restores original width_mm and keeps pixels at identical world coordinates.
        let reset = cropped.with_crop(None).unwrap();
        let world_reset = reset.pixel_to_world(test_px);
        assert!((world_before[0] - world_reset[0]).abs() < 1e-12 && (world_before[1] - world_reset[1]).abs() < 1e-12);
        assert!((reset.width_mm() - 50.0).abs() < 1e-12);

        // Changing width_mm on a cropped underlay keeps the cropped centre fixed.
        let old_centre = cropped.anchor_points_world()[8];
        let resized = cropped.with_width_mm(60.0).unwrap();
        let new_centre = resized.anchor_points_world()[8];
        assert!((resized.width_mm() - 60.0).abs() < 1e-12);
        assert!((old_centre[0] - new_centre[0]).abs() < 1e-10 && (old_centre[1] - new_centre[1]).abs() < 1e-10);
    }

    #[test]
    fn pdf_multipage_and_raster_decode_with_physical_scale() {
        // Two-page vector PDF: page 1 is 144x72 pt (2x1 inch = 50.8x25.4 mm), page 2 is 72x144 pt.
        let vec_pdf = build_test_pdf(&[(144.0, 72.0), (72.0, 144.0)], false);
        assert!(is_pdf_bytes(&vec_pdf));
        let p1 = decode_bytes_with_options(&vec_pdf, Some(1), Some(72)).unwrap();
        assert_eq!(p1.size, [144, 72]);
        let info1 = p1.pdf.unwrap();
        assert_eq!((info1.page, info1.page_count, info1.dpi), (1, 2, 72));
        let scale1 = p1.pdf_initial_scale_mm().unwrap();
        assert!((scale1 * f64::from(p1.size[0]) - 50.8).abs() < 1e-6, "page 1 width is 50.8 mm");

        let p2 = decode_bytes_with_options(&vec_pdf, Some(2), Some(144)).unwrap();
        assert_eq!(p2.size, [144, 288]);
        let scale2 = p2.pdf_initial_scale_mm().unwrap();
        assert!((scale2 * f64::from(p2.size[0]) - 25.4).abs() < 1e-6, "page 2 width is 25.4 mm");

        // Out-of-range page and invalid DPI fail cleanly.
        assert!(decode_bytes_with_options(&vec_pdf, Some(3), Some(72)).is_err());
        assert!(decode_bytes_with_options(&vec_pdf, Some(0), Some(72)).is_err());
        assert!(decode_bytes_with_options(&vec_pdf, Some(1), Some(10)).is_err());

        // Raster-scan PDF renders non-white pixels.
        let raster_pdf = build_test_pdf(&[(72.0, 72.0)], true);
        let r = decode_bytes_with_options(&raster_pdf, Some(1), Some(72)).unwrap();
        assert_eq!(r.size, [72, 72]);
        assert!(r.image.pixels.iter().any(|c| c.r() != 255 || c.g() != 255 || c.b() != 255));
    }

    #[test]
    fn pdf_generated_by_mcadr_drawing_renders_as_underlay() {
        let dir = std::env::temp_dir().join(format!("mcadr-underlay-drawing-pdf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (models, drawings) = (dir.join("models"), dir.join("drawings"));
        std::fs::create_dir_all(&models).unwrap();
        std::fs::create_dir_all(&drawings).unwrap();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        std::fs::copy(root.join("tests/models/flange.json"), models.join("flange.json")).unwrap();
        let drawing = drawings.join("flange.drawing.json");
        std::fs::copy(root.join("tests/drawings/flange.drawing.json"), &drawing).unwrap();
        let pdf_path = dir.join("flange.pdf");
        mcadr_model::drawing::write_pdf_files([drawing.as_path()], None, None, &pdf_path, Default::default()).unwrap();

        let img = decode_file_with_options(&pdf_path, Some(1), Some(72)).unwrap();
        assert!(img.size[0] > 100 && img.size[1] > 100);
        assert_eq!(img.pdf.unwrap().page_count, 1);
        assert!(img.image.pixels.iter().any(|c| c.r() < 200 || c.g() < 200 || c.b() < 200), "drawing lines rendered");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn crop_edge_snap_and_handle_resize_work() {
        // 100x80 white image with a dark filled rectangle [30..70, 20..60].
        let mut rgba = vec![255u8; 100 * 80 * 4];
        for y in 20..60 {
            for x in 30..70 {
                let o = (y * 100 + x) * 4;
                rgba[o] = 0;
                rgba[o + 1] = 0;
                rgba[o + 2] = 0;
            }
        }
        let img = egui::ColorImage::from_rgba_unmultiplied([100, 80], &rgba);
        let cfg = Underlay {
            file: "box.png".into(),
            width_px: 100,
            height_px: 80,
            scale: 1.0,
            center: [0.0, 0.0],
            rotation_deg: 0.0,
            opacity: DEFAULT_OPACITY,
            visible: true,
            locked: false,
            page: None,
            dpi: None,
            crop: None,
        };
        let mut state = UnderlayState::default();
        state.set_loaded(cfg.clone(), PathBuf::from("box.png"), ImageData { size: [100, 80], image: Arc::new(img), pdf: None });

        // Clicking near (27, 23) should magnetically snap to the dark rectangle corner (30, 20).
        let (pt, snapped) = state.snap_pixel_to_edge(&cfg, [27, 23], 8, None);
        assert!(snapped);
        assert_eq!(pt, [30, 20]);

        // Handle resize moves only the dragged side/corner.
        assert_eq!(SketchEdit::resize_crop_rect([30, 20, 40, 40], CropHandle::Right, [80, 35]), [30, 20, 50, 40]);
        assert_eq!(SketchEdit::resize_crop_rect([30, 20, 40, 40], CropHandle::TopLeft, [25, 15]), [25, 15, 45, 45]);
    }

    #[test]
    fn crop_snaps_to_non_rectangular_content_bounds_in_empty_corner() {
        // 120x100 white image with a dark diamond centered at (60, 40), radius 20 (bounds x=40..=80, y=20..=60),
        // whose top-left bounding corner (40, 20) is pure white, plus a distractor blob at bottom-left [10..20, 85..95].
        let mut rgba = vec![255u8; 120 * 100 * 4];
        for y in 0..100i32 {
            for x in 0..120i32 {
                let in_diamond = (x - 60).abs() + (y - 40).abs() <= 20;
                let in_distractor = (10..20).contains(&x) && (85..95).contains(&y);
                if in_diamond || in_distractor {
                    let o = ((y as usize) * 120 + (x as usize)) * 4;
                    rgba[o] = 0;
                    rgba[o + 1] = 0;
                    rgba[o + 2] = 0;
                }
            }
        }
        let img = egui::ColorImage::from_rgba_unmultiplied([120, 100], &rgba);
        let cfg = Underlay {
            file: "diamond.png".into(),
            width_px: 120,
            height_px: 100,
            scale: 1.0,
            center: [0.0, 0.0],
            rotation_deg: 0.0,
            opacity: DEFAULT_OPACITY,
            visible: true,
            locked: false,
            page: None,
            dpi: None,
            crop: None,
        };
        let mut state = UnderlayState::default();
        state.set_loaded(cfg.clone(), PathBuf::from("diamond.png"), ImageData { size: [120, 100], image: Arc::new(img), pdf: None });

        // Hovering in empty white space near the diamond's top-left bounding corner (36, 17)
        // must snap magnetically to (40, 20) despite no dark pixels near (40, 20) and the bottom-left distractor.
        let (pt_tl, snapped_tl) = state.snap_pixel_to_edge(&cfg, [36, 17], 10, None);
        assert!(snapped_tl);
        assert_eq!(pt_tl, [40, 20]);

        // Dragging bottom-right near (84, 63) with active span from (40, 20) snaps to (81, 61) (exclusive outer edge).
        let (pt_br, snapped_br) = state.snap_pixel_to_edge(&cfg, [84, 63], 10, Some(([40, 84], [20, 63])));
        assert!(snapped_br);
        assert_eq!(pt_br, [81, 61]);
    }
}
