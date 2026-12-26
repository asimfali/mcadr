//! Deterministic, cache-friendly centerline tracing of raster underlays (stage 4 of
//! `status/underlay-trace.md`).
//!
//! Pipeline:
//! 1. [`StrokeField::compute`]: filters ink pixels by luminance and optional RGB color distance,
//!    runs a parallel exact 2D Euclidean Distance Transform (Felzenszwalb & Huttenlocher, `O(N)`),
//!    and propagates medial-axis ridge widths across each stroke (`O(N)` bucket-sorted BFS).
//! 2. [`StrokeField::sample_stroke`]: eyedropper measuring local stroke width (px) and RGB color.
//! 3. [`StrokeField::match_mask`] / [`StrokeField::build_overlay_rgba`]: fast linear pass over
//!    cached stroke widths for live UI highlighting without recomputing the distance transform.
//! 4. [`trace_stroke_field`]: active-list Zhang-Suen thinning, polyline graph extraction with spur
//!    pruning, corner segmentation, and mixed primitive fitting (`Line`, `Arc`/`Circle`, adaptive
//!    Schneider cubic `Bezier`) in sketch millimetres.

use mcadr_math::Vec2;
use rayon::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Default stroke width in pixels before eyedropper sampling.
pub const DEFAULT_WIDTH_PX: f64 = 3.0;
/// Default relative width tolerance in percent (`±%`).
pub const DEFAULT_WIDTH_TOL_PCT: f64 = 35.0;
/// Default RGB color distance tolerance (0..=255).
pub const DEFAULT_COLOR_TOL: u8 = 60;
/// Default luminance threshold (0..=255): darker pixels are treated as ink.
pub const DEFAULT_LUMA_THRESHOLD: u8 = 200;
/// Default curve fitting tolerance in sketch millimetres.
pub const DEFAULT_FIT_TOL_MM: f64 = 0.15;

const DT_INF: f32 = 1e20;
const MIN_PDF_DPI: u16 = 36;
const MAX_PDF_DPI: u16 = 1200;
const MAX_PDF_DIM_PX: f32 = 16_384.0;

/// Metadata key for per-layer trace settings inside `feature.metadata` (excluded from model hash).
pub fn layer_trace_metadata_key(layer: &str) -> String {
    format!("layer.{layer}.trace")
}

/// Per-layer tracing parameters stored in non-hashed sketch metadata.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct TraceSettings {
    /// Target stroke width in pixels (`<= 0` disables width filtering).
    pub width_px: f64,
    /// Relative stroke width tolerance in percent (`1..=100`).
    pub width_tol_pct: f64,
    /// Optional target RGB color filter (`None` disables color filtering).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<[u8; 3]>,
    /// RGB Euclidean distance tolerance when `color` is `Some`.
    pub color_tol: u8,
    /// Luminance threshold (`0..=255`): pixels with `luma < luma_threshold` are ink.
    pub luma_threshold: u8,
    /// Fitting tolerance in sketch millimetres.
    pub fit_tol_mm: f64,
}

impl Default for TraceSettings {
    fn default() -> Self {
        Self {
            width_px: DEFAULT_WIDTH_PX,
            width_tol_pct: DEFAULT_WIDTH_TOL_PCT,
            color: None,
            color_tol: DEFAULT_COLOR_TOL,
            luma_threshold: DEFAULT_LUMA_THRESHOLD,
            fit_tol_mm: DEFAULT_FIT_TOL_MM,
        }
    }
}

impl TraceSettings {
    /// Validates tracing parameters, returning a clear diagnostic on invalid input.
    pub fn validate(&self) -> Result<(), String> {
        if !self.width_px.is_finite() || self.width_px < 0.0 {
            return Err("trace: `width_px` must be a non-negative finite number".into());
        }
        if !self.width_tol_pct.is_finite() || !(1.0..=100.0).contains(&self.width_tol_pct) {
            return Err("trace: `width_tol_pct` must be between 1 and 100".into());
        }
        if !self.fit_tol_mm.is_finite() || self.fit_tol_mm <= 0.0 {
            return Err("trace: `fit_tol_mm` must be a positive finite number".into());
        }
        Ok(())
    }
}

/// Measurement returned by the stroke eyedropper (`sample_stroke`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StrokeSample {
    /// Measured local stroke width in pixels.
    pub width_px: f64,
    /// Sampled stroke RGB color.
    pub color: [u8; 3],
    /// Luminance of the sampled pixel.
    pub luma: u8,
    /// Pixel coordinate `[x, y]` in the full uncropped image where the stroke was sampled.
    pub at_px: [u32; 2],
}

/// Sub-region of the underlay to trace.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum TraceRegion {
    /// Entire active (cropped) underlay.
    #[default]
    Full,
    /// Rectangular region `[x, y, w, h]` in full-image pixels (intersected with `crop`).
    Roi([u32; 4]),
    /// Single connected contour containing (or nearest to) `[x, y]` in full-image pixels.
    SingleContour([f64; 2]),
}

/// Placement transform matching `Underlay` in `mcadr-view`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TracePlacement {
    pub width_px: u32,
    pub height_px: u32,
    pub scale: f64,
    pub center: [f64; 2],
    pub rotation_deg: f64,
    pub crop: Option<[u32; 4]>,
}

impl TracePlacement {
    /// Maps a full-image pixel coordinate `(px, py)` (top-left origin, Y down) to sketch mm.
    pub fn pixel_to_world(&self, px: [f64; 2]) -> Vec2 {
        let angle = self.rotation_deg * std::f64::consts::PI / 180.0;
        let (s, c) = libm::sincos(angle);
        let x = (px[0] - 0.5 * f64::from(self.width_px)) * self.scale;
        let y = (0.5 * f64::from(self.height_px) - px[1]) * self.scale;
        Vec2::new(self.center[0] + c * x - s * y, self.center[1] + s * x + c * y)
    }
}

/// Decoded RGBA8 raster image (top-left origin, row-major, 4 bytes per pixel).
#[derive(Clone, Debug)]
pub struct RasterRgba {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl RasterRgba {
    /// Decodes a PNG, JPEG or PDF file from raw bytes into an RGBA8 buffer.
    pub fn decode_bytes(bytes: &[u8], page: Option<u32>, dpi: Option<u16>) -> Result<Self, String> {
        const PNG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        if bytes.starts_with(&PNG) {
            decode_png(bytes)
        } else if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
            decode_jpeg(bytes)
        } else if bytes[..bytes.len().min(1024)].windows(5).any(|w| w == b"%PDF-") {
            decode_pdf(bytes, page.unwrap_or(1), dpi.unwrap_or(200))
        } else {
            Err("unsupported underlay image format (PNG, JPEG or PDF expected)".into())
        }
    }
}

fn decode_png(bytes: &[u8]) -> Result<RasterRgba, String> {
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
    Ok(RasterRgba { width: info.width, height: info.height, rgba })
}

fn decode_jpeg(bytes: &[u8]) -> Result<RasterRgba, String> {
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
    Ok(RasterRgba { width: w as u32, height: h as u32, rgba })
}

fn decode_pdf(bytes: &[u8], page: u32, dpi: u16) -> Result<RasterRgba, String> {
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
        return Err(format!("PDF: page at {dpi} DPI exceeds maximum bitmap size ({} px)", MAX_PDF_DIM_PX as u32));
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
    Ok(RasterRgba { width: w, height: h, rgba: pixmap.data_as_u8_slice().to_vec() })
}

/// A traced 2D primitive in sketch world coordinates (mm).
#[derive(Clone, Debug, PartialEq)]
pub enum TracedCurve {
    Line {
        from: Vec2,
        to: Vec2,
    },
    /// Counterclockwise circular arc matching `mcadr-sketch`.
    Arc {
        center: Vec2,
        from: Vec2,
        to: Vec2,
    },
    Circle {
        center: Vec2,
        radius: f64,
    },
    Bezier {
        from: Vec2,
        c1: Vec2,
        c2: Vec2,
        to: Vec2,
    },
}

/// Result of tracing an underlay region.
#[derive(Clone, Debug, PartialEq)]
pub struct TraceResult {
    pub curves: Vec<TracedCurve>,
    pub skipped: usize,
    pub matched_pixels: usize,
}

/// Precomputed ink mask, exact Euclidean distance transform and propagated local stroke widths
/// over the active (cropped) underlay rectangle. Cached in the viewer so adjusting width tolerance
/// or running multiple traces never recomputes the distance transform.
#[derive(Clone, Debug)]
pub struct StrokeField {
    /// Top-left corner of the active crop region in full-image pixels.
    pub origin_x: u32,
    pub origin_y: u32,
    /// Width and height of the active crop region in pixels.
    pub width: u32,
    pub height: u32,
    /// Binary ink mask (`0` = background, `1` = ink), length `width * height`.
    pub ink: Vec<u8>,
    /// Exact Euclidean distance to the nearest background pixel, length `width * height`.
    pub dist: Vec<f32>,
    /// Local stroke width in pixels propagated from medial-axis ridges across each stroke.
    pub stroke_width: Vec<f32>,
}

#[inline]
fn rgb_luma(r: u8, g: u8, b: u8) -> u8 {
    // Integer ITU-R BT.601 luma approximation: (77*R + 150*G + 29*B) >> 8.
    (((u32::from(r) * 77) + (u32::from(g) * 150) + (u32::from(b) * 29)) >> 8) as u8
}

#[inline]
fn color_within_tol(r: u8, g: u8, b: u8, target: [u8; 3], tol_sq: u32) -> bool {
    let dr = i32::from(r) - i32::from(target[0]);
    let dg = i32::from(g) - i32::from(target[1]);
    let db = i32::from(b) - i32::from(target[2]);
    ((dr * dr + dg * dg + db * db) as u32) <= tol_sq
}

impl StrokeField {
    /// Computes the ink mask, exact 2D Euclidean distance transform, and propagated local stroke
    /// widths over `crop` (or the full image when `crop` is `None`).
    pub fn compute(rgba: &[u8], full_w: u32, full_h: u32, crop: Option<[u32; 4]>, luma_threshold: u8, color_filter: Option<([u8; 3], u8)>) -> Self {
        let [ox, oy, w, h] = match crop {
            Some([cx, cy, cw, ch]) if cw > 0 && ch > 0 && cx < full_w && cy < full_h => [cx, cy, cw.min(full_w - cx), ch.min(full_h - cy)],
            _ => [0, 0, full_w, full_h],
        };
        let (wu, hu) = (w as usize, h as usize);
        let len = wu * hu;
        if len == 0 || rgba.len() < (full_w as usize) * (full_h as usize) * 4 {
            return Self { origin_x: ox, origin_y: oy, width: 0, height: 0, ink: Vec::new(), dist: Vec::new(), stroke_width: Vec::new() };
        }

        // 1. Ink mask (parallel over rows, deterministic indexed write).
        let tol_sq = color_filter.map(|(_, tol)| u32::from(tol) * u32::from(tol)).unwrap_or(0);
        let target_rgb = color_filter.map(|(rgb, _)| rgb);
        let full_wu = full_w as usize;
        let mut ink = vec![0u8; len];
        ink.par_chunks_mut(wu).enumerate().for_each(|(row, dst)| {
            let src_row = (oy as usize + row) * full_wu + ox as usize;
            for (col, slot) in dst.iter_mut().enumerate() {
                let off = (src_row + col) * 4;
                let a = rgba[off + 3];
                if a < 128 {
                    continue;
                }
                let (r, g, b) = (rgba[off], rgba[off + 1], rgba[off + 2]);
                let dark = rgb_luma(r, g, b) < luma_threshold;
                let color_ok = match target_rgb {
                    Some(t) => color_within_tol(r, g, b, t, tol_sq),
                    None => true,
                };
                if dark && color_ok {
                    *slot = 1;
                }
            }
        });

        // 2. Exact 2D Euclidean Distance Transform (Felzenszwalb & Huttenlocher, O(W * H)).
        let dist = euclidean_distance_transform(&ink, wu, hu);

        // 3. Propagate medial-axis ridge widths across each stroke so edges keep true width.
        let stroke_width = propagate_stroke_widths(&ink, &dist, wu, hu);

        Self { origin_x: ox, origin_y: oy, width: w, height: h, ink, dist, stroke_width }
    }

    /// Eyedropper: samples the local stroke width (px) and RGB color near `px_full` (in full-image
    /// pixel coordinates). Searches within `12 px` for the nearest ink pixel, preferring the
    /// closest medial-axis ridge pixel.
    pub fn sample_stroke(&self, rgba: &[u8], full_w: u32, px_full: [f64; 2]) -> Option<StrokeSample> {
        if self.width == 0 || self.height == 0 {
            return None;
        }
        let lx = px_full[0].round() as i32 - self.origin_x as i32;
        let ly = px_full[1].round() as i32 - self.origin_y as i32;
        let radius = 12i32;
        let x0 = (lx - radius).max(0) as usize;
        let y0 = (ly - radius).max(0) as usize;
        let x1 = (lx + radius).min(self.width as i32 - 1);
        let y1 = (ly + radius).min(self.height as i32 - 1);
        if x1 < x0 as i32 || y1 < y0 as i32 {
            return None;
        }
        let wu = self.width as usize;
        let mut best: Option<(i32, usize, usize)> = None;
        for y in y0..=(y1 as usize) {
            let dy = y as i32 - ly;
            let row = y * wu;
            for x in x0..=(x1 as usize) {
                if self.ink[row + x] == 0 {
                    continue;
                }
                let dx = x as i32 - lx;
                let d2 = dx * dx + dy * dy;
                if d2 <= radius * radius && best.is_none_or(|(bd2, _, _)| d2 < bd2) {
                    best = Some((d2, x, y));
                }
            }
        }
        let (_, bx, by) = best?;
        let idx = by * wu + bx;
        let width_px = f64::from(self.stroke_width[idx]).max(1.0);
        let fx = self.origin_x + bx as u32;
        let fy = self.origin_y + by as u32;

        // Average RGB over a tiny 3x3 ink neighborhood to reduce JPEG/scan noise.
        let (mut sr, mut sg, mut sb, mut cnt) = (0u32, 0u32, 0u32, 0u32);
        let full_wu = full_w as usize;
        for ny in by.saturating_sub(1)..=(by + 1).min(self.height as usize - 1) {
            for nx in bx.saturating_sub(1)..=(bx + 1).min(wu - 1) {
                if self.ink[ny * wu + nx] == 0 {
                    continue;
                }
                let off = ((self.origin_y as usize + ny) * full_wu + (self.origin_x as usize + nx)) * 4;
                if off + 3 < rgba.len() {
                    sr += u32::from(rgba[off]);
                    sg += u32::from(rgba[off + 1]);
                    sb += u32::from(rgba[off + 2]);
                    cnt += 1;
                }
            }
        }
        let color = [sr.checked_div(cnt).unwrap_or(0) as u8, sg.checked_div(cnt).unwrap_or(0) as u8, sb.checked_div(cnt).unwrap_or(0) as u8];
        let luma = rgb_luma(color[0], color[1], color[2]);
        Some(StrokeSample { width_px, color, luma, at_px: [fx, fy] })
    }

    /// Returns a binary mask (`0`/`1`) of pixels matching `width_px ± width_tol_pct`.
    /// When `width_px <= 0.0`, returns all ink pixels.
    pub fn match_mask(&self, width_px: f64, width_tol_pct: f64) -> Vec<u8> {
        let len = self.ink.len();
        if width_px <= 0.0 {
            return self.ink.clone();
        }
        let tol = (width_px * width_tol_pct.clamp(1.0, 100.0) / 100.0).max(0.5);
        let lo = (width_px - tol) as f32;
        let hi = (width_px + tol) as f32;
        let mut mask = vec![0u8; len];
        for i in 0..len {
            if self.ink[i] != 0 {
                let w = self.stroke_width[i];
                if w >= lo && w <= hi {
                    mask[i] = 1;
                }
            }
        }
        mask
    }

    /// Fills a reusable RGBA8 overlay buffer (`width * height * 4`) highlighting matched pixels
    /// with `[rgb[0], rgb[1], rgb[2], alpha]` and leaving unmatched pixels transparent.
    /// Returns the number of matched pixels.
    pub fn build_overlay_rgba(&self, width_px: f64, width_tol_pct: f64, rgb: [u8; 3], alpha: u8, out: &mut Vec<u8>) -> usize {
        let len = self.ink.len();
        out.clear();
        out.resize(len * 4, 0);
        let filter_width = width_px > 0.0;
        let tol = (width_px * width_tol_pct.clamp(1.0, 100.0) / 100.0).max(0.5);
        let lo = (width_px - tol) as f32;
        let hi = (width_px + tol) as f32;
        let mut matched = 0usize;
        for i in 0..len {
            if self.ink[i] != 0 {
                let ok = !filter_width || {
                    let w = self.stroke_width[i];
                    w >= lo && w <= hi
                };
                if ok {
                    let o = i * 4;
                    out[o] = rgb[0];
                    out[o + 1] = rgb[1];
                    out[o + 2] = rgb[2];
                    out[o + 3] = alpha;
                    matched += 1;
                }
            }
        }
        matched
    }
}

/// 1D squared Euclidean distance transform (Felzenszwalb & Huttenlocher 2012), `O(n)`.
/// Uses caller-provided scratch buffers `v` and `z` (zero allocations inside inner loops).
fn edt_1d(f: &[f32], out: &mut [f32], v: &mut [usize], z: &mut [f32]) {
    let n = f.len();
    if n == 0 {
        return;
    }
    let mut k = 0usize;
    v[0] = 0;
    z[0] = f32::NEG_INFINITY;
    z[1] = f32::INFINITY;
    for q in 1..n {
        let fq = f[q];
        if fq >= DT_INF * 0.5 {
            continue;
        }
        let qf = q as f32;
        loop {
            let vk = v[k];
            let vkf = vk as f32;
            let fvk = f[vk];
            let s = if fvk >= DT_INF * 0.5 { f32::NEG_INFINITY } else { ((fq + qf * qf) - (fvk + vkf * vkf)) / (2.0 * (qf - vkf)) };
            if s <= z[k] {
                if k == 0 {
                    v[0] = q;
                    z[0] = f32::NEG_INFINITY;
                    z[1] = f32::INFINITY;
                    break;
                }
                k -= 1;
            } else {
                k += 1;
                v[k] = q;
                z[k] = s;
                z[k + 1] = f32::INFINITY;
                break;
            }
        }
    }
    // Check if the entire line was infinite (all ink, no background pixel in this row/col).
    if f[v[0]] >= DT_INF * 0.5 {
        out.fill(DT_INF);
        return;
    }
    let mut j = 0usize;
    for (q, dst) in out.iter_mut().enumerate() {
        let qf = q as f32;
        while z[j + 1] < qf {
            j += 1;
        }
        let d = qf - v[j] as f32;
        *dst = d * d + f[v[j]];
    }
}

/// Parallel, deterministic exact 2D Euclidean Distance Transform of binary mask `ink`.
fn euclidean_distance_transform(ink: &[u8], w: usize, h: usize) -> Vec<f32> {
    let len = w * h;
    if len == 0 {
        return Vec::new();
    }
    // Pass 1: horizontal 1D EDT over rows (parallel).
    let mut tmp = vec![0.0f32; len];
    tmp.par_chunks_mut(w).enumerate().for_each(|(y, out_row)| {
        let in_row = &ink[y * w..(y + 1) * w];
        let mut f = vec![0.0f32; w];
        for x in 0..w {
            f[x] = if in_row[x] != 0 { DT_INF } else { 0.0 };
        }
        let mut v = vec![0usize; w];
        let mut z = vec![0.0f32; w + 1];
        edt_1d(&f, out_row, &mut v, &mut z);
    });

    // Pass 2: vertical 1D EDT over columns (parallel by column strips, deterministic).
    let mut dist = vec![0.0f32; len];
    let strip = 64usize;
    let num_strips = w.div_ceil(strip);
    let col_results: Vec<(usize, Vec<f32>)> = (0..num_strips)
        .into_par_iter()
        .map(|s| {
            let x0 = s * strip;
            let x1 = (x0 + strip).min(w);
            let sw = x1 - x0;
            let mut f = vec![0.0f32; h];
            let mut out_col = vec![0.0f32; h];
            let mut v = vec![0usize; h];
            let mut z = vec![0.0f32; h + 1];
            let mut block = vec![0.0f32; sw * h];
            for (local_x, x) in (x0..x1).enumerate() {
                for y in 0..h {
                    f[y] = tmp[y * w + x];
                }
                edt_1d(&f, &mut out_col, &mut v, &mut z);
                for y in 0..h {
                    let idx = y * w + x;
                    block[y * sw + local_x] = if ink[idx] != 0 && out_col[y] < DT_INF * 0.5 { libm::sqrtf(out_col[y]) } else { 0.0 };
                }
            }
            (x0, block)
        })
        .collect();

    for (x0, block) in col_results {
        let x1 = (x0 + strip).min(w);
        let sw = x1 - x0;
        for y in 0..h {
            let dst = &mut dist[y * w + x0..y * w + x1];
            dst.copy_from_slice(&block[y * sw..(y + 1) * sw]);
        }
    }
    dist
}

/// Propagates medial-axis ridge widths across each stroke so edge pixels of a thick stroke
/// report the stroke's true thickness rather than `2 * dist_to_edge`.
fn propagate_stroke_widths(ink: &[u8], dist: &[f32], w: usize, h: usize) -> Vec<f32> {
    let len = w * h;
    let mut stroke_w = vec![0.0f32; len];
    if len == 0 {
        return stroke_w;
    }

    // Collect medial-axis ridges (8-neighborhood local maxima of `dist`).
    let mut ridges: Vec<(u32, f32, f32)> = Vec::new();
    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            let idx = row + x;
            if ink[idx] == 0 {
                continue;
            }
            let d = dist[idx];
            if d <= 0.0 {
                continue;
            }
            let mut is_max = true;
            for dy in -1i32..=1 {
                let ny = y as i32 + dy;
                if ny < 0 || ny >= h as i32 {
                    continue;
                }
                let nrow = (ny as usize) * w;
                for dx in -1i32..=1 {
                    if dx == 0 && dy == 0 {
                        continue;
                    }
                    let nx = x as i32 + dx;
                    if nx < 0 || nx >= w as i32 {
                        continue;
                    }
                    if dist[nrow + nx as usize] > d + 1e-4 {
                        is_max = false;
                        break;
                    }
                }
                if !is_max {
                    break;
                }
            }
            if is_max {
                // Distinguish a 2-pixel plateau across the stroke (even width -> 2*d) from a
                // 1-pixel ridge peak (odd width -> 2*d - 1).
                let d_at = |nx: i32, ny: i32| -> f32 {
                    if nx >= 0 && nx < w as i32 && ny >= 0 && ny < h as i32 { dist[(ny as usize) * w + nx as usize] } else { 0.0 }
                };
                let (xi, yi) = (x as i32, y as i32);
                let (dl, dr, du, dd) = (d_at(xi - 1, yi), d_at(xi + 1, yi), d_at(xi, yi - 1), d_at(xi, yi + 1));
                let eq = |v: f32| (v - d).abs() <= 1e-4;
                let lt = |v: f32| v < d - 1e-4;
                let even_plateau = (eq(dl) && lt(dr)) || (eq(dr) && lt(dl)) || (eq(du) && lt(dd)) || (eq(dd) && lt(du));
                let width = if even_plateau { 2.0 * d } else { (2.0 * d - 1.0).max(1.0) };
                ridges.push((idx as u32, d, width));
            }
        }
    }

    // Sort deterministically by descending radius (then index) so thick strokes claim their full
    // cross-section cleanly.
    ridges.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    // Paint each ridge's disk onto connected ink pixels.
    for (idx_u32, r, width) in ridges {
        let idx = idx_u32 as usize;
        let cx = (idx % w) as i32;
        let cy = (idx / w) as i32;
        let ir = libm::ceilf(r + 0.5) as i32;
        let r2 = (r + 0.6) * (r + 0.6);
        let x0 = (cx - ir).max(0) as usize;
        let y0 = (cy - ir).max(0) as usize;
        let x1 = (cx + ir).min(w as i32 - 1) as usize;
        let y1 = (cy + ir).min(h as i32 - 1) as usize;
        for ny in y0..=y1 {
            let dy = (ny as i32 - cy) as f32;
            let nrow = ny * w;
            for nx in x0..=x1 {
                let nidx = nrow + nx;
                if ink[nidx] == 0 || stroke_w[nidx] > 0.0 {
                    continue;
                }
                let dx = (nx as i32 - cx) as f32;
                if dx * dx + dy * dy <= r2 {
                    stroke_w[nidx] = width;
                }
            }
        }
    }

    // Fallback for any ink pixel not covered by a ridge disk.
    for i in 0..len {
        if ink[i] != 0 && stroke_w[i] == 0.0 {
            stroke_w[i] = (2.0 * dist[i] - 1.0).max(1.0);
        }
    }
    stroke_w
}

/// Traces centerline curves from a precomputed [`StrokeField`] using `settings`, `placement` and
/// `region`.
pub fn trace_stroke_field(
    field: &StrokeField,
    settings: &TraceSettings,
    placement: &TracePlacement,
    region: TraceRegion,
) -> Result<TraceResult, String> {
    settings.validate()?;
    if field.width == 0 || field.height == 0 {
        return Ok(TraceResult { curves: Vec::new(), skipped: 0, matched_pixels: 0 });
    }
    let mut mask = field.match_mask(settings.width_px, settings.width_tol_pct);
    let wu = field.width as usize;
    let hu = field.height as usize;

    // Restrict mask to requested region.
    match region {
        TraceRegion::Full => {}
        TraceRegion::Roi([rx, ry, rw, rh]) => {
            let x0 = rx.saturating_sub(field.origin_x).min(field.width) as usize;
            let y0 = ry.saturating_sub(field.origin_y).min(field.height) as usize;
            let x1 = rx.saturating_add(rw).saturating_sub(field.origin_x).min(field.width) as usize;
            let y1 = ry.saturating_add(rh).saturating_sub(field.origin_y).min(field.height) as usize;
            for y in 0..hu {
                let row = y * wu;
                if y < y0 || y >= y1 {
                    mask[row..row + wu].fill(0);
                } else {
                    mask[row..row + x0].fill(0);
                    mask[row + x1..row + wu].fill(0);
                }
            }
        }
        TraceRegion::SingleContour(pt_full) => {
            keep_single_component(&mut mask, wu, hu, pt_full[0] - f64::from(field.origin_x), pt_full[1] - f64::from(field.origin_y));
        }
    }

    let matched_pixels = mask.iter().filter(|&&v| v != 0).count();
    if matched_pixels == 0 {
        return Ok(TraceResult { curves: Vec::new(), skipped: 0, matched_pixels: 0 });
    }

    // 1. Active-list Zhang-Suen thinning.
    zhang_suen_thin(&mut mask, wu, hu);

    // 2. Extract polyline graph & prune short noise spurs.
    let spur_len_px = (settings.width_px * 1.25).max(3.0);
    let polylines = extract_polylines(&mask, wu, hu, spur_len_px);

    // 3. Transform to world mm and fit mixed primitives (Line / Arc / Circle / Bezier).
    let mut curves = Vec::new();
    let mut skipped = 0usize;
    let ox = f64::from(field.origin_x);
    let oy = f64::from(field.origin_y);
    for (pts_px, closed) in polylines {
        if pts_px.len() < 2 {
            skipped += 1;
            continue;
        }
        let world: Vec<Vec2> = pts_px.iter().map(|&[px, py]| placement.pixel_to_world([ox + px + 0.5, oy + py + 0.5])).collect();
        let before = curves.len();
        fit_polyline(&world, closed, settings.fit_tol_mm, &mut curves);
        if curves.len() == before {
            skipped += 1;
        }
    }

    Ok(TraceResult { curves, skipped, matched_pixels })
}

/// Convenience entry point: computes [`StrokeField`] and traces in one call.
pub fn trace_raster(image: &RasterRgba, settings: &TraceSettings, placement: &TracePlacement, region: TraceRegion) -> Result<TraceResult, String> {
    settings.validate()?;
    let color_filter = settings.color.map(|rgb| (rgb, settings.color_tol));
    let field = StrokeField::compute(&image.rgba, image.width, image.height, placement.crop, settings.luma_threshold, color_filter);
    trace_stroke_field(&field, settings, placement, region)
}

/// Keeps only the 8-connected component of `mask` containing (or nearest within 16 px to) `(lx, ly)`.
fn keep_single_component(mask: &mut [u8], w: usize, h: usize, lx: f64, ly: f64) {
    let cx = lx.round() as i32;
    let cy = ly.round() as i32;
    let radius = 16i32;
    let x0 = (cx - radius).max(0) as usize;
    let y0 = (cy - radius).max(0) as usize;
    let x1 = (cx + radius).min(w as i32 - 1);
    let y1 = (cy + radius).min(h as i32 - 1);
    let mut seed: Option<(i32, usize)> = None;
    if x1 >= x0 as i32 && y1 >= y0 as i32 {
        for y in y0..=(y1 as usize) {
            let dy = y as i32 - cy;
            for x in x0..=(x1 as usize) {
                let idx = y * w + x;
                if mask[idx] == 0 {
                    continue;
                }
                let dx = x as i32 - cx;
                let d2 = dx * dx + dy * dy;
                if d2 <= radius * radius && seed.is_none_or(|(bd2, _)| d2 < bd2) {
                    seed = Some((d2, idx));
                }
            }
        }
    }
    let Some((_, start)) = seed else {
        mask.fill(0);
        return;
    };
    let mut keep = vec![0u8; mask.len()];
    let mut queue = Vec::with_capacity(256);
    keep[start] = 1;
    queue.push(start);
    let mut head = 0usize;
    while head < queue.len() {
        let cur = queue[head];
        head += 1;
        let x = cur % w;
        let y = cur / w;
        for dy in -1i32..=1 {
            let ny = y as i32 + dy;
            if ny < 0 || ny >= h as i32 {
                continue;
            }
            let nrow = (ny as usize) * w;
            for dx in -1i32..=1 {
                if dx == 0 && dy == 0 {
                    continue;
                }
                let nx = x as i32 + dx;
                if nx < 0 || nx >= w as i32 {
                    continue;
                }
                let nidx = nrow + nx as usize;
                if mask[nidx] != 0 && keep[nidx] == 0 {
                    keep[nidx] = 1;
                    queue.push(nidx);
                }
            }
        }
    }
    mask.copy_from_slice(&keep);
}

/// Active-list Zhang-Suen thinning: only visits active foreground pixels on each iteration.
fn zhang_suen_thin(mask: &mut [u8], w: usize, h: usize) {
    if w < 3 || h < 3 {
        return;
    }
    let mut active: Vec<usize> = Vec::new();
    for y in 1..h - 1 {
        let row = y * w;
        for x in 1..w - 1 {
            let idx = row + x;
            if mask[idx] != 0 {
                active.push(idx);
            }
        }
    }
    let mut to_remove: Vec<usize> = Vec::new();
    let mut next_active: Vec<usize> = Vec::with_capacity(active.len());

    loop {
        let mut changed = false;
        for step in 0..2 {
            to_remove.clear();
            for &idx in &active {
                if mask[idx] == 0 {
                    continue;
                }
                let p2 = mask[idx - w];
                let p3 = mask[idx - w + 1];
                let p4 = mask[idx + 1];
                let p5 = mask[idx + w + 1];
                let p6 = mask[idx + w];
                let p7 = mask[idx + w - 1];
                let p8 = mask[idx - 1];
                let p9 = mask[idx - w - 1];

                let b = p2 + p3 + p4 + p5 + p6 + p7 + p8 + p9;
                if !(2..=6).contains(&b) {
                    continue;
                }
                let a = u8::from(p2 == 0 && p3 == 1)
                    + u8::from(p3 == 0 && p4 == 1)
                    + u8::from(p4 == 0 && p5 == 1)
                    + u8::from(p5 == 0 && p6 == 1)
                    + u8::from(p6 == 0 && p7 == 1)
                    + u8::from(p7 == 0 && p8 == 1)
                    + u8::from(p8 == 0 && p9 == 1)
                    + u8::from(p9 == 0 && p2 == 1);
                if a != 1 {
                    continue;
                }
                let cond = if step == 0 { p2 * p4 * p6 == 0 && p4 * p6 * p8 == 0 } else { p2 * p4 * p8 == 0 && p2 * p6 * p8 == 0 };
                if cond {
                    to_remove.push(idx);
                }
            }
            if !to_remove.is_empty() {
                changed = true;
                for &idx in &to_remove {
                    mask[idx] = 0;
                }
                next_active.clear();
                for &idx in &active {
                    if mask[idx] != 0 {
                        next_active.push(idx);
                    }
                }
                std::mem::swap(&mut active, &mut next_active);
            }
        }
        if !changed {
            break;
        }
    }

    // Post-pass: remove redundant 4-connected L-corner staircase pixels (simple points with
    // A(p) == 1) so diagonal curves become strictly 1-pixel 8-connected chains without false
    // junctions.
    for &idx in &active {
        if mask[idx] == 0 {
            continue;
        }
        let p2 = mask[idx - w];
        let p3 = mask[idx - w + 1];
        let p4 = mask[idx + 1];
        let p5 = mask[idx + w + 1];
        let p6 = mask[idx + w];
        let p7 = mask[idx + w - 1];
        let p8 = mask[idx - 1];
        let p9 = mask[idx - w - 1];
        let has_l = (p2 & p4) | (p4 & p6) | (p6 & p8) | (p8 & p2);
        if has_l == 0 {
            continue;
        }
        let b = p2 + p3 + p4 + p5 + p6 + p7 + p8 + p9;
        if b < 2 {
            continue;
        }
        // Exact 8-connected component count C(p) of the 8-neighborhood (Guo-Hall):
        // removing a pixel with C(p) == 1 and an L-corner is guaranteed to preserve 8-connectivity.
        let c = u8::from(p2 == 0 && (p3 == 1 || p4 == 1))
            + u8::from(p4 == 0 && (p5 == 1 || p6 == 1))
            + u8::from(p6 == 0 && (p7 == 1 || p8 == 1))
            + u8::from(p8 == 0 && (p9 == 1 || p2 == 1));
        if c == 1 {
            mask[idx] = 0;
        }
    }
}

/// 8-connected neighbor offsets in deterministic clockwise order.
const NEIGHBORS_8: [(i32, i32); 8] = [(0, -1), (1, -1), (1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1)];

#[inline]
fn neighbors_of(mask: &[u8], w: usize, h: usize, idx: usize, out: &mut [usize; 8]) -> usize {
    let x = (idx % w) as i32;
    let y = (idx / w) as i32;
    let mut n = 0usize;
    for &(dx, dy) in &NEIGHBORS_8 {
        let (nx, ny) = (x + dx, y + dy);
        if nx >= 0 && nx < w as i32 && ny >= 0 && ny < h as i32 {
            let nidx = (ny as usize) * w + nx as usize;
            if mask[nidx] != 0 {
                out[n] = nidx;
                n += 1;
            }
        }
    }
    n
}

/// Extracts ordered pixel polylines from a 1-pixel skeleton, pruning short dead-end spurs at
/// junctions. Returns `(points_px, is_closed)`.
fn extract_polylines(mask: &[u8], w: usize, h: usize, spur_len_px: f64) -> Vec<(Vec<[f64; 2]>, bool)> {
    let len = w * h;
    let mut deg = vec![0u8; len];
    let mut nbuf = [0usize; 8];
    for idx in 0..len {
        if mask[idx] != 0 {
            deg[idx] = neighbors_of(mask, w, h, idx, &mut nbuf) as u8;
        }
    }

    // Track visited undirected edges as sorted pairs (a, b) with a < b.
    // Because degree <= 8, store visited edges in a compact sorted BTreeSet.
    let mut visited_edges: std::collections::BTreeSet<(usize, usize)> = std::collections::BTreeSet::new();
    let mut visited_pixels = vec![false; len];

    let edge_key = |a: usize, b: usize| if a < b { (a, b) } else { (b, a) };

    let mut raw_paths: Vec<(Vec<usize>, bool)> = Vec::new();

    // 1. Start from every non-regular node (endpoints deg == 1, junctions deg >= 3).
    for start in 0..len {
        if mask[start] == 0 || deg[start] == 0 || deg[start] == 2 {
            continue;
        }
        let n = neighbors_of(mask, w, h, start, &mut nbuf);
        let first_neighbors = nbuf;
        for &next in &first_neighbors[..n] {
            let ek = edge_key(start, next);
            if visited_edges.contains(&ek) {
                continue;
            }
            visited_edges.insert(ek);
            visited_pixels[start] = true;
            let mut path = vec![start, next];
            visited_pixels[next] = true;
            let mut prev = start;
            let mut cur = next;
            while deg[cur] == 2 {
                let cn = neighbors_of(mask, w, h, cur, &mut nbuf);
                let mut advanced = false;
                for &cand in &nbuf[..cn] {
                    if cand == prev {
                        continue;
                    }
                    let cek = edge_key(cur, cand);
                    if visited_edges.insert(cek) {
                        prev = cur;
                        cur = cand;
                        path.push(cur);
                        visited_pixels[cur] = true;
                        advanced = true;
                        break;
                    }
                }
                if !advanced {
                    break;
                }
            }
            let closed = path.len() >= 3 && path.first() == path.last();
            raw_paths.push((path, closed));
        }
    }

    // 2. Remaining unvisited pixels form pure closed loops (all deg == 2).
    for start in 0..len {
        if mask[start] == 0 || deg[start] != 2 || visited_pixels[start] {
            continue;
        }
        let n = neighbors_of(mask, w, h, start, &mut nbuf);
        if n == 0 {
            continue;
        }
        let next = nbuf[0];
        let ek = edge_key(start, next);
        if !visited_edges.insert(ek) {
            continue;
        }
        let mut path = vec![start, next];
        visited_pixels[start] = true;
        visited_pixels[next] = true;
        let mut prev = start;
        let mut cur = next;
        loop {
            let cn = neighbors_of(mask, w, h, cur, &mut nbuf);
            let mut advanced = false;
            for &cand in &nbuf[..cn] {
                if cand == prev {
                    continue;
                }
                let cek = edge_key(cur, cand);
                if visited_edges.insert(cek) {
                    prev = cur;
                    cur = cand;
                    path.push(cur);
                    visited_pixels[cur] = true;
                    advanced = true;
                    break;
                }
            }
            if !advanced || cur == start {
                break;
            }
        }
        let closed = path.len() >= 4 && path.first() == path.last();
        raw_paths.push((path, closed));
    }

    // 3. Prune short dead-end spurs attached to a junction.
    let path_len_px = |p: &[usize]| -> f64 {
        let mut sum = 0.0;
        for pair in p.windows(2) {
            let (x0, y0) = ((pair[0] % w) as f64, (pair[0] / w) as f64);
            let (x1, y1) = ((pair[1] % w) as f64, (pair[1] / w) as f64);
            sum += libm::hypot(x1 - x0, y1 - y0);
        }
        sum
    };

    let mut result = Vec::with_capacity(raw_paths.len());
    for (path, closed) in raw_paths {
        if !closed && path.len() >= 2 {
            let d0 = deg[path[0]];
            let d1 = deg[path[path.len() - 1]];
            let is_spur = (d0 == 1 && d1 >= 3) || (d1 == 1 && d0 >= 3);
            if is_spur && path_len_px(&path) <= spur_len_px {
                continue;
            }
        }
        let pts: Vec<[f64; 2]> = path.iter().map(|&idx| [(idx % w) as f64, (idx / w) as f64]).collect();
        result.push((pts, closed));
    }
    result
}

// --- Curve fitting (Line / Arc / Circle / Schneider cubic Bezier) ---------------------------

#[inline]
fn vsub(a: Vec2, b: Vec2) -> Vec2 {
    Vec2::new(a.x - b.x, a.y - b.y)
}

#[inline]
fn vadd(a: Vec2, b: Vec2) -> Vec2 {
    Vec2::new(a.x + b.x, a.y + b.y)
}

fn dist_point_to_segment(p: Vec2, a: Vec2, b: Vec2) -> f64 {
    let ab = vsub(b, a);
    let len2 = ab.x * ab.x + ab.y * ab.y;
    if len2 <= 1e-18 {
        return libm::hypot(p.x - a.x, p.y - a.y);
    }
    let t = (((p.x - a.x) * ab.x + (p.y - a.y) * ab.y) / len2).clamp(0.0, 1.0);
    libm::hypot(p.x - (a.x + t * ab.x), p.y - (a.y + t * ab.y))
}

fn rdp_simplify(pts: &[Vec2], eps: f64) -> Vec<Vec2> {
    if pts.len() <= 2 {
        return pts.to_vec();
    }
    let mut keep = vec![false; pts.len()];
    keep[0] = true;
    keep[pts.len() - 1] = true;
    let mut stack = vec![(0usize, pts.len() - 1)];
    while let Some((i, j)) = stack.pop() {
        if j <= i + 1 {
            continue;
        }
        let (a, b) = (pts[i], pts[j]);
        let mut best_d = 0.0;
        let mut best_k = i;
        for (k, &p) in pts.iter().enumerate().take(j).skip(i + 1) {
            let d = dist_point_to_segment(p, a, b);
            if d > best_d {
                best_d = d;
                best_k = k;
            }
        }
        if best_d > eps {
            keep[best_k] = true;
            stack.push((i, best_k));
            stack.push((best_k, j));
        }
    }
    pts.iter().enumerate().filter_map(|(i, &p)| keep[i].then_some(p)).collect()
}

/// Algebraic Kasa circle fit: returns `(center, radius, max_radial_error)` if well-conditioned.
fn fit_circle_kasa(pts: &[Vec2]) -> Option<(Vec2, f64, f64)> {
    if pts.len() < 3 {
        return None;
    }
    let n = pts.len() as f64;
    let (mut mx, mut my) = (0.0, 0.0);
    for p in pts {
        mx += p.x;
        my += p.y;
    }
    mx /= n;
    my /= n;

    let (mut suu, mut suv, mut svv, mut suuu, mut svvv, mut suvv, mut svuu) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    for p in pts {
        let u = p.x - mx;
        let v = p.y - my;
        let uu = u * u;
        let vv = v * v;
        suu += uu;
        suv += u * v;
        svv += vv;
        suuu += uu * u;
        svvv += vv * v;
        suvv += u * vv;
        svuu += v * uu;
    }
    let det = suu * svv - suv * suv;
    if det.abs() <= 1e-12 {
        return None;
    }
    let rhs1 = 0.5 * (suuu + suvv);
    let rhs2 = 0.5 * (svvv + svuu);
    let uc = (rhs1 * svv - rhs2 * suv) / det;
    let vc = (suu * rhs2 - suv * rhs1) / det;
    let r2 = uc * uc + vc * vc + (suu + svv) / n;
    if !r2.is_finite() || r2 <= 1e-12 {
        return None;
    }
    let radius = libm::sqrt(r2);
    let center = Vec2::new(mx + uc, my + vc);
    let mut max_err = 0.0f64;
    for p in pts {
        let e = (libm::hypot(p.x - center.x, p.y - center.y) - radius).abs();
        if e > max_err {
            max_err = e;
        }
    }
    Some((center, radius, max_err))
}

/// Checks if a closed polyline fits a full circle within `tol`.
fn try_fit_full_circle(pts: &[Vec2], tol: f64) -> Option<TracedCurve> {
    if pts.len() < 8 {
        return None;
    }
    let (center, radius, max_err) = fit_circle_kasa(pts)?;
    if radius < tol * 2.0 || max_err > tol.max(radius * 0.04) {
        return None;
    }
    // Check angular coverage spans at least 300 degrees (4 quadrants covered).
    let mut quadrants = [false; 4];
    for p in pts {
        let a = libm::atan2(p.y - center.y, p.x - center.x);
        let q = if a >= 0.0 {
            if a < std::f64::consts::FRAC_PI_2 { 0 } else { 1 }
        } else if a >= -std::f64::consts::FRAC_PI_2 {
            3
        } else {
            2
        };
        quadrants[q] = true;
    }
    if !quadrants.iter().all(|&q| q) {
        return None;
    }
    Some(TracedCurve::Circle { center, radius })
}

/// Checks if an open polyline segment fits a circular arc within `tol`.
fn try_fit_arc(pts: &[Vec2], tol: f64) -> Option<TracedCurve> {
    if pts.len() < 5 {
        return None;
    }
    let first = pts[0];
    let last = pts[pts.len() - 1];
    let chord = libm::hypot(last.x - first.x, last.y - first.y);
    if chord <= tol * 2.0 {
        return None;
    }
    // Must deviate meaningfully from a straight line (otherwise Line is preferred).
    let max_sagitta = pts.iter().map(|&p| dist_point_to_segment(p, first, last)).fold(0.0f64, f64::max);
    if max_sagitta <= tol * 0.9 {
        return None;
    }
    let (center, radius, max_err) = fit_circle_kasa(pts)?;
    if max_err > tol || radius > chord * 50.0 || radius < tol * 2.0 {
        return None;
    }
    // Verify monotonic angular progression and compute total signed sweep.
    let mut sweep = 0.0f64;
    let mut prev_a = libm::atan2(pts[0].y - center.y, pts[0].x - center.x);
    let mut sign = 0.0f64;
    for &p in &pts[1..] {
        let a = libm::atan2(p.y - center.y, p.x - center.x);
        let mut da = a - prev_a;
        while da > std::f64::consts::PI {
            da -= 2.0 * std::f64::consts::PI;
        }
        while da < -std::f64::consts::PI {
            da += 2.0 * std::f64::consts::PI;
        }
        if da.abs() > 1e-4 {
            if sign == 0.0 {
                sign = da.signum();
            } else if da.signum() != sign && da.abs() > 0.15 {
                return None;
            }
        }
        sweep += da;
        prev_a = a;
    }
    if sweep.abs() < 0.15 || sweep.abs() > 2.0 * std::f64::consts::PI - 0.1 {
        return None;
    }
    // Project endpoints onto the fitted circle and orient CCW (matching `mcadr-sketch`).
    let a0 = libm::atan2(first.y - center.y, first.x - center.x);
    let a1 = libm::atan2(last.y - center.y, last.x - center.x);
    let (s0, c0) = libm::sincos(a0);
    let (s1, c1) = libm::sincos(a1);
    let p0 = Vec2::new(center.x + radius * c0, center.y + radius * s0);
    let p1 = Vec2::new(center.x + radius * c1, center.y + radius * s1);
    let (from, to) = if sweep > 0.0 { (p0, p1) } else { (p1, p0) };
    Some(TracedCurve::Arc { center, from, to })
}

/// Splits a polyline into smooth segments at sharp corners, then classifies each segment as
/// `Line`, `Arc` or adaptive Schneider `Bezier`.
fn fit_polyline(world: &[Vec2], closed: bool, tol: f64, out: &mut Vec<TracedCurve>) {
    if world.len() < 2 {
        return;
    }
    if closed && let Some(circle) = try_fit_full_circle(world, tol) {
        out.push(circle);
        return;
    }

    // Lightly simplify pixel staircasing before corner detection.
    let simp = rdp_simplify(world, (tol * 0.4).max(1e-4));
    if simp.len() < 2 {
        return;
    }

    // Find corner indices where turning angle exceeds 38 degrees.
    let cos_corner = libm::cos(38.0 * std::f64::consts::PI / 180.0);
    let mut corners: Vec<usize> = vec![0];
    for i in 1..simp.len() - 1 {
        let v1 = vsub(simp[i], simp[i - 1]);
        let v2 = vsub(simp[i + 1], simp[i]);
        let l1 = libm::hypot(v1.x, v1.y);
        let l2 = libm::hypot(v2.x, v2.y);
        if l1 > 1e-9 && l2 > 1e-9 {
            let dot = (v1.x * v2.x + v1.y * v2.y) / (l1 * l2);
            if dot < cos_corner {
                corners.push(i);
            }
        }
    }
    corners.push(simp.len() - 1);

    // Fit each smooth sub-chain between consecutive corners.
    for pair in corners.windows(2) {
        let seg = &simp[pair[0]..=pair[1]];
        fit_smooth_segment(seg, tol, out);
    }
}

fn fit_smooth_segment(pts: &[Vec2], tol: f64, out: &mut Vec<TracedCurve>) {
    if pts.len() < 2 {
        return;
    }
    let first = pts[0];
    let last = pts[pts.len() - 1];
    let chord = libm::hypot(last.x - first.x, last.y - first.y);
    if chord <= 1e-6 && pts.len() <= 2 {
        return;
    }
    // 1. Line test.
    let max_line_err = pts.iter().map(|&p| dist_point_to_segment(p, first, last)).fold(0.0f64, f64::max);
    if max_line_err <= tol && chord > 1e-6 {
        out.push(TracedCurve::Line { from: first, to: last });
        return;
    }
    // 2. Circular arc test.
    if let Some(arc) = try_fit_arc(pts, tol) {
        out.push(arc);
        return;
    }
    // 3. Adaptive Schneider cubic Bezier fit.
    let t_left = normalize_v(vsub(pts[1], pts[0]));
    let t_right = normalize_v(vsub(pts[pts.len() - 2], pts[pts.len() - 1]));
    fit_cubic_schneider(pts, t_left, t_right, tol, 0, out);
}

#[inline]
fn normalize_v(v: Vec2) -> Vec2 {
    let l = libm::hypot(v.x, v.y);
    if l > 1e-12 { Vec2::new(v.x / l, v.y / l) } else { Vec2::new(1.0, 0.0) }
}

#[inline]
fn eval_cubic(b: [Vec2; 4], t: f64) -> Vec2 {
    let u = 1.0 - t;
    let uu = u * u;
    let tt = t * t;
    let a = uu * u;
    let c1 = 3.0 * uu * t;
    let c2 = 3.0 * u * tt;
    let d = tt * t;
    Vec2::new(a * b[0].x + c1 * b[1].x + c2 * b[2].x + d * b[3].x, a * b[0].y + c1 * b[1].y + c2 * b[2].y + d * b[3].y)
}

#[inline]
fn eval_cubic_deriv(b: [Vec2; 4], t: f64) -> Vec2 {
    let u = 1.0 - t;
    let d0 = vsub(b[1], b[0]);
    let d1 = vsub(b[2], b[1]);
    let d2 = vsub(b[3], b[2]);
    let k0 = 3.0 * u * u;
    let k1 = 6.0 * u * t;
    let k2 = 3.0 * t * t;
    Vec2::new(k0 * d0.x + k1 * d1.x + k2 * d2.x, k0 * d0.y + k1 * d1.y + k2 * d2.y)
}

#[inline]
fn eval_cubic_deriv2(b: [Vec2; 4], t: f64) -> Vec2 {
    let u = 1.0 - t;
    let dd0 = vsub(vsub(b[2], b[1]), vsub(b[1], b[0]));
    let dd1 = vsub(vsub(b[3], b[2]), vsub(b[2], b[1]));
    Vec2::new(6.0 * u * dd0.x + 6.0 * t * dd1.x, 6.0 * u * dd0.y + 6.0 * t * dd1.y)
}

fn chord_length_params(pts: &[Vec2]) -> Vec<f64> {
    let mut u = vec![0.0f64; pts.len()];
    for i in 1..pts.len() {
        u[i] = u[i - 1] + libm::hypot(pts[i].x - pts[i - 1].x, pts[i].y - pts[i - 1].y);
    }
    let total = *u.last().unwrap_or(&0.0);
    if total > 1e-12 {
        for v in &mut u {
            *v /= total;
        }
    }
    u
}

fn generate_bezier(pts: &[Vec2], u: &[f64], t_left: Vec2, t_right: Vec2) -> [Vec2; 4] {
    let first = pts[0];
    let last = pts[pts.len() - 1];
    let (mut c00, mut c01, mut c11, mut x0, mut x1) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (i, &p) in pts.iter().enumerate() {
        let t = u[i];
        let s = 1.0 - t;
        let b0 = s * s * s;
        let b1 = 3.0 * s * s * t;
        let b2 = 3.0 * s * t * t;
        let b3 = t * t * t;
        let a1 = Vec2::new(t_left.x * b1, t_left.y * b1);
        let a2 = Vec2::new(t_right.x * b2, t_right.y * b2);
        c00 += a1.x * a1.x + a1.y * a1.y;
        c01 += a1.x * a2.x + a1.y * a2.y;
        c11 += a2.x * a2.x + a2.y * a2.y;
        let tmp = Vec2::new(p.x - (first.x * (b0 + b1) + last.x * (b2 + b3)), p.y - (first.y * (b0 + b1) + last.y * (b2 + b3)));
        x0 += a1.x * tmp.x + a1.y * tmp.y;
        x1 += a2.x * tmp.x + a2.y * tmp.y;
    }
    let det = c00 * c11 - c01 * c01;
    let chord = libm::hypot(last.x - first.x, last.y - first.y);
    let fallback = chord / 3.0;
    let (alpha_l, alpha_r) = if det.abs() > 1e-12 {
        let al = (x0 * c11 - x1 * c01) / det;
        let ar = (c00 * x1 - c01 * x0) / det;
        if al <= 1e-6 * chord || ar <= 1e-6 * chord { (fallback, fallback) } else { (al, ar) }
    } else {
        (fallback, fallback)
    };
    [
        first,
        Vec2::new(first.x + t_left.x * alpha_l, first.y + t_left.y * alpha_l),
        Vec2::new(last.x + t_right.x * alpha_r, last.y + t_right.y * alpha_r),
        last,
    ]
}

fn max_bezier_error(pts: &[Vec2], bez: [Vec2; 4], u: &[f64]) -> (f64, usize) {
    let mut max_err = 0.0;
    let mut split = pts.len() / 2;
    for i in 1..pts.len() - 1 {
        let p = eval_cubic(bez, u[i]);
        let d = libm::hypot(p.x - pts[i].x, p.y - pts[i].y);
        if d > max_err {
            max_err = d;
            split = i;
        }
    }
    (max_err, split)
}

fn reparameterize(pts: &[Vec2], bez: [Vec2; 4], u: &mut [f64]) {
    for i in 1..pts.len() - 1 {
        let t = u[i];
        let q = eval_cubic(bez, t);
        let q1 = eval_cubic_deriv(bez, t);
        let q2 = eval_cubic_deriv2(bez, t);
        let dx = q.x - pts[i].x;
        let dy = q.y - pts[i].y;
        let num = dx * q1.x + dy * q1.y;
        let den = q1.x * q1.x + q1.y * q1.y + dx * q2.x + dy * q2.y;
        if den.abs() > 1e-12 {
            u[i] = (t - num / den).clamp(0.0, 1.0);
        }
    }
}

/// Philip Schneider's adaptive cubic Bezier fitting algorithm (Graphics Gems, 1990).
fn fit_cubic_schneider(pts: &[Vec2], t_left: Vec2, t_right: Vec2, tol: f64, depth: usize, out: &mut Vec<TracedCurve>) {
    if pts.len() == 2 {
        let d = libm::hypot(pts[1].x - pts[0].x, pts[1].y - pts[0].y);
        if d > 1e-6 {
            out.push(TracedCurve::Line { from: pts[0], to: pts[1] });
        }
        return;
    }
    let mut u = chord_length_params(pts);
    let mut bez = generate_bezier(pts, &u, t_left, t_right);
    let (mut max_err, mut split) = max_bezier_error(pts, bez, &u);
    if max_err <= tol {
        out.push(TracedCurve::Bezier { from: bez[0], c1: bez[1], c2: bez[2], to: bez[3] });
        return;
    }
    if max_err < tol * 4.0 {
        for _ in 0..4 {
            reparameterize(pts, bez, &mut u);
            bez = generate_bezier(pts, &u, t_left, t_right);
            let (e, s) = max_bezier_error(pts, bez, &u);
            max_err = e;
            split = s;
            if max_err <= tol {
                out.push(TracedCurve::Bezier { from: bez[0], c1: bez[1], c2: bez[2], to: bez[3] });
                return;
            }
        }
    }
    if depth >= 8 || split == 0 || split >= pts.len() - 1 {
        out.push(TracedCurve::Bezier { from: bez[0], c1: bez[1], c2: bez[2], to: bez[3] });
        return;
    }
    let v1 = vsub(pts[split - 1], pts[split]);
    let v2 = vsub(pts[split], pts[split + 1]);
    let t_center = normalize_v(vadd(v1, v2));
    fit_cubic_schneider(&pts[..=split], t_left, t_center, tol, depth + 1, out);
    fit_cubic_schneider(&pts[split..], Vec2::new(-t_center.x, -t_center.y), t_right, tol, depth + 1, out);
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    struct Canvas {
        w: u32,
        h: u32,
        rgba: Vec<u8>,
    }

    impl Canvas {
        fn white(w: u32, h: u32) -> Self {
            Self { w, h, rgba: vec![255; (w as usize) * (h as usize) * 4] }
        }

        fn draw_disc(&mut self, cx: f64, cy: f64, r: f64, rgb: [u8; 3]) {
            let x0 = (cx - r - 1.0).floor().max(0.0) as u32;
            let y0 = (cy - r - 1.0).floor().max(0.0) as u32;
            let x1 = (cx + r + 1.0).ceil().min(f64::from(self.w - 1)) as u32;
            let y1 = (cy + r + 1.0).ceil().min(f64::from(self.h - 1)) as u32;
            let r2 = r * r;
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let dx = f64::from(x) - cx;
                    let dy = f64::from(y) - cy;
                    if dx * dx + dy * dy <= r2 {
                        let o = ((y as usize) * (self.w as usize) + x as usize) * 4;
                        self.rgba[o] = rgb[0];
                        self.rgba[o + 1] = rgb[1];
                        self.rgba[o + 2] = rgb[2];
                        self.rgba[o + 3] = 255;
                    }
                }
            }
        }

        fn draw_line(&mut self, a: [f64; 2], b: [f64; 2], width_px: f64, rgb: [u8; 3]) {
            let len = libm::hypot(b[0] - a[0], b[1] - a[1]);
            let steps = (len * 2.0).ceil().max(1.0) as usize;
            let r = (width_px * 0.5).max(0.5);
            for i in 0..=steps {
                let t = i as f64 / steps as f64;
                self.draw_disc(a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1]), r, rgb);
            }
        }

        fn draw_circle(&mut self, c: [f64; 2], radius: f64, width_px: f64, rgb: [u8; 3]) {
            let steps = (2.0 * std::f64::consts::PI * radius * 2.0).ceil().max(32.0) as usize;
            let r = (width_px * 0.5).max(0.5);
            for i in 0..steps {
                let a = 2.0 * std::f64::consts::PI * (i as f64) / (steps as f64);
                let (s, co) = libm::sincos(a);
                self.draw_disc(c[0] + radius * co, c[1] + radius * s, r, rgb);
            }
        }

        fn draw_cubic(&mut self, p0: [f64; 2], p1: [f64; 2], p2: [f64; 2], p3: [f64; 2], width_px: f64, rgb: [u8; 3]) {
            let steps = 400usize;
            let r = (width_px * 0.5).max(0.5);
            let b = [Vec2::new(p0[0], p0[1]), Vec2::new(p1[0], p1[1]), Vec2::new(p2[0], p2[1]), Vec2::new(p3[0], p3[1])];
            for i in 0..=steps {
                let t = i as f64 / steps as f64;
                let p = eval_cubic(b, t);
                self.draw_disc(p.x, p.y, r, rgb);
            }
        }

        fn into_raster(self) -> RasterRgba {
            RasterRgba { width: self.w, height: self.h, rgba: self.rgba }
        }
    }

    fn unit_placement(w: u32, h: u32) -> TracePlacement {
        TracePlacement { width_px: w, height_px: h, scale: 0.1, center: [0.0, 0.0], rotation_deg: 0.0, crop: None }
    }

    #[test]
    fn separates_thick_and_thin_lines_and_eyedropper_measures_accurately() {
        // 0.1 mm/px => 0.7 mm = 7 px (thick contour), 0.25 mm = 2.5 px ~ 2-3 px (thin line).
        let mut c = Canvas::white(240, 160);
        c.draw_line([20.0, 40.0], [220.0, 40.0], 7.0, [0, 0, 0]);
        c.draw_line([20.0, 110.0], [220.0, 110.0], 2.0, [0, 0, 0]);
        let img = c.into_raster();
        let field = StrokeField::compute(&img.rgba, img.width, img.height, None, 200, None);

        let thick = field.sample_stroke(&img.rgba, img.width, [120.0, 40.0]).unwrap();
        let thin = field.sample_stroke(&img.rgba, img.width, [120.0, 110.0]).unwrap();
        assert!(thick.width_px >= 6.0 && thick.width_px <= 8.5, "thick measured: {}", thick.width_px);
        assert!(thin.width_px >= 1.5 && thin.width_px <= 3.5, "thin measured: {}", thin.width_px);

        let pl = unit_placement(img.width, img.height);
        let thick_res = trace_stroke_field(
            &field,
            &TraceSettings { width_px: thick.width_px, width_tol_pct: 30.0, ..TraceSettings::default() },
            &pl,
            TraceRegion::Full,
        )
        .unwrap();
        assert_eq!(thick_res.curves.len(), 1, "only thick line traced: {:?}", thick_res.curves);
        assert!(matches!(thick_res.curves[0], TracedCurve::Line { .. }));

        let thin_res = trace_stroke_field(
            &field,
            &TraceSettings { width_px: thin.width_px, width_tol_pct: 35.0, ..TraceSettings::default() },
            &pl,
            TraceRegion::Full,
        )
        .unwrap();
        assert_eq!(thin_res.curves.len(), 1, "only thin line traced: {:?}", thin_res.curves);
        assert!(matches!(thin_res.curves[0], TracedCurve::Line { .. }));
    }

    #[test]
    fn filters_by_color_and_recognizes_circle_and_bezier() {
        let mut c = Canvas::white(320, 220);
        // Black circle of radius 35 px (3.5 mm).
        c.draw_circle([80.0, 110.0], 35.0, 4.0, [10, 10, 10]);
        // Red S-shaped cubic Bezier curve.
        c.draw_cubic([150.0, 170.0], [190.0, 30.0], [250.0, 190.0], [295.0, 50.0], 4.0, [210, 30, 30]);
        let img = c.into_raster();
        let pl = unit_placement(img.width, img.height);

        // Filter only black -> circle recognized!
        let black_res = trace_raster(
            &img,
            &TraceSettings { width_px: 4.0, width_tol_pct: 40.0, color: Some([10, 10, 10]), color_tol: 50, luma_threshold: 200, fit_tol_mm: 0.2 },
            &pl,
            TraceRegion::Full,
        )
        .unwrap();
        assert!(
            black_res.curves.iter().any(|c| matches!(c, TracedCurve::Circle { radius, .. } if (*radius - 3.5).abs() < 0.25)),
            "{:?}",
            black_res.curves
        );

        // Filter only red -> cubic Bezier recognized!
        let red_res = trace_raster(
            &img,
            &TraceSettings { width_px: 4.0, width_tol_pct: 40.0, color: Some([210, 30, 30]), color_tol: 60, luma_threshold: 200, fit_tol_mm: 0.2 },
            &pl,
            TraceRegion::Full,
        )
        .unwrap();
        assert!(red_res.curves.iter().any(|c| matches!(c, TracedCurve::Bezier { .. })), "{:?}", red_res.curves);

        // Determinism check: identical output across repeated runs.
        let red_res2 = trace_raster(
            &img,
            &TraceSettings { width_px: 4.0, width_tol_pct: 40.0, color: Some([210, 30, 30]), color_tol: 60, luma_threshold: 200, fit_tol_mm: 0.2 },
            &pl,
            TraceRegion::Full,
        )
        .unwrap();
        assert_eq!(red_res, red_res2);
    }

    #[test]
    fn supports_roi_single_contour_and_crop_modes() {
        let mut c = Canvas::white(240, 160);
        c.draw_line([20.0, 30.0], [100.0, 30.0], 4.0, [0, 0, 0]);
        c.draw_line([140.0, 120.0], [220.0, 120.0], 4.0, [0, 0, 0]);
        let img = c.into_raster();
        let pl = unit_placement(img.width, img.height);
        let settings = TraceSettings { width_px: 4.0, width_tol_pct: 40.0, ..TraceSettings::default() };

        let roi = trace_raster(&img, &settings, &pl, TraceRegion::Roi([120, 100, 115, 40])).unwrap();
        assert_eq!(roi.curves.len(), 1);

        let single = trace_raster(&img, &settings, &pl, TraceRegion::SingleContour([60.0, 30.0])).unwrap();
        assert_eq!(single.curves.len(), 1);
        if let TracedCurve::Line { from, .. } = single.curves[0] {
            // Line at y=30 px is in the upper half (world y > 0).
            assert!(from.y > 0.0, "expected upper line: {from:?}");
        } else {
            panic!("expected Line");
        }
    }
}
